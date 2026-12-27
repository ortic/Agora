//! Organisation-wide settings, edited in the admin UI (stored as JSON in the `settings` row).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::app::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Organisation name (header, page title).
    pub name: String,
    /// What the audit log keeps of prompts and answers: `full` (the text) or `metadata`
    /// (sizes, model, ids; the conversation itself stays in the chat tables either way).
    pub audit_content: String,
    /// Days after which chats people deleted are purged for good (`None`: never).
    pub chat_retention_days: Option<u32>,
    /// Days after which audit events are purged (`None`: keep forever).
    pub audit_retention_days: Option<u32>,
    /// Monthly budget per person in USD unless a group or the person has their own (`None`: unlimited).
    pub default_monthly_budget_usd: Option<f64>,
    /// Model requests per person per minute (`None`: unlimited).
    pub rate_limit_per_minute: Option<u32>,
    /// Answers the server writes at once, over all people: chats, their sub-agents, schedules
    /// (`None`: unlimited). One more waits in line until another ends (see `gate`).
    pub max_running_answers: Option<u32>,
    /// Model new chats start with.
    pub default_model_id: Option<Uuid>,
    /// Model that writes chat titles (`None`: the chat's own model; titles cost a little).
    pub title_model_id: Option<Uuid>,
    /// Instructions put in front of every conversation (organisation policy, tone, …).
    pub system_prompt: Option<String>,
    /// Notice shown above the message box (e.g. "Conversations are logged. No customer data.").
    pub notice: Option<String>,
    /// May people set a system prompt of their own per chat?
    pub allow_user_system_prompt: bool,
    /// May people connect things of their own (their mail, HTTP listeners) under Connectors?
    pub personal_connectors: bool,
    pub web_search: WebSearch,
    pub speech: Speech,
    pub agents: Agents,
}

/// Sub-agents: other instances of a model that an answer hands parts of its work to.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Agents {
    /// May models hand work to sub-agents at all? (With the tools of a computer or a cloud
    /// environment, the Desktop settings must allow it too.)
    pub enabled: bool,
    /// Tool calls one sub-agent inside an answer (`task`) may make, where the Desktop settings don't say.
    pub max_tool_calls: u32,
    /// Agents with a chat of their own one person may have running at once.
    pub max_running: u32,
    /// How many levels of agents may start agents (0: none have a chat of their own).
    pub max_depth: u32,
    /// May the model that starts a sub-agent choose its model (of those the person may use) and effort?
    pub choose_model: bool,
    pub types: Vec<AgentType>,
}

impl Default for Agents {
    fn default() -> Self {
        Agents { enabled: true, max_tool_calls: 30, max_running: 4, max_depth: 1, choose_model: true, types: vec![] }
    }
}

/// A kind of sub-agent the administrators defined ("explorer", "reviewer", …).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentType {
    pub name: String,
    /// what the model is told it is for
    pub description: String,
    /// its instructions
    pub prompt: String,
    /// the model of its chat (`None`: the model that starts it); a sub-agent inside an answer keeps that answer's model unless the call names one
    pub model_id: Option<Uuid>,
    /// only tools that read
    pub read_only: bool,
}

impl Agents {
    pub fn find(&self, name: &str) -> Option<&AgentType> {
        let name = name.trim();
        self.types.iter().find(|t| !name.is_empty() && t.name.trim().eq_ignore_ascii_case(name))
    }
}

/// Dictation and reading aloud. Each is off, done by the person's browser (nothing passes
/// through Agora), or done by a provider that copies OpenAI's audio API (metered and recorded).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Speech {
    /// Dictation: `off`, `browser` (the browser's speech recognition: Chrome, Edge and Safari
    /// send the audio to their maker) or `provider` (`POST /audio/transcriptions`).
    pub input: String,
    pub input_provider_id: Option<Uuid>,
    /// `whisper-1`, `gpt-4o-mini-transcribe`, `Systran/faster-whisper-large-v3`, …
    pub input_model: String,
    /// USD per minute of audio
    pub input_price_per_minute: f64,
    /// Reading aloud: `off`, `browser` (the voices of the person's computer) or `provider`
    /// (`POST /audio/speech`).
    pub output: String,
    pub output_provider_id: Option<Uuid>,
    /// `tts-1`, `gpt-4o-mini-tts`, `kokoro`, …
    pub output_model: String,
    /// Voices people choose from; the first is used unless they picked another.
    pub voices: Vec<String>,
    /// USD per million characters read
    pub output_price_per_million_chars: f64,
}

impl Default for Speech {
    fn default() -> Self {
        Speech {
            input: "off".into(),
            input_provider_id: None,
            input_model: String::new(),
            input_price_per_minute: 0.0,
            // the computer's own voices: nothing leaves it
            output: "browser".into(),
            output_provider_id: None,
            output_model: String::new(),
            voices: vec![],
            output_price_per_million_chars: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebSearch {
    /// `none`, `searxng`, `brave`, `serper` or `tavily`
    pub engine: String,
    /// SearXNG base URL (`https://searx.example.com`)
    pub url: Option<String>,
    /// encrypted API key (Brave, Tavily), base64; never sent to the browser
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_enc: Option<String>,
    pub max_results: u32,
    /// Let models open web pages (`fetch_url`).
    pub fetch_enabled: bool,
    /// Use Claude's own server-side web search for Claude models instead of the engine above.
    pub claude_native: bool,
    /// Domains never searched or fetched (subdomains included).
    pub blocked_domains: Vec<String>,
    /// Tool calls per answer.
    pub max_tool_calls: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            name: "Agora".into(),
            audit_content: "full".into(),
            chat_retention_days: Some(90),
            audit_retention_days: None,
            default_monthly_budget_usd: None,
            rate_limit_per_minute: Some(30),
            max_running_answers: None,
            default_model_id: None,
            title_model_id: None,
            system_prompt: None,
            notice: None,
            allow_user_system_prompt: true,
            personal_connectors: true,
            web_search: WebSearch::default(),
            speech: Speech::default(),
            agents: Agents::default(),
        }
    }
}

impl Default for WebSearch {
    fn default() -> Self {
        WebSearch {
            engine: "none".into(),
            url: None,
            api_key_enc: None,
            max_results: 6,
            fetch_enabled: true,
            claude_native: false,
            blocked_domains: vec![],
            max_tool_calls: 6,
        }
    }
}

impl WebSearch {
    /// Whether any kind of web access is available (an engine, or Claude's own search).
    pub fn available(&self) -> bool {
        self.engine != "none" || self.claude_native
    }

    pub fn blocked(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.blocked_domains
            .iter()
            .map(|d| d.trim().trim_start_matches("*.").to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .any(|d| host == d || host.ends_with(&format!(".{d}")))
    }
}

pub async fn load(state: &AppState) -> anyhow::Result<Settings> {
    let v: serde_json::Value = sqlx::query_scalar("SELECT data FROM settings WHERE id").fetch_one(&state.db).await?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

pub async fn save(state: &AppState, s: &Settings) -> anyhow::Result<()> {
    sqlx::query("UPDATE settings SET data = $1, updated_at = now() WHERE id").bind(serde_json::to_value(s)?).execute(&state.db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn blocked_domains_cover_subdomains() {
        let w = super::WebSearch { blocked_domains: vec!["example.com".into(), "*.bad.org".into()], ..Default::default() };
        assert!(w.blocked("example.com"));
        assert!(w.blocked("www.Example.com."));
        assert!(w.blocked("x.bad.org"));
        assert!(!w.blocked("notexample.com"));
    }
}
