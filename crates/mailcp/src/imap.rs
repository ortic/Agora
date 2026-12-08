//! IMAP access: one lazily (re)connected session per account, plus the
//! operations the tools need. All commands use UIDs.

use crate::config::{Account, Auth, Security};
use crate::mail::{Flags, Message, MsgRef, Summary};
use crate::mutf7;
use crate::net::Stream;
use crate::oauth::TokenSource;
use anyhow::{Context, Result, anyhow, bail};
use async_imap::types::{Fetch, NameAttribute};
use async_imap::{Client, Session};
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, MutexGuard};

pub type ImapSession = Session<Stream>;

/// Above this size a message is not downloaded whole by `read`.
pub const MAX_FETCH_BYTES: u32 = 40 * 1024 * 1024;
/// Bytes fetched from the start of a message to build a snippet.
const SNIPPET_PREFIX_BYTES: u32 = 8 * 1024;
/// Re-check an idle connection with NOOP before reuse.
const STALE_AFTER: Duration = Duration::from_secs(60);
const FOLDER_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    All,
    Flagged,
}

impl Role {
    /// Folders that only aggregate messages stored elsewhere.
    pub fn is_virtual(self) -> bool {
        matches!(self, Role::All | Role::Flagged)
    }
    pub fn parse(s: &str) -> Option<Role> {
        Some(match s.to_ascii_lowercase().as_str() {
            "inbox" => Role::Inbox,
            "sent" => Role::Sent,
            "drafts" => Role::Drafts,
            "trash" => Role::Trash,
            "junk" | "spam" => Role::Junk,
            "archive" => Role::Archive,
            "all" => Role::All,
            "flagged" | "starred" => Role::Flagged,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub noselect: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unseen: Option<u32>,
}

/// Guess a role from the folder name when the server does not advertise SPECIAL-USE.
/// Only top-level folders, or children of INBOX / `[Gmail]`, qualify — a
/// user's "Projects/Drafts" is not the account's Drafts folder.
fn role_by_name(path: &str) -> Option<Role> {
    if path.eq_ignore_ascii_case("INBOX") {
        return Some(Role::Inbox);
    }
    let (parent, leaf) = match path.rfind(['/', '.']) {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    let parent_ok = parent.is_empty()
        || parent.eq_ignore_ascii_case("INBOX")
        || parent.eq_ignore_ascii_case("[Gmail]")
        || parent.eq_ignore_ascii_case("[Google Mail]");
    if !parent_ok {
        return None;
    }
    let leaf = leaf.to_lowercase();
    Some(match leaf.as_str() {
        "sent" | "sent items" | "sent messages" | "sent mail" | "gesendet"
        | "gesendete elemente" | "gesendete objekte" => Role::Sent,
        "drafts" | "draft" | "entwürfe" => Role::Drafts,
        "trash"
        | "deleted"
        | "deleted items"
        | "deleted messages"
        | "bin"
        | "papierkorb"
        | "gelöschte elemente" => Role::Trash,
        "junk" | "spam" | "junk e-mail" | "junk email" => Role::Junk,
        "archive" | "archives" | "archiv" => Role::Archive,
        "all mail" => Role::All,
        "starred" => Role::Flagged,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
/// A message fetched for the local index.
pub struct Indexed {
    pub uid: u32,
    pub flags: Flags,
    pub size: u32,
    pub internal: Option<DateTime<Utc>>,
    pub raw: Vec<u8>,
    /// Whole message (else headers only).
    pub full: bool,
}

#[derive(Debug, Clone)]
pub struct Selected {
    pub folder: String,
    pub uidvalidity: u32,
    pub exists: u32,
}

#[derive(Default)]
struct Slot {
    session: Option<ImapSession>,
    capabilities: Vec<String>,
    selected: Option<Selected>,
    last_used: Option<Instant>,
    folders: Option<(Instant, Vec<Folder>)>,
    /// Server sends partial-fetch responses our parser cannot read (seen with
    /// GreenMail: no space before the literal); use whole-message snippets.
    no_partial_fetch: bool,
}

/// One account's IMAP endpoint. Cheap to clone.
#[derive(Clone)]
pub struct Imap {
    pub account: Arc<Account>,
    slot: Arc<Mutex<Slot>>,
    tokens: Option<Arc<TokenSource>>,
}

impl Imap {
    pub fn new(account: Arc<Account>, state_dir: &std::path::Path) -> Self {
        let tokens = match &account.auth {
            Auth::Oauth2 { .. } => Some(Arc::new(TokenSource::new(account.clone(), state_dir))),
            Auth::Password { .. } => None,
        };
        Imap {
            account,
            slot: Arc::new(Mutex::new(Slot::default())),
            tokens,
        }
    }

    pub fn tokens(&self) -> Option<Arc<TokenSource>> {
        self.tokens.clone()
    }

    /// Exclusive use of the account's session, connecting if needed.
    pub async fn conn(&self) -> Result<Conn<'_>> {
        let mut slot = self.slot.lock().await;
        let stale = slot.last_used.is_none_or(|t| t.elapsed() > STALE_AFTER);
        if let Some(s) = slot.session.as_mut()
            && stale
            && tokio::time::timeout(Duration::from_secs(15), s.noop())
                .await
                .map_or(true, |r| r.is_err())
        {
            tracing::debug!(account = %self.account.id, "dropping stale IMAP session");
            slot.session = None;
            slot.selected = None;
        }
        if slot.session.is_none() {
            let (session, caps) = self.connect().await?;
            slot.session = Some(session);
            slot.capabilities = caps;
            slot.selected = None;
        }
        slot.last_used = Some(Instant::now());
        Ok(Conn { imap: self, slot })
    }

    /// A fresh, independent session (used by IDLE watchers and connection tests).
    /// A fresh, separate session (with capabilities), e.g. for IDLE.
    pub async fn connect(&self) -> Result<(ImapSession, Vec<String>)> {
        let a = &self.account;
        let host = a.imap.host.as_str();
        let port = a.imap_port();
        let tcp = Stream::connect(host, port).await?;
        let mut client = match a.imap.security {
            Security::Tls => {
                let mut c = Client::new(Stream::tls(tcp, host, a.imap.insecure_skip_verify).await?);
                greeting(&mut c).await?;
                c
            }
            Security::Plain => {
                let mut c = Client::new(Stream::Plain(tcp));
                greeting(&mut c).await?;
                c
            }
            Security::Starttls => {
                let mut c = Client::new(Stream::Plain(tcp));
                greeting(&mut c).await?;
                c.run_command_and_check_ok("STARTTLS", None)
                    .await
                    .context("server refused STARTTLS")?;
                let tcp = c
                    .into_inner()
                    .into_tcp()
                    .expect("plain stream before STARTTLS");
                Client::new(Stream::tls(tcp, host, a.imap.insecure_skip_verify).await?)
            }
        };
        let _ = &mut client;
        let user = a.username().to_string();
        let mut session = match &a.auth {
            Auth::Password { secret, .. } => {
                let pass = crate::config::resolve_secret(secret).await?;
                client
                    .login(&user, &pass)
                    .await
                    .map_err(|(e, _)| anyhow!("IMAP login failed for {user}: {e}"))?
            }
            Auth::Oauth2 { .. } => {
                let token = self
                    .tokens
                    .as_ref()
                    .expect("oauth token source")
                    .access_token()
                    .await?;
                client
                    .authenticate(
                        "XOAUTH2",
                        crate::oauth::XOAuth2 {
                            user: user.clone(),
                            token,
                        },
                    )
                    .await
                    .map_err(|(e, _)| {
                        anyhow!("IMAP XOAUTH2 authentication failed for {user}: {e}")
                    })?
            }
        };
        let caps = session
            .capabilities()
            .await
            .map(|c| c.iter().map(|c| format!("{c:?}")).map(cap_name).collect())
            .unwrap_or_default();
        tracing::info!(account = %a.id, host, "IMAP connected");
        Ok((session, caps))
    }
}

/// Capability Debug output looks like `Atom("IDLE")` / `Imap4rev1` / `Auth("PLAIN")`.
fn cap_name(dbg: String) -> String {
    if let Some(inner) = dbg
        .strip_prefix("Atom(\"")
        .and_then(|s| s.strip_suffix("\")"))
    {
        return inner.to_string();
    }
    if let Some(inner) = dbg
        .strip_prefix("Auth(\"")
        .and_then(|s| s.strip_suffix("\")"))
    {
        return format!("AUTH={inner}");
    }
    if dbg == "Imap4rev1" {
        return "IMAP4rev1".into();
    }
    dbg
}

async fn greeting(c: &mut Client<Stream>) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), c.read_response())
        .await
        .context("timed out waiting for IMAP greeting")?
        .context("reading IMAP greeting")?
        .ok_or_else(|| anyhow!("server closed the connection before greeting"))?;
    Ok(())
}

/// Quote a string for use as an IMAP astring/search key.
/// Rewrite quoted strings holding non-ASCII text as non-synchronizing
/// literals (`{n+}` CRLF bytes, RFC 7888); other text is kept as is.
pub fn literalize(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 16);
    let mut chars = query.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            out.push(c);
            continue;
        }
        let mut value = String::new();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '\\' => value.extend(chars.next()),
                '"' => {
                    closed = true;
                    break;
                }
                _ => value.push(c),
            }
        }
        if closed && !value.is_ascii() {
            out.push_str(&format!("{{{}+}}\r\n{value}", value.len()));
        } else {
            out.push_str(&quote(&value));
        }
    }
    out
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\r' | '\n' => out.push(' '),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// IMAP date (`1-Jan-2026`) for SEARCH SINCE/BEFORE.
pub fn imap_date(d: chrono::NaiveDate) -> String {
    d.format("%-d-%b-%Y").to_string()
}

/// Compact UID set syntax: `1:5,9,12:14`.
pub fn uid_set(uids: &[u32]) -> String {
    let mut v = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start;
        while i + 1 < v.len() && v[i + 1] == end + 1 {
            i += 1;
            end = v[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

pub struct Conn<'a> {
    imap: &'a Imap,
    slot: MutexGuard<'a, Slot>,
}

impl Conn<'_> {
    fn session(&mut self) -> &mut ImapSession {
        self.slot.session.as_mut().expect("connected")
    }

    pub fn account(&self) -> &Account {
        &self.imap.account
    }

    pub fn capabilities(&self) -> &[String] {
        &self.slot.capabilities
    }

    pub fn has_capability(&self, cap: &str) -> bool {
        self.slot
            .capabilities
            .iter()
            .any(|c| c.eq_ignore_ascii_case(cap))
    }

    /// Convert an IMAP error, discarding the session unless it was a plain
    /// NO/BAD (which leaves the connection usable).
    fn fail(&mut self, what: &str, e: async_imap::error::Error) -> anyhow::Error {
        use async_imap::error::Error as E;
        match e {
            E::No(msg) => anyhow!("{what}: server said NO: {}", msg.trim()),
            E::Bad(msg) => anyhow!("{what}: server said BAD: {}", msg.trim()),
            other => {
                self.slot.session = None;
                self.slot.selected = None;
                // Parse errors embed the raw response (message content); keep it short.
                let mut detail = other.to_string();
                if detail.chars().count() > 200 {
                    detail = detail.chars().take(200).collect::<String>() + "…";
                }
                anyhow!("{what}: {detail} (connection reset; retry the request)")
            }
        }
    }

    pub async fn folders(&mut self, with_counts: bool) -> Result<Vec<Folder>> {
        let cached = self
            .slot
            .folders
            .as_ref()
            .filter(|(t, _)| t.elapsed() < FOLDER_CACHE_TTL)
            .map(|(_, f)| f.clone());
        let mut folders = match cached {
            Some(f) => f,
            None => {
                let res: Result<Vec<Folder>, _> = async {
                    let names: Vec<_> = self
                        .session()
                        .list(Some(""), Some("*"))
                        .await?
                        .try_collect()
                        .await?;
                    Ok::<_, async_imap::error::Error>(
                        names
                            .iter()
                            .map(|n| {
                                let mut role = None;
                                let mut noselect = false;
                                for attr in n.attributes() {
                                    match attr {
                                        NameAttribute::NoSelect => noselect = true,
                                        NameAttribute::All => role = Some(Role::All),
                                        NameAttribute::Archive => role = Some(Role::Archive),
                                        NameAttribute::Drafts => role = Some(Role::Drafts),
                                        NameAttribute::Flagged => role = Some(Role::Flagged),
                                        NameAttribute::Junk => role = Some(Role::Junk),
                                        NameAttribute::Sent => role = Some(Role::Sent),
                                        NameAttribute::Trash => role = Some(Role::Trash),
                                        NameAttribute::Extension(x)
                                            if x.eq_ignore_ascii_case("\\Noselect")
                                                || x.eq_ignore_ascii_case("\\NonExistent") =>
                                        {
                                            noselect = true
                                        }
                                        _ => {}
                                    }
                                }
                                let path = mutf7::decode(n.name());
                                Folder {
                                    role: role.or_else(|| role_by_name(&path)),
                                    path,
                                    noselect,
                                    messages: None,
                                    unseen: None,
                                }
                            })
                            .collect(),
                    )
                }
                .await;
                let mut f = res.map_err(|e| self.fail("LIST", e))?;
                // INBOX first, then by role, then alphabetically.
                f.sort_by_key(|f| (f.path != "INBOX", f.role.is_none(), f.path.to_lowercase()));
                self.slot.folders = Some((Instant::now(), f.clone()));
                f
            }
        };
        if with_counts {
            for f in folders.iter_mut().filter(|f| !f.noselect) {
                match self
                    .session()
                    .status(mutf7::encode(&f.path), "(MESSAGES UNSEEN)")
                    .await
                {
                    Ok(mb) => {
                        f.messages = Some(mb.exists);
                        f.unseen = mb.unseen;
                    }
                    Err(
                        e @ (async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_)),
                    ) => {
                        tracing::debug!("STATUS {} failed: {e}", f.path);
                    }
                    Err(e) => return Err(self.fail("STATUS", e)),
                }
            }
        }
        Ok(folders)
    }

    pub fn invalidate_folders(&mut self) {
        self.slot.folders = None;
    }

    /// The folder with a role, e.g. the Trash folder.
    pub async fn folder_for(&mut self, role: Role) -> Result<Option<String>> {
        Ok(self
            .folders(false)
            .await?
            .into_iter()
            .find(|f| f.role == Some(role) && !f.noselect)
            .map(|f| f.path))
    }

    /// The folder for `role`, creating `fallback_name` when none exists.
    pub async fn ensure_folder(&mut self, role: Role, fallback_name: &str) -> Result<String> {
        if let Some(f) = self.folder_for(role).await? {
            return Ok(f);
        }
        if self
            .folders(false)
            .await?
            .iter()
            .any(|f| f.path == fallback_name)
        {
            return Ok(fallback_name.to_string());
        }
        self.create_folder(fallback_name).await?;
        Ok(fallback_name.to_string())
    }

    pub async fn folder_info(&mut self, path: &str) -> Result<Option<Folder>> {
        Ok(self
            .folders(false)
            .await?
            .into_iter()
            .find(|f| f.path == path))
    }

    /// Accept a path or a role name (`sent`, `trash`, …) and return the real path.
    pub async fn resolve_folder(&mut self, name: &str) -> Result<String> {
        let folders = self.folders(false).await?;
        if folders.iter().any(|f| f.path == name) || name.eq_ignore_ascii_case("INBOX") {
            return Ok(if name.eq_ignore_ascii_case("INBOX") {
                "INBOX".into()
            } else {
                name.into()
            });
        }
        if let Some(f) = folders.iter().find(|f| f.path.eq_ignore_ascii_case(name)) {
            return Ok(f.path.clone());
        }
        if let Some(role) = Role::parse(name)
            && let Some(f) = folders.iter().find(|f| f.role == Some(role))
        {
            return Ok(f.path.clone());
        }
        bail!("folder '{name}' not found; use the `folders` tool to list them")
    }

    pub async fn select(&mut self, folder: &str) -> Result<Selected> {
        if let Some(sel) = &self.slot.selected
            && sel.folder == folder
        {
            return Ok(sel.clone());
        }
        let res = self.session().select(mutf7::encode(folder)).await;
        let mb = res.map_err(|e| self.fail(&format!("SELECT {folder}"), e))?;
        let sel = Selected {
            folder: folder.to_string(),
            uidvalidity: mb.uid_validity.unwrap_or(0),
            exists: mb.exists,
        };
        self.slot.selected = Some(sel.clone());
        Ok(sel)
    }

    /// Select the folder of `r` and verify its UIDVALIDITY.
    pub async fn select_ref(&mut self, r: &MsgRef) -> Result<Selected> {
        let sel = self.select(&r.folder).await?;
        if sel.uidvalidity != r.uidvalidity {
            bail!(
                "message ref {r} is stale: folder '{}' was rebuilt on the server (UIDVALIDITY {} → {}); search again",
                r.folder,
                r.uidvalidity,
                sel.uidvalidity
            );
        }
        Ok(sel)
    }

    /// The server's NOOP also flushes pending EXISTS/EXPUNGE so a following
    /// search sees new mail in the selected folder.
    pub async fn refresh_selected(&mut self) -> Result<()> {
        if self.slot.selected.is_some() {
            let r = self.session().noop().await;
            r.map_err(|e| self.fail("NOOP", e))?;
        }
        Ok(())
    }

    pub async fn search(&mut self, folder: &str, query: &str) -> Result<(Selected, Vec<u32>)> {
        let sel = self.select(folder).await?;
        self.refresh_selected().await?;
        let q = if query.is_ascii() {
            query.to_string()
        } else if self.has_capability("LITERAL+") || self.has_capability("LITERAL-") {
            // Quoted strings must be 7-bit; some servers ignore 8-bit ones.
            format!("CHARSET UTF-8 {}", literalize(query))
        } else {
            format!("CHARSET UTF-8 {query}")
        };
        let res = self.session().uid_search(&q).await;
        let mut uids: Vec<u32> = res
            .map_err(|e| self.fail("SEARCH", e))?
            .into_iter()
            .collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        Ok((sel, uids))
    }

    /// UIDs and flags of every message in `folder`.
    pub async fn flags_all(&mut self, folder: &str) -> Result<(Selected, Vec<(u32, Flags)>)> {
        let sel = self.select(folder).await?;
        self.refresh_selected().await?;
        let sel = self.slot.selected.clone().unwrap_or(sel);
        if sel.exists == 0 {
            return Ok((sel, vec![]));
        }
        let fetched = self.uid_fetch("1:*", "(UID FLAGS)").await?;
        Ok((
            sel,
            fetched
                .iter()
                .filter_map(|f| Some((f.uid?, Flags::from_imap(f.flags()))))
                .collect(),
        ))
    }

    /// Messages for indexing: whole messages up to `max_body` bytes, headers otherwise.
    pub async fn fetch_for_index(
        &mut self,
        folder: &str,
        uids: &[u32],
        max_body: u32,
    ) -> Result<Vec<Indexed>> {
        self.select(folder).await?;
        let sizes = self.uid_fetch(&uid_set(uids), "(UID RFC822.SIZE)").await?;
        let (small, large): (Vec<_>, Vec<_>) = sizes
            .iter()
            .filter_map(|f| Some((f.uid?, f.size.unwrap_or(0))))
            .partition(|(_, size)| *size <= max_body);
        let mut out = Vec::new();
        for (set, full) in [(small, true), (large, false)] {
            if set.is_empty() {
                continue;
            }
            let ids: Vec<u32> = set.iter().map(|x| x.0).collect();
            let item = if full {
                "BODY.PEEK[]"
            } else {
                "BODY.PEEK[HEADER]"
            };
            let fetched = self
                .uid_fetch(
                    &uid_set(&ids),
                    &format!("(UID FLAGS RFC822.SIZE INTERNALDATE {item})"),
                )
                .await?;
            for f in &fetched {
                let Some(uid) = f.uid else { continue };
                let raw = if full { f.body() } else { f.header() };
                out.push(Indexed {
                    uid,
                    flags: Flags::from_imap(f.flags()),
                    size: f.size.unwrap_or(0),
                    internal: f.internal_date().map(|d| d.with_timezone(&Utc)),
                    raw: raw.unwrap_or_default().to_vec(),
                    full,
                });
            }
        }
        Ok(out)
    }

    async fn uid_fetch(&mut self, set: &str, items: &str) -> Result<Vec<Fetch>> {
        let res: Result<Vec<Fetch>, _> = async {
            let stream = self.session().uid_fetch(set, items).await?;
            stream.try_collect().await
        }
        .await;
        res.map_err(|e| self.fail("FETCH", e))
    }

    /// Summaries for UIDs in the currently selected folder, newest first.
    pub async fn summaries(
        &mut self,
        sel: &Selected,
        uids: &[u32],
        snippets: bool,
    ) -> Result<Vec<Summary>> {
        if uids.is_empty() {
            return Ok(vec![]);
        }
        if snippets && self.slot.no_partial_fetch {
            return self.summaries_whole_snippets(sel, uids).await;
        }
        let items = if snippets {
            format!("(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[]<0.{SNIPPET_PREFIX_BYTES}>)")
        } else {
            "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])".to_string()
        };
        let fetched = match self.uid_fetch(&uid_set(uids), &items).await {
            Ok(f) => f,
            Err(e) if snippets && self.slot.session.is_none() => {
                tracing::warn!(
                    "partial FETCH response unreadable; falling back to whole-message snippets"
                );
                tracing::debug!("partial FETCH error: {e}");
                self.slot.no_partial_fetch = true;
                self.reconnect().await?;
                return self.summaries_whole_snippets(sel, uids).await;
            }
            Err(e) => return Err(e),
        };
        let account = self.imap.account.id.clone();
        let mut out: Vec<Summary> = fetched
            .iter()
            .filter_map(|f| {
                let uid = f.uid?;
                let r = MsgRef {
                    account: account.clone(),
                    folder: sel.folder.clone(),
                    uidvalidity: sel.uidvalidity,
                    uid,
                };
                let raw = if snippets { f.body() } else { f.header() }.unwrap_or_default();
                let internal = f.internal_date().map(|d| d.with_timezone(&Utc));
                Some(Summary::from_headers(
                    &r,
                    raw,
                    Flags::from_imap(f.flags()),
                    f.size.unwrap_or(0),
                    internal,
                    snippets.then_some(raw),
                ))
            })
            .collect();
        out.sort_by(|a, b| {
            b.sort_key
                .cmp(&a.sort_key)
                .then(b.reference.cmp(&a.reference))
        });
        Ok(out)
    }

    async fn reconnect(&mut self) -> Result<()> {
        if self.slot.session.is_none() {
            let (session, caps) = self.imap.connect().await?;
            self.slot.session = Some(session);
            self.slot.capabilities = caps;
            self.slot.selected = None;
        }
        Ok(())
    }

    /// Snippets from whole messages, for small messages only.
    async fn summaries_whole_snippets(
        &mut self,
        sel: &Selected,
        uids: &[u32],
    ) -> Result<Vec<Summary>> {
        const WHOLE_SNIPPET_MAX: u32 = 128 * 1024;
        let sel = self.select(&sel.folder).await?;
        let mut out = Box::pin(self.summaries(&sel, uids, false)).await?;
        let small: Vec<u32> = out
            .iter()
            .filter(|s| s.size <= WHOLE_SNIPPET_MAX)
            .filter_map(|s| s.reference.parse::<MsgRef>().ok().map(|r| r.uid))
            .collect();
        if small.is_empty() {
            return Ok(out);
        }
        let fetched = self
            .uid_fetch(&uid_set(&small), "(UID BODY.PEEK[])")
            .await?;
        for f in &fetched {
            let (Some(uid), Some(body)) = (f.uid, f.body()) else {
                continue;
            };
            if let Some(s) = out
                .iter_mut()
                .find(|s| s.reference.ends_with(&format!(":{uid}")))
            {
                s.snippet = crate::mail::snippet(body);
            }
        }
        Ok(out)
    }

    /// Raw RFC 5322 bytes and flags of one message.
    pub async fn fetch_raw(&mut self, r: &MsgRef) -> Result<(Vec<u8>, Flags)> {
        self.select_ref(r).await?;
        let sizes = self
            .uid_fetch(&r.uid.to_string(), "(UID RFC822.SIZE)")
            .await?;
        let size = sizes
            .first()
            .and_then(|f| f.size)
            .ok_or_else(|| anyhow!("message {r} not found (deleted or moved?)"))?;
        if size > MAX_FETCH_BYTES {
            bail!(
                "message {r} is {} MB, above the {} MB read limit",
                size / 1_048_576,
                MAX_FETCH_BYTES / 1_048_576
            );
        }
        let f = self
            .uid_fetch(&r.uid.to_string(), "(UID FLAGS BODY.PEEK[])")
            .await?;
        let f = f.first().ok_or_else(|| anyhow!("message {r} not found"))?;
        Ok((
            f.body().unwrap_or_default().to_vec(),
            Flags::from_imap(f.flags()),
        ))
    }

    pub async fn message(&mut self, r: &MsgRef) -> Result<Message> {
        let (raw, flags) = self.fetch_raw(r).await?;
        Message::parse(r, &raw, flags)
    }

    /// Header block only (used for thread reconstruction and duplicate checks).
    pub async fn headers(&mut self, sel: &Selected, uids: &[u32]) -> Result<Vec<(u32, Vec<u8>)>> {
        if uids.is_empty() {
            return Ok(vec![]);
        }
        let _ = sel;
        let fetched = self
            .uid_fetch(&uid_set(uids), "(UID BODY.PEEK[HEADER])")
            .await?;
        Ok(fetched
            .iter()
            .filter_map(|f| Some((f.uid?, f.header()?.to_vec())))
            .collect())
    }

    /// Which of `uids` still exist in the selected folder.
    pub async fn existing(&mut self, uids: &[u32]) -> Result<Vec<u32>> {
        let res = self
            .session()
            .uid_search(format!("UID {}", uid_set(uids)))
            .await;
        let found = res.map_err(|e| self.fail("SEARCH", e))?;
        Ok(uids.iter().copied().filter(|u| found.contains(u)).collect())
    }

    // ---- writes -------------------------------------------------------

    pub async fn store(&mut self, sel: &Selected, uids: &[u32], op: &str) -> Result<()> {
        let _ = sel;
        let res: Result<(), _> = async {
            let s = self.session().uid_store(uid_set(uids), op).await?;
            let _: Vec<_> = s.try_collect().await?;
            Ok(())
        }
        .await;
        res.map_err(|e| self.fail("STORE", e))
    }

    /// Move messages; falls back to COPY + \Deleted + UID EXPUNGE without MOVE.
    pub async fn move_uids(&mut self, uids: &[u32], to: &str) -> Result<()> {
        let set = uid_set(uids);
        if self.has_capability("MOVE") {
            let r = self.session().uid_mv(&set, mutf7::encode(to)).await;
            return r.map_err(|e| self.fail(&format!("MOVE to {to}"), e));
        }
        let r = self.session().uid_copy(&set, mutf7::encode(to)).await;
        r.map_err(|e| self.fail(&format!("COPY to {to}"), e))?;
        self.expunge_uids(uids).await
    }

    /// Mark \Deleted and expunge exactly these UIDs (UIDPLUS) or the folder.
    pub async fn expunge_uids(&mut self, uids: &[u32]) -> Result<()> {
        let set = uid_set(uids);
        let res: Result<(), _> = async {
            let s = self
                .session()
                .uid_store(&set, "+FLAGS.SILENT (\\Deleted)")
                .await?;
            let _: Vec<_> = s.try_collect().await?;
            Ok(())
        }
        .await;
        res.map_err(|e| self.fail("STORE \\Deleted", e))?;
        let uidplus = self.has_capability("UIDPLUS");
        let res: Result<(), _> = async {
            if uidplus {
                let s = self.session().uid_expunge(&set).await?;
                let _: Vec<_> = s.try_collect().await?;
            } else {
                let s = self.session().expunge().await?;
                let _: Vec<_> = s.try_collect().await?;
            }
            Ok(())
        }
        .await;
        res.map_err(|e| self.fail("EXPUNGE", e))?;
        self.slot.selected = None;
        Ok(())
    }

    pub async fn append(&mut self, folder: &str, flags: &str, raw: &[u8]) -> Result<()> {
        let flags = (!flags.is_empty()).then(|| format!("({flags})"));
        let r = self
            .session()
            .append(mutf7::encode(folder), flags.as_deref(), None, raw)
            .await;
        r.map_err(|e| self.fail(&format!("APPEND to {folder}"), e))?;
        if self
            .slot
            .selected
            .as_ref()
            .is_some_and(|s| s.folder == folder)
        {
            self.slot.selected = None;
        }
        Ok(())
    }

    pub async fn create_folder(&mut self, path: &str) -> Result<()> {
        let r = self.session().create(mutf7::encode(path)).await;
        r.map_err(|e| self.fail(&format!("CREATE {path}"), e))?;
        self.invalidate_folders();
        Ok(())
    }

    pub async fn rename_folder(&mut self, from: &str, to: &str) -> Result<()> {
        if self
            .slot
            .selected
            .as_ref()
            .is_some_and(|s| s.folder == from)
        {
            self.slot.selected = None;
        }
        let r = self
            .session()
            .rename(mutf7::encode(from), mutf7::encode(to))
            .await;
        r.map_err(|e| self.fail(&format!("RENAME {from}"), e))?;
        self.invalidate_folders();
        Ok(())
    }

    pub async fn delete_folder(&mut self, path: &str) -> Result<()> {
        if self
            .slot
            .selected
            .as_ref()
            .is_some_and(|s| s.folder == path)
        {
            let r = self.session().close().await;
            r.map_err(|e| self.fail("CLOSE", e))?;
            self.slot.selected = None;
        }
        let r = self.session().delete(mutf7::encode(path)).await;
        r.map_err(|e| self.fail(&format!("DELETE {path}"), e))?;
        self.invalidate_folders();
        Ok(())
    }

    /// Run a raw tagged command (e.g. Gmail's X-GM-LABELS store).
    pub async fn raw_command(&mut self, cmd: &str) -> Result<()> {
        let r = self.session().run_command_and_check_ok(cmd).await;
        r.map_err(|e| self.fail(cmd.split(' ').next().unwrap_or("command"), e))
    }

    pub async fn quota(&mut self) -> Option<(u64, u64)> {
        if !self.has_capability("QUOTA") {
            return None;
        }
        let roots = self.session().get_quota_root("INBOX").await.ok()?;
        roots
            .1
            .iter()
            .flat_map(|q| q.resources.iter())
            .find_map(|r| (format!("{:?}", r.name) == "Storage").then_some((r.usage, r.limit)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_for_non_ascii() {
        assert_eq!(
            literalize(r#"SUBJECT "Grüße" FROM "a\"b" UNDELETED"#),
            "SUBJECT {7+}\r\nGrüße FROM \"a\\\"b\" UNDELETED"
        );
        assert_eq!(literalize("OR TO \"x\" CC \"x\""), "OR TO \"x\" CC \"x\"");
    }

    #[test]
    fn uid_sets() {
        assert_eq!(uid_set(&[5, 1, 2, 3, 9, 10, 3]), "1:3,5,9:10");
        assert_eq!(uid_set(&[7]), "7");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(quote("x\r\ny"), "\"x  y\"");
    }

    #[test]
    fn roles() {
        assert_eq!(role_by_name("INBOX.Sent"), Some(Role::Sent));
        assert_eq!(role_by_name("[Gmail]/All Mail"), Some(Role::All));
        assert_eq!(role_by_name("Projects"), None);
        assert_eq!(role_by_name("Projekte/Entwürfe"), None);
        assert_eq!(role_by_name("Entwürfe"), Some(Role::Drafts));
        assert_eq!(
            imap_date(chrono::NaiveDate::from_ymd_opt(2026, 3, 4).unwrap()),
            "4-Mar-2026"
        );
    }

    #[test]
    fn cap_names() {
        assert_eq!(cap_name("Atom(\"IDLE\")".into()), "IDLE");
        assert_eq!(cap_name("Auth(\"PLAIN\")".into()), "AUTH=PLAIN");
    }
}
