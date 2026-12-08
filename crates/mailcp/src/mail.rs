//! Message model exposed to tools, built from raw RFC 5322 bytes via mail-parser.

use chrono::{DateTime, Utc};
use mail_parser::{AddressList, Headers, MessageParser, MessagePart};
use serde::Serialize;
use std::fmt;
use std::str::FromStr;

/// Stable reference to one message: `account:folder:uidvalidity:uid`.
/// The folder may itself contain ':' — it is everything between the account
/// (no ':' allowed) and the two trailing numbers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MsgRef {
    pub account: String,
    pub folder: String,
    pub uidvalidity: u32,
    pub uid: u32,
}

impl fmt::Display for MsgRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}:{}",
            self.account, self.folder, self.uidvalidity, self.uid
        )
    }
}

impl FromStr for MsgRef {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> anyhow::Result<Self> {
        let bad = || {
            anyhow::anyhow!("invalid message ref '{s}' (expected account:folder:uidvalidity:uid)")
        };
        let (account, rest) = s.split_once(':').ok_or_else(bad)?;
        let mut tail = rest.rsplitn(3, ':');
        let uid = tail.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        let uidvalidity = tail.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        let folder = tail.next().filter(|f| !f.is_empty()).ok_or_else(bad)?;
        if account.is_empty() {
            return Err(bad());
        }
        Ok(MsgRef {
            account: account.into(),
            folder: folder.into(),
            uidvalidity,
            uid,
        })
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Addr {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub email: String,
}

impl fmt::Display for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(n) => write!(f, "{n} <{}>", self.email),
            None => f.write_str(&self.email),
        }
    }
}

fn addrs(list: Option<AddressList<'_>>) -> Vec<Addr> {
    let Some(list) = list else { return vec![] };
    list.mailboxes()
        .filter_map(|m| {
            let email = m.address()?.trim().to_string();
            if email.is_empty() {
                return None;
            }
            let name = m
                .name()
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != email)
                .map(String::from);
            Some(Addr { name, email })
        })
        .collect()
}

/// Flags reported for a message, normalised to plain words.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize, PartialEq)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
    /// Non-system keywords (IMAP keywords, labels).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl Flags {
    pub fn from_imap<'a>(flags: impl Iterator<Item = async_imap::types::Flag<'a>>) -> Self {
        use async_imap::types::Flag;
        let mut out = Flags::default();
        for f in flags {
            match f {
                Flag::Seen => out.seen = true,
                Flag::Flagged => out.flagged = true,
                Flag::Answered => out.answered = true,
                Flag::Draft => out.draft = true,
                Flag::Custom(c)
                    if !c.starts_with('\\') && !c.starts_with('$') || is_user_dollar(&c) =>
                {
                    out.tags.push(c.to_string())
                }
                _ => {}
            }
        }
        out
    }
}

/// `$Label1`-style keywords some clients use for user tags; other `$` keywords
/// (`$Forwarded`, `$Junk`, `$MDNSent`, …) are client bookkeeping and hidden.
fn is_user_dollar(k: &str) -> bool {
    k.starts_with("$label") || k.starts_with("$Label")
}

/// What kind of sender this looks like, from list/automation headers.
#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Person,
    List,
    Automated,
}

fn origin(h: &Headers<'_>) -> Origin {
    let text = |name: &str| {
        h.value(name)
            .and_then(|v| v.as_text().map(|s| s.to_ascii_lowercase()))
    };
    if h.contains("List-Id")
        || h.contains("List-Unsubscribe")
        || text("Precedence").as_deref() == Some("list")
    {
        return Origin::List;
    }
    let auto = text("Auto-Submitted").is_some_and(|v| v != "no");
    let bulk = matches!(text("Precedence").as_deref(), Some("bulk" | "junk"));
    if auto || bulk || h.contains("X-Autoreply") || h.contains("X-Autorespond") {
        return Origin::Automated;
    }
    Origin::Person
}

/// Extract an http(s) unsubscribe link from List-Unsubscribe, if offered.
fn unsubscribe(h: &Headers<'_>) -> Option<String> {
    let raw = h.get("List-Unsubscribe")?;
    let raw = String::from_utf8_lossy(raw.raw_value()).to_string();
    let mut fallback = None;
    for item in raw.split(',') {
        let item = item
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim();
        if item.starts_with("https://") || item.starts_with("http://") {
            return Some(item.to_string());
        }
        if item.starts_with("mailto:") && fallback.is_none() {
            fallback = Some(item.to_string());
        }
    }
    fallback
}

fn header_date(h: &Headers<'_>) -> Option<DateTime<Utc>> {
    h.date()
        .filter(|d| d.is_valid())
        .and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0))
}

pub fn rfc3339(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// One row of a listing.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Addr>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<Addr>,
    pub subject: String,
    pub flags: Flags,
    pub size: u32,
    pub attachments: bool,
    pub origin: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(skip)]
    pub sort_key: i64,
}

impl Summary {
    /// Build from a header block (and optionally the first bytes of the
    /// message for a snippet).
    pub fn from_headers(
        reference: &MsgRef,
        raw: &[u8],
        flags: Flags,
        size: u32,
        internal_date: Option<DateTime<Utc>>,
        snippet_source: Option<&[u8]>,
    ) -> Summary {
        let parser = MessageParser::new();
        let msg = parser.parse_headers(raw);
        let (date, from, to, subject, attachments, origin) = match &msg {
            Some(m) => {
                let h = m.root().headers();
                let ct = h.value("Content-Type").and_then(|v| v.as_content_type());
                let attachments = ct.is_some_and(|c| {
                    let t = c.ctype().to_ascii_lowercase();
                    let s = c.subtype().unwrap_or("").to_ascii_lowercase();
                    (t == "multipart" && (s == "mixed" || s == "report")) || t == "application"
                });
                (
                    header_date(&h),
                    addrs(h.from()).into_iter().next(),
                    addrs(h.to()),
                    h.subject().unwrap_or("").trim().to_string(),
                    attachments,
                    origin(&h),
                )
            }
            None => (None, None, vec![], String::new(), false, Origin::Person),
        };
        let date = date.or(internal_date);
        let snippet = snippet_source.and_then(snippet);
        Summary {
            reference: reference.to_string(),
            sort_key: date.map(|d| d.timestamp()).unwrap_or(0),
            date: date.map(rfc3339),
            from,
            to,
            subject,
            flags,
            size,
            attachments,
            origin,
            snippet,
        }
    }
}

pub const SNIPPET_CHARS: usize = 180;

/// A short one-line preview from a (possibly truncated) message prefix.
pub fn snippet(raw: &[u8]) -> Option<String> {
    let msg = MessageParser::new().parse(raw)?;
    let root = msg.root();
    let text = if let Some(p) = root
        .text_body()
        .find(|p| p.is_content_type("text", "plain"))
    {
        p.text()?.into_owned()
    } else {
        let p = root.html_body().next()?;
        mail_parser::html_to_text(&p.text()?)
    };
    let text = strip_quotes_and_signature(&text);
    let mut out = String::new();
    for word in text.split_whitespace() {
        if out.chars().count() + word.chars().count() + 1 > SNIPPET_CHARS {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    // A prefix cut mid-multibyte or mid-entity can leave junk at the end.
    let out = out.trim_end_matches('\u{FFFD}').trim().to_string();
    (!out.is_empty()).then_some(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentInfo {
    /// Index used to fetch it with the `attachment` tool.
    pub part: u32,
    pub filename: String,
    pub mime: String,
    pub size: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Addr>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<Addr>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<Addr>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reply_to: Vec<Addr>,
    pub subject: String,
    pub flags: Flags,
    pub origin: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsubscribe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    /// Plain-text body (HTML rendered to text when there is no plain part).
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// iCalendar texts in a message (inline text/calendar or .ics attachments),
/// without duplicates (Outlook sends the same invite twice).
pub fn calendar_parts(raw: &[u8]) -> Vec<String> {
    let Some(parsed) = mail_parser::MessageParser::new().parse(raw) else {
        return vec![];
    };
    let mut out: Vec<String> = Vec::new();
    for p in parsed.parts() {
        if p.is_multipart() {
            continue;
        }
        let mime = mime_of(&p);
        let named_ics = part_filename(&p).is_some_and(|f| f.to_ascii_lowercase().ends_with(".ics"));
        if mime == "text/calendar" || mime == "application/ics" || named_ics {
            let text = match p.text() {
                Some(t) => t.into_owned(),
                None => String::from_utf8_lossy(&p.decoded()).into_owned(),
            };
            if text.contains("BEGIN:VCALENDAR") && !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
}

fn part_filename(p: &MessagePart<'_>) -> Option<String> {
    p.attachment_name()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn mime_of(p: &MessagePart<'_>) -> String {
    p.content_type()
        .map(|c| match c.subtype() {
            Some(s) => format!("{}/{}", c.ctype(), s).to_ascii_lowercase(),
            None => c.ctype().to_ascii_lowercase(),
        })
        .unwrap_or_else(|| "text/plain".into())
}

impl Message {
    pub fn parse(reference: &MsgRef, raw: &[u8], flags: Flags) -> anyhow::Result<Message> {
        let parsed = MessageParser::new()
            .parse(raw)
            .ok_or_else(|| anyhow::anyhow!("message could not be parsed"))?;
        let root = parsed.root();
        let h = root.headers();
        let mut notes = Vec::new();

        let plain: Vec<String> = root
            .text_body()
            .filter(|p| p.is_content_type("text", "plain") || p.content_type().is_none())
            .filter_map(|p| p.text().map(|t| unflow(&t, &p)))
            .collect();
        // html_body() falls back to text parts (RFC 8621); only real HTML counts here.
        let html: Vec<String> = root
            .html_body()
            .filter(|p| p.is_content_type("text", "html"))
            .filter_map(|p| p.text().map(|t| t.into_owned()))
            .collect();
        let html = (!html.is_empty()).then(|| html.join("\n<hr>\n"));
        let plain_text = plain.join("\n\n");
        let text = match &html {
            // Some senders put a "view in browser" stub in the plain part.
            Some(h) if plain_text.trim().len() < 40 && h.len() > 200 => {
                mail_parser::html_to_text(h)
            }
            Some(h) if plain_text.trim().is_empty() => mail_parser::html_to_text(h),
            _ => plain_text,
        };

        let encrypted = root.is_content_type("multipart", "encrypted")
            || root.is_content_type("application", "pkcs7-mime");
        if encrypted {
            notes.push("message is encrypted (PGP/S-MIME); body not decrypted".into());
        }

        let mut attachments = Vec::new();
        for p in parsed.parts() {
            let is_body = p.in_text_body() || p.in_html_body();
            if p.is_multipart() || (is_body && !p.is_attachment()) || p.parent().is_none() {
                continue;
            }
            let mime = mime_of(&p);
            let filename = part_filename(&p).or_else(|| {
                // Unnamed non-text parts (images, calendars, nested mail) are still attachments.
                (!mime.starts_with("text/plain") && !mime.starts_with("text/html"))
                    .then(|| format!("part-{}.{}", p.id(), ext_for(&mime)))
            });
            let Some(filename) = filename else { continue };
            attachments.push(AttachmentInfo {
                part: p.id(),
                filename,
                size: p.decoded_len(),
                inline: p.is_inline() && p.content_id().is_some(),
                content_id: p
                    .content_id()
                    .map(|c| c.trim_matches(['<', '>']).to_string()),
                mime,
            });
        }
        if let Some(status) = parsed
            .parts()
            .find(|p| p.is_content_type("message", "delivery-status"))
            .and_then(|p| p.text().map(|t| t.into_owned()))
        {
            notes.push(format!("delivery status report:\n{}", status.trim()));
        }

        Ok(Message {
            reference: reference.to_string(),
            date: header_date(&h).map(rfc3339),
            from: addrs(h.from()).into_iter().next(),
            to: addrs(h.to()),
            cc: addrs(h.cc()),
            reply_to: addrs(h.reply_to()),
            subject: h.subject().unwrap_or("").trim().to_string(),
            flags,
            origin: origin(&h),
            unsubscribe: unsubscribe(&h),
            message_id: h.message_id().map(|m| format!("<{m}>")),
            in_reply_to: h
                .in_reply_to()
                .and_then(|l| l.first().map(|m| format!("<{m}>"))),
            references: h
                .references()
                .map(|l| l.iter().map(|m| format!("<{m}>")).collect())
                .unwrap_or_default(),
            text,
            html,
            attachments,
            notes,
        })
    }
}

fn ext_for(mime: &str) -> &'static str {
    match mime {
        "text/calendar" | "application/ics" => "ics",
        "message/rfc822" => "eml",
        "message/delivery-status" => "txt",
        _ => mime_guess::get_mime_extensions_str(mime)
            .and_then(|e| e.first().copied())
            .unwrap_or("bin"),
    }
}

/// Undo RFC 3676 format=flowed soft line breaks.
fn unflow(text: &str, part: &MessagePart<'_>) -> String {
    let ct = part.content_type();
    let flowed = ct
        .as_ref()
        .and_then(|c| c.attribute("format"))
        .is_some_and(|f| f.eq_ignore_ascii_case("flowed"));
    if !flowed {
        return text.to_string();
    }
    let delsp = ct
        .as_ref()
        .and_then(|c| c.attribute("delsp"))
        .is_some_and(|f| f.eq_ignore_ascii_case("yes"));
    let mut out = String::with_capacity(text.len());
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        // Space-stuffing: a leading space was added by the sender.
        let line = line.strip_prefix(' ').unwrap_or(line);
        if line.ends_with(' ') && line != "-- " {
            out.push_str(if delsp { &line[..line.len() - 1] } else { line });
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Remove trailing quoted reply history and the signature block.
pub fn strip_quotes_and_signature(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_end();
        if t == "--" || t == "-- " || line.starts_with("-- \r") || *line == "-- " {
            end = end.min(i);
            break;
        }
        if is_attribution(t)
            && lines[i + 1..]
                .iter()
                .take(3)
                .any(|l| l.trim_start().starts_with('>') || l.trim().is_empty())
        {
            end = end.min(i);
            break;
        }
        if t.starts_with("-----Original Message-----")
            || t.starts_with("________________________________")
        {
            end = end.min(i);
            break;
        }
    }
    // Drop remaining quoted lines at the tail.
    let mut kept: Vec<&str> = lines[..end].to_vec();
    while kept
        .last()
        .is_some_and(|l| l.trim().is_empty() || l.trim_start().starts_with('>'))
    {
        kept.pop();
    }
    kept.join("\n")
}

fn is_attribution(line: &str) -> bool {
    let l = line.to_lowercase();
    (l.starts_with("on ") && l.ends_with("wrote:"))
        || (l.starts_with("am ") && l.contains(" schrieb ") && l.ends_with(':'))
        || (l.starts_with("le ") && l.ends_with("a écrit :"))
        || (l.starts_with("el ") && l.ends_with("escribió:"))
}

/// Truncate to at most `max` chars, appending a marker that says how much was cut.
pub fn cap(text: &str, max: usize) -> String {
    if max == 0 {
        return text.to_string();
    }
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!(
        "{cut}\n[… {} more characters; raise max_chars to see them]",
        total - max
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> MsgRef {
        "acct:INBOX:7:42".parse().unwrap()
    }

    #[test]
    fn msgref_roundtrip_with_colon_folder() {
        let m: MsgRef = "work:Archive:2024:Q1:99:1234".parse().unwrap();
        assert_eq!(m.account, "work");
        assert_eq!(m.folder, "Archive:2024:Q1");
        assert_eq!((m.uidvalidity, m.uid), (99, 1234));
        assert_eq!(m.to_string(), "work:Archive:2024:Q1:99:1234");
        assert!("work:INBOX:x:1".parse::<MsgRef>().is_err());
        assert!("work::1:2".parse::<MsgRef>().is_err());
    }

    const MULTI: &[u8] = b"From: \"Ann B\" <ann@example.org>\r\nTo: me@example.com\r\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nDate: Tue, 1 Dec 2026 10:00:00 +0100\r\nMessage-ID: <abc@x>\r\nList-Id: news <news.example.org>\r\nList-Unsubscribe: <mailto:u@x>, <https://x/unsub>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain; charset=utf-8; format=flowed\r\n\r\nHello this is \r\none paragraph.\r\n\r\nOn Mon, Bob wrote:\r\n> old\r\n--B\r\nContent-Type: application/pdf; name=report.pdf\r\nContent-Disposition: attachment; filename=report.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--B--\r\n";

    #[test]
    fn parses_message() {
        let m = Message::parse(&r(), MULTI, Flags::default()).unwrap();
        assert_eq!(m.subject, "Grüße");
        assert_eq!(
            m.from.as_ref().unwrap().to_string(),
            "Ann B <ann@example.org>"
        );
        assert_eq!(m.origin, Origin::List);
        assert_eq!(m.unsubscribe.as_deref(), Some("https://x/unsub"));
        assert_eq!(m.message_id.as_deref(), Some("<abc@x>"));
        assert!(
            m.text.starts_with("Hello this is one paragraph."),
            "{:?}",
            m.text
        );
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].filename, "report.pdf");
        assert_eq!(m.attachments[0].mime, "application/pdf");
        assert_eq!(m.date.as_deref(), Some("2026-12-01T09:00:00Z"));
    }

    #[test]
    fn summary_and_snippet() {
        let s = Summary::from_headers(&r(), MULTI, Flags::default(), 10, None, Some(MULTI));
        assert!(s.attachments);
        assert_eq!(s.snippet.as_deref(), Some("Hello this is one paragraph."));
    }

    #[test]
    fn html_only_is_rendered() {
        let raw = b"From: a@b\r\nSubject: x\r\nContent-Type: text/html\r\n\r\n<p>Hi <b>there</b></p><p>Second</p>";
        let m = Message::parse(&r(), raw, Flags::default()).unwrap();
        assert!(m.text.contains("Hi there"), "{:?}", m.text);
        assert!(m.html.is_some());
        let plain = b"From: a@b\r\nSubject: x\r\n\r\njust text";
        assert!(
            Message::parse(&r(), plain, Flags::default())
                .unwrap()
                .html
                .is_none()
        );
    }

    #[test]
    fn strips_signature_and_quotes() {
        let t = "Thanks!\n\n-- \nBob\nCEO";
        assert_eq!(strip_quotes_and_signature(t), "Thanks!");
        let t = "Sure.\nAm 1.1.2026 schrieb X:\n> alt";
        assert_eq!(strip_quotes_and_signature(t), "Sure.");
    }

    #[test]
    fn caps_by_chars() {
        assert_eq!(cap("äöü", 0), "äöü");
        assert!(cap("äöüß", 2).starts_with("äö\n[… 2 more"));
    }
}
