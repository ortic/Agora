//! Outgoing mail: message building (lettre), SMTP delivery, Sent-folder copy.

use crate::config::{Account, Auth, Security};
use crate::imap::{Imap, Role};
use crate::oauth::TokenSource;
use anyhow::{Context, Result, anyhow, bail};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type Transport = AsyncSmtpTransport<Tokio1Executor>;

/// A file or in-memory blob to attach.
#[derive(Debug, Clone)]
pub struct OutAttachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
    /// Content-ID for inline (cid:) use in HTML bodies.
    pub inline_id: Option<String>,
}

/// Everything needed to build one outgoing message.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub attachments: Vec<OutAttachment>,
    /// iCalendar payload as (METHOD, text), sent as a text/calendar alternative.
    pub calendar: Option<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum SentCopy {
    Saved { folder: String },
    Skipped { reason: String },
    Failed { error: String },
}

fn mailbox(s: &str, what: &str) -> Result<Mailbox> {
    s.trim()
        .parse::<Mailbox>()
        .map_err(|e| anyhow!("invalid {what} address '{s}': {e}"))
}

pub fn new_message_id(from: &str) -> String {
    let domain = from
        .rsplit('@')
        .next()
        .unwrap_or("localhost")
        .trim_end_matches('>');
    format!("<{}@{}>", uuid::Uuid::new_v4().simple(), domain)
}

/// Build the RFC 5322 message. Returns the message and its Message-ID.
/// `keep_bcc` keeps the Bcc header in the output (wanted for drafts, never for sending).
pub fn build(
    account: &Account,
    d: &Draft,
    message_id: Option<String>,
    keep_bcc: bool,
) -> Result<(lettre::Message, String)> {
    for (field, v) in [("subject", &d.subject)]
        .into_iter()
        .chain(d.in_reply_to.iter().map(|v| ("In-Reply-To", v)))
    {
        if v.contains(['\r', '\n']) {
            bail!("{field} must not contain line breaks");
        }
    }
    let from = match &account.display_name {
        Some(n) => Mailbox::new(
            Some(n.clone()),
            account.address.parse().context("account address")?,
        ),
        None => mailbox(&account.address, "account")?,
    };
    let id = message_id.unwrap_or_else(|| new_message_id(&account.address));
    let mut b = lettre::Message::builder()
        .from(from)
        .subject(d.subject.clone())
        .message_id(Some(id.clone()));
    for t in &d.to {
        b = b.to(mailbox(t, "to")?);
    }
    for t in &d.cc {
        b = b.cc(mailbox(t, "cc")?);
    }
    for t in &d.bcc {
        b = b.bcc(mailbox(t, "bcc")?);
    }
    if keep_bcc {
        b = b.keep_bcc();
    }
    if let Some(r) = &d.in_reply_to {
        b = b.in_reply_to(r.clone());
    }
    if !d.references.is_empty() {
        b = b.references(d.references.join(" "));
    }
    let alternative = d.html.is_some() || d.calendar.is_some();
    let body = if alternative {
        let mut alt = MultiPart::alternative().singlepart(SinglePart::plain(d.text.clone()));
        if let Some(html) = &d.html {
            alt = alt.singlepart(SinglePart::html(html.clone()));
        }
        if let Some((method, ics)) = &d.calendar {
            if !method.chars().all(|c| c.is_ascii_alphabetic()) {
                bail!("invalid calendar method");
            }
            let ct = ContentType::parse(&format!("text/calendar; method={method}; charset=utf-8"))
                .context("calendar content type")?;
            alt = alt.singlepart(SinglePart::builder().header(ct).body(ics.clone()));
        }
        alt
    } else {
        MultiPart::mixed().singlepart(SinglePart::plain(d.text.clone()))
    };
    let (inline, regular): (Vec<_>, Vec<_>) = d
        .attachments
        .iter()
        .partition(|a| a.inline_id.is_some() && d.html.is_some());
    let part = |a: &OutAttachment| -> Result<SinglePart> {
        let ct = ContentType::parse(&a.content_type)
            .unwrap_or(ContentType::parse("application/octet-stream").expect("ct"));
        Ok(match &a.inline_id {
            Some(cid) if d.html.is_some() => {
                Attachment::new_inline_with_name(cid.clone(), a.filename.clone())
                    .body(a.data.clone(), ct)
            }
            _ => Attachment::new(a.filename.clone()).body(a.data.clone(), ct),
        })
    };
    let msg = if d.attachments.is_empty() {
        if alternative {
            b.multipart(body)?
        } else {
            b.singlepart(SinglePart::plain(d.text.clone()))?
        }
    } else {
        let mut content = body;
        if !inline.is_empty() {
            let mut related = MultiPart::related().multipart(content);
            for a in inline {
                related = related.singlepart(part(a)?);
            }
            content = related;
        }
        let mut mixed = MultiPart::mixed().multipart(content);
        for a in regular {
            mixed = mixed.singlepart(part(a)?);
        }
        b.multipart(mixed)?
    };
    Ok((msg, id))
}

/// Sliding one-minute window per account.
pub struct RateLimiter {
    per_minute: usize,
    sent: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
    pub fn new(per_minute: u32) -> Self {
        RateLimiter {
            per_minute: per_minute.max(1) as usize,
            sent: Mutex::new(VecDeque::new()),
        }
    }
    pub fn check(&self) -> Result<()> {
        let mut q = self.sent.lock().unwrap();
        let now = Instant::now();
        while q
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
        {
            q.pop_front();
        }
        if q.len() >= self.per_minute {
            let wait = 60 - now.duration_since(*q.front().expect("non-empty")).as_secs();
            bail!(
                "send rate limit reached ({} per minute); try again in {wait}s",
                self.per_minute
            );
        }
        q.push_back(now);
        Ok(())
    }
}

pub struct Smtp {
    account: Arc<Account>,
    tokens: Option<Arc<TokenSource>>,
    transport: tokio::sync::Mutex<Option<(Transport, Instant)>>,
    pub limiter: RateLimiter,
}

impl Smtp {
    pub fn new(account: Arc<Account>, tokens: Option<Arc<TokenSource>>, per_minute: u32) -> Self {
        Smtp {
            account,
            tokens,
            transport: tokio::sync::Mutex::new(None),
            limiter: RateLimiter::new(per_minute),
        }
    }

    async fn transport(&self) -> Result<Transport> {
        let mut slot = self.transport.lock().await;
        // OAuth tokens expire, so rebuild an OAuth transport every 30 minutes.
        if let Some((t, at)) = slot.as_ref()
            && (self.tokens.is_none() || at.elapsed() < Duration::from_secs(1800))
        {
            return Ok(t.clone());
        }
        let a = &self.account;
        let host = a.smtp.host.clone();
        let params = TlsParameters::builder(host.clone())
            .dangerous_accept_invalid_certs(a.smtp.insecure_skip_verify)
            .dangerous_accept_invalid_hostnames(a.smtp.insecure_skip_verify)
            .build_rustls()
            .context("SMTP TLS setup")?;
        let tls = match a.smtp.security {
            Security::Tls => Tls::Wrapper(params),
            Security::Starttls => Tls::Required(params),
            Security::Plain => Tls::None,
        };
        let user = a.username().to_string();
        let (creds, mech) = match &a.auth {
            Auth::Password { secret, .. } => (
                Credentials::new(user, crate::config::resolve_secret(secret).await?),
                vec![Mechanism::Plain, Mechanism::Login],
            ),
            Auth::Oauth2 { .. } => {
                let tok = self
                    .tokens
                    .as_ref()
                    .expect("token source")
                    .access_token()
                    .await?;
                (Credentials::new(user, tok), vec![Mechanism::Xoauth2])
            }
        };
        let t = Transport::builder_dangerous(host)
            .port(a.smtp_port())
            .tls(tls)
            .credentials(creds)
            .authentication(mech)
            .timeout(Some(Duration::from_secs(60)))
            .build();
        *slot = Some((t.clone(), Instant::now()));
        Ok(t)
    }

    /// Verify connectivity and authentication.
    pub async fn check(&self) -> Result<()> {
        let ok = self
            .transport()
            .await?
            .test_connection()
            .await
            .map_err(|e| anyhow!("SMTP connection test: {}", smtp_error(&e)))?;
        if !ok {
            bail!("SMTP server did not accept the connection");
        }
        Ok(())
    }

    /// Send pre-built RFC 5322 bytes to explicit envelope addresses.
    pub async fn send_raw(
        &self,
        from: &str,
        recipients: &[String],
        raw: &[u8],
    ) -> Result<(), SendFailure> {
        let temp = |message: String| SendFailure {
            permanent: false,
            message,
        };
        self.limiter.check().map_err(|e| temp(e.to_string()))?;
        let parse = |s: &str| {
            s.parse::<lettre::Address>().map_err(|e| SendFailure {
                permanent: true,
                message: format!("bad address {s}: {e}"),
            })
        };
        let to = recipients
            .iter()
            .map(|r| parse(r))
            .collect::<Result<Vec<_>, _>>()?;
        let env =
            lettre::address::Envelope::new(Some(parse(from)?), to).map_err(|e| SendFailure {
                permanent: true,
                message: format!("envelope: {e}"),
            })?;
        let t = self.transport().await.map_err(|e| temp(format!("{e:#}")))?;
        if let Err(e) = t.send_raw(&env, raw).await {
            // Drop the cached transport so the next attempt reconnects/re-auths.
            *self.transport.lock().await = None;
            return Err(SendFailure {
                permanent: e.is_permanent(),
                message: format!("SMTP delivery failed: {}", smtp_error(&e)),
            });
        }
        Ok(())
    }
}

/// A send error, classified so the queue knows whether retrying can help.
#[derive(Debug)]
pub struct SendFailure {
    pub permanent: bool,
    pub message: String,
}

impl std::fmt::Display for SendFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SendFailure {}

/// lettre nests the same cause several times in Display; keep the innermost.
fn smtp_error(e: &lettre::transport::smtp::Error) -> String {
    let mut src: &dyn std::error::Error = e;
    while let Some(next) = src.source() {
        src = next;
    }
    let inner = src.to_string();
    let outer = e.to_string();
    if outer.len() < 200 || inner.is_empty() {
        outer
    } else {
        inner
    }
}

/// Whether to file a copy in Sent: explicit account setting wins; otherwise
/// skip providers known to file sent mail themselves.
pub fn wants_sent_copy(account: &Account, imap_caps: &[String]) -> Option<String> {
    if let Some(b) = account.save_sent {
        return (!b).then(|| "disabled by save_sent = false".to_string());
    }
    if imap_caps
        .iter()
        .any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"))
    {
        return Some("Gmail files sent mail itself".into());
    }
    let h = account.smtp.host.to_ascii_lowercase();
    if h.ends_with("office365.com") || h.ends_with("outlook.com") || h.ends_with("hotmail.com") {
        return Some("Outlook files sent mail itself".into());
    }
    None
}

pub async fn file_sent_copy(imap: &Imap, raw: &[u8]) -> SentCopy {
    let res: Result<SentCopy> = async {
        let mut conn = imap.conn().await?;
        if let Some(reason) = wants_sent_copy(&imap.account, conn.capabilities()) {
            return Ok(SentCopy::Skipped { reason });
        }
        let folder = conn.ensure_folder(Role::Sent, "Sent").await?;
        conn.append(&folder, "\\Seen", raw).await?;
        Ok(SentCopy::Saved { folder })
    }
    .await;
    res.unwrap_or_else(|e| SentCopy::Failed {
        error: format!("{e:#}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Account {
        crate::config::Config::parse(crate::config::EXAMPLE)
            .unwrap()
            .accounts
            .remove(0)
    }

    #[test]
    fn builds_plain_and_html() {
        let a = account();
        let d = Draft {
            to: vec!["Bob <bob@example.org>".into()],
            bcc: vec!["x@example.org".into()],
            subject: "Grüße".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let (m, id) = build(&a, &d, None, false).unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains(&format!("Message-ID: {id}")));
        assert!(raw.contains("To: Bob <bob@example.org>"));
        assert!(
            !raw.contains("x@example.org"),
            "Bcc must not appear in the message"
        );
        assert_eq!(m.envelope().to().len(), 2);
        let html = Draft {
            html: Some("<p>hi</p>".into()),
            ..d.clone()
        };
        let raw = String::from_utf8(build(&a, &html, None, false).unwrap().0.formatted()).unwrap();
        assert!(raw.contains("multipart/alternative"));
    }

    #[test]
    fn rejects_header_injection_and_bad_addresses() {
        let a = account();
        let d = Draft {
            to: vec!["bob@example.org".into()],
            subject: "a\r\nBcc: evil@x".into(),
            ..Default::default()
        };
        assert!(build(&a, &d, None, false).is_err());
        let d = Draft {
            to: vec!["not an address".into()],
            ..Default::default()
        };
        assert!(build(&a, &d, None, false).is_err());
    }

    #[test]
    fn attachments_and_inline() {
        let a = account();
        let att = |cid: Option<&str>| OutAttachment {
            filename: "a.png".into(),
            content_type: "image/png".into(),
            data: vec![1, 2, 3],
            inline_id: cid.map(String::from),
        };
        let d = Draft {
            to: vec!["b@example.org".into()],
            text: "t".into(),
            html: Some("<img src=cid:logo>".into()),
            attachments: vec![att(Some("logo")), att(None)],
            ..Default::default()
        };
        let raw = String::from_utf8(build(&a, &d, None, false).unwrap().0.formatted()).unwrap();
        assert!(raw.contains("multipart/related") && raw.contains("multipart/mixed"));
        assert!(raw.contains("Content-ID: <logo>"));
    }

    #[test]
    fn rate_limit() {
        let r = RateLimiter::new(2);
        assert!(r.check().is_ok() && r.check().is_ok());
        assert!(r.check().is_err());
    }

    #[test]
    fn sent_copy_policy() {
        let mut a = account();
        assert!(wants_sent_copy(&a, &[]).is_none());
        assert!(wants_sent_copy(&a, &["X-GM-EXT-1".into()]).is_some());
        a.save_sent = Some(true);
        assert!(wants_sent_copy(&a, &["X-GM-EXT-1".into()]).is_none());
    }
}
