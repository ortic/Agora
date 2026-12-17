pub mod admin;
pub mod auth;
pub mod chats;
pub mod cloud;
pub mod cloud_files;
pub mod connectors;
pub mod desktop;
pub mod mcp;
pub mod openai_api;
pub mod projects;
pub mod speech;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, patch, post, put};

use crate::app::AppState;

/// Content-Security-Policy for the app.
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; font-src 'self' data:; media-src 'self' blob:; \
                       connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

pub fn api() -> Router<AppState> {
    Router::new()
        // setup & sign-in
        .route("/setup", get(auth::setup_status).post(auth::setup))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/providers", get(crate::sso::list))
        .route("/auth/sso/{id}/login", get(crate::sso::oidc::sso_login))
        .route("/auth/sso/{id}/callback", get(crate::sso::oidc::sso_callback))
        .route("/me", get(auth::me))
        .route("/me/usage", get(auth::my_usage))
        .route("/me/tokens", get(auth::list_tokens).post(auth::create_token))
        .route("/me/tokens/{id}", delete(auth::delete_token))
        // chats
        .route("/models", get(chats::models))
        .route("/chats", get(chats::list).post(chats::create))
        .route("/chats/waiting", get(chats::waiting))
        .route("/chats/{id}/read", post(chats::read))
        .route("/chats/read", post(chats::read_all))
        .route("/chats/{id}", get(chats::get).patch(chats::update).delete(chats::delete))
        .route("/chats/{id}/messages", post(chats::send))
        .route("/chats/{id}/regenerate", post(chats::regenerate))
        .route("/chats/{id}/queue", post(crate::queue::add))
        .route("/chats/{id}/queue/send", post(crate::queue::send))
        .route("/chats/{id}/queue/{item}", delete(crate::queue::remove))
        .route("/chats/{id}/schedule", put(crate::schedule::set).delete(crate::schedule::remove))
        .route("/messages/{id}/stream", get(chats::follow))
        .route("/messages/{id}/stop", post(chats::stop))
        .route("/attachments/{id}", get(chats::attachment))
        // speech: dictation and answers read aloud
        .route("/speech/transcriptions", post(speech::transcribe))
        .route("/speech/audio", post(speech::speak))
        // projects: chats that belong together, with instructions and files
        .route("/cloud", get(cloud::mine))
        .route("/cloud/envs", post(cloud::create))
        .route("/cloud/envs/{id}", patch(cloud::update).delete(cloud::delete))
        .route("/cloud/envs/{id}/start", post(cloud::start))
        .route("/cloud/envs/{id}/stop", post(cloud::stop))
        .route("/cloud/envs/{id}/restart", post(cloud::restart))
        .route("/cloud/envs/{id}/folders/{folder}", patch(cloud::update_folder))
        .route("/cloud/envs/{id}/ports", post(cloud::add_port))
        .route("/cloud/envs/{id}/files", get(cloud_files::list).delete(cloud_files::delete))
        .route("/cloud/envs/{id}/files/download", get(cloud_files::download))
        // (the body is read as it comes: the API's limit for bodies doesn't apply to it)
        .route("/cloud/envs/{id}/files/upload", axum::routing::put(cloud_files::upload))
        .route("/cloud/envs/{id}/files/folder", post(cloud_files::make_folder))
        .route("/cloud/envs/{id}/files/move", post(cloud_files::rename))
        .route("/cloud/envs/{id}/files/text", get(cloud_files::read_text).put(cloud_files::write_text))
        .route("/cloud/envs/{id}/ports/{port}", axum::routing::delete(cloud::delete_port))
        .route("/cloud/envs/{id}/console", get(cloud::console))
        .route("/cloud/envs/{id}/login", get(cloud::login).post(cloud::renew_login))
        .route("/cloud/envs/{id}/terminal", get(cloud::terminal))
        .route("/admin/cloud", get(cloud::admin_list))
        .route("/admin/cloud/restart", post(cloud::admin_restart))
        .route("/admin/cloud/users/{id}", axum::routing::put(cloud::admin_set_limit))
        .route("/projects", get(projects::list).post(projects::create))
        .route("/projects/{id}", get(projects::get).patch(projects::update).delete(projects::delete))
        .route("/projects/{id}/prefs", axum::routing::put(projects::set_prefs))
        .route("/projects/{id}/files", post(projects::add_file))
        .route("/projects/{id}/files/{file}", get(projects::file).delete(projects::delete_file))
        // Claude Code's way to Agora's tools while it writes an answer (the token is the credential)
        .route("/mcp/{token}", post(crate::chat::mcp_endpoint))
        // knowledge sources (RAG)
        .route("/connectors", get(connectors::list))
        .route("/connectors/{id}/token", axum::routing::put(connectors::connect).delete(connectors::disconnect))
        .route("/admin/connectors", get(connectors::admin_list).post(connectors::admin_create))
        .route("/admin/connectors/{id}", patch(connectors::admin_update).delete(connectors::admin_delete))
        // people's own connectors: their mail, HTTP listeners
        .route("/me/connectors", get(crate::user_connectors::list).post(crate::user_connectors::create))
        .route("/me/connectors/{id}", patch(crate::user_connectors::update).delete(crate::user_connectors::delete))
        .route("/me/connectors/{id}/token", post(crate::user_connectors::new_token))
        .route("/me/connectors/{id}/check", post(crate::user_connectors::check))
        .route("/hooks/{id}", post(crate::user_connectors::hook))
        // MCP servers of the organization: tools for models, calls people confirm
        .route("/mcp-servers", get(mcp::mine))
        .route("/mcp-servers/{id}/token", axum::routing::put(mcp::connect_token))
        .route("/mcp-servers/{id}/connection", delete(mcp::disconnect))
        .route("/mcp-servers/{id}/oauth", post(mcp::oauth_start))
        .route("/mcp/oauth/callback", get(mcp::oauth_callback))
        .route("/tool-calls/{id}/decision", post(mcp::decide))
        .route("/admin/mcp-servers", get(mcp::admin_list).post(mcp::admin_create))
        .route("/admin/mcp-servers/check", post(mcp::admin_check))
        .route("/admin/mcp-servers/{id}", patch(mcp::admin_update).delete(mcp::admin_delete))
        // Agora Desktop: signing a device in, its connection, administration
        .route("/desktop/login/start", post(desktop::login_start))
        .route("/desktop/login/poll", post(desktop::login_poll))
        .route("/desktop/login/{code}", get(desktop::login_info).post(desktop::login_decide))
        .route("/desktop/policy", get(desktop::my_policy))
        .route("/desktop/ws", get(desktop::ws))
        // models shared from a device: the server's own requests to them (the provider's token is
        // the credential; no session, so no CSRF header either)
        .route("/desktop/relay/{provider}/models", get(desktop::relay_models))
        .route("/desktop/relay/{provider}/{*path}", get(desktop::relay_request).post(desktop::relay_request))
        .route("/me/devices", get(desktop::my_devices))
        .route("/me/devices/{id}", delete(desktop::revoke_my_device))
        .route("/admin/desktop", get(desktop::admin_get))
        .route("/admin/desktop/features/{key}", axum::routing::put(desktop::admin_put_feature))
        .route("/admin/desktop/connectors", post(desktop::admin_create_connector))
        .route("/admin/desktop/connectors/{id}", patch(desktop::admin_update_connector).delete(desktop::admin_delete_connector))
        .route("/admin/desktop/devices/{id}", delete(desktop::admin_revoke_device))
        .route("/admin/desktop/tools", get(desktop::admin_tool_events))
        // OpenAI-compatible API (base URL: /api/v1)
        .route("/v1/models", get(openai_api::models))
        .route("/v1/chat/completions", post(openai_api::completions))
        // administration
        .route("/admin/overview", get(admin::overview))
        .route("/admin/users", get(admin::list_users).post(admin::create_user))
        .route("/admin/users/{id}", patch(admin::update_user))
        .route("/admin/users/{id}/chats", get(admin::user_chats))
        .route("/admin/groups", get(admin::list_groups).post(admin::create_group))
        .route("/admin/groups/{id}", patch(admin::update_group).delete(admin::delete_group))
        .route("/admin/providers", get(admin::list_providers).post(admin::create_provider))
        .route("/admin/providers/{id}", patch(admin::update_provider).delete(admin::delete_provider))
        .route("/admin/providers/{id}/discover", get(admin::discover))
        .route("/admin/models", get(admin::list_models).post(admin::create_model))
        .route("/admin/models/{id}", patch(admin::update_model).delete(admin::delete_model))
        .route("/admin/settings", get(admin::get_settings).put(admin::put_settings))
        .route("/admin/audit", get(admin::audit_log))
        .route("/admin/audit/verify", get(admin::audit_verify))
        .route("/admin/audit/export", get(admin::audit_export))
        .route("/admin/usage", get(admin::usage_summary))
        .route("/admin/usage/export", get(admin::usage_export))
        .route("/admin/web", get(admin::web_events))
        .route("/admin/chats/{id}", get(admin::inspect_chat))
        .route("/health", get(health))
        .route("/ready", get(ready))
        // messages can carry long documents and images
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
}

async fn health() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

async fn ready(axum::extract::State(state): axum::extract::State<AppState>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let ok = !state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) && sqlx::query("SELECT 1").execute(&state.db).await.is_ok();
    let code = if ok { axum::http::StatusCode::OK } else { axum::http::StatusCode::SERVICE_UNAVAILABLE };
    (code, axum::Json(serde_json::json!({ "status": if ok { "ok" } else { "unavailable" } }))).into_response()
}

pub fn router(state: AppState) -> Router {
    let spa = crate::web_assets::service(&state.config.static_dir);
    let hsts = state.config.base_url.starts_with("https://").then(|| {
        tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::STRICT_TRANSPORT_SECURITY,
            axum::http::HeaderValue::from_static("max-age=31536000"),
        )
    });
    let app = Router::new()
        .nest("/api", saml_routes(api()))
        .fallback_service(spa)
        .layer(tower_http::compression::CompressionLayer::new().compress_when(NotEventStream))
        .layer(tower_http::request_id::PropagateRequestIdLayer::x_request_id())
        .layer(tower_http::trace::TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
            let id = req.headers().get("x-request-id").and_then(|v| v.to_str().ok()).unwrap_or("-");
            tracing::info_span!("http", method = %req.method(), path = %req.uri().path(), request_id = %id)
        }))
        .layer(tower_http::request_id::SetRequestIdLayer::x_request_id(tower_http::request_id::MakeRequestUuid))
        .layer(tower_http::catch_panic::CatchPanicLayer::new())
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::X_CONTENT_TYPE_OPTIONS,
            axum::http::HeaderValue::from_static("nosniff"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::REFERRER_POLICY,
            axum::http::HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::X_FRAME_OPTIONS,
            axum::http::HeaderValue::from_static("DENY"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::CONTENT_SECURITY_POLICY,
            axum::http::HeaderValue::from_static(CSP),
        ));
    match hsts {
        Some(h) => app.layer(h),
        None => app,
    }
    .with_state(state)
}

/// Streamed answers must reach the browser chunk by chunk: no compression for event streams.
#[derive(Clone, Copy)]
struct NotEventStream;

impl tower_http::compression::predicate::Predicate for NotEventStream {
    fn should_compress<B: axum::body::HttpBody>(&self, response: &axum::http::Response<B>) -> bool {
        let sse = response.headers().get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/event-stream"));
        // downloads (a cloud environment's files) keep their length, so browsers show progress
        let download = response.headers().contains_key(axum::http::header::CONTENT_DISPOSITION);
        !sse && !download && tower_http::compression::predicate::DefaultPredicate::new().should_compress(response)
    }
}

/// SAML endpoints (assertion consumer service + SP metadata) when built with `--features saml`.
#[cfg(feature = "saml")]
fn saml_routes(api: Router<AppState>) -> Router<AppState> {
    api.route("/auth/sso/{id}/acs", post(crate::sso::saml::acs)).route("/auth/sso/{id}/metadata", get(crate::sso::saml::metadata))
}

#[cfg(not(feature = "saml"))]
fn saml_routes(api: Router<AppState>) -> Router<AppState> {
    api
}
