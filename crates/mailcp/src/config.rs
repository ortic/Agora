//! Configuration: TOML file under the XDG config dir, plus secret resolution.

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const APP: &str = "rust-mailcp";

/// XDG base directories for this application.
pub mod dirs {
    use super::APP;
    use std::path::PathBuf;

    fn base(var: &str, fallback: &[&str]) -> PathBuf {
        match std::env::var_os(var) {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => {
                let mut p = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default();
                p.extend(fallback);
                p
            }
        }
        .join(APP)
    }

    pub fn config() -> PathBuf {
        base("XDG_CONFIG_HOME", &[".config"])
    }
    pub fn state() -> PathBuf {
        base("XDG_STATE_HOME", &[".local", "state"])
    }
    pub fn cache() -> PathBuf {
        base("XDG_CACHE_HOME", &[".cache"])
    }
}

pub fn default_config_path() -> PathBuf {
    dirs::config().join("config.toml")
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// Implicit TLS from the first byte.
    Tls,
    /// Plain connect, then upgrade; refuses to continue if the upgrade is unavailable.
    Starttls,
    /// No encryption. Only sensible for localhost bridges (e.g. Proton Bridge).
    Plain,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub host: String,
    pub port: Option<u16>,
    #[serde(default = "Endpoint::default_security")]
    pub security: Security,
    /// Accept invalid/self-signed certificates. For local bridges only.
    #[serde(default)]
    pub insecure_skip_verify: bool,
}

impl Endpoint {
    fn default_security() -> Security {
        Security::Tls
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Auth {
    Password {
        username: Option<String>,
        secret: String,
    },
    Oauth2 {
        username: Option<String>,
        /// "google" or "microsoft": fills in the endpoints and scopes below.
        provider: Option<String>,
        auth_url: Option<String>,
        token_url: Option<String>,
        scopes: Option<Vec<String>>,
        client_id: String,
        client_secret: Option<String>,
        /// Secret reference. Leave out to use the token saved by
        /// `rust-mailcp oauth login <account>`.
        refresh_token: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Send,
    Modify,
    Delete,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub id: String,
    pub address: String,
    pub display_name: Option<String>,
    #[serde(default)]
    pub allow: HashSet<Permission>,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    pub auth: Auth,
    /// Copy sent mail into the Sent folder (off for providers that do it themselves).
    #[serde(default)]
    pub save_sent: Option<bool>,
}

impl Account {
    pub fn username(&self) -> &str {
        match &self.auth {
            Auth::Password { username, .. } | Auth::Oauth2 { username, .. } => {
                username.as_deref().unwrap_or(&self.address)
            }
        }
    }
    pub fn imap_port(&self) -> u16 {
        self.imap.port.unwrap_or(match self.imap.security {
            Security::Tls => 993,
            _ => 143,
        })
    }
    pub fn smtp_port(&self) -> u16 {
        self.smtp.port.unwrap_or(match self.smtp.security {
            Security::Tls => 465,
            Security::Starttls => 587,
            Security::Plain => 25,
        })
    }
    pub fn may(&self, p: Permission) -> bool {
        self.allow.contains(&p)
    }
    pub fn require(&self, p: Permission) -> Result<()> {
        if self.may(p) {
            Ok(())
        } else {
            let name = match p {
                Permission::Send => "send",
                Permission::Modify => "modify",
                Permission::Delete => "delete",
            };
            bail!(
                "account '{}' does not allow '{name}'; add it to `allow` in the config to enable",
                self.id
            )
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ServerSection {
    pub log_level: Option<String>,
    /// Max messages sent per account per minute.
    pub send_rate_per_minute: Option<u32>,
    /// Directory attachments may be written to (attachment tool, `save` mode).
    pub download_dir: Option<PathBuf>,
    /// Directories local files may be attached from. Empty = local attachments disabled,
    /// so a prompt-injected request cannot mail out arbitrary files.
    #[serde(default)]
    pub attach_dirs: Vec<PathBuf>,
    /// Where the send queue lives (default: XDG state dir).
    pub state_dir: Option<PathBuf>,
    /// Local full-text index; present = enabled.
    pub index: Option<IndexConfig>,
    /// New-mail watching (IMAP IDLE) and alert rules; present = enabled.
    pub watch: Option<WatchConfig>,
    /// Streamable HTTP transport (`serve --http`).
    pub http: Option<HttpConfig>,
    /// Handing invitations to the local calendar (`calendar` action `add`).
    pub calendar: Option<CalendarConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// Address to listen on. Keep it on loopback unless behind a TLS proxy.
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Bearer token clients must send (secret reference, like passwords).
    pub token: String,
    /// Browser origins allowed besides localhost (requests without Origin are fine).
    #[serde(default)]
    pub allowed_origins: Vec<String>,
}

fn default_listen() -> String {
    "127.0.0.1:8765".into()
}

/// Exactly one way to hand an event to the calendar.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarConfig {
    /// Open the .ics with the system's default handler (Calendar.app, Outlook,
    /// GNOME Calendar…), which offers to import it.
    #[serde(default)]
    pub open: bool,
    /// Write `<uid>.ics` into this vdir (khal, vdirsyncer, Evolution's local calendars).
    pub vdir: Option<PathBuf>,
    /// Run this program with the .ics path appended (e.g. ["khal", "import", "--batch"]).
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchConfig {
    /// Folders to watch in every account (paths or roles); one connection each.
    #[serde(default = "default_watch_folders")]
    pub folders: Vec<String>,
    /// Only these accounts (default: all).
    #[serde(default)]
    pub accounts: Vec<String>,
    #[serde(default, rename = "rule")]
    pub rules: Vec<AlertRule>,
}

fn default_watch_folders() -> Vec<String> {
    vec!["inbox".into()]
}

/// When a new message matches every criterion given (each list: any entry),
/// run the actions. A rule without criteria matches all new mail.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertRule {
    pub name: String,
    pub account: Option<String>,
    pub folder: Option<String>,
    /// Sender address or name contains any of these (case-insensitive).
    #[serde(default)]
    pub from: Vec<String>,
    /// Subject contains any of these (case-insensitive).
    #[serde(default)]
    pub subject: Vec<String>,
    /// person | list | automated
    #[serde(default)]
    pub origin: Vec<String>,
    /// Show a desktop notification (notify-send / osascript).
    #[serde(default)]
    pub notify: bool,
    /// POST the event as JSON here.
    pub webhook: Option<String>,
    /// Sent as `Authorization: Bearer …` with the webhook; a secret spec.
    pub webhook_token: Option<String>,
    /// Program and arguments (no shell); gets the event JSON on stdin.
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexConfig {
    /// Folders to index, as paths or roles.
    #[serde(default = "default_index_folders")]
    pub folders: Vec<String>,
    /// How far back to index (YYYY-MM-DD or e.g. 1y, 6m).
    #[serde(default = "default_index_since")]
    pub since: String,
    #[serde(default = "default_sync_minutes")]
    pub sync_minutes: u64,
    /// Larger messages are indexed by headers only.
    #[serde(default = "default_body_kb")]
    pub body_kb: u32,
    /// Database file (default: XDG cache dir).
    pub path: Option<PathBuf>,
}

fn default_index_folders() -> Vec<String> {
    vec!["inbox".into(), "sent".into(), "archive".into()]
}
fn default_index_since() -> String {
    "1y".into()
}
fn default_sync_minutes() -> u64 {
    15
}
fn default_body_kb() -> u32 {
    2048
}

impl IndexConfig {
    pub fn db_path(&self) -> PathBuf {
        self.path
            .clone()
            .unwrap_or_else(|| dirs::cache().join("index.sqlite"))
    }
}

impl ServerSection {
    pub fn state_dir(&self) -> PathBuf {
        self.state_dir.clone().unwrap_or_else(dirs::state)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerSection,
    #[serde(rename = "account", default)]
    pub accounts: Vec<Account>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read config {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid config {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        if self.accounts.is_empty() {
            bail!("no [[account]] configured");
        }
        let mut seen = HashSet::new();
        for a in &self.accounts {
            if a.id.is_empty() || a.id.contains(':') {
                bail!(
                    "account id '{}' must be non-empty and must not contain ':'",
                    a.id
                );
            }
            if !seen.insert(a.id.as_str()) {
                bail!("duplicate account id '{}'", a.id);
            }
            if !a.address.contains('@') {
                bail!(
                    "account '{}': address '{}' is not an email address",
                    a.id,
                    a.address
                );
            }
            if let Auth::Oauth2 { .. } = &a.auth {
                crate::oauth::Endpoints::of(a).with_context(|| format!("account '{}'", a.id))?;
            }
        }
        if let Some(w) = &self.server.watch {
            for r in &w.rules {
                if let Some(a) = &r.account
                    && !self.accounts.iter().any(|x| &x.id == a)
                {
                    bail!("watch rule '{}' names unknown account '{a}'", r.name);
                }
                for o in &r.origin {
                    if !matches!(o.as_str(), "person" | "list" | "automated") {
                        bail!(
                            "watch rule '{}': origin must be person, list or automated",
                            r.name
                        );
                    }
                }
                if let Some(u) = &r.webhook
                    && !(u.starts_with("https://") || u.starts_with("http://"))
                {
                    bail!("watch rule '{}': webhook must be an http(s) URL", r.name);
                }
                if !r.notify && r.webhook.is_none() && r.command.is_empty() {
                    bail!(
                        "watch rule '{}' has no action (notify, webhook or command)",
                        r.name
                    );
                }
            }
        }
        if let Some(h) = &self.server.http {
            h.listen.parse::<std::net::SocketAddr>().with_context(|| {
                format!(
                    "[server.http] listen '{}' is not an address like 127.0.0.1:8765",
                    h.listen
                )
            })?;
            if h.token.trim().is_empty() {
                bail!("[server.http] token must not be empty");
            }
        }
        if let Some(c) = &self.server.calendar {
            let n = usize::from(c.open)
                + usize::from(c.vdir.is_some())
                + usize::from(!c.command.is_empty());
            if n != 1 {
                bail!("[server.calendar] needs exactly one of open = true, vdir or command");
            }
        }
        Ok(())
    }

    pub fn account(&self, id: &str) -> Result<&Account> {
        self.accounts.iter().find(|a| a.id == id).ok_or_else(|| {
            let known: Vec<_> = self.accounts.iter().map(|a| a.id.as_str()).collect();
            anyhow!("unknown account '{id}' (known: {})", known.join(", "))
        })
    }
}

/// A secret as it is used. Upstream resolves `env:NAME`, `file:/path` and `cmd:shell command`
/// references here; inside Agora the text comes from people's settings on a shared server, so
/// it is always taken literally.
pub async fn resolve_secret(spec: &str) -> Result<String> {
    Ok(spec.to_string())
}

pub const EXAMPLE: &str = r#"# rust-mailcp configuration

[server]
# log_level = "info"
# send_rate_per_minute = 10
# download_dir = "/home/me/Downloads/mail"   # where `attachment save=true` writes
# attach_dirs = ["/home/me/Outbox"]          # local files may only be attached from here

# Local full-text index for the `search` tool; uncomment to enable.
# [server.index]
# folders = ["inbox", "sent", "archive"]     # paths or roles
# since = "1y"                               # how far back to index
# sync_minutes = 15

# Watch for new mail (IMAP IDLE) and alert on rules; uncomment to enable.
# [server.watch]
# folders = ["inbox"]
#
# [[server.watch.rule]]
# name = "boss"
# from = ["boss@example.com"]
# notify = true                                  # desktop notification
# # webhook = "https://hooks.example.com/mail"   # POST event JSON
# # webhook_token = "env:HOOK_TOKEN"             # Authorization: Bearer …
# # command = ["/usr/local/bin/on-mail"]          # event JSON on stdin

# Serve MCP over HTTP too (`rust-mailcp serve --http`); uncomment to enable.
# [server.http]
# listen = "127.0.0.1:8765"
# token = "env:MAILCP_HTTP_TOKEN"            # clients send Authorization: Bearer <token>

# Let the `calendar` tool add invitations to your calendar; pick one.
# [server.calendar]
# open = true                                # system default calendar app
# # vdir = "/home/me/.calendars/personal"    # khal / vdirsyncer directory
# # command = ["khal", "import", "--batch"]  # .ics path appended

[[account]]
id = "personal"
address = "me@example.com"
display_name = "Me"
# Read access is always granted. Opt in to more:
allow = ["send", "modify"]   # also: "delete" (permanent deletion)

[account.imap]
host = "imap.example.com"
security = "tls"             # tls (993) | starttls (143) | plain

[account.smtp]
host = "smtp.example.com"
security = "tls"             # tls (465) | starttls (587) | plain

[account.auth]
kind = "password"
secret = "env:MAIL_PASSWORD" # env:NAME | file:/path | cmd:pass show mail | literal
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_parses() {
        let c = Config::parse(EXAMPLE).unwrap();
        let a = c.account("personal").unwrap();
        assert_eq!(a.imap_port(), 993);
        assert_eq!(a.smtp_port(), 465);
        assert_eq!(a.username(), "me@example.com");
        assert!(a.may(Permission::Send));
        assert!(!a.may(Permission::Delete));
    }

    #[test]
    fn rejects_duplicates_and_bad_ids() {
        let dup = format!(
            "{EXAMPLE}\n{}",
            &EXAMPLE[EXAMPLE.find("[[account]]").unwrap()..]
        );
        assert!(
            Config::parse(&dup)
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        let colon = EXAMPLE.replace("id = \"personal\"", "id = \"a:b\"");
        assert!(Config::parse(&colon).is_err());
    }

    #[test]
    fn starttls_defaults() {
        let t = EXAMPLE.replace(
            "security = \"tls\"             # tls (465)",
            "security = \"starttls\" #",
        );
        let c = Config::parse(&t).unwrap();
        assert_eq!(c.accounts[0].smtp_port(), 587);
    }

    #[tokio::test]
    async fn secrets() {
        assert_eq!(resolve_secret("plain").await.unwrap(), "plain");
        assert_eq!(
            resolve_secret("cmd:printf abc").await.unwrap(),
            "cmd:printf abc"
        );
        assert_eq!(resolve_secret("env:HOME").await.unwrap(), "env:HOME");
    }
}
