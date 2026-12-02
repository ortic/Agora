//! The ports of cloud environments' apps. Every folder of an environment (a project's, or the
//! one of chats without a project) gets a port on the server from `AGORA_CLOUD_PORTS`, fixed
//! for good. QEMU forwards it (on 127.0.0.1) to a port in the environment, 443 unless changed,
//! and with `tailscale serve` it is published on the machine's tailnet name with HTTPS:
//! `https://<machine>.<tailnet>.ts.net:<port>/` leads to what listens there in the VM (an app
//! with its own, self-signed certificate on 443; plain HTTP on any other port).
//!
//! The forwards are part of QEMU's command line when a VM starts, and added to a running VM
//! through its monitor when a folder gets its port or its guest port changes.
//!
//! An environment can have more ports (`cloud_ports`): a database, a cache, another web app.
//! `tcp` ones are passed on as they are (`tailscale serve --tcp`), so `mysql -h <machine> -P
//! <port>` reaches MariaDB in the VM; `http` ones are published like the folders'.

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::User;
use crate::config::Config;
use crate::llm::ToolDef;

use super::vm::Vm;

/// The guest port a folder's port leads to unless it is changed.
pub const DEFAULT_GUEST_PORT: i32 = 443;

/// A port of an environment: a folder's app port, or one of its other ports.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Port {
    /// the folder, or the port's name
    pub folder: String,
    pub port: i32,
    pub guest_port: i32,
    /// `http` (folders' ports are) or `tcp`
    pub kind: String,
}

/// Most other ports an environment can have.
pub const MAX_EXTRA: i64 = 20;

/// The server's ports for apps (`8401-8499`), if there are any.
pub fn range(cfg: &Config) -> Option<(i32, i32)> {
    let (a, b) = cfg.cloud_ports.trim().split_once('-')?;
    let (a, b): (i32, i32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (1024..=65535).contains(&a).then_some(())?;
    (a..=65535).contains(&b).then_some((a, b))
}

/// Are ports published with `tailscale serve`?
fn tailscale(cfg: &Config) -> bool {
    match cfg.cloud_publish.as_str() {
        "tailscale" => true,
        "none" => false,
        _ => host(cfg).ends_with(".ts.net"),
    }
}

fn host(cfg: &Config) -> String {
    url::Url::parse(&cfg.base_url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

/// Where people open an app on `port`.
pub fn address(cfg: &Config, port: i32) -> String {
    if tailscale(cfg) { format!("https://{}:{port}/", host(cfg)) } else { format!("http://127.0.0.1:{port}/") }
}

/// Where people connect to a `tcp` port (`host:port`).
pub fn tcp_address(cfg: &Config, port: i32) -> String {
    if tailscale(cfg) { format!("{}:{port}", host(cfg)) } else { format!("127.0.0.1:{port}") }
}

/// Is the address reachable only on the server itself?
pub fn local_only(cfg: &Config) -> bool {
    !tailscale(cfg)
}

/// The ports of an environment's folders.
pub async fn of_env(state: &AppState, env: Uuid) -> Vec<Port> {
    sqlx::query_as("SELECT folder, port, guest_port, 'http' AS kind FROM cloud_folders WHERE env_id = $1 AND port IS NOT NULL ORDER BY port")
        .bind(env)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
}

/// The environment's other ports.
pub async fn extra_of_env(state: &AppState, env: Uuid) -> Vec<Port> {
    sqlx::query_as("SELECT name AS folder, port, guest_port, kind FROM cloud_ports WHERE env_id = $1 ORDER BY port")
        .bind(env)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
}

/// The environment's other ports with their ids (for its page).
pub async fn extra_with_ids(state: &AppState, env: Uuid) -> Vec<(Uuid, Port)> {
    let rows: Vec<(Uuid, String, i32, i32, String)> =
        sqlx::query_as("SELECT id, name, port, guest_port, kind FROM cloud_ports WHERE env_id = $1 ORDER BY created_at, port")
            .bind(env)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    rows.into_iter().map(|(id, folder, port, guest_port, kind)| (id, Port { folder, port, guest_port, kind })).collect()
}

/// Every port of the environment: its folders' and its other ones.
pub async fn all_of_env(state: &AppState, env: Uuid) -> Vec<Port> {
    let mut all = of_env(state, env).await;
    all.extend(extra_of_env(state, env).await);
    all
}

/// Gives the environment another port leading to `guest_port` in it (not yet forwarded or
/// published). Folders take free ports from the bottom of the range, these from the top, so
/// the two only meet when the range is nearly used up (each table's own ports are unique).
pub async fn add(state: &AppState, env: Uuid, name: &str, guest_port: i32, kind: &str) -> Result<(Uuid, Port), String> {
    let Some((lo, hi)) = range(&state.config) else { return Err("the server has no ports for apps (AGORA_CLOUD_PORTS)".into()) };
    let id = crate::app::new_id();
    for _ in 0..5 {
        let r: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO cloud_ports (id, env_id, name, port, guest_port, kind)
             SELECT $1, $2, $3, p, $4, $5 FROM generate_series($6::int, $7::int) p
              WHERE NOT EXISTS (SELECT 1 FROM cloud_folders f WHERE f.port = p) AND NOT EXISTS (SELECT 1 FROM cloud_ports c WHERE c.port = p)
              ORDER BY p DESC LIMIT 1
             RETURNING port",
        )
        .bind(id)
        .bind(env)
        .bind(name)
        .bind(guest_port)
        .bind(kind)
        .bind(lo)
        .bind(hi)
        .fetch_optional(&state.db)
        .await;
        match r {
            Ok(Some(port)) => return Ok((id, Port { folder: name.to_string(), port, guest_port, kind: kind.to_string() })),
            Ok(None) => return Err(format!("every port the server has for apps ({lo}-{hi}) is taken")),
            Err(sqlx::Error::Database(e)) if e.constraint() == Some("cloud_ports_env_id_guest_port_key") => {
                return Err(format!("port {guest_port} in the environment already has a port on the server"));
            }
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free port found; try again".into())
}

/// Gives every folder of the environment that has no port one (and publishes it). Answers the
/// ones it gave.
pub async fn assign(state: &AppState, env: Uuid) -> Vec<Port> {
    let Some((lo, hi)) = range(&state.config) else { return vec![] };
    let folders: Vec<String> =
        sqlx::query_scalar("SELECT folder FROM cloud_folders WHERE env_id = $1 AND port IS NULL").bind(env).fetch_all(&state.db).await.unwrap_or_default();
    let mut given = Vec::new();
    for folder in folders {
        // (two answers may take the same free port: the second tries again)
        for _ in 0..5 {
            let r: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
                "UPDATE cloud_folders SET port = (
                     SELECT p FROM generate_series($3::int, $4::int) p
                      WHERE NOT EXISTS (SELECT 1 FROM cloud_folders f WHERE f.port = p) AND NOT EXISTS (SELECT 1 FROM cloud_ports c WHERE c.port = p)
                      ORDER BY p LIMIT 1)
                  WHERE env_id = $1 AND folder = $2 AND port IS NULL RETURNING port",
            )
            .bind(env)
            .bind(&folder)
            .bind(lo)
            .bind(hi)
            .fetch_optional(&state.db)
            .await;
            match r {
                Ok(Some(Some(port))) => {
                    publish(state, port, DEFAULT_GUEST_PORT, "http").await;
                    given.push(Port { folder: folder.clone(), port, guest_port: DEFAULT_GUEST_PORT, kind: "http".into() });
                    break;
                }
                Ok(Some(None)) => {
                    tracing::warn!(%env, folder, "no app port left in AGORA_CLOUD_PORTS ({lo}-{hi})");
                    let _ =
                        sqlx::query("UPDATE cloud_folders SET port = NULL WHERE env_id = $1 AND folder = $2").bind(env).bind(&folder).execute(&state.db).await;
                    break;
                }
                Ok(None) => break,
                Err(sqlx::Error::Database(e)) if e.is_unique_violation() => continue,
                Err(e) => {
                    tracing::warn!(%env, folder, "app port: {e}");
                    break;
                }
            }
        }
    }
    given
}

/// Makes `port` reachable from outside the server (with `tailscale serve`): `tcp` as it is,
/// `http` with HTTPS.
pub async fn publish(state: &AppState, port: i32, guest_port: i32, kind: &str) {
    if !tailscale(&state.config) {
        return;
    }
    if kind == "tcp" {
        tailscale_serve(&["serve", "--bg", &format!("--tcp={port}"), &format!("tcp://127.0.0.1:{port}")]).await;
        return;
    }
    let target = if guest_port == 443 { format!("https+insecure://127.0.0.1:{port}") } else { format!("http://127.0.0.1:{port}") };
    tailscale_serve(&["serve", "--bg", &format!("--https={port}"), &target]).await;
}

/// Takes `port` off again.
pub async fn unpublish(state: &AppState, port: i32, kind: &str) {
    if tailscale(&state.config) {
        let flag = if kind == "tcp" { format!("--tcp={port}") } else { format!("--https={port}") };
        tailscale_serve(&["serve", &flag, "off"]).await;
    }
}

async fn tailscale_serve(args: &[&str]) {
    match tokio::process::Command::new("tailscale").args(args).output().await {
        Ok(o) if o.status.success() => {}
        Ok(o) => tracing::warn!("tailscale {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => tracing::warn!("tailscale can't be run: {e}"),
    }
}

/// Adds the forwards to a running VM (no-op when it isn't running).
pub async fn forward_live(vm: &Arc<Vm>, ports: &[Port]) {
    if vm.pid().is_none() {
        return;
    }
    for p in ports {
        if let Err(e) = vm.hostfwd(p.port as u16, p.guest_port as u16).await {
            tracing::warn!(port = p.port, "the app port can't be forwarded: {e}");
        }
    }
}

/// At start-up: every port published, the running VMs' forwards in place (a VM started before
/// its folders had ports gets them now).
pub async fn restore(state: &AppState) {
    if range(&state.config).is_none() {
        return;
    }
    let envs: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM cloud_envs").fetch_all(&state.db).await.unwrap_or_default();
    for env in envs {
        assign(state, env).await;
        let ports = all_of_env(state, env).await;
        for p in &ports {
            publish(state, p.port, p.guest_port, &p.kind).await;
        }
        forward_live(&super::vm(state, env), &ports).await;
    }
}

// ---- the model's tools ---------------------------------------------------------------------

/// The tools with which the model sees and maps an environment's ports itself.
pub const TOOLS: [&str; 3] = ["list_ports", "set_app_port", "add_port"];

pub fn tools() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, properties: Value, required: &[&str]| ToolDef {
        name: name.into(),
        description: description.into(),
        schema: json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false }),
    };
    vec![
        def(
            "list_ports",
            "The ports of the cloud environment that are reachable from outside it, with their addresses: this project's web app, the apps of the \
             environment's other folders, and its other ports. Call it before you choose a port for an app or a service, so that you don't take one \
             another project uses.",
            json!({}),
            &[],
        ),
        def(
            "set_app_port",
            "Point this project's web address at the port in the cloud environment its app listens on, and get that address. The environment is \
             shared by several projects, so choose a port no other one uses (see list_ports) instead of 443. On any port but 443 the app must \
             speak plain HTTP (Agora adds HTTPS in front) and listen on all addresses (0.0.0.0), as a Docker container published with `-p \
             <port>:<its port>` does. Takes effect at once.",
            json!({ "port": { "type": "integer", "description": "The port in the environment the app listens on (1-65535)" } }),
            &["port"],
        ),
        def(
            "add_port",
            "Make one more port of the cloud environment reachable from outside it and get its address: a second web app (kind http: plain HTTP \
             in the environment, HTTPS outside) or a database, cache or other service (kind tcp: passed on as it is). For the project's main web \
             app use set_app_port instead. What listens there must listen on all addresses (0.0.0.0). Ports are taken away again on the \
             environment's page in Agora.",
            json!({
                "name": { "type": "string", "description": "What it is, in a few words (e.g. `MariaDB of the shop`); up to 40 characters" },
                "port": { "type": "integer", "description": "The port in the environment (1-65535)" },
                "kind": { "type": "string", "enum": ["http", "tcp"], "description": "http for a web app (the default), tcp for anything else" }
            }),
            &["name", "port"],
        ),
    ]
}

/// Runs one of [`TOOLS`] for an answer working in `target`. `Err`: what the model is told went wrong.
pub async fn tool(state: &AppState, user: &User, target: &super::Target, name: &str, input: &Value) -> Result<String, String> {
    let env = target.env.id;
    let where_ = if local_only(&state.config) { " (on the server itself: the user needs an SSH tunnel to it)" } else { "" };
    if name == "list_ports" {
        let mut lines = Vec::new();
        for p in of_env(state, env).await {
            let whose = if p.folder == target.folder { "this project's web app".to_string() } else { format!("the web app of the folder {}", p.folder) };
            lines.push(format!("- port {} in the environment: {whose}, at {}", p.guest_port, address(&state.config, p.port)));
        }
        for p in extra_of_env(state, env).await {
            let at = if p.kind == "tcp" { tcp_address(&state.config, p.port) } else { address(&state.config, p.port) };
            lines.push(format!("- port {} in the environment: {} ({}), at {at}", p.guest_port, p.folder, p.kind));
        }
        if lines.is_empty() {
            return Ok("No port of the environment is reachable from outside it yet.".into());
        }
        return Ok(format!(
            "Reachable from outside the environment{where_}:\n{}\n\nA folder whose app was never set up still points at port 443, the default: only one \
             app can listen there, so give this project's app a port of its own with set_app_port.",
            lines.join("\n")
        ));
    }
    let guest = input["port"].as_i64().filter(|p| (1..=65535).contains(p)).ok_or("`port` is a number between 1 and 65535")? as i32;
    // as on the environment's page: a project's own environment is its owner's to change
    if let Some(project) = target.env.project_id {
        let owner: Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM projects WHERE id = $1").bind(project).fetch_optional(&state.db).await.ok().flatten();
        if owner != Some(user.id) && !user.is_admin() {
            return Err("Only the project's owner can change the ports of its environment (on the environment's page in Agora, or in a chat of their own).".into());
        }
    }
    let vm = super::vm(state, env);
    let taken = all_of_env(state, env).await.into_iter().find(|p| p.guest_port == guest && p.folder != target.folder);
    match name {
        "set_app_port" => {
            // 443 is every folder's default, so it says nothing about who uses it
            if let Some(p) = taken.filter(|_| guest != DEFAULT_GUEST_PORT) {
                return Err(format!("Port {guest} in the environment already belongs to {} (see list_ports). Choose another port.", p.folder));
            }
            let port: Option<Option<i32>> = sqlx::query_scalar("UPDATE cloud_folders SET guest_port = $3 WHERE env_id = $1 AND folder = $2 RETURNING port")
                .bind(env)
                .bind(&target.folder)
                .bind(guest)
                .fetch_optional(&state.db)
                .await
                .map_err(|e| e.to_string())?;
            let port = port.flatten().ok_or("This folder has no web address: the server has no ports for apps (AGORA_CLOUD_PORTS), or none is left.")?;
            let p = Port { folder: target.folder.clone(), port, guest_port: guest, kind: "http".into() };
            forward_live(&vm, std::slice::from_ref(&p)).await;
            publish(state, port, guest, "http").await;
            let at = address(&state.config, port);
            *target.app.lock().expect("app") = Some((guest, at.clone(), local_only(&state.config)));
            crate::audit::log(state, Some(user), None, "cloud.updated", Some(("cloud_env", env.to_string())), json!({ "folder": target.folder, "guestPort": guest, "by": "chat" }))
                .await;
            let how = if guest == DEFAULT_GUEST_PORT { "HTTPS (a self-signed certificate is fine)" } else { "plain HTTP, not HTTPS" };
            Ok(format!(
                "{at} now leads to port {guest} in the environment{where_}. The app must listen there on all addresses (0.0.0.0) and speak {how}. \
                 Check that the address answers before you give it to the user."
            ))
        }
        "add_port" => {
            let kind = input["kind"].as_str().unwrap_or("http");
            if !matches!(kind, "tcp" | "http") {
                return Err("`kind` is http or tcp".into());
            }
            let at = |p: &Port| if p.kind == "tcp" { tcp_address(&state.config, p.port) } else { address(&state.config, p.port) };
            if let Some(p) = &taken {
                return Ok(format!("Port {guest} in the environment is already reachable ({}, {}), at {}{where_}.", p.folder, p.kind, at(p)));
            }
            if let Some((g, address, _)) = target.app.lock().expect("app").clone().filter(|a| a.0 == guest) {
                return Ok(format!("Port {g} in the environment is already this project's web app, at {address}{where_}."));
            }
            let label = input["name"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
            if label.is_empty() || label.chars().count() > 40 {
                return Err("`name` says what the port is, in up to 40 characters".into());
            }
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM cloud_ports WHERE env_id = $1").bind(env).fetch_one(&state.db).await.map_err(|e| e.to_string())?;
            if n >= MAX_EXTRA {
                return Err(format!("An environment has at most {MAX_EXTRA} more ports; the user can take some away on the environment's page in Agora."));
            }
            let (_, p) = add(state, env, &label, guest, kind).await?;
            forward_live(&vm, std::slice::from_ref(&p)).await;
            publish(state, p.port, p.guest_port, &p.kind).await;
            target.extra_ports.lock().expect("ports").push((label.clone(), p.kind.clone(), guest, at(&p)));
            crate::audit::log(
                state,
                Some(user),
                None,
                "cloud.port_added",
                Some(("cloud_env", env.to_string())),
                json!({ "name": label, "port": p.port, "guestPort": guest, "kind": p.kind, "by": "chat" }),
            )
            .await;
            let how = if kind == "tcp" {
                "It is passed on as it is: what listens there must listen on all addresses (0.0.0.0), and a database's users must be allowed from other hosts."
            } else {
                "What listens there must speak plain HTTP (not HTTPS) and listen on all addresses (0.0.0.0)."
            };
            Ok(format!("Port {guest} in the environment is now reachable at {}{where_}. {how}", at(&p)))
        }
        _ => Err(format!("unknown tool {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        config: Config,
    }

    fn cfg(ports: &str, base: &str, publish: &str) -> Config {
        Cli::parse_from(["agora", "--cloud-ports", ports, "--base-url", base, "--cloud-publish", publish]).config
    }

    #[test]
    fn ranges() {
        assert_eq!(range(&cfg("8401-8499", "http://x", "auto")), Some((8401, 8499)));
        assert_eq!(range(&cfg("", "http://x", "auto")), None);
        assert_eq!(range(&cfg("80-90", "http://x", "auto")), None);
        assert_eq!(range(&cfg("9000-8000", "http://x", "auto")), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(address(&cfg("8401-8499", "https://box.tail1.ts.net", "auto"), 8401), "https://box.tail1.ts.net:8401/");
        assert_eq!(address(&cfg("8401-8499", "https://agora.example.com", "auto"), 8401), "http://127.0.0.1:8401/");
        assert!(local_only(&cfg("8401-8499", "https://box.tail1.ts.net", "none")));
        assert_eq!(tcp_address(&cfg("8401-8499", "https://box.tail1.ts.net", "auto"), 8499), "box.tail1.ts.net:8499");
        assert_eq!(tcp_address(&cfg("8401-8499", "https://box.tail1.ts.net", "none"), 8499), "127.0.0.1:8499");
    }
}
