//! `search` (ranked full-text search over the local index) and `index`
//! (index status and sync).

use super::*;
use crate::app::App;
use crate::handler;
use crate::index::{Index, Query};
use crate::mcp::{Tool, ToolOutput};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "search",
            title: "Full-text search",
            description: "Ranked full-text search over the local index (message bodies, subjects, people) across accounts and \
                folders — fast, and finds words anywhere in the text, unlike `find`, which asks the server. Terms are ANDed \
                (any=true for OR); use \"quoted phrases\", prefix* and subject:/from:/to: filters. Accents are ignored. Only \
                indexed folders and the configured period are covered, and the index may lag a few minutes; see `index`. \
                Results carry normal refs for read/thread/update."
                .into(),
            input_schema: object(
                json!({
                    "query": s_str("Words to look for (optional when filtering only)"),
                    "any": s_bool("Match any term instead of all", false),
                    "account": s_str("Only this account"),
                    "folder": s_str("Only this folder (path or role)"),
                    "since": s_str("YYYY-MM-DD, RFC 3339 or e.g. 30d"),
                    "until": s_str("YYYY-MM-DD, RFC 3339 or e.g. 7d"),
                    "from": s_str("Sender name or address contains"),
                    "unread": s_bool("Only unread (true) or read (false)", false),
                    "flagged": s_bool("Only flagged (true) or unflagged (false)", false),
                    "has_attachments": s_bool("Only with (true) or without (false) attachments", false),
                    "sort": s_enum("Order", &["relevance", "date"], "relevance"),
                    "limit": s_int("Results per page", 1, 100, 20),
                    "offset": s_int("Skip this many results", 0, 100000, 0),
                }),
                &[],
            ),
            output_schema: None,
            hints: (true, false, true, false),
            handler: handler!(search),
        },
        Tool {
            name: "index",
            title: "Local search index",
            description: "Status of the local full-text index used by `search`: indexed folders, message counts, last sync, \
                backlog and errors. action=sync starts a sync now (it runs in the background; check status again)."
                .into(),
            input_schema: object(json!({"action": s_enum("What to do", &["status", "sync"], "status")}), &[]),
            output_schema: None,
            hints: (true, false, true, true),
            handler: handler!(index),
        },
    ]
}

fn need_index(app: &App) -> Result<Arc<Index>> {
    app.index.clone().ok_or_else(|| {
        anyhow!("the local index is not enabled; add a [server.index] section to the config (see `rust-mailcp config init`), or use `find`")
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: Option<String>,
    #[serde(default)]
    any: bool,
    account: Option<String>,
    folder: Option<String>,
    since: Option<String>,
    until: Option<String>,
    from: Option<String>,
    unread: Option<bool>,
    flagged: Option<bool>,
    has_attachments: Option<bool>,
    sort: Option<String>,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

async fn search(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: SearchArgs = args(v)?;
    let ix = need_index(&app)?;
    let folder = match (&a.folder, &a.account) {
        (Some(f), Some(acc)) => Some(
            app.account(acc)?
                .imap
                .conn()
                .await?
                .resolve_folder(f)
                .await?,
        ),
        (Some(f), None) if f.eq_ignore_ascii_case("inbox") => Some("INBOX".to_string()),
        (Some(f), None) => Some(f.clone()),
        _ => None,
    };
    if let Some(acc) = &a.account {
        app.account(acc)?;
    }
    let q = Query {
        text: a.query.clone().filter(|t| !t.trim().is_empty()),
        any: a.any,
        account: a.account.clone(),
        folder,
        since: a.since.as_deref().map(parse_when).transpose()?,
        until: a.until.as_deref().map(parse_when).transpose()?,
        from: a.from.clone(),
        unread: a.unread,
        flagged: a.flagged,
        has_attachments: a.has_attachments,
        by_date: a.sort.as_deref() == Some("date"),
        limit: a.limit.unwrap_or(20).clamp(1, 100),
        offset: a.offset,
    };
    let (total, hits) = ix.search(&q)?;
    let mut text = if total == 0 {
        "No indexed messages match.".to_string()
    } else {
        format!(
            "{}–{} of {total} match(es)\n",
            q.offset + 1,
            q.offset + hits.len()
        )
    };
    for h in &hits {
        let _ = write!(text, "\n{}", super::read::summary_line(&h.summary));
        if let Some(e) = &h.excerpt {
            let _ = write!(text, "\n  » {}", e.replace('\n', " "));
        }
        text.push('\n');
    }
    if q.offset + hits.len() < total {
        let _ = write!(text, "\nMore: offset={}", q.offset + hits.len());
    }
    let stale = ix.status()?.iter().filter_map(|f| f.synced.clone()).min();
    if let Some(s) = &stale {
        let _ = write!(text, "\n(index synced {s} or later)");
    } else if total == 0 {
        text.push_str("\n(the index has not completed a sync yet; see `index`)");
    }
    Ok(ToolOutput::with_json(
        text.trim_end().to_string(),
        json!({"total": total, "offset": q.offset, "hits": hits}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexArgs {
    action: Option<String>,
}

pub fn status_text(ix: &Index) -> Result<(String, Value)> {
    let st = ix.status()?;
    let mut t = format!(
        "Index: {} (folders {}, since {})\n",
        ix.config.db_path().display(),
        ix.config.folders.join(", "),
        ix.config.since
    );
    if st.is_empty() {
        t.push_str("Nothing indexed yet.");
    }
    for f in &st {
        let _ = write!(
            t,
            "\n{}/{}: {} message(s), synced {}",
            f.account,
            f.folder,
            f.messages,
            f.synced.as_deref().unwrap_or("never")
        );
        if f.pending > 0 {
            let _ = write!(t, ", {} still to fetch", f.pending);
        }
        if let Some(e) = &f.error {
            let _ = write!(t, "\n  last error: {e}");
        }
    }
    Ok((t, json!({"folders": st})))
}

async fn index(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: IndexArgs = args(v)?;
    let ix = need_index(&app)?;
    match a.action.as_deref().unwrap_or("status") {
        "status" => {
            let (t, j) = status_text(&ix)?;
            Ok(ToolOutput::with_json(t, j))
        }
        "sync" => {
            ix.wake.notify_waiters();
            Ok(ToolOutput::text(
                "Sync started in the background; call index again for progress.",
            ))
        }
        other => bail!("unknown action '{other}' (status, sync)"),
    }
}
