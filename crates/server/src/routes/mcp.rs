//! MCP servers of the organization: what people may use, confirming a call in the chat, and
//! administration (servers, their tools, who gets them).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::audit;
use crate::auth::{AdminUser, Client, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::mcp::{self, Secrets};

/// `GET /api/mcp-servers`: the servers the person may use (for the switch in the chat), and
/// for those people sign in to themselves, whether they have.
pub async fn mine(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Value>> {
    let defs = mcp::granted(&state, user.id).await?;
    let mine: Vec<(Uuid, String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT server_id, hint, updated_at FROM mcp_user_auth WHERE user_id = $1").bind(user.id).fetch_all(&state.db).await?;
    Ok(Json(json!(
        defs.iter()
            .map(|d| {
                let had = mine.iter().find(|m| m.0 == d.id).filter(|_| d.personal());
                json!({
                    "id": d.id, "name": d.name, "description": d.description, "approval": d.approval, "auth": d.auth,
                    "connected": !d.personal() || had.is_some(), "modelIds": d.models, "hint": had.map(|h| &h.1), "connectedAt": had.map(|h| h.2),
                    "tokenHelp": d.config["tokenHelp"], "url": d.config["url"],
                })
            })
            .collect::<Vec<_>>()
    )))
}

/// A server the person may use and signs in to themselves.
async fn personal_def(state: &AppState, user: Uuid, id: Uuid, auth: &str) -> ApiResult<mcp::Def> {
    let def = mcp::granted(state, user).await?.into_iter().find(|d| d.id == id).ok_or(ApiError::NotFound("MCP server"))?;
    if def.auth != auth {
        return Err(ApiError::bad(match def.auth.as_str() {
            "oauth" => "people sign in to this server: use “Sign in”",
            "token" => "this server takes a token of your own",
            _ => "this server uses the organization's credentials: there is nothing to connect",
        }));
    }
    Ok(def)
}

#[derive(Deserialize)]
pub struct TokenBody {
    token: String,
}

/// `PUT /api/mcp-servers/{id}/token`: the person's own token for a server, checked by
/// connecting with it.
pub async fn connect_token(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(b): Json<TokenBody>,
) -> ApiResult<Json<Value>> {
    let def = personal_def(&state, user.id, id, "token").await?;
    let token = b.token.trim();
    if token.is_empty() || token.len() > 8000 || token.contains(['\n', '\r']) {
        return Err(ApiError::bad("paste the token (one line)"));
    }
    let dir = state.config.mcp_dir.join(format!("check-{}", new_id()));
    let header = crate::mcp_auth::header(&def, token);
    let tools = match mcp::Conn::start(&def, &dir, state.config.mcp_stdio, Some((header, chrono::Utc::now()))).await {
        Ok(conn) => conn.tools.len(),
        Err(e) => return Err(ApiError::BadRequest(format!("{} didn't accept it: {e}", def.name))),
    };
    crate::mcp_auth::save(&state, id, user.id, &crate::mcp_auth::Personal { token: token.into(), ..Default::default() }).await?;
    state.mcp.drop_personal(id, user.id);
    audit::log(&state, Some(&user), Some(&client), "mcp.connected", Some(("mcp_server", id.to_string())), json!({ "name": def.name, "auth": "token" })).await;
    Ok(Json(json!({ "tools": tools })))
}

/// `DELETE /api/mcp-servers/{id}/connection`: forgets the person's own credentials.
pub async fn disconnect(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let n = sqlx::query("DELETE FROM mcp_user_auth WHERE server_id = $1 AND user_id = $2").bind(id).bind(user.id).execute(&state.db).await?.rows_affected();
    state.mcp.drop_personal(id, user.id);
    if n > 0 {
        audit::log(&state, Some(&user), Some(&client), "mcp.disconnected", Some(("mcp_server", id.to_string())), json!({})).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/mcp-servers/{id}/oauth`: starts the person's sign-in; the address to open.
pub async fn oauth_start(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let def = personal_def(&state, user.id, id, "oauth").await?;
    let url = crate::mcp_auth::start(&state, &def, user.id).await.map_err(|e| ApiError::BadRequest(format!("signing in to {} can't start: {e}", def.name)))?;
    Ok(Json(json!({ "url": url })))
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// `GET /api/mcp/oauth/callback`: where the authorization server sends the person back; on to
/// the settings page, with how it went.
pub async fn oauth_callback(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    axum::extract::Query(q): axum::extract::Query<Callback>,
) -> axum::response::Redirect {
    let back = |k: &str, v: &str| {
        let q: String = url::form_urlencoded::Serializer::new(String::new()).append_pair(k, v).finish();
        axum::response::Redirect::to(&format!("/settings?{q}#tools"))
    };
    if let Some(e) = q.error {
        let _ = sqlx::query("DELETE FROM mcp_oauth_pending WHERE state = $1 AND user_id = $2")
            .bind(q.state.unwrap_or_default())
            .bind(user.id)
            .execute(&state.db)
            .await;
        return back("mcpError", &format!("the sign-in was refused: {}", q.error_description.unwrap_or(e)));
    }
    let (Some(code), Some(st)) = (q.code, q.state) else { return back("mcpError", "the sign-in came back incomplete") };
    match crate::mcp_auth::finish(&state, user.id, &st, &code).await {
        Ok(def) => {
            state.mcp.drop_personal(def.id, user.id);
            audit::log(
                &state,
                Some(&user),
                Some(&client),
                "mcp.connected",
                Some(("mcp_server", def.id.to_string())),
                json!({ "name": def.name, "auth": "oauth" }),
            )
            .await;
            back("mcpConnected", &def.name)
        }
        Err(e) => back("mcpError", &e),
    }
}

#[derive(Deserialize)]
pub struct Decision {
    allow: bool,
}

/// `POST /api/tool-calls/{id}/decision`: the person allows or declines a call waiting for them.
pub async fn decide(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<String>,
    Json(req): Json<Decision>,
) -> ApiResult<StatusCode> {
    let pending = state.approvals.remove_if(&id, |_, p| p.user_id == user.id).map(|(_, p)| p);
    let Some(p) = pending else {
        // already decided, ended, or on another replica
        return Err(ApiError::NotFound("call waiting for a decision"));
    };
    let _ = p.tx.send(req.allow);
    audit::log(&state, Some(&user), Some(&client), "mcp.decision", Some(("tool_call", id)), json!({ "allow": req.allow })).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- administration ------------------------------------------------------------------------

type Row = (Uuid, String, String, Option<String>, Value, Option<Vec<u8>>, Vec<String>, String, bool, String, Vec<Uuid>, String, i64, Vec<Uuid>);

/// `GET /api/admin/mcp-servers`: the servers, without their secrets (only which there are).
pub async fn admin_list(State(state): State<AppState>, AdminUser(_): AdminUser) -> ApiResult<Json<Value>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id, s.name, s.kind, s.description, s.config, s.secrets_enc, s.tools, s.approval, s.enabled, s.access,
                coalesce((SELECT array_agg(group_id) FROM mcp_server_groups g WHERE g.server_id = s.id), '{}'), s.auth,
                (SELECT count(*) FROM mcp_user_auth a WHERE a.server_id = s.id), s.models
           FROM mcp_servers s ORDER BY s.name",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!(
        rows.into_iter()
            .map(|(id, name, kind, description, config, sealed, tools, approval, enabled, access, groups, auth, people, models)| {
                let secrets = Secrets::open(&state, sealed.as_deref());
                let keys = |m: &std::collections::HashMap<String, String>| {
                    let mut k: Vec<&String> = m.keys().collect();
                    k.sort();
                    k.into_iter().cloned().collect::<Vec<_>>()
                };
                json!({
                    "id": id, "name": name, "kind": kind, "description": description, "config": config,
                    "envKeys": keys(&secrets.env), "headerKeys": keys(&secrets.headers),
                    "tools": tools, "approval": approval, "enabled": enabled, "access": access, "groupIds": groups,
                    "auth": auth, "hasClientSecret": secrets.client_secret.is_some(), "connectedPeople": people,
                    "modelIds": models,
                })
            })
            .collect::<Vec<_>>()
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerBody {
    /// for a check: the server whose stored secrets fill in what isn't given
    id: Option<Uuid>,
    name: Option<String>,
    kind: Option<String>,
    description: Option<String>,
    config: Option<Value>,
    /// replaces the stored environment (absent: kept)
    env: Option<std::collections::HashMap<String, String>>,
    /// replaces the stored headers (absent: kept)
    headers: Option<std::collections::HashMap<String, String>>,
    tools: Option<Vec<String>>,
    approval: Option<String>,
    enabled: Option<bool>,
    access: Option<String>,
    group_ids: Option<Vec<Uuid>>,
    /// the models its tools are offered to (empty: all)
    model_ids: Option<Vec<Uuid>>,
    /// server | token | oauth
    auth: Option<String>,
    /// the OAuth client secret, with a client ID in the config (absent: kept; empty: removed)
    client_secret: Option<String>,
}

fn choice(what: &str, value: Option<&str>, allowed: &[&str]) -> ApiResult<()> {
    match value {
        Some(v) if !allowed.contains(&v) => Err(ApiError::bad(format!("{what} is one of: {}", allowed.join(", ")))),
        _ => Ok(()),
    }
}

fn clean_pairs(m: &std::collections::HashMap<String, String>) -> ApiResult<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    for (k, v) in m {
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        if k.contains(['=', '\0', '\n', ':']) {
            return Err(ApiError::bad(format!("“{k}” isn't a valid name")));
        }
        out.insert(k.to_string(), v.trim().to_string());
    }
    Ok(out)
}

/// The secrets after a change: given parts replace the stored ones.
async fn merged_secrets(state: &AppState, id: Option<Uuid>, req: &ServerBody) -> ApiResult<Secrets> {
    let mut s = match id {
        Some(id) => {
            let sealed: Option<Option<Vec<u8>>> =
                sqlx::query_scalar("SELECT secrets_enc FROM mcp_servers WHERE id = $1").bind(id).fetch_optional(&state.db).await?;
            Secrets::open(state, sealed.flatten().as_deref())
        }
        None => Secrets::default(),
    };
    if let Some(env) = &req.env {
        s.env = clean_pairs(env)?;
    }
    if let Some(h) = &req.headers {
        s.headers = clean_pairs(h)?;
    }
    if let Some(c) = &req.client_secret {
        s.client_secret = Some(c.trim().to_string()).filter(|c| !c.is_empty());
    }
    Ok(s)
}

fn check_auth(kind: &str, auth: &str) -> ApiResult<()> {
    choice("auth", Some(auth), &["server", "token", "oauth"])?;
    if auth != "server" && kind != "mcp_http" {
        return Err(ApiError::bad("people sign in themselves only to servers at a URL"));
    }
    Ok(())
}

fn check_stdio(state: &AppState, kind: &str) -> ApiResult<()> {
    if kind == "mcp_stdio" && !state.config.mcp_stdio {
        return Err(ApiError::bad("starting programs is turned off on this server (AGORA_MCP_STDIO): use a server at a URL"));
    }
    Ok(())
}

async fn set_groups(state: &AppState, id: Uuid, groups: &[Uuid]) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM mcp_server_groups WHERE server_id = $1").bind(id).execute(&mut *tx).await?;
    for g in groups {
        sqlx::query("INSERT INTO mcp_server_groups (server_id, group_id) VALUES ($1, $2) ON CONFLICT DO NOTHING").bind(id).bind(g).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn name_taken(state: &AppState, name: &str, except: Option<Uuid>) -> ApiResult<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM mcp_servers WHERE lower(name) = lower($1) AND id IS DISTINCT FROM $2)")
        .bind(name)
        .bind(except)
        .fetch_one(&state.db)
        .await?)
}

/// The given models that exist, without repeats.
async fn known_models(state: &AppState, ids: Option<&Vec<Uuid>>) -> ApiResult<Option<Vec<Uuid>>> {
    let Some(ids) = ids else { return Ok(None) };
    let known: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM models WHERE id = ANY($1) ORDER BY position, display_name").bind(ids).fetch_all(&state.db).await?;
    if known.is_empty() && !ids.is_empty() {
        return Err(ApiError::bad("none of the chosen models exists (any more)"));
    }
    Ok(Some(known))
}

fn short(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// `POST /api/admin/mcp-servers`
pub async fn admin_create(State(state): State<AppState>, AdminUser(admin): AdminUser, client: Client, Json(req): Json<ServerBody>) -> ApiResult<Json<Value>> {
    let name = short(req.name.as_deref().unwrap_or_default(), 80);
    if name.is_empty() {
        return Err(ApiError::bad("give the server a name"));
    }
    if name_taken(&state, &name, None).await? {
        return Err(ApiError::bad("another server has that name"));
    }
    let kind = req.kind.as_deref().unwrap_or("mcp_http");
    check_stdio(&state, kind)?;
    let config = mcp::clean_config(kind, req.config.as_ref().unwrap_or(&Value::Null)).map_err(ApiError::bad)?;
    choice("approval", req.approval.as_deref(), &["ask", "auto", "always"])?;
    choice("access", req.access.as_deref(), &["all", "groups"])?;
    let auth = req.auth.as_deref().unwrap_or("server");
    check_auth(kind, auth)?;
    let secrets = merged_secrets(&state, None, &req).await?;
    let models = known_models(&state, req.model_ids.as_ref()).await?.unwrap_or_default();
    let id = new_id();
    sqlx::query(
        "INSERT INTO mcp_servers (id, name, kind, description, config, secrets_enc, tools, approval, enabled, access, auth, models)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(id)
    .bind(&name)
    .bind(kind)
    .bind(req.description.as_deref().map(str::trim).filter(|d| !d.is_empty()))
    .bind(&config)
    .bind(secrets.seal(&state)?)
    .bind(req.tools.clone().unwrap_or_default())
    .bind(req.approval.as_deref().unwrap_or("ask"))
    .bind(req.enabled.unwrap_or(true))
    .bind(req.access.as_deref().unwrap_or("groups"))
    .bind(auth)
    .bind(&models)
    .execute(&state.db)
    .await?;
    if let Some(g) = &req.group_ids {
        set_groups(&state, id, g).await?;
    }
    audit::log(
        &state,
        Some(&admin),
        Some(&client),
        "mcp.server_created",
        Some(("mcp_server", id.to_string())),
        json!({ "name": name, "kind": kind, "config": config, "envKeys": secrets.env.keys().collect::<Vec<_>>(), "headerKeys": secrets.headers.keys().collect::<Vec<_>>(),
                "tools": req.tools, "approval": req.approval, "access": req.access, "groups": req.group_ids, "auth": auth, "models": models }),
    )
    .await;
    Ok(Json(json!({ "id": id })))
}

/// `PATCH /api/admin/mcp-servers/{id}`
pub async fn admin_update(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<ServerBody>,
) -> ApiResult<StatusCode> {
    let stored: Option<(String, String, Value)> =
        sqlx::query_as("SELECT kind, auth, config FROM mcp_servers WHERE id = $1").bind(id).fetch_optional(&state.db).await?;
    let (stored_kind, stored_auth, stored_config) = stored.ok_or(ApiError::NotFound("MCP server"))?;
    let kind = req.kind.clone().unwrap_or(stored_kind);
    check_stdio(&state, &kind)?;
    let auth = req.auth.clone().unwrap_or(stored_auth.clone());
    check_auth(&kind, &auth)?;
    choice("approval", req.approval.as_deref(), &["ask", "auto", "always"])?;
    choice("access", req.access.as_deref(), &["all", "groups"])?;
    let config = match &req.config {
        Some(c) => Some(mcp::clean_config(&kind, c).map_err(ApiError::bad)?),
        None if req.kind.is_some() => return Err(ApiError::bad("a server of another kind needs its settings")),
        None => None,
    };
    let name = req.name.as_deref().map(|n| short(n, 80)).filter(|n| !n.is_empty());
    if let Some(n) = &name
        && name_taken(&state, n, Some(id)).await?
    {
        return Err(ApiError::bad("another server has that name"));
    }
    let secrets_changed = req.env.is_some() || req.headers.is_some() || req.client_secret.is_some();
    // people's own sign-ins belong to the server's address and way of signing in
    let signin_changed = auth != stored_auth || config.as_ref().is_some_and(|c| c["url"] != stored_config["url"]);
    let client_changed =
        signin_changed || req.client_secret.is_some() || config.as_ref().is_some_and(|c| ["scope", "clientId"].iter().any(|k| c[*k] != stored_config[*k]));
    let sealed = if secrets_changed { merged_secrets(&state, Some(id), &req).await?.seal(&state)? } else { None };
    let models = known_models(&state, req.model_ids.as_ref()).await?;
    sqlx::query(
        "UPDATE mcp_servers SET name = coalesce($2, name), kind = $3, config = coalesce($4, config), tools = coalesce($5, tools),
                approval = coalesce($6, approval), enabled = coalesce($7, enabled), access = coalesce($8, access),
                description = CASE WHEN $9 THEN $10 ELSE description END,
                secrets_enc = CASE WHEN $11 THEN $12 ELSE secrets_enc END, auth = $13,
                oauth_client_enc = CASE WHEN $14 THEN NULL ELSE oauth_client_enc END, models = coalesce($15, models), updated_at = now()
          WHERE id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(&kind)
    .bind(&config)
    .bind(&req.tools)
    .bind(&req.approval)
    .bind(req.enabled)
    .bind(&req.access)
    .bind(req.description.is_some())
    .bind(req.description.as_deref().map(str::trim).filter(|d| !d.is_empty()))
    .bind(secrets_changed)
    .bind(&sealed)
    .bind(&auth)
    .bind(client_changed)
    .bind(&models)
    .execute(&state.db)
    .await?;
    if signin_changed {
        sqlx::query("DELETE FROM mcp_user_auth WHERE server_id = $1").bind(id).execute(&state.db).await?;
    }
    if let Some(g) = &req.group_ids {
        set_groups(&state, id, g).await?;
    }
    state.mcp.drop_server(id);
    audit::log(
        &state,
        Some(&admin),
        Some(&client),
        "mcp.server_updated",
        Some(("mcp_server", id.to_string())),
        json!({ "name": name, "kind": kind, "config": config, "secretsChanged": secrets_changed, "envKeys": req.env.as_ref().map(|e| e.keys().collect::<Vec<_>>()),
                "headerKeys": req.headers.as_ref().map(|h| h.keys().collect::<Vec<_>>()), "tools": req.tools, "approval": req.approval, "enabled": req.enabled,
                "access": req.access, "groups": req.group_ids, "auth": auth, "models": models, "signInsRemoved": signin_changed }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/admin/mcp-servers/{id}`
pub async fn admin_delete(State(state): State<AppState>, AdminUser(admin): AdminUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let name: Option<String> = sqlx::query_scalar("DELETE FROM mcp_servers WHERE id = $1 RETURNING name").bind(id).fetch_optional(&state.db).await?;
    let name = name.ok_or(ApiError::NotFound("MCP server"))?;
    state.mcp.drop_server(id);
    audit::log(&state, Some(&admin), Some(&client), "mcp.server_deleted", Some(("mcp_server", id.to_string())), json!({ "name": name })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/admin/mcp-servers/check`: starts (or reaches) a server with the given settings
/// and lists its tools, without saving anything. Secrets not given come from the stored server
/// `id`.
pub async fn admin_check(State(state): State<AppState>, AdminUser(admin): AdminUser, client: Client, Json(req): Json<ServerBody>) -> ApiResult<Json<Value>> {
    let kind = req.kind.as_deref().unwrap_or("mcp_http");
    check_stdio(&state, kind)?;
    let config = mcp::clean_config(kind, req.config.as_ref().unwrap_or(&Value::Null)).map_err(ApiError::bad)?;
    let auth = req.auth.clone().unwrap_or_else(|| "server".into());
    check_auth(kind, &auth)?;
    let secrets = merged_secrets(&state, req.id, &req).await?;
    let def = mcp::Def {
        id: req.id.unwrap_or_else(new_id),
        name: short(req.name.as_deref().unwrap_or("The server"), 80),
        kind: kind.to_string(),
        description: None,
        config: config.clone(),
        secrets,
        tools: vec![],
        approval: "ask".into(),
        auth: auth.clone(),
        models: vec![],
        updated_at: chrono::Utc::now(),
    };
    // a server people sign in to: checked with the admin's own sign-in, when they have one
    let personal = match req.id.filter(|_| def.personal()) {
        Some(_) => crate::mcp_auth::credential(&state, &def, admin.id, false).await.ok().map(|(t, at)| (crate::mcp_auth::header(&def, &t), at)),
        None => None,
    };
    let unsigned = def.personal() && personal.is_none();
    audit::log(
        &state,
        Some(&admin),
        Some(&client),
        "mcp.server_checked",
        req.id.map(|id| ("mcp_server", id.to_string())),
        json!({ "kind": kind, "config": config }),
    )
    .await;
    // a folder of its own, apart from the running server's
    let dir = state.config.mcp_dir.join(format!("check-{}", new_id()));
    let answer = match mcp::Conn::start(&def, &dir, state.config.mcp_stdio, personal).await {
        Ok(conn) => json!({ "ok": true, "tools": conn.tools }),
        Err(e) if unsigned => {
            json!({ "ok": false, "error": format!("{e}. People sign in to this server themselves: save it, connect your own account under Settings, then check again (or type the tool names)") })
        }
        Err(e) => json!({ "ok": false, "error": e }),
    };
    // (the program has ended with its connection)
    let _ = tokio::fs::remove_dir_all(&dir).await;
    Ok(Json(answer))
}
