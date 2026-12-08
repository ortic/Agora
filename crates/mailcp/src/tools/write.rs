//! Write-side tools: compose (send/reply/forward/draft) and update (flags, tags, move, delete).

use super::*;
use crate::app::{AccountCtx, App};
use crate::config::{Permission, ServerSection};
use crate::delivery::{Outgoing, deliver};
use crate::handler;
use crate::imap::Role;
use crate::mail::{Message, MsgRef};
use crate::mcp::{Tool, ToolOutput};
use crate::smtp::{Draft, OutAttachment, build};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

const MAX_ATTACH_TOTAL: usize = 25 * 1024 * 1024;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "compose",
            title: "Compose mail",
            description: "Write and send mail. action=new starts a message; reply answers `ref` (sets threading headers, quotes the \
                original, reply_all adds the other recipients); forward resends `ref` with its attachments; send_draft sends a \
                message stored in Drafts and removes it. draft=true saves to Drafts instead of sending; send_at schedules it (see the schedule tool). body is plain text, or HTML \
                with html=true (a text version is generated). Local files can be attached only from the server's attach_dirs. \
                Sending needs the account's send permission; drafts need modify."
                .into(),
            input_schema: object(
                json!({
                    "action": s_enum("What to compose", &["new", "reply", "forward", "send_draft"], "new"),
                    "account": s_str("Sending account (new only; otherwise taken from ref)"),
                    "ref": s_str("Message to reply to / forward / the draft to send"),
                    "to": s_strs("Recipients (\"Name <addr>\" or addr). For reply: overrides the computed recipients", 0, 100),
                    "cc": s_strs("Cc recipients", 0, 100),
                    "bcc": s_strs("Bcc recipients", 0, 100),
                    "subject": s_str("Subject (reply/forward default to Re:/Fwd: of the original)"),
                    "body": s_str("Message body"),
                    "html": s_bool("body is HTML", false),
                    "reply_all": s_bool("reply: include all original recipients", false),
                    "quote": s_bool("reply: quote the original below the body", true),
                    "include_attachments": s_bool("forward: re-attach the original's attachments", true),
                    "attachments": {"type": "array", "description": "Local files to attach (must be inside attach_dirs)", "items": {
                        "oneOf": [
                            {"type": "string", "description": "file path"},
                            {"type": "object", "additionalProperties": false, "required": ["path"], "properties": {
                                "path": {"type": "string"},
                                "filename": {"type": "string", "description": "Name shown to the recipient"},
                                "content_type": {"type": "string"},
                                "inline_id": {"type": "string", "description": "Content-ID to reference as <img src=\"cid:…\"> in HTML"}
                            }}
                        ]
                    }},
                    "draft": s_bool("Save to Drafts instead of sending", false),
                    "send_at": s_str("Schedule instead of sending now: RFC 3339, 'YYYY-MM-DD HH:MM' (server local time), or a delay like 'in 2h', '+30min', '1d'"),
                }),
                &[],
            ),
            output_schema: None,
            hints: (false, false, false, true),
            handler: handler!(compose),
        },
        Tool {
            name: "update",
            title: "Update messages",
            description: "Change messages by ref (up to 500 at once, across folders/accounts): seen/unseen, flag/unflag, tag/untag \
                (keywords; Gmail labels on Gmail), move (to `folder`), archive, trash, junk, or delete (permanent, needs the delete \
                permission). Everything else needs the modify permission. Refs of moved messages change; use find to get new ones."
                .into(),
            input_schema: object(
                json!({
                    "refs": s_strs("Message refs", 1, 500),
                    "action": s_enum("Change to apply", &["seen", "unseen", "flag", "unflag", "tag", "untag", "move", "archive", "trash", "junk", "delete"], "seen"),
                    "tag": s_str("Tag/label name (tag, untag)"),
                    "folder": s_str("Target folder path or role (move)"),
                }),
                &["refs", "action"],
            ),
            output_schema: None,
            hints: (false, true, true, true),
            handler: handler!(update),
        },
    ]
}

// ---------------------------------------------------------------- compose

#[derive(Deserialize)]
#[serde(untagged)]
enum AttachArg {
    Path(String),
    Spec {
        path: String,
        filename: Option<String>,
        content_type: Option<String>,
        inline_id: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComposeArgs {
    #[serde(default = "new_action")]
    action: String,
    account: Option<String>,
    #[serde(rename = "ref")]
    reference: Option<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    subject: Option<String>,
    body: Option<String>,
    #[serde(default)]
    html: bool,
    #[serde(default)]
    reply_all: bool,
    #[serde(default = "yes")]
    quote: bool,
    #[serde(default = "yes")]
    include_attachments: bool,
    #[serde(default)]
    attachments: Vec<AttachArg>,
    #[serde(default)]
    draft: bool,
    send_at: Option<String>,
}
fn new_action() -> String {
    "new".into()
}
fn yes() -> bool {
    true
}

/// Load local attachments, enforcing the attach_dirs allowlist.
async fn load_attachments(
    server: &ServerSection,
    list: &[AttachArg],
) -> Result<Vec<OutAttachment>> {
    if list.is_empty() {
        return Ok(vec![]);
    }
    if server.attach_dirs.is_empty() {
        bail!("attaching local files is disabled; list allowed directories in server.attach_dirs");
    }
    let roots: Vec<_> = server
        .attach_dirs
        .iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .collect();
    let mut out = Vec::new();
    for a in list {
        let (path, filename, ct, cid) = match a {
            AttachArg::Path(p) => (p.as_str(), None, None, None),
            AttachArg::Spec {
                path,
                filename,
                content_type,
                inline_id,
            } => (
                path.as_str(),
                filename.clone(),
                content_type.clone(),
                inline_id.clone(),
            ),
        };
        let real = tokio::fs::canonicalize(path)
            .await
            .with_context(|| format!("cannot access {path}"))?;
        if !roots.iter().any(|r| real.starts_with(r)) {
            bail!("{path} is outside the allowed attach_dirs");
        }
        let meta = tokio::fs::metadata(&real).await?;
        if !meta.is_file() {
            bail!("{path} is not a regular file");
        }
        let data = tokio::fs::read(&real).await?;
        let name = filename.unwrap_or_else(|| {
            real.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment")
                .to_string()
        });
        let ct = ct.unwrap_or_else(|| {
            mime_guess::from_path(&real)
                .first_or_octet_stream()
                .essence_str()
                .to_string()
        });
        out.push(OutAttachment {
            filename: name,
            content_type: ct,
            data,
            inline_id: cid,
        });
    }
    Ok(out)
}

fn is_prefixed(subject: &str, prefixes: &[&str]) -> bool {
    let s = subject.trim_start().to_lowercase();
    prefixes.iter().any(|p| s.starts_with(p))
}

fn escape(s: &str) -> String {
    html_escape::encode_text(s).into_owned()
}

fn attribution(m: &Message) -> String {
    let who = m
        .from
        .as_ref()
        .map(|f| f.to_string())
        .unwrap_or_else(|| "someone".into());
    match &m.date {
        Some(d) => format!(
            "On {}, {who} wrote:",
            d.replace('T', " ").trim_end_matches('Z')
        ),
        None => format!("{who} wrote:"),
    }
}

fn quote_text(text: &str) -> String {
    text.trim_end()
        .lines()
        .map(|l| {
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn same_addr(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Recipients for a reply: Reply-To (or From); with reply_all, the original
/// To/Cc minus ourselves go to Cc.
pub fn reply_recipients(m: &Message, me: &str, reply_all: bool) -> (Vec<String>, Vec<String>) {
    let primary: Vec<&crate::mail::Addr> = if m.reply_to.is_empty() {
        m.from.iter().collect()
    } else {
        m.reply_to.iter().collect()
    };
    let mut to: Vec<String> = Vec::new();
    let mut seen: Vec<String> = vec![me.to_lowercase()];
    for a in primary {
        if !seen.contains(&a.email.to_lowercase()) {
            seen.push(a.email.to_lowercase());
            to.push(a.to_string());
        }
    }
    let mut cc = Vec::new();
    if reply_all {
        for a in m.to.iter().chain(&m.cc) {
            if !seen.contains(&a.email.to_lowercase()) {
                seen.push(a.email.to_lowercase());
                cc.push(a.to_string());
            }
        }
    }
    // Replying to our own sent message: answer its recipients instead.
    if to.is_empty() {
        to =
            m.to.iter()
                .filter(|a| !same_addr(&a.email, me))
                .map(|a| a.to_string())
                .collect();
    }
    (to, cc)
}

fn body_parts(body: &str, html: bool) -> (String, Option<String>) {
    if html {
        (mail_parser::html_to_text(body), Some(body.to_string()))
    } else {
        (body.to_string(), None)
    }
}

/// Attachments of an original message, decoded, for forwarding.
fn original_attachments(raw: &[u8], m: &Message) -> Result<Vec<OutAttachment>> {
    let parsed = mail_parser::MessageParser::new()
        .parse(raw)
        .ok_or_else(|| anyhow!("cannot parse original"))?;
    let mut out = Vec::new();
    let mut total = 0;
    for a in &m.attachments {
        let Some(p) = parsed.part(a.part) else {
            continue;
        };
        let data = p.decoded().into_owned();
        total += data.len();
        if total > MAX_ATTACH_TOTAL {
            bail!(
                "original attachments exceed {} MB; forward with include_attachments=false",
                MAX_ATTACH_TOTAL / 1_048_576
            );
        }
        out.push(OutAttachment {
            filename: a.filename.clone(),
            content_type: a.mime.clone(),
            data,
            inline_id: a.content_id.clone(),
        });
    }
    Ok(out)
}

async fn compose(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: ComposeArgs = args(v)?;
    let original_ref: Option<MsgRef> = a.reference.as_deref().map(str::parse).transpose()?;
    let ctx: &AccountCtx = match &original_ref {
        Some(r) => app.account(&r.account)?,
        None => app.account_or_default(a.account.as_deref())?,
    };
    if let (Some(r), Some(acc)) = (&original_ref, &a.account)
        && *acc != r.account
    {
        bail!("ref belongs to account '{}', not '{acc}'", r.account);
    }
    if a.draft && a.send_at.is_some() {
        bail!("draft=true and send_at cannot be combined");
    }
    ctx.cfg.require(if a.draft {
        Permission::Modify
    } else {
        Permission::Send
    })?;
    let mut extra = load_attachments(&app.config.server, &a.attachments).await?;
    let me = ctx.cfg.address.clone();

    let (mut draft, answered, delete_after): (Draft, Option<MsgRef>, Option<MsgRef>) = match a
        .action
        .as_str()
    {
        "new" => {
            if a.to.is_empty() && !a.draft {
                bail!("`to` is required");
            }
            let (text, html) = body_parts(a.body.as_deref().unwrap_or(""), a.html);
            let d = Draft {
                to: a.to.clone(),
                cc: a.cc.clone(),
                bcc: a.bcc.clone(),
                subject: a.subject.clone().unwrap_or_default(),
                text,
                html,
                ..Default::default()
            };
            (d, None, None)
        }
        "reply" => {
            let r = original_ref
                .clone()
                .ok_or_else(|| anyhow!("reply needs `ref`"))?;
            let orig = ctx.imap.conn().await?.message(&r).await?;
            let (mut to, mut cc) = reply_recipients(&orig, &me, a.reply_all);
            if !a.to.is_empty() {
                to = a.to.clone();
            }
            cc.extend(a.cc.iter().cloned());
            let subject = a.subject.clone().unwrap_or_else(|| {
                if is_prefixed(&orig.subject, &["re:", "aw:", "sv:", "antw:"]) {
                    orig.subject.clone()
                } else {
                    format!("Re: {}", orig.subject)
                }
            });
            let body = a.body.clone().unwrap_or_default();
            let (mut text, mut html) = body_parts(&body, a.html);
            if a.quote {
                let _ = write!(
                    text,
                    "\n\n{}\n{}\n",
                    attribution(&orig),
                    quote_text(&orig.text)
                );
                if let Some(h) = html.as_mut() {
                    let inner = orig
                        .html
                        .clone()
                        .unwrap_or_else(|| format!("<pre>{}</pre>", escape(&orig.text)));
                    let _ = write!(
                        h,
                        "<br><div>{}</div><blockquote type=\"cite\" style=\"margin:0 0 0 .8ex;border-left:1px solid #ccc;padding-left:1ex\">{inner}</blockquote>",
                        escape(&attribution(&orig))
                    );
                }
            }
            let mut references = orig.references.clone();
            if let Some(id) = &orig.message_id {
                references.push(id.clone());
            }
            let d = Draft {
                to,
                cc,
                bcc: a.bcc.clone(),
                subject,
                text,
                html,
                in_reply_to: orig.message_id.clone(),
                references,
                ..Default::default()
            };
            (d, Some(r), None)
        }
        "forward" => {
            let r = original_ref
                .clone()
                .ok_or_else(|| anyhow!("forward needs `ref`"))?;
            if a.to.is_empty() && !a.draft {
                bail!("`to` is required");
            }
            let (raw, flags) = ctx.imap.conn().await?.fetch_raw(&r).await?;
            let orig = Message::parse(&r, &raw, flags)?;
            let subject = a.subject.clone().unwrap_or_else(|| {
                if is_prefixed(&orig.subject, &["fwd:", "fw:", "wg:"]) {
                    orig.subject.clone()
                } else {
                    format!("Fwd: {}", orig.subject)
                }
            });
            let mut header = String::from("---------- Forwarded message ----------\n");
            if let Some(f) = &orig.from {
                let _ = writeln!(header, "From: {f}");
            }
            if let Some(d) = &orig.date {
                let _ = writeln!(header, "Date: {d}");
            }
            let _ = writeln!(header, "Subject: {}", orig.subject);
            if !orig.to.is_empty() {
                let _ = writeln!(
                    header,
                    "To: {}",
                    orig.to
                        .iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let body = a.body.clone().unwrap_or_default();
            let (mut text, mut html) = body_parts(&body, a.html);
            let _ = write!(text, "\n\n{header}\n{}", orig.text);
            if let Some(h) = html.as_mut() {
                let inner = orig
                    .html
                    .clone()
                    .unwrap_or_else(|| format!("<pre>{}</pre>", escape(&orig.text)));
                let _ = write!(
                    h,
                    "<br><div>{}</div>{inner}",
                    escape(&header).replace('\n', "<br>")
                );
            }
            let mut atts = if a.include_attachments {
                original_attachments(&raw, &orig)?
            } else {
                vec![]
            };
            atts.append(&mut extra);
            let d = Draft {
                to: a.to.clone(),
                cc: a.cc.clone(),
                bcc: a.bcc.clone(),
                subject,
                text,
                html,
                attachments: atts,
                ..Default::default()
            };
            (d, None, None)
        }
        "send_draft" => {
            let r = original_ref
                .clone()
                .ok_or_else(|| anyhow!("send_draft needs `ref` of a message in Drafts"))?;
            if a.draft {
                bail!("send_draft cannot be combined with draft=true");
            }
            let (raw, flags) = ctx.imap.conn().await?.fetch_raw(&r).await?;
            let m = Message::parse(&r, &raw, flags)?;
            let parsed = mail_parser::MessageParser::new()
                .parse(&raw)
                .ok_or_else(|| anyhow!("cannot parse draft"))?;
            let bcc: Vec<String> = parsed
                .root()
                .headers()
                .bcc()
                .map(|l| {
                    l.mailboxes()
                        .filter_map(|x| x.address().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let atts = original_attachments(&raw, &m)?;
            let addr =
                |v: &[crate::mail::Addr]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            if m.to.is_empty() && m.cc.is_empty() && bcc.is_empty() {
                bail!("the draft has no recipients");
            }
            let d = Draft {
                to: addr(&m.to),
                cc: addr(&m.cc),
                bcc,
                subject: m.subject.clone(),
                text: m.text.clone(),
                html: m.html.clone(),
                in_reply_to: m.in_reply_to.clone(),
                references: m.references.clone(),
                attachments: atts,
                calendar: None,
            };
            (d, None, Some(r))
        }
        other => bail!("unknown action '{other}' (new, reply, forward, send_draft)"),
    };
    if a.action != "forward" && a.action != "send_draft" {
        draft.attachments.append(&mut extra);
    }
    let total: usize = draft.attachments.iter().map(|x| x.data.len()).sum();
    if total > MAX_ATTACH_TOTAL {
        bail!(
            "attachments total {} MB, above the {} MB limit",
            total / 1_048_576,
            MAX_ATTACH_TOTAL / 1_048_576
        );
    }

    if a.draft {
        let (msg, _) = build(&ctx.cfg, &draft, None, true)?;
        let mut conn = ctx.imap.conn().await?;
        let folder = conn.ensure_folder(Role::Drafts, "Drafts").await?;
        conn.append(&folder, "\\Draft \\Seen", &msg.formatted())
            .await?;
        return Ok(ToolOutput::text(format!(
            "Saved draft \"{}\" to {folder}.",
            draft.subject
        )));
    }

    let (msg, id) = build(&ctx.cfg, &draft, None, false)?;
    let out = Outgoing::from_message(&msg);
    let recipients = out.recipients.len();
    if let Some(when) = &a.send_at {
        let at = parse_future(when)?;
        let job = app
            .queue
            .enqueue(
                &ctx.cfg.id,
                &draft.subject,
                &id,
                at,
                &out,
                answered.as_ref(),
                delete_after.as_ref(),
            )
            .await?;
        return Ok(ToolOutput::with_json(
            format!(
                "Scheduled \"{}\" to {recipients} recipient(s) for {} (job {}). It is sent while the server runs \
                 (or by `rust-mailcp queue run`); use the schedule tool to list, cancel or reschedule.",
                draft.subject,
                at.to_rfc3339(),
                job.id
            ),
            json!({"job": job.id, "send_at": at.to_rfc3339(), "message_id": id}),
        ));
    }
    let report = deliver(ctx, &out, answered.as_ref(), delete_after.as_ref()).await?;
    let text = format!(
        "Sent \"{}\" to {recipients} recipient(s). Message-ID: {id}\n{}",
        draft.subject,
        report.describe()
    );
    Ok(ToolOutput::with_json(
        text,
        json!({"message_id": id, "sent_copy": report.sent_copy, "notes": report.notes}),
    ))
}

// ---------------------------------------------------------------- update

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    refs: Vec<String>,
    action: String,
    tag: Option<String>,
    folder: Option<String>,
}

fn valid_keyword(t: &str) -> bool {
    !t.is_empty()
        && t.chars()
            .all(|c| c.is_ascii_graphic() && !"(){%*\"\\]".contains(c))
}

async fn update(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: UpdateArgs = args(v)?;
    if a.refs.is_empty() || a.refs.len() > 500 {
        bail!("pass between 1 and 500 refs");
    }
    let mut groups: BTreeMap<(String, String, u32), Vec<u32>> = BTreeMap::new();
    for r in &a.refs {
        let r: MsgRef = r.parse()?;
        groups
            .entry((r.account, r.folder, r.uidvalidity))
            .or_default()
            .push(r.uid);
    }
    let mut lines = Vec::new();
    let mut failures = 0;
    for ((account, folder, uidvalidity), uids) in groups {
        let ctx = app.account(&account)?;
        let res = apply(ctx, &a, &folder, uidvalidity, &uids).await;
        match res {
            Ok(msg) => lines.push(format!("{account}/{folder}: {msg}")),
            Err(e) => {
                failures += 1;
                lines.push(format!("{account}/{folder}: FAILED: {e:#}"));
            }
        }
    }
    let text = lines.join("\n");
    Ok(if failures > 0 {
        ToolOutput::error(text)
    } else {
        ToolOutput::text(text)
    })
}

async fn apply(
    ctx: &AccountCtx,
    a: &UpdateArgs,
    folder: &str,
    uidvalidity: u32,
    uids: &[u32],
) -> Result<String> {
    ctx.cfg.require(if a.action == "delete" {
        Permission::Delete
    } else {
        Permission::Modify
    })?;
    let mut conn = ctx.imap.conn().await?;
    let probe = MsgRef {
        account: ctx.cfg.id.clone(),
        folder: folder.into(),
        uidvalidity,
        uid: uids[0],
    };
    let sel = conn.select_ref(&probe).await?;
    let present = conn.existing(uids).await?;
    if present.is_empty() {
        bail!(
            "none of the {} message(s) exist here any more (moved or deleted?); use find for fresh refs",
            uids.len()
        );
    }
    let missing = uids.len() - present.len();
    let uids = present.as_slice();
    let n = uids.len();
    let suffix = if missing > 0 {
        format!(" ({missing} not found: moved or deleted)")
    } else {
        String::new()
    };
    let res = apply_present(&mut conn, a, folder, &sel, &probe, uids, n).await?;
    Ok(res + &suffix)
}

async fn apply_present(
    conn: &mut crate::imap::Conn<'_>,
    a: &UpdateArgs,
    folder: &str,
    sel: &crate::imap::Selected,
    probe: &MsgRef,
    uids: &[u32],
    n: usize,
) -> Result<String> {
    let sel = sel.clone();
    let flag = |op: &str, f: &str| format!("{op}FLAGS.SILENT ({f})");
    let gmail = conn.has_capability("X-GM-EXT-1");
    match a.action.as_str() {
        "seen" => conn
            .store(&sel, uids, &flag("+", "\\Seen"))
            .await
            .map(|_| format!("{n} marked seen")),
        "unseen" => conn
            .store(&sel, uids, &flag("-", "\\Seen"))
            .await
            .map(|_| format!("{n} marked unseen")),
        "flag" => conn
            .store(&sel, uids, &flag("+", "\\Flagged"))
            .await
            .map(|_| format!("{n} flagged")),
        "unflag" => conn
            .store(&sel, uids, &flag("-", "\\Flagged"))
            .await
            .map(|_| format!("{n} unflagged")),
        "tag" | "untag" => {
            let tag = a
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| anyhow!("`tag` is required"))?;
            let op = if a.action == "tag" { "+" } else { "-" };
            if gmail {
                let set = crate::imap::uid_set(uids);
                conn.raw_command(&format!(
                    "UID STORE {set} {op}X-GM-LABELS.SILENT ({})",
                    crate::imap::quote(tag)
                ))
                .await?;
            } else {
                if !valid_keyword(tag) {
                    bail!("'{tag}' is not a valid IMAP keyword (no spaces or ( ) {{ % * \" \\ ])");
                }
                conn.store(&sel, uids, &flag(op, tag)).await?;
            }
            Ok(format!(
                "{n} {} '{tag}'",
                if op == "+" { "tagged" } else { "untagged" }
            ))
        }
        "move" | "archive" | "trash" | "junk" => {
            let source_role = conn.folder_info(folder).await?.and_then(|f| f.role);
            if source_role.is_some_and(Role::is_virtual) {
                bail!(
                    "'{folder}' is a virtual folder; find the messages in their real folder first"
                );
            }
            let target = match a.action.as_str() {
                "move" => {
                    conn.resolve_folder(
                        a.folder
                            .as_deref()
                            .ok_or_else(|| anyhow!("`folder` is required for move"))?,
                    )
                    .await?
                }
                "archive" => conn.ensure_folder(Role::Archive, "Archive").await?,
                "trash" => {
                    if source_role == Some(Role::Trash) {
                        bail!("already in the trash; use action=delete to remove permanently");
                    }
                    conn.ensure_folder(Role::Trash, "Trash").await?
                }
                _ => conn
                    .folder_for(Role::Junk)
                    .await?
                    .ok_or_else(|| anyhow!("no junk folder found"))?,
            };
            if target == folder {
                bail!("messages are already in '{target}'");
            }
            conn.select_ref(probe).await?;
            conn.move_uids(uids, &target).await?;
            Ok(format!("{n} moved to '{target}'"))
        }
        "delete" => {
            conn.expunge_uids(uids).await?;
            Ok(format!("{n} permanently deleted"))
        }
        other => bail!("unknown action '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{Addr, Flags, Origin};
    use std::path::Path;

    fn msg() -> Message {
        let addr = |n: &str, e: &str| Addr {
            name: Some(n.into()),
            email: e.into(),
        };
        Message {
            reference: "a:INBOX:1:1".into(),
            date: Some("2026-01-01T10:00:00Z".into()),
            from: Some(addr("Ann", "ann@x.org")),
            to: vec![addr("Me", "ME@example.com"), addr("Bob", "bob@x.org")],
            cc: vec![addr("Cy", "cy@x.org"), addr("Ann", "ann@x.org")],
            reply_to: vec![],
            subject: "Plan".into(),
            flags: Flags::default(),
            origin: Origin::Person,
            unsubscribe: None,
            message_id: Some("<1@x>".into()),
            in_reply_to: None,
            references: vec![],
            text: "line1\n\nline2".into(),
            html: None,
            attachments: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn reply_targets() {
        let m = msg();
        let (to, cc) = reply_recipients(&m, "me@example.com", false);
        assert_eq!(to, vec!["Ann <ann@x.org>"]);
        assert!(cc.is_empty());
        let (_, cc) = reply_recipients(&m, "me@example.com", true);
        assert_eq!(cc, vec!["Bob <bob@x.org>", "Cy <cy@x.org>"]);
        let mut own = m.clone();
        own.from = Some(Addr {
            name: None,
            email: "me@example.com".into(),
        });
        let (to, _) = reply_recipients(&own, "me@example.com", false);
        assert_eq!(to, vec!["Bob <bob@x.org>"]);
    }

    #[test]
    fn quoting_and_prefixes() {
        assert_eq!(quote_text("a\n\nb\n"), "> a\n>\n> b");
        assert!(is_prefixed("AW: x", &["re:", "aw:"]));
        assert!(!is_prefixed("Rewards", &["re:"]));
        assert_eq!(
            attribution(&msg()),
            "On 2026-01-01 10:00:00, Ann <ann@x.org> wrote:"
        );
    }

    #[test]
    fn keywords() {
        assert!(valid_keyword("Work"));
        assert!(!valid_keyword("two words"));
        assert!(!valid_keyword("a(b"));
    }

    #[tokio::test]
    async fn attach_dirs_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("ok.txt");
        std::fs::write(&inside, "hi").unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let mut server = ServerSection::default();
        let one = |p: &Path| vec![AttachArg::Path(p.display().to_string())];
        assert!(
            load_attachments(&server, &one(&inside))
                .await
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
        server.attach_dirs = vec![dir.path().to_path_buf()];
        let got = load_attachments(&server, &one(&inside)).await.unwrap();
        assert_eq!(
            (got[0].filename.as_str(), got[0].content_type.as_str()),
            ("ok.txt", "text/plain")
        );
        assert!(
            load_attachments(&server, &one(outside.path()))
                .await
                .unwrap_err()
                .to_string()
                .contains("outside")
        );
        let sneaky = dir
            .path()
            .join("../")
            .join(outside.path().file_name().unwrap());
        let _ = load_attachments(&server, &one(&sneaky)).await.unwrap_err();
    }
}
