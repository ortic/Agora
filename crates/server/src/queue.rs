//! Messages typed while an answer is written (`queued_messages`). They are kept here rather than
//! in the browser tab, so closing the tab loses nothing: when the answer ends the server sends
//! them itself, together as one message, with what the message box had chosen for the last one.
//! After the person stopped the answer (or sending failed) they wait for the person instead
//! (`chats.queue_held`).

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::audit;
use crate::auth::{Client, CurrentUser, MaybeDevice, User};
use crate::error::{ApiError, ApiResult};
use crate::routes::chats::{self, AttachmentIn, CHAT_COLUMNS, ChatRow, MAX_MESSAGE_CHARS};

/// Messages one chat may have waiting.
const MAX_QUEUED: i64 = 20;

/// The queue of a chat as the page shows it (files without their content).
pub async fn view(state: &AppState, chat_id: Uuid) -> ApiResult<Value> {
    let items: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT id, content,
                COALESCE((SELECT jsonb_agg(jsonb_build_object('name', a->'name', 'mediaType', a->'mediaType', 'size', length(a->>'data') * 3 / 4))
                            FROM jsonb_array_elements(attachments) a), '[]')
           FROM queued_messages WHERE chat_id = $1 ORDER BY created_at, id",
    )
    .bind(chat_id)
    .fetch_all(&state.db)
    .await?;
    let held: Option<String> = sqlx::query_scalar("SELECT queue_held FROM chats WHERE id = $1").bind(chat_id).fetch_optional(&state.db).await?.flatten();
    Ok(json!({
        "items": items.iter().map(|(id, text, files)| json!({ "id": id, "text": text, "files": files })).collect::<Vec<_>>(),
        "held": held,
    }))
}

/// The queue waits for the person (`why`: "stopped", or what went wrong), if there is one.
pub async fn hold(state: &AppState, chat_id: Uuid, why: &str) {
    let _ = sqlx::query("UPDATE chats SET queue_held = $2 WHERE id = $1 AND EXISTS (SELECT 1 FROM queued_messages WHERE chat_id = $1)")
        .bind(chat_id)
        .bind(why)
        .execute(&state.db)
        .await;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueRequest {
    #[serde(default)]
    content: String,
    #[serde(default)]
    attachments: Vec<AttachmentIn>,
    model_id: Option<Uuid>,
    web_search: Option<bool>,
    knowledge: Option<bool>,
    mcp: Option<bool>,
    cloud: Option<bool>,
    effort: Option<String>,
    /// from the desktop app: which tools on the person's computer the answer may use (if the app
    /// is still connected when it goes out)
    desktop: Option<crate::desktop::Wanted>,
    /// send the queue now, also when it waits for the person
    #[serde(default)]
    send: bool,
}

/// `POST /api/chats/{id}/queue`: a message to send when the answer ends (at once when none is
/// being written any more). Answers the queue and whether an answer was started.
pub async fn add(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    MaybeDevice(device): MaybeDevice,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<QueueRequest>,
) -> ApiResult<Json<Value>> {
    let chat = chats::own_chat(&state, &user, id).await?;
    let content = req.content.trim_end().to_string();
    if content.trim().is_empty() && req.attachments.is_empty() {
        return Err(ApiError::bad("the message is empty"));
    }
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(ApiError::bad(format!("the message is too long (at most {MAX_MESSAGE_CHARS} characters)")));
    }
    let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM queued_messages WHERE chat_id = $1").bind(id).fetch_one(&state.db).await?;
    if waiting >= MAX_QUEUED {
        return Err(ApiError::Limit(format!("at most {MAX_QUEUED} messages can wait in a chat")));
    }
    // the files are checked now, so that the person hears of a problem while they are here
    if !req.attachments.is_empty() {
        let settings = crate::settings::load(&state).await?;
        let model_id = req.model_id.or(chat.model_id).or(settings.default_model_id).ok_or_else(|| ApiError::bad("choose a model"))?;
        let model = crate::catalog::for_user(&state, &user, model_id).await?;
        chats::attachments(&model, &req.attachments)?;
    }
    let cloud = req.cloud.unwrap_or(false) || req.desktop.as_ref().is_some_and(|d| d.cloud);
    let desktop = device.zip(req.desktop.as_ref());
    let options = json!({ "modelId": req.model_id, "webSearch": req.web_search, "knowledge": req.knowledge, "mcp": req.mcp, "cloud": cloud, "effort": req.effort,
                          "device": desktop.map(|d| d.0), "desktop": desktop.map(|d| d.1) });
    sqlx::query("INSERT INTO queued_messages (id, chat_id, content, attachments, options, created_at) VALUES ($1, $2, $3, $4, $5, clock_timestamp())")
        .bind(new_id())
        .bind(id)
        .bind(&content)
        .bind(serde_json::to_value(&req.attachments)?)
        .bind(options)
        .execute(&state.db)
        .await?;
    if req.send {
        sqlx::query("UPDATE chats SET queue_held = NULL WHERE id = $1").bind(id).execute(&state.db).await?;
    }
    // the answer may have ended meanwhile: then it goes out now
    let started = drain(&state, user, client, id).await;
    answer(&state, id, started, req.send).await
}

/// `POST /api/chats/{id}/queue/send`: send what waits now.
pub async fn send(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    chats::own_chat(&state, &user, id).await?;
    sqlx::query("UPDATE chats SET queue_held = NULL WHERE id = $1").bind(id).execute(&state.db).await?;
    let started = drain(&state, user, client, id).await;
    answer(&state, id, started, true).await
}

/// `DELETE /api/chats/{id}/queue/{item}`: don't send that one.
pub async fn remove(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path((id, item)): Path<(Uuid, Uuid)>) -> ApiResult<Json<Value>> {
    chats::own_chat(&state, &user, id).await?;
    sqlx::query("DELETE FROM queued_messages WHERE id = $1 AND chat_id = $2").bind(item).bind(id).execute(&state.db).await?;
    sqlx::query("UPDATE chats SET queue_held = NULL WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM queued_messages WHERE chat_id = $1)")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "queue": view(&state, id).await?, "started": false })))
}

/// The queue after a change; a failed send is an error for the person who asked for it.
async fn answer(state: &AppState, chat_id: Uuid, started: ApiResult<bool>, asked: bool) -> ApiResult<Json<Value>> {
    let started = match started {
        Ok(s) => s,
        Err(e) if asked => return Err(e),
        // (kept, and held with the reason, which the page shows)
        Err(_) => false,
    };
    Ok(Json(json!({ "queue": view(state, chat_id).await?, "started": started })))
}

/// An answer of the chat ended: what is queued goes out.
pub fn after_answer(state: AppState, user: User, client: Client, chat_id: Uuid) {
    tokio::spawn(async move {
        if let Err(e) = drain(&state, user, client, chat_id).await {
            tracing::warn!(chat = %chat_id, "the queued messages couldn't be sent: {e}");
        }
    });
}

/// After a restart: queues whose answer ended meanwhile go out.
pub async fn resume(state: &AppState) -> anyhow::Result<()> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT c.id, c.user_id FROM chats c JOIN queued_messages q ON q.chat_id = c.id JOIN users u ON u.id = c.user_id
          WHERE c.deleted_at IS NULL AND c.queue_held IS NULL AND u.status = 'active'",
    )
    .fetch_all(&state.db)
    .await?;
    for (chat_id, user_id) in rows {
        let user: User = sqlx::query_as("SELECT id, email, name, role, status FROM users WHERE id = $1").bind(user_id).fetch_one(&state.db).await?;
        after_answer(state.clone(), user, Client::default(), chat_id);
    }
    Ok(())
}

/// Sends what is queued, as one message after the chat's end, unless an answer is being written
/// there or the queue waits for the person; true when an answer was started. When it can't be
/// sent (a limit, a model that is gone) the queue is kept and waits, with the reason.
pub async fn drain(state: &AppState, user: User, client: Client, chat_id: Uuid) -> ApiResult<bool> {
    if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(false);
    }
    let mut tx = state.db.begin().await?;
    // one at a time per chat (several requests, several replicas)
    let chat = sqlx::query_as::<_, ChatRow>(sqlx::AssertSqlSafe(format!("SELECT {CHAT_COLUMNS} FROM chats WHERE id = $1 FOR UPDATE")))
        .bind(chat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound("chat"))?;
    let held: Option<String> = sqlx::query_scalar("SELECT queue_held FROM chats WHERE id = $1").bind(chat_id).fetch_one(&mut *tx).await?;
    if chat.deleted_at.is_some() || held.is_some() {
        return Ok(false);
    }
    if let Some(leaf) = chat.leaf_id {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM messages WHERE id = $1").bind(leaf).fetch_optional(&mut *tx).await?;
        if status.as_deref() == Some("streaming") {
            // it goes out when this answer ends
            return Ok(false);
        }
    }
    let rows: Vec<(Uuid, String, Value, Value)> =
        sqlx::query_as("SELECT id, content, attachments, options FROM queued_messages WHERE chat_id = $1 ORDER BY created_at, id")
            .bind(chat_id)
            .fetch_all(&mut *tx)
            .await?;
    let Some((_, _, _, options)) = rows.last() else { return Ok(false) };
    let prepared = prepare(state, &user, &chat, &rows, options).await;
    let (content, files, model, settings) = match prepared {
        Ok(p) => p,
        Err(e) => {
            sqlx::query("UPDATE chats SET queue_held = $2 WHERE id = $1").bind(chat_id).bind(e.to_string()).execute(&mut *tx).await?;
            tx.commit().await?;
            return Err(e);
        }
    };
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    sqlx::query("DELETE FROM queued_messages WHERE id = ANY($1)").bind(&ids).execute(&mut *tx).await?;
    let (user_msg, assistant_msg, files) = chats::insert_turn(&mut tx, chat_id, chat.leaf_id, &content, files, &model).await?;
    let flag = |k: &str| options[k].as_bool().unwrap_or_else(|| chat.settings[k].as_bool().unwrap_or(false));
    let (web, knowledge, mcp, cloud) = (flag("webSearch"), flag("knowledge"), flag("mcp"), flag("cloud"));
    chats::set_leaf(&mut tx, &chat, assistant_msg, &model, web, knowledge, mcp, cloud).await?;
    tx.commit().await?;
    audit::log(
        state,
        Some(&user),
        Some(&client),
        "chat.prompt",
        Some(("chat", chat_id.to_string())),
        json!({ "messageId": user_msg, "model": model.model, "modelId": model.id, "webSearch": web, "chars": content.chars().count(),
                "content": (settings.audit_content == "full").then_some(&content),
                "attachments": files.iter().map(|f| json!({ "name": f.1, "mediaType": f.2, "size": f.3.len() })).collect::<Vec<_>>(),
                "queued": ids.len() }),
    )
    .await;
    let title_after = chat.leaf_id.is_none() && chat.title == "New chat";
    let effort = options["effort"].as_str().map(String::from);
    // the tools of the desktop app it was typed in, while that is connected
    let device = options["device"].as_str().and_then(|s| s.parse::<Uuid>().ok());
    let wanted = serde_json::from_value::<crate::desktop::Wanted>(options["desktop"].clone()).ok();
    let desktop = match (device, wanted) {
        (Some(d), Some(w)) => crate::desktop::session(state, &user, d, &w).await,
        _ => None,
    };
    let job =
        chats::answer_job(state, user, client, settings, &chat, model, user_msg, assistant_msg, web, knowledge, mcp, cloud, effort, title_after, desktop, None)
            .await;
    crate::chat::start(job);
    Ok(true)
}

type Prepared = (String, Vec<(String, String, Vec<u8>)>, crate::catalog::ModelRow, crate::settings::Settings);

/// The queued messages as one: text, files, the model (with what the last one chose) and the settings.
async fn prepare(state: &AppState, user: &User, chat: &ChatRow, rows: &[(Uuid, String, Value, Value)], options: &Value) -> ApiResult<Prepared> {
    let content = rows.iter().map(|r| r.1.as_str()).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(ApiError::bad(format!("together the messages are too long (at most {MAX_MESSAGE_CHARS} characters)")));
    }
    let mut list: Vec<AttachmentIn> = Vec::new();
    for r in rows {
        list.extend(serde_json::from_value::<Vec<AttachmentIn>>(r.2.clone())?);
    }
    let settings = crate::settings::load(state).await?;
    let chosen = options["modelId"].as_str().and_then(|s| s.parse::<Uuid>().ok());
    let model_id = chosen.or(chat.model_id).or(settings.default_model_id).ok_or_else(|| ApiError::bad("choose a model"))?;
    let model = crate::catalog::for_user(state, user, model_id).await?;
    crate::usage::check(state, user, &settings).await?;
    let files = chats::attachments(&model, &list)?;
    Ok((content, files, model, settings))
}
