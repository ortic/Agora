//! People's own sign-in to MCP servers at a URL: a token each person pastes (`token`), or OAuth
//! as the MCP authorization spec describes it (`oauth`): the server's protected-resource
//! metadata names its authorization server, Agora registers itself there (dynamic client
//! registration) unless the admin gave a client ID, and each person signs in with the
//! authorization code flow and PKCE. Access tokens are refreshed when they run out.
//!
//! Every call then acts with the person's own permissions at the service, like the knowledge
//! sources' tokens. Credentials are stored encrypted per person and server.

use std::time::Duration;

use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::app::AppState;
use crate::mcp::Def;

/// What `credential` says when the person hasn't connected the server.
pub const NOT_CONNECTED: &str = "not connected";
/// How long a started sign-in may take.
const PENDING_MINUTES: i32 = 15;

/// A person's credentials for one server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Personal {
    pub token: String,
    pub refresh: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// The OAuth client Agora is at a server's authorization server, with its endpoints.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub resource: String,
    pub scope: Option<String>,
    pub redirect_uri: String,
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("Agora/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

pub fn redirect_uri(state: &AppState) -> String {
    format!("{}/api/mcp/oauth/callback", state.config.base_url.trim_end_matches('/'))
}

/// The header a person's token is sent in.
pub fn header(def: &Def, token: &str) -> (String, String) {
    if def.auth == "oauth" {
        return ("Authorization".into(), format!("Bearer {token}"));
    }
    let name = def.config["tokenHeader"].as_str().map(str::trim).filter(|h| !h.is_empty()).unwrap_or("Authorization");
    let prefix = match def.config["tokenPrefix"].as_str() {
        Some(p) => p.to_string(),
        None if name.eq_ignore_ascii_case("authorization") => "Bearer ".into(),
        None => String::new(),
    };
    (name.to_string(), format!("{prefix}{token}"))
}

// ---- stored credentials ---------------------------------------------------------------------

pub async fn save(state: &AppState, server: Uuid, user: Uuid, p: &Personal) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO mcp_user_auth (server_id, user_id, secret_enc, hint) VALUES ($1, $2, $3, $4)
         ON CONFLICT (server_id, user_id) DO UPDATE SET secret_enc = EXCLUDED.secret_enc, hint = EXCLUDED.hint, updated_at = now()",
    )
    .bind(server)
    .bind(user)
    .bind(state.secrets.encrypt(&serde_json::to_string(p)?)?)
    .bind(crate::crypto::hint(&p.token))
    .execute(&state.db)
    .await?;
    Ok(())
}

/// The person's token for `def` (refreshed when it ran out, or when `force_refresh`), with the
/// time it was stored. `Err(NOT_CONNECTED)` when they haven't connected it.
pub async fn credential(state: &AppState, def: &Def, user: Uuid, force_refresh: bool) -> Result<(String, DateTime<Utc>), String> {
    let row: Option<(Vec<u8>, DateTime<Utc>)> = sqlx::query_as("SELECT secret_enc, updated_at FROM mcp_user_auth WHERE server_id = $1 AND user_id = $2")
        .bind(def.id)
        .bind(user)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let Some((sealed, at)) = row else { return Err(NOT_CONNECTED.into()) };
    let p: Personal = state.secrets.decrypt(&sealed).ok().and_then(|s| serde_json::from_str(&s).ok()).ok_or(NOT_CONNECTED)?;
    let ran_out = p.expires_at.is_some_and(|e| e < Utc::now() + chrono::Duration::seconds(60));
    if def.auth != "oauth" || !(ran_out || force_refresh) {
        return Ok((p.token, at));
    }
    let Some(refresh) = p.refresh.clone() else {
        return Err(format!("your sign-in to {} has expired: sign in again under Settings", def.name));
    };
    let client = client(state, def).await?;
    let mut form = vec![("grant_type", "refresh_token".to_string()), ("refresh_token", refresh.clone()), ("client_id", client.client_id.clone())];
    form.push(("resource", client.resource.clone()));
    if let Some(s) = &client.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let fresh = token_request(&client.token_endpoint, &form)
        .await
        .map_err(|e| format!("your sign-in to {} can't be renewed ({e}): sign in again under Settings", def.name))?;
    let p = Personal { refresh: fresh.refresh.or(Some(refresh)), ..fresh };
    save(state, def.id, user, &p).await.map_err(|e| e.to_string())?;
    Ok((p.token, Utc::now()))
}

async fn token_request(endpoint: &str, form: &[(&str, String)]) -> Result<Personal, String> {
    let res = http().post(endpoint).header("accept", "application/json").form(form).send().await.map_err(|e| e.to_string())?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&text)
        .unwrap_or_else(|_| json!(url::form_urlencoded::parse(text.as_bytes()).into_owned().collect::<std::collections::HashMap<String, String>>()));
    let token = v["access_token"].as_str().unwrap_or_default();
    if !status.is_success() || token.is_empty() {
        let why = v["error_description"].as_str().or(v["error"].as_str()).map(String::from).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(why);
    }
    let expires_in = v["expires_in"].as_i64().or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok()));
    Ok(Personal {
        token: token.to_string(),
        refresh: v["refresh_token"].as_str().filter(|r| !r.is_empty()).map(String::from),
        expires_at: expires_in.filter(|s| *s > 0).map(|s| Utc::now() + chrono::Duration::seconds(s)),
    })
}

// ---- discovery and registration -------------------------------------------------------------

async fn get_json(http: &reqwest::Client, url: &str) -> Option<Value> {
    let res = http.get(url).header("accept", "application/json").send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<Value>().await.ok().filter(Value::is_object)
}

/// `/.well-known/{name}` for a URL: with its path appended (RFC 8414 / 9728), then without.
fn well_known(base: &url::Url, name: &str) -> Vec<String> {
    let origin = base.origin().ascii_serialization();
    let path = base.path().trim_end_matches('/');
    let mut out = Vec::new();
    if !path.is_empty() {
        out.push(format!("{origin}/.well-known/{name}{path}"));
    }
    out.push(format!("{origin}/.well-known/{name}"));
    out
}

/// `resource_metadata="…"` of a `WWW-Authenticate` header.
fn resource_metadata(www: &str) -> Option<String> {
    let at = www.find("resource_metadata=")? + "resource_metadata=".len();
    let rest = www[at..].trim_start_matches('"');
    let end = rest.find(['"', ',', ' ']).unwrap_or(rest.len());
    Some(rest[..end].to_string()).filter(|s| !s.is_empty())
}

/// Finds the authorization server of the MCP server at `mcp_url` and registers Agora there
/// (unless the admin gave a client ID).
async fn discover(def: &Def, redirect: &str) -> Result<OAuthClient, String> {
    let http = http();
    let mcp_url = def.config["url"].as_str().unwrap_or_default();
    let base = url::Url::parse(mcp_url).map_err(|_| "the server has no valid URL".to_string())?;
    let secure = |u: &str| base.scheme() == "http" || u.starts_with("https://");

    // 1. the protected resource's metadata: named in the 401 of an unauthenticated request, or well-known
    let mut candidates = Vec::new();
    let probe = http
        .post(mcp_url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "Agora", "version": env!("CARGO_PKG_VERSION") } } }).to_string())
        .send()
        .await;
    if let Ok(res) = &probe
        && let Some(m) = res.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).and_then(resource_metadata)
    {
        candidates.push(m);
    }
    candidates.extend(well_known(&base, "oauth-protected-resource"));
    let mut prm = None;
    for c in candidates.iter().filter(|c| secure(c)) {
        if let Some(v) = get_json(&http, c).await {
            prm = Some(v);
            break;
        }
    }
    let issuer = prm.as_ref().and_then(|p| p["authorization_servers"][0].as_str()).map(String::from).unwrap_or_else(|| base.origin().ascii_serialization());
    if !secure(&issuer) {
        return Err(format!("its authorization server ({issuer}) isn't reached over HTTPS"));
    }
    let resource = prm.as_ref().and_then(|p| p["resource"].as_str()).map(String::from).unwrap_or_else(|| mcp_url.to_string());

    // 2. the authorization server's metadata (or the defaults of MCP 2025-03-26)
    let issuer_url = url::Url::parse(&issuer).map_err(|_| format!("its authorization server isn't a URL: {issuer}"))?;
    let mut tries = well_known(&issuer_url, "oauth-authorization-server");
    tries.extend(well_known(&issuer_url, "openid-configuration"));
    if !issuer_url.path().trim_matches('/').is_empty() {
        tries.push(format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/')));
    }
    let mut meta = None;
    for t in &tries {
        if let Some(v) = get_json(&http, t).await {
            meta = Some(v);
            break;
        }
    }
    let origin = issuer_url.origin().ascii_serialization();
    let meta = meta.unwrap_or_else(|| json!({ "authorization_endpoint": format!("{origin}/authorize"), "token_endpoint": format!("{origin}/token"), "registration_endpoint": format!("{origin}/register") }));
    let endpoint = |k: &str| meta[k].as_str().filter(|u| secure(u)).map(String::from);
    let authorization_endpoint = endpoint("authorization_endpoint").ok_or("its authorization server names no authorization endpoint")?;
    let token_endpoint = endpoint("token_endpoint").ok_or("its authorization server names no token endpoint")?;
    let scope = def.config["scope"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from).or_else(|| {
        prm.as_ref()
            .and_then(|p| p["scopes_supported"].as_array())
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
    });

    // 3. the client: the admin's, or registered now
    let (client_id, client_secret) = match def.config["clientId"].as_str().map(str::trim).filter(|c| !c.is_empty()) {
        Some(id) => (id.to_string(), def.secrets.client_secret.clone()),
        None => {
            let reg = endpoint("registration_endpoint")
                .ok_or("its authorization server doesn't let Agora register itself: register Agora there and enter the client ID in the server's settings")?;
            let res = http
                .post(&reg)
                .json(&json!({
                    "client_name": "Agora",
                    "redirect_uris": [redirect],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                }))
                .send()
                .await
                .map_err(|e| format!("registering Agora failed: {e}"))?;
            let status = res.status();
            let v: Value = res.json().await.unwrap_or(Value::Null);
            let id = v["client_id"]
                .as_str()
                .filter(|_| status.is_success())
                .ok_or_else(|| format!("registering Agora failed: {}", v["error_description"].as_str().or(v["error"].as_str()).unwrap_or(status.as_str())))?;
            (id.to_string(), v["client_secret"].as_str().map(String::from))
        }
    };
    Ok(OAuthClient { client_id, client_secret, authorization_endpoint, token_endpoint, resource, scope, redirect_uri: redirect.into() })
}

/// The server's OAuth client: the one stored, or found and registered now (and stored).
pub async fn client(state: &AppState, def: &Def) -> Result<OAuthClient, String> {
    let redirect = redirect_uri(state);
    let sealed: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT oauth_client_enc FROM mcp_servers WHERE id = $1").bind(def.id).fetch_optional(&state.db).await.map_err(|e| e.to_string())?;
    let stored: Option<OAuthClient> = sealed.flatten().and_then(|s| state.secrets.decrypt(&s).ok()).and_then(|s| serde_json::from_str(&s).ok());
    if let Some(c) = stored.filter(|c| c.redirect_uri == redirect) {
        return Ok(c);
    }
    let c = discover(def, &redirect).await?;
    let sealed = state.secrets.encrypt(&serde_json::to_string(&c).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    sqlx::query("UPDATE mcp_servers SET oauth_client_enc = $2 WHERE id = $1").bind(def.id).bind(sealed).execute(&state.db).await.map_err(|e| e.to_string())?;
    Ok(c)
}

// ---- signing in -----------------------------------------------------------------------------

/// Starts a sign-in: the address to send the person's browser to.
pub async fn start(state: &AppState, def: &Def, user: Uuid) -> Result<String, String> {
    let client = client(state, def).await?;
    let st = crate::auth::random_token();
    let verifier = crate::auth::random_token();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let _ = sqlx::query("DELETE FROM mcp_oauth_pending WHERE created_at < now() - make_interval(mins => $1)").bind(PENDING_MINUTES).execute(&state.db).await;
    sqlx::query("INSERT INTO mcp_oauth_pending (state, server_id, user_id, verifier) VALUES ($1, $2, $3, $4)")
        .bind(&st)
        .bind(def.id)
        .bind(user)
        .bind(&verifier)
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let mut url = url::Url::parse(&client.authorization_endpoint).map_err(|e| e.to_string())?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &client.redirect_uri)
            .append_pair("state", &st)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &client.resource);
        if let Some(s) = &client.scope {
            q.append_pair("scope", s);
        }
    }
    Ok(url.into())
}

/// Finishes a sign-in the person started: exchanges the code and stores their tokens. Returns
/// the server's id.
pub async fn finish(state: &AppState, user: Uuid, st: &str, code: &str) -> Result<Def, String> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "DELETE FROM mcp_oauth_pending WHERE state = $1 AND user_id = $2 AND created_at > now() - make_interval(mins => $3) RETURNING server_id, verifier",
    )
    .bind(st)
    .bind(user)
    .bind(PENDING_MINUTES)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let (server, verifier) = row.ok_or("this sign-in has expired or was started by someone else: start it again")?;
    let def = crate::mcp::granted(state, user)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|d| d.id == server)
        .ok_or("the server isn't available to you (any more)")?;
    let client = client(state, &def).await?;
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", client.redirect_uri.clone()),
        ("client_id", client.client_id.clone()),
        ("code_verifier", verifier),
        ("resource", client.resource.clone()),
    ];
    if let Some(s) = &client.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let p = token_request(&client.token_endpoint, &form).await.map_err(|e| format!("{} refused the sign-in: {e}", def.name))?;
    save(state, def.id, user, &p).await.map_err(|e| e.to_string())?;
    Ok(def)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_addresses() {
        let u = url::Url::parse("https://mcp.example.com/v1/mcp").unwrap();
        assert_eq!(
            well_known(&u, "oauth-protected-resource"),
            vec!["https://mcp.example.com/.well-known/oauth-protected-resource/v1/mcp", "https://mcp.example.com/.well-known/oauth-protected-resource"]
        );
        let root = url::Url::parse("https://auth.example.com/").unwrap();
        assert_eq!(well_known(&root, "oauth-authorization-server"), vec!["https://auth.example.com/.well-known/oauth-authorization-server"]);
        assert_eq!(
            resource_metadata(r#"Bearer error="invalid_token", resource_metadata="https://x.example/.well-known/oauth-protected-resource""#).as_deref(),
            Some("https://x.example/.well-known/oauth-protected-resource")
        );
        assert_eq!(resource_metadata("Bearer realm=\"x\""), None);
    }
}
