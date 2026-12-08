//! The `schedule` tool: inspect and manage the scheduled-send queue.

use super::*;
use crate::app::App;
use crate::handler;
use crate::mcp::{Tool, ToolOutput};
use crate::queue::{Job, Status};
use serde::Deserialize;
use std::sync::Arc;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "schedule",
        title: "Scheduled mail",
        description: "Manage mail scheduled with compose send_at. list shows pending jobs (all=true includes sent, failed and \
            cancelled ones from the last two weeks); cancel drops a pending job; reschedule moves it to send_at; send_now sends \
            it at once. Jobs go out while a server process runs, or via `rust-mailcp queue run`."
            .into(),
        input_schema: object(
            json!({
                "action": s_enum("What to do", &["list", "cancel", "reschedule", "send_now"], "list"),
                "id": s_str("Job id (from list or from compose)"),
                "send_at": s_str("New time for reschedule (same formats as compose send_at)"),
                "account": s_str("list: only this account's jobs"),
                "all": s_bool("list: include finished jobs", false),
            }),
            &[],
        ),
        output_schema: None,
        hints: (false, false, false, true),
        handler: handler!(schedule),
    }]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default = "list")]
    action: String,
    id: Option<String>,
    send_at: Option<String>,
    account: Option<String>,
    #[serde(default)]
    all: bool,
}
fn list() -> String {
    "list".into()
}

pub fn describe(j: &Job) -> String {
    let state = match &j.status {
        Status::Pending => match &j.last_error {
            Some(e) => format!(
                "pending, retry #{} at {} (last error: {e})",
                j.attempts + 1,
                j.send_at.to_rfc3339()
            ),
            None => format!("pending, due {}", j.send_at.to_rfc3339()),
        },
        Status::Sent { at, report } => {
            format!("sent {} — {}", at.to_rfc3339(), report.replace('\n', " "))
        }
        Status::Failed { error } => format!("FAILED: {error}"),
        Status::Cancelled => "cancelled".into(),
    };
    format!(
        "{} · {} · \"{}\" → {}\n  {state}",
        j.id,
        j.account,
        j.subject,
        j.recipients.join(", ")
    )
}

async fn schedule(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: Args = args(v)?;
    let q = &app.queue;
    let need_id = || {
        a.id.as_deref()
            .ok_or_else(|| anyhow!("`id` is required for {}", a.action))
    };
    // Changing a job needs the same right as sending from its account.
    let may_send = |job: &Job| -> Result<()> {
        app.account(&job.account)?
            .cfg
            .require(crate::config::Permission::Send)
    };
    match a.action.as_str() {
        "list" => {
            let jobs: Vec<Job> = q
                .list()
                .await?
                .into_iter()
                .filter(|j| a.all || j.status == Status::Pending)
                .filter(|j| a.account.as_deref().is_none_or(|acc| acc == j.account))
                .collect();
            let text = if jobs.is_empty() {
                if a.all {
                    "The queue is empty.".to_string()
                } else {
                    "No pending scheduled mail.".to_string()
                }
            } else {
                jobs.iter().map(describe).collect::<Vec<_>>().join("\n")
            };
            Ok(ToolOutput::with_json(text, json!({"jobs": jobs})))
        }
        "cancel" => {
            let id = need_id()?;
            may_send(&q.get(id).await?)?;
            let j = q.cancel(id).await?;
            Ok(ToolOutput::text(format!(
                "Cancelled {} (\"{}\").",
                j.id, j.subject
            )))
        }
        "reschedule" | "send_now" => {
            let id = need_id()?;
            may_send(&q.get(id).await?)?;
            let at = if a.action == "send_now" {
                chrono::Utc::now()
            } else {
                parse_future(
                    a.send_at
                        .as_deref()
                        .ok_or_else(|| anyhow!("`send_at` is required for reschedule"))?,
                )?
            };
            let j = q.reschedule(id, at).await?;
            if a.action == "send_now" {
                let lines = q.run_due(&app).await?;
                let mine: Vec<&String> = lines.iter().filter(|l| l.starts_with(&j.id)).collect();
                let res = mine
                    .first()
                    .map(|s| s.as_str())
                    .unwrap_or("queued for immediate sending");
                let failed = res.contains("FAILED") || res.contains("retry at");
                let text = res.to_string();
                return Ok(if failed {
                    ToolOutput::error(text)
                } else {
                    ToolOutput::text(text)
                });
            }
            Ok(ToolOutput::text(format!(
                "Rescheduled {} to {}.",
                j.id,
                j.send_at.to_rfc3339()
            )))
        }
        other => bail!("unknown action '{other}' (list, cancel, reschedule, send_now)"),
    }
}
