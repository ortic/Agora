//! The ports of cloud environments' apps. Every folder of an environment (a project's, or the
//! one of chats without a project) gets a port on the server from `AGORA_CLOUD_PORTS`, fixed
//! for good. QEMU forwards it (on 127.0.0.1) to a port in the environment, 443 unless changed,
//! and with `tailscale serve` it is published on the machine's tailnet name with HTTPS:
//! `https://<machine>.<tailnet>.ts.net:<port>/` leads to what listens there in the VM (an app
//! with its own, self-signed certificate on 443; plain HTTP on any other port).
//!
//! The forwards are part of QEMU's command line when a VM starts, and added to a running VM
//! through its monitor when a folder gets its port or its guest port changes.

use std::sync::Arc;

use uuid::Uuid;

use crate::app::AppState;
use crate::config::Config;

use super::vm::Vm;

/// The guest port a folder's port leads to unless it is changed.
pub const DEFAULT_GUEST_PORT: i32 = 443;

/// A folder's port.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Port {
    pub folder: String,
    pub port: i32,
    pub guest_port: i32,
}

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

/// Is the address reachable only on the server itself?
pub fn local_only(cfg: &Config) -> bool {
    !tailscale(cfg)
}

/// The ports of an environment's folders.
pub async fn of_env(state: &AppState, env: Uuid) -> Vec<Port> {
    sqlx::query_as("SELECT folder, port, guest_port FROM cloud_folders WHERE env_id = $1 AND port IS NOT NULL ORDER BY port")
        .bind(env)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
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
                     SELECT p FROM generate_series($3::int, $4::int) p WHERE NOT EXISTS (SELECT 1 FROM cloud_folders f WHERE f.port = p) ORDER BY p LIMIT 1)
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
                    publish(state, port, DEFAULT_GUEST_PORT).await;
                    given.push(Port { folder: folder.clone(), port, guest_port: DEFAULT_GUEST_PORT });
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

/// Makes `port` reachable from outside the server (with `tailscale serve`).
pub async fn publish(state: &AppState, port: i32, guest_port: i32) {
    if !tailscale(&state.config) {
        return;
    }
    let target = if guest_port == 443 { format!("https+insecure://127.0.0.1:{port}") } else { format!("http://127.0.0.1:{port}") };
    tailscale_serve(&["serve", "--bg", &format!("--https={port}"), &target]).await;
}

/// Takes `port` off again.
pub async fn unpublish(state: &AppState, port: i32) {
    if tailscale(&state.config) {
        tailscale_serve(&["serve", &format!("--https={port}"), "off"]).await;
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
        let ports = of_env(state, env).await;
        for p in &ports {
            publish(state, p.port, p.guest_port).await;
        }
        forward_live(&super::vm(state, env), &ports).await;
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
    }
}
