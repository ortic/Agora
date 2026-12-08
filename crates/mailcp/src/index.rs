//! Local full-text index (SQLite + FTS5) over selected folders, kept in step
//! with the server by periodic sync. The server stays the source of truth:
//! hits carry ordinary refs, and anything changed is re-checked on use.

use crate::app::{AccountCtx, App};
use crate::config::IndexConfig;
use crate::mail::{Addr, Flags, Message, MsgRef, Origin, Summary, rfc3339};
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// New messages fetched per IMAP round trip; the account connection is
/// released between chunks so tools are not starved during a long sync.
const CHUNK: usize = 25;
/// New messages per folder per sync run; the rest follow in later runs.
const PER_RUN: usize = 2000;
const BODY_CHARS: usize = 50_000;
/// Renewed after every chunk, so a short lease is enough.
const LEASE_SECS: i64 = 120;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS folders(
    account TEXT NOT NULL, path TEXT NOT NULL, uidvalidity INTEGER NOT NULL,
    synced INTEGER, pending INTEGER NOT NULL DEFAULT 0, error TEXT,
    PRIMARY KEY(account, path));
CREATE TABLE IF NOT EXISTS messages(
    id INTEGER PRIMARY KEY, account TEXT NOT NULL, folder TEXT NOT NULL,
    uidvalidity INTEGER NOT NULL, uid INTEGER NOT NULL, date INTEGER,
    sender TEXT, recipients TEXT, subject TEXT NOT NULL, flags TEXT NOT NULL,
    size INTEGER NOT NULL, attachments INTEGER NOT NULL, origin TEXT NOT NULL,
    snippet TEXT, message_id TEXT, full INTEGER NOT NULL,
    UNIQUE(account, folder, uid));
CREATE INDEX IF NOT EXISTS messages_date ON messages(date);
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(subject, people, body, tokenize = 'unicode61 remove_diacritics 2');
CREATE TABLE IF NOT EXISTS lease(name TEXT PRIMARY KEY, owner TEXT NOT NULL, expires INTEGER NOT NULL);
";

pub struct Index {
    db: Mutex<Connection>,
    pub config: IndexConfig,
    pub wake: Notify,
    owner: String,
}

#[derive(Debug, Default, Serialize)]
pub struct SyncStats {
    pub added: usize,
    pub removed: usize,
    pub flag_updates: usize,
    pub pending: usize,
}

#[derive(Debug, Serialize)]
pub struct FolderStatus {
    pub account: String,
    pub folder: String,
    pub messages: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced: Option<String>,
    pub pending: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct Query {
    pub text: Option<String>,
    pub any: bool,
    pub account: Option<String>,
    pub folder: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub from: Option<String>,
    pub unread: Option<bool>,
    pub flagged: Option<bool>,
    pub has_attachments: Option<bool>,
    pub by_date: bool,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    #[serde(flatten)]
    pub summary: Summary,
    /// Matching passage with [hits] marked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

/// Turn user text into a safe FTS5 query: every term quoted (no operator
/// injection), `"phrases"` kept, `term*` as prefix, `subject:`/`from:`/`to:`
/// as column filters. Terms are ANDed unless `any`.
pub fn fts_query(input: &str, any: bool) -> Option<String> {
    let mut terms = Vec::new();
    let mut rest = input.trim();
    while !rest.is_empty() {
        let (raw, next) = if let Some(r) = rest.strip_prefix('"') {
            match r.find('"') {
                Some(end) => (&r[..end], &r[end + 1..]),
                None => (r, ""),
            }
        } else {
            match rest.find(char::is_whitespace) {
                Some(end) => (&rest[..end], &rest[end..]),
                None => (rest, ""),
            }
        };
        rest = next.trim_start();
        let (column, word) = match raw.split_once(':') {
            Some((c, w))
                if matches!(c.to_ascii_lowercase().as_str(), "subject" | "from" | "to")
                    && !w.is_empty() =>
            {
                (
                    Some(if c.eq_ignore_ascii_case("subject") {
                        "subject"
                    } else {
                        "people"
                    }),
                    w,
                )
            }
            _ => (None, raw),
        };
        let (word, prefix) = match word.strip_suffix('*') {
            Some(w) => (w, true),
            None => (word, false),
        };
        let clean: String = word.chars().filter(|c| *c != '"').collect();
        if clean.trim().is_empty() {
            continue;
        }
        let mut t = format!("\"{}\"", clean.trim());
        if prefix {
            t.push('*');
        }
        if let Some(c) = column {
            t = format!("{c} : {t}");
        }
        terms.push(t);
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(if any { " OR " } else { " " }))
    }
}

fn origin_str(o: Origin) -> &'static str {
    match o {
        Origin::Person => "person",
        Origin::List => "list",
        Origin::Automated => "automated",
    }
}

/// Whether the process named in a lease owner ("pid:uuid") still runs.
/// Only checkable where /proc exists; elsewhere the lease simply expires.
fn owner_alive(owner: &str) -> bool {
    let Some(pid) = owner
        .split_once(':')
        .and_then(|(p, _)| p.parse::<u32>().ok())
    else {
        return true;
    };
    let proc = Path::new("/proc");
    !proc.is_dir() || proc.join(pid.to_string()).exists()
}

fn json<T: serde::de::DeserializeOwned>(s: Option<String>) -> Option<T> {
    s.and_then(|s| serde_json::from_str(&s).ok())
}

fn row_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<Summary> {
    let account: String = r.get("account")?;
    let folder: String = r.get("folder")?;
    let reference = MsgRef {
        account,
        folder,
        uidvalidity: r.get("uidvalidity")?,
        uid: r.get("uid")?,
    };
    let date: Option<i64> = r.get("date")?;
    let flags: Option<Flags> = json(r.get("flags")?);
    let origin: String = r.get("origin")?;
    Ok(Summary {
        reference: reference.to_string(),
        date: date
            .and_then(|d| DateTime::from_timestamp(d, 0))
            .map(rfc3339),
        from: json(r.get("sender")?),
        to: json(r.get::<_, Option<String>>("recipients")?).unwrap_or_default(),
        subject: r.get("subject")?,
        flags: flags.unwrap_or_default(),
        size: r.get("size")?,
        attachments: r.get("attachments")?,
        origin: match origin.as_str() {
            "list" => Origin::List,
            "automated" => Origin::Automated,
            _ => Origin::Person,
        },
        snippet: r.get("snippet")?,
        sort_key: date.unwrap_or(0),
    })
}

impl Index {
    pub fn open(config: IndexConfig) -> Result<Index> {
        let path = config.db_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let db = Self::connect(&path)?;
        let owner = format!("{}:{}", std::process::id(), uuid::Uuid::new_v4().simple());
        Ok(Index {
            db: Mutex::new(db),
            config,
            wake: Notify::new(),
            owner,
        })
    }

    fn connect(path: &Path) -> Result<Connection> {
        let db = Connection::open(path)
            .with_context(|| format!("cannot open index {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(SCHEMA)
            .context("creating index schema (does this SQLite have FTS5?)")?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn in_memory() -> Index {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let config = IndexConfig {
            folders: vec![],
            since: "1y".into(),
            sync_minutes: 15,
            body_kb: 1024,
            path: None,
        };
        Index {
            db: Mutex::new(db),
            config,
            wake: Notify::new(),
            owner: "test".into(),
        }
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take or renew the sync lease shared by all processes using this file.
    pub fn acquire_lease(&self) -> Result<bool> {
        let now = Utc::now().timestamp();
        let db = self.db();
        // A holder that has exited (crash, client closed stdin) frees the lease at once.
        let holder: Option<String> = db
            .query_row("SELECT owner FROM lease WHERE name = 'sync'", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(h) = holder
            && h != self.owner
            && !owner_alive(&h)
        {
            db.execute(
                "DELETE FROM lease WHERE name = 'sync' AND owner = ?1",
                params![h],
            )?;
        }
        let n = db.execute(
            "INSERT INTO lease(name, owner, expires) VALUES('sync', ?1, ?2)
             ON CONFLICT(name) DO UPDATE SET owner = excluded.owner, expires = excluded.expires
             WHERE lease.expires < ?3 OR lease.owner = excluded.owner",
            params![self.owner, now + LEASE_SECS, now],
        )?;
        Ok(n == 1)
    }

    pub fn release_lease(&self) {
        let _ = self.db().execute(
            "DELETE FROM lease WHERE name = 'sync' AND owner = ?1",
            params![self.owner],
        );
    }

    /// Record (or reset, on UIDVALIDITY change) the folder; returns cached UIDs.
    fn begin_folder(
        &self,
        account: &str,
        folder: &str,
        uidvalidity: u32,
    ) -> Result<HashMap<u32, String>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let stored: Option<u32> = tx
            .query_row(
                "SELECT uidvalidity FROM folders WHERE account = ?1 AND path = ?2",
                params![account, folder],
                |r| r.get(0),
            )
            .optional()?;
        if stored.is_some_and(|v| v != uidvalidity) {
            tracing::info!("index: UIDVALIDITY of {account}/{folder} changed; re-indexing");
            tx.execute(
                "DELETE FROM fts WHERE rowid IN (SELECT id FROM messages WHERE account = ?1 AND folder = ?2)",
                params![account, folder],
            )?;
            tx.execute(
                "DELETE FROM messages WHERE account = ?1 AND folder = ?2",
                params![account, folder],
            )?;
        }
        tx.execute(
            "INSERT INTO folders(account, path, uidvalidity) VALUES(?1, ?2, ?3)
             ON CONFLICT(account, path) DO UPDATE SET uidvalidity = excluded.uidvalidity",
            params![account, folder, uidvalidity],
        )?;
        let mut cached = HashMap::new();
        {
            let mut st =
                tx.prepare("SELECT uid, flags FROM messages WHERE account = ?1 AND folder = ?2")?;
            let rows = st.query_map(params![account, folder], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (uid, flags) = row?;
                cached.insert(uid, flags);
            }
        }
        tx.commit()?;
        Ok(cached)
    }

    /// Drop vanished messages and refresh changed flags.
    fn reconcile(
        &self,
        account: &str,
        folder: &str,
        cached: &HashMap<u32, String>,
        present: &[(u32, Flags)],
    ) -> Result<(usize, usize)> {
        let live: HashMap<u32, String> = present
            .iter()
            .map(|(u, f)| (*u, serde_json::to_string(f).unwrap_or_default()))
            .collect();
        let mut db = self.db();
        let tx = db.transaction()?;
        let (mut removed, mut updated) = (0, 0);
        for (uid, flags) in cached {
            match live.get(uid) {
                None => {
                    tx.execute(
                        "DELETE FROM fts WHERE rowid = (SELECT id FROM messages WHERE account = ?1 AND folder = ?2 AND uid = ?3)",
                        params![account, folder, uid],
                    )?;
                    tx.execute(
                        "DELETE FROM messages WHERE account = ?1 AND folder = ?2 AND uid = ?3",
                        params![account, folder, uid],
                    )?;
                    removed += 1;
                }
                Some(now) if now != flags => {
                    tx.execute(
                        "UPDATE messages SET flags = ?4 WHERE account = ?1 AND folder = ?2 AND uid = ?3",
                        params![account, folder, uid, now],
                    )?;
                    updated += 1;
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok((removed, updated))
    }

    fn insert(
        &self,
        account: &str,
        folder: &str,
        uidvalidity: u32,
        items: &[crate::imap::Indexed],
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for it in items {
            let r = MsgRef {
                account: account.into(),
                folder: folder.into(),
                uidvalidity,
                uid: it.uid,
            };
            let s = Summary::from_headers(
                &r,
                &it.raw,
                it.flags.clone(),
                it.size,
                it.internal,
                it.full.then_some(&it.raw[..]),
            );
            let m = Message::parse(&r, &it.raw, it.flags.clone()).ok();
            let body = m
                .as_ref()
                .filter(|_| it.full)
                .map(|m| crate::mail::cap(&m.text, BODY_CHARS))
                .unwrap_or_default();
            let people: Vec<String> = s
                .from
                .iter()
                .chain(&s.to)
                .chain(m.as_ref().map(|m| m.cc.as_slice()).unwrap_or(&[]))
                .map(|a: &Addr| format!("{} {}", a.name.as_deref().unwrap_or(""), a.email))
                .collect();
            tx.execute(
                "INSERT INTO messages(account, folder, uidvalidity, uid, date, sender, recipients, subject, flags, size,
                                      attachments, origin, snippet, message_id, full)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(account, folder, uid) DO NOTHING",
                params![
                    account,
                    folder,
                    uidvalidity,
                    it.uid,
                    (s.sort_key != 0).then_some(s.sort_key),
                    s.from.as_ref().map(|f| serde_json::to_string(f).unwrap_or_default()),
                    serde_json::to_string(&s.to)?,
                    s.subject,
                    serde_json::to_string(&s.flags)?,
                    s.size,
                    s.attachments,
                    origin_str(s.origin),
                    s.snippet,
                    m.as_ref().and_then(|m| m.message_id.clone()),
                    it.full,
                ],
            )?;
            if tx.changes() == 1 {
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO fts(rowid, subject, people, body) VALUES(?1, ?2, ?3, ?4)",
                    params![id, s.subject, people.join(" "), body],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn prune_before(&self, account: &str, folder: &str, cutoff: i64) -> Result<usize> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM fts WHERE rowid IN (SELECT id FROM messages WHERE account = ?1 AND folder = ?2 AND date < ?3)",
            params![account, folder, cutoff],
        )?;
        let n = tx.execute(
            "DELETE FROM messages WHERE account = ?1 AND folder = ?2 AND date < ?3",
            params![account, folder, cutoff],
        )?;
        tx.commit()?;
        Ok(n)
    }

    fn finish_folder(
        &self,
        account: &str,
        folder: &str,
        pending: usize,
        error: Option<String>,
    ) -> Result<()> {
        self.db().execute(
            "UPDATE folders SET synced = CASE WHEN ?4 IS NULL THEN ?3 ELSE synced END, pending = ?5, error = ?4
             WHERE account = ?1 AND path = ?2",
            params![account, folder, Utc::now().timestamp(), error, pending as i64],
        )?;
        Ok(())
    }

    /// One sync pass over one folder.
    pub async fn sync_folder(
        &self,
        ctx: &AccountCtx,
        folder: &str,
        since: NaiveDate,
    ) -> Result<SyncStats> {
        let account = ctx.cfg.id.as_str();
        let (sel, present) = ctx.imap.conn().await?.flags_all(folder).await?;
        let cached = self.begin_folder(account, folder, sel.uidvalidity)?;
        let (removed, flag_updates) = self.reconcile(account, folder, &cached, &present)?;
        let cutoff = since
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp();
        let pruned = self.prune_before(account, folder, cutoff)?;
        let wanted: Vec<u32> = {
            let (_, recent) = ctx
                .imap
                .conn()
                .await?
                .search(folder, &format!("SINCE {}", crate::imap::imap_date(since)))
                .await?;
            let have: HashSet<u32> = cached.keys().copied().collect();
            recent.into_iter().filter(|u| !have.contains(u)).collect()
        };
        let pending = wanted.len().saturating_sub(PER_RUN);
        let mut added = 0;
        for chunk in wanted
            .iter()
            .take(PER_RUN)
            .copied()
            .collect::<Vec<_>>()
            .chunks(CHUNK)
        {
            let items = ctx
                .imap
                .conn()
                .await?
                .fetch_for_index(folder, chunk, self.config.body_kb * 1024)
                .await?;
            self.insert(account, folder, sel.uidvalidity, &items)?;
            added += items.len();
            if !self.acquire_lease()? {
                return Err(anyhow!("sync lease lost"));
            }
        }
        self.finish_folder(account, folder, pending, None)?;
        Ok(SyncStats {
            added,
            removed: removed + pruned,
            flag_updates,
            pending,
        })
    }

    /// Sync every configured folder of every account (or one account).
    pub async fn sync_all(&self, app: &App, only: Option<&str>) -> Result<Vec<String>> {
        if !self.acquire_lease()? {
            return Ok(vec!["another process is syncing the index".into()]);
        }
        let since = crate::tools::parse_when(&self.config.since)?.date_naive();
        let mut lines = Vec::new();
        for (id, ctx) in &app.accounts {
            if only.is_some_and(|o| o != id) {
                continue;
            }
            let mut seen = HashSet::new();
            for spec in &self.config.folders {
                let path = match ctx.imap.conn().await {
                    Ok(mut c) => match c.resolve_folder(spec).await {
                        Ok(p) => p,
                        Err(_) => continue, // e.g. no Archive folder on this account
                    },
                    Err(e) => {
                        lines.push(format!("{id}: cannot connect: {e:#}"));
                        break;
                    }
                };
                if !seen.insert(path.clone()) {
                    continue;
                }
                match self.sync_folder(ctx, &path, since).await {
                    Ok(s) => lines.push(format!(
                        "{id}/{path}: +{} −{} ~{}{}",
                        s.added,
                        s.removed,
                        s.flag_updates,
                        if s.pending > 0 {
                            format!(" ({} still to fetch)", s.pending)
                        } else {
                            String::new()
                        }
                    )),
                    Err(e) => {
                        let _ = self.finish_folder(id, &path, 0, Some(format!("{e:#}")));
                        lines.push(format!("{id}/{path}: FAILED: {e:#}"));
                    }
                }
            }
        }
        self.release_lease();
        Ok(lines)
    }

    pub fn status(&self) -> Result<Vec<FolderStatus>> {
        let db = self.db();
        let mut st = db.prepare(
            "SELECT f.account, f.path, f.synced, f.pending, f.error,
                    (SELECT COUNT(*) FROM messages m WHERE m.account = f.account AND m.folder = f.path)
             FROM folders f ORDER BY f.account, f.path",
        )?;
        let rows = st.query_map([], |r| {
            Ok(FolderStatus {
                account: r.get(0)?,
                folder: r.get(1)?,
                synced: r
                    .get::<_, Option<i64>>(2)?
                    .and_then(|t| DateTime::from_timestamp(t, 0))
                    .map(rfc3339),
                pending: r.get(3)?,
                error: r.get(4)?,
                messages: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Run a query; returns (total matches, page of hits).
    pub fn search(&self, q: &Query) -> Result<(usize, Vec<Hit>)> {
        let fts = q.text.as_deref().and_then(|t| fts_query(t, q.any));
        let mut filters: Vec<String> = Vec::new();
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut add = |sql: &str, v: Box<dyn rusqlite::ToSql>| {
            args.push(v);
            filters.push(sql.replace('?', &format!("?{}", args.len())));
        };
        if let Some(f) = &fts {
            add("fts MATCH ?", Box::new(f.clone()));
        }
        if let Some(a) = &q.account {
            add("m.account = ?", Box::new(a.clone()));
        }
        if let Some(f) = &q.folder {
            add("m.folder = ?", Box::new(f.clone()));
        }
        if let Some(d) = q.since {
            add("m.date >= ?", Box::new(d.timestamp()));
        }
        if let Some(d) = q.until {
            add("m.date < ?", Box::new(d.timestamp()));
        }
        if let Some(f) = &q.from {
            add(
                "lower(m.sender) LIKE ? ESCAPE '\\'",
                Box::new(format!(
                    "%{}%",
                    f.to_lowercase()
                        .replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                )),
            );
        }
        if let Some(u) = q.unread {
            add("(json_extract(m.flags, '$.seen') = 0) = ?", Box::new(u));
        }
        if let Some(f) = q.flagged {
            add("json_extract(m.flags, '$.flagged') = ?", Box::new(f));
        }
        if let Some(a) = q.has_attachments {
            add("m.attachments = ?", Box::new(a));
        }
        let from = if fts.is_some() {
            "fts JOIN messages m ON m.id = fts.rowid"
        } else {
            "messages m"
        };
        let wher = if filters.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", filters.join(" AND "))
        };
        let order = if fts.is_some() && !q.by_date {
            "bm25(fts, 6.0, 3.0, 1.0), m.date DESC"
        } else {
            "m.date DESC"
        };
        let excerpt = if fts.is_some() {
            "snippet(fts, 2, '[', ']', '…', 14)"
        } else {
            "NULL"
        };
        let db = self.db();
        let refs: Vec<&dyn rusqlite::ToSql> = args.iter().map(|b| b.as_ref()).collect();
        let total: i64 = db
            .query_row(
                &format!("SELECT COUNT(*) FROM {from} {wher}"),
                refs.as_slice(),
                |r| r.get(0),
            )
            .map_err(|e| anyhow!("search failed: {e}"))?;
        let sql = format!(
            "SELECT m.*, {excerpt} AS excerpt FROM {from} {wher} ORDER BY {order} LIMIT {} OFFSET {}",
            q.limit.max(1),
            q.offset
        );
        let mut st = db.prepare(&sql)?;
        let hits = st
            .query_map(refs.as_slice(), |r| {
                let excerpt: Option<String> = r.get("excerpt")?;
                Ok(Hit {
                    summary: row_summary(r)?,
                    excerpt: excerpt.filter(|e| e.contains('[')),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((total as usize, hits))
    }
}

/// Background sync loop for `serve`.
pub async fn worker(app: Arc<App>, index: Arc<Index>) {
    let every = std::time::Duration::from_secs(index.config.sync_minutes.max(1) * 60);
    loop {
        match index.sync_all(&app, None).await {
            Ok(lines) => lines.iter().for_each(|l| tracing::info!("index: {l}")),
            Err(e) => tracing::warn!("index sync: {e:#}"),
        }
        // Continue soon if a big mailbox is still being backfilled.
        let backlog = index
            .status()
            .map(|s| s.iter().any(|f| f.pending > 0))
            .unwrap_or(false);
        let wait = if backlog {
            std::time::Duration::from_secs(5)
        } else {
            every
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = index.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::Indexed;

    fn item(uid: u32, subject: &str, from: &str, body: &str, seen: bool) -> Indexed {
        let raw = format!(
            "From: {from}\r\nTo: Me <me@x.org>\r\nSubject: {subject}\r\nDate: Mon, 2 Mar 2026 10:0{uid}:00 +0000\r\nMessage-ID: <{uid}@x>\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
        );
        Indexed {
            uid,
            flags: Flags {
                seen,
                ..Default::default()
            },
            size: raw.len() as u32,
            internal: None,
            raw: raw.into_bytes(),
            full: true,
        }
    }

    fn q(text: &str) -> Query {
        Query {
            text: Some(text.into()),
            limit: 10,
            ..Default::default()
        }
    }

    #[test]
    fn query_building() {
        assert_eq!(
            fts_query("hello world", false).unwrap(),
            "\"hello\" \"world\""
        );
        assert_eq!(
            fts_query("\"exact phrase\" inv*", true).unwrap(),
            "\"exact phrase\" OR \"inv\"*"
        );
        assert_eq!(
            fts_query("subject:plan from:ann", false).unwrap(),
            "subject : \"plan\" people : \"ann\""
        );
        assert_eq!(
            fts_query("NEAR( a OR b) -c", false).unwrap(),
            "\"NEAR(\" \"a\" \"OR\" \"b)\" \"-c\""
        );
        assert_eq!(fts_query("  \"\" ", false), None);
    }

    #[test]
    fn index_and_search() {
        let ix = Index::in_memory();
        ix.begin_folder("a", "INBOX", 7).unwrap();
        ix.insert("a", "INBOX", 7, &[
            item(1, "Quarterly plan", "Ann <ann@x.org>", "Budget numbers for the Zürich office.", true),
            item(2, "Lunch?", "Bob <bob@y.org>", "Grüße! Pizza or sushi on Friday? No plan yet, but the plan for lunch is simple and we can talk about the plan later.", false),
            item(3, "Re: Quarterly plan", "Bob <bob@y.org>", "Looks fine to me.", true),
        ]).unwrap();
        let (n, hits) = ix.search(&q("plan")).unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            hits[2].summary.reference.split(':').next_back(),
            Some("2"),
            "subject matches outrank a body-only match"
        );
        // diacritics folded both ways
        assert_eq!(ix.search(&q("zurich")).unwrap().0, 1);
        assert_eq!(ix.search(&q("Grüße")).unwrap().0, 1);
        let (_, hits) = ix.search(&q("sushi")).unwrap();
        assert!(hits[0].excerpt.as_deref().unwrap().contains("[sushi]"));
        assert_eq!(ix.search(&q("from:ann")).unwrap().0, 1);
        assert_eq!(ix.search(&q("quart*")).unwrap().0, 2);
        assert_eq!(
            ix.search(&Query {
                unread: Some(true),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .0,
            1
        );
        assert_eq!(
            ix.search(&Query {
                from: Some("BOB@".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .0,
            2
        );
        // hostile input stays a literal search
        assert_eq!(ix.search(&q("\") OR 1=1 --")).unwrap().0, 0);

        // reconcile: uid 2 vanished, uid 1 became flagged
        let cached = ix.begin_folder("a", "INBOX", 7).unwrap();
        let present = vec![
            (
                1,
                Flags {
                    seen: true,
                    flagged: true,
                    ..Default::default()
                },
            ),
            (
                3,
                Flags {
                    seen: true,
                    ..Default::default()
                },
            ),
        ];
        assert_eq!(
            ix.reconcile("a", "INBOX", &cached, &present).unwrap(),
            (1, 1)
        );
        assert_eq!(ix.search(&q("sushi")).unwrap().0, 0);
        assert_eq!(
            ix.search(&Query {
                flagged: Some(true),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .0,
            1
        );
        // UIDVALIDITY change wipes the folder
        assert!(ix.begin_folder("a", "INBOX", 8).unwrap().is_empty());
        assert_eq!(ix.search(&q("quarterly")).unwrap().0, 0);
    }

    #[test]
    fn lease_is_exclusive() {
        let ix = Index::in_memory();
        assert!(ix.acquire_lease().unwrap());
        assert!(ix.acquire_lease().unwrap(), "owner may renew");
        ix.db()
            .execute(
                "UPDATE lease SET owner = ?1",
                [format!("{}:other", std::process::id())],
            )
            .unwrap();
        assert!(
            !ix.acquire_lease().unwrap(),
            "a live holder keeps the lease"
        );
        if Path::new("/proc").is_dir() {
            ix.db()
                .execute("UPDATE lease SET owner = '999999999:gone'", [])
                .unwrap();
            assert!(
                ix.acquire_lease().unwrap(),
                "a dead holder's lease is taken over"
            );
            ix.db()
                .execute(
                    "UPDATE lease SET owner = ?1",
                    [format!("{}:other", std::process::id())],
                )
                .unwrap();
        }
        ix.db().execute("UPDATE lease SET expires = 0", []).unwrap();
        assert!(ix.acquire_lease().unwrap(), "expired lease can be taken");
    }
}
