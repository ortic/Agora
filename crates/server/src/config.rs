use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Args;

/// Server configuration (CLI flags or `AGORA_*` environment variables). Everything an
/// administrator can change at runtime (models, budgets, web search, retention) lives in the
/// database instead and is edited in the admin UI.
#[derive(Debug, Clone, Args)]
pub struct Config {
    /// PostgreSQL connection URL.
    #[arg(long, env = "AGORA_DATABASE_URL", default_value = "postgres://agora:agora@127.0.0.1:55433/agora")]
    pub database_url: String,

    /// Address to listen on.
    #[arg(long, env = "AGORA_BIND", default_value = "127.0.0.1:8790")]
    pub bind: SocketAddr,

    /// Public base URL (SSO redirect URIs, absolute links).
    #[arg(long, env = "AGORA_BASE_URL", default_value = "http://127.0.0.1:8790")]
    pub base_url: String,

    /// Directory with the built frontend (`web/dist`). Served at `/`; the copy embedded in the
    /// binary is used when the directory has no build.
    #[arg(long, env = "AGORA_STATIC_DIR", default_value = "./web/dist")]
    pub static_dir: PathBuf,

    /// Key that encrypts provider API keys in the database (any string; 32+ random characters
    /// recommended, e.g. `openssl rand -hex 32`). Changing it makes stored keys unreadable.
    #[arg(long, env = "AGORA_SECRET_KEY", hide_env_values = true, default_value = "")]
    pub secret_key: String,

    /// Mark session cookies `Secure` (enable behind HTTPS).
    #[arg(long, env = "AGORA_SECURE_COOKIES", default_value_t = false)]
    pub secure_cookies: bool,

    /// Session lifetime in days.
    #[arg(long, env = "AGORA_SESSION_DAYS", default_value_t = 14)]
    pub session_days: i64,

    /// Sign out sessions inactive for this many minutes (0 = only the absolute lifetime).
    #[arg(long, env = "AGORA_SESSION_IDLE_MINUTES", default_value_t = 0)]
    pub session_idle_minutes: u64,

    /// External sign-in providers as a JSON list (OIDC, GitHub, LDAP, SAML; see README).
    #[arg(long, env = "AGORA_AUTH_PROVIDERS", hide_env_values = true)]
    pub auth_providers: Option<String>,

    /// File with the provider list (JSON), e.g. a mounted Kubernetes secret.
    #[arg(long, env = "AGORA_AUTH_PROVIDERS_FILE")]
    pub auth_providers_file: Option<PathBuf>,

    /// Turn off local passwords (SSO only; LDAP still signs in with username and password).
    #[arg(long, env = "AGORA_DISABLE_PASSWORD_LOGIN", default_value_t = false)]
    pub disable_password_login: bool,

    /// Let `fetch_url` and model providers reach private / loopback addresses for page fetches
    /// (off by default: SSRF protection). Providers themselves may always be private.
    #[arg(long, env = "AGORA_FETCH_ALLOW_PRIVATE", default_value_t = false)]
    pub fetch_allow_private: bool,

    /// Seconds a model may take to start answering (and between streamed chunks).
    #[arg(long, env = "AGORA_MODEL_TIMEOUT_SECS", default_value_t = 300)]
    pub model_timeout_secs: u64,

    /// Seconds a model that makes pictures, speech or videos (`generate_image`, `generate_audio`,
    /// `generate_video`) may take: they answer all at once, often from a GPU in your own network
    /// (a video: from being asked for until it is downloaded).
    #[arg(long, env = "AGORA_GENERATE_TIMEOUT_SECS", default_value_t = 900)]
    pub generate_timeout_secs: u64,

    /// Seconds one tool call of an MCP server (a connector) may take.
    #[arg(long, env = "AGORA_MCP_CALL_TIMEOUT_SECS", default_value_t = 900)]
    pub mcp_call_timeout_secs: u64,

    /// The Claude Code program, for models that answer through it (`claude -p`).
    #[arg(long, env = "AGORA_CLAUDE_BIN", default_value = "claude")]
    pub claude_bin: String,

    /// Where Claude Code runs: an empty folder per chat (its sessions are kept by Claude Code itself).
    #[arg(long, env = "AGORA_CLAUDE_DIR", default_value = "./data/claude-code")]
    pub claude_dir: PathBuf,

    /// May administrators define MCP servers that are programs started on this server
    /// (`mcp_stdio`)? MCP servers at a URL are always possible.
    #[arg(long, env = "AGORA_MCP_STDIO", default_value_t = true, action = clap::ArgAction::Set)]
    pub mcp_stdio: bool,

    /// Where MCP server programs run: a folder per server.
    #[arg(long, env = "AGORA_MCP_DIR", default_value = "./data/mcp")]
    pub mcp_dir: PathBuf,

    /// Where cloud environments keep their system images and disks.
    #[arg(long, env = "AGORA_CLOUD_DIR", default_value = "./data/cloud")]
    pub cloud_dir: PathBuf,

    /// The QEMU program that runs cloud environments (default: `qemu-system-<this machine's architecture>`).
    #[arg(long, env = "AGORA_QEMU")]
    pub qemu: Option<String>,

    /// `qemu-img`, for the environments' disks.
    #[arg(long, env = "AGORA_QEMU_IMG", default_value = "qemu-img")]
    pub qemu_img: String,

    /// How cloud environments are run: `kvm` (hardware virtualization, /dev/kvm), `tcg`
    /// (emulation: works without KVM, but slowly), or `kvm:tcg` (KVM where it can be used).
    #[arg(long, env = "AGORA_CLOUD_ACCEL", default_value = "kvm")]
    pub cloud_accel: String,

    /// The server's graphics card for cloud environments (shared with them: OpenGL and Vulkan
    /// through virtio-gpu, not CUDA): `auto` (when the server has a render node Agora's user may
    /// use and QEMU can share it), `none`, or the render node (`/dev/dri/renderD128`).
    #[arg(long, env = "AGORA_CLOUD_GPU", default_value = "auto")]
    pub cloud_gpu: String,

    /// Ports of the server for the cloud environments' apps (`8401-8499`): every project's folder
    /// gets one, which leads to a port in its environment (443 unless changed). Empty: none.
    #[arg(long, env = "AGORA_CLOUD_PORTS", default_value = "8401-8499")]
    pub cloud_ports: String,

    /// How those ports are reached: `tailscale` (`tailscale serve`, HTTPS on the machine's
    /// tailnet name; the user Agora runs as must be tailscale's operator), `none` (only on
    /// 127.0.0.1 of the server), or `auto` (tailscale when the base URL is a ts.net name).
    #[arg(long, env = "AGORA_CLOUD_PUBLISH", default_value = "auto")]
    pub cloud_publish: String,

    /// UEFI firmware for cloud environments on ARM (e.g. /usr/share/AAVMF/AAVMF_CODE.fd).
    #[arg(long, env = "AGORA_CLOUD_FIRMWARE")]
    pub cloud_firmware: Option<PathBuf>,

    /// Log format: `text` or `json`.
    #[arg(long, env = "AGORA_LOG_FORMAT", default_value = "text")]
    pub log_format: String,

    /// Trust `X-Forwarded-For` / `X-Real-IP` for client addresses (behind a reverse proxy).
    #[arg(long, env = "AGORA_TRUST_PROXY", default_value_t = false)]
    pub trust_proxy: bool,
}
