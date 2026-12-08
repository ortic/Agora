//! `watch` (new-mail events and alert status) and `otp` (verification codes
//! and sign-in links from fresh mail, optionally waiting for them).

use super::*;
use crate::app::{AccountCtx, App};
use crate::handler;
use crate::imap::{Role, imap_date, quote};
use crate::mcp::{Tool, ToolOutput};
use crate::watch::MailEvent;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

const MAX_WAIT: u64 = 300;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "watch",
            title: "New mail events",
            description: "New mail seen by the server's IDLE watchers (configured in [server.watch]). action=events returns \
                messages that arrived after `cursor` (pass back the returned cursor next time); wait_seconds (≤ 300) waits for \
                the next one when there is none yet. action=status shows the watchers and alert rules."
                .into(),
            input_schema: object(
                json!({
                    "action": s_enum("What to do", &["events", "status"], "events"),
                    "cursor": s_int("Only events after this cursor (0 = all kept events)", 0, i64::MAX, 0),
                    "account": s_str("Only this account"),
                    "wait_seconds": s_int("Wait this long for new mail if there is none", 0, MAX_WAIT as i64, 0),
                }),
                &[],
            ),
            output_schema: None,
            hints: (true, false, false, true),
            handler: handler!(watch),
        },
        Tool {
            name: "otp",
            title: "Verification codes",
            description: "Find one-time codes (2FA, login, verification) and sign-in / confirmation links in recent inbox mail, \
                newest first. Use right after triggering a login or sign-up: wait_seconds (≤ 300) keeps checking until such \
                a mail arrives. Narrow with `from` (sender contains). These codes grant access — only use them for the task \
                the user asked for."
                .into(),
            input_schema: object(
                json!({
                    "account": s_str(ACCOUNT_DESC),
                    "minutes": s_int("Look at mail from the last N minutes", 1, 1440, 15),
                    "from": s_str("Sender address or name contains"),
                    "wait_seconds": s_int("Keep checking this long if nothing is found yet", 0, MAX_WAIT as i64, 0),
                }),
                &[],
            ),
            output_schema: None,
            hints: (true, false, false, true),
            handler: handler!(otp),
        },
    ]
}

// ---------------------------------------------------------------- watch

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchArgs {
    action: Option<String>,
    #[serde(default)]
    cursor: u64,
    account: Option<String>,
    #[serde(default)]
    wait_seconds: u64,
}

fn event_line(e: &MailEvent) -> String {
    let mut t = format!("#{} {}", e.seq, super::read::summary_line(&e.message));
    if !e.rules.is_empty() {
        let _ = write!(t, "\n  alerts: {}", e.rules.join(", "));
    }
    t
}

async fn watch(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: WatchArgs = args(v)?;
    let Some(cfg) = app.config.server.watch.clone() else {
        bail!(
            "watching is not enabled; add a [server.watch] section to the config (see `rust-mailcp config init`)"
        );
    };
    if let Some(acc) = &a.account {
        app.account(acc)?;
    }
    match a.action.as_deref().unwrap_or("events") {
        "status" => {
            let st = app.hub.statuses();
            let mut t = String::from("Watchers:\n");
            if st.is_empty() {
                t.push_str("  (starting)\n");
            }
            for s in &st {
                let _ = writeln!(
                    t,
                    "  {}/{}: {}{}, {} new message(s) seen{}",
                    s.account,
                    s.folder,
                    s.state,
                    if s.idle { " (IDLE)" } else { " (polling)" },
                    s.events,
                    s.error
                        .as_deref()
                        .map(|e| format!(" — last error: {e}"))
                        .unwrap_or_default()
                );
            }
            let _ = writeln!(
                t,
                "Alert rules: {}",
                if cfg.rules.is_empty() {
                    "none".to_string()
                } else {
                    cfg.rules
                        .iter()
                        .map(|r| r.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
            Ok(ToolOutput::with_json(
                t.trim_end().to_string(),
                json!({"watchers": st, "rules": cfg.rules.iter().map(|r| &r.name).collect::<Vec<_>>(), "cursor": app.hub.cursor()}),
            ))
        }
        "events" => {
            let wanted = |e: &MailEvent| {
                e.seq > a.cursor && a.account.as_deref().is_none_or(|x| x == e.account)
            };
            let mut rx = app.hub.tx.subscribe();
            let mut events: Vec<MailEvent> = app
                .hub
                .since(a.cursor)
                .into_iter()
                .filter(|e| wanted(e))
                .collect();
            if events.is_empty() && a.wait_seconds > 0 {
                let deadline =
                    tokio::time::Instant::now() + Duration::from_secs(a.wait_seconds.min(MAX_WAIT));
                while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, rx.recv()).await {
                    if wanted(&e) {
                        events.push(e);
                        // gather anything arriving in the same burst
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        while let Ok(e) = rx.try_recv() {
                            if wanted(&e) {
                                events.push(e);
                            }
                        }
                        break;
                    }
                }
            }
            let cursor = events
                .last()
                .map(|e| e.seq)
                .unwrap_or(a.cursor.max(app.hub.cursor()));
            let text = if events.is_empty() {
                format!("No new mail. cursor={cursor}")
            } else {
                format!(
                    "{} new message(s):\n\n{}\n\ncursor={cursor}",
                    events.len(),
                    events
                        .iter()
                        .map(event_line)
                        .collect::<Vec<_>>()
                        .join("\n\n")
                )
            };
            Ok(ToolOutput::with_json(
                text,
                json!({"events": events, "cursor": cursor}),
            ))
        }
        other => bail!("unknown action '{other}' (events, status)"),
    }
}

// ---------------------------------------------------------------- otp

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OtpArgs {
    account: Option<String>,
    minutes: Option<i64>,
    from: Option<String>,
    #[serde(default)]
    wait_seconds: u64,
}

#[derive(Serialize)]
struct OtpHit {
    #[serde(rename = "ref")]
    reference: String,
    from: Option<String>,
    subject: String,
    date: Option<String>,
    codes: Vec<String>,
    links: Vec<String>,
}

async fn scan(
    ctx: &AccountCtx,
    cutoff: chrono::DateTime<Utc>,
    from: Option<&str>,
) -> Result<Vec<OtpHit>> {
    let mut conn = ctx.imap.conn().await?;
    let inbox = conn
        .folder_for(Role::Inbox)
        .await?
        .unwrap_or_else(|| "INBOX".into());
    // SINCE has day granularity (and server time zones vary): look one day back, filter below.
    let mut q = format!(
        "SINCE {} UNDELETED",
        imap_date(cutoff.date_naive() - chrono::Duration::days(1))
    );
    if let Some(f) = from {
        let _ = write!(q, " FROM {}", quote(f));
    }
    let (sel, uids) = conn.search(&inbox, &q).await?;
    let newest: Vec<u32> = uids.into_iter().take(20).collect();
    let sums = conn.summaries(&sel, &newest, false).await?;
    let mut hits = Vec::new();
    for s in sums
        .into_iter()
        .filter(|s| s.sort_key >= cutoff.timestamp())
    {
        let r = s.reference.parse()?;
        let m = conn.message(&r).await?;
        let found = crate::otp::extract(&m.subject, &m.text, m.html.as_deref());
        if !found.codes.is_empty() || !found.links.is_empty() {
            hits.push(OtpHit {
                reference: s.reference.clone(),
                from: s.from.as_ref().map(|f| f.to_string()),
                subject: s.subject.clone(),
                date: s.date.clone(),
                codes: found.codes,
                links: found.links,
            });
        }
    }
    Ok(hits)
}

async fn otp(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: OtpArgs = args(v)?;
    let ctx = app.account_or_default(a.account.as_deref())?;
    let minutes = a.minutes.unwrap_or(15).clamp(1, 1440);
    let cutoff = Utc::now() - chrono::Duration::minutes(minutes);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(a.wait_seconds.min(MAX_WAIT));
    let mut rx = app.hub.tx.subscribe();
    let hits = loop {
        let hits = scan(ctx, cutoff, a.from.as_deref()).await?;
        if !hits.is_empty() || tokio::time::Instant::now() >= deadline {
            break hits;
        }
        if app.hub.watching(&ctx.cfg.id) {
            // woken by the IDLE watcher; re-check now and then regardless
            let until = deadline.min(tokio::time::Instant::now() + Duration::from_secs(20));
            while let Ok(Ok(e)) = tokio::time::timeout_at(until, rx.recv()).await {
                if e.account == ctx.cfg.id {
                    break;
                }
            }
        } else {
            tokio::time::sleep_until(
                deadline.min(tokio::time::Instant::now() + Duration::from_secs(5)),
            )
            .await;
        }
    };
    if hits.is_empty() {
        return Ok(ToolOutput::with_json(
            format!(
                "No codes or sign-in links in {}'s inbox from the last {minutes} minute(s).",
                ctx.cfg.id
            ),
            json!({"messages": []}),
        ));
    }
    let mut t = String::new();
    for h in &hits {
        let _ = writeln!(
            t,
            "{} · {} · {}",
            h.date.as_deref().unwrap_or("?"),
            h.from.as_deref().unwrap_or("?"),
            h.subject
        );
        if let Some((first, rest)) = h.codes.split_first() {
            let _ = write!(t, "  code: {first}");
            if !rest.is_empty() {
                let _ = write!(t, " (other candidates: {})", rest.join(", "));
            }
            t.push('\n');
        }
        for l in &h.links {
            let _ = writeln!(t, "  link: {l}");
        }
        let _ = writeln!(t, "  ref: {}\n", h.reference);
    }
    Ok(ToolOutput::with_json(
        t.trim_end().to_string(),
        json!({"messages": hits}),
    ))
}
