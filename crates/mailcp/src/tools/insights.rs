//! The `insights` tool: mailbox statistics computed from headers.

use super::*;
use crate::app::{AccountCtx, App};
use crate::handler;
use crate::imap::{Role, imap_date};
use crate::mail::{Origin, Summary};
use crate::mcp::{Tool, ToolOutput};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

/// Headers of at most this many messages are scanned per folder.
const SCAN_CAP: usize = 5000;
const CHUNK: usize = 500;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "insights",
        title: "Mailbox insights",
        description: "Statistics from message headers. report=overview: volume per day and weekday, unread/flagged counts, \
            people vs mailing lists vs automated mail, top senders and domains for `folder` (default inbox), plus what you sent \
            in the same period. report=contacts: the people you exchange mail with (received from + sent to), with counts and \
            last contact; `query` filters by name or address. Scans at most 5000 messages per folder."
            .into(),
        input_schema: object(
            json!({
                "account": s_str(ACCOUNT_DESC),
                "report": s_enum("Which report", &["overview", "contacts"], "overview"),
                "folder": s_str("overview: folder path or role (default inbox)"),
                "since": s_str("Start of the period: YYYY-MM-DD, RFC 3339 or e.g. 30d (default 30d; contacts 1y)"),
                "top": s_int("How many top entries to list", 1, 100, 10),
                "query": s_str("contacts: only names/addresses containing this"),
                "include_automated": s_bool("contacts: include no-reply / automated senders", false),
            }),
            &[],
        ),
        output_schema: None,
        hints: (true, false, true, true),
        handler: handler!(insights),
    }]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    account: Option<String>,
    #[serde(default = "overview")]
    report: String,
    folder: Option<String>,
    since: Option<String>,
    #[serde(default = "ten")]
    top: usize,
    query: Option<String>,
    #[serde(default)]
    include_automated: bool,
}
fn overview() -> String {
    "overview".into()
}
fn ten() -> usize {
    10
}

/// Headers of messages in `folder` since `since`, newest first; bool = truncated.
async fn scan(
    ctx: &AccountCtx,
    folder: &str,
    since: chrono::NaiveDate,
) -> Result<(Vec<Summary>, bool)> {
    let mut conn = ctx.imap.conn().await?;
    let (sel, mut uids) = conn
        .search(folder, &format!("SINCE {} UNDELETED", imap_date(since)))
        .await?;
    let truncated = uids.len() > SCAN_CAP;
    uids.truncate(SCAN_CAP);
    let mut out = Vec::with_capacity(uids.len());
    for chunk in uids.chunks(CHUNK) {
        out.extend(conn.summaries(&sel, chunk, false).await?);
    }
    Ok((out, truncated))
}

fn day(s: &Summary) -> Option<chrono::NaiveDate> {
    s.date
        .as_deref()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
        .map(|d| d.date_naive())
}

fn top_n<K: Clone + Ord>(m: &HashMap<K, usize>, n: usize) -> Vec<(K, usize)> {
    let mut v: Vec<(K, usize)> = m.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

pub struct Overview {
    pub text: String,
    pub json: Value,
}

/// Pure aggregation, kept separate from IMAP for testing.
pub fn summarize(received: &[Summary], sent: &[Summary], me: &str, top: usize) -> Overview {
    let mut senders: HashMap<String, usize> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut domains: HashMap<String, usize> = HashMap::new();
    let mut per_day: BTreeMap<chrono::NaiveDate, usize> = BTreeMap::new();
    let mut weekday = [0usize; 7];
    let (mut unread, mut flagged, mut attach, mut bytes) = (0, 0, 0, 0u64);
    let mut origin: BTreeMap<&str, usize> = BTreeMap::new();
    for s in received {
        if !s.flags.seen {
            unread += 1;
        }
        if s.flags.flagged {
            flagged += 1;
        }
        if s.attachments {
            attach += 1;
        }
        bytes += s.size as u64;
        *origin
            .entry(match s.origin {
                Origin::Person => "people",
                Origin::List => "lists",
                Origin::Automated => "automated",
            })
            .or_default() += 1;
        if let Some(f) = &s.from {
            let e = f.email.to_lowercase();
            if let Some(n) = &f.name {
                names.entry(e.clone()).or_insert_with(|| n.clone());
            }
            if let Some(d) = e.rsplit_once('@').map(|x| x.1.to_string()) {
                *domains.entry(d).or_default() += 1;
            }
            *senders.entry(e).or_default() += 1;
        }
        if let Some(d) = day(s) {
            *per_day.entry(d).or_default() += 1;
            use chrono::Datelike;
            weekday[d.weekday().num_days_from_monday() as usize] += 1;
        }
    }
    let mut recipients: HashMap<String, usize> = HashMap::new();
    for s in sent {
        for t in &s.to {
            if !t.email.eq_ignore_ascii_case(me) {
                *recipients.entry(t.email.to_lowercase()).or_default() += 1;
            }
        }
    }
    let label = |e: &str| match names.get(e) {
        Some(n) => format!("{n} <{e}>"),
        None => e.to_string(),
    };
    let top_senders = top_n(&senders, top);
    let top_domains = top_n(&domains, top);
    let top_recipients = top_n(&recipients, top);
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

    let mut t = String::new();
    let _ = writeln!(
        t,
        "Received {} message(s) ({}), {unread} unread, {flagged} flagged, {attach} with attachments.",
        received.len(),
        super::read::human_size(bytes)
    );
    let _ = writeln!(
        t,
        "Mix: {}",
        origin
            .iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if !per_day.is_empty() {
        let days = per_day.len().max(1);
        let busiest = per_day.iter().max_by_key(|(_, c)| **c).expect("non-empty");
        let _ = writeln!(
            t,
            "Per active day: {:.1} on average; busiest {} ({}).",
            received.len() as f64 / days as f64,
            busiest.0,
            busiest.1
        );
        let _ = writeln!(
            t,
            "By weekday: {}",
            DAYS.iter()
                .zip(weekday)
                .map(|(d, c)| format!("{d} {c}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !top_senders.is_empty() {
        let _ = writeln!(t, "\nTop senders:");
        for (e, c) in &top_senders {
            let _ = writeln!(t, "  {c:>4}  {}", label(e));
        }
        let _ = writeln!(t, "\nTop sender domains:");
        for (d, c) in &top_domains {
            let _ = writeln!(t, "  {c:>4}  {d}");
        }
    }
    let _ = writeln!(t, "\nSent {} message(s) in the same period.", sent.len());
    if !top_recipients.is_empty() {
        let _ = writeln!(t, "Top recipients:");
        for (e, c) in &top_recipients {
            let _ = writeln!(t, "  {c:>4}  {e}");
        }
    }
    let json = json!({
        "received": received.len(), "unread": unread, "flagged": flagged, "with_attachments": attach, "bytes": bytes,
        "origin": origin, "per_day": per_day.iter().map(|(d, c)| (d.to_string(), *c)).collect::<BTreeMap<_, _>>(),
        "weekday": DAYS.iter().zip(weekday).map(|(d, c)| (d.to_string(), c)).collect::<BTreeMap<_, _>>(),
        "top_senders": top_senders.iter().map(|(e, c)| json!({"email": e, "name": names.get(e), "count": c})).collect::<Vec<_>>(),
        "top_domains": top_domains.iter().map(|(d, c)| json!({"domain": d, "count": c})).collect::<Vec<_>>(),
        "sent": sent.len(),
        "top_recipients": top_recipients.iter().map(|(e, c)| json!({"email": e, "count": c})).collect::<Vec<_>>(),
    });
    Overview {
        text: t.trim_end().to_string(),
        json,
    }
}

#[derive(Default, serde::Serialize)]
pub struct Contact {
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub received: usize,
    pub sent: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

pub fn contacts(
    received: &[Summary],
    sent: &[Summary],
    me: &str,
    query: Option<&str>,
    automated: bool,
) -> Vec<Contact> {
    let mut map: HashMap<String, Contact> = HashMap::new();
    let mut touch = |a: &crate::mail::Addr, date: &Option<String>, inbound: bool| {
        let e = a.email.to_lowercase();
        if e.is_empty() || e.eq_ignore_ascii_case(me) {
            return;
        }
        let c = map.entry(e.clone()).or_insert_with(|| Contact {
            email: e,
            ..Default::default()
        });
        if c.name.is_none() {
            c.name = a.name.clone().filter(|n| !n.is_empty());
        }
        if inbound {
            c.received += 1;
        } else {
            c.sent += 1;
        }
        if date.as_deref() > c.last.as_deref() {
            c.last = date.clone();
        }
    };
    for s in received {
        if !automated && s.origin != Origin::Person {
            continue;
        }
        if let Some(f) = &s.from {
            touch(f, &s.date, true);
        }
    }
    for s in sent {
        for t in &s.to {
            touch(t, &s.date, false);
        }
    }
    let q = query.map(str::to_lowercase);
    let mut v: Vec<Contact> = map
        .into_values()
        .filter(|c| {
            q.as_deref().is_none_or(|q| {
                c.email.contains(q)
                    || c.name
                        .as_deref()
                        .is_some_and(|n| n.to_lowercase().contains(q))
            })
        })
        .collect();
    // People you write to matter more than people who write to you.
    v.sort_by(|a, b| {
        (b.sent * 2 + b.received)
            .cmp(&(a.sent * 2 + a.received))
            .then(b.last.cmp(&a.last))
    });
    v
}

async fn insights(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: Args = args(v)?;
    let ctx = app.account_or_default(a.account.as_deref())?;
    let default_since = if a.report == "contacts" { "1y" } else { "30d" };
    let since = parse_when(a.since.as_deref().unwrap_or(default_since))?.date_naive();
    let me = ctx.cfg.address.clone();
    let (inbox_path, sent_path) = {
        let mut conn = ctx.imap.conn().await?;
        let inbox = match &a.folder {
            Some(f) if a.report == "overview" => conn.resolve_folder(f).await?,
            _ => "INBOX".to_string(),
        };
        (inbox, conn.folder_for(Role::Sent).await?)
    };
    let (received, trunc_r) = scan(ctx, &inbox_path, since).await?;
    let (sent, trunc_s) = match &sent_path {
        Some(p) if *p != inbox_path => scan(ctx, p, since).await?,
        _ => (vec![], false),
    };
    let mut head = format!("{} · {inbox_path}", ctx.cfg.id);
    if let Some(p) = &sent_path {
        let _ = write!(head, " + {p}");
    }
    let _ = write!(head, " · since {since}");
    if trunc_r || trunc_s {
        let _ = write!(
            head,
            " (only the newest {SCAN_CAP} per folder were scanned)"
        );
    }
    match a.report.as_str() {
        "overview" => {
            let o = summarize(&received, &sent, &me, a.top.clamp(1, 100));
            Ok(ToolOutput::with_json(
                format!("{head}\n\n{}", o.text),
                o.json,
            ))
        }
        "contacts" => {
            let list = contacts(
                &received,
                &sent,
                &me,
                a.query.as_deref(),
                a.include_automated,
            );
            let total = list.len();
            let shown: Vec<&Contact> = list.iter().take(a.top.clamp(1, 100)).collect();
            let mut t = format!(
                "{head}\n{total} contact(s){}\n",
                if total > shown.len() {
                    format!(", top {}", shown.len())
                } else {
                    String::new()
                }
            );
            for c in &shown {
                let who = match &c.name {
                    Some(n) => format!("{n} <{}>", c.email),
                    None => c.email.clone(),
                };
                let last = c
                    .last
                    .as_deref()
                    .map(|d| &d[..10.min(d.len())])
                    .unwrap_or("?");
                let _ = writeln!(
                    t,
                    "  {who} — {} received, {} sent, last {last}",
                    c.received, c.sent
                );
            }
            Ok(ToolOutput::with_json(
                t.trim_end().to_string(),
                json!({"total": total, "contacts": shown}),
            ))
        }
        other => bail!("unknown report '{other}' (overview, contacts)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{Addr, Flags};

    fn s(from: &str, to: &str, date: &str, origin: Origin, seen: bool) -> Summary {
        Summary {
            reference: "a:INBOX:1:1".into(),
            date: Some(date.into()),
            from: Some(Addr {
                name: Some(from.split('@').next().unwrap().into()),
                email: from.into(),
            }),
            to: vec![Addr {
                name: None,
                email: to.into(),
            }],
            subject: "x".into(),
            flags: Flags {
                seen,
                ..Default::default()
            },
            size: 100,
            attachments: false,
            origin,
            snippet: None,
            sort_key: 0,
        }
    }

    #[test]
    fn overview_counts() {
        let rec = vec![
            s(
                "ann@a.org",
                "me@x",
                "2026-03-02T10:00:00Z",
                Origin::Person,
                false,
            ),
            s(
                "ann@a.org",
                "me@x",
                "2026-03-02T11:00:00Z",
                Origin::Person,
                true,
            ),
            s(
                "news@list.org",
                "me@x",
                "2026-03-03T11:00:00Z",
                Origin::List,
                true,
            ),
        ];
        let sent = vec![s(
            "me@x",
            "bob@b.org",
            "2026-03-03T12:00:00Z",
            Origin::Person,
            true,
        )];
        let o = summarize(&rec, &sent, "me@x", 5);
        assert_eq!(o.json["received"], 3);
        assert_eq!(o.json["unread"], 1);
        assert_eq!(o.json["top_senders"][0]["email"], "ann@a.org");
        assert_eq!(o.json["top_senders"][0]["count"], 2);
        assert_eq!(o.json["weekday"]["Mon"], 2);
        assert_eq!(o.json["top_recipients"][0]["email"], "bob@b.org");
        assert!(o.text.contains("busiest 2026-03-02 (2)"));
    }

    #[test]
    fn contact_ranking() {
        let rec = vec![
            s(
                "ann@a.org",
                "me@x",
                "2026-03-02T10:00:00Z",
                Origin::Person,
                true,
            ),
            s(
                "ann@a.org",
                "me@x",
                "2026-03-05T10:00:00Z",
                Origin::Person,
                true,
            ),
            s(
                "noreply@shop.com",
                "me@x",
                "2026-03-02T10:00:00Z",
                Origin::Automated,
                true,
            ),
        ];
        let sent = vec![
            s(
                "me@x",
                "bob@b.org",
                "2026-03-03T12:00:00Z",
                Origin::Person,
                true
            );
            2
        ];
        let c = contacts(&rec, &sent, "me@x", None, false);
        assert_eq!(
            c.iter().map(|c| c.email.as_str()).collect::<Vec<_>>(),
            vec!["bob@b.org", "ann@a.org"]
        );
        assert_eq!(c[1].last.as_deref(), Some("2026-03-05T10:00:00Z"));
        assert_eq!(contacts(&rec, &sent, "me@x", None, true).len(), 3);
        assert_eq!(contacts(&rec, &sent, "me@x", Some("ANN"), false).len(), 1);
    }
}
