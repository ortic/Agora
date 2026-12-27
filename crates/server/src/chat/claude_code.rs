//! Models that answer through Claude Code: the server runs `claude -p` for an answer and
//! relays what it streams. Claude Code brings its own agent loop (its context handling,
//! sub-agents, planning); it gets none of its built-in tools that touch files, run commands
//! or reach the web. Its tools are Agora's, offered over MCP by this server for the length of
//! the answer: web search and page fetches, the organization's knowledge, and the tools on the
//! person's computer through their desktop app. So grants, approvals and the records of every
//! call are the same as with any other model.
//!
//! A chat continues the Claude Code session of the answer before (`--resume` with
//! `--fork-session`, so every answer has a session of its own and branches work); a chat
//! that has none yet starts one with the conversation so far as text.

use std::process::Stdio;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::*;

/// The name Claude Code knows our MCP server by (its tools are `mcp__agora__<name>`).
const SERVER: &str = "agora";
/// Claude Code's own sub-agent tool: the only built-in one it keeps.
const SUBAGENT_TOOL: &str = "Task";
/// What its calls are named in the stream: newer versions call the tool `Agent` (and take `Task` for it).
const SUBAGENT_NAMES: [&str; 2] = ["Task", "Agent"];
/// What a model writes when it puts a tool call into its text instead of making it (it has no
/// such tool, or forgot how): never carried out, so the answer is stopped.
const FAKE_CALLS: [&str; 2] = ["<invoke name=\"", "<function_calls>"];
/// Claude Code's own tools, which its built-in instructions talk about but it doesn't get here.
const BUILT_IN: &str = "Bash, Read, Write, Edit, MultiEdit, Glob, Grep, LS, NotebookEdit, WebFetch, WebSearch, TodoWrite";

/// What the model is told about its tools: Claude Code's instructions are about tools it
/// doesn't have here, and a model without any writes calls of them out as text.
fn tools_note(tools: &[ToolDef], subagents: bool) -> String {
    let has = |n: &str| tools.iter().any(|t| t.name == n);
    let mut s = format!(
        "\n\nTools: Claude Code's own tools ({BUILT_IN}) aren't available in this conversation, whatever other instructions say about them. \
         Call tools only by tool use, never by writing a call out in your answer (as XML like <invoke> or <function_calls>, or as JSON): \
         a call written as text isn't carried out, nobody sees a result, and the user sees the markup."
    );
    if tools.is_empty() {
        s.push_str(&format!(
            " You have no tools{} here: you can't run commands, read or change files, or open web pages. Answer from what you know, and when a request \
             needs something you can't do here (such as running a command on a machine or looking at files), say so plainly instead of trying. \
             To let you run commands and work on code, the user can turn on their cloud environment (the Server toggle in the message box) or \
             work through Agora Desktop.",
            if subagents { " but sub-agents (which have none either)" } else { "" }
        ));
        return s;
    }
    s.push_str(" Your tools are those of the MCP server \"agora\" (named mcp__agora__…).");
    if has("run_command") {
        s.push_str(
            " In place of Claude Code's own tools use: run_command for shell commands (instead of Bash; command_output and stop_command for \
             long-running ones), read_file (instead of Read), write_file (instead of Write), edit_file (instead of Edit), list_files (instead of LS \
             and Glob), search_files (instead of Grep), and collect_files to gather what a task is about in one call. They act where the notes \
             above say (the cloud environment or the user's dev container), not on the machine Claude Code itself runs on.",
        );
    } else {
        s.push_str(
            " None of them runs commands or works on files: when a request needs that, say so instead of trying, and mention that the user can \
             turn on their cloud environment (the Server toggle in the message box) or work through Agora Desktop.",
        );
    }
    if has(WEB_SEARCH) {
        s.push_str(&format!(
            " For the web use {WEB_SEARCH}{} (instead of WebSearch and WebFetch).",
            if has(FETCH_URL) { format!(" and {FETCH_URL}") } else { String::new() }
        ));
    }
    s
}

/// Holds back text that may be the start of a tool call written out as text, and finds one.
/// Calls inside a fenced code block (an example, a quote) are text like any other.
#[derive(Default)]
struct TextGuard {
    held: String,
    /// ``` seen in what was let through
    fences: usize,
    /// the end of what was let through, for a fence split between deltas
    tail: String,
}

impl TextGuard {
    /// What may be shown of the text so far; `Err` with what comes before a call written out.
    fn push(&mut self, d: &str) -> Result<String, String> {
        self.held.push_str(d);
        let scan = format!("{}{}", self.tail, self.held);
        let off = self.tail.len();
        let first = FAKE_CALLS.iter().filter_map(|m| scan.find(m)).filter(|&i| i + 1 > off).min();
        if let Some(i) = first {
            let inside = (self.fences + scan[..i].matches("```").count() - self.tail.matches("```").count()) % 2 == 1;
            if !inside {
                let before = self.held[..i - off].to_string();
                self.held.clear();
                return Err(before);
            }
        }
        // what could still turn into a call stays held
        let held = &self.held;
        let keep = FAKE_CALLS.iter().flat_map(|m| (1..m.len()).filter(|&n| held.ends_with(&m[..n])).max()).max().unwrap_or(0);
        let out: String = self.held[..self.held.len() - keep].to_string();
        self.held.drain(..out.len());
        self.let_through(&out);
        Ok(out)
    }

    /// The rest, at the end of a text block.
    fn flush(&mut self) -> String {
        let out = std::mem::take(&mut self.held);
        self.let_through(&out);
        out
    }

    fn let_through(&mut self, out: &str) {
        let joined = format!("{}{out}", self.tail);
        self.fences += joined.matches("```").count() - self.tail.matches("```").count();
        let start = joined.len().saturating_sub(2);
        let start = (start..=joined.len()).find(|&i| joined.is_char_boundary(i)).unwrap_or(joined.len());
        self.tail = joined[start..].to_string();
    }
}

/// An answer Claude Code is writing: what its tool calls need.
pub struct McpRun {
    job: Arc<Job>,
    hub: Arc<Hub>,
    cancel: CancellationToken,
    http: reqwest::Client,
    ep: llm::Endpoint,
    sources: Vec<crate::connectors::Linked>,
    mcp: Vec<crate::mcp::McpTool>,
    generators: Vec<ModelRow>,
    search_key: Option<String>,
    tools: Vec<ToolDef>,
    /// tool calls left for this answer
    budget: Mutex<usize>,
    /// when the answer's time is up
    deadline: Option<Instant>,
    agent_req: llm::Request,
    spent: Mutex<(llm::Usage, f64)>,
    media: Mutex<HashMap<usize, Vec<llm::Media>>>,
}

/// `POST /api/mcp/{token}`: the MCP server (streamable HTTP, plain JSON answers) of one
/// running answer. The token in the path is the credential: random, known only to the
/// `claude` process started for that answer, and gone when the answer ends.
pub async fn mcp_endpoint(State(state): State<AppState>, Path(token): Path<String>, body: axum::body::Bytes) -> Response {
    let Some(run) = state.mcp_runs.get(&token).map(|r| r.clone()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "not JSON").into_response();
    };
    // notifications get no answer
    let Some(id) = req.get("id").filter(|i| !i.is_null()).cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match req["method"].as_str().unwrap_or_default() {
        "initialize" => Ok(json!({
            "protocolVersion": req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "Agora", "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": run.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": t.schema })).collect::<Vec<_>>()
        })),
        "tools/call" => Ok(call_tool(&run, &req["params"]).await),
        other => Err(json!({ "code": -32601, "message": format!("method {other} isn't supported") })),
    };
    let answer = match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    };
    axum::Json(answer).into_response()
}

/// Runs one of Agora's tools for Claude Code, as the tool loop would for any other model.
async fn call_tool(run: &McpRun, params: &Value) -> Value {
    let text = |text: &str, is_error: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": is_error });
    let name = params["name"].as_str().unwrap_or_default();
    if !run.tools.iter().any(|t| t.name == name) {
        return text(&format!("Unknown tool {name}."), true);
    }
    if run.cancel.is_cancelled() {
        return text("Stopped by the user.", true);
    }
    {
        let mut left = run.budget.lock().expect("budget");
        if *left == 0 {
            return text(LIMIT_REACHED, true);
        }
        *left -= 1;
    }
    let call = ToolCall {
        id: new_id().to_string(),
        name: name.to_string(),
        input: if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) },
    };
    let tooling = Tooling {
        http: &run.http,
        ep: &run.ep,
        agent: &run.agent_req,
        agent_calls: 0,
        search_key: run.search_key.as_deref(),
        sources: &run.sources,
        mcp: &run.mcp,
        generators: &run.generators,
        mail: None,
        cancel: &run.cancel,
        media: &run.media,
        spent: &run.spent,
        deadline: run.deadline,
    };
    let (content, is_error) = run_tool(&run.job, &run.hub, &call, &tooling, None).await;
    let mut blocks = vec![json!({ "type": "text", "text": if content.is_empty() { "(no output)" } else { content.as_str() } })];
    for m in tooling.returned(&call) {
        if m.is_image() {
            blocks.push(json!({ "type": "image", "data": m.data, "mimeType": m.media_type }));
        } else {
            blocks.push(json!({ "type": "text", "text": format!("[{} can't be passed on here: only images can.]", m.name) }));
        }
    }
    json!({ "content": blocks, "isError": is_error })
}

/// How one run of `claude` ended.
#[derive(Default)]
struct Ran {
    session: Option<String>,
    usage: llm::Usage,
    reported_cost: f64,
    model: String,
    /// why it failed
    error: Option<String>,
    /// text or tool calls came: the run isn't repeated
    produced: bool,
}

/// Where the server reaches itself (the MCP endpoint `claude` connects to).
fn own_url(state: &AppState) -> String {
    let bind = state.config.bind;
    let host = if bind.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else if bind.is_ipv6() {
        format!("[{}]", bind.ip())
    } else {
        bind.ip().to_string()
    };
    format!("http://{host}:{}", bind.port())
}

/// The conversation before the message being answered, as text (for a session that starts
/// in the middle of a chat).
fn transcript(messages: &[Msg]) -> Option<String> {
    let mut s = String::new();
    for m in messages {
        let (who, text) = match m {
            Msg::Plain { role, content } => (
                if *role == Role::User { "User" } else { "Assistant" },
                content.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n"),
            ),
            Msg::AnthropicRaw { fallback_text, .. } => ("Assistant", fallback_text.clone()),
        };
        let text = match FAKE_CALLS.iter().filter_map(|m| text.find(m)).min() {
            Some(i) => format!("{}\n[The answer stopped here: it wrote tool calls out as text, which weren't carried out.]", &text[..i]),
            None => text,
        };
        if !text.trim().is_empty() {
            s.push_str(&format!("{who}: {}\n\n", text.trim()));
        }
    }
    if s.is_empty() {
        return None;
    }
    // the end matters most
    let n = s.chars().count();
    let s = if n > 200_000 { format!("[…]{}", s.chars().skip(n - 200_000).collect::<String>()) } else { s };
    Some(format!("<conversation-so-far>\n{}\n</conversation-so-far>\n\nThe user's next message:", s.trim()))
}

/// Answers `job` through Claude Code.
pub(super) async fn run(job: Job, hub: Arc<Hub>, cancel: CancellationToken) {
    let started = Instant::now();
    let state = job.state.clone();
    let job = Arc::new(job);
    let fail = |msg: String| Outcome { status: "error", error: Some(msg), ..Default::default() };

    // Agora's tools for this answer
    let ws = &job.settings.web_search;
    let can = job.model.cap("tools");
    let engine = job.web && can && ws.engine != "none";
    let mut tools = tool_defs(engine, engine && ws.fetch_enabled);
    let sources = if job.knowledge && can { crate::connectors::linked(&state, job.user.id).await.unwrap_or_default() } else { vec![] };
    tools.extend(sources.iter().map(crate::connectors::tool_def));
    let generators = if can { crate::catalog::generators(&state, &job.user).await } else { vec![] };
    tools.extend(super::generate::tool_defs(&generators));
    let mcp = if job.mcp && can {
        crate::mcp::tools_for(&state, job.user.id, job.model.id, &job.project.as_ref().map(|p| p.prefs.mcp.clone()).unwrap_or_default()).await
    } else {
        vec![]
    };
    tools.extend(mcp.iter().filter(|t| !tools.iter().any(|x| x.name == t.def.name)).map(|t| t.def.clone()).collect::<Vec<_>>());
    let desktop = job.desktop.as_ref().filter(|_| can);
    if let Some(d) = desktop {
        let local: Vec<_> = d.tools.iter().filter(|t| !tools.iter().any(|x| x.name == t.def.name)).map(|t| t.def.clone()).collect();
        tools.extend(local);
    }
    // agents with a chat of their own (inside the answer Claude Code has its own sub-agents)
    super::agent_tools(&job, &mut tools, &sources, &mcp, false).await;
    let limits = super::limits(&job, !mcp.is_empty());
    let subagents = super::subagents(&job);
    let tool_secs = desktop.map_or(600, |d| d.policy.general.tool_timeout_secs.clamp(10, 86_400));
    // a call of an MCP server may wait for the person's confirmation, then run
    let tool_secs = if mcp.is_empty() { tool_secs } else { tool_secs.max((crate::mcp::APPROVAL_TIMEOUT + crate::mcp::call_timeout()).as_secs()) };
    let system = system_prompt(&job, engine, &sources, &mcp) + &super::generate::note(&generators) + &tools_note(&tools, subagents);
    let code_tools = tools.iter().any(|t| t.name == "run_command");

    let flushing = CancellationToken::new();
    {
        let (state, hub, stop, id) = (state.clone(), hub.clone(), flushing.clone(), job.assistant_msg);
        tokio::spawn(async move {
            // (said once, not every time)
            let mut failing = false;
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(1500)) => {}
                }
                let res = super::save_progress(&state, &hub, id).await;
                if let Err(e) = &res
                    && !failing
                {
                    tracing::warn!(message = %id, "saving the answer so far failed: {e}");
                }
                failing = res.is_err();
            }
        });
    }
    let done = |out: Outcome| async {
        flushing.cancel();
        finish(&job, &hub, out, started).await;
    };

    let ep = match crate::catalog::endpoint(&state, job.model.provider_id).await {
        Ok(ep) => ep,
        Err(e) => return done(fail(format!("the model's provider isn't usable: {e}"))).await,
    };
    let messages = match history(&state, job.user_msg).await {
        Ok(m) if !m.is_empty() => m,
        Ok(_) => return done(fail("the conversation is empty".into())).await,
        Err(e) => return done(fail(format!("couldn't load the conversation: {e}"))).await,
    };
    // the session of the answer this message follows
    // (not one whose answer wrote tool calls out as text: the model would go on doing that)
    let resume: Option<String> = sqlx::query_as::<_, (Option<String>, String)>(
        "WITH RECURSIVE path AS (
            SELECT id, parent_id, role, raw, content, 0 AS depth FROM messages WHERE id = $1
            UNION ALL
            SELECT m.id, m.parent_id, m.role, m.raw, m.content, path.depth + 1 FROM messages m JOIN path ON m.id = path.parent_id)
         SELECT raw->'claudeCode'->>'sessionId', content FROM path WHERE role = 'assistant' AND depth > 0 ORDER BY depth LIMIT 1",
    )
    .bind(job.user_msg)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .filter(|(_, content)| !FAKE_CALLS.iter().any(|m| content.contains(m)))
    .and_then(|(sid, _)| sid);
    let (earlier, last) = messages.split_at(messages.len() - 1);
    let question: Vec<Value> = llm::anthropic::messages_json(last).first().and_then(|m| m["content"].as_array().cloned()).unwrap_or_default();

    // one answer can't spend more than what is left of the person's budget
    let budget_left = match crate::usage::budget(&state, job.user.id, &job.settings).await {
        Ok(b) => b.limit.map(|l| (l - b.spent).max(0.01)),
        Err(_) => None,
    };
    let token = crate::auth::random_token();
    let search_key = ws.api_key_enc.as_deref().and_then(base64_decode).and_then(|k| state.secrets.decrypt(&k).ok());
    let run = Arc::new(McpRun {
        job: job.clone(),
        hub: hub.clone(),
        cancel: cancel.clone(),
        http: llm::client(state.config.model_timeout_secs),
        ep: ep.clone(),
        sources,
        mcp,
        generators,
        search_key,
        tools,
        budget: Mutex::new(limits.calls),
        deadline: limits.time.map(|t| started + t),
        agent_req: llm::Request::default(),
        spent: Mutex::new((llm::Usage::default(), 0.0)),
        media: Mutex::new(HashMap::new()),
    });
    state.mcp_runs.insert(token.clone(), run.clone());

    let dir = state.config.claude_dir.join(job.chat_id.to_string());
    let mut out = Outcome { status: "complete", ..Default::default() };
    let mut ran = Ran::default();
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        ran.error = Some(format!("the folder for Claude Code's sessions ({}) can't be created: {e}", dir.display()));
    } else {
        // a session that is gone (another server, cleaned up) is replaced by a new one that is told the conversation
        for session in [resume.as_deref(), None].into_iter().take(if resume.is_some() { 2 } else { 1 }) {
            let mut content = question.clone();
            if session.is_none() {
                if let Some(t) = transcript(earlier) {
                    content.insert(0, json!({ "type": "text", "text": t }));
                }
                // a new session is given the project's images and PDFs; a resumed one has them
                if let Some(p) = job.project.as_ref().filter(|p| !p.media.is_empty() && job.model.cap("vision")) {
                    let files = [Msg::Plain { role: llm::Role::User, content: p.media.iter().map(llm::Media::block).collect() }];
                    let blocks = llm::anthropic::messages_json(&files).first().and_then(|m| m["content"].as_array().cloned()).unwrap_or_default();
                    content.splice(0..0, blocks);
                }
            }
            let spec = Spec {
                dir: &dir,
                token: &token,
                system: &system,
                session,
                content,
                subagents,
                tool_secs,
                has_tools: !run.tools.is_empty(),
                code_tools,
                budget_left,
            };
            ran = claude(&job, &hub, &ep, &cancel, spec).await;
            if ran.error.is_none() || ran.produced || cancel.is_cancelled() {
                break;
            }
        }
    }
    state.mcp_runs.remove(&token);
    let _ = tokio::fs::remove_file(dir.join(format!(".system-{}.md", job.assistant_msg))).await;

    let cost = crate::usage::record_reported(
        &state,
        crate::usage::Record {
            user: Some(job.user.id),
            chat: Some(job.chat_id),
            message: Some(job.assistant_msg),
            model: &job.model,
            source: "chat",
            usage: ran.usage,
            latency_ms: started.elapsed().as_millis() as i64,
            status: if cancel.is_cancelled() {
                "stopped"
            } else if ran.error.is_some() {
                "error"
            } else {
                "ok"
            },
            error: ran.error.clone().filter(|_| !cancel.is_cancelled()),
        },
        // without prices on the model, what Claude Code itself reports
        ran.reported_cost,
    )
    .await;
    out.usage = ran.usage;
    out.cost = cost;
    out.model_name = ran.model;
    if cancel.is_cancelled() {
        out.status = "stopped";
    } else if let Some(e) = ran.error {
        tracing::warn!(model = %job.model.model, "claude code failed: {e}");
        out.status = "error";
        out.error = Some(e);
    }
    if out.status == "complete"
        && let Some(sid) = ran.session
    {
        out.raw = Some(json!({ "claudeCode": { "sessionId": sid } }));
    }
    done(out).await;
}

/// What one run of `claude` is given.
struct Spec<'a> {
    dir: &'a std::path::Path,
    token: &'a str,
    system: &'a str,
    session: Option<&'a str>,
    content: Vec<Value>,
    subagents: bool,
    tool_secs: u64,
    has_tools: bool,
    /// Agora's tools for commands and files are among them
    code_tools: bool,
    /// what the person's monthly budget still allows (USD)
    budget_left: Option<f64>,
}

/// Runs `claude -p` once and relays what it streams to the chat.
async fn claude(job: &Job, hub: &Hub, ep: &llm::Endpoint, cancel: &CancellationToken, spec: Spec<'_>) -> Ran {
    let state = &job.state;
    let mut ran = Ran::default();
    let mcp = json!({ "mcpServers": { SERVER: { "type": "http", "url": format!("{}/api/mcp/{}", own_url(state), spec.token) } } });
    let mut cmd = tokio::process::Command::new(&state.config.claude_bin);
    cmd.current_dir(spec.dir)
        .args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--input-format", "stream-json"])
        // none of its own tools for files, commands or the web: only ours (and its sub-agents, when granted)
        .args(["--tools", if spec.subagents { SUBAGENT_TOOL } else { "" }])
        .args(["--strict-mcp-config", "--mcp-config", &mcp.to_string()])
        .args(["--allowedTools", &format!("mcp__{SERVER}")])
        .args(["--permission-prompts", "none"])
        // nothing of the server account's own Claude Code setup: its settings, hooks, commands
        .args(["--setting-sources", "", "--disable-slash-commands"])
        .args(["--system-prompt-snapshot", "off"])
        .args(["--model", &job.model.model]);
    // one argument holds about 128 KB: longer instructions (a project's files) go through a file
    let system_file = spec.dir.join(format!(".system-{}.md", job.assistant_msg));
    if spec.system.len() > 60_000 {
        if let Err(e) = tokio::fs::write(&system_file, spec.system).await {
            ran.error = Some(format!("couldn't write the instructions for Claude Code: {e}"));
            return ran;
        }
        cmd.arg("--append-system-prompt-file").arg(&system_file);
    } else {
        cmd.args(["--append-system-prompt", spec.system]);
    }
    if let Some(s) = spec.session {
        cmd.args(["--resume", s, "--fork-session"]);
    }
    if let Some(e) = job.effort.as_deref().or(job.model.param_str("effort").as_deref()).filter(|e| matches!(*e, "low" | "medium" | "high" | "xhigh" | "max")) {
        cmd.args(["--effort", e]);
    }
    if let Some(left) = spec.budget_left {
        cmd.args(["--max-budget-usd", &format!("{left:.2}")]);
    }
    cmd.env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("MCP_TOOL_TIMEOUT", ((spec.tool_secs + 120) * 1000).to_string())
        .env("MAX_MCP_OUTPUT_TOKENS", "60000");
    // with a key the provider's account pays; without one, the account `claude` is signed in with on this server
    if let Some(key) = ep.api_key.as_deref().filter(|k| !k.is_empty()) {
        cmd.env("ANTHROPIC_API_KEY", key);
    }
    if ep.base_url.starts_with("http") && ep.base_url.trim_end_matches('/') != llm::anthropic::DEFAULT_URL {
        cmd.env("ANTHROPIC_BASE_URL", &ep.base_url);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            ran.error = Some(if e.kind() == std::io::ErrorKind::NotFound {
                format!("Claude Code isn't installed on the server (`{}` wasn't found; see AGORA_CLAUDE_BIN)", state.config.claude_bin)
            } else {
                format!("Claude Code couldn't be started: {e}")
            });
            return ran;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let line = json!({ "type": "user", "message": { "role": "user", "content": spec.content } }).to_string() + "\n";
        let _ = stdin.write_all(line.as_bytes()).await;
    }
    let errors = child.stderr.take().map(|mut e| {
        tokio::spawn(async move {
            let mut text = String::new();
            let _ = (&mut e).take(20_000).read_to_string(&mut text).await;
            text
        })
    });
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    // its sub-agents, by the id of the call that started them
    let mut agents: HashMap<String, (String, String)> = HashMap::new();
    let mut wrote = false;
    let mut ended = false;
    let mut guard = TextGuard::default();
    // the tool call the model is writing out (its name, the size of its input so far), and when the page last heard of it
    let mut writing: Option<(String, usize)> = None;
    let mut told = std::time::Instant::now();
    loop {
        let line = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.start_kill();
                break;
            }
            l = lines.next_line() => match l {
                Ok(Some(l)) => l,
                _ => break,
            },
        };
        let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
        let main = ev["parent_tool_use_id"].is_null();
        match ev["type"].as_str().unwrap_or_default() {
            "system" if ev["subtype"] == "init" => {
                ran.session = ev["session_id"].as_str().map(String::from);
                ran.model = ev["model"].as_str().unwrap_or_default().to_string();
                let connected = ev["mcp_servers"].as_array().is_some_and(|s| s.iter().any(|m| m["name"] == SERVER && m["status"] == "connected"));
                if spec.has_tools && !connected {
                    ran.error = Some(format!("Claude Code couldn't reach Agora's tools at {} (the server must be reachable from itself)", own_url(state)));
                    let _ = child.start_kill();
                    break;
                }
            }
            "stream_event" if main => {
                let e = &ev["event"];
                match e["type"].as_str().unwrap_or_default() {
                    // the text of consecutive turns is set apart
                    "content_block_start" if e["content_block"]["type"] == "text" && wrote => {
                        hub.publish(json!({ "type": "text", "d": "\n\n" }));
                    }
                    // a long tool call (a whole file, say) takes minutes to arrive, and thinking may send no text
                    "content_block_start" if e["content_block"]["type"] == "tool_use" => {
                        let name = e["content_block"]["name"].as_str().unwrap_or_default();
                        let name = name.strip_prefix(&format!("mcp__{SERVER}__")).unwrap_or(name).to_string();
                        hub.publish(json!({ "type": "activity", "activity": { "kind": "tool", "tool": name, "chars": 0 } }));
                        writing = Some((name, 0));
                        told = std::time::Instant::now();
                    }
                    "content_block_start" if matches!(e["content_block"]["type"].as_str(), Some("thinking" | "redacted_thinking")) => {
                        hub.publish(json!({ "type": "activity", "activity": { "kind": "thinking" } }));
                    }
                    "content_block_stop" => {
                        // a finished call stays announced until it runs (its step) or comes back
                        if writing.take().is_none() {
                            hub.publish(json!({ "type": "activity", "activity": null }));
                        }
                        let d = guard.flush();
                        if !d.is_empty() {
                            hub.publish(json!({ "type": "text", "d": d }));
                        }
                    }
                    "content_block_delta" => match e["delta"]["type"].as_str().unwrap_or_default() {
                        "text_delta" => {
                            let d = e["delta"]["text"].as_str().unwrap_or_default();
                            let (shown, fake) = match guard.push(d) {
                                Ok(t) => (t, false),
                                Err(t) => (t, true),
                            };
                            if !shown.is_empty() {
                                hub.publish(json!({ "type": "text", "d": shown }));
                                wrote = true;
                            }
                            ran.produced |= !d.is_empty();
                            if fake {
                                tracing::warn!(model = %job.model.model, code_tools = spec.code_tools, "claude code wrote a tool call out as text");
                                ran.error = Some(if spec.code_tools {
                                    "The model wrote a tool call out as text instead of making it, so the answer was stopped. Send the message again.".into()
                                } else {
                                    "The model tried to use a tool it doesn't have in this chat (it wrote the call out as text), so the answer was \
                                     stopped. To let it run commands and work on files, turn on your cloud environment (the Server toggle in the \
                                     message box) or use Agora Desktop, then send the message again."
                                        .into()
                                });
                                let _ = child.start_kill();
                                break;
                            }
                        }
                        "input_json_delta" => {
                            if let Some((name, chars)) = writing.as_mut() {
                                *chars += e["delta"]["partial_json"].as_str().map_or(0, |s| s.chars().count());
                                if told.elapsed() >= std::time::Duration::from_millis(500) {
                                    told = std::time::Instant::now();
                                    hub.publish(json!({ "type": "activity", "activity": { "kind": "tool", "tool": name, "chars": chars } }));
                                }
                            }
                        }
                        "thinking_delta" => {
                            let d = e["delta"]["thinking"].as_str().unwrap_or_default();
                            if !d.is_empty() {
                                hub.publish(json!({ "type": "reasoning", "d": d }));
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            "assistant" => {
                for b in ev["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
                    ran.produced = true;
                    if SUBAGENT_NAMES.iter().any(|n| b["name"] == *n)
                        && let Some(id) = b["id"].as_str()
                    {
                        let description: String = b["input"]["description"].as_str().unwrap_or("Sub-agent").chars().take(120).collect();
                        let prompt: String = b["input"]["prompt"].as_str().unwrap_or_default().chars().take(4000).collect();
                        hub.publish(json!({ "type": "part", "part": {
                            "type": "agent", "id": id, "description": description, "prompt": prompt, "status": "running", "steps": 0, "output": "" } }));
                        agents.insert(id.to_string(), (description, prompt));
                    }
                }
            }
            "user" => {
                if main {
                    hub.publish(json!({ "type": "activity", "activity": null }));
                }
                for b in ev["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                    let Some((id, (description, prompt))) = b["tool_use_id"].as_str().and_then(|id| agents.remove(id).map(|a| (id, a))) else { continue };
                    let text = match &b["content"] {
                        Value::String(s) => s.clone(),
                        Value::Array(a) => a.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        _ => String::new(),
                    };
                    let failed = b["is_error"].as_bool().unwrap_or(false);
                    hub.publish(json!({ "type": "part", "part": {
                        "type": "agent", "id": id, "description": description, "prompt": prompt, "status": if failed { "error" } else { "done" }, "steps": 0,
                        "output": crate::desktop::shown(&text), "error": failed.then_some("The sub-agent failed.") } }));
                }
            }
            "result" => {
                ended = true;
                let u = &ev["usage"];
                let n = |k: &str| u[k].as_i64().unwrap_or(0);
                ran.usage = llm::Usage {
                    input: n("input_tokens"),
                    output: n("output_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    cache_write: n("cache_creation_input_tokens"),
                    searches: 0,
                };
                ran.reported_cost = ev["total_cost_usd"].as_f64().unwrap_or(0.0);
                if let Some(s) = ev["session_id"].as_str() {
                    ran.session = Some(s.to_string());
                }
                if ev["is_error"].as_bool().unwrap_or(false) || ev["subtype"].as_str().is_some_and(|s| s != "success") {
                    let said = ev["result"].as_str().filter(|s| !s.trim().is_empty()).map(String::from);
                    ran.error = Some(said.unwrap_or_else(|| format!("Claude Code ended with {}", ev["subtype"].as_str().unwrap_or("an error"))));
                }
                break;
            }
            _ => {}
        }
    }
    let d = guard.flush();
    if !d.is_empty() {
        hub.publish(json!({ "type": "text", "d": d }));
    }
    // sub-agents that never came back
    for (id, (description, prompt)) in agents {
        hub.publish(json!({ "type": "part", "part": {
            "type": "agent", "id": id, "description": description, "prompt": prompt, "status": "stopped", "steps": 0, "output": "" } }));
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await;
    let _ = child.start_kill();
    if !ended && !cancel.is_cancelled() && ran.error.is_none() {
        let said = match errors {
            Some(e) => tokio::time::timeout(std::time::Duration::from_secs(2), e).await.ok().and_then(|r| r.ok()).unwrap_or_default(),
            None => String::new(),
        };
        let said = said.trim().lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        ran.error =
            Some(if said.is_empty() { "Claude Code ended without an answer".to_string() } else { format!("Claude Code ended without an answer: {said}") });
    }
    ran
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(deltas: &[&str]) -> (String, bool) {
        let mut g = TextGuard::default();
        let mut shown = String::new();
        for d in deltas {
            match g.push(d) {
                Ok(t) => shown.push_str(&t),
                Err(t) => {
                    shown.push_str(&t);
                    return (shown, true);
                }
            }
        }
        shown.push_str(&g.flush());
        (shown, false)
    }

    #[test]
    fn plain_text_goes_through() {
        assert_eq!(run(&["Hello ", "<b>world</b>", " a < b"]), ("Hello <b>world</b> a < b".into(), false));
    }

    #[test]
    fn a_call_written_out_is_caught_even_split() {
        let (shown, fake) = run(&["Let me check.\n<inv", "oke na", "me=\"Bash\">\n<parameter name=\"command\">uname</parameter>"]);
        assert!(fake);
        assert_eq!(shown, "Let me check.\n");
        assert!(run(&["<function_", "calls>"]).1);
    }

    #[test]
    fn calls_in_code_blocks_are_text() {
        let text = "Like this:\n``";
        let (shown, fake) = run(&[text, "`xml\n<invoke name=\"x\">\n```\ndone"]);
        assert!(!fake);
        assert_eq!(shown, "Like this:\n```xml\n<invoke name=\"x\">\n```\ndone");
        // after the block closes, a call is caught again
        assert!(run(&["```\n```\n", "<invoke name=\"Bash\">"]).1);
    }

    #[test]
    fn the_note_names_what_there_is() {
        let none = tools_note(&[], false);
        assert!(none.contains("You have no tools here") && none.contains("Server toggle"));
        let code: Vec<ToolDef> = crate::desktop::code_tools();
        let note = tools_note(&code, false);
        assert!(note.contains("run_command for shell commands") && !note.contains("You have no tools"));
    }
}
