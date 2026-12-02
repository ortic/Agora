//! Cloud environments as people and administrators see them: their state, starting, stopping,
//! keeping them running, sharing and deleting them. A person's environments are theirs; one
//! they share is seen and started by everyone it is shared with and managed by its owner.
//! Administrators can do everything with every environment.

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::AppState;
use crate::audit;
use crate::auth::{AdminUser, Client, CurrentUser, User};
use crate::cloud::{self, ENV_COLUMNS, Env};
use crate::error::{ApiError, ApiResult};

/// Who an environment belongs to, as shown.
pub(crate) struct Owner {
    name: String,
    /// the person asking
    mine: bool,
    /// may stop for good, keep running, share and delete it
    manage: bool,
}

/// An environment the person may see: their own, one shared with them, or any for an administrator.
pub(crate) async fn visible(state: &AppState, user: &User, id: Uuid) -> ApiResult<(Env, Owner)> {
    let env = cloud::load(state, id).await?.ok_or(ApiError::NotFound("environment"))?;
    let mine = env.user_id == user.id;
    if !mine && !user.is_admin() {
        let cfg = cloud::config(state).await;
        cloud::usable(state, user.id, &cfg, id).await.ok_or(ApiError::NotFound("environment"))?;
    }
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM users WHERE id = $1").bind(env.user_id).fetch_optional(&state.db).await?;
    Ok((env, Owner { name: name.unwrap_or_default(), mine, manage: mine || user.is_admin() }))
}

pub(crate) fn managed(o: &Owner) -> ApiResult<()> {
    if o.manage { Ok(()) } else { Err(ApiError::Denied("only the environment's owner can do that".into())) }
}

/// An environment as its page shows it. `detail`: also what runs in it and its key (asks the VM).
async fn env_json(state: &AppState, env: &Env, o: &Owner, cfg: &cloud::CloudConfig, detail: bool) -> Value {
    let vm = cloud::vm(state, env.id);
    let phase = cloud::phase(state, env);
    let folders: Vec<(String, Option<String>, Option<i32>, i32, Option<Uuid>)> = sqlx::query_as(
        "SELECT f.folder, p.name, f.port, f.guest_port, f.project_id FROM cloud_folders f LEFT JOIN projects p ON p.id = f.project_id WHERE f.env_id = $1 ORDER BY f.created_at",
    )
            .bind(env.id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let mut out = json!({
        "id": env.id, "name": env.name, "mine": o.mine, "owner": o.name, "manage": o.manage, "access": env.access,
        "status": phase.name(), "detail": phase.detail(),
        "cpus": env.cpus, "memoryMib": env.memory_mib, "diskGib": env.disk_gib, "diskUsedBytes": vm.disk_bytes(), "image": env.image,
        "keepRunning": env.keep_running, "createdAt": env.created_at, "lastUsedAt": env.last_used_at, "startedAt": env.started_at,
        "stoppedAt": env.stopped_at, "noticeAt": env.notice_at,
        "deleteAt": env.notice_at.filter(|_| cfg.delete_after_days > 0).map(|t| t + chrono::Duration::days(cfg.delete_after_days as i64)),
        "lastError": env.last_error,
        "folders": folders.iter().map(|(f, p, port, guest, project_id)| json!({
            "name": f, "path": format!("{}/{f}", cloud::seed::PROJECTS), "project": p, "projectId": project_id, "chats": f == cloud::CHATS_FOLDER && p.is_none(),
            "port": port, "guestPort": guest, "address": port.map(|n| cloud::ports::address(&state.config, n)),
        })).collect::<Vec<_>>(),
        "ports": cloud::ports::extra_with_ids(state, env.id).await.iter().map(|(id, p)| json!({
            "id": id, "name": p.folder, "port": p.port, "guestPort": p.guest_port, "kind": p.kind,
            "address": if p.kind == "tcp" { cloud::ports::tcp_address(&state.config, p.port) } else { cloud::ports::address(&state.config, p.port) },
        })).collect::<Vec<_>>(),
        "portsAvailable": cloud::ports::range(&state.config).is_some(),
        "portsLocalOnly": cloud::ports::local_only(&state.config),
        "runnerVersion": vm.runner_version.lock().expect("version").clone(),
        // runs with an older size than the settings give it: a restart applies them
        "restartToApply": cloud::needs_restart(state, env, cfg),
        "settingsSize": { "cpus": cfg.cpus, "memoryMib": cfg.memory_mib, "diskGib": cloud::size(env, cfg).2 },
    });
    if o.manage && env.access == "groups" {
        let groups: Vec<Uuid> =
            sqlx::query_scalar("SELECT group_id FROM cloud_env_groups WHERE env_id = $1").bind(env.id).fetch_all(&state.db).await.unwrap_or_default();
        out["groupIds"] = json!(groups);
    }
    if detail && vm.is_ready() {
        out["jobs"] = json!(cloud::tools::jobs(&vm).await.into_iter().map(|(id, command)| json!({ "id": id, "command": command })).collect::<Vec<_>>());
        if let Ok(r) = vm.exec("cat ~/.ssh/id_ed25519.pub", &[], None, None, std::time::Duration::from_secs(10)).await {
            let key = String::from_utf8_lossy(&r.stdout).trim().to_string();
            out["publicKey"] = json!((r.code == 0 && key.starts_with("ssh-")).then_some(key));
        }
    }
    out
}

/// `GET /api/cloud`: whether the person may work on the server, their environments and those
/// shared with them, and how many they may have.
pub async fn mine(State(state): State<AppState>, CurrentUser(user): CurrentUser) -> ApiResult<Json<Value>> {
    let granted = cloud::policy(&state, user.id).await;
    let cfg = granted.clone().unwrap_or(cloud::config(&state).await);
    let ids: Vec<Uuid> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT e.id FROM cloud_envs e WHERE {} ORDER BY e.user_id <> $1, e.created_at, e.id", cloud::USABLE)))
            .bind(user.id)
            // (without the feature, what others share is of no use)
            .bind(cfg.sharing && granted.is_some())
            .fetch_all(&state.db)
            .await?;
    let mut envs = Vec::new();
    for id in ids {
        if let Ok((env, o)) = visible(&state, &user, id).await {
            envs.push(env_json(&state, &env, &o, &cfg, true).await);
        }
    }
    let groups = crate::routes::projects::shareable_groups(&state, &user).await?;
    Ok(Json(json!({
        "available": granted.is_some(),
        "config": {
            "cpus": cfg.cpus, "memoryMib": cfg.memory_mib, "diskGib": cfg.disk_gib, "network": cfg.network, "approval": cfg.approval, "personalAuto": cfg.personal_auto,
            "idleStopMinutes": cfg.idle_stop_minutes, "noticeAfterDays": cfg.notice_after_days, "deleteAfterDays": cfg.delete_after_days,
            "allowKeepRunning": cfg.allow_keep_running, "sharing": cfg.sharing, "maxRunningPerPerson": cfg.max_running_per_person,
        },
        // how many of their own they may have, and the one chats work in when nothing else is chosen
        "maxEnvs": cloud::limit(&state, user.id, &cfg).await,
        "defaultEnvId": cloud::default_env(&state, user.id).await?.map(|e| e.id),
        "groups": groups.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        "envs": envs,
    })))
}

fn start_in_background(state: &AppState, env: Env, cfg: cloud::CloudConfig) {
    let state = state.clone();
    tokio::spawn(async move {
        let _ = cloud::ensure_running(&state, &env, &cfg).await;
    });
}

#[derive(Deserialize, Default)]
pub struct CreateBody {
    #[serde(default)]
    name: String,
}

/// `POST /api/cloud/envs`: makes another environment for the person (while they may have one
/// more) and starts it.
pub async fn create(State(state): State<AppState>, CurrentUser(user): CurrentUser, body: Option<Json<CreateBody>>) -> ApiResult<(StatusCode, Json<Value>)> {
    let cfg = cloud::policy(&state, user.id).await.ok_or_else(|| ApiError::Denied("your organization doesn't give you a cloud environment".into()))?;
    let name = body.map(|b| b.0.name).unwrap_or_default();
    let env = cloud::create(&state, user.id, &cfg, &name).await.map_err(|e| match e {
        cloud::CreateError::Limit(0) => ApiError::Denied("you can't have environments of your own; ask an administrator".into()),
        cloud::CreateError::Limit(n) => {
            ApiError::Denied(format!("you have as many environments as you may ({n}); delete one first, or ask an administrator for more"))
        }
        cloud::CreateError::Db(e) => e.into(),
    })?;
    start_in_background(&state, env.clone(), cfg);
    Ok((StatusCode::ACCEPTED, Json(json!({ "id": env.id }))))
}

/// `POST /api/cloud/envs/{id}/start`
pub async fn start(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let (env, _) = visible(&state, &user, id).await?;
    let cfg = cloud::policy(&state, user.id).await.ok_or_else(|| ApiError::Denied("your organization doesn't give you a cloud environment".into()))?;
    cloud::touch(&state, env.id).await;
    audit::log(&state, Some(&user), Some(&client), "cloud.started", Some(("cloud_env", id.to_string())), json!({ "reason": "manual" })).await;
    start_in_background(&state, env, cfg);
    Ok(StatusCode::ACCEPTED)
}

/// `POST /api/cloud/envs/{id}/stop`: shuts it down (and it isn't kept running any more).
pub async fn stop(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    if env.keep_running {
        managed(&o)?;
        sqlx::query("UPDATE cloud_envs SET keep_running = false WHERE id = $1").bind(id).execute(&state.db).await?;
    }
    cloud::stop(&state, id).await.map_err(ApiError::BadRequest)?;
    audit::log(&state, Some(&user), Some(&client), "cloud.stopped", Some(("cloud_env", id.to_string())), json!({ "reason": "manual" })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The settings an environment is (re)started with: the person's, or for an administrator
/// without the feature, the organization's.
async fn settings_for(state: &AppState, user: &User) -> ApiResult<cloud::CloudConfig> {
    match cloud::policy(state, user.id).await {
        Some(c) => Ok(c),
        None if user.is_admin() => Ok(cloud::config(state).await),
        None => Err(ApiError::Denied("your organization doesn't give you a cloud environment".into())),
    }
}

/// `POST /api/cloud/envs/{id}/restart`: shuts it down and starts it with today's settings
/// (size), in the background. What runs in it ends.
pub async fn restart(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let cfg = settings_for(&state, &user).await?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "cloud.restarted",
        Some(("cloud_env", id.to_string())),
        json!({ "cpus": cfg.cpus, "memoryMib": cfg.memory_mib, "diskGib": cloud::size(&env, &cfg).2 }),
    )
    .await;
    restart_in_background(&state, env, cfg);
    Ok(StatusCode::ACCEPTED)
}

fn restart_in_background(state: &AppState, env: Env, cfg: cloud::CloudConfig) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(e) = cloud::restart(&state, &env, &cfg).await {
            tracing::warn!(env = %env.id, "cloud environment didn't restart: {e}");
        }
    });
}

/// `POST /api/admin/cloud/restart`: restarts every running environment whose size isn't the
/// settings' any more. Answers how many.
pub async fn admin_restart(State(state): State<AppState>, AdminUser(admin): AdminUser, client: Client) -> ApiResult<Json<Value>> {
    let cfg = cloud::config(&state).await;
    let envs: Vec<Env> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e"))).fetch_all(&state.db).await?;
    let mut n = 0;
    for env in envs.into_iter().filter(|e| cloud::needs_restart(&state, e, &cfg)) {
        audit::log(
            &state,
            Some(&admin),
            Some(&client),
            "cloud.restarted",
            Some(("cloud_env", env.id.to_string())),
            json!({ "cpus": cfg.cpus, "memoryMib": cfg.memory_mib, "diskGib": cloud::size(&env, &cfg).2, "reason": "settings" }),
        )
        .await;
        restart_in_background(&state, env, cfg.clone());
        n += 1;
    }
    Ok(Json(json!({ "restarted": n })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderBody {
    guest_port: i32,
}

/// `PATCH /api/cloud/envs/{id}/folders/{folder}`: which port in the environment the folder's app
/// port leads to.
pub async fn update_folder(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path((id, folder)): Path<(Uuid, String)>,
    Json(req): Json<FolderBody>,
) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    if !(1..=65535).contains(&req.guest_port) {
        return Err(ApiError::bad("the port is between 1 and 65535"));
    }
    let port: Option<Option<i32>> = sqlx::query_scalar("UPDATE cloud_folders SET guest_port = $3 WHERE env_id = $1 AND folder = $2 RETURNING port")
        .bind(id)
        .bind(&folder)
        .bind(req.guest_port)
        .fetch_optional(&state.db)
        .await?;
    let port = port.ok_or(ApiError::NotFound("folder"))?;
    if let Some(port) = port {
        let p = cloud::ports::Port { folder: folder.clone(), port, guest_port: req.guest_port, kind: "http".into() };
        cloud::ports::forward_live(&cloud::vm(&state, env.id), std::slice::from_ref(&p)).await;
        // (HTTPS on 443, plain HTTP elsewhere)
        cloud::ports::publish(&state, port, req.guest_port, "http").await;
    }
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "cloud.updated",
        Some(("cloud_env", id.to_string())),
        json!({ "folder": folder, "guestPort": req.guest_port }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortBody {
    name: String,
    guest_port: i32,
    /// `tcp` (databases and the like) or `http` (a web app)
    kind: String,
}

/// `POST /api/cloud/envs/{id}/ports`: another port of the server leading into the environment,
/// forwarded at once when it runs and published on the tailnet.
pub async fn add_port(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<PortBody>,
) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let name = req.name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 40 {
        return Err(ApiError::bad("give the port a name of up to 40 characters"));
    }
    if !(1..=65535).contains(&req.guest_port) {
        return Err(ApiError::bad("the port is between 1 and 65535"));
    }
    if !matches!(req.kind.as_str(), "tcp" | "http") {
        return Err(ApiError::bad("kind is tcp or http"));
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM cloud_ports WHERE env_id = $1").bind(id).fetch_one(&state.db).await?;
    if n >= cloud::ports::MAX_EXTRA {
        return Err(ApiError::bad(format!("an environment has at most {} more ports", cloud::ports::MAX_EXTRA)));
    }
    let (_, p) = cloud::ports::add(&state, id, &name, req.guest_port, &req.kind).await.map_err(ApiError::bad)?;
    cloud::ports::forward_live(&cloud::vm(&state, env.id), std::slice::from_ref(&p)).await;
    cloud::ports::publish(&state, p.port, p.guest_port, &p.kind).await;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "cloud.port_added",
        Some(("cloud_env", id.to_string())),
        json!({ "name": name, "port": p.port, "guestPort": p.guest_port, "kind": p.kind }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/cloud/envs/{id}/ports/{port}`: takes one of the environment's other ports away.
pub async fn delete_port(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path((id, port_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let row: Option<(String, i32, i32, String)> =
        sqlx::query_as("DELETE FROM cloud_ports WHERE id = $1 AND env_id = $2 RETURNING name, port, guest_port, kind")
            .bind(port_id)
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let (name, port, guest_port, kind) = row.ok_or(ApiError::NotFound("port"))?;
    let vm = cloud::vm(&state, env.id);
    if vm.pid().is_some() {
        if let Err(e) = vm.hostfwd_remove(port as u16).await {
            tracing::warn!(port, "the forward can't be taken off: {e}");
        }
    }
    cloud::ports::unpublish(&state, port, &kind).await;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "cloud.port_removed",
        Some(("cloud_env", id.to_string())),
        json!({ "name": name, "port": port, "guestPort": guest_port, "kind": kind }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBody {
    /// stays up while nobody uses it (and comes back after a restart of the server)
    keep_running: Option<bool>,
    /// still needed: answers the question whether it is
    keep: Option<bool>,
    name: Option<String>,
    /// who else works in it: `private`, `everyone` or `groups` (those of `groupIds`)
    access: Option<String>,
    group_ids: Option<Vec<Uuid>>,
    /// the person's chats work in it when nothing else is chosen (`true`; one of their own)
    default: Option<bool>,
}

/// `PATCH /api/cloud/envs/{id}`
pub async fn update(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateBody>,
) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    if let Some(k) = req.keep_running {
        if k && !cloud::config(&state).await.allow_keep_running {
            return Err(ApiError::Denied("your organization doesn't let environments run while they aren't used".into()));
        }
        sqlx::query("UPDATE cloud_envs SET keep_running = $2 WHERE id = $1").bind(id).bind(k).execute(&state.db).await?;
        if k && env.last_error.is_some() {
            sqlx::query("UPDATE cloud_envs SET last_error = NULL WHERE id = $1").bind(id).execute(&state.db).await?;
        }
        audit::log(&state, Some(&user), Some(&client), "cloud.updated", Some(("cloud_env", id.to_string())), json!({ "keepRunning": k })).await;
    }
    if let Some(n) = &req.name {
        let name = cloud::clean_name(n);
        if name.is_empty() {
            return Err(ApiError::bad("give the environment a name"));
        }
        sqlx::query("UPDATE cloud_envs SET name = $2 WHERE id = $1").bind(id).bind(&name).execute(&state.db).await?;
        audit::log(&state, Some(&user), Some(&client), "cloud.updated", Some(("cloud_env", id.to_string())), json!({ "name": name })).await;
    }
    if req.access.is_some() || req.group_ids.is_some() {
        let access = req.access.as_deref().unwrap_or(&env.access);
        if !matches!(access, "private" | "everyone" | "groups") {
            return Err(ApiError::bad("access is private, everyone or groups"));
        }
        if access != "private" && !cloud::config(&state).await.sharing {
            return Err(ApiError::Denied("your organization doesn't let people share environments".into()));
        }
        let mut tx = state.db.begin().await?;
        sqlx::query("UPDATE cloud_envs SET access = $2 WHERE id = $1").bind(id).bind(access).execute(&mut *tx).await?;
        if let Some(groups) = &req.group_ids {
            // only groups this person can share with; what they can't see stays as it is
            let allowed: Vec<Uuid> = crate::routes::projects::shareable_groups(&state, &user).await?.into_iter().map(|g| g.0).collect();
            if let Some(g) = groups.iter().find(|g| !allowed.contains(g)) {
                return Err(ApiError::bad(format!("you can't share with the group {g}")));
            }
            sqlx::query("DELETE FROM cloud_env_groups WHERE env_id = $1 AND group_id = ANY($2)").bind(id).bind(&allowed).execute(&mut *tx).await?;
            for g in groups {
                sqlx::query("INSERT INTO cloud_env_groups (env_id, group_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                    .bind(id)
                    .bind(g)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let names: Vec<String> =
            sqlx::query_scalar("SELECT g.name FROM cloud_env_groups eg JOIN groups g ON g.id = eg.group_id WHERE eg.env_id = $1 ORDER BY g.name")
                .bind(id)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        audit::log(
            &state,
            Some(&user),
            Some(&client),
            "cloud.shared",
            Some(("cloud_env", id.to_string())),
            json!({ "name": env.name, "access": access, "groups": names }),
        )
        .await;
    }
    if req.default == Some(true) {
        if env.user_id != user.id {
            return Err(ApiError::bad("your default is one of your own environments"));
        }
        sqlx::query("INSERT INTO cloud_users (user_id, default_env) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET default_env = $2")
            .bind(user.id)
            .bind(id)
            .execute(&state.db)
            .await?;
    }
    if req.keep == Some(true) && env.notice_at.is_some() {
        cloud::touch(&state, id).await;
        audit::log(&state, Some(&user), Some(&client), "cloud.kept", Some(("cloud_env", id.to_string())), json!({ "noticeAt": env.notice_at })).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/cloud/envs/{id}`: the environment and its disk go, with everything in it.
pub async fn delete(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    cloud::delete(&state, id).await.map_err(ApiError::BadRequest)?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "cloud.deleted",
        Some(("cloud_env", id.to_string())),
        json!({ "reason": "manual", "user": env.user_id, "name": env.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/cloud/envs/{id}/login`: the user and password of the environment's terminal (the
/// password is made when first asked for).
pub async fn login(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let password = cloud::console_password(&state, env.id, false).await.map_err(ApiError::BadRequest)?;
    Ok(Json(json!({ "user": cloud::seed::USER, "password": password })))
}

/// `POST /api/cloud/envs/{id}/login`: a new password for the terminal.
pub async fn renew_login(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let password = cloud::console_password(&state, env.id, true).await.map_err(ApiError::BadRequest)?;
    audit::log(&state, Some(&user), Some(&client), "cloud.password", Some(("cloud_env", id.to_string())), json!({})).await;
    Ok(Json(json!({ "user": cloud::seed::USER, "password": password })))
}

/// `GET /api/cloud/envs/{id}/terminal`: a WebSocket to the environment's serial console (its
/// login prompt): what is typed goes in, what it prints comes back, as binary messages.
pub async fn terminal(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    let vm = cloud::vm(&state, env.id);
    let console = vm.terminal().await.map_err(ApiError::BadRequest)?;
    audit::log(&state, Some(&user), Some(&client), "cloud.terminal", Some(("cloud_env", id.to_string())), json!({})).await;
    cloud::touch(&state, env.id).await;
    Ok(upgrade.on_upgrade(move |socket| bridge(socket, console)))
}

async fn bridge(socket: WebSocket, console: tokio::net::UnixStream) {
    use futures::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut sink, mut stream) = socket.split();
    let (mut from_vm, mut to_vm) = console.into_split();
    let out = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match from_vm.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = sink.send(Message::Close(None)).await;
    };
    let input = async {
        while let Some(Ok(m)) = stream.next().await {
            let bytes = match m {
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Close(_) => break,
                _ => continue,
            };
            if to_vm.write_all(&bytes).await.is_err() {
                break;
            }
        }
    };
    // whichever side ends first ends the connection (and frees the console for the next one)
    tokio::select! {
        _ = out => {}
        _ = input => {}
    }
}

/// `GET /api/cloud/envs/{id}/console`: the end of the VM's console output (why it doesn't start).
pub async fn console(State(state): State<AppState>, CurrentUser(user): CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    let (env, o) = visible(&state, &user, id).await?;
    managed(&o)?;
    Ok(Json(json!({ "text": cloud::vm(&state, env.id).console_tail(20_000) })))
}

/// `GET /api/admin/cloud`: every environment on the server, and how many each person may have.
pub async fn admin_list(State(state): State<AppState>, AdminUser(_): AdminUser) -> ApiResult<Json<Value>> {
    let cfg = cloud::config(&state).await;
    let envs: Vec<Env> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e ORDER BY e.last_used_at DESC"))).fetch_all(&state.db).await?;
    let people: Vec<(Uuid, String, String, Option<i32>)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email, cu.max_envs FROM users u LEFT JOIN cloud_users cu ON cu.user_id = u.id WHERE u.status = 'active' ORDER BY lower(u.name), u.id",
    )
    .fetch_all(&state.db)
    .await?;
    let names: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM users WHERE id IN (SELECT user_id FROM cloud_envs)").fetch_all(&state.db).await?;
    let mut out = Vec::new();
    for env in &envs {
        let name = names.iter().find(|n| n.0 == env.user_id).map(|n| n.1.clone()).unwrap_or_default();
        out.push(env_json(&state, env, &Owner { name, mine: false, manage: true }, &cfg, false).await);
    }
    let running = state.cloud.iter().filter(|e| e.value().pid().is_some()).count();
    let images: Vec<Value> = cloud::images().into_iter().map(|(name, url)| json!({ "name": name, "url": url })).collect();
    Ok(Json(json!({
        "envs": out, "running": running, "maxRunning": cfg.max_running, "maxEnvs": cfg.max_envs, "images": images,
        "people": people.iter().map(|(id, name, email, max)| json!({
            "id": id, "name": name, "email": email, "maxEnvs": max, "envs": envs.iter().filter(|e| e.user_id == *id).count(),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitBody {
    /// how many environments the person may have (`null`: as the settings say)
    max_envs: Option<i32>,
}

/// `PUT /api/admin/cloud/users/{id}`: how many environments one person may have. Those they
/// have beyond a smaller number stay; they can't make more.
pub async fn admin_set_limit(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<LimitBody>,
) -> ApiResult<StatusCode> {
    if req.max_envs.is_some_and(|n| !(0..=cloud::MAX_ENVS as i32).contains(&n)) {
        return Err(ApiError::bad(format!("a person has between 0 and {} environments", cloud::MAX_ENVS)));
    }
    let email: Option<String> = sqlx::query_scalar("SELECT email FROM users WHERE id = $1").bind(id).fetch_optional(&state.db).await?;
    let email = email.ok_or(ApiError::NotFound("user"))?;
    sqlx::query("INSERT INTO cloud_users (user_id, max_envs) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET max_envs = $2")
        .bind(id)
        .bind(req.max_envs)
        .execute(&state.db)
        .await?;
    audit::log(&state, Some(&admin), Some(&client), "cloud.limit", Some(("user", id.to_string())), json!({ "email": email, "maxEnvs": req.max_envs })).await;
    Ok(StatusCode::NO_CONTENT)
}
