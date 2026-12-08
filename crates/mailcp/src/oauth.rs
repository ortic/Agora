//! OAuth2 for XOAUTH2 IMAP/SMTP login: access tokens from a refresh token,
//! and `rust-mailcp oauth login`, which obtains the refresh token through the
//! browser (authorization code flow with PKCE and a loopback redirect).

use crate::config::{Account, Auth, resolve_secret};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

/// Resolved endpoints and scopes for an OAuth2 account.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub auth_url: Option<String>,
    pub token_url: String,
    pub scopes: Vec<String>,
    /// Extra authorization parameters the provider needs to hand out a refresh token.
    pub extra: Vec<(&'static str, &'static str)>,
}

impl Endpoints {
    pub fn of(account: &Account) -> Result<Self> {
        let Auth::Oauth2 {
            provider,
            auth_url,
            token_url,
            scopes,
            ..
        } = &account.auth
        else {
            bail!("account '{}' does not use oauth2", account.id);
        };
        let mut e = match provider.as_deref() {
            Some("google") => Endpoints {
                auth_url: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                token_url: "https://oauth2.googleapis.com/token".into(),
                scopes: vec!["https://mail.google.com/".into()],
                extra: vec![("access_type", "offline"), ("prompt", "consent")],
            },
            Some("microsoft") => Endpoints {
                auth_url: Some(
                    "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
                ),
                token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
                scopes: vec![
                    "https://outlook.office.com/IMAP.AccessAsUser.All".into(),
                    "https://outlook.office.com/SMTP.Send".into(),
                    "offline_access".into(),
                ],
                extra: vec![],
            },
            Some(other) => bail!(
                "unknown oauth2 provider '{other}' (google, microsoft; or give auth_url and token_url)"
            ),
            None => Endpoints {
                auth_url: None,
                token_url: token_url
                    .clone()
                    .ok_or_else(|| anyhow!("oauth2 needs `provider` or `token_url`"))?,
                scopes: vec![],
                extra: vec![],
            },
        };
        if let Some(u) = auth_url {
            e.auth_url = Some(u.clone());
        }
        if let Some(u) = token_url {
            e.token_url = u.clone();
        }
        if let Some(s) = scopes {
            e.scopes = s.clone();
        }
        for u in e.auth_url.iter().chain([&e.token_url]) {
            if !u.starts_with("https://")
                && !u.starts_with("http://127.0.0.1")
                && !u.starts_with("http://localhost")
            {
                bail!("oauth2 endpoint {u} must be https");
            }
        }
        Ok(e)
    }
}

/// Where `oauth login` keeps an account's refresh token.
pub fn store_path(state_dir: &Path, account: &str) -> PathBuf {
    state_dir.join("oauth").join(format!("{account}.json"))
}

#[derive(Serialize, Deserialize)]
struct Stored {
    refresh_token: String,
    saved: chrono::DateTime<chrono::Utc>,
}

fn load_stored(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| {
        format!("no refresh token in the config and none saved at {}; run `rust-mailcp oauth login <account>`", path.display())
    })?;
    let s: Stored =
        serde_json::from_str(&text).with_context(|| format!("{} is damaged", path.display()))?;
    Ok(s.refresh_token)
}

fn save_stored(path: &Path, token: &str) -> Result<()> {
    let dir = path.parent().expect("store has a parent");
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(&Stored {
        refresh_token: token.to_string(),
        saved: chrono::Utc::now(),
    })?;
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        o.open(&tmp)?.write_all(&body)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub struct TokenSource {
    account: Arc<Account>,
    store: PathBuf,
    cached: Mutex<Option<(String, Instant)>>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    refresh_token: Option<String>,
}

async fn token_request(url: &str, form: &[(&str, String)]) -> Result<TokenResponse> {
    let resp = http_client()
        .post(url)
        .form(form)
        .send()
        .await
        .with_context(|| format!("token request to {url} failed"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!(
            "token endpoint returned {status}: {}",
            body.chars().take(300).collect::<String>()
        );
    }
    resp.json()
        .await
        .context("token endpoint returned invalid JSON")
}

impl TokenSource {
    pub fn new(account: Arc<Account>, state_dir: &Path) -> Self {
        let store = store_path(state_dir, &account.id);
        TokenSource {
            account,
            store,
            cached: Mutex::new(None),
        }
    }

    /// A valid access token, refreshed when within a minute of expiry.
    pub async fn access_token(&self) -> Result<String> {
        let mut cached = self.cached.lock().await;
        if let Some((tok, exp)) = cached.as_ref()
            && Instant::now() + Duration::from_secs(60) < *exp
        {
            return Ok(tok.clone());
        }
        let Auth::Oauth2 {
            client_id,
            client_secret,
            refresh_token,
            ..
        } = &self.account.auth
        else {
            bail!("account '{}' does not use oauth2", self.account.id);
        };
        let ep = Endpoints::of(&self.account)?;
        let (refresh, from_store) = match refresh_token {
            Some(r) => (resolve_secret(r).await?, false),
            None => (load_stored(&self.store)?, true),
        };
        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh.clone()),
            ("client_id", client_id.clone()),
        ];
        if let Some(s) = client_secret {
            form.push(("client_secret", resolve_secret(s).await?));
        }
        let t = token_request(&ep.token_url, &form).await?;
        // Providers may rotate refresh tokens; keep the newest one we own.
        if from_store
            && let Some(new) = t.refresh_token.as_ref().filter(|n| **n != refresh)
            && let Err(e) = save_stored(&self.store, new)
        {
            tracing::warn!(
                "could not save the rotated refresh token for '{}': {e:#}",
                self.account.id
            );
        }
        let exp = Instant::now() + Duration::from_secs(t.expires_in.unwrap_or(3600));
        *cached = Some((t.access_token.clone(), exp));
        Ok(t.access_token)
    }
}

pub fn http_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent(concat!("rust-mailcp/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("http client")
        })
        .clone()
}

/// SASL XOAUTH2 initial response.
pub struct XOAuth2 {
    pub user: String,
    pub token: String,
}

impl XOAuth2 {
    pub fn payload(&self) -> String {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        self.payload()
    }
}

// ---------------------------------------------------------------------------
// Interactive login

pub fn random_urlsafe(bytes: usize) -> String {
    use ring::rand::SecureRandom;
    let mut buf = vec![0u8; bytes];
    ring::rand::SystemRandom::new()
        .fill(&mut buf)
        .expect("system randomness");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(d.as_ref())
}

/// Percent-encode for a query component (RFC 3986 unreserved kept).
pub fn pct(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn unpct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
                {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Query parameters of a URL or request target.
fn query_params(target: &str) -> Vec<(String, String)> {
    let q = target.split_once('?').map(|x| x.1).unwrap_or("");
    let q = q.split('#').next().unwrap_or("");
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unpct(k), unpct(v))
        })
        .collect()
}

fn authorize_url(
    ep: &Endpoints,
    client_id: &str,
    redirect: &str,
    state: &str,
    challenge: &str,
    login_hint: &str,
) -> Result<String> {
    let base = ep
        .auth_url
        .as_deref()
        .ok_or_else(|| anyhow!("no auth_url: set `provider` or `auth_url` for this account"))?;
    let mut params: Vec<(&str, String)> = vec![
        ("response_type", "code".into()),
        ("client_id", client_id.into()),
        ("redirect_uri", redirect.into()),
        ("scope", ep.scopes.join(" ")),
        ("state", state.into()),
        ("code_challenge", challenge.into()),
        ("code_challenge_method", "S256".into()),
        ("login_hint", login_hint.into()),
    ];
    params.extend(ep.extra.iter().map(|(k, v)| (*k, v.to_string())));
    let q: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", pct(v)))
        .collect();
    let sep = if base.contains('?') { '&' } else { '?' };
    Ok(format!("{base}{sep}{}", q.join("&")))
}

/// Try to open `url` in the user's browser; false if no opener worked.
pub fn open_in_browser(url: &str) -> bool {
    let attempts: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("open", &[])]
    } else if cfg!(windows) {
        &[("rundll32", &["url.dll,FileProtocolHandler"])]
    } else {
        &[("xdg-open", &[]), ("wslview", &[])]
    };
    attempts.iter().any(|(cmd, pre)| {
        std::process::Command::new(cmd)
            .args(*pre)
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>rust-mailcp</title>\
<body style=\"font-family:sans-serif;margin:3em\"><h2>Signed in</h2><p>You can close this tab and return to the terminal.</p>";

/// Wait for the provider to redirect the browser to us; returns the query parameters.
async fn await_redirect(
    listeners: Vec<tokio::net::TcpListener>,
    state: &str,
) -> Result<Vec<(String, String)>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<tokio::net::TcpStream>(4);
    for l in listeners {
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                if tx.send(s).await.is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    loop {
        let mut sock = rx.recv().await.ok_or_else(|| anyhow!("listener closed"))?;
        let mut buf = vec![0u8; 8192];
        let n = tokio::time::timeout(Duration::from_secs(10), sock.read(&mut buf))
            .await
            .unwrap_or(Ok(0))
            .unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).to_string();
        let target = head
            .lines()
            .next()
            .and_then(|l| l.split(' ').nth(1))
            .unwrap_or("/")
            .to_string();
        let params = query_params(&target);
        let has = |k: &str| params.iter().any(|(x, _)| x == k);
        if !(has("code") || has("error")) {
            let _ = sock
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let ok_state = params.iter().any(|(k, v)| k == "state" && v == state);
        let page = if ok_state && has("code") {
            DONE_PAGE.to_string()
        } else {
            "<!doctype html><title>rust-mailcp</title><h2>Sign-in failed</h2><p>See the terminal.</p>".to_string()
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
        if !ok_state {
            // A request with a foreign state is not ours to act on.
            tracing::warn!("ignored a redirect with a wrong state parameter");
            continue;
        }
        return Ok(params);
    }
}

pub struct LoginOptions {
    pub open_browser: bool,
    /// Paste the redirected URL instead of listening (for remote shells).
    pub manual: bool,
    pub port: u16,
}

/// Run the browser sign-in for `account` and save its refresh token.
pub async fn login(account: &Account, state_dir: &Path, opts: LoginOptions) -> Result<PathBuf> {
    let Auth::Oauth2 {
        client_id,
        client_secret,
        refresh_token,
        ..
    } = &account.auth
    else {
        bail!("account '{}' does not use oauth2", account.id);
    };
    let ep = Endpoints::of(account)?;
    let verifier = random_urlsafe(48);
    let state = random_urlsafe(16);

    let (redirect, listeners) = if opts.manual {
        (
            format!(
                "http://localhost:{}/",
                if opts.port == 0 { 8976 } else { opts.port }
            ),
            Vec::new(),
        )
    } else {
        let v4 = tokio::net::TcpListener::bind(("127.0.0.1", opts.port))
            .await
            .context("cannot open a local port for the redirect")?;
        let port = v4.local_addr()?.port();
        let mut ls = vec![v4];
        // Browsers may resolve localhost to ::1 first.
        if let Ok(v6) = tokio::net::TcpListener::bind(("::1", port)).await {
            ls.push(v6);
        }
        (format!("http://localhost:{port}/"), ls)
    };
    let url = authorize_url(
        &ep,
        client_id,
        &redirect,
        &state,
        &pkce_challenge(&verifier),
        &account.address,
    )?;

    eprintln!(
        "Sign in as {} in your browser:\n\n  {url}\n",
        account.address
    );
    if opts.open_browser && !opts.manual && open_in_browser(&url) {
        eprintln!("(opened your browser)");
    }
    let params = if opts.manual {
        eprintln!(
            "After signing in, the browser lands on a page that does not load. Paste its full address here:"
        );
        let mut line = String::new();
        tokio::io::BufReader::new(tokio::io::stdin())
            .read_line(&mut line)
            .await?;
        let p = query_params(line.trim());
        if !p.iter().any(|(k, v)| k == "state" && *v == state) {
            bail!("that address does not belong to this sign-in (state mismatch)");
        }
        p
    } else {
        eprintln!("Waiting for the browser (5 minutes)…");
        tokio::time::timeout(Duration::from_secs(300), await_redirect(listeners, &state))
            .await
            .map_err(|_| anyhow!("timed out waiting for the browser"))??
    };
    let get = |k: &str| params.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    if let Some(err) = get("error") {
        bail!(
            "the provider refused: {err} {}",
            get("error_description").unwrap_or_default()
        );
    }
    let code = get("code").ok_or_else(|| anyhow!("no code in the redirect"))?;
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", client_id.clone()),
        ("code_verifier", verifier),
    ];
    if let Some(s) = client_secret {
        form.push(("client_secret", resolve_secret(s).await?));
    }
    let t = token_request(&ep.token_url, &form).await?;
    let rt = t.refresh_token.ok_or_else(|| {
        anyhow!("the provider returned no refresh token; check the scopes (Microsoft needs offline_access, Google access_type=offline)")
    })?;
    let path = store_path(state_dir, &account.id);
    save_stored(&path, &rt)?;
    if refresh_token.is_some() {
        eprintln!(
            "note: the config sets refresh_token for '{}', which takes precedence over the saved one; remove it to use this login",
            account.id
        );
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_rfc7636_example() {
        // Appendix B of RFC 7636.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn query_roundtrip() {
        let p = query_params("/?code=4%2F0Ab_x+y&state=abc&scope=a%20b#frag");
        assert_eq!(p[0], ("code".into(), "4/0Ab_x y".into()));
        assert_eq!(p[1], ("state".into(), "abc".into()));
        assert_eq!(p[2], ("scope".into(), "a b".into()));
        assert_eq!(unpct(&pct("ä b/c?=&")), "ä b/c?=&");
        assert_eq!(unpct("100%"), "100%");
    }

    #[test]
    fn presets() {
        let cfg = crate::config::Config::parse(
            r#"
[[account]]
id = "g"
address = "me@gmail.com"
imap = { host = "imap.gmail.com" }
smtp = { host = "smtp.gmail.com" }
auth = { kind = "oauth2", provider = "google", client_id = "x" }
"#,
        )
        .unwrap();
        let ep = Endpoints::of(&cfg.accounts[0]).unwrap();
        assert_eq!(ep.token_url, "https://oauth2.googleapis.com/token");
        let u = authorize_url(&ep, "x", "http://localhost:1/", "s", "c", "me@gmail.com").unwrap();
        assert!(u.contains("scope=https%3A%2F%2Fmail.google.com%2F"));
        assert!(u.contains("access_type=offline"));
        assert!(u.contains("login_hint=me%40gmail.com"));
        let bad = crate::config::Config::parse(
            r#"
[[account]]
id = "g"
address = "me@x.com"
imap = { host = "i" }
smtp = { host = "s" }
auth = { kind = "oauth2", client_id = "x" }
"#,
        );
        assert!(bad.is_err());
    }

    #[test]
    fn store_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = store_path(d.path(), "acc");
        assert!(load_stored(&p).is_err());
        save_stored(&p, "rt-1").unwrap();
        assert_eq!(load_stored(&p).unwrap(), "rt-1");
        save_stored(&p, "rt-2").unwrap();
        assert_eq!(load_stored(&p).unwrap(), "rt-2");
    }

    #[tokio::test]
    async fn refresh_rotates_stored_token() {
        use axum::{Form, Json, Router, routing::post};
        use std::collections::HashMap;
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let app = Router::new().route(
            "/token",
            post(|Form(f): Form<HashMap<String, String>>| async move {
                assert_eq!(f["grant_type"], "refresh_token");
                assert_eq!(f["client_id"], "cid");
                Json(serde_json::json!({"access_token": format!("at-for-{}", f["refresh_token"]), "expires_in": 3600, "refresh_token": "rt-2"}))
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let cfg = crate::config::Config::parse(&format!(
            r#"
[[account]]
id = "o"
address = "me@x.com"
imap = {{ host = "i" }}
smtp = {{ host = "s" }}
auth = {{ kind = "oauth2", token_url = "http://127.0.0.1:{}/token", client_id = "cid" }}
"#,
            addr.port()
        ))
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        save_stored(&store_path(d.path(), "o"), "rt-1").unwrap();
        let src = TokenSource::new(Arc::new(cfg.accounts[0].clone()), d.path());
        assert_eq!(src.access_token().await.unwrap(), "at-for-rt-1");
        assert_eq!(load_stored(&store_path(d.path(), "o")).unwrap(), "rt-2");
        // Cached: no second request needed.
        assert_eq!(src.access_token().await.unwrap(), "at-for-rt-1");
    }
}
