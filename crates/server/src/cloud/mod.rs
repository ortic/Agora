//! Cloud environments: virtual machines on the server in which models work on code like they do
//! in a dev container on the person's computer. One keeps running when the person's computer is
//! off, so a project can stay up.
//!
//! Who may have one is the `cloud` feature (granted like the desktop app's features), and how
//! many is set there for everyone and per person. An environment belongs to the person who made
//! it; they can share it with everyone or with groups, who then work in it too. A chat that runs
//! "on the server" gets the code tools of Agora Desktop, acting in the project's folder in an
//! environment instead of on the person's computer: the one chosen for the chat, else for the
//! project (by the person, or by its owner), else the person's default. A person's first
//! environment is created at its first use, and one is started when an answer needs it; it stops when it hasn't been used for
//! a while unless its owner keeps it running, and when it hasn't been used for weeks its owner
//! is asked whether it is still needed; unanswered, it is deleted.
//!
//! VMs run on the replica that started them (QEMU keeps running across restarts of Agora,
//! which connects to them again at start-up).

pub mod auto;
pub mod chat_files;
pub mod collect;
pub mod files;
pub mod iso;
pub mod ports;
pub mod runner;
pub mod seed;
pub mod tools;
pub mod vm;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::auth::User;
use crate::desktop::{Done, Session, SessionTool};
use vm::{Phase, Vm};

/// How long a VM may take from its start until the runner in it answers (a first boot under
/// emulation takes minutes).
const BOOT_TIMEOUT: Duration = Duration::from_secs(900);
/// How long a VM's system has to shut down before QEMU is ended.
const STOP_GRACE: Duration = Duration::from_secs(60);
/// The folder of chats without a project.
pub const CHATS_FOLDER: &str = "chats";

// ---- settings ------------------------------------------------------------------------------

/// Settings of the `cloud` feature.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudConfig {
    /// The system new environments start from: a cloud image (qcow2 or raw; see [`images`]),
    /// as a URL (downloaded once) or a path on the server.
    pub image: String,
    /// The image's SHA-256, checked after the download (optional).
    pub image_sha256: String,
    pub cpus: u32,
    pub memory_mib: u32,
    pub disk_gib: u32,
    /// May environments reach the network (and the internet)?
    pub network: bool,
    /// `ask`: the person confirms commands and file changes in the chat; `auto`.
    pub approval: String,
    /// With `ask`: may people choose, per project and for their own chats, what runs without
    /// asking?
    pub personal_auto: bool,
    /// Seconds a command may run.
    pub command_timeout_secs: u64,
    /// Minutes without use after which an environment stops, unless it is kept running (0: never).
    pub idle_stop_minutes: u32,
    /// Days without use after which its owner is asked whether it is still needed (0: never).
    pub notice_after_days: u32,
    /// Days after that until an environment nobody kept is deleted (0: never).
    pub delete_after_days: u32,
    /// May people keep their environment running while it isn't used?
    pub allow_keep_running: bool,
    /// May people share an environment of theirs with others (everyone, or groups)?
    pub sharing: bool,
    /// How many environments a person may have (per person, an administrator can set another number).
    pub max_envs: u32,
    /// How many of one person's environments may run at once (0: as many as they have).
    pub max_running_per_person: u32,
    /// How many environments may run on the server at once.
    pub max_running: u32,
}

/// The most environments one person can be given.
pub const MAX_ENVS: u32 = 50;

/// The usual cloud images, for this server's architecture: (name, URL). Only releases whose
/// glibc runs the runner (the server's own binary, built on a current system) are listed.
pub fn images() -> Vec<(&'static str, String)> {
    let arm = std::env::consts::ARCH == "aarch64";
    let (deb, rpm) = if arm { ("arm64", "aarch64") } else { ("amd64", "x86_64") };
    vec![
        ("Ubuntu 26.04 LTS", format!("https://cloud-images.ubuntu.com/releases/26.04/release/ubuntu-26.04-server-cloudimg-{deb}.img")),
        ("Ubuntu 24.04 LTS", format!("https://cloud-images.ubuntu.com/releases/24.04/release/ubuntu-24.04-server-cloudimg-{deb}.img")),
        ("Debian 13 (trixie)", format!("https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-{deb}.qcow2")),
        ("Fedora 44", format!("https://dl.fedoraproject.org/pub/fedora/linux/releases/44/Cloud/{rpm}/images/Fedora-Cloud-Base-Generic-44-1.7.{rpm}.qcow2")),
        ("AlmaLinux 10", format!("https://repo.almalinux.org/almalinux/10/cloud/{rpm}/images/AlmaLinux-10-GenericCloud-latest.{rpm}.qcow2")),
        ("Rocky Linux 10", format!("https://dl.rockylinux.org/pub/rocky/10/images/{rpm}/Rocky-10-GenericCloud-Base.latest.{rpm}.qcow2")),
    ]
}

/// The name of a listed image, for the model and the pages.
pub fn image_name(url: &str) -> Option<&'static str> {
    images().into_iter().find(|(_, u)| u == url).map(|(n, _)| n)
}

impl Default for CloudConfig {
    fn default() -> Self {
        CloudConfig {
            image: images()[0].1.clone(),
            image_sha256: String::new(),
            cpus: 2,
            memory_mib: 4096,
            disk_gib: 30,
            network: true,
            approval: "ask".into(),
            personal_auto: true,
            command_timeout_secs: 1800,
            idle_stop_minutes: 120,
            notice_after_days: 30,
            delete_after_days: 14,
            allow_keep_running: true,
            sharing: true,
            max_envs: 1,
            max_running_per_person: 0,
            max_running: 20,
        }
    }
}

impl CloudConfig {
    /// Checks and tidies what an administrator entered.
    pub fn clean(mut self) -> Result<CloudConfig, String> {
        self.image = self.image.trim().to_string();
        self.image_sha256 = self.image_sha256.trim().to_ascii_lowercase();
        if self.image.is_empty() {
            return Err("give the system image (a URL or a path on the server)".into());
        }
        if !self.image_sha256.is_empty() && (self.image_sha256.len() != 64 || !self.image_sha256.chars().all(|c| c.is_ascii_hexdigit())) {
            return Err("the SHA-256 is 64 hexadecimal digits".into());
        }
        if !matches!(self.approval.as_str(), "ask" | "auto") {
            return Err("approval is ask or auto".into());
        }
        if !(1..=64).contains(&self.cpus) || !(512..=262_144).contains(&self.memory_mib) || !(4..=4096).contains(&self.disk_gib) {
            return Err("an environment has 1–64 processors, 512 MiB–256 GiB of memory and a disk of 4–4096 GiB".into());
        }
        self.command_timeout_secs = self.command_timeout_secs.clamp(10, 86_400);
        self.max_running = self.max_running.max(1);
        self.max_envs = self.max_envs.clamp(1, MAX_ENVS);
        Ok(self)
    }
}

/// The feature's settings when `user` was granted it.
pub async fn policy(state: &AppState, user: Uuid) -> Option<CloudConfig> {
    let config: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT f.config FROM desktop_features f WHERE f.key = 'cloud' AND {}",
        crate::desktop::FEATURE_ACCESS
    )))
    .bind(user)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    config.map(|c| serde_json::from_value(c).unwrap_or_default())
}

/// The feature's settings, whoever has it.
pub async fn config(state: &AppState) -> CloudConfig {
    let config: Option<Value> = sqlx::query_scalar("SELECT config FROM desktop_features WHERE key = 'cloud'").fetch_optional(&state.db).await.ok().flatten();
    config.map(|c| serde_json::from_value(c).unwrap_or_default()).unwrap_or_default()
}

// ---- environments --------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Env {
    pub id: Uuid,
    /// its owner
    pub user_id: Uuid,
    pub name: String,
    /// who else works in it: `private` (nobody), `everyone`, `groups`
    pub access: String,
    pub cpus: i32,
    pub memory_mib: i32,
    pub disk_gib: i32,
    pub image: String,
    pub keep_running: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub last_used_at: chrono::DateTime<chrono::Utc>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub stopped_at: Option<chrono::DateTime<chrono::Utc>>,
    pub notice_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_error: Option<String>,
}

pub const ENV_COLUMNS: &str = "e.id, e.user_id, e.name, e.access, e.cpus, e.memory_mib, e.disk_gib, e.image, e.keep_running, e.created_at, e.last_used_at, e.started_at, e.stopped_at, e.notice_at, e.last_error";

pub async fn load(state: &AppState, id: Uuid) -> Result<Option<Env>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e WHERE e.id = $1"))).bind(id).fetch_optional(&state.db).await
}

/// The environments a person may work in: their own, and (`$2`: while people may share) those
/// shared with them.
pub const USABLE: &str = "(e.user_id = $1 OR ($2 AND (e.access = 'everyone' OR (e.access = 'groups' AND EXISTS (
    SELECT 1 FROM cloud_env_groups eg JOIN group_members gm ON gm.group_id = eg.group_id WHERE eg.env_id = e.id AND gm.user_id = $1)))))";

/// The environment, when the person may work in it.
pub async fn usable(state: &AppState, user: Uuid, cfg: &CloudConfig, id: Uuid) -> Option<Env> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e WHERE e.id = $3 AND {USABLE}")))
        .bind(user)
        .bind(cfg.sharing)
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| tracing::error!("cloud environment: {e}"))
        .ok()
        .flatten()
}

/// How many environments the person may have: what an administrator set for them, else the settings'.
pub async fn limit(state: &AppState, user: Uuid, cfg: &CloudConfig) -> u32 {
    let own: Option<i32> =
        sqlx::query_scalar("SELECT max_envs FROM cloud_users WHERE user_id = $1").bind(user).fetch_optional(&state.db).await.ok().flatten().flatten();
    own.map_or(cfg.max_envs, |n| n.clamp(0, MAX_ENVS as i32) as u32)
}

/// The person's own environments, oldest first.
pub async fn own_envs(state: &AppState, user: Uuid) -> Result<Vec<Env>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e WHERE e.user_id = $1 ORDER BY e.created_at, e.id")))
        .bind(user)
        .fetch_all(&state.db)
        .await
}

/// The environment the person's chats work in when nothing else names one: the one they chose
/// among their own, else their oldest.
pub async fn default_env(state: &AppState, user: Uuid) -> Result<Option<Env>, sqlx::Error> {
    let chosen: Option<Uuid> =
        sqlx::query_scalar("SELECT default_env FROM cloud_users WHERE user_id = $1").bind(user).fetch_optional(&state.db).await?.flatten();
    let mut own = own_envs(state, user).await?;
    let at = own.iter().position(|e| Some(e.id) == chosen).unwrap_or(0);
    Ok((!own.is_empty()).then(|| own.swap_remove(at)))
}

/// Why the person can't have another environment.
#[derive(Debug)]
pub enum CreateError {
    /// they have as many as they may (that many)
    Limit(u32),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for CreateError {
    fn from(e: sqlx::Error) -> Self {
        CreateError::Db(e)
    }
}

/// A name as people gave it: one line of up to 60 characters.
pub fn clean_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(60).collect()
}

/// Makes another environment for the person, with today's settings, while they may have one
/// more. Without a name it is called "Main" (their first) or "Environment <n>".
pub async fn create(state: &AppState, user: Uuid, cfg: &CloudConfig, name: &str) -> Result<Env, CreateError> {
    let most = limit(state, user, cfg).await;
    let mut tx = state.db.begin().await?;
    // one at a time per person, so two requests at once can't both be the last one allowed
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 15))").bind(user).execute(&mut *tx).await?;
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM cloud_envs WHERE user_id = $1").bind(user).fetch_all(&mut *tx).await?;
    if names.len() as u32 >= most {
        return Err(CreateError::Limit(most));
    }
    let mut name = clean_name(name);
    if name.is_empty() {
        name = if names.is_empty() {
            "Main".into()
        } else {
            (names.len() + 1..).map(|n| format!("Environment {n}")).find(|n| !names.contains(n)).expect("a free name")
        };
    }
    let id = new_id();
    sqlx::query("INSERT INTO cloud_envs (id, user_id, name, cpus, memory_mib, disk_gib, image) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(id)
        .bind(user)
        .bind(&name)
        .bind(cfg.cpus as i32)
        .bind(cfg.memory_mib as i32)
        .bind(cfg.disk_gib as i32)
        .bind(&cfg.image)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::audit::log(
        state,
        None,
        None,
        "cloud.created",
        Some(("cloud_env", id.to_string())),
        json!({ "user": user, "name": name, "cpus": cfg.cpus, "memoryMib": cfg.memory_mib, "diskGib": cfg.disk_gib, "image": cfg.image }),
    )
    .await;
    Ok(load(state, id).await?.ok_or(sqlx::Error::RowNotFound)?)
}

/// Where a chat of the person works: the first of `wanted` (the chat's, the person's choice for
/// the project, the project's) they may work in, else their default, made when they have none
/// yet. `None`: they have none and may not have one.
pub async fn resolve(state: &AppState, user: Uuid, cfg: &CloudConfig, wanted: &[Option<Uuid>]) -> Option<Env> {
    for id in wanted.iter().flatten() {
        if let Some(e) = usable(state, user, cfg, *id).await {
            return Some(e);
        }
    }
    let found = async {
        if let Some(e) = default_env(state, user).await? {
            return Ok(Some(e));
        }
        match create(state, user, cfg, "").await {
            Ok(e) => Ok(Some(e)),
            // (made by another answer meanwhile, or they may have none of their own)
            Err(CreateError::Limit(_)) => default_env(state, user).await,
            Err(CreateError::Db(e)) => Err(e),
        }
    };
    found.await.map_err(|e: sqlx::Error| tracing::error!("cloud environment: {e}")).ok().flatten()
}

/// The VM of an environment (this replica's handle on it).
pub fn vm(state: &AppState, id: Uuid) -> Arc<Vm> {
    state.cloud.entry(id).or_insert_with(|| Vm::new(id, state.config.cloud_dir.join("envs").join(id.to_string()))).clone()
}

/// What the environment is doing, as people see it.
pub fn phase(state: &AppState, env: &Env) -> Phase {
    let vm = vm(state, env.id);
    match vm.phase() {
        Phase::Stopped if vm.pid().is_some() => Phase::Starting("Connecting".into()),
        // (an error is cleared when it starts)
        Phase::Stopped => env.last_error.clone().map_or(Phase::Stopped, Phase::Failed),
        p => p,
    }
}

fn hostname(env: &Env) -> String {
    format!("agora-{}", &env.id.simple().to_string()[24..])
}

/// Starts the environment when it doesn't run and waits until it can be used.
pub async fn ensure_running(state: &AppState, env: &Env, cfg: &CloudConfig) -> Result<Arc<Vm>, String> {
    let vm = vm(state, env.id);
    if vm.is_ready() {
        return Ok(vm);
    }
    let _one = vm.lifecycle.lock().await;
    if vm.is_ready() {
        return Ok(vm.clone());
    }
    let started = Instant::now();
    let result = start_locked(state, &vm, env, cfg).await;
    match &result {
        Ok(()) => {
            let _ = sqlx::query("UPDATE cloud_envs SET started_at = now(), stopped_at = NULL, last_error = NULL WHERE id = $1")
                .bind(env.id)
                .execute(&state.db)
                .await;
            // the terminal's password, when there is one (a new disk doesn't have it yet)
            if let Some(pw) = stored_password(state, env.id).await
                && let Err(e) = set_password(&vm, &pw).await
            {
                tracing::warn!(env = %env.id, "the terminal's password can't be set: {e}");
            }
            tracing::info!(env = %env.id, secs = started.elapsed().as_secs(), "cloud environment running");
        }
        Err(e) => {
            vm.set_phase(Phase::Failed(e.clone()));
            let _ = sqlx::query("UPDATE cloud_envs SET last_error = $2, stopped_at = now() WHERE id = $1").bind(env.id).bind(e).execute(&state.db).await;
            tracing::warn!(env = %env.id, "cloud environment didn't start: {e}");
        }
    }
    result.map(|_| vm.clone())
}

async fn start_locked(state: &AppState, vm: &Arc<Vm>, env: &Env, cfg: &CloudConfig) -> Result<(), String> {
    if vm.pid().is_none() {
        let running = state.cloud.iter().filter(|e| *e.key() != env.id && e.value().pid().is_some()).count();
        if running >= cfg.max_running as usize {
            return Err(format!("the server runs as many environments as it may ({running}); try again later or ask an administrator"));
        }
        if cfg.max_running_per_person > 0 {
            let others: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM cloud_envs WHERE user_id = $1 AND id <> $2")
                .bind(env.user_id)
                .bind(env.id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
            let running = others.iter().filter(|id| state.cloud.get(id).is_some_and(|v| v.pid().is_some())).count();
            if running >= cfg.max_running_per_person as usize {
                return Err(format!(
                    "{running} of its owner's environments run already, as many as one person may have running at once; stop one of them first"
                ));
            }
        }
    }
    let image = if vm.disk_exists() || vm.pid().is_some() {
        PathBuf::from(&env.image)
    } else {
        vm.set_phase(Phase::Starting("Getting the system image".into()));
        // the image is fetched with today's checksum when it is the configured one
        let sha = (env.image == cfg.image).then_some(cfg.image_sha256.as_str());
        let v = vm.clone();
        vm::image(&state.config, &env.image, sha, move |pct| v.set_phase(Phase::Starting(format!("Downloading the system image ({pct} %)")))).await?
    };
    // today's settings, whenever it starts (a disk only grows)
    let (cpus, memory_mib, disk_gib) = size(env, cfg);
    if (cpus, memory_mib, disk_gib) != (env.cpus, env.memory_mib, env.disk_gib) {
        let _ = sqlx::query("UPDATE cloud_envs SET cpus = $2, memory_mib = $3, disk_gib = $4 WHERE id = $1")
            .bind(env.id)
            .bind(cpus)
            .bind(memory_mib)
            .bind(disk_gib)
            .execute(&state.db)
            .await;
    }
    let spec = vm::Spec {
        cpus: cpus.max(1) as u32,
        memory_mib: memory_mib.max(512) as u32,
        disk_gib: disk_gib.max(4) as u32,
        image,
        network: cfg.network,
        hostname: hostname(env),
        forwards: {
            ports::assign(state, env.id).await;
            // (a port something else holds would keep QEMU from starting at all)
            let mut fwd = Vec::new();
            for p in ports::all_of_env(state, env.id).await {
                match std::net::TcpListener::bind(("127.0.0.1", p.port as u16)) {
                    Ok(_) => fwd.push((p.port as u16, p.guest_port as u16)),
                    Err(e) => tracing::warn!(env = %env.id, port = p.port, "the app port is taken on the server, so it isn't forwarded: {e}"),
                }
            }
            fwd
        },
    };
    vm.start(&state.config, &spec, BOOT_TIMEOUT).await
}

/// The terminal's password of an environment, if it has one.
async fn stored_password(state: &AppState, env: Uuid) -> Option<String> {
    let sealed: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT console_password_enc FROM cloud_envs WHERE id = $1").bind(env).fetch_optional(&state.db).await.ok().flatten().flatten();
    sealed.and_then(|s| state.secrets.decrypt(&s).ok())
}

/// The password the `agora` user logs in with on the environment's terminal: made when first
/// asked for (or anew with `renew`), and set in the VM when it runs (else at its next start).
pub async fn console_password(state: &AppState, env: Uuid, renew: bool) -> Result<String, String> {
    if !renew && let Some(pw) = stored_password(state, env).await {
        return Ok(pw);
    }
    let pw = new_password();
    let sealed = state.secrets.encrypt(&pw).map_err(|e| e.to_string())?;
    sqlx::query("UPDATE cloud_envs SET console_password_enc = $2 WHERE id = $1").bind(env).bind(sealed).execute(&state.db).await.map_err(|e| e.to_string())?;
    let vm = vm(state, env);
    if vm.is_ready() {
        set_password(&vm, &pw).await?;
    }
    Ok(pw)
}

/// Easy to type: four groups of four lowercase letters and digits (about 80 bits).
fn new_password() -> String {
    const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut buf = [0u8; 16];
    rand::fill(&mut buf);
    let s: Vec<char> = buf.iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect();
    s.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

async fn set_password(vm: &Vm, pw: &str) -> Result<(), String> {
    let line = format!("{}:{pw}\n", seed::USER);
    // (a new hash also lifts the lock cloud-init put on the password)
    let r = vm.exec("sudo -n chpasswd", &[], Some(line.as_bytes()), None, Duration::from_secs(30)).await?;
    if r.code == 0 { Ok(()) } else { Err(r.stderr.trim().to_string()) }
}

/// The size an environment starts with: today's settings, but its disk never shrinks.
pub fn size(env: &Env, cfg: &CloudConfig) -> (i32, i32, i32) {
    (cfg.cpus as i32, cfg.memory_mib as i32, env.disk_gib.max(cfg.disk_gib as i32))
}

/// It runs with another size than the settings give it now: a restart applies them.
pub fn needs_restart(state: &AppState, env: &Env, cfg: &CloudConfig) -> bool {
    let Some((cpus, memory)) = vm(state, env.id).running_size() else { return false };
    let (want_cpus, want_memory, want_disk) = size(env, cfg);
    // (as QEMU was given them: within its bounds)
    cpus != want_cpus.clamp(1, 64) as u32 || memory != want_memory.clamp(512, 262_144) as u32 || want_disk > env.disk_gib
}

/// Shuts an environment down and starts it again with today's settings.
pub async fn restart(state: &AppState, env: &Env, cfg: &CloudConfig) -> Result<(), String> {
    stop(state, env.id).await?;
    let env = load(state, env.id).await.map_err(|e| e.to_string())?.ok_or("the environment is gone")?;
    ensure_running(state, &env, cfg).await.map(|_| ())
}

/// Shuts an environment down (its disk stays).
/// (Not one at a time with starts: a start that waits for the VM gives up when it ends.)
pub async fn stop(state: &AppState, id: Uuid) -> Result<(), String> {
    let vm = vm(state, id);
    let r = vm.stop(STOP_GRACE).await;
    let _ = sqlx::query("UPDATE cloud_envs SET stopped_at = now() WHERE id = $1").bind(id).execute(&state.db).await;
    r
}

/// Stops an environment and removes it with its disk.
pub async fn delete(state: &AppState, id: Uuid) -> Result<(), String> {
    let vm = vm(state, id);
    let published = ports::all_of_env(state, id).await;
    vm.stop(Duration::from_secs(10)).await?;
    {
        // a start that was under way has given up by now (or is still downloading the image)
        let _one = vm.lifecycle.lock().await;
        vm.stop(Duration::from_secs(10)).await?;
        vm.remove_files().map_err(|e| format!("the environment's files can't be removed: {e}"))?;
    }
    sqlx::query("DELETE FROM cloud_envs WHERE id = $1").bind(id).execute(&state.db).await.map_err(|e| e.to_string())?;
    state.cloud.remove(&id);
    for p in published {
        ports::unpublish(state, p.port, &p.kind).await;
    }
    Ok(())
}

/// Notes that the environment is in use (it isn't stopped or deleted for being idle).
pub async fn touch(state: &AppState, id: Uuid) {
    let _ = sqlx::query("UPDATE cloud_envs SET last_used_at = now(), notice_at = NULL WHERE id = $1").bind(id).execute(&state.db).await;
}

/// The folder of a project (or of chats without one) in an environment, relative to
/// [`seed::PROJECTS`]. It is fixed at first use, so renaming the project keeps its files.
pub async fn folder(state: &AppState, env: Uuid, project: Option<(Uuid, &str)>) -> Result<String, sqlx::Error> {
    let Some((project, name)) = project else {
        sqlx::query("INSERT INTO cloud_folders (env_id, folder) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(env)
            .bind(CHATS_FOLDER)
            .execute(&state.db)
            .await?;
        return Ok(CHATS_FOLDER.into());
    };
    if let Some(f) =
        sqlx::query_scalar("SELECT folder FROM cloud_folders WHERE env_id = $1 AND project_id = $2").bind(env).bind(project).fetch_optional(&state.db).await?
    {
        return Ok(f);
    }
    let base = folder_name(name);
    for n in 1..1000 {
        let f = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        let r = sqlx::query("INSERT INTO cloud_folders (env_id, project_id, folder) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(env)
            .bind(project)
            .bind(&f)
            .execute(&state.db)
            .await;
        match r {
            Ok(r) if r.rows_affected() == 1 => return Ok(f),
            // another answer made it meanwhile
            Err(sqlx::Error::Database(e)) if e.constraint() == Some("cloud_folders_project") => break,
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    sqlx::query_scalar("SELECT folder FROM cloud_folders WHERE env_id = $1 AND project_id = $2").bind(env).bind(project).fetch_one(&state.db).await
}

/// A folder name for a project: lowercase letters, digits and `-`.
fn folder_name(project: &str) -> String {
    let s: String = project.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let s: String = s.chars().take(40).collect();
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() || s == CHATS_FOLDER { format!("project-{s}").trim_end_matches('-').to_string() } else { s }
}

// ---- in an answer --------------------------------------------------------------------------

/// Where an answer's code tools act: a folder in an environment.
pub struct Target {
    pub env: Env,
    pub config: CloudConfig,
    /// someone else's environment, shared with the person: its owner's name
    pub shared: Option<String>,
    pub project: Option<String>,
    pub folder: String,
    pub git_url: Option<String>,
    /// what the person lets run in this project without confirming it
    pub auto: auto::Auto,
    pub workspace: tools::Workspace,
    /// `None` until the answer has prepared it
    prepared: Mutex<Option<Result<tools::Info, String>>>,
    /// the folder's app: the port in the environment, where people open it, and whether that
    /// is only on the server itself (once prepared)
    app: Mutex<Option<(i32, String, bool)>>,
    /// the environment's other ports: name, kind, the port in it, where people reach it
    extra_ports: Mutex<Vec<(String, String, i32, String)>>,
}

impl Target {
    /// The same place, but in a git worktree of the folder (`rel`, relative to it): where an
    /// agent with a worktree of its own works.
    pub fn in_worktree(&self, rel: &str) -> Target {
        Target {
            env: self.env.clone(),
            config: self.config.clone(),
            shared: self.shared.clone(),
            project: self.project.clone(),
            folder: self.folder.clone(),
            // (the worktree is made when the agent starts: nothing is cloned into it)
            git_url: None,
            auto: self.auto.clone(),
            workspace: tools::Workspace { vm: self.workspace.vm.clone(), root: format!("{}/{rel}", self.workspace.root) },
            prepared: Mutex::new(None),
            app: Mutex::new(None),
            extra_ports: Mutex::new(vec![]),
        }
    }

    pub fn env_id(&self) -> Uuid {
        self.env.id
    }

    pub fn error(&self) -> Option<String> {
        match &*self.prepared.lock().expect("prepared") {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        }
    }

    /// What the model is told about working there.
    pub fn system_note(&self) -> String {
        let info = self.prepared.lock().expect("prepared").clone();
        let name = clip(&self.env.name, 80);
        let whose = match &self.shared {
            Some(owner) => {
                format!("the cloud environment \"{name}\" of {}, which they share with the user and others (who may be working in it too)", clip(owner, 80))
            }
            None => format!("the user's cloud environment \"{name}\""),
        };
        let place = match &self.project {
            Some(p) => format!("{whose}, in the folder of the project \"{}\"", clip(p, 200)),
            None => format!("{whose}, in its folder for chats without a project"),
        };
        let system = image_name(&self.env.image).map(|n| format!(" ({n})")).unwrap_or_default();
        let mut s = format!(
            " You are working in {place}: a Linux virtual machine{system} on the organization's Agora server, not on the user's computer. \
             Your file and command tools act in the folder {} there, with paths relative to it; you may use sudo to install what you need. \
             Look at the code before you change it (collect_files gathers what a task is about in one call), keep changes small and in the project's style, \
             and check your work by building or running the tests when the project has them. The user sees every tool call{}. \
             The environment keeps running between answers, and commands started with `background` (dev servers, watchers, long jobs) go on after your \
             answer; {}. Tell the user what you leave running.",
            self.workspace.root,
            if self.config.approval == "auto" { "" } else { " and may decline one: then don't retry it, ask what they'd prefer" },
            match (self.env.keep_running, self.config.idle_stop_minutes) {
                (true, _) | (_, 0) => "it stays up when nobody uses it".to_string(),
                (false, m) =>
                    format!("it stops (with everything running in it) after {m} minutes without use, unless the user keeps it running on its page in Agora"),
            }
        );
        if !self.config.network {
            s.push_str(" It has no network access.");
        } else {
            s.push_str(
                " Shortly after it was made, its first-boot setup installs git, compilers (gcc, make, cmake), Python, Node.js with npm, yarn and pnpm, \
                 ripgrep, jq and the like; if one of them is missing, `sudo cloud-init status --wait` waits for the setup (log: /var/log/agora-setup.log) \
                 instead of installing it in parallel.",
            );
        }
        if let Some((guest, address, local)) = self.app.lock().expect("app").clone() {
            let how = if guest == 443 { "HTTPS; a self-signed certificate is fine" } else { "plain HTTP" };
            s.push_str(&format!(
                " Web apps: this folder's address for the user is {address}{}. It leads to port {guest} in the environment ({how}). The environment \
                 also holds other projects, which may already serve on the same port: before you serve an app, look at list_ports, \
                 choose a port that is free (not 443), serve there over plain HTTP on all addresses (a Docker container with `-p <port>:<its port>`), \
                 and point the address at it with set_app_port. Don't ask the user to map a port: add_port does that for one more service. Give the \
                 user the address once it answers.",
                if local { " on the server itself (they need an SSH tunnel to it)" } else { "" }
            ));
        }
        if self.workspace.vm.has_gpu() {
            s.push_str(
                " Graphics: the environment shares the server's graphics card (/dev/dri/renderD128, usable without sudo): OpenGL through virgl and \
                 Vulkan through Venus, with Mesa (install libgl1-mesa-dri, libegl1 and mesa-vulkan-drivers if they are missing). There is no screen: \
                 render off-screen (EGL's surfaceless or GBM platform, e.g. `EGL_PLATFORM=surfaceless`; Blender in background mode, Godot with \
                 `--headless` or a virtual display). It is not an NVIDIA card: no CUDA. A container needs `--device /dev/dri` to use it.",
            );
        }
        let extra = self.extra_ports.lock().expect("ports").clone();
        if !extra.is_empty() {
            let list: Vec<String> = extra
                .iter()
                .map(|(name, kind, guest, at)| {
                    if kind == "tcp" {
                        format!("{name}: TCP port {guest} in the environment, at {at}")
                    } else {
                        format!("{name}: web app on port {guest}, at {at}")
                    }
                })
                .collect();
            s.push_str(&format!(
                " The user also made these ports of the environment reachable{}: {}. What serves them has to listen on all addresses \
                 (0.0.0.0, e.g. MariaDB's `bind-address`), not only 127.0.0.1, and database users must be allowed from other hosts (`'user'@'%'`). \
                 The user adds and removes such ports on the environment's page in Agora.",
                if extra.iter().any(|e| e.3.contains("127.0.0.1")) {
                    " (on the server itself: they need an SSH tunnel to it)"
                } else {
                    " (for everyone in the tailnet)"
                },
                list.join("; ")
            ));
        }
        match info {
            Some(Ok(info)) => {
                if let Some(n) = &info.note {
                    s.push(' ');
                    s.push_str(n);
                }
                if !info.summary.is_empty() {
                    s.push_str(&format!(" About the folder: {}", clip(&info.summary, 2000)));
                }
                s.push_str(&format!(
                    "\n\nNotes that last: the file {} in the folder holds what earlier sessions noted about the project. When you learn something that will \
                     matter in later sessions (how to build and test, conventions, decisions the user made, pitfalls), add it there with your file tools, \
                     in a few lines; correct what turned out wrong. Don't note what the code or git history already says.",
                    crate::desktop::MEMORY_FILE
                ));
                if let Some(m) = info.memory.as_deref().filter(|x| !x.trim().is_empty()) {
                    s.push_str(&format!("\n\n<project-notes file=\"{}\">\n{}\n</project-notes>", crate::desktop::MEMORY_FILE, m.trim()));
                }
                if let Some(i) = info.instructions.as_deref().filter(|x| !x.trim().is_empty()) {
                    s.push_str(&format!(
                        "\n\nThe project's instructions for you (follow them unless the user says otherwise):\n<project-instructions>\n{}\n</project-instructions>",
                        i.trim()
                    ));
                }
            }
            Some(Err(e)) => s.push_str(&format!(" The environment couldn't be started for this answer ({e}), so your tools there fail; tell the user.")),
            None => {}
        }
        s
    }

    /// Starts the environment if needed and gets the folder ready; shown in the chat as a
    /// part of its own. Waits at most until `cancel`.
    pub async fn prepare(&self, state: &AppState, publish: impl Fn(Value), cancel: &CancellationToken) {
        let id = format!("cloud-{}", self.env.id);
        let part = |status: &str, detail: Option<&str>| {
            let app = self.app.lock().expect("app").clone();
            json!({ "type": "part", "part": {
                "type": "cloud", "id": id, "status": status, "detail": detail, "envId": self.env.id, "name": self.env.name,
                "shared": self.shared.is_some(), "owner": self.shared, "project": self.project, "folder": self.workspace.root,
                "app": app.map(|(guest, address, local)| json!({ "guestPort": guest, "address": address, "localOnly": local })) } })
        };
        let vm = self.workspace.vm.clone();
        let result = if vm.is_ready() {
            Ok(())
        } else {
            publish(part("starting", Some("Starting the cloud environment")));
            let (st, env, cfg) = (state.clone(), self.env.clone(), self.config.clone());
            // in a task of its own: stopping the answer doesn't break off a start
            let mut start = tokio::spawn(async move { ensure_running(&st, &env, &cfg).await.map(|_| ()) });
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            let mut shown = String::new();
            loop {
                tokio::select! {
                    r = &mut start => break r.unwrap_or_else(|e| Err(e.to_string())),
                    _ = cancel.cancelled() => break Err("stopped by the user".into()),
                    _ = tick.tick() => {
                        if let Some(d) = vm.phase().detail().filter(|d| *d != shown) {
                            shown = d.to_string();
                            publish(part("starting", Some(d)));
                        }
                    }
                }
            }
        };
        let prepared = match result {
            Ok(()) => self.workspace.prepare(self.git_url.as_deref()).await,
            Err(e) => Err(e),
        };
        if prepared.is_ok() {
            // a new folder gets its app port, forwarded at once
            let given = ports::assign(state, self.env.id).await;
            ports::forward_live(&vm, &given).await;
            *self.app.lock().expect("app") = ports::of_env(state, self.env.id)
                .await
                .into_iter()
                .find(|p| p.folder == self.folder)
                .map(|p| (p.guest_port, ports::address(&state.config, p.port), ports::local_only(&state.config)));
            *self.extra_ports.lock().expect("ports") = ports::extra_of_env(state, self.env.id)
                .await
                .into_iter()
                .map(|p| {
                    let at = if p.kind == "tcp" { ports::tcp_address(&state.config, p.port) } else { ports::address(&state.config, p.port) };
                    (p.folder, p.kind, p.guest_port, at)
                })
                .collect();
        }
        match &prepared {
            Ok(_) => publish(part("ready", None)),
            Err(e) => publish(part("error", Some(e))),
        }
        touch(state, self.env.id).await;
        *self.prepared.lock().expect("prepared") = Some(prepared);
    }
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target").field("env", &self.env.id).field("shared", &self.shared.is_some()).field("folder", &self.folder).finish()
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max).collect::<String>() + "…" }
}

/// Gives an answer the code tools in a cloud environment: the one chosen for the chat
/// (`chosen`), else for its project, else the person's default (see [`resolve`]). `desktop`: the
/// tools of their desktop app, if the request came from it (its code tools give way). `None`
/// when they may not have one.
pub async fn session(
    state: &AppState,
    user: &User,
    project: Option<&crate::routes::projects::Context>,
    desktop: Option<Session>,
    chosen: Option<Uuid>,
) -> Option<Session> {
    let cfg = policy(state, user.id).await?;
    let env = resolve(state, user.id, &cfg, &[chosen, project.and_then(|p| p.prefs.env_id), project.and_then(|p| p.env_id)]).await?;
    let shared = if env.user_id == user.id {
        None
    } else {
        let owner: Option<String> = sqlx::query_scalar("SELECT name FROM users WHERE id = $1").bind(env.user_id).fetch_optional(&state.db).await.ok().flatten();
        Some(owner.unwrap_or_else(|| "someone else".into()))
    };
    let folder = folder(state, env.id, project.map(|p| (p.id, p.name.as_str()))).await.map_err(|e| tracing::error!("cloud folder: {e}")).ok()?;
    let target = Target {
        workspace: tools::Workspace { vm: vm(state, env.id), root: format!("{}/{folder}", seed::PROJECTS) },
        shared,
        project: project.map(|p| p.name.clone()),
        git_url: project.and_then(|p| p.git_url.clone()),
        auto: project.map(|p| p.prefs.auto.clone()).unwrap_or_default(),
        folder,
        env,
        prepared: Mutex::new(None),
        app: Mutex::new(None),
        extra_ports: Mutex::new(vec![]),
        config: cfg,
    };
    let mut s = match desktop {
        Some(s) => s,
        None => Session {
            device_id: None,
            tools: vec![],
            policy: crate::desktop::policy(state, user.id).await.unwrap_or_default(),
            workspace: None,
            cloud: None,
            bridge: Default::default(),
        },
    };
    s.tools.retain(|t| t.feature != "code");
    s.workspace = None;
    let ask_first = target.config.approval != "auto";
    let cloud_tools: Vec<SessionTool> = crate::desktop::code_tools()
        .into_iter()
        .map(|mut def| {
            def.description = def.description.replace("dev container", "cloud environment");
            let ask = ask_first && matches!(def.name.as_str(), "write_file" | "edit_file" | "run_command");
            SessionTool { remote_name: def.name.clone(), def, feature: "code", connector: None, approval: if ask { "ask" } else { "auto" }.into() }
        })
        .collect();
    s.tools.splice(0..0, cloud_tools);
    // with ports for apps on the server, the model maps them itself (never asked about: they change no file and run nothing)
    if ports::range(&state.config).is_some() {
        s.tools.extend(ports::tools().into_iter().map(|def| SessionTool {
            remote_name: def.name.clone(),
            def,
            feature: "code",
            connector: None,
            approval: "auto".into(),
        }));
    }
    // the chat's files, copied into the project (asked about like write_file)
    s.tools.extend(chat_files::tools().into_iter().map(|def| {
        let ask = ask_first && def.name == chat_files::SAVE;
        SessionTool { remote_name: def.name.clone(), def, feature: "code", connector: None, approval: if ask { "ask" } else { "auto" }.into() }
    }));
    s.cloud = Some(Arc::new(target));
    Some(s)
}

/// Runs a code tool in the answer's environment: asks the person first when the settings want
/// that. `status` is told when the call waits for them and when it runs.
pub async fn call(
    state: &AppState,
    user: &User,
    chat: Uuid,
    target: &Target,
    tool: &SessionTool,
    call_id: &str,
    input: &Value,
    timeout_secs: u64,
    cancel: &CancellationToken,
    status: impl Fn(&str),
    progress: &mut (dyn FnMut(&str) + Send),
) -> Done {
    let failed = |status: &'static str, msg: &str| Done { content: msg.to_string(), is_error: true, status, media: vec![], changes: vec![] };
    // what an administrator withdrew since the answer began isn't run any more
    let Some(cfg) = policy(state, user.id).await else {
        return failed("blocked", "Not allowed: the organization doesn't grant cloud environments to the user (any more).");
    };
    if target.shared.is_some() && usable(state, user.id, &cfg, target.env.id).await.is_none() {
        return failed("blocked", "Not allowed: this environment isn't shared with the user any more.");
    }
    if let Some(e) = target.error() {
        return failed("error", &format!("The cloud environment isn't available: {e}."));
    }
    if tool.approval == "ask" {
        // what the person chose to let run in this project isn't asked about
        if cfg.personal_auto && target.auto.allows(&tool.remote_name, input) {
            status("running");
        } else {
            status("asking");
            match crate::mcp::ask(state, user.id, chat, call_id, cancel).await {
                Some(true) => status("running"),
                Some(false) => return failed("denied", "The user declined this action."),
                None if cancel.is_cancelled() => return failed("error", "Stopped by the user."),
                None => return failed("timeout", "The user didn't confirm this action in time; it didn't run."),
            }
        }
    }
    // the ports are Agora's own to map: nothing runs in the environment for them
    if ports::TOOLS.contains(&tool.remote_name.as_str()) {
        return match ports::tool(state, user, target, &tool.remote_name, input).await {
            Ok(content) => Done { content, is_error: false, status: "ok", media: vec![], changes: vec![] },
            Err(e) => failed("error", &e),
        };
    }
    // the chat's own files: Agora reads them, then (to save one) writes into the environment
    if chat_files::TOOLS.contains(&tool.remote_name.as_str()) {
        if tool.remote_name == chat_files::SAVE && !target.workspace.vm.is_ready() {
            let env = load(state, target.env.id).await.ok().flatten().unwrap_or_else(|| target.env.clone());
            if let Err(e) = ensure_running(state, &env, &cfg).await {
                return failed("error", &format!("The cloud environment can't be started: {e}."));
            }
        }
        return match chat_files::tool(state, chat, target, &tool.remote_name, input).await {
            Ok(content) => Done { content, is_error: false, status: "ok", media: vec![], changes: vec![] },
            Err(e) => failed("error", &e),
        };
    }
    // it may have stopped since (for being idle, or someone stopped it)
    if !target.workspace.vm.is_ready() {
        let env = load(state, target.env.id).await.ok().flatten().unwrap_or_else(|| target.env.clone());
        if let Err(e) = ensure_running(state, &env, &cfg).await {
            return failed("error", &format!("The cloud environment can't be started: {e}."));
        }
    }
    touch(state, target.env.id).await;
    // what a command changes in the files is read from the folder before and after it
    let before = if tool.remote_name == "run_command" { target.workspace.snapshot().await } else { None };
    let run = target.workspace.run_tool(&tool.remote_name, input, cfg.command_timeout_secs, cancel, progress);
    let out = tokio::select! {
        o = run => o,
        _ = tokio::time::sleep(Duration::from_secs(timeout_secs.clamp(10, 86_400))) => return failed("timeout", "The tool took too long and was stopped."),
    };
    let changes = match &before {
        Some(tree) => target.workspace.changes_since(tree).await,
        None => vec![],
    };
    touch(state, target.env.id).await;
    if cancel.is_cancelled() && out.is_error {
        return failed("error", "Stopped by the user.");
    }
    let most = if tool.remote_name == "collect_files" { 150_000 } else { 60_000 };
    let mut content = out.content.replace('\0', "");
    if content.chars().count() > most {
        content = content.chars().take(most).collect::<String>() + "\n\n[The output was longer; the rest was cut off.]";
    }
    Done { content, is_error: out.is_error, status: if out.is_error { "error" } else { "ok" }, media: if out.is_error { vec![] } else { out.media }, changes }
}

// ---- housekeeping --------------------------------------------------------------------------

/// Connects to the environments that still run, starts those kept running, and from then on
/// stops idle ones and deletes those nobody needs any more.
pub fn spawn(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let envs: Vec<Env> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e"))).fetch_all(&state.db).await.unwrap_or_default();
        for env in &envs {
            let vm = vm(&state, env.id);
            if vm.pid().is_some() {
                vm.set_phase(Phase::Starting("Connecting".into()));
                vm.attach();
            }
        }
        ports::restore(&state).await;
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if let Err(e) = tend(&state).await {
                tracing::error!("cloud housekeeping failed: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

async fn tend(state: &AppState) -> anyhow::Result<()> {
    let cfg = config(state).await;
    let envs: Vec<Env> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {ENV_COLUMNS} FROM cloud_envs e"))).fetch_all(&state.db).await?;
    let now = chrono::Utc::now();
    for env in envs {
        let vm = vm(state, env.id);
        let running = vm.pid().is_some();
        let idle = now - env.last_used_at;
        // asked whether it is still needed, and nobody answered
        if cfg.delete_after_days > 0
            && let Some(at) = env.notice_at
            && now - at > chrono::Duration::days(cfg.delete_after_days as i64)
        {
            match delete(state, env.id).await {
                Ok(()) => {
                    crate::audit::log(
                        state,
                        None,
                        None,
                        "cloud.deleted",
                        Some(("cloud_env", env.id.to_string())),
                        json!({ "reason": "unused", "user": env.user_id, "name": env.name, "lastUsedAt": env.last_used_at, "noticeAt": at }),
                    )
                    .await;
                }
                Err(e) => tracing::warn!(env = %env.id, "unused cloud environment couldn't be deleted: {e}"),
            }
            continue;
        }
        if cfg.notice_after_days > 0 && env.notice_at.is_none() && idle > chrono::Duration::days(cfg.notice_after_days as i64) {
            sqlx::query("UPDATE cloud_envs SET notice_at = now() WHERE id = $1 AND notice_at IS NULL").bind(env.id).execute(&state.db).await?;
            crate::audit::log(
                state,
                None,
                None,
                "cloud.notice",
                Some(("cloud_env", env.id.to_string())),
                json!({ "user": env.user_id, "name": env.name, "lastUsedAt": env.last_used_at, "deleteAfterDays": cfg.delete_after_days }),
            )
            .await;
        }
        let keep = env.keep_running && cfg.allow_keep_running;
        if running && !keep && cfg.idle_stop_minutes > 0 && idle > chrono::Duration::minutes(cfg.idle_stop_minutes as i64) && vm.lifecycle.try_lock().is_ok() {
            match stop(state, env.id).await {
                Ok(()) => {
                    crate::audit::log(
                        state,
                        None,
                        None,
                        "cloud.stopped",
                        Some(("cloud_env", env.id.to_string())),
                        json!({ "reason": "idle", "idleMinutes": idle.num_minutes() }),
                    )
                    .await;
                }
                Err(e) => tracing::warn!(env = %env.id, "idle cloud environment couldn't be stopped: {e}"),
            }
        }
        // kept running: up again after the server restarted (not after it failed to start)
        if keep && !running && matches!(vm.phase(), Phase::Stopped) && env.last_error.is_none() {
            let (st, cfg) = (state.clone(), cfg.clone());
            tokio::spawn(async move {
                if ensure_running(&st, &env, &cfg).await.is_ok() {
                    crate::audit::log(&st, None, None, "cloud.started", Some(("cloud_env", env.id.to_string())), json!({ "reason": "keepRunning" })).await;
                }
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn folder_names() {
        assert_eq!(super::folder_name("Website Relaunch 2027"), "website-relaunch-2027");
        assert_eq!(super::folder_name("  Ünïcode / ../ hack "), "n-code-hack");
        assert_eq!(super::folder_name("chats"), "project-chats");
        assert_eq!(super::folder_name("!!!"), "project");
        assert!(super::folder_name(&"x".repeat(100)).len() <= 40);
    }

    #[test]
    fn settings_are_checked() {
        let ok = super::CloudConfig::default().clean().unwrap();
        assert_eq!(ok.approval, "ask");
        let bad = super::CloudConfig { approval: "maybe".into(), ..Default::default() };
        assert!(bad.clean().is_err());
        let bad = super::CloudConfig { image_sha256: "abc".into(), ..Default::default() };
        assert!(bad.clean().is_err());
        let bad = super::CloudConfig { memory_mib: 100, ..Default::default() };
        assert!(bad.clean().is_err());
        let c = super::CloudConfig { image: " /srv/img.qcow2 ".into(), image_sha256: "A".repeat(64), max_running: 0, ..Default::default() }.clean().unwrap();
        assert_eq!((c.image.as_str(), c.image_sha256.as_str(), c.max_running), ("/srv/img.qcow2", "a".repeat(64).as_str(), 1));
        // one person has at least one environment and no more than can be given
        assert_eq!(super::CloudConfig { max_envs: 0, ..Default::default() }.clean().unwrap().max_envs, 1);
        assert_eq!(super::CloudConfig { max_envs: 999, ..Default::default() }.clean().unwrap().max_envs, super::MAX_ENVS);
        assert_eq!(super::clean_name("  my \n  box "), "my box");
    }
    /// Boots a real VM and uses the file manager in it, and a plain TCP port forwarded into it
    /// (as for a database). Slow; needs QEMU and a cloud image, like `vm_end_to_end`:
    /// `AGORA_TEST_IMAGE=ubuntu.img AGORA_RUNNER_BIN=target/release/agora AGORA_CLOUD_DIR=/tmp/ac cargo test -p agora --lib vm_files -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn vm_files() {
        use super::files;
        use clap::Parser;
        use std::io::{Read, Write};
        use std::time::Duration;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            config: crate::config::Config,
        }
        let cfg = Cli::parse_from(["agora"]).config;
        let id = uuid::Uuid::now_v7();
        let vm = super::vm::Vm::new(id, cfg.cloud_dir.join("envs").join(id.to_string()));
        let spec = super::vm::Spec {
            cpus: 2,
            memory_mib: 2048,
            disk_gib: 10,
            image: std::env::var("AGORA_TEST_IMAGE").unwrap().into(),
            network: true,
            hostname: "agora-files".into(),
            forwards: vec![],
        };
        vm.start(&cfg, &spec, Duration::from_secs(1200)).await.unwrap_or_else(|e| panic!("{e}\n{}", vm.console_tail(3000)));
        let home = "/home/agora";
        let dir = format!("{home}/fm test");
        files::make_dir(&vm, &dir).await.unwrap();
        assert!(files::make_dir(&vm, &dir).await.is_err(), "a folder that is there");

        // an upload of 9 MiB and a bit, in chunks, put in place at the end
        let data: Vec<u8> = (0..(9 * 1024 * 1024 + 123)).map(|i: u32| (i % 251) as u8).collect();
        let tmp = files::upload_start(&vm, &dir, "blob.bin", false).await.unwrap();
        for c in data.chunks(files::WRITE_CHUNK) {
            files::upload_chunk(&vm, &tmp, c).await.unwrap();
        }
        files::upload_finish(&vm, &tmp, &files::join(&dir, "blob.bin")).await.unwrap();
        assert!(files::upload_start(&vm, &dir, "blob.bin", false).await.unwrap_err().contains("already there"));
        let again = files::upload_start(&vm, &dir, "blob.bin", true).await.unwrap();
        files::discard(&vm, &again).await;

        // listed (the upload's temporary files are gone), read back in chunks as it was
        files::write_text(&vm, &files::join(&dir, "Notes ü.md"), "# hi\nthere\n").await.unwrap();
        let l = files::list(&vm, &dir).await.unwrap();
        println!("{l:?}");
        assert_eq!(l.path, dir);
        let names: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["blob.bin", "Notes ü.md"]);
        assert_eq!(l.entries[0].size, data.len() as u64);
        let blob = files::join(&dir, "blob.bin");
        let files::What::File(size) = files::what(&vm, &blob).await.unwrap() else { panic!("a file") };
        let mut back = Vec::new();
        while (back.len() as u64) < size {
            let n = files::READ_CHUNK.min(size - back.len() as u64);
            back.extend(files::read_chunk(&vm, &blob, back.len() as u64, n).await.unwrap());
        }
        assert!(back == data, "the download differs from the upload");
        assert_eq!(files::read_text(&vm, &files::join(&dir, "Notes ü.md")).await.unwrap(), "# hi\nthere\n");
        assert!(files::read_text(&vm, &blob).await.is_err(), "9 MiB isn't shown as text");

        // a folder packed, moved, deleted
        let (archive, n) = files::pack(&vm, &dir).await.unwrap();
        assert!(archive.starts_with("/tmp/agora-download-") && n > 1000, "{archive} {n}");
        let listed = vm.exec("tar -tzf \"$1\"", &[&archive], None, None, Duration::from_secs(30)).await.unwrap();
        assert!(String::from_utf8_lossy(&listed.stdout).contains("fm test/blob.bin"));
        files::discard(&vm, &archive).await;
        files::rename(&vm, &dir, &format!("{home}/moved")).await.unwrap();
        assert!(files::list(&vm, &dir).await.is_err(), "moved away");
        assert!(files::rename(&vm, &format!("{home}/moved"), home).await.is_err(), "onto something that is there");
        files::delete(&vm, &format!("{home}/moved")).await.unwrap();
        assert!(files::delete(&vm, "/").await.is_err());
        assert!(files::list(&vm, "/nowhere").await.unwrap_err().contains("no such folder"));

        // a TCP port, as for a database: a server on 0.0.0.0 in the VM, reached through the forward
        vm.exec(
            "nohup python3 -c 'import socket\ns=socket.socket();s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1);s.bind((\"0.0.0.0\",3306));s.listen()\nwhile 1:\n c,_=s.accept();c.sendall(b\"hello \"+c.recv(100));c.close()' >/dev/null 2>&1 &",
            &[],
            None,
            None,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        vm.hostfwd(18463, 3306).await.unwrap();
        let mut answer = String::new();
        for _ in 0..50 {
            if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", 18463)) {
                c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                c.write_all(b"db").unwrap();
                answer.clear();
                let _ = c.read_to_string(&mut answer);
                if answer == "hello db" {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(answer, "hello db");
        vm.hostfwd_remove(18463).await.unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", 18463)).is_err(), "the forward is gone");

        vm.stop(Duration::from_secs(30)).await.unwrap();
        vm.remove_files().unwrap();
    }

    /// Boots a real VM and uses the tools in it. Slow; needs QEMU and a cloud image:
    /// `AGORA_TEST_IMAGE=ubuntu.img AGORA_RUNNER_BIN=target/release/agora AGORA_CLOUD_DIR=/tmp/ac AGORA_CLOUD_ACCEL=kvm:tcg cargo test -p agora --lib vm_end_to_end -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn vm_end_to_end() {
        use clap::Parser;
        use std::time::{Duration, Instant};
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            config: crate::config::Config,
        }
        let cfg = Cli::parse_from(["agora"]).config;
        let id = uuid::Uuid::now_v7();
        let vm = super::vm::Vm::new(id, cfg.cloud_dir.join("envs").join(id.to_string()));
        let spec = super::vm::Spec {
            cpus: 4,
            memory_mib: 2048,
            disk_gib: 10,
            image: std::env::var("AGORA_TEST_IMAGE").unwrap().into(),
            network: true,
            hostname: "agora-e2e".into(),
            // an app port given at start
            forwards: vec![(18461, 8080)],
        };
        let t = Instant::now();
        vm.start(&cfg, &spec, Duration::from_secs(1200)).await.unwrap_or_else(|e| panic!("{e}\n{}", vm.console_tail(3000)));
        println!("ready after {:?}", t.elapsed());
        let ws = super::tools::Workspace { vm: vm.clone(), root: format!("{}/demo", super::seed::PROJECTS) };
        let info = ws.prepare(Some("https://github.com/octocat/Hello-World.git")).await.unwrap();
        println!("prepare: {info:?}");
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut shown = String::new();
        let mut progress = |s: &str| shown.push_str(s);
        for (tool, input) in [
            ("list_files", serde_json::json!({})),
            ("write_file", serde_json::json!({ "path": "src/hello.sh", "content": "echo hello from $(hostname)\n" })),
            ("edit_file", serde_json::json!({ "path": "src/hello.sh", "old": "hello", "new": "greetings" })),
            ("read_file", serde_json::json!({ "path": "src/hello.sh" })),
            ("run_command", serde_json::json!({ "command": "sh src/hello.sh; id -un; sleep 2; echo done" })),
            ("search_files", serde_json::json!({ "pattern": "greet" })),
            ("collect_files", serde_json::json!({ "terms": ["greetings", "README"] })),
            ("run_command", serde_json::json!({ "command": "for i in 1 2 3; do echo tick $i; sleep 1; done", "background": true })),
        ] {
            let out = ws.run_tool(tool, &input, 300, &cancel, &mut progress).await;
            println!("--- {tool} (error: {})\n{}", out.is_error, out.content.chars().take(600).collect::<String>());
            assert!(!out.is_error, "{tool} failed");
        }
        println!("jobs: {:?}", super::tools::jobs(&vm).await);
        // app ports: the one given at start, and one added to the running VM
        let serve = "mkdir -p /tmp/a /tmp/b && echo app-a > /tmp/a/index.html && echo app-b > /tmp/b/index.html \
                     && (cd /tmp/a && nohup python3 -m http.server 8080 >/dev/null 2>&1 &) && (cd /tmp/b && nohup python3 -m http.server 8081 >/dev/null 2>&1 &) && sleep 2";
        let out = ws.run_tool("run_command", &serde_json::json!({ "command": serve }), 60, &cancel, &mut progress).await;
        assert!(!out.is_error, "{}", out.content);
        vm.hostfwd(18462, 8081).await.unwrap();
        // (and again: an earlier forward of the port is replaced)
        vm.hostfwd(18462, 8081).await.unwrap();
        for (port, want) in [(18461, "app-a"), (18462, "app-b")] {
            let got = std::process::Command::new("curl").args(["-fsS", "--max-time", "10", &format!("http://127.0.0.1:{port}/")]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&got.stdout).trim(), want, "port {port}: {}", String::from_utf8_lossy(&got.stderr));
        }
        println!("app ports forwarded");
        // the terminal: log in on the serial console with a password set like the server does
        {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let pw = super::new_password();
            super::set_password(&vm, &pw).await.unwrap();
            let mut con = vm.terminal().await.unwrap();
            let mut seen = String::new();
            let mut buf = [0u8; 4096];
            let mut until = async |con: &mut tokio::net::UnixStream, seen: &mut String, want: &str| {
                let end = Instant::now() + Duration::from_secs(180);
                while !seen.contains(want) {
                    assert!(Instant::now() < end, "no {want:?} on the terminal; it showed:\n{seen}");
                    if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(2), con.read(&mut buf)).await {
                        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
            };
            con.write_all(b"\r").await.unwrap();
            until(&mut con, &mut seen, "login:").await;
            con.write_all(b"agora\r").await.unwrap();
            until(&mut con, &mut seen, "assword:").await;
            con.write_all(format!("{pw}\r").as_bytes()).await.unwrap();
            until(&mut con, &mut seen, "$ ").await;
            con.write_all(b"echo term-$((40+2)) $(whoami)\r").await.unwrap();
            until(&mut con, &mut seen, "term-42 agora").await;
            println!("terminal login works");
        }
        assert!(info.note.as_deref().unwrap_or_default().contains("was cloned"), "{info:?}");
        if std::env::var_os("AGORA_TEST_SETUP").is_some() {
            // the first-boot setup: wait for it, then every tool it installs
            let check = "sudo cloud-init status --wait >/dev/null; for t in git curl gcc g++ make cmake python3 pip3 node npm yarn pnpm rg jq zip unzip sqlite3 rsync; do command -v $t >/dev/null && echo \"ok $t\" || echo \"MISSING $t\"; done; node --version; tail -3 /var/log/agora-setup.log";
            let out = ws
                .run_tool("run_command", &serde_json::json!({ "command": check, "timeoutSecs": 3600, "checkAfterSecs": 3600 }), 3600, &cancel, &mut progress)
                .await;
            println!("--- setup\n{}", out.content);
            assert!(!out.content.contains("MISSING"), "setup incomplete");
        }
        let t = Instant::now();
        vm.stop(Duration::from_secs(120)).await.unwrap();
        println!("stopped after {:?}", t.elapsed());
        assert!(vm.pid().is_none());
        vm.remove_files().unwrap();
    }

    /// Boots a real VM with the server's graphics card and looks at what it sees of it. Slow; needs
    /// QEMU, a cloud image and a render node the user may use:
    /// `AGORA_TEST_IMAGE=ubuntu.img AGORA_RUNNER_BIN=target/release/agora AGORA_CLOUD_DIR=/tmp/ac cargo test -p agora --lib vm_gpu -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn vm_gpu() {
        use clap::Parser;
        use std::time::Duration;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            config: crate::config::Config,
        }
        let cfg = Cli::parse_from(["agora"]).config;
        let id = uuid::Uuid::now_v7();
        let vm = super::vm::Vm::new(id, cfg.cloud_dir.join("envs").join(id.to_string()));
        let spec = super::vm::Spec {
            cpus: 2,
            memory_mib: 2048,
            disk_gib: 10,
            image: std::env::var("AGORA_TEST_IMAGE").unwrap().into(),
            network: true,
            hostname: "agora-gpu".into(),
            forwards: vec![],
        };
        vm.start(&cfg, &spec, Duration::from_secs(1200)).await.unwrap_or_else(|e| panic!("{e}\n{}", vm.console_tail(3000)));
        let run = async |script: &str| {
            let r = vm.exec(script, &[], None, None, Duration::from_secs(900)).await.unwrap();
            format!("{}{}", String::from_utf8_lossy(&r.stdout), r.stderr)
        };
        let seen = vm.has_gpu();
        let devices = run("ls -l /dev/dri/ 2>&1; test -r /dev/dri/renderD128 -a -w /dev/dri/renderD128 && echo usable").await;
        println!("{devices}");
        // (the first-boot setup installs Mesa; wait for it)
        println!("{}", run("cloud-init status --wait >/dev/null 2>&1; sudo -n apt-get install -yq mesa-utils vulkan-tools >/dev/null 2>&1; eglinfo -B 2>&1 | grep -iE 'platform|renderer|version' | head -20; vulkaninfo --summary 2>&1 | grep -iE 'deviceName|driverName|deviceType'").await);
        let _ = vm.stop(Duration::from_secs(20)).await;
        let _ = vm.remove_files();
        assert!(seen, "the VM was started without the graphics card");
        assert!(devices.contains("usable"), "the environment's user can't use the card");
    }

    /// `AGORA_TEST_SEED=/path/seed.iso AGORA_TEST_RUNNER=/path/agora cargo test -- --ignored seed_for_manual_boot`
    #[test]
    #[ignore]
    fn seed_for_manual_boot() {
        let out = std::env::var("AGORA_TEST_SEED").unwrap();
        let runner = std::fs::read(std::env::var("AGORA_TEST_RUNNER").unwrap()).unwrap();
        super::seed::write(std::path::Path::new(&out), "test-1", "agora-test", &runner).unwrap();
    }
}
