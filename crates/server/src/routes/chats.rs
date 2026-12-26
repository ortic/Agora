//! Chats and messages of the signed-in person.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::audit;
use crate::auth::{Client, CurrentUser, MaybeDevice, User};
use crate::chat::{self, Job};
use crate::error::{ApiError, ApiResult};

pub const MAX_MESSAGE_CHARS: usize = 400_000;

#[derive(Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ChatRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub model_id: Option<Uuid>,
    pub system_prompt: Option<String>,
    pub project_id: Option<Uuid>,
    pub settings: Value,
    pub leaf_id: Option<Uuid>,
    pub pinned: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub deleted_at: Option<chrono::DateTime<chrono::Utc>>,
    /// a sub-agent's chat: the chat that started it
    pub parent_chat_id: Option<Uuid>,
    /// … and what it is (see `agents`)
    pub agent: Option<Value>,
}

pub(crate) const CHAT_COLUMNS: &str =
    "id, user_id, title, model_id, system_prompt, project_id, settings, leaf_id, pinned, created_at, updated_at, deleted_at, parent_chat_id, agent";

#[derive(Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MessageRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub role: String,
    pub content: String,
    pub parts: Value,
    pub model_id: Option<Uuid>,
    pub model_name: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub duration_ms: Option<i32>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

const MESSAGE_COLUMNS: &str =
    "id, chat_id, parent_id, role, content, parts, model_id, model_name, status, error, input_tokens, output_tokens, cost_usd, duration_ms, created_at";

pub async fn load_message(state: &AppState, id: Uuid) -> ApiResult<MessageRow> {
    sqlx::query_as::<_, MessageRow>(sqlx::AssertSqlSafe(format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = $1")))
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound("message"))
}

pub async fn load_messages(state: &AppState, chat: Uuid) -> ApiResult<Vec<MessageRow>> {
    Ok(sqlx::query_as::<_, MessageRow>(sqlx::AssertSqlSafe(format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE chat_id = $1 ORDER BY created_at, id")))
        .bind(chat)
        .fetch_all(&state.db)
        .await?)
}

/// The messages that changed since then (and those being written, which change all the time).
async fn load_changed(state: &AppState, chat: Uuid, since: chrono::DateTime<chrono::Utc>) -> ApiResult<Vec<MessageRow>> {
    Ok(sqlx::query_as::<_, MessageRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE chat_id = $1 AND (changed_at >= $2 OR status = 'streaming') ORDER BY created_at, id"
    )))
    .bind(chat)
    .bind(since)
    .fetch_all(&state.db)
    .await?)
}

pub async fn load_chat(state: &AppState, id: Uuid) -> ApiResult<ChatRow> {
    sqlx::query_as::<_, ChatRow>(sqlx::AssertSqlSafe(format!("SELECT {CHAT_COLUMNS} FROM chats WHERE id = $1")))
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound("chat"))
}

/// The person's own chat (deleted chats are gone for them).
pub(crate) async fn own_chat(state: &AppState, user: &User, id: Uuid) -> ApiResult<ChatRow> {
    let c = load_chat(state, id).await?;
    if c.user_id != user.id || c.deleted_at.is_some() {
        return Err(ApiError::NotFound("chat"));
    }
    Ok(c)
}

#[derive(Deserialize)]
pub struct ListQuery {
    q: Option<String>,
    limit: Option<i64>,
    before: Option<chrono::DateTime<chrono::Utc>>,
    /// only the chats of this project
    project: Option<Uuid>,
    /// with the chats of sub-agents (left out otherwise)
    agents: Option<bool>,
}

pub async fn list(State(state): State<AppState>, CurrentUser(user): CurrentUser, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let pattern =
        q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("%{}%", s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
    type Row = (Uuid, String, bool, Option<Uuid>, chrono::DateTime<chrono::Utc>, Option<Uuid>, Option<String>, bool, bool, Option<Value>, Option<Uuid>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.id, c.title, c.pinned, c.model_id, c.updated_at, c.project_id, p.name,
                EXISTS (SELECT 1 FROM messages m WHERE m.chat_id = c.id AND m.status = 'streaming'),
                c.answered_at IS NOT NULL AND (c.read_at IS NULL OR c.answered_at > c.read_at),
                c.settings->'schedule', c.parent_chat_id
           FROM chats c LEFT JOIN projects p ON p.id = c.project_id
          WHERE c.user_id = $1 AND c.deleted_at IS NULL AND ($5::uuid IS NULL OR c.project_id = $5)
            AND ($6 OR c.parent_chat_id IS NULL)
            AND ($2::text IS NULL OR c.title ILIKE $2 OR EXISTS (SELECT 1 FROM messages m WHERE m.chat_id = c.id AND m.content ILIKE $2))
            AND ($4::timestamptz IS NULL OR c.updated_at < $4)
          ORDER BY c.pinned DESC, c.updated_at DESC LIMIT $3",
    )
    .bind(user.id)
    .bind(pattern)
    .bind(limit)
    .bind(q.before)
    .bind(q.project)
    .bind(q.agents.unwrap_or(false))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!(
        rows.iter()
            .map(|(id, title, pinned, model, at, project, project_name, answering, unread, schedule, parent)| json!({
                // a sub-agent's chat: the chat that started it
                "parentId": parent,
                "id": id, "title": title, "pinned": pinned, "modelId": model, "updatedAt": at, "projectId": project, "project": project_name,
                // an answer is being written / came in since the person last opened the chat
                "answering": answering, "unread": unread,
                // `/schedule`: what it is and when it runs next
                "schedule": schedule.as_ref().map(crate::schedule::summary),
            }))
            .collect::<Vec<_>>()
    )))
}

/// `POST /api/chats/{id}/read`: the person has seen the chat's answers (the chat list stops
/// pointing it out).
pub async fn read(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    own_chat(&state, &user, id).await?;
    sqlx::query("UPDATE chats SET read_at = now() WHERE id = $1").bind(id).execute(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/chats/read`: the person has seen the answers of all their chats.
pub async fn read_all(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<StatusCode> {
    sqlx::query("UPDATE chats SET read_at = now() WHERE user_id = $1 AND deleted_at IS NULL AND answered_at > COALESCE(read_at, '-infinity')")
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/chats/waiting`: the person's chats with a call waiting for them to allow or decline
/// it (on this replica, like the decision itself).
pub async fn waiting(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> Json<Value> {
    let mut chats: Vec<Uuid> = state.approvals.iter().filter(|p| p.user_id == user.id).map(|p| p.chat_id).collect();
    chats.sort();
    chats.dedup();
    Json(json!({ "chats": chats }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CreateChat {
    model_id: Option<Uuid>,
    system_prompt: Option<String>,
    settings: Option<Value>,
    project_id: Option<Uuid>,
}

pub async fn create(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Json(req): Json<CreateChat>) -> ApiResult<Json<ChatRow>> {
    if let Some(m) = req.model_id {
        crate::catalog::for_user(&state, &user, m).await?;
    }
    if let Some(p) = req.project_id {
        crate::routes::projects::can_use(&state, &user, p).await?;
    }
    let id = new_id();
    sqlx::query("INSERT INTO chats (id, user_id, model_id, system_prompt, settings, project_id) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(user.id)
        .bind(req.model_id)
        .bind(req.system_prompt.filter(|s| !s.trim().is_empty()))
        .bind(req.settings.filter(Value::is_object).unwrap_or_else(|| json!({})))
        .bind(req.project_id)
        .execute(&state.db)
        .await?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "chat.created",
        Some(("chat", id.to_string())),
        json!({ "modelId": req.model_id, "projectId": req.project_id }),
    )
    .await;
    Ok(Json(load_chat(&state, id).await?))
}

#[derive(Deserialize)]
pub struct GetQuery {
    /// the `syncedAt` of the copy the app has: only the messages that changed since are sent
    since: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn get(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>, Query(q): Query<GetQuery>) -> ApiResult<Json<Value>> {
    let chat = own_chat(&state, &user, id).await?;
    let project: Option<String> = match chat.project_id {
        Some(p) => sqlx::query_scalar("SELECT name FROM projects WHERE id = $1").bind(p).fetch_optional(&state.db).await?,
        None => None,
    };
    // read before the messages, and a minute back: a change is seen only once its transaction is committed
    let synced_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT now() - interval '1 minute'").fetch_one(&state.db).await?;
    let (messages, ids) = match q.since {
        Some(since) => {
            let changed = load_changed(&state, id, since).await?;
            // every message there is, so that the app notices what it lacks and what is gone
            let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM messages WHERE chat_id = $1").bind(id).fetch_all(&state.db).await?;
            (changed, Some(ids))
        }
        None => (load_messages(&state, id).await?, None),
    };
    let live: Vec<Uuid> = messages.iter().filter(|m| m.status == "streaming" && state.live.contains_key(&m.id)).map(|m| m.id).collect();
    let queue = crate::queue::view(&state, id).await?;
    let parent: Option<String> = match chat.parent_chat_id {
        Some(p) => sqlx::query_scalar("SELECT title FROM chats WHERE id = $1 AND deleted_at IS NULL").bind(p).fetch_optional(&state.db).await?,
        None => None,
    };
    let parent = parent.map(|title| json!({ "id": chat.parent_chat_id, "title": title }));
    let mut out = json!({ "chat": chat, "project": project, "messages": messages, "live": live, "queue": queue, "parent": parent, "syncedAt": synced_at });
    if let Some(ids) = ids {
        out["ids"] = json!(ids);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChat {
    title: Option<String>,
    pinned: Option<bool>,
    model_id: Option<Uuid>,
    system_prompt: Option<String>,
    settings: Option<Value>,
    leaf_id: Option<Uuid>,
    /// moves the chat into a project, or out of its project (`null`)
    #[serde(default, deserialize_with = "present")]
    project_id: Option<Option<Uuid>>,
}

/// Tells a field that is `null` from one that is missing.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

pub async fn update(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateChat>,
) -> ApiResult<Json<ChatRow>> {
    let chat = own_chat(&state, &user, id).await?;
    if let Some(t) = &req.title {
        let t = t.trim();
        if t.is_empty() {
            return Err(ApiError::bad("the title can't be empty"));
        }
        sqlx::query("UPDATE chats SET title = $2 WHERE id = $1").bind(id).bind(t.chars().take(200).collect::<String>()).execute(&state.db).await?;
    }
    if let Some(p) = req.pinned {
        sqlx::query("UPDATE chats SET pinned = $2 WHERE id = $1").bind(id).bind(p).execute(&state.db).await?;
    }
    if let Some(m) = req.model_id {
        crate::catalog::for_user(&state, &user, m).await?;
        sqlx::query("UPDATE chats SET model_id = $2 WHERE id = $1").bind(id).bind(m).execute(&state.db).await?;
    }
    if let Some(s) = &req.system_prompt {
        sqlx::query("UPDATE chats SET system_prompt = $2 WHERE id = $1").bind(id).bind(Some(s.trim()).filter(|s| !s.is_empty())).execute(&state.db).await?;
    }
    if let Some(Value::Object(s)) = &req.settings {
        let mut merged = chat.settings.as_object().cloned().unwrap_or_default();
        // a schedule is set through its own route (`/chats/{id}/schedule`), which checks it
        merged.extend(s.clone().into_iter().filter(|(k, _)| k != crate::schedule::KEY));
        sqlx::query("UPDATE chats SET settings = $2 WHERE id = $1").bind(id).bind(Value::Object(merged)).execute(&state.db).await?;
    }
    if let Some(project) = req.project_id {
        if let Some(p) = project {
            crate::routes::projects::can_use(&state, &user, p).await?;
        }
        // in another project the chat works where that project's chats do
        if project != chat.project_id {
            sqlx::query("UPDATE chats SET settings = settings - 'cloudEnv' WHERE id = $1").bind(id).execute(&state.db).await?;
        }
        sqlx::query("UPDATE chats SET project_id = $2 WHERE id = $1").bind(id).bind(project).execute(&state.db).await?;
    }
    if let Some(leaf) = req.leaf_id {
        let ok: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM messages WHERE id = $1 AND chat_id = $2)").bind(leaf).bind(id).fetch_one(&state.db).await?;
        if !ok {
            return Err(ApiError::bad("that message isn't in this chat"));
        }
        sqlx::query("UPDATE chats SET leaf_id = $2 WHERE id = $1").bind(id).bind(leaf).execute(&state.db).await?;
    }
    Ok(Json(load_chat(&state, id).await?))
}

/// Deleting hides the chat from its owner; it stays available to auditors until the retention
/// period ends (`chatRetentionDays`).
pub async fn delete(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let chat = own_chat(&state, &user, id).await?;
    // with the chats of its sub-agents
    crate::agents::delete_chat(&state, id).await?;
    audit::log(&state, Some(&user), Some(&client), "chat.deleted", Some(("chat", id.to_string())), json!({ "title": chat.title })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    content: String,
    /// the message this one follows (`null`: the start of the chat); editing a message sends
    /// its replacement after the same parent, which starts a new branch
    parent_id: Option<Uuid>,
    model_id: Option<Uuid>,
    web_search: Option<bool>,
    knowledge: Option<bool>,
    /// the tools of the organization's MCP servers
    mcp: Option<bool>,
    effort: Option<String>,
    /// from the desktop app: which tools on the person's computer this answer may use
    desktop: Option<crate::desktop::Wanted>,
    /// work in the person's cloud environment on the server (code tools)
    cloud: Option<bool>,
    /// images and PDFs sent with the message
    #[serde(default)]
    attachments: Vec<AttachmentIn>,
    /// `compact`: summarize the conversation so far instead of answering
    command: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentIn {
    pub(crate) name: String,
    pub(crate) media_type: String,
    /// base64
    pub(crate) data: String,
}

const MAX_ATTACHMENTS: usize = 8;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

/// What models can be given as a file.
pub fn media_allowed(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "application/pdf")
}

/// Checks and decodes what was attached to a message.
pub(crate) fn attachments(model: &crate::catalog::ModelRow, list: &[AttachmentIn]) -> ApiResult<Vec<(String, String, Vec<u8>)>> {
    use base64::Engine;
    if list.is_empty() {
        return Ok(vec![]);
    }
    if list.len() > MAX_ATTACHMENTS {
        return Err(ApiError::bad(format!("at most {MAX_ATTACHMENTS} files per message")));
    }
    if !model.cap("vision") {
        return Err(ApiError::bad("this model can't read images or PDFs; choose another model or remove the files"));
    }
    let mut out = Vec::new();
    let mut total = 0;
    for a in list {
        if !media_allowed(&a.media_type) {
            return Err(ApiError::bad(format!("{}: only images (PNG, JPEG, GIF, WebP) and PDFs can be attached", a.name)));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(a.data.trim()).map_err(|_| ApiError::bad(format!("{}: not valid base64", a.name)))?;
        let limit = if a.media_type == "application/pdf" { MAX_ATTACHMENT_BYTES } else { MAX_IMAGE_BYTES };
        total += bytes.len();
        if bytes.is_empty() || bytes.len() > limit || total > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::bad(format!("{}: too large (images up to 5 MB, 20 MB per message)", a.name)));
        }
        let name: String = a.name.trim().chars().filter(|c| !c.is_control()).take(200).collect();
        out.push((if name.is_empty() { "file".to_string() } else { name }, a.media_type.clone(), bytes));
    }
    Ok(out)
}

/// `GET /api/attachments/{id}`: a file of one of the person's own messages.
pub async fn attachment(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let row: Option<(String, String, Vec<u8>)> = sqlx::query_as(
        "SELECT a.name, a.media_type, a.data FROM attachments a JOIN messages m ON m.id = a.message_id JOIN chats c ON c.id = m.chat_id
          WHERE a.id = $1 AND c.user_id = $2 AND c.deleted_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    let (_, media_type, data) = row.ok_or(ApiError::NotFound("file"))?;
    use axum::http::header;
    // only the types we accepted, and never rendered as a page of our origin
    let common = [
        (header::CONTENT_TYPE, media_type),
        (header::CONTENT_DISPOSITION, "inline".to_string()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'".to_string()),
        (header::CACHE_CONTROL, "private, max-age=86400".to_string()),
        (header::ACCEPT_RANGES, "bytes".to_string()),
    ];
    // a part of it, as players ask for (Safari plays videos only so)
    let wanted = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    match wanted.map(|r| byte_range(r, data.len())) {
        Some(Some((start, end))) => {
            let range = [(header::CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))];
            Ok((axum::http::StatusCode::PARTIAL_CONTENT, common, range, data[start..=end].to_vec()).into_response())
        }
        Some(None) => {
            let range = [(header::CONTENT_RANGE, format!("bytes */{}", data.len()))];
            Ok((axum::http::StatusCode::RANGE_NOT_SATISFIABLE, common, range).into_response())
        }
        None => Ok((common, data).into_response()),
    }
}

/// One range of `Range: bytes=…` (`a-b`, `a-`, `-n`) in a file of `len` bytes, as first and last
/// byte; None when it can't be served.
fn byte_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        let n: usize = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: usize = a.parse().ok()?;
        let end = if b.is_empty() { len - 1 } else { b.parse::<usize>().ok()?.min(len - 1) };
        (start, end)
    };
    (start <= end && start < len).then_some((start, end))
}

/// `POST /api/chats/{id}/messages`: sends a message and streams the answer (SSE).
pub async fn send(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    MaybeDevice(device): MaybeDevice,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<SendRequest>,
) -> ApiResult<Response> {
    let chat = own_chat(&state, &user, id).await?;
    let content = req.content.trim_end().to_string();
    if content.trim().is_empty() && req.attachments.is_empty() {
        return Err(ApiError::bad("the message is empty"));
    }
    let command = req.command.as_deref().map(str::trim).filter(|c| !c.is_empty());
    if command.is_some_and(|c| c != "compact") {
        return Err(ApiError::bad("unknown command"));
    }
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(ApiError::bad(format!("the message is too long (at most {MAX_MESSAGE_CHARS} characters)")));
    }
    if let Some(p) = req.parent_id {
        let m = load_message(&state, p).await?;
        if m.chat_id != id {
            return Err(ApiError::bad("the parent message isn't in this chat"));
        }
        if m.role != "assistant" {
            return Err(ApiError::bad("a message follows an answer"));
        }
        if m.status == "streaming" {
            return Err(ApiError::Conflict("wait for the answer to finish".into()));
        }
    }
    let settings = crate::settings::load(&state).await?;
    let model_id = req.model_id.or(chat.model_id).or(settings.default_model_id).ok_or_else(|| ApiError::bad("choose a model"))?;
    let model = crate::catalog::for_user(&state, &user, model_id).await?;
    crate::usage::check(&state, &user, &settings).await?;
    let files = attachments(&model, &req.attachments)?;
    let mut tx = state.db.begin().await?;
    let (user_msg, assistant_msg, files) = insert_turn(&mut tx, id, req.parent_id, &content, files, &model).await?;
    let web = req.web_search.unwrap_or(false);
    let knowledge = req.knowledge.unwrap_or(false);
    let mcp = req.mcp.unwrap_or(false);
    let cloud = req.cloud.unwrap_or(false) || req.desktop.as_ref().is_some_and(|d| d.cloud);
    set_leaf(&mut tx, &chat, assistant_msg, &model, web, knowledge, mcp, cloud).await?;
    tx.commit().await?;
    let full = settings.audit_content == "full";
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "chat.prompt",
        Some(("chat", id.to_string())),
        json!({ "messageId": user_msg, "model": model.model, "modelId": model.id, "webSearch": web, "edit": req.parent_id.is_none() && chat.leaf_id.is_some(),
                "chars": content.chars().count(), "content": full.then_some(&content),
                "attachments": files.iter().map(|f| json!({ "name": f.1, "mediaType": f.2, "size": f.3.len() })).collect::<Vec<_>>(), "command": command }),
    )
    .await;
    let title_after = req.parent_id.is_none() && chat.title == "New chat" && command.is_none();
    let desktop = desktop_session(&state, &user, device, req.desktop.as_ref()).await;
    let command = command.map(String::from);
    stream_answer(&state, user, client, settings, &chat, model, user_msg, assistant_msg, web, knowledge, mcp, cloud, req.effort, title_after, desktop, command)
        .await
}

/// Writes the person's message (with its files) after `parent` and the answer's placeholder after
/// it; the ids of both and the files as stored.
pub(crate) async fn insert_turn(
    tx: &mut sqlx::PgConnection,
    chat_id: Uuid,
    parent: Option<Uuid>,
    content: &str,
    files: Vec<(String, String, Vec<u8>)>,
    model: &crate::catalog::ModelRow,
) -> ApiResult<(Uuid, Uuid, Vec<(Uuid, String, String, Vec<u8>)>)> {
    let user_msg = new_id();
    let assistant_msg = new_id();
    let files: Vec<(Uuid, String, String, Vec<u8>)> = files.into_iter().map(|(name, kind, data)| (new_id(), name, kind, data)).collect();
    let parts: Vec<Value> =
        files.iter().map(|(fid, name, kind, data)| json!({ "type": "attachment", "id": fid, "name": name, "mediaType": kind, "size": data.len() })).collect();
    sqlx::query("INSERT INTO messages (id, chat_id, parent_id, role, content, parts) VALUES ($1, $2, $3, 'user', $4, $5)")
        .bind(user_msg)
        .bind(chat_id)
        .bind(parent)
        .bind(content)
        .bind(Value::Array(parts))
        .execute(&mut *tx)
        .await?;
    for (fid, name, kind, data) in &files {
        sqlx::query("INSERT INTO attachments (id, message_id, name, media_type, size_bytes, data) VALUES ($1, $2, $3, $4, $5, $6)")
            .bind(fid)
            .bind(user_msg)
            .bind(name)
            .bind(kind)
            .bind(data.len() as i32)
            .bind(data)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("INSERT INTO messages (id, chat_id, parent_id, role, model_id, model_name, status, created_at) VALUES ($1, $2, $3, 'assistant', $4, $5, 'streaming', now() + interval '1 millisecond')")
        .bind(assistant_msg)
        .bind(chat_id)
        .bind(user_msg)
        .bind(model.id)
        .bind(&model.model)
        .execute(&mut *tx)
        .await?;
    Ok((user_msg, assistant_msg, files))
}

/// The chat goes on at the new answer, with the model and tools it was asked with.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn set_leaf(
    tx: &mut sqlx::PgConnection,
    chat: &ChatRow,
    assistant_msg: Uuid,
    model: &crate::catalog::ModelRow,
    web: bool,
    knowledge: bool,
    mcp: bool,
    cloud: bool,
) -> ApiResult<()> {
    let mut chat_settings = chat.settings.as_object().cloned().unwrap_or_default();
    chat_settings.insert("webSearch".into(), json!(web));
    chat_settings.insert("knowledge".into(), json!(knowledge));
    chat_settings.insert("mcp".into(), json!(mcp));
    chat_settings.insert("cloud".into(), json!(cloud));
    sqlx::query("UPDATE chats SET leaf_id = $2, model_id = $3, settings = $4, updated_at = now() WHERE id = $1")
        .bind(chat.id)
        .bind(assistant_msg)
        .bind(model.id)
        .bind(Value::Object(chat_settings))
        .execute(&mut *tx)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateRequest {
    /// the user message to answer again
    message_id: Uuid,
    model_id: Option<Uuid>,
    web_search: Option<bool>,
    knowledge: Option<bool>,
    mcp: Option<bool>,
    cloud: Option<bool>,
    effort: Option<String>,
    desktop: Option<crate::desktop::Wanted>,
}

/// The tools of the person's desktop app for an answer: only for requests the app itself made.
async fn desktop_session(state: &AppState, user: &User, device: Option<Uuid>, wanted: Option<&crate::desktop::Wanted>) -> Option<crate::desktop::Session> {
    crate::desktop::session(state, user, device?, wanted?).await
}

/// `POST /api/chats/{id}/regenerate`: another answer to a message (a new branch).
pub async fn regenerate(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    MaybeDevice(device): MaybeDevice,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<RegenerateRequest>,
) -> ApiResult<Response> {
    let chat = own_chat(&state, &user, id).await?;
    let m = load_message(&state, req.message_id).await?;
    if m.chat_id != id || m.role != "user" {
        return Err(ApiError::bad("choose a message of yours in this chat"));
    }
    let settings = crate::settings::load(&state).await?;
    let model_id = req.model_id.or(chat.model_id).or(settings.default_model_id).ok_or_else(|| ApiError::bad("choose a model"))?;
    let model = crate::catalog::for_user(&state, &user, model_id).await?;
    crate::usage::check(&state, &user, &settings).await?;
    let assistant_msg = new_id();
    sqlx::query("INSERT INTO messages (id, chat_id, parent_id, role, model_id, model_name, status) VALUES ($1, $2, $3, 'assistant', $4, $5, 'streaming')")
        .bind(assistant_msg)
        .bind(id)
        .bind(m.id)
        .bind(model.id)
        .bind(&model.model)
        .execute(&state.db)
        .await?;
    sqlx::query("UPDATE chats SET leaf_id = $2, model_id = $3, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(assistant_msg)
        .bind(model.id)
        .execute(&state.db)
        .await?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "chat.regenerate",
        Some(("chat", id.to_string())),
        json!({ "messageId": m.id, "model": model.model, "modelId": model.id }),
    )
    .await;
    let web = req.web_search.unwrap_or_else(|| chat.settings["webSearch"].as_bool().unwrap_or(false));
    let knowledge = req.knowledge.unwrap_or_else(|| chat.settings["knowledge"].as_bool().unwrap_or(false));
    let mcp = req.mcp.unwrap_or_else(|| chat.settings["mcp"].as_bool().unwrap_or(false));
    let cloud = match (&req.desktop, req.cloud) {
        (Some(d), c) => d.cloud || c.unwrap_or(false),
        (None, Some(c)) => c,
        (None, None) => chat.settings["cloud"].as_bool().unwrap_or(false),
    };
    let desktop = desktop_session(&state, &user, device, req.desktop.as_ref()).await;
    stream_answer(&state, user, client, settings, &chat, model, m.id, assistant_msg, web, knowledge, mcp, cloud, req.effort, false, desktop, None).await
}

async fn stream_answer(
    state: &AppState,
    user: User,
    client: Client,
    settings: crate::settings::Settings,
    chat: &ChatRow,
    model: crate::catalog::ModelRow,
    user_msg: Uuid,
    assistant_msg: Uuid,
    web: bool,
    knowledge: bool,
    mcp: bool,
    cloud: bool,
    effort: Option<String>,
    title_after: bool,
    desktop: Option<crate::desktop::Session>,
    command: Option<String>,
) -> ApiResult<Response> {
    let first = json!({
        "type": "start",
        "userMessage": load_message(state, user_msg).await?,
        "assistantMessage": load_message(state, assistant_msg).await?,
    });
    let job =
        answer_job(state, user, client, settings, chat, model, user_msg, assistant_msg, web, knowledge, mcp, cloud, effort, title_after, desktop, command)
            .await;
    let (hub, _snap, seq, rx) = chat::start(job);
    let stream = chat::sse_stream(hub, vec![first], seq, rx);
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()).into_response())
}

/// What an answer needs (with the cloud environment, when it was asked for).
pub(crate) async fn answer_job(
    state: &AppState,
    user: User,
    client: Client,
    settings: crate::settings::Settings,
    chat: &ChatRow,
    model: crate::catalog::ModelRow,
    user_msg: Uuid,
    assistant_msg: Uuid,
    web: bool,
    knowledge: bool,
    mcp: bool,
    cloud: bool,
    effort: Option<String>,
    title_after: bool,
    desktop: Option<crate::desktop::Session>,
    command: Option<String>,
) -> Job {
    // the chat's own level was chosen for a Claude model: other models may refuse it
    let takes_effort = matches!(model.kind(), crate::llm::Kind::Anthropic | crate::llm::Kind::ClaudeCode) && model.cap("reasoning");
    let effort = effort
        .or_else(|| chat.settings["effort"].as_str().filter(|_| takes_effort).map(String::from))
        .filter(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max"));
    let project = crate::routes::projects::context(state, &user, chat.project_id).await;
    // the code tools in the cloud environment (none for a summary of the conversation)
    let wants_cloud = cloud && command.is_none() && model.cap("tools");
    // in the environment the chat worked in before (or the person chose for it), so its files stay at hand
    let chosen = chat.settings["cloudEnv"].as_str().and_then(|s| s.parse::<Uuid>().ok());
    let cloud_session = if wants_cloud { crate::cloud::session(state, &user, project.as_ref(), desktop.clone(), chosen).await } else { None };
    if let Some(env) = cloud_session.as_ref().and_then(|s| s.cloud.as_ref()).map(|c| c.env_id()).filter(|e| Some(*e) != chosen) {
        let _ = sqlx::query("UPDATE chats SET settings = jsonb_set(settings, '{cloudEnv}', to_jsonb($2::text)) WHERE id = $1")
            .bind(chat.id)
            .bind(env.to_string())
            .execute(&state.db)
            .await;
    }
    let cloud_unavailable = wants_cloud && cloud_session.is_none();
    if cloud_unavailable {
        tracing::warn!(user = %user.id, "a cloud environment was asked for but couldn't be given to the answer");
    }
    // (a summary of the conversation needs no hosts)
    let mut desktop = cloud_session.or(desktop).map(|s| if command.is_none() { s.with_bridge(state, user.id) } else { s });
    let agent = crate::agents::ctx(chat, &settings);
    // an agent with a git worktree of its own works there
    if let Some((rel, _)) = agent.as_ref().and_then(|a| a.worktree.as_ref())
        && let Some(s) = desktop.as_mut()
        && let Some(target) = s.cloud.clone()
    {
        s.cloud = Some(std::sync::Arc::new(target.in_worktree(rel)));
    }
    Job {
        state: state.clone(),
        user,
        client,
        settings,
        chat_id: chat.id,
        model,
        user_msg,
        assistant_msg,
        web,
        knowledge,
        mcp,
        chat_system: chat.system_prompt.clone(),
        project,
        effort,
        title_after,
        desktop,
        cloud_unavailable,
        command,
        mail_grant: None,
        agent,
    }
}

/// `/continue`: until this time, "continue" is sent whenever an answer of the chat ends
/// (`settings.continueUntil`), so that long work goes on unattended.
pub fn continue_until(settings: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    let t = chrono::DateTime::parse_from_rfc3339(settings["continueUntil"].as_str()?).ok()?.with_timezone(&chrono::Utc);
    (t > chrono::Utc::now()).then_some(t)
}

/// What `/continue` sends.
const CONTINUE_TEXT: &str = "continue";
/// The pause before "continue" goes out: short after an answer that ended, longer after one
/// that failed (a provider that is down isn't asked again at once).
const CONTINUE_AFTER_DONE: std::time::Duration = std::time::Duration::from_secs(10);
const CONTINUE_AFTER_ERROR: std::time::Duration = std::time::Duration::from_secs(60);

/// An answer ended: with `/continue` on for its chat, "continue" is sent after it a little later
/// (unless the person stopped it, wrote something themselves or turned `/continue` off).
pub fn after_answer(state: AppState, user: User, client: Client, chat_id: Uuid, answer: Uuid) {
    tokio::spawn(async move {
        if let Err(e) = continue_after(&state, user, client, chat_id, answer).await {
            tracing::warn!(chat = %chat_id, "/continue couldn't send \"continue\": {e}");
            let _ = sqlx::query("UPDATE chats SET settings = settings - 'continueUntil' WHERE id = $1").bind(chat_id).execute(&state.db).await;
        }
    });
}

/// Whether "continue" may follow this answer now.
async fn continues(state: &AppState, chat_id: Uuid, answer: Uuid) -> ApiResult<Option<(ChatRow, MessageRow)>> {
    if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    let chat = load_chat(state, chat_id).await?;
    if chat.deleted_at.is_some() || continue_until(&chat.settings).is_none() || chat.leaf_id != Some(answer) {
        return Ok(None);
    }
    let m = load_message(state, answer).await?;
    if m.role != "assistant" || matches!(m.status.as_str(), "streaming" | "stopped") {
        return Ok(None);
    }
    Ok(Some((chat, m)))
}

async fn continue_after(state: &AppState, user: User, client: Client, chat_id: Uuid, answer: Uuid) -> ApiResult<()> {
    let Some((_, m)) = continues(state, chat_id, answer).await? else { return Ok(()) };
    tokio::time::sleep(if m.status == "complete" { CONTINUE_AFTER_DONE } else { CONTINUE_AFTER_ERROR }).await;
    let Some((chat, _)) = continues(state, chat_id, answer).await? else { return Ok(()) };
    send_unattended(state, user, client, &chat, Some(answer), CONTINUE_TEXT, "continue", None).await?;
    Ok(())
}

/// Sends `text` as the person's message after `parent` (the chat's current end) and starts the
/// answer, with the chat's settings, without a browser: for `/continue` and `/schedule`. `false`
/// when the chat went on meanwhile (the person, or another replica). `mail_grant`: what the mail
/// tools do without asking in this answer.
#[allow(clippy::too_many_arguments)]
pub async fn send_unattended(
    state: &AppState,
    user: User,
    client: Client,
    chat: &ChatRow,
    parent: Option<Uuid>,
    text: &str,
    command: &str,
    mail_grant: Option<crate::user_connectors::MailGrant>,
) -> ApiResult<bool> {
    Ok(send_unattended_with(state, user, client, chat, parent, text, command, mail_grant, None).await?.is_some())
}

/// [`send_unattended`] with the tools of a computer or cloud environment (`desktop`: an agent
/// inherits those of the answer that started it); returns the answer's id.
#[allow(clippy::too_many_arguments)]
pub async fn send_unattended_with(
    state: &AppState,
    user: User,
    client: Client,
    chat: &ChatRow,
    parent: Option<Uuid>,
    text: &str,
    command: &str,
    mail_grant: Option<crate::user_connectors::MailGrant>,
    desktop: Option<crate::desktop::Session>,
) -> ApiResult<Option<Uuid>> {
    let chat_id = chat.id;
    let settings = crate::settings::load(state).await?;
    let model_id = chat.model_id.or(settings.default_model_id).ok_or_else(|| ApiError::bad("choose a model"))?;
    let model = crate::catalog::for_user(state, &user, model_id).await?;
    crate::usage::check(state, &user, &settings).await?;
    let user_msg = new_id();
    let assistant_msg = new_id();
    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO messages (id, chat_id, parent_id, role, content) VALUES ($1, $2, $3, 'user', $4)")
        .bind(user_msg)
        .bind(chat_id)
        .bind(parent)
        .bind(text)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO messages (id, chat_id, parent_id, role, model_id, model_name, status, created_at) VALUES ($1, $2, $3, 'assistant', $4, $5, 'streaming', now() + interval '1 millisecond')")
        .bind(assistant_msg)
        .bind(chat_id)
        .bind(user_msg)
        .bind(model.id)
        .bind(&model.model)
        .execute(&mut *tx)
        .await?;
    // only if nobody went on meanwhile (the person, or another replica)
    let claimed = sqlx::query("UPDATE chats SET leaf_id = $3, updated_at = now() WHERE id = $1 AND leaf_id IS NOT DISTINCT FROM $2")
        .bind(chat_id)
        .bind(parent)
        .bind(assistant_msg)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if claimed != 1 {
        return Ok(None);
    }
    tx.commit().await?;
    audit::log(
        state,
        Some(&user),
        Some(&client),
        "chat.prompt",
        Some(("chat", chat_id.to_string())),
        json!({ "messageId": user_msg, "model": model.model, "modelId": model.id, "chars": text.chars().count(),
                "content": (settings.audit_content == "full").then_some(text), "command": command }),
    )
    .await;
    let s = &chat.settings;
    let flag = |k: &str| s[k].as_bool().unwrap_or(false);
    let (web, knowledge, mcp, cloud) = (flag("webSearch"), flag("knowledge"), flag("mcp"), flag("cloud"));
    let title_after = parent.is_none() && chat.title == "New chat";
    let mut job =
        answer_job(state, user, client, settings, chat, model, user_msg, assistant_msg, web, knowledge, mcp, cloud, None, title_after, desktop, None).await;
    job.mail_grant = mail_grant;
    chat::start(job);
    Ok(Some(assistant_msg))
}

/// After a restart: the chats with `/continue` on go on where they were left.
pub async fn resume_continues(state: &AppState) -> anyhow::Result<()> {
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.id, c.user_id, c.leaf_id FROM chats c JOIN users u ON u.id = c.user_id
          WHERE c.deleted_at IS NULL AND c.leaf_id IS NOT NULL AND u.status = 'active' AND c.settings ? 'continueUntil'",
    )
    .fetch_all(&state.db)
    .await?;
    for (chat_id, user_id, leaf) in rows {
        let user: User = sqlx::query_as("SELECT id, email, name, role, status FROM users WHERE id = $1").bind(user_id).fetch_one(&state.db).await?;
        after_answer(state.clone(), user, Client::default(), chat_id, leaf);
    }
    Ok(())
}

/// `GET /api/messages/{id}/stream`: follow an answer that is being written (e.g. after a reload).
pub async fn follow(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let m = load_message(&state, id).await?;
    own_chat(&state, &user, m.chat_id).await?;
    let hub = state.live.get(&id).map(|l| l.hub.clone());
    match hub {
        Some(hub) => {
            let (snap, seq, rx) = hub.subscribe();
            Ok(Sse::new(chat::sse_stream(hub, vec![snap], seq, rx)).keep_alive(KeepAlive::default()).into_response())
        }
        None => {
            // already finished (or on another replica): the stored state
            let events = vec![json!({ "type": "done", "message": m }), json!({ "type": "end" })];
            let stream =
                futures::stream::iter(events.into_iter().map(|e| Ok::<_, std::convert::Infallible>(axum::response::sse::Event::default().data(e.to_string()))));
            Ok(Sse::new(stream).into_response())
        }
    }
}

/// `POST /api/messages/{id}/stop`
pub async fn stop(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let live = state.live.get(&id).map(|l| (l.user_id, l.cancel.clone()));
    match live {
        Some((owner, cancel)) if owner == user.id => {
            // what was queued waits for the person (before the answer ends and would send it)
            if let Ok(m) = load_message(&state, id).await {
                crate::queue::hold(&state, m.chat_id, "stopped").await;
            }
            cancel.cancel();
            Ok(StatusCode::NO_CONTENT)
        }
        Some(_) => Err(ApiError::NotFound("message")),
        None => Ok(StatusCode::NO_CONTENT),
    }
}

/// Models the person may use.
pub async fn models(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Value>> {
    let ms = crate::catalog::chat_models(&state, &user).await?;
    let s = crate::settings::load(&state).await?;
    Ok(Json(json!(
        ms.iter()
            .map(|m| json!({
                "id": m.id, "name": m.display_name, "model": m.model, "description": m.description, "provider": m.provider_name,
                "kind": m.provider_kind, "contextWindow": m.context_window,
                "inputPrice": m.input_price, "outputPrice": m.output_price,
                "tools": m.cap("tools"), "vision": m.cap("vision"), "reasoning": m.cap("reasoning"),
                "effort": m.param_str("effort"),
                "webSearch": m.cap("tools") && (s.web_search.engine != "none" || (s.web_search.claude_native && m.provider_kind == "anthropic")),
            }))
            .collect::<Vec<_>>()
    )))
}

#[cfg(test)]
mod range_tests {
    use super::byte_range;

    #[test]
    fn ranges() {
        assert_eq!(byte_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(byte_range("bytes=0-1", 10), Some((0, 1)));
        assert_eq!(byte_range("bytes=4-99", 10), Some((4, 9)));
        assert_eq!(byte_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(byte_range("bytes=10-", 10), None);
        assert_eq!(byte_range("bytes=5-2", 10), None);
        assert_eq!(byte_range("bytes=0-1,4-5", 10), None);
        assert_eq!(byte_range("items=0-1", 10), None);
    }
}
