//! Sending a built message plus the bookkeeping around it: Sent copy,
//! \Answered on the original, removing a sent draft. Shared by immediate
//! and scheduled sends.

use crate::app::AccountCtx;
use crate::config::Permission;
use crate::mail::MsgRef;
use crate::smtp::{SendFailure, SentCopy, file_sent_copy};
use anyhow::Result;
use serde::Serialize;
use std::fmt::Write as _;

/// What a message needs in order to be delivered later, independent of lettre.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub from: String,
    pub recipients: Vec<String>,
    pub raw: Vec<u8>,
}

impl Outgoing {
    pub fn from_message(msg: &lettre::Message) -> Outgoing {
        let env = msg.envelope();
        Outgoing {
            from: env.from().map(|a| a.to_string()).unwrap_or_default(),
            recipients: env.to().iter().map(|a| a.to_string()).collect(),
            raw: msg.formatted(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub sent_copy: SentCopy,
    pub notes: Vec<String>,
}

impl Report {
    pub fn describe(&self) -> String {
        let mut text = String::new();
        match &self.sent_copy {
            SentCopy::Saved { folder } => {
                let _ = write!(text, "Copy saved to {folder}.");
            }
            SentCopy::Skipped { reason } => {
                let _ = write!(text, "No Sent copy filed ({reason}).");
            }
            SentCopy::Failed { error } => {
                let _ = write!(
                    text,
                    "Warning: the message was sent but filing it in Sent failed: {error}"
                );
            }
        }
        for n in &self.notes {
            let _ = write!(text, "\nNote: {n}");
        }
        text
    }
}

/// Replace the Date header with the current time (scheduled mail is built early).
pub fn restamp_date(raw: &[u8]) -> Vec<u8> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(raw.len());
    let now = chrono::Utc::now().to_rfc2822();
    let mut pos = 0;
    while pos < end {
        let line_end = raw[pos..end]
            .windows(2)
            .position(|w| w == b"\r\n")
            .map(|i| pos + i)
            .unwrap_or(end);
        if raw[pos..line_end].len() >= 5 && raw[pos..pos + 5].eq_ignore_ascii_case(b"date:") {
            let mut out = Vec::with_capacity(raw.len());
            out.extend_from_slice(&raw[..pos]);
            out.extend_from_slice(format!("Date: {now}").as_bytes());
            out.extend_from_slice(&raw[line_end..]);
            return out;
        }
        pos = line_end + 2;
    }
    raw.to_vec()
}

/// Send, then do the follow-up steps. Only the SMTP step can fail the call;
/// later problems become notes.
pub async fn deliver(
    ctx: &AccountCtx,
    out: &Outgoing,
    answered: Option<&MsgRef>,
    delete_after: Option<&MsgRef>,
) -> Result<Report, SendFailure> {
    ctx.smtp
        .send_raw(&out.from, &out.recipients, &out.raw)
        .await?;
    let sent_copy = file_sent_copy(&ctx.imap, &out.raw).await;
    let mut notes = Vec::new();
    if let Some(r) = answered
        && ctx.cfg.may(Permission::Modify)
    {
        let res: Result<()> = async {
            let mut conn = ctx.imap.conn().await?;
            let sel = conn.select_ref(r).await?;
            conn.store(&sel, &[r.uid], "+FLAGS.SILENT (\\Answered)")
                .await
        }
        .await;
        if let Err(e) = res {
            notes.push(format!("could not mark the original as answered: {e:#}"));
        }
    }
    if let Some(r) = delete_after {
        // Only remove the draft once a copy is safe in Sent (or the provider files it).
        if matches!(sent_copy, SentCopy::Failed { .. }) {
            notes.push("draft kept because the Sent copy failed".into());
        } else if let Err(e) = async {
            let mut conn = ctx.imap.conn().await?;
            conn.select_ref(r).await?;
            conn.expunge_uids(&[r.uid]).await
        }
        .await
        {
            notes.push(format!("sent, but the draft could not be removed: {e:#}"));
        }
    }
    Ok(Report { sent_copy, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restamp() {
        let raw = b"From: a@b\r\nDate: Mon, 1 Jan 2001 00:00:00 +0000\r\nSubject: x\r\n\r\nDate: body stays\r\n";
        let out = String::from_utf8(restamp_date(raw)).unwrap();
        assert!(!out.contains("2001"));
        assert!(out.contains("\r\n\r\nDate: body stays"));
        assert!(out.starts_with("From: a@b\r\nDate: "));
        let none = b"From: a@b\r\n\r\nbody";
        assert_eq!(restamp_date(none), none.to_vec());
    }
}
