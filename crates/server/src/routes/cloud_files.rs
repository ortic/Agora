//! The file manager of a cloud environment (`/api/cloud/envs/{id}/files…`): for whoever may
//! use its terminal (its owner; a project's: the project's owner), while it runs. Changes and
//! downloads are audited.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::AppState;
use crate::audit;
use crate::auth::{Client, CurrentUser, User};
use crate::cloud::{self, files, vm::Vm};
use crate::error::{ApiError, ApiResult};

use super::cloud::{managed, visible};

/// The environment's VM, when the person may use its files and it runs.
async fn open(state: &AppState, user: &User, id: Uuid) -> ApiResult<Arc<Vm>> {
    let (env, o) = visible(state, user, id).await?;
    managed(&o)?;
    let vm = cloud::vm(state, env.id);
    if !vm.is_ready() {
        return Err(ApiError::bad("the environment isn't running: start it first"));
    }
    cloud::touch(state, env.id).await;
    Ok(vm)
}

fn bad(e: String) -> ApiError {
    ApiError::BadRequest(e)
}

async fn log(state: &AppState, user: &User, client: &Client, id: Uuid, op: &str, detail: Value) {
    let mut d = json!({ "op": op });
    if let (Some(d), Some(more)) = (d.as_object_mut(), detail.as_object()) {
        d.extend(more.clone());
    }
    audit::log(state, Some(user), Some(client), "cloud.files", Some(("cloud_env", id.to_string())), d).await;
}

#[derive(Deserialize)]
pub struct PathQuery {
    path: Option<String>,
}

/// `GET …/files?path=`: a folder's entries (the projects' folder when no path is given).
pub async fn list(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>, Query(q): Query<PathQuery>) -> ApiResult<Json<Value>> {
    let vm = open(&state, &user, id).await?;
    let path = q.path.filter(|p| !p.is_empty()).unwrap_or_else(|| cloud::seed::PROJECTS.to_string());
    files::check_path(&path).map_err(bad)?;
    let l = files::list(&vm, &path).await.map_err(bad)?;
    Ok(Json(json!({ "path": l.path, "entries": l.entries, "truncated": l.truncated, "home": cloud::seed::PROJECTS })))
}

/// `GET …/files/download?path=`: a file as it is, a folder as a `.tar.gz`.
pub async fn download(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Response> {
    let vm = open(&state, &user, id).await?;
    let path = q.path.unwrap_or_default();
    files::check_path(&path).map_err(bad)?;
    let base = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("root").to_string();
    let (source, size, name, packed) = match files::what(&vm, &path).await.map_err(bad)? {
        files::What::File(n) => (path.clone(), n, base, false),
        files::What::Dir => {
            let (tmp, n) = files::pack(&vm, &path).await.map_err(bad)?;
            (tmp, n, format!("{base}.tar.gz"), true)
        }
    };
    log(&state, &user, &client, id, "download", json!({ "path": path, "bytes": size, "folder": packed })).await;
    let stream = async_stream::stream! {
        let mut offset = 0u64;
        while offset < size {
            let len = files::READ_CHUNK.min(size - offset);
            match files::read_chunk(&vm, &source, offset, len).await {
                Ok(data) if !data.is_empty() => {
                    offset += data.len() as u64;
                    yield Ok::<Bytes, std::io::Error>(Bytes::from(data));
                }
                // (it got shorter meanwhile)
                Ok(_) => break,
                Err(e) => {
                    yield Err(std::io::Error::other(e));
                    break;
                }
            }
        }
        if packed {
            files::discard(&vm, &source).await;
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, if packed { "application/gzip".to_string() } else { "application/octet-stream".to_string() }),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::CONTENT_DISPOSITION, files::disposition(&name)),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// the folder it goes into
    dir: String,
    name: String,
    /// an existing file of that name is replaced
    #[serde(default)]
    replace: bool,
}

/// `PUT …/files/upload?dir=&name=&replace=`: the body is the file. Written next to its place
/// first and moved there when it is complete, so a broken-off upload leaves nothing half.
pub async fn upload(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> ApiResult<StatusCode> {
    let vm = open(&state, &user, id).await?;
    files::check_path(&q.dir).map_err(bad)?;
    files::check_name(&q.name).map_err(bad)?;
    let target = files::join(&q.dir, &q.name);
    let tmp =
        files::upload_start(&vm, &q.dir, &q.name, q.replace).await.map_err(|e| if e.contains("already there") { ApiError::Conflict(e) } else { bad(e) })?;
    let written = async {
        let mut stream = body.into_data_stream();
        let mut buf: Vec<u8> = Vec::with_capacity(files::WRITE_CHUNK);
        let mut total = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("the upload broke off: {e}"))?;
            total += chunk.len() as u64;
            if total > files::MAX_UPLOAD {
                return Err(format!("a file can be {} GiB at most", files::MAX_UPLOAD >> 30));
            }
            buf.extend_from_slice(&chunk);
            if buf.len() >= files::WRITE_CHUNK {
                files::upload_chunk(&vm, &tmp, &buf).await?;
                buf.clear();
            }
        }
        if !buf.is_empty() {
            files::upload_chunk(&vm, &tmp, &buf).await?;
        }
        files::upload_finish(&vm, &tmp, &target).await?;
        Ok::<u64, String>(total)
    }
    .await;
    match written {
        Ok(bytes) => {
            log(&state, &user, &client, id, "upload", json!({ "path": target, "bytes": bytes, "replace": q.replace })).await;
            Ok(StatusCode::NO_CONTENT)
        }
        Err(e) => {
            files::discard(&vm, &tmp).await;
            Err(bad(e))
        }
    }
}

#[derive(Deserialize)]
pub struct FolderBody {
    path: String,
}

/// `POST …/files/folder`: a new folder.
pub async fn make_folder(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<FolderBody>,
) -> ApiResult<StatusCode> {
    let vm = open(&state, &user, id).await?;
    files::check_path(&req.path).map_err(bad)?;
    files::make_dir(&vm, &req.path).await.map_err(bad)?;
    log(&state, &user, &client, id, "folder", json!({ "path": req.path })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct MoveBody {
    from: String,
    to: String,
}

/// `POST …/files/move`: renames or moves a file or folder.
pub async fn rename(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<MoveBody>,
) -> ApiResult<StatusCode> {
    let vm = open(&state, &user, id).await?;
    files::check_path(&req.from).map_err(bad)?;
    files::check_path(&req.to).map_err(bad)?;
    files::rename(&vm, &req.from, &req.to).await.map_err(bad)?;
    log(&state, &user, &client, id, "move", json!({ "from": req.from, "to": req.to })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE …/files?path=`: deletes a file, or a folder with everything in it.
pub async fn delete(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Query(q): Query<PathQuery>,
) -> ApiResult<StatusCode> {
    let vm = open(&state, &user, id).await?;
    let path = q.path.unwrap_or_default();
    files::check_path(&path).map_err(bad)?;
    files::delete(&vm, &path).await.map_err(bad)?;
    log(&state, &user, &client, id, "delete", json!({ "path": path })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET …/files/text?path=`: a text file's content.
pub async fn read_text(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<Uuid>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<Value>> {
    let vm = open(&state, &user, id).await?;
    let path = q.path.unwrap_or_default();
    files::check_path(&path).map_err(bad)?;
    let content = files::read_text(&vm, &path).await.map_err(bad)?;
    Ok(Json(json!({ "path": path, "content": content })))
}

#[derive(Deserialize)]
pub struct TextBody {
    path: String,
    content: String,
}

/// `PUT …/files/text`: writes a text file.
pub async fn write_text(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<TextBody>,
) -> ApiResult<StatusCode> {
    let vm = open(&state, &user, id).await?;
    files::check_path(&req.path).map_err(bad)?;
    if req.content.len() as u64 > files::MAX_TEXT * 4 {
        return Err(bad("that is too much text for here: upload it as a file".into()));
    }
    files::write_text(&vm, &req.path, &req.content).await.map_err(bad)?;
    log(&state, &user, &client, id, "write", json!({ "path": req.path, "bytes": req.content.len() })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::extract::DefaultBodyLimit;
    use axum::http::Request;
    use futures::StreamExt;
    use tower::ServiceExt;

    /// Uploads read the body as it comes, so the API's limit for bodies doesn't cut them off.
    #[tokio::test]
    async fn uploads_pass_the_body_limit() {
        let app = Router::new()
            .route(
                "/",
                axum::routing::put(|body: Body| async move {
                    let mut n = 0;
                    let mut s = body.into_data_stream();
                    while let Some(c) = s.next().await {
                        n += c.unwrap().len();
                    }
                    n.to_string()
                }),
            )
            .layer(DefaultBodyLimit::max(16));
        let r = app.oneshot(Request::put("/").body(Body::from(vec![7u8; 1000])).unwrap()).await.unwrap();
        let got = axum::body::to_bytes(r.into_body(), 100).await.unwrap();
        assert_eq!(&got[..], b"1000");
    }
}
