//! Read-side tools: accounts, folders, find, read, thread, attachment.

use super::*;
use crate::app::App;
use crate::config::Permission;
use crate::handler;
use crate::imap::{Conn, Folder, Role, imap_date, quote};
use crate::mail::{Message, MsgRef, Summary, cap, strip_quotes_and_signature};
use crate::mcp::{Tool, ToolOutput};
use base64::Engine;
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "accounts",
            title: "Mail accounts",
            description: "List configured mail accounts with their permissions (read is always allowed; send/modify/delete are opt-in). \
                With check=true, also connects to each account and reports IMAP capabilities, storage quota and latency."
                .into(),
            input_schema: object(json!({"check": s_bool("Connect and report health", false)}), &[]),
            output_schema: None,
            hints: (true, false, true, true),
            handler: handler!(accounts),
        },
        Tool {
            name: "folders",
            title: "Mail folders",
            description: "List folders (with message/unread counts and roles such as inbox, sent, drafts, trash, archive), \
                or create, rename and delete folders. Folder arguments elsewhere accept either a path or a role name."
                .into(),
            input_schema: object(
                json!({
                    "account": s_str(ACCOUNT_DESC),
                    "action": s_enum("What to do", &["list", "create", "rename", "delete"], "list"),
                    "path": s_str("Folder path (create/rename/delete)"),
                    "new_path": s_str("New path (rename)"),
                    "counts": s_bool("Include message/unread counts when listing", true),
                }),
                &[],
            ),
            output_schema: None,
            hints: (false, true, false, true),
            handler: handler!(folders),
        },
        Tool {
            name: "find",
            title: "Find messages",
            description: "List or search messages in one folder, newest first. All filters are optional and combined with AND; \
                with no filters this lists the folder. Dates accept YYYY-MM-DD, RFC 3339 or relative ages like 7d/2w/3m. \
                Each result has a `ref` used by read/thread/update/attachment. `origin` tells person, mailing list or automated mail apart."
                .into(),
            input_schema: object(
                json!({
                    "account": s_str(ACCOUNT_DESC),
                    "folder": s_str("Folder path or role (inbox, sent, drafts, trash, archive, junk, all). Default: inbox"),
                    "text": s_str("Words anywhere in headers or body"),
                    "from": s_str("Sender address or name contains"),
                    "to": s_str("Recipient (To/Cc) contains"),
                    "subject": s_str("Subject contains"),
                    "since": s_str("Received on/after (date or age like 7d)"),
                    "before": s_str("Received before (date or age)"),
                    "unread": {"type": "boolean", "description": "true = only unread, false = only read"},
                    "flagged": {"type": "boolean", "description": "true = only flagged/starred, false = only unflagged"},
                    "answered": {"type": "boolean", "description": "true = only replied-to, false = only not replied"},
                    "tag": s_str("Has this keyword/tag"),
                    "min_kb": {"type": "integer", "minimum": 0, "description": "Larger than this many KiB"},
                    "max_kb": {"type": "integer", "minimum": 0, "description": "Smaller than this many KiB"},
                    "has_attachments": {"type": "boolean", "description": "Filter by (likely) attachments; judged from the content type"},
                    "origin": s_enum("Only person / list / automated mail", &["any", "person", "list", "automated"], "any"),
                    "limit": s_int("Max results", 1, 200, 25),
                    "offset": s_int("Skip this many results (paging)", 0, 100000, 0),
                    "snippets": s_bool("Include a short text preview per message (costs one extra small fetch per message)", false),
                }),
                &[],
            ),
            output_schema: Some(json!({
                "type": "object",
                "properties": {
                    "folder": {"type": "string"},
                    "total": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "messages": {"type": "array", "items": {"type": "object"}},
                },
                "required": ["folder", "total", "offset", "messages"],
            })),
            hints: (true, false, true, true),
            handler: handler!(find),
        },
        Tool {
            name: "read",
            title: "Read messages",
            description: "Read one or more messages by ref (up to 20). Bodies come as text by default (HTML rendered to text); \
                format=html returns the HTML part, format=raw the RFC 5322 source. Reading does not mark messages as seen \
                unless mark_seen=true (needs the account's modify permission)."
                .into(),
            input_schema: object(
                json!({
                    "refs": s_strs("Message refs from find/thread", 1, 20),
                    "format": s_enum("Body format", &["text", "html", "raw"], "text"),
                    "max_chars": s_int("Cap per message body (0 = no cap)", 0, 1_000_000, 12000),
                    "strip_quotes": s_bool("Drop quoted reply history and signatures", false),
                    "mark_seen": s_bool("Mark the messages as seen", false),
                }),
                &["refs"],
            ),
            output_schema: None,
            hints: (false, false, true, true),
            handler: handler!(read),
        },
        Tool {
            name: "thread",
            title: "Conversation",
            description: "Reconstruct the conversation a message belongs to (via Message-ID / References / In-Reply-To), \
                searching its folder plus Sent and Inbox. Messages are returned oldest first with quotes stripped."
                .into(),
            input_schema: object(
                json!({
                    "ref": s_str("Any message of the conversation"),
                    "max_chars": s_int("Cap per message body (0 = no cap)", 0, 1_000_000, 3000),
                    "limit": s_int("Max messages", 1, 100, 30),
                }),
                &["ref"],
            ),
            output_schema: None,
            hints: (true, false, true, true),
            handler: handler!(thread),
        },
        Tool {
            name: "attachment",
            title: "Get attachment",
            description: "Get an attachment of a message (part number from `read`). Text attachments (calendar, CSV, plain text) \
                are returned as text; binary ones as base64 (≤ 5 MB), or written to the server's configured download_dir with save=true."
                .into(),
            input_schema: object(
                json!({
                    "ref": s_str("Message ref"),
                    "part": {"type": "integer", "minimum": 0, "description": "Part number from read's attachment list"},
                    "filename": s_str("Alternatively, the attachment's filename"),
                    "save": s_bool("Write to download_dir instead of returning the content", false),
                }),
                &["ref"],
            ),
            output_schema: None,
            hints: (true, false, true, true),
            handler: handler!(attachment),
        },
    ]
}

// ---------------------------------------------------------------- accounts

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountsArgs {
    #[serde(default)]
    check: bool,
}

async fn accounts(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: AccountsArgs = args(v)?;
    let mut text = String::new();
    let mut rows = Vec::new();
    for ctx in app.accounts.values() {
        let c = &ctx.cfg;
        let mut perms = vec!["read"];
        for (p, n) in [
            (Permission::Send, "send"),
            (Permission::Modify, "modify"),
            (Permission::Delete, "delete"),
        ] {
            if c.may(p) {
                perms.push(n);
            }
        }
        let _ = write!(text, "• {} — {}", c.id, c.address);
        if let Some(n) = &c.display_name {
            let _ = write!(text, " ({n})");
        }
        let _ = writeln!(text, " [{}]", perms.join(", "));
        let mut row = json!({"id": c.id, "address": c.address, "display_name": c.display_name, "permissions": perms});
        if a.check {
            let started = std::time::Instant::now();
            match ctx.imap.conn().await {
                Ok(mut conn) => {
                    let ms = started.elapsed().as_millis();
                    let quota = conn.quota().await;
                    let caps = conn.capabilities().to_vec();
                    let _ = writeln!(text, "    IMAP ok in {ms} ms; {} capabilities", caps.len());
                    if let Some((used, limit)) = quota {
                        let _ = writeln!(
                            text,
                            "    storage {:.1} of {:.1} GiB",
                            used as f64 / 1_048_576.0,
                            limit as f64 / 1_048_576.0
                        );
                    }
                    row["imap"] = json!({"ok": true, "ms": ms, "capabilities": caps, "quota_kib": quota.map(|(u, l)| json!({"used": u, "limit": l}))});
                }
                Err(e) => {
                    let _ = writeln!(text, "    IMAP FAILED: {e:#}");
                    row["imap"] = json!({"ok": false, "error": format!("{e:#}")});
                }
            }
        }
        if a.check {
            let started = std::time::Instant::now();
            match ctx.smtp.check().await {
                Ok(()) => {
                    let ms = started.elapsed().as_millis();
                    let _ = writeln!(text, "    SMTP ok in {ms} ms");
                    row["smtp"] = json!({"ok": true, "ms": ms});
                }
                Err(e) => {
                    let _ = writeln!(text, "    SMTP FAILED: {e:#}");
                    row["smtp"] = json!({"ok": false, "error": format!("{e:#}")});
                }
            }
        }
        rows.push(row);
    }
    Ok(ToolOutput::with_json(
        text.trim_end().to_string(),
        json!({ "accounts": rows }),
    ))
}

// ---------------------------------------------------------------- folders

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FoldersArgs {
    account: Option<String>,
    #[serde(default = "list_action")]
    action: String,
    path: Option<String>,
    new_path: Option<String>,
    #[serde(default = "yes")]
    counts: bool,
}
fn list_action() -> String {
    "list".into()
}
fn yes() -> bool {
    true
}

fn folder_line(f: &Folder) -> String {
    let mut s = format!("• {}", f.path);
    if let Some(r) = f.role {
        let _ = write!(
            s,
            " [{}]",
            serde_json::to_value(r).unwrap().as_str().unwrap_or("")
        );
    }
    if f.noselect {
        s.push_str(" (container only)");
    }
    match (f.messages, f.unseen) {
        (Some(m), Some(u)) if u > 0 => {
            let _ = write!(s, " — {m} messages, {u} unread");
        }
        (Some(m), _) => {
            let _ = write!(s, " — {m} messages");
        }
        _ => {}
    }
    s
}

async fn folders(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: FoldersArgs = args(v)?;
    let ctx = app.account_or_default(a.account.as_deref())?;
    let mut conn = ctx.imap.conn().await?;
    let need_path = || {
        a.path
            .clone()
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| anyhow!("`path` is required for {}", a.action))
    };
    match a.action.as_str() {
        "list" => {
            let folders = conn.folders(a.counts).await?;
            let text = folders
                .iter()
                .map(folder_line)
                .collect::<Vec<_>>()
                .join("\n");
            Ok(ToolOutput::with_json(text, json!({ "folders": folders })))
        }
        "create" => {
            ctx.cfg.require(Permission::Modify)?;
            let p = need_path()?;
            conn.create_folder(&p).await?;
            Ok(ToolOutput::text(format!("Created folder '{p}'.")))
        }
        "rename" => {
            ctx.cfg.require(Permission::Modify)?;
            let p = conn.resolve_folder(&need_path()?).await?;
            let to = a
                .new_path
                .filter(|p| !p.trim().is_empty())
                .ok_or_else(|| anyhow!("`new_path` is required for rename"))?;
            if p == "INBOX" {
                bail!("INBOX cannot be renamed");
            }
            conn.rename_folder(&p, &to).await?;
            Ok(ToolOutput::text(format!("Renamed '{p}' to '{to}'.")))
        }
        "delete" => {
            ctx.cfg.require(Permission::Delete)?;
            let p = conn.resolve_folder(&need_path()?).await?;
            if let Some(f) = conn.folder_info(&p).await?
                && (p == "INBOX" || f.role.is_some())
            {
                bail!(
                    "'{p}' is a system folder ({:?}) and will not be deleted",
                    f.role.unwrap_or(Role::Inbox)
                );
            }
            conn.delete_folder(&p).await?;
            Ok(ToolOutput::text(format!(
                "Deleted folder '{p}' and everything in it."
            )))
        }
        other => bail!("unknown action '{other}' (list, create, rename, delete)"),
    }
}

// ---------------------------------------------------------------- find

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FindArgs {
    pub account: Option<String>,
    pub folder: Option<String>,
    pub text: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub subject: Option<String>,
    pub since: Option<String>,
    pub before: Option<String>,
    pub unread: Option<bool>,
    pub flagged: Option<bool>,
    pub answered: Option<bool>,
    pub tag: Option<String>,
    pub min_kb: Option<u64>,
    pub max_kb: Option<u64>,
    pub has_attachments: Option<bool>,
    pub origin: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    #[serde(default)]
    pub snippets: bool,
}

/// Build an IMAP SEARCH key list from the filters.
pub fn search_query(a: &FindArgs) -> Result<String> {
    let mut q: Vec<String> = Vec::new();
    let nonempty = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    if let Some(t) = nonempty(&a.text) {
        q.push(format!("TEXT {}", quote(&t)));
    }
    if let Some(t) = nonempty(&a.from) {
        q.push(format!("FROM {}", quote(&t)));
    }
    if let Some(t) = nonempty(&a.to) {
        q.push(format!("OR TO {0} CC {0}", quote(&t)));
    }
    if let Some(t) = nonempty(&a.subject) {
        q.push(format!("SUBJECT {}", quote(&t)));
    }
    if let Some(t) = nonempty(&a.since) {
        q.push(format!("SINCE {}", imap_date(parse_when(&t)?.date_naive())));
    }
    if let Some(t) = nonempty(&a.before) {
        q.push(format!(
            "BEFORE {}",
            imap_date(parse_when(&t)?.date_naive())
        ));
    }
    match a.unread {
        Some(true) => q.push("UNSEEN".into()),
        Some(false) => q.push("SEEN".into()),
        None => {}
    }
    match a.flagged {
        Some(true) => q.push("FLAGGED".into()),
        Some(false) => q.push("UNFLAGGED".into()),
        None => {}
    }
    match a.answered {
        Some(true) => q.push("ANSWERED".into()),
        Some(false) => q.push("UNANSWERED".into()),
        None => {}
    }
    if let Some(t) = nonempty(&a.tag) {
        if !t
            .chars()
            .all(|c| c.is_ascii_graphic() && !"(){%*\"\\]".contains(c))
        {
            bail!("tag '{t}' contains characters not allowed in an IMAP keyword");
        }
        q.push(format!("KEYWORD {t}"));
    }
    if let Some(k) = a.min_kb {
        q.push(format!("LARGER {}", k * 1024));
    }
    if let Some(k) = a.max_kb {
        q.push(format!("SMALLER {}", k * 1024));
    }
    q.push("UNDELETED".into());
    Ok(q.join(" "))
}

pub fn summary_line(s: &Summary) -> String {
    let mut marks = Vec::new();
    if !s.flags.seen {
        marks.push("unread".to_string());
    }
    if s.flags.flagged {
        marks.push("flagged".into());
    }
    if s.flags.answered {
        marks.push("replied".into());
    }
    if s.flags.draft {
        marks.push("draft".into());
    }
    if s.attachments {
        marks.push("attachments".into());
    }
    match s.origin {
        crate::mail::Origin::List => marks.push("list".into()),
        crate::mail::Origin::Automated => marks.push("automated".into()),
        crate::mail::Origin::Person => {}
    }
    marks.extend(s.flags.tags.iter().map(|t| format!("#{t}")));
    let date = s
        .date
        .as_deref()
        .map(|d| {
            d.replace('T', " ")
                .trim_end_matches('Z')
                .chars()
                .take(16)
                .collect::<String>()
        })
        .unwrap_or_default();
    let from = s
        .from
        .as_ref()
        .map(|f| f.to_string())
        .unwrap_or_else(|| "(unknown sender)".into());
    let subject = if s.subject.is_empty() {
        "(no subject)"
    } else {
        &s.subject
    };
    let mut line = format!("{} · {date} · {from}\n  {subject}", s.reference);
    if !marks.is_empty() {
        let _ = write!(line, "  ({})", marks.join(", "));
    }
    if let Some(sn) = &s.snippet {
        let _ = write!(line, "\n  › {sn}");
    }
    line
}

async fn find(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: FindArgs = args(v)?;
    let ctx = app.account_or_default(a.account.as_deref())?;
    let mut conn = ctx.imap.conn().await?;
    let folder = conn
        .resolve_folder(a.folder.as_deref().unwrap_or("INBOX"))
        .await?;
    let query = search_query(&a)?;
    let (sel, uids) = conn.search(&folder, &query).await?;
    let limit = a.limit.unwrap_or(25).clamp(1, 200);
    let offset = a.offset.unwrap_or(0);
    let origin_filter = a.origin.as_deref().filter(|o| *o != "any");
    let post_filter = a.has_attachments.is_some() || origin_filter.is_some();

    let (page, total) = if post_filter {
        // Filters judged from headers: scan in batches until the page is full.
        let mut matched = Vec::new();
        let mut seen = 0usize;
        for chunk in uids.chunks(200) {
            let sums = conn.summaries(&sel, chunk, false).await?;
            for s in sums {
                let ok_att = a.has_attachments.is_none_or(|w| s.attachments == w);
                let ok_origin =
                    origin_filter.is_none_or(|o| serde_json::to_value(s.origin).unwrap() == o);
                if ok_att && ok_origin {
                    seen += 1;
                    if seen > offset && matched.len() < limit {
                        matched.push(s);
                    }
                }
            }
            if matched.len() >= limit && seen > offset + limit {
                break;
            }
        }
        if a.snippets && !matched.is_empty() {
            let page_uids: Vec<u32> = matched
                .iter()
                .map(|s| s.reference.parse::<MsgRef>().map(|r| r.uid))
                .collect::<Result<_>>()?;
            matched = conn.summaries(&sel, &page_uids, true).await?;
        }
        let total = if seen > offset + limit {
            seen
        } else {
            seen.max(offset + matched.len())
        };
        (matched, total)
    } else {
        let page_uids: Vec<u32> = uids.iter().skip(offset).take(limit).copied().collect();
        (
            conn.summaries(&sel, &page_uids, a.snippets).await?,
            uids.len(),
        )
    };

    let mut text = String::new();
    if page.is_empty() {
        let _ = write!(text, "No messages in '{folder}' match.");
    } else {
        let more = offset + page.len() < total;
        let _ = writeln!(
            text,
            "{folder}: {}–{} of {}{}{}\n",
            offset + 1,
            offset + page.len(),
            if post_filter && more { "at least " } else { "" },
            total,
            if more {
                format!(" (next: offset={})", offset + page.len())
            } else {
                String::new()
            }
        );
        text.push_str(
            &page
                .iter()
                .map(summary_line)
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    Ok(ToolOutput::with_json(
        text,
        json!({"folder": folder, "total": total, "offset": offset, "messages": page}),
    ))
}

// ---------------------------------------------------------------- read

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    refs: Vec<String>,
    #[serde(default)]
    format: Option<String>,
    max_chars: Option<usize>,
    #[serde(default)]
    strip_quotes: bool,
    #[serde(default)]
    mark_seen: bool,
}

pub fn render_message(m: &Message, body: &str) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "ref: {}", m.reference);
    let _ = writeln!(
        t,
        "Subject: {}",
        if m.subject.is_empty() {
            "(no subject)"
        } else {
            &m.subject
        }
    );
    if let Some(f) = &m.from {
        let _ = writeln!(t, "From: {f}");
    }
    let list = |v: &[crate::mail::Addr]| {
        v.iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !m.to.is_empty() {
        let _ = writeln!(t, "To: {}", list(&m.to));
    }
    if !m.cc.is_empty() {
        let _ = writeln!(t, "Cc: {}", list(&m.cc));
    }
    if !m.reply_to.is_empty()
        && m.reply_to.first().map(|r| &r.email) != m.from.as_ref().map(|f| &f.email)
    {
        let _ = writeln!(t, "Reply-To: {}", list(&m.reply_to));
    }
    if let Some(d) = &m.date {
        let _ = writeln!(t, "Date: {d}");
    }
    if let Some(id) = &m.message_id {
        let _ = writeln!(t, "Message-ID: {id}");
    }
    let mut state = vec![if m.flags.seen { "seen" } else { "unread" }];
    if m.flags.flagged {
        state.push("flagged");
    }
    if m.flags.answered {
        state.push("replied");
    }
    let _ = write!(t, "State: {}", state.join(", "));
    if !m.flags.tags.is_empty() {
        let _ = write!(t, "; tags: {}", m.flags.tags.join(", "));
    }
    t.push('\n');
    match m.origin {
        crate::mail::Origin::List => {
            let _ = writeln!(
                t,
                "Origin: mailing list{}",
                m.unsubscribe
                    .as_deref()
                    .map(|u| format!(" (unsubscribe: {u})"))
                    .unwrap_or_default()
            );
        }
        crate::mail::Origin::Automated => {
            let _ = writeln!(t, "Origin: automated");
        }
        crate::mail::Origin::Person => {}
    }
    for a in &m.attachments {
        let _ = writeln!(
            t,
            "Attachment part={}: {} ({}, {}){}",
            a.part,
            a.filename,
            a.mime,
            human_size(a.size as u64),
            if a.inline { " inline" } else { "" }
        );
    }
    for n in &m.notes {
        let _ = writeln!(t, "Note: {n}");
    }
    t.push('\n');
    t.push_str(body.trim_end());
    t
}

pub fn human_size(b: u64) -> String {
    match b {
        0..1024 => format!("{b} B"),
        1024..1_048_576 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

async fn read(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: ReadArgs = args(v)?;
    if a.refs.is_empty() || a.refs.len() > 20 {
        bail!("pass between 1 and 20 refs");
    }
    let refs: Vec<MsgRef> = a.refs.iter().map(|r| r.parse()).collect::<Result<_>>()?;
    let format = a.format.as_deref().unwrap_or("text");
    if !matches!(format, "text" | "html" | "raw") {
        bail!("format must be text, html or raw");
    }
    let max = a.max_chars.unwrap_or(12_000);
    let mut parts = Vec::new();
    let mut structured = Vec::new();
    for r in &refs {
        let ctx = app.account(&r.account)?;
        if a.mark_seen {
            ctx.cfg.require(Permission::Modify)?;
        }
        let mut conn = ctx.imap.conn().await?;
        let res: Result<(Message, String)> = async {
            let (raw, flags) = conn.fetch_raw(r).await?;
            let m = Message::parse(r, &raw, flags)?;
            let body = match format {
                "raw" => String::from_utf8_lossy(&raw).into_owned(),
                "html" => m
                    .html
                    .clone()
                    .unwrap_or_else(|| "(no HTML part; text follows)\n".to_string() + &m.text),
                _ if a.strip_quotes => strip_quotes_and_signature(&m.text),
                _ => m.text.clone(),
            };
            if a.mark_seen && !m.flags.seen {
                let sel = conn.select_ref(r).await?;
                conn.store(&sel, &[r.uid], "+FLAGS.SILENT (\\Seen)").await?;
            }
            Ok((m, cap(&body, max)))
        }
        .await;
        match res {
            Ok((m, body)) => {
                parts.push(render_message(&m, &body));
                let mut j = serde_json::to_value(&m)?;
                j["text"] = Value::String(body);
                if let Some(o) = j.as_object_mut() {
                    o.remove("html");
                }
                structured.push(j);
            }
            Err(e) => {
                parts.push(format!("ref: {r}\nERROR: {e:#}"));
                structured.push(json!({"ref": r.to_string(), "error": format!("{e:#}")}));
            }
        }
    }
    let sep = "\n\n════════════════════════════════════════\n\n";
    Ok(ToolOutput::with_json(
        parts.join(sep),
        json!({ "messages": structured }),
    ))
}

// ---------------------------------------------------------------- thread

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadArgs {
    #[serde(rename = "ref")]
    reference: String,
    max_chars: Option<usize>,
    limit: Option<usize>,
}

/// `OR a OR b c` for a list of search keys.
fn or_chain(keys: &[String]) -> String {
    match keys {
        [] => "ALL".into(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("OR {first} {}", paren(&or_chain(rest))),
    }
}
fn paren(s: &str) -> String {
    if s.starts_with("OR ") {
        format!("({s})")
    } else {
        s.to_string()
    }
}

fn header_ids(raw: &[u8]) -> (Option<String>, Vec<String>) {
    let Some(m) = mail_parser::MessageParser::new().parse_headers(raw) else {
        return (None, vec![]);
    };
    let h = m.root().headers();
    let mut related: Vec<String> = h
        .references()
        .map(|l| l.iter().map(String::from).collect())
        .unwrap_or_default();
    if let Some(l) = h.in_reply_to() {
        related.extend(l.iter().map(String::from));
    }
    (h.message_id().map(String::from), related)
}

async fn thread_uids(
    conn: &mut Conn<'_>,
    folder: &str,
    ids: &BTreeSet<String>,
) -> Result<Vec<(MsgRef, Option<String>, Vec<String>)>> {
    let keys: Vec<String> = ids
        .iter()
        .take(40)
        .flat_map(|id| {
            let q = quote(&format!("<{id}>"));
            [
                format!("HEADER Message-ID {q}"),
                format!("HEADER References {q}"),
                format!("HEADER In-Reply-To {q}"),
            ]
        })
        .collect();
    let (sel, uids) = conn
        .search(folder, &format!("{} UNDELETED", paren(&or_chain(&keys))))
        .await?;
    let heads = conn.headers(&sel, &uids).await?;
    Ok(heads
        .into_iter()
        .map(|(uid, raw)| {
            let (mid, rel) = header_ids(&raw);
            (
                MsgRef {
                    account: conn.account().id.clone(),
                    folder: sel.folder.clone(),
                    uidvalidity: sel.uidvalidity,
                    uid,
                },
                mid,
                rel,
            )
        })
        .collect())
}

async fn thread(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: ThreadArgs = args(v)?;
    let root: MsgRef = a.reference.parse()?;
    let ctx = app.account(&root.account)?;
    let mut conn = ctx.imap.conn().await?;
    let start = conn.message(&root).await?;
    let strip = |s: &str| s.trim_matches(['<', '>']).to_string();
    let mut ids: BTreeSet<String> = start.references.iter().map(|s| strip(s)).collect();
    ids.extend(start.in_reply_to.iter().map(|s| strip(s)));
    if let Some(m) = &start.message_id {
        ids.insert(strip(m));
    }
    let mut folders = vec![root.folder.clone()];
    for role in [Role::Sent, Role::Inbox] {
        if let Some(f) = conn
            .folder_for(role)
            .await?
            .or_else(|| (role == Role::Inbox).then(|| "INBOX".to_string()))
            && !folders.contains(&f)
        {
            folders.push(f);
        }
    }
    // Two passes: the second picks up replies to messages found in the first.
    let mut found: Vec<(MsgRef, Option<String>)> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for _pass in 0..2 {
        if ids.is_empty() {
            break;
        }
        let mut next = BTreeSet::new();
        for f in &folders {
            for (r, mid, rel) in thread_uids(&mut conn, f, &ids).await? {
                let key = mid.clone().unwrap_or_else(|| r.to_string());
                if seen_ids.insert(key) {
                    if let Some(m) = &mid
                        && !ids.contains(m)
                    {
                        next.insert(m.clone());
                    }
                    next.extend(rel.into_iter().filter(|x| !ids.contains(x)));
                    found.push((r, mid));
                }
            }
        }
        ids.extend(next.iter().cloned());
        if next.is_empty() {
            break;
        }
    }
    if found.is_empty() {
        found.push((root.clone(), start.message_id.clone()));
    }
    let limit = a.limit.unwrap_or(30).clamp(1, 100);
    let max = a.max_chars.unwrap_or(3000);
    let mut msgs = Vec::new();
    for (r, _) in &found {
        match conn.message(r).await {
            Ok(m) => msgs.push(m),
            Err(e) => tracing::warn!("thread: skipping {r}: {e:#}"),
        }
    }
    msgs.sort_by(|a, b| a.date.cmp(&b.date));
    let omitted = msgs.len().saturating_sub(limit);
    let msgs: Vec<Message> = msgs.into_iter().skip(omitted).collect();
    let mut people: Vec<String> = Vec::new();
    for m in &msgs {
        for p in m.from.iter().chain(&m.to).chain(&m.cc) {
            if !people.iter().any(|x| x.eq_ignore_ascii_case(&p.email)) {
                people.push(p.email.clone());
            }
        }
    }
    let mut text = format!(
        "Conversation: {} message(s); participants: {}\n",
        msgs.len(),
        people.join(", ")
    );
    if omitted > 0 {
        let _ = writeln!(text, "({omitted} older message(s) omitted; raise limit)");
    }
    for (i, m) in msgs.iter().enumerate() {
        let _ = write!(text, "\n── {}/{} ──\n", i + 1, msgs.len());
        text.push_str(&render_message(
            m,
            &cap(&strip_quotes_and_signature(&m.text), max),
        ));
        text.push('\n');
    }
    let refs: Vec<&str> = msgs.iter().map(|m| m.reference.as_str()).collect();
    Ok(ToolOutput::with_json(
        text,
        json!({"refs": refs, "participants": people}),
    ))
}

// ---------------------------------------------------------------- attachment

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentArgs {
    #[serde(rename = "ref")]
    reference: String,
    part: Option<u32>,
    filename: Option<String>,
    #[serde(default)]
    save: bool,
}

const INLINE_LIMIT: usize = 5 * 1024 * 1024;

/// Make an attachment name safe to write: no directories, no control or
/// reserved characters, no leading dots, bounded length.
pub fn safe_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut out: String = base
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    out = out.trim().trim_start_matches('.').to_string();
    if out.chars().count() > 150 {
        let (stem, ext) = match out.rfind('.') {
            Some(i) if out.len() - i <= 10 => (out[..i].to_string(), out[i..].to_string()),
            _ => (out.clone(), String::new()),
        };
        out = stem.chars().take(140).collect::<String>() + &ext;
    }
    if out.is_empty() {
        "attachment".into()
    } else {
        out
    }
}

/// Write bytes into the configured download_dir (private, never overwriting).
pub async fn save_download(app: &App, filename: &str, bytes: &[u8]) -> Result<PathBuf> {
    let dir = app
        .config
        .server
        .download_dir
        .clone()
        .ok_or_else(|| anyhow!("saving is disabled: set server.download_dir in the config"))?;
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("cannot create {}", dir.display()))?;
    let path = unique_path(&dir, &safe_filename(filename));
    let tmp = path.with_extension("part~");
    tokio::fs::write(&tmp, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
    }
    tokio::fs::rename(&tmp, &path).await?;
    Ok(path)
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("free name")
}

async fn attachment(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: AttachmentArgs = args(v)?;
    let r: MsgRef = a.reference.parse()?;
    let ctx = app.account(&r.account)?;
    let (raw, flags) = ctx.imap.conn().await?.fetch_raw(&r).await?;
    let info = Message::parse(&r, &raw, flags)?;
    let chosen = match (a.part, a.filename.as_deref()) {
        (Some(p), _) => info.attachments.iter().find(|x| x.part == p),
        (None, Some(f)) => info
            .attachments
            .iter()
            .find(|x| x.filename == f)
            .or_else(|| {
                info.attachments
                    .iter()
                    .find(|x| x.filename.eq_ignore_ascii_case(f))
            }),
        (None, None) if info.attachments.len() == 1 => info.attachments.first(),
        (None, None) => bail!(
            "pass `part` or `filename`; the message has {} attachments",
            info.attachments.len()
        ),
    }
    .ok_or_else(|| {
        let list: Vec<String> = info
            .attachments
            .iter()
            .map(|x| format!("{}={}", x.part, x.filename))
            .collect();
        anyhow!(
            "no such attachment; available: {}",
            if list.is_empty() {
                "none".into()
            } else {
                list.join(", ")
            }
        )
    })?
    .clone();
    let parsed = mail_parser::MessageParser::new()
        .parse(&raw)
        .ok_or_else(|| anyhow!("cannot parse message"))?;
    let part = parsed
        .part(chosen.part)
        .ok_or_else(|| anyhow!("part {} vanished", chosen.part))?;
    let bytes = part.decoded().into_owned();
    let meta = json!({"filename": chosen.filename, "mime": chosen.mime, "size": bytes.len(), "part": chosen.part});

    if a.save {
        let path = save_download(&app, &chosen.filename, &bytes).await?;
        let mut m = meta;
        m["path"] = json!(path.display().to_string());
        return Ok(ToolOutput::with_json(
            format!(
                "Saved {} ({}) to {}",
                chosen.filename,
                human_size(bytes.len() as u64),
                path.display()
            ),
            m,
        ));
    }

    let textual = chosen.mime.starts_with("text/")
        || matches!(
            chosen.mime.as_str(),
            "application/json" | "application/ics" | "application/xml"
        );
    if textual && let Some(t) = part.text() {
        return Ok(ToolOutput::with_json(
            format!(
                "{} ({}):\n\n{}",
                chosen.filename,
                chosen.mime,
                cap(&t, 200_000)
            ),
            meta,
        ));
    }
    if bytes.len() > INLINE_LIMIT {
        bail!(
            "{} is {} — too large to return inline (limit {}); use save=true (requires server.download_dir)",
            chosen.filename,
            human_size(bytes.len() as u64),
            human_size(INLINE_LIMIT as u64)
        );
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(ToolOutput::with_json(
        format!(
            "{} ({}, {}) base64:\n{b64}",
            chosen.filename,
            chosen.mime,
            human_size(bytes.len() as u64)
        ),
        meta,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_building() {
        let a = FindArgs {
            text: Some("invoice".into()),
            to: Some("bob".into()),
            unread: Some(true),
            min_kb: Some(10),
            since: Some("2026-01-05".into()),
            ..Default::default()
        };
        assert_eq!(
            search_query(&a).unwrap(),
            "TEXT \"invoice\" OR TO \"bob\" CC \"bob\" SINCE 5-Jan-2026 UNSEEN LARGER 10240 UNDELETED"
        );
        assert_eq!(search_query(&FindArgs::default()).unwrap(), "UNDELETED");
        let bad = FindArgs {
            tag: Some("a b".into()),
            ..Default::default()
        };
        assert!(search_query(&bad).is_err());
    }

    #[test]
    fn or_chains() {
        let k = |s: &str| s.to_string();
        assert_eq!(or_chain(&[k("A")]), "A");
        assert_eq!(or_chain(&[k("A"), k("B"), k("C")]), "OR A (OR B C)");
    }

    #[test]
    fn filenames() {
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename("..hidden"), "hidden");
        assert_eq!(safe_filename("a:b?.pdf"), "a_b_.pdf");
        assert_eq!(safe_filename(""), "attachment");
        let long = format!("{}.pdf", "x".repeat(300));
        let s = safe_filename(&long);
        assert!(s.ends_with(".pdf") && s.chars().count() <= 150);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(3 * 1_048_576), "3.0 MB");
    }
}
