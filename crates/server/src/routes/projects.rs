//! Projects: chats that belong together, with instructions and reference files the model
//! gets with every message. A project belongs to the person who made it; they can share it
//! with everyone or with groups. Sharing gives others the instructions and files to start
//! chats of their own with; nobody sees another person's chats.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::audit;
use crate::auth::{Client, CurrentUser, User};
use crate::error::{ApiError, ApiResult};
use crate::llm::Media;

const MAX_FILES: i64 = 40;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// images and PDFs of one project together: they travel with every message
const MAX_MEDIA_BYTES: i64 = 20 * 1024 * 1024;
/// text of one project together (about 100,000 tokens)
pub const MAX_TEXT_CHARS: i64 = 400_000;
const MAX_INSTRUCTIONS_CHARS: usize = 50_000;

/// The projects a person can see: their own and those shared with them.
pub(crate) const VISIBLE: &str = "(p.user_id = $1 OR p.access = 'everyone' OR (p.access = 'groups' AND EXISTS (
    SELECT 1 FROM project_groups pg JOIN group_members gm ON gm.group_id = pg.group_id WHERE pg.project_id = p.id AND gm.user_id = $1)))";

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    user_id: Uuid,
    name: String,
    description: String,
    instructions: String,
    access: String,
    updated_at: chrono::DateTime<chrono::Utc>,
    owner: String,
    git_url: Option<String>,
    env_id: Option<Uuid>,
}

const COLUMNS: &str = "p.id, p.user_id, p.name, p.description, p.instructions, p.access, p.updated_at, u.name AS owner, p.git_url, p.env_id";

async fn visible(state: &AppState, user: &User, id: Uuid) -> ApiResult<Row> {
    sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!("SELECT {COLUMNS} FROM projects p JOIN users u ON u.id = p.user_id WHERE p.id = $2 AND {VISIBLE}")))
        .bind(user.id)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound("project"))
}

/// A project the person may change: their own.
async fn own(state: &AppState, user: &User, id: Uuid) -> ApiResult<Row> {
    let p = visible(state, user, id).await?;
    if p.user_id != user.id {
        return Err(ApiError::Denied("only the person who made a project can change it".into()));
    }
    Ok(p)
}

/// Whether the person can use this project for a chat.
pub async fn can_use(state: &AppState, user: &User, id: Uuid) -> ApiResult<()> {
    visible(state, user, id).await.map(|_| ())
}

/// What a person chose for their own chats in a project.
#[derive(Debug, Clone, Default)]
pub struct Prefs {
    /// new chats start with Server on (their cloud environment)
    pub cloud_default: bool,
    /// the cloud environment their chats in it work in, instead of the project's
    pub env_id: Option<Uuid>,
    /// what runs in the cloud environment without asking them first
    pub auto: crate::cloud::auto::Auto,
    /// which calls of MCP servers run without asking them first
    pub mcp: crate::mcp::Choices,
}

/// An environment named for a project (`""`: none): one the person may work in.
async fn chosen_env(state: &AppState, user: &User, id: &str) -> ApiResult<Option<Uuid>> {
    if id.trim().is_empty() {
        return Ok(None);
    }
    let id: Uuid = id.trim().parse().map_err(|_| ApiError::bad("choose one of your environments"))?;
    let cfg = crate::cloud::config(state).await;
    crate::cloud::usable(state, user.id, &cfg, id)
        .await
        .map(|e| Some(e.id))
        .ok_or_else(|| ApiError::bad("choose an environment of yours or one shared with you"))
}

impl Prefs {
    fn json(&self) -> Value {
        json!({
            "cloudDefault": self.cloud_default, "envId": self.env_id, "autoFiles": self.auto.files,
            "autoCommands": if self.auto.commands.is_empty() { "none" } else { self.auto.commands.as_str() }, "autoAllow": self.auto.allow,
            "autoMcp": self.mcp,
        })
    }
}

async fn prefs(state: &AppState, user: Uuid, project: Uuid) -> Result<Prefs, sqlx::Error> {
    #[allow(clippy::type_complexity)]
    let row: Option<(bool, bool, String, Vec<String>, Option<Uuid>, Value)> = sqlx::query_as(
        "SELECT cloud_default, auto_files, auto_commands, auto_allow, env_id, auto_mcp FROM project_prefs WHERE project_id = $1 AND user_id = $2",
    )
    .bind(project)
    .bind(user)
    .fetch_optional(&state.db)
    .await?;
    Ok(row
        .map(|(cloud_default, files, commands, allow, env_id, mcp)| Prefs {
            cloud_default,
            env_id,
            auto: crate::cloud::auto::Auto { files, commands, allow },
            mcp: clean_mcp(serde_json::from_value(mcp).unwrap_or_default()),
        })
        .unwrap_or_default())
}

/// Keeps the choices that let something run (`read`, `all`); the others are the default, asking.
fn clean_mcp(choices: crate::mcp::Choices) -> crate::mcp::Choices {
    choices.into_iter().filter(|(_, c)| matches!(c.as_str(), "read" | "all")).take(crate::mcp::MAX_CHOICES).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefsIn {
    cloud_default: Option<bool>,
    /// the environment their chats in the project work in (`""`: the project's, or their default)
    env_id: Option<String>,
    auto_files: Option<bool>,
    auto_commands: Option<String>,
    auto_allow: Option<Vec<String>>,
    /// per MCP server (its id): ask, read or all; the servers not given keep their choice
    auto_mcp: Option<std::collections::BTreeMap<Uuid, String>>,
}

/// `PUT /api/projects/{id}/prefs`: what the person wants for their own chats in the project
/// (everyone who can see it; what isn't given stays).
pub async fn set_prefs(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<PrefsIn>,
) -> ApiResult<Json<Value>> {
    let p = visible(&state, &user, id).await?;
    let mut now = prefs(&state, user.id, id).await?;
    if let Some(b) = req.cloud_default {
        now.cloud_default = b;
    }
    if let Some(e) = &req.env_id {
        now.env_id = chosen_env(&state, &user, e).await?;
    }
    if let Some(b) = req.auto_files {
        now.auto.files = b;
    }
    if let Some(c) = req.auto_commands {
        if !matches!(c.as_str(), "none" | "listed" | "all") {
            return Err(ApiError::bad("autoCommands is none, listed or all"));
        }
        now.auto.commands = c;
    }
    if let Some(a) = &req.auto_allow {
        if a.len() > 1000 {
            return Err(ApiError::bad("too many commands"));
        }
        now.auto.allow = crate::cloud::auto::clean_rules(a);
    }
    if let Some(m) = req.auto_mcp {
        if m.len() > crate::mcp::MAX_CHOICES {
            return Err(ApiError::bad("too many MCP servers"));
        }
        if m.values().any(|c| !matches!(c.as_str(), "ask" | "read" | "all")) {
            return Err(ApiError::bad("autoMcp choices are ask, read or all"));
        }
        now.mcp.extend(m);
        now.mcp = clean_mcp(std::mem::take(&mut now.mcp));
    }
    if now.auto.commands.is_empty() {
        now.auto.commands = "none".into();
    }
    sqlx::query(
        "INSERT INTO project_prefs (project_id, user_id, cloud_default, auto_files, auto_commands, auto_allow, env_id, auto_mcp) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (project_id, user_id) DO UPDATE
            SET cloud_default = $3, auto_files = $4, auto_commands = $5, auto_allow = $6, env_id = $7, auto_mcp = $8, updated_at = now()",
    )
    .bind(id)
    .bind(user.id)
    .bind(now.cloud_default)
    .bind(now.auto.files)
    .bind(&now.auto.commands)
    .bind(&now.auto.allow)
    .bind(now.env_id)
    .bind(json!(now.mcp))
    .execute(&state.db)
    .await?;
    let mut detail = now.json();
    detail["name"] = json!(p.name);
    audit::log(&state, Some(&user), Some(&client), "project.prefs", Some(("project", id.to_string())), detail).await;
    self::detail(&state, &user, p).await
}

/// `GET /api/projects`: the person's projects and those shared with them.
pub async fn list(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Value>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        Uuid,
        Uuid,
        String,
        String,
        String,
        chrono::DateTime<chrono::Utc>,
        String,
        i64,
        Option<chrono::DateTime<chrono::Utc>>,
        i64,
        bool,
        Option<Uuid>,
        Option<Uuid>,
    )> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT p.id, p.user_id, p.name, p.description, p.access, p.updated_at, u.name,
                c.n, c.last,
                (SELECT count(*) FROM project_files f WHERE f.project_id = p.id),
                coalesce((SELECT pp.cloud_default FROM project_prefs pp WHERE pp.project_id = p.id AND pp.user_id = $1), false),
                p.env_id, (SELECT pp.env_id FROM project_prefs pp WHERE pp.project_id = p.id AND pp.user_id = $1)
           FROM projects p JOIN users u ON u.id = p.user_id
           CROSS JOIN LATERAL (SELECT count(*) AS n, max(c.updated_at) AS last FROM chats c
                WHERE c.project_id = p.id AND c.user_id = $1 AND c.deleted_at IS NULL) c
          WHERE {VISIBLE} ORDER BY lower(p.name), p.id"
    )))
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!(
        rows.into_iter()
            .map(|(id, owner_id, name, description, access, updated, owner, chats, last_chat, files, cloud_default, env, my_env)| json!({
                "id": id, "name": name, "description": description, "access": access, "updatedAt": updated,
                "mine": owner_id == user.id, "owner": owner, "chats": chats, "lastChatAt": last_chat, "files": files,
                "cloudDefault": cloud_default, "envId": env, "myEnvId": my_env,
            }))
            .collect::<Vec<_>>()
    )))
}

/// The groups a person can share with: administrators all of them, others their own.
pub(crate) async fn shareable_groups(state: &AppState, user: &User) -> ApiResult<Vec<(Uuid, String)>> {
    Ok(sqlx::query_as(
        "SELECT g.id, g.name FROM groups g WHERE $2 OR EXISTS (SELECT 1 FROM group_members gm WHERE gm.group_id = g.id AND gm.user_id = $1) ORDER BY g.name",
    )
    .bind(user.id)
    .bind(user.is_admin())
    .fetch_all(&state.db)
    .await?)
}

async fn detail(state: &AppState, user: &User, p: Row) -> ApiResult<Json<Value>> {
    let files: Vec<(Uuid, String, String, i32, Option<i32>, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT id, name, media_type, size_bytes, chars, created_at FROM project_files WHERE project_id = $1 ORDER BY created_at, id")
            .bind(p.id)
            .fetch_all(&state.db)
            .await?;
    let mine = p.user_id == user.id;
    let mut out = json!({
        "id": p.id, "name": p.name, "description": p.description, "instructions": p.instructions, "access": p.access, "updatedAt": p.updated_at,
        "mine": mine, "owner": p.owner, "gitUrl": p.git_url, "envId": p.env_id,
        "files": files.iter().map(|(id, name, kind, size, chars, at)| json!({
            "id": id, "name": name, "mediaType": kind, "size": size, "chars": chars, "createdAt": at,
        })).collect::<Vec<_>>(),
        "limits": { "files": MAX_FILES, "textChars": MAX_TEXT_CHARS, "mediaBytes": MAX_MEDIA_BYTES },
        "prefs": prefs(state, user.id, p.id).await?.json(),
    });
    if mine {
        let groups: Vec<Uuid> = sqlx::query_scalar("SELECT group_id FROM project_groups WHERE project_id = $1").bind(p.id).fetch_all(&state.db).await?;
        out["groupIds"] = json!(groups);
        out["groups"] = json!(shareable_groups(state, user).await?.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>());
    }
    Ok(Json(out))
}

/// `GET /api/projects/{id}`
pub async fn get(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let p = visible(&state, &user, id).await?;
    detail(&state, &user, p).await
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Body {
    name: Option<String>,
    description: Option<String>,
    instructions: Option<String>,
    access: Option<String>,
    group_ids: Option<Vec<Uuid>>,
    /// the repository cloned into the project's folder in a cloud environment (`""`: none)
    git_url: Option<String>,
    /// the cloud environment the project's chats work in (`""`: each person's own default)
    env_id: Option<String>,
}

/// A repository URL git can clone without asking (https, ssh, git@host:path).
fn clean_git_url(u: &str) -> ApiResult<Option<String>> {
    let u = u.trim();
    if u.is_empty() {
        return Ok(None);
    }
    let scp = u.split_once(':').is_some_and(|(host, path)| host.contains('@') && !host.contains('/') && !path.is_empty() && !path.starts_with("//"));
    let url = url::Url::parse(u).ok().filter(|x| matches!(x.scheme(), "https" | "http" | "ssh" | "git") && x.host_str().is_some());
    if u.len() > 500 || u.starts_with('-') || u.chars().any(|c| c.is_whitespace() || c.is_control()) || !(scp || url.is_some()) {
        return Err(ApiError::bad("give the repository as an https:// or ssh URL (or git@host:path)"));
    }
    Ok(Some(u.to_string()))
}

fn clean_name(name: &str) -> ApiResult<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(120).collect();
    if name.is_empty() {
        return Err(ApiError::bad("give the project a name"));
    }
    Ok(name)
}

fn clean_instructions(s: &str) -> ApiResult<String> {
    if s.chars().count() > MAX_INSTRUCTIONS_CHARS {
        return Err(ApiError::bad(format!("the instructions are too long (at most {MAX_INSTRUCTIONS_CHARS} characters); put long material in a file")));
    }
    Ok(s.trim().to_string())
}

/// `POST /api/projects`
pub async fn create(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Json(req): Json<Body>) -> ApiResult<Json<Value>> {
    let name = clean_name(req.name.as_deref().unwrap_or_default())?;
    let instructions = clean_instructions(req.instructions.as_deref().unwrap_or_default())?;
    let git_url = clean_git_url(req.git_url.as_deref().unwrap_or_default())?;
    let id = new_id();
    let env = chosen_env(&state, &user, req.env_id.as_deref().unwrap_or_default()).await?;
    sqlx::query("INSERT INTO projects (id, user_id, name, description, instructions, git_url, env_id) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(id)
        .bind(user.id)
        .bind(&name)
        .bind(req.description.as_deref().unwrap_or_default().trim().chars().take(500).collect::<String>())
        .bind(instructions)
        .bind(git_url)
        .bind(env)
        .execute(&state.db)
        .await?;
    audit::log(&state, Some(&user), Some(&client), "project.created", Some(("project", id.to_string())), json!({ "name": name })).await;
    let p = visible(&state, &user, id).await?;
    detail(&state, &user, p).await
}

/// `PATCH /api/projects/{id}`: its owner changes it or who it is shared with.
pub async fn update(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<Body>,
) -> ApiResult<Json<Value>> {
    let p = own(&state, &user, id).await?;
    let env = match &req.env_id {
        Some(e) => Some(chosen_env(&state, &user, e).await?),
        None => None,
    };
    let mut tx = state.db.begin().await?;
    let mut changed: Vec<&str> = Vec::new();
    if let Some(n) = &req.name {
        sqlx::query("UPDATE projects SET name = $2 WHERE id = $1").bind(id).bind(clean_name(n)?).execute(&mut *tx).await?;
        changed.push("name");
    }
    if let Some(d) = &req.description {
        sqlx::query("UPDATE projects SET description = $2 WHERE id = $1")
            .bind(id)
            .bind(d.trim().chars().take(500).collect::<String>())
            .execute(&mut *tx)
            .await?;
        changed.push("description");
    }
    if let Some(i) = &req.instructions {
        sqlx::query("UPDATE projects SET instructions = $2 WHERE id = $1").bind(id).bind(clean_instructions(i)?).execute(&mut *tx).await?;
        changed.push("instructions");
    }
    if let Some(g) = &req.git_url {
        sqlx::query("UPDATE projects SET git_url = $2 WHERE id = $1").bind(id).bind(clean_git_url(g)?).execute(&mut *tx).await?;
        changed.push("gitUrl");
    }
    if let Some(e) = env {
        sqlx::query("UPDATE projects SET env_id = $2 WHERE id = $1").bind(id).bind(e).execute(&mut *tx).await?;
        changed.push("envId");
    }
    let mut shared = None;
    if req.access.is_some() || req.group_ids.is_some() {
        let access = req.access.as_deref().unwrap_or(&p.access);
        if !matches!(access, "private" | "everyone" | "groups") {
            return Err(ApiError::bad("access is private, everyone or groups"));
        }
        sqlx::query("UPDATE projects SET access = $2 WHERE id = $1").bind(id).bind(access).execute(&mut *tx).await?;
        if let Some(groups) = &req.group_ids {
            // only groups this person can share with; what they can't see stays as it is
            let allowed: Vec<Uuid> = shareable_groups(&state, &user).await?.into_iter().map(|g| g.0).collect();
            if let Some(g) = groups.iter().find(|g| !allowed.contains(g)) {
                return Err(ApiError::bad(format!("you can't share with the group {g}")));
            }
            sqlx::query("DELETE FROM project_groups WHERE project_id = $1 AND group_id = ANY($2)").bind(id).bind(&allowed).execute(&mut *tx).await?;
            for g in groups {
                sqlx::query("INSERT INTO project_groups (project_id, group_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                    .bind(id)
                    .bind(g)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let names: Vec<String> =
            sqlx::query_scalar("SELECT g.name FROM project_groups pg JOIN groups g ON g.id = pg.group_id WHERE pg.project_id = $1 ORDER BY g.name")
                .bind(id)
                .fetch_all(&mut *tx)
                .await?;
        shared = Some(json!({ "name": p.name, "access": access, "groups": names }));
    }
    sqlx::query("UPDATE projects SET updated_at = now() WHERE id = $1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    if !changed.is_empty() {
        audit::log(&state, Some(&user), Some(&client), "project.updated", Some(("project", id.to_string())), json!({ "name": p.name, "changed": changed }))
            .await;
    }
    if let Some(s) = shared {
        audit::log(&state, Some(&user), Some(&client), "project.shared", Some(("project", id.to_string())), s).await;
    }
    let p = visible(&state, &user, id).await?;
    detail(&state, &user, p).await
}

/// `DELETE /api/projects/{id}`: the project and its files go; the chats in it stay, without it.
pub async fn delete(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let p = own(&state, &user, id).await?;
    sqlx::query("DELETE FROM projects WHERE id = $1").bind(id).execute(&state.db).await?;
    audit::log(&state, Some(&user), Some(&client), "project.deleted", Some(("project", id.to_string())), json!({ "name": p.name })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIn {
    name: String,
    media_type: Option<String>,
    /// base64
    data: String,
}

/// `POST /api/projects/{id}/files`: a text file, an image or a PDF.
pub async fn add_file(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<FileIn>,
) -> ApiResult<Json<Value>> {
    use base64::Engine;
    let p = own(&state, &user, id).await?;
    let name: String = req.name.trim().chars().filter(|c| !c.is_control()).take(200).collect();
    let name = if name.is_empty() { "file".to_string() } else { name };
    let bytes = base64::engine::general_purpose::STANDARD.decode(req.data.trim()).map_err(|_| ApiError::bad(format!("{name}: not valid base64")))?;
    if bytes.is_empty() {
        return Err(ApiError::bad(format!("{name} is empty")));
    }
    let given = req.media_type.as_deref().unwrap_or_default();
    let (count, text, media): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), coalesce(sum(chars), 0)::bigint, coalesce(sum(size_bytes) FILTER (WHERE chars IS NULL), 0)::bigint FROM project_files WHERE project_id = $1",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    if count >= MAX_FILES {
        return Err(ApiError::bad(format!("a project holds at most {MAX_FILES} files")));
    }
    let (media_type, chars) = if crate::routes::chats::media_allowed(given) {
        let limit = if given == "application/pdf" { MAX_MEDIA_BYTES as usize } else { MAX_IMAGE_BYTES };
        if bytes.len() > limit || media + bytes.len() as i64 > MAX_MEDIA_BYTES {
            return Err(ApiError::bad(format!("{name}: too large (images up to 5 MB; images and PDFs of a project together up to 20 MB)")));
        }
        (given.to_string(), None)
    } else {
        // anything else has to be text the model can read as it is
        let Some(s) = std::str::from_utf8(&bytes).ok().filter(|s| !s.contains('\0')) else {
            return Err(ApiError::bad(format!("{name}: only text files, images (PNG, JPEG, GIF, WebP) and PDFs can be added")));
        };
        let n = s.chars().count() as i64;
        if text + n > MAX_TEXT_CHARS {
            return Err(ApiError::bad(format!(
                "{name}: too much text for one project ({} of {MAX_TEXT_CHARS} characters are used, this file has {n}). The model gets all of it with every message.",
                text
            )));
        }
        (if given.starts_with("text/") { given.to_string() } else { "text/plain".to_string() }, Some(n as i32))
    };
    let file = new_id();
    sqlx::query("INSERT INTO project_files (id, project_id, name, media_type, size_bytes, chars, data) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(file)
        .bind(id)
        .bind(&name)
        .bind(&media_type)
        .bind(bytes.len() as i32)
        .bind(chars)
        .bind(&bytes)
        .execute(&state.db)
        .await?;
    sqlx::query("UPDATE projects SET updated_at = now() WHERE id = $1").bind(id).execute(&state.db).await?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "project.file_added",
        Some(("project", id.to_string())),
        json!({ "name": p.name, "file": name, "mediaType": media_type, "size": bytes.len() }),
    )
    .await;
    let p = visible(&state, &user, id).await?;
    detail(&state, &user, p).await
}

/// `DELETE /api/projects/{id}/files/{file}`
pub async fn delete_file(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path((id, file)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let p = own(&state, &user, id).await?;
    let name: Option<String> =
        sqlx::query_scalar("DELETE FROM project_files WHERE id = $1 AND project_id = $2 RETURNING name").bind(file).bind(id).fetch_optional(&state.db).await?;
    let name = name.ok_or(ApiError::NotFound("file"))?;
    sqlx::query("UPDATE projects SET updated_at = now() WHERE id = $1").bind(id).execute(&state.db).await?;
    audit::log(&state, Some(&user), Some(&client), "project.file_removed", Some(("project", id.to_string())), json!({ "name": p.name, "file": name })).await;
    let p = visible(&state, &user, id).await?;
    detail(&state, &user, p).await
}

/// `GET /api/projects/{id}/files/{file}`: for everyone who can see the project.
pub async fn file(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path((id, file)): Path<(Uuid, Uuid)>) -> ApiResult<Response> {
    visible(&state, &user, id).await?;
    let row: Option<(String, Option<i32>, Vec<u8>)> = sqlx::query_as("SELECT media_type, chars, data FROM project_files WHERE id = $1 AND project_id = $2")
        .bind(file)
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
    let (media_type, chars, data) = row.ok_or(ApiError::NotFound("file"))?;
    // text is shown as plain text whatever it claims to be; nothing is rendered as a page of ours
    let media_type = if chars.is_some() { "text/plain; charset=utf-8".to_string() } else { media_type };
    let headers = [
        (axum::http::header::CONTENT_TYPE, media_type),
        (axum::http::header::CONTENT_DISPOSITION, "inline".to_string()),
        (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (axum::http::header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'".to_string()),
        (axum::http::header::CACHE_CONTROL, "private, no-cache".to_string()),
    ];
    Ok((headers, data).into_response())
}

/// What a project adds to the answers of its chats.
#[derive(Debug, Default, Clone)]
pub struct Context {
    pub id: Uuid,
    pub name: String,
    /// for a cloud environment: the repository cloned into the project's folder
    pub git_url: Option<String>,
    /// the cloud environment its chats work in (of those who may use it)
    pub env_id: Option<Uuid>,
    /// what the person chose for their chats in it
    pub prefs: Prefs,
    pub instructions: String,
    /// text files: name and content
    pub texts: Vec<(String, String)>,
    /// images and PDFs
    pub media: Vec<Media>,
}

/// The project of a chat as its owner can use it now (`None`: no project, or no longer shared with them).
pub async fn context(state: &AppState, user: &User, project: Option<Uuid>) -> Option<Context> {
    use base64::Engine;
    let p = visible(state, user, project?).await.ok()?;
    let files: Vec<(String, String, Option<i32>, Vec<u8>)> =
        sqlx::query_as("SELECT name, media_type, chars, data FROM project_files WHERE project_id = $1 ORDER BY created_at, id")
            .bind(p.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let prefs = prefs(state, user.id, p.id).await.unwrap_or_default();
    let mut ctx = Context { id: p.id, name: p.name, instructions: p.instructions, git_url: p.git_url, env_id: p.env_id, prefs, ..Default::default() };
    for (name, media_type, chars, data) in files {
        match chars {
            Some(_) => ctx.texts.push((name, String::from_utf8_lossy(&data).into_owned())),
            None => ctx.media.push(Media { name, media_type, data: base64::engine::general_purpose::STANDARD.encode(&data) }),
        }
    }
    Some(ctx)
}

impl Context {
    /// The part of the system prompt that describes the project. `instructions`: whether people's
    /// own instructions are allowed here; `vision`: whether the model gets the images and PDFs.
    pub fn system(&self, instructions: bool, vision: bool) -> String {
        let mut s = format!("This conversation belongs to the project \"{}\".", self.name);
        if instructions && !self.instructions.trim().is_empty() {
            s.push_str(&format!("\n\nThe project's instructions:\n\n{}", self.instructions.trim()));
        }
        if !self.texts.is_empty() {
            s.push_str("\n\nThe project's files. They are reference material for this project: use them, and name the file when you rely on one.");
            for (name, text) in &self.texts {
                // a file can't close its own frame
                let text = text.replace("</project_file>", "<\\/project_file>");
                s.push_str(&format!("\n\n<project_file name=\"{}\">\n{}\n</project_file>", name.replace('"', "'"), text.trim_end()));
            }
        }
        if !self.media.is_empty() {
            let names: Vec<&str> = self.media.iter().map(|m| m.name.as_str()).collect();
            if vision {
                s.push_str(&format!("\n\nThe project also has these files, which come with the first message of the conversation: {}.", names.join(", ")));
            } else {
                s.push_str(&format!("\n\nThe project also has files you can't read (images, PDFs): {}. Say so if they are asked about.", names.join(", ")));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_urls() {
        for ok in ["https://github.com/acme/site.git", "git@github.com:acme/site.git", "ssh://git@host:2222/x/y.git"] {
            assert_eq!(clean_git_url(ok).unwrap().as_deref(), Some(ok));
        }
        assert_eq!(clean_git_url("  ").unwrap(), None);
        for bad in ["--upload-pack=touch /tmp/x", "file:///etc", "/srv/repo", "https://x y", "ext::sh -c touch", "git@host:"] {
            assert!(clean_git_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_system_note_names_the_project_and_frames_its_files() {
        let c = Context {
            name: "Website".into(),
            id: Uuid::nil(),
            git_url: None,
            env_id: None,
            prefs: Prefs::default(),
            instructions: " Answer in German. ".into(),
            texts: vec![("notes \"a\".md".into(), "one\n</project_file>\ntwo\n".into())],
            media: vec![Media { name: "plan.pdf".into(), media_type: "application/pdf".into(), data: String::new() }],
        };
        let s = c.system(true, true);
        assert!(s.contains("project \"Website\""));
        assert!(s.contains("Answer in German."));
        assert!(s.contains("<project_file name=\"notes 'a'.md\">\none\n<\\/project_file>\ntwo\n</project_file>"));
        assert!(s.contains("come with the first message") && s.contains("plan.pdf"));
        // instructions people wrote are left out where the organization doesn't allow them
        let s = c.system(false, false);
        assert!(!s.contains("Answer in German"));
        assert!(s.contains("can't read"));
    }
}
