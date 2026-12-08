//! Scheduled sending. Each job is two files in `<state>/queue`: `<id>.json`
//! (metadata) and `<id>.eml` (the built message). Whoever renames the .eml
//! away first owns the job, so several server processes (one per MCP
//! client) and `rust-mailcp queue run` can share a queue without sending
//! anything twice.

use crate::app::App;
use crate::config::Permission;
use crate::delivery::{Outgoing, deliver, restamp_date};
use crate::mail::MsgRef;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Notify;

const MAX_ATTEMPTS: u32 = 5;
/// A claim older than this belongs to a process that died mid-send.
const STALE_CLAIM: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Finished jobs are kept this long for the record, then pruned.
const KEEP_DONE_DAYS: i64 = 14;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Status {
    Pending,
    Sent { at: DateTime<Utc>, report: String },
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub account: String,
    pub subject: String,
    pub message_id: String,
    pub from: String,
    pub recipients: Vec<String>,
    pub created: DateTime<Utc>,
    pub send_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_after: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub status: Status,
}

pub struct Queue {
    dir: PathBuf,
    pub wake: Notify,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

async fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp~");
    tokio::fs::write(&tmp, data)
        .await
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
    }
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

/// Delay before the next try after `attempts` failures.
fn backoff(attempts: u32) -> Duration {
    Duration::minutes(match attempts {
        0 | 1 => 1,
        2 => 5,
        3 => 15,
        _ => 60,
    })
}

impl Queue {
    pub fn new(dir: PathBuf) -> Queue {
        Queue {
            dir,
            wake: Notify::new(),
        }
    }

    fn json(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
    fn eml(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.eml"))
    }
    fn claimed(&self, id: &str, why: &str) -> PathBuf {
        self.dir.join(format!("{id}.eml.{why}"))
    }

    async fn ensure_dir(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .with_context(|| format!("cannot create {}", self.dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700)).await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue(
        &self,
        account: &str,
        subject: &str,
        message_id: &str,
        send_at: DateTime<Utc>,
        out: &Outgoing,
        answered: Option<&MsgRef>,
        delete_after: Option<&MsgRef>,
    ) -> Result<Job> {
        self.ensure_dir().await?;
        let id = format!(
            "{}-{}",
            send_at.format("%Y%m%d%H%M"),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let job = Job {
            id: id.clone(),
            account: account.into(),
            subject: subject.into(),
            message_id: message_id.into(),
            from: out.from.clone(),
            recipients: out.recipients.clone(),
            created: Utc::now(),
            send_at,
            answered: answered.map(|r| r.to_string()),
            delete_after: delete_after.map(|r| r.to_string()),
            attempts: 0,
            last_error: None,
            status: Status::Pending,
        };
        // Message first: a job file without a message would look claimed.
        write_private(&self.eml(&id), &out.raw).await?;
        self.save(&job).await?;
        self.wake.notify_waiters();
        Ok(job)
    }

    async fn save(&self, job: &Job) -> Result<()> {
        write_private(&self.json(&job.id), &serde_json::to_vec_pretty(job)?).await
    }

    pub async fn get(&self, id: &str) -> Result<Job> {
        if !valid_id(id) {
            bail!("invalid job id '{id}'");
        }
        let data = tokio::fs::read(self.json(id))
            .await
            .map_err(|_| anyhow!("no scheduled job '{id}'"))?;
        serde_json::from_slice(&data).with_context(|| format!("corrupt job file {id}.json"))
    }

    /// All jobs, soonest first.
    pub async fn list(&self) -> Result<Vec<Job>> {
        let mut jobs = Vec::new();
        let mut rd = match tokio::fs::read_dir(&self.dir).await {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(jobs),
            Err(e) => return Err(e.into()),
        };
        while let Some(entry) = rd.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json")
                && valid_id(id)
            {
                match self.get(id).await {
                    Ok(j) => jobs.push(j),
                    Err(e) => tracing::warn!("skipping queue entry {name}: {e:#}"),
                }
            }
        }
        jobs.sort_by_key(|j| j.send_at);
        Ok(jobs)
    }

    /// Take exclusive ownership of a pending job's message by renaming it.
    async fn claim(&self, id: &str, why: &str) -> Result<PathBuf> {
        let to = self.claimed(id, why);
        match tokio::fs::rename(self.eml(id), &to).await {
            Ok(()) => Ok(to),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                bail!("job '{id}' is being sent right now or is no longer pending")
            }
            Err(e) => Err(e.into()),
        }
    }

    async fn release(&self, id: &str, claimed: &Path) -> Result<()> {
        tokio::fs::rename(claimed, self.eml(id)).await?;
        Ok(())
    }

    pub async fn cancel(&self, id: &str) -> Result<Job> {
        let mut job = self.get(id).await?;
        if job.status != Status::Pending {
            bail!("job '{id}' is not pending");
        }
        let claimed = self.claim(id, "edit").await?;
        job.status = Status::Cancelled;
        self.save(&job).await?;
        tokio::fs::remove_file(claimed).await?;
        Ok(job)
    }

    pub async fn reschedule(&self, id: &str, at: DateTime<Utc>) -> Result<Job> {
        let claimed = self.claim(id, "edit").await?;
        let res = async {
            let mut job = self.get(id).await?;
            if job.status != Status::Pending {
                bail!("job '{id}' is not pending");
            }
            job.send_at = at;
            self.save(&job).await?;
            Ok(job)
        }
        .await;
        self.release(id, &claimed).await?;
        self.wake.notify_waiters();
        res
    }

    /// Send every due job once. Returns one line per job handled.
    pub async fn run_due(&self, app: &App) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        let now = Utc::now();
        for job in self.list().await? {
            match &job.status {
                Status::Pending if job.send_at <= now => {
                    if let Some(line) = self.send_one(app, job).await? {
                        lines.push(line);
                    }
                }
                Status::Pending => {}
                _ => self.prune(&job).await,
            }
        }
        Ok(lines)
    }

    async fn prune(&self, job: &Job) {
        let done_at = match &job.status {
            Status::Sent { at, .. } => *at,
            _ => job.send_at.max(job.created),
        };
        if Utc::now() - done_at > Duration::days(KEEP_DONE_DAYS) {
            let _ = tokio::fs::remove_file(self.json(&job.id)).await;
        }
    }

    async fn send_one(&self, app: &App, job: Job) -> Result<Option<String>> {
        let id = job.id.clone();
        let claimed = match self.claim(&id, "sending").await {
            Ok(p) => p,
            Err(_) => return self.check_stale(job).await,
        };
        // Re-read: it may have been cancelled/rescheduled between list and claim.
        let mut job = self.get(&id).await?;
        if job.status != Status::Pending || job.send_at > Utc::now() {
            self.release(&id, &claimed).await?;
            return Ok(None);
        }
        let fail = |job: &mut Job, error: String| job.status = Status::Failed { error };
        let ctx = match app.account(&job.account) {
            Ok(ctx) if ctx.cfg.may(Permission::Send) => Some(ctx),
            Ok(_) => {
                let msg = format!("account '{}' no longer allows sending", job.account);
                fail(&mut job, msg);
                None
            }
            Err(e) => {
                fail(&mut job, format!("{e:#}"));
                None
            }
        };
        let Some(ctx) = ctx else {
            self.save(&job).await?;
            tokio::fs::remove_file(&claimed).await?;
            return Ok(Some(format!("{id}: FAILED: {:?}", job.status)));
        };
        let raw = restamp_date(&tokio::fs::read(&claimed).await?);
        let out = Outgoing {
            from: job.from.clone(),
            recipients: job.recipients.clone(),
            raw,
        };
        let answered: Option<MsgRef> = job.answered.as_deref().and_then(|r| r.parse().ok());
        let delete_after: Option<MsgRef> = job.delete_after.as_deref().and_then(|r| r.parse().ok());
        job.attempts += 1;
        match deliver(ctx, &out, answered.as_ref(), delete_after.as_ref()).await {
            Ok(report) => {
                job.status = Status::Sent {
                    at: Utc::now(),
                    report: report.describe(),
                };
                job.last_error = None;
                self.save(&job).await?;
                tokio::fs::remove_file(&claimed).await?;
                tracing::info!("scheduled job {id} sent");
                Ok(Some(format!("{id}: sent \"{}\"", job.subject)))
            }
            Err(e) if e.permanent || job.attempts >= MAX_ATTEMPTS => {
                job.status = Status::Failed {
                    error: e.message.clone(),
                };
                job.last_error = Some(e.message);
                self.save(&job).await?;
                tokio::fs::remove_file(&claimed).await?;
                tracing::warn!("scheduled job {id} failed for good");
                Ok(Some(format!(
                    "{id}: FAILED: {}",
                    job.last_error.as_deref().unwrap_or("")
                )))
            }
            Err(e) => {
                job.send_at = Utc::now() + backoff(job.attempts);
                job.last_error = Some(e.message);
                self.save(&job).await?;
                self.release(&id, &claimed).await?;
                tracing::warn!("scheduled job {id} will be retried at {}", job.send_at);
                Ok(Some(format!(
                    "{id}: retry at {} ({})",
                    job.send_at.to_rfc3339(),
                    job.last_error.as_deref().unwrap_or("")
                )))
            }
        }
    }

    /// A pending job whose message is missing: either someone is sending it
    /// right now, or a process died while doing so.
    async fn check_stale(&self, mut job: Job) -> Result<Option<String>> {
        let sending = self.claimed(&job.id, "sending");
        let age = tokio::fs::metadata(&sending)
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok());
        let edit_age = tokio::fs::metadata(self.claimed(&job.id, "edit"))
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok());
        match (age, edit_age) {
            (Some(a), _) if a > STALE_CLAIM => {
                // Never resend blindly: it may have gone out before the crash.
                job.status = Status::Failed {
                    error: "interrupted while sending; check the Sent folder before scheduling it again".into(),
                };
                self.save(&job).await?;
                let _ = tokio::fs::rename(
                    &sending,
                    self.dir.join(format!("{}.eml.interrupted", job.id)),
                )
                .await;
                Ok(Some(format!("{}: interrupted send marked failed", job.id)))
            }
            (Some(_), _) => Ok(None),
            (None, Some(a)) if a > STALE_CLAIM => {
                let _ = tokio::fs::rename(self.claimed(&job.id, "edit"), self.eml(&job.id)).await;
                Ok(None)
            }
            (None, Some(_)) => Ok(None),
            (None, None) => {
                job.status = Status::Failed {
                    error: "message file missing".into(),
                };
                self.save(&job).await?;
                Ok(Some(format!("{}: message file missing", job.id)))
            }
        }
    }

    /// Next time a pending job is due.
    pub async fn next_due(&self) -> Option<DateTime<Utc>> {
        self.list()
            .await
            .ok()?
            .iter()
            .filter(|j| j.status == Status::Pending)
            .map(|j| j.send_at)
            .min()
    }
}

/// Background loop for `serve`: sleeps until the next due job (at most a
/// minute, so other processes' jobs are noticed) or until woken.
pub async fn worker(app: Arc<App>) {
    loop {
        match app.queue.run_due(&app).await {
            Ok(lines) => lines.iter().for_each(|l| tracing::info!("queue: {l}")),
            Err(e) => tracing::warn!("queue: {e:#}"),
        }
        let wait = match app.queue.next_due().await {
            Some(at) => (at - Utc::now())
                .to_std()
                .unwrap_or_default()
                .min(std::time::Duration::from_secs(60)),
            None => std::time::Duration::from_secs(60),
        };
        tokio::select! {
            _ = tokio::time::sleep(wait.max(std::time::Duration::from_millis(200))) => {}
            _ = app.queue.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out() -> Outgoing {
        Outgoing {
            from: "a@x.org".into(),
            recipients: vec!["b@x.org".into()],
            raw: b"Subject: t\r\n\r\nhi".to_vec(),
        }
    }

    #[tokio::test]
    async fn lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let q = Queue::new(dir.path().join("queue"));
        assert!(q.list().await.unwrap().is_empty());
        let at = Utc::now() + Duration::hours(1);
        let j = q
            .enqueue("acc", "t", "<1@x>", at, &out(), None, None)
            .await
            .unwrap();
        assert_eq!(q.list().await.unwrap().len(), 1);
        assert_eq!(q.next_due().await, Some(at));
        let later = at + Duration::hours(1);
        assert_eq!(q.reschedule(&j.id, later).await.unwrap().send_at, later);
        assert!(q.eml(&j.id).exists(), "reschedule must release the claim");
        // A concurrent sender holds the claim: edits are refused.
        let c = q.claim(&j.id, "sending").await.unwrap();
        assert!(q.cancel(&j.id).await.is_err());
        q.release(&j.id, &c).await.unwrap();
        let j = q.cancel(&j.id).await.unwrap();
        assert_eq!(j.status, Status::Cancelled);
        assert!(!q.eml(&j.id).exists());
        assert!(q.cancel(&j.id).await.is_err());
        assert!(q.get("../etc").await.is_err());
    }

    #[test]
    fn backoff_grows() {
        assert!(backoff(1) < backoff(2) && backoff(2) < backoff(3) && backoff(3) < backoff(4));
        assert_eq!(backoff(9), backoff(4));
    }
}
