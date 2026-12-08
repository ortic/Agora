//! Watching folders for new mail. Each watched folder gets its own IMAP
//! connection in IDLE (or NOOP polling when the server lacks IDLE). New
//! messages become events: kept in a ring buffer for the `watch` tool,
//! broadcast to waiters (e.g. `otp`), and run through the alert rules.

use crate::app::App;
use crate::config::AlertRule;
use crate::imap::{ImapSession, uid_set};
use crate::mail::{Flags, MsgRef, Origin, Summary};
use crate::mutf7;
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

const KEEP_EVENTS: usize = 500;
/// Servers drop IDLE after 30 minutes; re-issue well before.
// (Agora: 2 minutes instead of upstream's 20. A message that arrives between the check for new
// mail and the start of IDLE isn't announced by every server; it is found at the next refresh.)
const IDLE_REFRESH: Duration = Duration::from_secs(2 * 60);
const POLL_EVERY: Duration = Duration::from_secs(60);
/// At most this many messages become events per wake-up (mass imports).
const MAX_BURST: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct MailEvent {
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub account: String,
    pub folder: String,
    pub message: Summary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WatcherStatus {
    pub account: String,
    pub folder: String,
    pub state: String,
    pub idle: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub events: u64,
}

pub struct Hub {
    seq: AtomicU64,
    recent: Mutex<VecDeque<MailEvent>>,
    pub tx: broadcast::Sender<MailEvent>,
    status: Mutex<BTreeMap<(String, String), WatcherStatus>>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub {
            seq: AtomicU64::new(0),
            recent: Mutex::new(VecDeque::new()),
            tx: broadcast::channel(256).0,
            status: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Hub {
    fn publish(&self, mut ev: MailEvent) {
        ev.seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut q = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(ev.clone());
            while q.len() > KEEP_EVENTS {
                q.pop_front();
            }
        }
        let _ = self.tx.send(ev);
    }

    /// Events after `cursor`, oldest first.
    pub fn since(&self, cursor: u64) -> Vec<MailEvent> {
        self.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| e.seq > cursor)
            .cloned()
            .collect()
    }

    pub fn cursor(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }

    pub fn statuses(&self) -> Vec<WatcherStatus> {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Whether a watcher covers this account (so waiting on events is meaningful).
    pub fn watching(&self, account: &str) -> bool {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|s| s.account == account && s.state == "watching")
    }

    fn set(&self, account: &str, folder: &str, f: impl FnOnce(&mut WatcherStatus)) {
        let mut m = self.status.lock().unwrap_or_else(|e| e.into_inner());
        let s = m
            .entry((account.into(), folder.into()))
            .or_insert_with(|| WatcherStatus {
                account: account.into(),
                folder: folder.into(),
                ..Default::default()
            });
        f(s);
    }
}

fn contains_any(hay: &str, needles: &[String]) -> bool {
    let h = hay.to_lowercase();
    needles.iter().any(|n| h.contains(&n.to_lowercase()))
}

pub fn matches(rule: &AlertRule, account: &str, folder: &str, s: &Summary) -> bool {
    if rule.account.as_deref().is_some_and(|a| a != account) {
        return false;
    }
    if rule
        .folder
        .as_deref()
        .is_some_and(|f| !f.eq_ignore_ascii_case(folder))
    {
        return false;
    }
    if !rule.from.is_empty() {
        let from = s
            .from
            .as_ref()
            .map(|f| format!("{} {}", f.name.as_deref().unwrap_or(""), f.email))
            .unwrap_or_default();
        if !contains_any(&from, &rule.from) {
            return false;
        }
    }
    if !rule.subject.is_empty() && !contains_any(&s.subject, &rule.subject) {
        return false;
    }
    if !rule.origin.is_empty() {
        let o = match s.origin {
            Origin::Person => "person",
            Origin::List => "list",
            Origin::Automated => "automated",
        };
        if !rule.origin.iter().any(|x| x == o) {
            return false;
        }
    }
    true
}

/// Start one watcher per (account, folder) from the config.
pub fn start(app: Arc<App>) -> Vec<tokio::task::AbortHandle> {
    let mut tasks = Vec::new();
    let Some(cfg) = app.config.server.watch.clone() else {
        return tasks;
    };
    for id in app.accounts.keys() {
        if !cfg.accounts.is_empty() && !cfg.accounts.contains(id) {
            continue;
        }
        for spec in &cfg.folders {
            let (app, id, spec) = (app.clone(), id.clone(), spec.clone());
            tasks.push(
                tokio::spawn(async move { watch_folder(app, id, spec).await }).abort_handle(),
            );
        }
    }
    tasks
}

async fn watch_folder(app: Arc<App>, account: String, spec: String) {
    let mut backoff = Duration::from_secs(5);
    let mut last: Option<(u32, u32)> = None; // (uidvalidity, highest uid seen)
    loop {
        let res = watch_once(&app, &account, &spec, &mut last).await;
        let label = spec.clone();
        match res {
            Ok(()) => backoff = Duration::from_secs(5),
            Err(e) => {
                tracing::warn!(
                    "watch {account}/{label}: {e:#}; retrying in {}s",
                    backoff.as_secs()
                );
                app.hub.set(&account, &label, |s| {
                    s.state = "reconnecting".into();
                    s.error = Some(format!("{e:#}"));
                });
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
            }
        }
    }
}

async fn watch_once(
    app: &Arc<App>,
    account: &str,
    spec: &str,
    last: &mut Option<(u32, u32)>,
) -> Result<()> {
    let ctx = app.account(account)?;
    // Resolve roles via the shared connection, then use a dedicated one.
    let folder = ctx.imap.conn().await?.resolve_folder(spec).await?;
    let (mut session, caps) = ctx.imap.connect().await?;
    let idle = caps.iter().any(|c| c.eq_ignore_ascii_case("IDLE"));
    let mb = session
        .select(mutf7::encode(&folder))
        .await
        .with_context(|| format!("SELECT {folder}"))?;
    let uidvalidity = mb
        .uid_validity
        .ok_or_else(|| anyhow!("server sent no UIDVALIDITY"))?;
    let start_uid = mb.uid_next.map(|n| n.saturating_sub(1)).unwrap_or(0);
    // Keep the position across reconnects so nothing that arrived meanwhile is lost.
    let mut high = match *last {
        Some((v, h)) if v == uidvalidity => h,
        _ => start_uid,
    };
    *last = Some((uidvalidity, high));
    app.hub.set(account, spec, |s| {
        s.folder = folder.clone();
        s.state = "watching".into();
        s.idle = idle;
        s.since = Some(crate::mail::rfc3339(Utc::now()));
        s.error = None;
    });
    tracing::info!(
        "watching {account}/{folder} ({})",
        if idle { "IDLE" } else { "polling" }
    );
    loop {
        high = check_new(app, &mut session, account, &folder, spec, uidvalidity, high).await?;
        *last = Some((uidvalidity, high));
        if idle {
            let mut handle = session.idle();
            handle.init().await.context("IDLE")?;
            let (wait, _stop) = handle.wait_with_timeout(IDLE_REFRESH);
            wait.await.context("IDLE wait")?;
            session = handle.done().await.context("IDLE DONE")?;
        } else {
            tokio::time::sleep(POLL_EVERY).await;
            session.noop().await.context("NOOP")?;
        }
    }
}

async fn check_new(
    app: &Arc<App>,
    session: &mut ImapSession,
    account: &str,
    folder: &str,
    spec: &str,
    uidvalidity: u32,
    high: u32,
) -> Result<u32> {
    let found = session
        .uid_search(format!("UID {}:*", high + 1))
        .await
        .context("SEARCH")?;
    // "n:*" always matches the last message, even below n.
    let mut uids: Vec<u32> = found.into_iter().filter(|u| *u > high).collect();
    if uids.is_empty() {
        return Ok(high);
    }
    uids.sort_unstable();
    let new_high = *uids.last().expect("non-empty");
    if uids.len() > MAX_BURST {
        uids.drain(..uids.len() - MAX_BURST);
    }
    let fetched: Vec<_> = session
        .uid_fetch(
            uid_set(&uids),
            "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])",
        )
        .await
        .context("FETCH")?
        .try_collect()
        .await
        .context("FETCH")?;
    let rules = app
        .config
        .server
        .watch
        .as_ref()
        .map(|w| w.rules.clone())
        .unwrap_or_default();
    let mut events = Vec::new();
    for f in &fetched {
        let Some(uid) = f.uid else { continue };
        let r = MsgRef {
            account: account.into(),
            folder: folder.into(),
            uidvalidity,
            uid,
        };
        let summary = Summary::from_headers(
            &r,
            f.header().unwrap_or_default(),
            Flags::from_imap(f.flags()),
            f.size.unwrap_or(0),
            f.internal_date().map(|d| d.with_timezone(&Utc)),
            None,
        );
        let hit: Vec<&AlertRule> = rules
            .iter()
            .filter(|rule| {
                matches(rule, account, spec, &summary) || matches(rule, account, folder, &summary)
            })
            .collect();
        events.push((
            MailEvent {
                seq: 0,
                at: Utc::now(),
                account: account.into(),
                folder: folder.into(),
                message: summary,
                rules: hit.iter().map(|r| r.name.clone()).collect(),
            },
            hit.into_iter().cloned().collect::<Vec<_>>(),
        ));
    }
    events.sort_by_key(|(e, _)| {
        e.message
            .reference
            .rsplit(':')
            .next()
            .and_then(|u| u.parse::<u32>().ok())
    });
    for (ev, hit) in events {
        app.hub.set(account, spec, |s| s.events += 1);
        app.hub.publish(ev.clone());
        for rule in hit {
            let ev = ev.clone();
            tokio::spawn(async move {
                if let Err(e) = fire(&rule, &ev).await {
                    tracing::warn!("alert rule '{}': {e:#}", rule.name);
                }
            });
        }
    }
    if let Some(ix) = &app.index {
        ix.wake.notify_waiters();
    }
    Ok(new_high)
}

async fn fire(rule: &AlertRule, ev: &MailEvent) -> Result<()> {
    let m = &ev.message;
    let who = m
        .from
        .as_ref()
        .map(|f| f.name.clone().unwrap_or_else(|| f.email.clone()))
        .unwrap_or_else(|| "unknown sender".into());
    let payload = serde_json::json!({"event": "new_mail", "rule": rule.name, "account": ev.account, "folder": ev.folder, "message": m});
    let mut errors = Vec::new();
    if rule.notify
        && let Err(e) = desktop_notify(
            &format!("{who} ({})", ev.account),
            if m.subject.is_empty() {
                "(no subject)"
            } else {
                &m.subject
            },
        )
        .await
    {
        errors.push(format!("notify: {e:#}"));
    }
    if let Some(url) = &rule.webhook {
        let res: Result<()> = async {
            let mut req = crate::oauth::http_client().post(url).json(&payload);
            if let Some(t) = &rule.webhook_token {
                req = req.bearer_auth(crate::config::resolve_secret(t).await?);
            }
            let resp = req.send().await?;
            if !resp.status().is_success() {
                return Err(anyhow!("HTTP {}", resp.status()));
            }
            Ok(())
        }
        .await;
        if let Err(e) = res {
            errors.push(format!("webhook: {e:#}"));
        }
    }
    if let Some((prog, args)) = rule.command.split_first()
        && let Err(e) = run_command(prog, args, &payload).await
    {
        errors.push(format!("command: {e:#}"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(errors.join("; ")))
    }
}

async fn run_command(prog: &str, args: &[String], payload: &serde_json::Value) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot run {prog}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(serde_json::to_string(payload)?.as_bytes())
            .await?;
    }
    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .map_err(|_| anyhow!("{prog} timed out"))??;
    if !status.success() {
        return Err(anyhow!("{prog} exited with {status}"));
    }
    Ok(())
}

/// AppleScript string literal.
fn applescript_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

async fn desktop_notify(title: &str, body: &str) -> Result<()> {
    let (prog, args): (&str, Vec<String>) = if cfg!(target_os = "macos") {
        (
            "osascript",
            vec![
                "-e".into(),
                format!(
                    "display notification {} with title {}",
                    applescript_str(body),
                    applescript_str(title)
                ),
            ],
        )
    } else if cfg!(unix) {
        (
            "notify-send",
            vec![
                "--app-name=rust-mailcp".into(),
                "--".into(),
                title.into(),
                body.into(),
            ],
        )
    } else {
        return Err(anyhow!(
            "desktop notifications are not supported on this platform"
        ));
    };
    let status = tokio::process::Command::new(prog)
        .args(&args)
        .status()
        .await
        .with_context(|| format!("cannot run {prog}"))?;
    if !status.success() {
        return Err(anyhow!("{prog} exited with {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::Addr;

    fn rule() -> AlertRule {
        AlertRule {
            name: "r".into(),
            account: None,
            folder: None,
            from: vec![],
            subject: vec![],
            origin: vec![],
            notify: false,
            webhook: None,
            webhook_token: None,
            command: vec![],
        }
    }

    fn summary() -> Summary {
        Summary {
            reference: "a:INBOX:1:9".into(),
            date: None,
            from: Some(Addr {
                name: Some("The Boss".into()),
                email: "boss@corp.com".into(),
            }),
            to: vec![],
            subject: "URGENT: numbers".into(),
            flags: Flags::default(),
            size: 1,
            attachments: false,
            origin: Origin::Person,
            snippet: None,
            sort_key: 0,
        }
    }

    #[test]
    fn rule_matching() {
        let s = summary();
        assert!(
            matches(&rule(), "a", "INBOX", &s),
            "no criteria = everything"
        );
        let r = AlertRule {
            from: vec!["BOSS@".into()],
            subject: vec!["urgent".into()],
            ..rule()
        };
        assert!(matches(&r, "a", "INBOX", &s));
        assert!(!matches(
            &AlertRule {
                account: Some("b".into()),
                ..r.clone()
            },
            "a",
            "INBOX",
            &s
        ));
        assert!(!matches(
            &AlertRule {
                origin: vec!["list".into()],
                ..r.clone()
            },
            "a",
            "INBOX",
            &s
        ));
        assert!(
            matches(
                &AlertRule {
                    from: vec!["the boss".into()],
                    ..rule()
                },
                "a",
                "INBOX",
                &s
            ),
            "names match too"
        );
        assert!(!matches(
            &AlertRule {
                folder: Some("Sent".into()),
                ..rule()
            },
            "a",
            "INBOX",
            &s
        ));
    }

    #[test]
    fn hub_cursor() {
        let hub = Hub::default();
        let mut rx = hub.tx.subscribe();
        let ev = MailEvent {
            seq: 0,
            at: Utc::now(),
            account: "a".into(),
            folder: "INBOX".into(),
            message: summary(),
            rules: vec![],
        };
        hub.publish(ev.clone());
        hub.publish(ev);
        assert_eq!(hub.cursor(), 2);
        assert_eq!(hub.since(1).len(), 1);
        assert_eq!(rx.try_recv().unwrap().seq, 1);
    }

    #[test]
    fn applescript_quoting() {
        assert_eq!(applescript_str(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }

    #[tokio::test]
    async fn command_gets_json() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.json");
        let script = format!("cat > '{}'", out.display());
        run_command("sh", &["-c".into(), script], &serde_json::json!({"x": 1}))
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(out).unwrap(), r#"{"x":1}"#);
        assert!(
            run_command("false", &[], &serde_json::json!({}))
                .await
                .is_err()
        );
    }
}
