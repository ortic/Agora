//! Answering in a chat: builds the conversation for the model, runs the tool loop (web search,
//! page fetches), streams to the browser, and records everything: the message, usage per model
//! call, web activity and audit events.
//!
//! An answer is generated in a background task. Browsers follow it through a [`Hub`]: closing
//! the tab doesn't lose the answer, and a reopened tab picks the stream up again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::auth::{Client, User};
use crate::catalog::ModelRow;
use crate::llm::{self, Block, Event, Kind, Msg, Role, SearchHit, Stop, ToolCall, ToolDef};
use crate::settings::Settings;

mod claude_code;
mod generate;
pub use claude_code::{McpRun, mcp_endpoint};

/// An answer being generated on this replica.
pub struct Live {
    pub cancel: CancellationToken,
    pub user_id: Uuid,
    pub hub: Arc<Hub>,
}

/// Fan-out of one answer's events, with a snapshot for late subscribers.
pub struct Hub {
    state: Mutex<HubState>,
    tx: broadcast::Sender<Arc<(u64, Value)>>,
    /// the answer was stopped because it ran past its time limit
    timed_out: std::sync::atomic::AtomicBool,
    /// tool calls of the answer that only wait for agents now
    waits: Mutex<usize>,
}

#[derive(Default)]
struct HubState {
    seq: u64,
    content: String,
    parts: Vec<Value>,
    /// what the model is busy with while nothing of it shows yet (thinking, writing out a tool call)
    activity: Value,
}

impl Default for Hub {
    fn default() -> Self {
        Hub { state: Mutex::new(HubState::default()), tx: broadcast::channel(4096).0, timed_out: Default::default(), waits: Default::default() }
    }
}

impl Hub {
    /// Applies an event to the snapshot and sends it to every subscriber (under one lock, so a
    /// subscriber sees each event exactly once: in its snapshot or in the stream).
    pub fn publish(&self, ev: Value) {
        let mut s = self.state.lock().expect("hub lock");
        // anything that shows on the page ends the quiet phase
        if matches!(ev["type"].as_str(), Some("text" | "reasoning" | "part")) {
            s.activity = Value::Null;
        }
        match ev["type"].as_str().unwrap_or_default() {
            "activity" => s.activity = ev["activity"].clone(),
            "text" => s.content.push_str(ev["d"].as_str().unwrap_or_default()),
            "reasoning" => {
                let d = ev["d"].as_str().unwrap_or_default();
                match s.parts.last_mut() {
                    Some(p) if p["type"] == "reasoning" => {
                        let t = p["text"].as_str().unwrap_or_default().to_string() + d;
                        p["text"] = json!(t);
                    }
                    _ => s.parts.push(json!({ "type": "reasoning", "text": d })),
                }
            }
            "part" => {
                let part = ev["part"].clone();
                match s.parts.iter_mut().find(|p| p["id"] == part["id"] && p["type"] == part["type"]) {
                    Some(p) => *p = part,
                    None => s.parts.push(part),
                }
            }
            _ => {}
        }
        s.seq += 1;
        let _ = self.tx.send(Arc::new((s.seq, ev)));
    }

    /// Current content and parts, the last sequence number, and a receiver for what follows.
    pub fn subscribe(&self) -> (Value, u64, broadcast::Receiver<Arc<(u64, Value)>>) {
        let s = self.state.lock().expect("hub lock");
        let rx = self.tx.subscribe();
        (json!({ "type": "snapshot", "content": s.content, "parts": s.parts, "activity": s.activity }), s.seq, rx)
    }

    /// A tool call of the answer starts waiting for an agent; `true` when it is the first that does.
    pub fn wait_begin(&self) -> bool {
        let mut n = self.waits.lock().expect("waits");
        *n += 1;
        *n == 1
    }

    /// … and stops waiting; `true` when none waits any more.
    pub fn wait_end(&self) -> bool {
        let mut n = self.waits.lock().expect("waits");
        *n = n.saturating_sub(1);
        *n == 0
    }

    pub fn snapshot(&self) -> (String, Vec<Value>) {
        let s = self.state.lock().expect("hub lock");
        (s.content.clone(), s.parts.clone())
    }
}

/// An SSE response following a hub: `first` events, then everything published after `seq`.
pub fn sse_stream(
    hub: Arc<Hub>,
    first: Vec<Value>,
    mut seq: u64,
    mut rx: broadcast::Receiver<Arc<(u64, Value)>>,
) -> impl futures::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>> {
    async_stream::stream! {
        for ev in first {
            yield Ok(axum::response::sse::Event::default().data(ev.to_string()));
        }
        loop {
            match rx.recv().await {
                Ok(item) => {
                    let (n, ev) = &*item;
                    if *n <= seq {
                        continue;
                    }
                    seq = *n;
                    let end = ev["type"] == "end";
                    yield Ok(axum::response::sse::Event::default().data(ev.to_string()));
                    if end {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // too slow a reader: start over from a fresh snapshot
                    let (snap, s, new_rx) = hub.subscribe();
                    rx = new_rx;
                    seq = s;
                    yield Ok(axum::response::sse::Event::default().data(snap.to_string()));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

/// Everything one answer needs.
#[derive(Clone)]
pub struct Job {
    pub state: AppState,
    pub user: User,
    pub client: Client,
    pub settings: Settings,
    pub chat_id: Uuid,
    pub model: ModelRow,
    pub user_msg: Uuid,
    pub assistant_msg: Uuid,
    pub web: bool,
    /// let the model search the person's connected knowledge sources
    pub knowledge: bool,
    /// let the model use the tools of the organization's MCP servers granted to the person
    pub mcp: bool,
    pub chat_system: Option<String>,
    /// the chat's project: its instructions and files
    pub project: Option<crate::routes::projects::Context>,
    pub effort: Option<String>,
    /// write a title after this answer
    pub title_after: bool,
    /// tools on the person's computer (the request came from their desktop app)
    pub desktop: Option<crate::desktop::Session>,
    /// the person asked for their cloud environment, but it couldn't be given to this answer
    pub cloud_unavailable: bool,
    /// `compact`: summarize the conversation instead of answering
    pub command: Option<String>,
    /// the mailbox (mail connector) whose tools write without asking in this answer: mail of a
    /// sender a mail listener lets act
    pub mail_grant: Option<crate::user_connectors::MailGrant>,
    /// the chat is a sub-agent's (see `agents`)
    pub agent: Option<crate::agents::Ctx>,
}

/// Starts generating; returns the hub to stream from.
pub fn start(job: Job) -> (Arc<Hub>, Value, u64, broadcast::Receiver<Arc<(u64, Value)>>) {
    let hub = Arc::new(Hub::default());
    let cancel = CancellationToken::new();
    job.state.live.insert(job.assistant_msg, Live { cancel: cancel.clone(), user_id: job.user.id, hub: hub.clone() });
    let (snap, seq, rx) = hub.subscribe();
    let h = hub.clone();
    // past its time limit, an answer is asked to wrap up; one that doesn't is stopped
    let finished = CancellationToken::new();
    // (the time runs from when the answer has its place among those written at once)
    let placed = CancellationToken::new();
    if let Some(limit) = time_limit(&job) {
        let (hub, cancel, finished, placed) = (hub.clone(), cancel.clone(), finished.clone(), placed.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = finished.cancelled() => return,
                _ = placed.cancelled() => {}
            }
            tokio::select! {
                _ = finished.cancelled() => {}
                _ = tokio::time::sleep(limit + WRAP_UP) => {
                    hub.timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                    cancel.cancel();
                }
            }
        });
    }
    tokio::spawn(async move {
        let state = job.state.clone();
        let id = job.assistant_msg;
        let (user, client, chat_id) = (job.user.clone(), job.client.clone(), job.chat_id);
        // with as many answers being written as the server may write at once, this one waits in line
        let mut waited = false;
        let entered = state
            .gate
            .enter(&state, &cancel, |ahead| {
                waited = true;
                h.publish(json!({ "type": "activity", "activity": { "kind": "queued", "ahead": ahead } }));
            })
            .await;
        if waited {
            h.publish(json!({ "type": "activity", "activity": null }));
        }
        placed.cancel();
        // the cloud environment is started and the folder made before the model hears of it
        if let Some(c) = job.desktop.as_ref().and_then(|d| d.cloud.clone()).filter(|_| job.model.cap("tools") && job.command.is_none()) {
            c.prepare(&state, |ev| h.publish(ev), &cancel).await;
        }
        run(job, h.clone(), cancel).await;
        if entered {
            state.gate.leave();
        }
        finished.cancel();
        h.publish(json!({ "type": "end" }));
        state.live.remove(&id);
        // what the person queued meanwhile goes out (if `finish` didn't send it already); `/continue`:
        // "continue" follows a little later (unless the queue went first)
        crate::queue::after_answer(state.clone(), user.clone(), client.clone(), chat_id);
        // reports of background agents: to the chat that started this one, and of this chat's own
        crate::agents::after_answer(state.clone(), chat_id);
        crate::routes::chats::after_answer(state, user, client, chat_id, id);
    });
    (hub, snap, seq, rx)
}

const WEB_SEARCH: &str = "web_search";
const FETCH_URL: &str = "fetch_url";
/// Hands a piece of the work to a sub-agent inside the answer.
const TASK: &str = "task";
/// Tool calls per answer at least, when MCP servers' tools are offered (web search alone has
/// its own, often lower limit).
const MCP_MIN_TOOL_CALLS: u32 = 20;
const LIMIT_REACHED: &str = "Tool call limit reached for this answer. Answer with the information you already have.";
const TIME_UP: &str = "The time for this answer is up: no more tool calls will run. Finish now: say what you did, what is left, and \
    how to go on (the user can ask you to continue in a new message).";
/// After its time is up, an answer has this long to wrap up before it is stopped.
const WRAP_UP: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// How far one answer may go.
pub(super) struct Limits {
    /// tool calls (`usize::MAX`: no limit)
    pub calls: usize,
    /// how long it may work (`None`: no limit)
    pub time: Option<std::time::Duration>,
}

/// The tools of the person's computer or cloud environment, when this answer may use them.
fn session(job: &Job) -> Option<&crate::desktop::Session> {
    job.desktop.as_ref().filter(|_| job.model.cap("tools"))
}

fn time_limit(job: &Job) -> Option<std::time::Duration> {
    let minutes = session(job)?.policy.general.max_answer_minutes;
    (minutes > 0).then(|| std::time::Duration::from_secs(u64::from(minutes) * 60))
}

/// The limits of an answer: the desktop policy's when its tools are in use, else web search's.
pub(super) fn limits(job: &Job, mcp: bool) -> Limits {
    let ws = &job.settings.web_search;
    let calls = match session(job) {
        Some(d) if d.policy.general.max_tool_calls == 0 => usize::MAX,
        Some(d) => d.policy.general.max_tool_calls as usize,
        None if mcp => ws.max_tool_calls.max(MCP_MIN_TOOL_CALLS) as usize,
        None => ws.max_tool_calls.max(1) as usize,
    };
    Limits { calls, time: time_limit(job) }
}

/// Tells the model how far it may go, when that's set by the desktop policy (long work).
fn limits_note(job: &Job, mcp: bool) -> String {
    if session(job).is_none() {
        return String::new();
    }
    let l = limits(job, mcp);
    let calls = if l.calls == usize::MAX { "no limit on tool calls".to_string() } else { format!("up to {} tool calls", l.calls) };
    let time = match l.time.map(|t| t.as_secs() / 60) {
        None => "no time limit".to_string(),
        Some(m) if m % 60 == 0 => format!("up to {} hours", m / 60),
        Some(m) => format!("up to {m} minutes"),
    };
    format!(
        " This answer may take {calls} and {time}, so long work can run unattended in one answer: keep going until the task is done \
         rather than stopping to ask whether to continue. When a limit is reached, further tool calls are refused: then finish by saying \
         what was done, what is left and how to go on."
    )
}

/// Refuses a tool call when the person's monthly budget ran out during the answer.
async fn over_budget(job: &Job) -> Option<String> {
    let b = crate::usage::budget(&job.state, job.user.id, &job.settings).await.ok()?;
    let limit = b.limit.filter(|l| b.spent >= *l)?;
    Some(format!(
        "The user's monthly budget of ${limit:.2} is used up (${:.2} spent): no more tool calls will run. Finish now: say what you did and what is left.",
        b.spent
    ))
}

const AGENT_NOTE: &str = "You are a sub-agent: another instance of the assistant gave you the task below and sees nothing of what you do except your \
    final message. Do the task with your tools, then report: what you found or changed, with file paths and the facts that matter, and what remains \
    open. Be brief and exact; don't ask questions, decide what is reasonable and say what you assumed.";

const COMPACT_PROMPT: &str = "The conversation is about to exceed what fits in your context. Write the summary that will replace everything above \
    (this request included) so that the work can go on without it. Don't call tools. Cover, in this order:\n\
    1. What the user asked for, and their latest request word for word.\n\
    2. What was done: files read and changed (with paths), commands run and what they showed, decisions and why.\n\
    3. Facts learned that are needed again (names, signatures, error messages, values) — exact, not paraphrased.\n\
    4. What the user corrected or declined.\n\
    5. Where the work stands and the next steps.\n\
    Write only the summary.";

/// May this answer hand work to sub-agents? The organisation's switch, and the Desktop policy's
/// for answers with the tools of a computer or cloud environment; an agent that only reads has none.
fn subagents(job: &Job) -> bool {
    job.settings.agents.enabled
        && job.model.cap("tools")
        && job.desktop.as_ref().is_none_or(|d| d.policy.general.subagents)
        && job.agent.as_ref().is_none_or(|a| !a.read_only)
}

/// Tool calls one sub-agent inside an answer may make.
fn subagent_calls(job: &Job) -> usize {
    session(job).map_or(job.settings.agents.max_tool_calls, |d| d.policy.general.max_subagent_tool_calls).clamp(1, 200) as usize
}

/// Adds what an answer may use of sub-agents to its tools: `task`, and the agents with a chat
/// of their own. An agent that only reads keeps only the tools that read.
async fn agent_tools(job: &Job, tools: &mut Vec<ToolDef>, sources: &[crate::connectors::Linked], mcp: &[crate::mcp::McpTool], task: bool) {
    if job.agent.as_ref().is_some_and(|a| a.read_only) {
        tools.retain(|t| reads_only(job, sources, mcp, &t.name));
    }
    if !subagents(job) || tools.is_empty() {
        return;
    }
    tools.retain(|t| t.name != TASK && !crate::agents::is_tool(&t.name));
    if task {
        tools.push(task_tool(job, &crate::agents::choices(job, true).await));
    }
    if crate::agents::may_start(job) {
        tools.extend(crate::agents::tool_defs(job, &crate::agents::choices(job, false).await));
    }
}

fn task_tool(job: &Job, choices: &[(String, ModelRow)]) -> ToolDef {
    let mut properties = json!({
        "description": { "type": "string", "description": "Three to six words naming the task" },
        "prompt": { "type": "string", "description": "The task, with everything the sub-agent needs to know" }
    });
    if let Some(t) = crate::agents::type_property(&job.settings) {
        properties["type"] = t;
    }
    crate::agents::choice_properties(&mut properties, choices, job.model.id);
    ToolDef {
        name: TASK.into(),
        description: "Hand a self-contained piece of work to a sub-agent that starts with an empty context: a broad search through the code, a \
            question to investigate, an independent change. It has your tools (except this one), doesn't see this conversation, and returns only its \
            final report, so your own context stays small. Say in the prompt everything it needs to know and what to report. Several task calls in \
            one turn run at the same time; don't let two of them change the same files."
            .into(),
        schema: json!({
            "type": "object",
            "properties": properties,
            "required": ["description", "prompt"],
            "additionalProperties": false
        }),
    }
}

/// What the tool calls of one answer share.
#[derive(Clone, Copy)]
struct Tooling<'a> {
    http: &'a reqwest::Client,
    ep: &'a llm::Endpoint,
    /// what a sub-agent's model calls start from (the answer's request without `task`)
    agent: &'a llm::Request,
    agent_calls: usize,
    search_key: Option<&'a str>,
    sources: &'a [crate::connectors::Linked],
    /// tools of the organization's MCP servers
    mcp: &'a [crate::mcp::McpTool],
    /// models that make pictures and sound for this one
    generators: &'a [ModelRow],
    /// the person's mail
    mail: Option<&'a crate::user_connectors::MailTools>,
    cancel: &'a CancellationToken,
    /// images and documents a tool call returned, until its result is built (by the call's address)
    media: &'a Mutex<HashMap<usize, Vec<llm::Media>>>,
    /// usage and cost of model calls made inside tools (sub-agents, summaries)
    spent: &'a Mutex<(llm::Usage, f64)>,
    /// when the answer's time is up
    deadline: Option<Instant>,
}

impl Tooling<'_> {
    /// Takes what the call returned besides text.
    fn returned(&self, call: &ToolCall) -> Vec<llm::Media> {
        self.media.lock().expect("media").remove(&(call as *const ToolCall as usize)).unwrap_or_default()
    }
}

/// One model call that isn't shown as it streams; its usage is recorded. `Err` says why it failed.
async fn quiet_call(job: &Job, t: &Tooling<'_>, req: &llm::Request) -> Result<llm::Outcome, String> {
    let started = Instant::now();
    let result = llm::stream(t.http, t.ep, req, t.cancel, &mut |_e: Event| {}).await;
    let stopped = t.cancel.is_cancelled();
    let (usage, status, error) = match &result {
        Ok(o) => (o.usage, "ok", None),
        Err(_) if stopped => (Default::default(), "stopped", None),
        Err(e) => (Default::default(), "error", Some(e.to_string())),
    };
    let cost = crate::usage::record(
        &job.state,
        crate::usage::Record {
            user: Some(job.user.id),
            chat: Some(job.chat_id),
            message: Some(job.assistant_msg),
            model: &job.model,
            source: "chat",
            usage,
            latency_ms: started.elapsed().as_millis() as i64,
            status,
            error,
        },
    )
    .await;
    {
        let mut spent = t.spent.lock().expect("spent");
        spent.0.add(&usage);
        spent.1 += cost;
    }
    result.map_err(|e| if stopped { "Stopped by the user.".to_string() } else { e.to_string() })
}

/// Roughly how many tokens a conversation takes (on the high side).
fn approx_tokens(messages: &[Msg]) -> i64 {
    let chars: usize = messages
        .iter()
        .map(|m| match m {
            Msg::Plain { content, .. } => content
                .iter()
                .map(|b| match b {
                    Block::Text(t) | Block::Reasoning(t) => t.len(),
                    Block::Image { .. } => 6000,
                    Block::Document { data, .. } => data.len() / 8,
                    Block::ToolUse { input, .. } => input.to_string().len() + 40,
                    Block::ToolResult { content, media, .. } => content.len() + 20 + media.len() * 6000,
                })
                .sum::<usize>(),
            Msg::AnthropicRaw { messages, .. } => messages.iter().map(|m| m.to_string().len()).sum(),
        })
        .sum();
    (chars / 3) as i64
}

/// The tokens a conversation may take before it is summarized: 70% of the model's context
/// window (Claude models without one on record: 200,000 tokens). `None`: never.
fn compact_at(model: &ModelRow) -> Option<i64> {
    let window = model.context_window.map(i64::from).filter(|w| *w >= 4000).or((model.kind() == Kind::Anthropic).then_some(200_000))?;
    Some(window * 7 / 10)
}

/// The message a summary stands in the conversation as, with the user's message it precedes.
fn summary_message(summary: &str, user: Option<&[Block]>) -> Msg {
    // the files of the user's message stay with it
    let mut content: Vec<Block> = user.unwrap_or_default().iter().filter(|b| matches!(b, Block::Image { .. } | Block::Document { .. })).cloned().collect();
    let user = user.map(|blocks| blocks.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n"));
    let mut s =
        format!("[The conversation up to here was summarized to make room. This is the summary; the original messages are gone.]\n\n{}", summary.trim());
    match user {
        Some(u) => s.push_str(&format!("\n\n[End of the summary. The user's next message:]\n\n{u}")),
        None => s.push_str("\n\n[End of the summary. Go on with the work where it stands; don't ask the user to repeat anything.]"),
    }
    content.push(Block::Text(s));
    Msg::Plain { role: Role::User, content }
}

/// Asks the model to summarize `messages` (the conversation so far).
async fn summarize(job: &Job, hub: &Hub, t: &Tooling<'_>, req: &llm::Request, messages: &[Msg]) -> Option<String> {
    let id = new_id().to_string();
    hub.publish(json!({ "type": "part", "part": { "type": "compaction", "id": id, "status": "running" } }));
    let mut req = req.clone();
    req.messages = messages.to_vec();
    req.messages.push(Msg::user(COMPACT_PROMPT));
    let res = quiet_call(job, t, &req).await;
    match res {
        Ok(o) if !o.text.trim().is_empty() => {
            hub.publish(json!({ "type": "part", "part": { "type": "compaction", "id": id, "status": "done", "chars": o.text.chars().count() } }));
            Some(o.text)
        }
        other => {
            let e = other.err().unwrap_or_else(|| "the model wrote no summary".into());
            tracing::warn!(model = %job.model.model, "summarizing the conversation failed: {e}");
            hub.publish(json!({ "type": "part", "part": { "type": "compaction", "id": id, "status": "error", "error": e } }));
            None
        }
    }
}

fn tool_defs(web_engine: bool, fetch: bool) -> Vec<ToolDef> {
    let mut tools = Vec::new();
    if web_engine {
        tools.push(ToolDef {
            name: WEB_SEARCH.into(),
            description:
                "Search the web. Use it for current events, facts you're unsure of, and anything after your training data. Returns titles, URLs and snippets."
                    .into(),
            schema: json!({
                "type": "object",
                "properties": { "query": { "type": "string", "description": "The search query, as you would type it into a search engine" } },
                "required": ["query"],
                "additionalProperties": false
            }),
        });
    }
    if fetch {
        tools.push(ToolDef {
            name: FETCH_URL.into(),
            description: "Open a web page and read its text, e.g. a search result or a URL the user gave.".into(),
            schema: json!({
                "type": "object",
                "properties": { "url": { "type": "string", "description": "The full http(s) URL" } },
                "required": ["url"],
                "additionalProperties": false
            }),
        });
    }
    tools
}

/// The conversation from the root to `leaf` (inclusive), as model messages.
async fn history(state: &AppState, leaf: Uuid) -> anyhow::Result<Vec<Msg>> {
    let rows: Vec<(Uuid, String, String, Option<Value>, String)> = sqlx::query_as(
        "WITH RECURSIVE path AS (
            SELECT id, parent_id, role, content, raw, status, 0 AS depth FROM messages WHERE id = $1
            UNION ALL
            SELECT m.id, m.parent_id, m.role, m.content, m.raw, m.status, path.depth + 1 FROM messages m JOIN path ON m.id = path.parent_id)
         SELECT id, role, content, raw, status FROM path ORDER BY depth DESC",
    )
    .bind(leaf)
    .fetch_all(&state.db)
    .await?;
    // what people attached to their messages
    let ids: Vec<Uuid> = rows.iter().filter(|r| r.1 == "user").map(|r| r.0).collect();
    let files: Vec<(Uuid, String, String, Vec<u8>)> =
        sqlx::query_as("SELECT message_id, name, media_type, data FROM attachments WHERE message_id = ANY($1) ORDER BY created_at, id")
            .bind(&ids)
            .fetch_all(&state.db)
            .await?;
    let mut out = Vec::new();
    let mut last_user: Vec<Block> = Vec::new();
    for (id, role, content, raw, status) in rows {
        if role == "user" {
            use base64::Engine;
            let mut blocks: Vec<Block> = files
                .iter()
                .filter(|f| f.0 == id)
                .map(|f| llm::Media { name: f.1.clone(), media_type: f.2.clone(), data: base64::engine::general_purpose::STANDARD.encode(&f.3) }.block())
                .collect();
            blocks.push(Block::Text(content));
            last_user = blocks.clone();
            out.push(Msg::Plain { role: Role::User, content: blocks });
            continue;
        }
        // an answer during which the conversation was summarized: what came before is replaced
        if status == "complete"
            && let Some(c) = raw.as_ref().map(|r| &r["compact"])
            && let Some(summary) = c["summary"].as_str()
        {
            out.clear();
            out.push(summary_message(summary, c["keepUser"].as_bool().unwrap_or(false).then_some(last_user.as_slice())));
        }
        if content.trim().is_empty() {
            continue;
        }
        match raw.as_ref().and_then(|r| r["anthropic"].as_array()).filter(|_| status == "complete") {
            Some(msgs) => out.push(Msg::AnthropicRaw { messages: msgs.clone(), fallback_text: content }),
            None => out.push(Msg::assistant(content)),
        }
    }
    Ok(out)
}

/// The conversation as the model gets it: the project's images and PDFs come with its first message
/// (whatever was summarized away since).
fn with_project(job: &Job, messages: &[Msg]) -> Vec<Msg> {
    let mut out = messages.to_vec();
    let Some(p) = job.project.as_ref().filter(|p| !p.media.is_empty() && job.model.cap("vision")) else {
        return out;
    };
    let files: Vec<Block> = p.media.iter().map(llm::Media::block).collect();
    match out.first_mut() {
        Some(Msg::Plain { role: Role::User, content }) => {
            content.splice(0..0, files);
        }
        _ => out.insert(0, Msg::Plain { role: Role::User, content: files }),
    }
    out
}

fn system_prompt(job: &Job, tools: bool, sources: &[crate::connectors::Linked], mcp: &[crate::mcp::McpTool]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = job.settings.system_prompt.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(s.trim().to_string());
    }
    if let Some(s) = job.model.param_str("systemPrompt") {
        parts.push(s.trim().to_string());
    }
    if let Some(p) = &job.project {
        parts.push(p.system(job.settings.allow_user_system_prompt, job.model.cap("vision")));
    }
    if let Some(s) = job.chat_system.as_deref().filter(|s| !s.trim().is_empty() && job.settings.allow_user_system_prompt) {
        parts.push(s.trim().to_string());
    }
    let mut ctx = format!("Today is {}.", chrono::Utc::now().format("%A, %Y-%m-%d"));
    ctx.push_str(
        " The chat shows code blocks marked `svg` and `mermaid` as the picture they draw: when a diagram, chart, sketch or illustration \
         explains something better than words, draw it that way (a complete, self-contained SVG with a viewBox, drawn for a white \
         background, no scripts and nothing loaded from elsewhere). Images in Markdown (`![alt](https://…)`) are shown too.",
    );
    if tools {
        ctx.push_str(" You can search the web and open pages. When you use information from the web, cite the pages as Markdown links.");
    }
    if !sources.is_empty() {
        let names: Vec<&str> = sources.iter().map(|s| s.connector.name.as_str()).collect();
        ctx.push_str(&format!(
            " You can search the organization's internal knowledge ({}). Search it first for questions about the organization, its projects, processes and people; base your answer on what you find and cite the pages as Markdown links. Say so when it has nothing on the question.",
            names.join(", ")
        ));
    }
    let mut servers: Vec<&str> = Vec::new();
    for t in mcp {
        if !servers.contains(&t.server_name.as_str()) {
            servers.push(&t.server_name);
        }
    }
    if !servers.is_empty() {
        ctx.push_str(&format!(
            " Tools of the organization's services are available to you ({}). Some calls need the user's confirmation; when they decline one, don't retry it.",
            servers.join(", ")
        ));
    }
    if let Some(d) = session(job) {
        ctx.push_str(&d.system_note());
        ctx.push_str(&limits_note(job, !mcp.is_empty()));
    }
    if job.cloud_unavailable {
        ctx.push_str(
            " The user turned on their cloud environment for this answer, but it couldn't be given to you (it isn't available to them or the \
             server couldn't set it up), so you have no tools for commands or files there. If the request needs them, tell the user so and \
             suggest they check the Cloud environment page or ask an administrator.",
        );
    }
    parts.push(ctx);
    if let Some(a) = &job.agent {
        parts.push(crate::agents::system_note(a));
    }
    parts.join("\n\n")
}

struct NativeSearchLog {
    query: String,
    results: Vec<SearchHit>,
    error: Option<String>,
}

async fn run(job: Job, hub: Arc<Hub>, cancel: CancellationToken) {
    let started = Instant::now();
    let state = job.state.clone();
    let http = llm::client(state.config.model_timeout_secs);
    let ws = &job.settings.web_search;
    let kind = job.model.kind();
    if kind == Kind::ClaudeCode {
        return claude_code::run(job, hub, cancel).await;
    }
    let tools_ok = job.web && job.model.cap("tools");
    let native = tools_ok && kind == Kind::Anthropic && ws.claude_native;
    let engine = tools_ok && !native && ws.engine != "none";
    let fetch = tools_ok && ws.fetch_enabled && (engine || native);
    let mut tools = tool_defs(engine, fetch);
    let sources = if job.knowledge && job.model.cap("tools") { crate::connectors::linked(&state, job.user.id).await.unwrap_or_default() } else { vec![] };
    tools.extend(sources.iter().map(crate::connectors::tool_def));
    // pictures and sound by other models
    let generators = if job.model.cap("tools") { crate::catalog::generators(&state, &job.user).await } else { vec![] };
    tools.extend(generate::tool_defs(&generators));
    let mcp = if job.mcp && job.model.cap("tools") {
        crate::mcp::tools_for(&state, job.user.id, job.model.id, &job.project.as_ref().map(|p| p.prefs.mcp.clone()).unwrap_or_default()).await
    } else {
        vec![]
    };
    tools.extend(mcp.iter().filter(|t| !tools.iter().any(|x| x.name == t.def.name)).map(|t| t.def.clone()).collect::<Vec<_>>());
    // the person's own mail (their mail connectors)
    let mail = if job.model.cap("tools") && job.settings.personal_connectors {
        crate::user_connectors::mail_tools(&state, job.user.id, job.mail_grant.clone()).await
    } else {
        None
    };
    if let Some(m) = &mail {
        tools.extend(m.defs.iter().filter(|d| !tools.iter().any(|x| x.name == d.name)).cloned().collect::<Vec<_>>());
    }
    // tools on the person's computer; ours win when a name is taken
    let desktop = job.desktop.as_ref().filter(|_| job.model.cap("tools"));
    if let Some(d) = desktop {
        let local: Vec<_> = d.tools.iter().filter(|t| !tools.iter().any(|x| x.name == t.def.name)).map(|t| t.def.clone()).collect();
        tools.extend(local);
    }
    agent_tools(&job, &mut tools, &sources, &mcp, true).await;
    let agent_calls = subagent_calls(&job);
    let max_calls = limits(&job, !mcp.is_empty()).calls;
    let search_key = ws.api_key_enc.as_deref().and_then(base64_decode).and_then(|k| state.secrets.decrypt(&k).ok());

    // keep the stored message current while streaming (other tabs, restarts)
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
                let res = save_progress(&state, &hub, id).await;
                if let Err(e) = &res
                    && !failing
                {
                    tracing::warn!(message = %id, "saving the answer so far failed: {e}");
                }
                failing = res.is_err();
            }
        });
    }

    let ep = match crate::catalog::endpoint(&state, job.model.provider_id).await {
        Ok(ep) => ep,
        Err(e) => {
            flushing.cancel();
            finish(&job, &hub, Outcome { status: "error", error: Some(format!("the model's provider isn't usable: {e}")), ..Default::default() }, started)
                .await;
            return;
        }
    };
    let mut messages = match history(&state, job.user_msg).await {
        Ok(m) => m,
        Err(e) => {
            flushing.cancel();
            finish(&job, &hub, Outcome { status: "error", error: Some(format!("couldn't load the conversation: {e}")), ..Default::default() }, started).await;
            return;
        }
    };
    let mut req = llm::Request {
        model: job.model.model.clone(),
        system: Some(
            system_prompt(&job, engine || native, &sources, &mcp) + &mail.as_ref().map(|m| m.note()).unwrap_or_default() + &generate::note(&generators),
        ),
        messages: vec![],
        tools: tools.clone(),
        native_search: native.then(|| llm::NativeSearch { max_uses: ws.max_tool_calls.max(1), blocked_domains: ws.blocked_domains.clone() }),
        effort: job.effort.clone().or_else(|| job.model.param_str("effort")),
        temperature: job.model.params["temperature"].as_f64(),
        max_tokens: job.model.max_output_tokens.map(|n| n.max(256) as u32),
        thinking: kind == Kind::Anthropic && job.model.cap("reasoning"),
        extra_body: job.model.params.get("extraBody").cloned().filter(|v| v.is_object()),
    };
    let mut out = Outcome { status: "complete", ..Default::default() };
    let mut anthropic_turns: Vec<Value> = Vec::new();
    let mut tool_budget = max_calls;
    let mut text_so_far = String::new();
    let mut agent_req = req.clone();
    agent_req.tools.retain(|t| t.name != TASK && !crate::agents::is_tool(&t.name));
    agent_req.system = Some(format!("{}\n\n{AGENT_NOTE}", agent_req.system.as_deref().unwrap_or_default()));
    let spent = Mutex::new((llm::Usage::default(), 0.0));
    let media = Mutex::new(HashMap::new());
    let tooling = Tooling {
        http: &http,
        ep: &ep,
        agent: &agent_req,
        agent_calls,
        search_key: search_key.as_deref(),
        sources: &sources,
        mcp: &mcp,
        generators: &generators,
        mail: mail.as_ref(),
        cancel: &cancel,
        media: &media,
        spent: &spent,
        deadline: limits(&job, !mcp.is_empty()).time.map(|t| started + t),
    };
    // a conversation too long for the model is summarized: before the answer, and again
    // whenever the tool results of this answer fill the context
    let limit = compact_at(&job.model);
    let mut compacted: Option<Value> = None;
    if let Some(limit) = limit
        && messages.len() > 2
        && approx_tokens(&with_project(&job, &messages)) + (req.system.as_deref().map_or(0, str::len) / 3) as i64 > limit
        && let Some(summary) = summarize(&job, &hub, &tooling, &req, &messages[..messages.len() - 1]).await
    {
        let question = match messages.last() {
            Some(Msg::Plain { content, .. }) => content.clone(),
            _ => vec![],
        };
        messages = vec![summary_message(&summary, Some(&question))];
        compacted = Some(json!({ "summary": summary, "keepUser": true }));
    }
    // `/compact`: the person asked for the summary themselves; nothing is answered
    let summarize_only = job.command.as_deref() == Some("compact");
    if summarize_only {
        let said = if messages.len() < 3 {
            "There is nothing to summarize yet.".to_string()
        } else if let Some(summary) = summarize(&job, &hub, &tooling, &req, &messages[..messages.len() - 1]).await {
            let n = summary.chars().count();
            compacted = Some(json!({ "summary": summary, "keepUser": false }));
            format!("The conversation so far was summarized ({n} characters); the next answers start from that summary.")
        } else {
            out.status = "error";
            out.error = Some("The conversation couldn't be summarized.".into());
            String::new()
        };
        hub.publish(json!({ "type": "text", "d": said }));
    }
    for round in 0..(if summarize_only { 0 } else { max_calls.saturating_add(4) }) {
        if cancel.is_cancelled() {
            out.status = "stopped";
            break;
        }
        // separate the text of consecutive rounds
        if round > 0 && !text_so_far.is_empty() && !text_so_far.ends_with("\n\n") {
            hub.publish(json!({ "type": "text", "d": "\n\n" }));
            text_so_far.push_str("\n\n");
        }
        req.messages = with_project(&job, &messages);
        let mut native_log: HashMap<String, NativeSearchLog> = HashMap::new();
        let call_start = Instant::now();
        let result = {
            let hub = &hub;
            let native_log = &mut native_log;
            let mut on_event = |e: Event| match e {
                Event::Text(d) => hub.publish(json!({ "type": "text", "d": d })),
                Event::Reasoning(d) => hub.publish(json!({ "type": "reasoning", "d": d })),
                Event::ToolStart { .. } => {}
                Event::NativeSearch { id, query } => {
                    hub.publish(json!({ "type": "part", "part": { "type": "search", "id": id, "engine": "anthropic", "query": query, "status": "running" } }));
                    native_log.insert(id, NativeSearchLog { query, results: vec![], error: None });
                }
                Event::NativeSearchResults { id, results, error } => {
                    let query = native_log.get(&id).map(|l| l.query.clone()).unwrap_or_default();
                    hub.publish(json!({ "type": "part", "part": {
                        "type": "search", "id": id, "engine": "anthropic", "query": query,
                        "status": if error.is_some() { "error" } else { "done" }, "error": error, "results": results } }));
                    let entry = native_log.entry(id).or_insert_with(|| NativeSearchLog { query, results: vec![], error: None });
                    entry.results = results;
                    entry.error = error;
                }
            };
            llm::stream(&http, &ep, &req, &cancel, &mut on_event).await
        };
        let latency = call_start.elapsed().as_millis() as i64;
        for (_, log) in native_log {
            record_web(&job, "search", "anthropic", Some(&log.query), None, &log.results, log.error.as_deref(), 0).await;
        }
        let o = match result {
            Ok(o) => o,
            Err(e) => {
                let stopped = cancel.is_cancelled();
                crate::usage::record(
                    &state,
                    crate::usage::Record {
                        user: Some(job.user.id),
                        chat: Some(job.chat_id),
                        message: Some(job.assistant_msg),
                        model: &job.model,
                        source: "chat",
                        usage: Default::default(),
                        latency_ms: latency,
                        status: if stopped { "stopped" } else { "error" },
                        error: (!stopped).then(|| e.to_string()),
                    },
                )
                .await;
                if stopped {
                    out.status = "stopped";
                } else {
                    tracing::warn!(model = %job.model.model, "model call failed: {e}");
                    out.status = "error";
                    out.error = Some(e.to_string());
                }
                break;
            }
        };
        out.cost += crate::usage::record(
            &state,
            crate::usage::Record {
                user: Some(job.user.id),
                chat: Some(job.chat_id),
                message: Some(job.assistant_msg),
                model: &job.model,
                source: "chat",
                usage: o.usage,
                latency_ms: latency,
                status: "ok",
                error: None,
            },
        )
        .await;
        out.usage.add(&o.usage);
        out.model_name = o.model.clone();
        text_so_far.push_str(&o.text);
        if let Some(blocks) = &o.raw_content {
            anthropic_turns.push(json!({ "role": "assistant", "content": blocks }));
        }
        match o.stop {
            Stop::ToolUse if !o.tool_calls.is_empty() => {
                // the model's turn, then the results
                let assistant_turn = match &o.raw_content {
                    Some(blocks) => Msg::AnthropicRaw { messages: vec![json!({ "role": "assistant", "content": blocks })], fallback_text: o.text.clone() },
                    None => {
                        let mut content = vec![Block::Reasoning(o.reasoning.clone()), Block::Text(o.text.clone())];
                        content.extend(o.tool_calls.iter().map(|c| Block::ToolUse { id: c.id.clone(), name: c.name.clone(), input: c.input.clone() }));
                        Msg::Plain { role: Role::Assistant, content }
                    }
                };
                messages.push(assistant_turn);
                // calls that only read run at the same time; the others one after another
                let mut results = Vec::new();
                let calls = &o.tool_calls;
                let mut i = 0;
                while i < calls.len() {
                    let mut j = i + 1;
                    if reads_only(&job, &sources, &mcp, &calls[i].name) {
                        while j < calls.len() && reads_only(&job, &sources, &mcp, &calls[j].name) {
                            j += 1;
                        }
                    }
                    let within: Vec<bool> = calls[i..j]
                        .iter()
                        .map(|_| {
                            tool_budget > 0 && {
                                tool_budget -= 1;
                                true
                            }
                        })
                        .collect();
                    let (job, hub, tooling) = (&job, &*hub, &tooling);
                    let outs =
                        futures::future::join_all(calls[i..j].iter().zip(within).map(|(call, ok)| async move {
                            if ok { run_tool(job, hub, call, tooling, None).await } else { (LIMIT_REACHED.to_string(), true) }
                        }))
                        .await;
                    for (call, (content, is_error)) in calls[i..j].iter().zip(outs) {
                        results.push(Block::ToolResult { id: call.id.clone(), content, is_error, media: tooling.returned(call) });
                    }
                    i = j;
                }
                if kind == Kind::Anthropic {
                    let blocks: Vec<Value> = llm::anthropic::messages_json(&[Msg::Plain { role: Role::User, content: results.clone() }])
                        .into_iter()
                        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
                        .collect();
                    anthropic_turns.push(json!({ "role": "user", "content": blocks }));
                }
                messages.push(Msg::Plain { role: Role::User, content: results });
                let used = (o.usage.input + o.usage.cache_read + o.usage.cache_write + o.usage.output).max(approx_tokens(&messages) * 3 / 4);
                if let Some(limit) = limit
                    && used > limit
                    && !cancel.is_cancelled()
                    && let Some(summary) = summarize(&job, &hub, &tooling, &req, &messages).await
                {
                    messages = vec![summary_message(&summary, None)];
                    anthropic_turns.clear();
                    compacted = Some(json!({ "summary": summary, "keepUser": false }));
                }
                continue;
            }
            Stop::Pause if o.raw_content.is_some() => {
                // a long server-side tool turn: send it back as it is to let Claude continue
                messages.push(Msg::AnthropicRaw { messages: vec![json!({ "role": "assistant", "content": o.raw_content })], fallback_text: o.text.clone() });
                continue;
            }
            Stop::MaxTokens => {
                out.note = Some("The answer was cut off (output limit).".into());
                break;
            }
            Stop::Refusal => {
                out.note = Some("The model declined to answer this request.".into());
                break;
            }
            _ => break,
        }
    }
    flushing.cancel();
    {
        let spent = spent.lock().expect("spent");
        out.usage.add(&spent.0);
        out.cost += spent.1;
    }
    if out.status == "complete" {
        let mut raw = serde_json::Map::new();
        if kind == Kind::Anthropic && !anthropic_turns.is_empty() {
            raw.insert("anthropic".into(), Value::Array(anthropic_turns));
        }
        if let Some(c) = compacted {
            raw.insert("compact".into(), c);
        }
        if !raw.is_empty() {
            out.raw = Some(Value::Object(raw));
        }
    }
    finish(&job, &hub, out, started).await;
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

#[derive(Default)]
struct Outcome {
    status: &'static str,
    error: Option<String>,
    note: Option<String>,
    usage: llm::Usage,
    cost: f64,
    model_name: String,
    raw: Option<Value>,
}

/// Whether a tool only reads (searches, page fetches, reading the project, sub-agents): such
/// calls of one turn run at the same time.
fn reads_only(job: &Job, sources: &[crate::connectors::Linked], mcp: &[crate::mcp::McpTool], name: &str) -> bool {
    // (agents that are waited for run side by side like `task`)
    if matches!(name, WEB_SEARCH | FETCH_URL | TASK | crate::agents::START) || generate::is_generate(name) || sources.iter().any(|s| s.tool == name) {
        return true;
    }
    if crate::user_connectors::mail_reads(name) && !mcp.iter().any(|t| t.def.name == name) {
        return true;
    }
    // (a call that waits for the person's confirmation runs on its own)
    if let Some(t) = mcp.iter().find(|t| t.def.name == name) {
        return t.read_only && t.approval == "auto";
    }
    job.desktop.as_ref().and_then(|d| d.find(name)).is_some_and(|t| {
        t.feature == "code" && matches!(t.remote_name.as_str(), "collect_files" | "list_files" | "read_file" | "search_files" | "command_output" | "list_ports")
    })
}

/// What a sub-agent inside an answer needs to run with another model than the answer's.
struct Other {
    job: Job,
    ep: llm::Endpoint,
    req: llm::Request,
    mcp: Vec<crate::mcp::McpTool>,
}

async fn with_model(job: &Job, t: &Tooling<'_>, model: ModelRow) -> Result<Other, String> {
    let ep = crate::catalog::endpoint(&job.state, model.provider_id).await.map_err(|e| format!("the model's provider isn't usable: {e}"))?;
    let job = Job { model, effort: None, ..job.clone() };
    let model = &job.model;
    // MCP servers may be limited to some models
    let servers = if t.mcp.is_empty() { vec![] } else { crate::mcp::granted(&job.state, job.user.id).await.map_err(|e| e.to_string())? };
    let (mcp, refused): (Vec<_>, Vec<_>) = t.mcp.iter().cloned().partition(|m| servers.iter().any(|d| d.id == m.server && d.for_model(model.id)));
    let mut req = t.agent.clone();
    req.tools.retain(|d| !refused.iter().any(|m| m.def.name == d.name));
    // (only Claude searches by itself)
    req.native_search = req.native_search.filter(|_| model.kind() == Kind::Anthropic);
    let web = req.native_search.is_some() || req.tools.iter().any(|d| d.name == WEB_SEARCH);
    req.system = Some(format!(
        "{}{}{}\n\n{AGENT_NOTE}",
        system_prompt(&job, web, t.sources, &mcp),
        t.mail.map(|m| m.note()).unwrap_or_default(),
        generate::note(t.generators)
    ));
    req.model = model.model.clone();
    req.effort = model.param_str("effort");
    req.temperature = model.params["temperature"].as_f64();
    req.max_tokens = model.max_output_tokens.map(|n| n.max(256) as u32);
    req.thinking = model.kind() == Kind::Anthropic && model.cap("reasoning");
    req.extra_body = model.params.get("extraBody").cloned().filter(|v| v.is_object());
    Ok(Other { ep, req, mcp, job })
}

/// A sub-agent: the same model (or the one the call names) with the same tools and an empty context works on
/// `call.input.prompt`; only its final message goes back. Its tool calls show in the chat
/// under it and are recorded like any other.
fn run_agent<'a>(job: &'a Job, hub: &'a Hub, call: &'a ToolCall, t: &'a Tooling<'a>) -> futures::future::BoxFuture<'a, (String, bool)> {
    Box::pin(async move {
        let prompt = call.input["prompt"].as_str().unwrap_or_default().trim();
        let description: String = call.input["description"].as_str().unwrap_or("Sub-agent").trim().chars().take(120).collect();
        if prompt.is_empty() {
            return ("The prompt is empty.".to_string(), true);
        }
        // another model: everything below runs as if the answer were that model's
        let (named, effort) = match crate::agents::chosen(job, &call.input, true).await {
            Ok(c) => c,
            Err(e) => return (e, true),
        };
        let other = match named.filter(|m| m.id != job.model.id) {
            None => None,
            Some(m) => match with_model(job, t, m).await {
                Ok(o) => Some(o),
                Err(e) => return (format!("The sub-agent couldn't be started: {e}"), true),
            },
        };
        let tooling = match &other {
            Some(o) => Tooling { ep: &o.ep, agent: &o.req, mcp: &o.mcp, ..*t },
            None => *t,
        };
        let t = &tooling;
        let job = other.as_ref().map_or(job, |o| &o.job);
        let mut req = t.agent.clone();
        if let Some(e) = effort.filter(|_| job.model.takes_effort()) {
            req.effort = Some(e);
        }
        let shown_effort = req.effort.clone().filter(|_| job.model.takes_effort());
        let id = new_id().to_string();
        let shown: String = prompt.chars().take(4000).collect();
        let part = |status: &str, steps: usize, output: &str, error: Option<&str>| {
            json!({ "type": "part", "part": {
                "type": "agent", "id": id, "description": description, "prompt": shown, "status": status, "steps": steps,
                "model": job.model.display_name, "effort": shown_effort,
                "output": crate::desktop::shown(output), "error": error } })
        };
        hub.publish(part("running", 0, "", None));
        let kind = job.model.kind();
        // a type of the administrators': its instructions, and only tools that read when it says so
        let of_type = call.input["type"].as_str().and_then(|k| job.settings.agents.find(k));
        let read_only = of_type.is_some_and(|k| k.read_only);
        if let Some(k) = of_type {
            if !k.prompt.trim().is_empty() {
                req.system = Some(format!("{}\n\n{}", req.system.as_deref().unwrap_or_default(), k.prompt.trim()));
            }
            if read_only {
                req.tools.retain(|d| reads_only(job, t.sources, t.mcp, &d.name));
            }
        }
        let mut messages = vec![Msg::user(prompt)];
        let mut budget = t.agent_calls;
        let mut steps = 0usize;
        let mut answer = String::new();
        for _ in 0..(t.agent_calls + 4) {
            req.messages = with_project(job, &messages);
            let o = match quiet_call(job, t, &req).await {
                Ok(o) => o,
                Err(e) => {
                    hub.publish(part(if t.cancel.is_cancelled() { "stopped" } else { "error" }, steps, "", Some(&e)));
                    return (format!("The sub-agent didn't finish: {e}"), true);
                }
            };
            if !o.text.trim().is_empty() {
                answer = o.text.clone();
            }
            match o.stop {
                Stop::ToolUse if !o.tool_calls.is_empty() => {
                    messages.push(match &o.raw_content {
                        Some(blocks) => Msg::AnthropicRaw { messages: vec![json!({ "role": "assistant", "content": blocks })], fallback_text: o.text.clone() },
                        None => {
                            let mut content = vec![Block::Reasoning(o.reasoning.clone()), Block::Text(o.text.clone())];
                            content.extend(o.tool_calls.iter().map(|c| Block::ToolUse { id: c.id.clone(), name: c.name.clone(), input: c.input.clone() }));
                            Msg::Plain { role: Role::Assistant, content }
                        }
                    });
                    let reads: Vec<bool> = o.tool_calls.iter().map(|c| reads_only(job, t.sources, t.mcp, &c.name)).collect();
                    let within: Vec<bool> = o
                        .tool_calls
                        .iter()
                        .map(|_| {
                            budget > 0 && {
                                budget -= 1;
                                steps += 1;
                                true
                            }
                        })
                        .collect();
                    hub.publish(part("running", steps, "", None));
                    let id = &id;
                    let one = |c, ok: bool, reads: bool| async move {
                        if !ok {
                            ("Tool call limit reached for this task. Report what you have.".to_string(), true)
                        } else if read_only && !reads {
                            ("This sub-agent may only use tools that read.".to_string(), true)
                        } else {
                            run_tool(job, hub, c, t, Some(id)).await
                        }
                    };
                    // calls that only read run at the same time; a turn with others one after another
                    let calls = &o.tool_calls;
                    let outs = if reads.iter().all(|r| *r) {
                        futures::future::join_all(calls.iter().zip(&within).zip(&reads).map(|((c, ok), r)| one(c, *ok, *r))).await
                    } else {
                        let mut outs = Vec::new();
                        for ((c, ok), r) in calls.iter().zip(&within).zip(&reads) {
                            outs.push(one(c, *ok, *r).await);
                        }
                        outs
                    };
                    let mut results = Vec::new();
                    for (c, (content, is_error)) in o.tool_calls.iter().zip(outs) {
                        results.push(Block::ToolResult { id: c.id.clone(), content, is_error, media: t.returned(c) });
                    }
                    messages.push(Msg::Plain { role: Role::User, content: results });
                }
                Stop::Pause if o.raw_content.is_some() && kind == Kind::Anthropic => {
                    messages
                        .push(Msg::AnthropicRaw { messages: vec![json!({ "role": "assistant", "content": o.raw_content })], fallback_text: o.text.clone() });
                }
                _ => break,
            }
        }
        if answer.trim().is_empty() {
            hub.publish(part("error", steps, "", Some("The sub-agent ended without a report.")));
            return ("The sub-agent ended without a report.".to_string(), true);
        }
        hub.publish(part("done", steps, &answer, None));
        (answer, false)
    })
}

/// Runs one of our tools; returns (content for the model, is_error). `agent`: the sub-agent
/// the call belongs to.
async fn run_tool(job: &Job, hub: &Hub, call: &ToolCall, t: &Tooling<'_>, agent: Option<&str>) -> (String, bool) {
    let (search_key, sources, cancel) = (t.search_key, t.sources, t.cancel);
    let ws = &job.settings.web_search;
    if t.deadline.is_some_and(|d| Instant::now() >= d) {
        return (TIME_UP.into(), true);
    }
    if let Some(over) = over_budget(job).await {
        return (over, true);
    }
    // an agent that only reads
    if job.agent.as_ref().is_some_and(|a| a.read_only) && !reads_only(job, sources, t.mcp, &call.name) {
        return ("You may only use tools that read.".into(), true);
    }
    let started = Instant::now();
    if generate::is_generate(&call.name) && !t.generators.is_empty() {
        return generate::run(job, hub, call, t, agent).await;
    }
    // sub-agents: inside this answer, or with a chat of their own (ours win over a service's tool of the same name)
    if agent.is_none() && subagents(job) {
        if call.name == TASK && t.agent_calls > 0 {
            return run_agent(job, hub, call, t).await;
        }
        if crate::agents::is_tool(&call.name) && crate::agents::may_start(job) {
            return crate::agents::run(job, hub, call, cancel).await;
        }
    }
    let ours = call.name == WEB_SEARCH || call.name == FETCH_URL || sources.iter().any(|s| s.tool == call.name);
    if !ours && let Some(tool) = t.mcp.iter().find(|m| m.def.name == call.name) {
        return run_mcp_tool(job, hub, tool, call, t, agent).await;
    }
    if !ours && let Some(mail) = t.mail.filter(|m| m.has(&call.name)) {
        return run_mail_tool(job, hub, mail, call, t, agent).await;
    }
    if !ours
        && let Some(session) = &job.desktop
        && let Some(tool) = session.find(&call.name)
    {
        return run_desktop_tool(job, hub, session, tool, call, cancel, agent, t.media).await;
    }
    if let Some(src) = sources.iter().find(|s| s.tool == call.name) {
        let query = call.input["query"].as_str().unwrap_or_default().trim().to_string();
        let space = call.input["space"].as_str();
        if query.is_empty() {
            return ("The query is empty.".into(), true);
        }
        let name = src.connector.name.clone();
        let engine = format!("wikicraft:{name}");
        hub.publish(json!({ "type": "part", "part": { "type": "knowledge", "id": call.id, "source": name, "query": query, "status": "running" } }));
        let res = crate::connectors::search(src, &query, space).await;
        let ms = started.elapsed().as_millis() as i64;
        let _ = sqlx::query("UPDATE connector_tokens SET last_used_at = now() WHERE connector_id = $1 AND user_id = $2")
            .bind(src.connector.id)
            .bind(job.user.id)
            .execute(&job.state.db)
            .await;
        return match res {
            Ok(passages) => {
                let hits = crate::connectors::hits(&passages);
                hub.publish(json!({ "type": "part", "part": { "type": "knowledge", "id": call.id, "source": name, "query": query, "status": "done", "results": hits } }));
                record_web(job, "retrieve", &engine, Some(&query), None, &hits, None, ms).await;
                (crate::connectors::for_model(&name, &passages), false)
            }
            Err(e) => {
                hub.publish(
                    json!({ "type": "part", "part": { "type": "knowledge", "id": call.id, "source": name, "query": query, "status": "error", "error": e } }),
                );
                record_web(job, "retrieve", &engine, Some(&query), None, &[], Some(&e), ms).await;
                (format!("The search failed: {e}"), true)
            }
        };
    }
    match call.name.as_str() {
        WEB_SEARCH => {
            let query = call.input["query"].as_str().unwrap_or_default().trim().to_string();
            if query.is_empty() {
                return ("The query is empty.".into(), true);
            }
            hub.publish(json!({ "type": "part", "part": { "type": "search", "id": call.id, "engine": ws.engine, "query": query, "status": "running" } }));
            let res = crate::web::search(ws, search_key, &query).await;
            let ms = started.elapsed().as_millis() as i64;
            match res {
                Ok(hits) => {
                    hub.publish(json!({ "type": "part", "part": { "type": "search", "id": call.id, "engine": ws.engine, "query": query, "status": "done", "results": hits } }));
                    record_web(job, "search", &ws.engine, Some(&query), None, &hits, None, ms).await;
                    (crate::web::results_for_model(&hits), false)
                }
                Err(e) => {
                    hub.publish(json!({ "type": "part", "part": { "type": "search", "id": call.id, "engine": ws.engine, "query": query, "status": "error", "error": e } }));
                    record_web(job, "search", &ws.engine, Some(&query), None, &[], Some(&e), ms).await;
                    (format!("Search failed: {e}"), true)
                }
            }
        }
        FETCH_URL if ws.fetch_enabled => {
            let url = call.input["url"].as_str().unwrap_or_default().trim().to_string();
            hub.publish(json!({ "type": "part", "part": { "type": "fetch", "id": call.id, "url": url, "status": "running" } }));
            let res = crate::web::fetch(&url, ws, job.state.config.fetch_allow_private).await;
            let ms = started.elapsed().as_millis() as i64;
            match res {
                Ok(page) => {
                    hub.publish(json!({ "type": "part", "part": { "type": "fetch", "id": call.id, "url": page.url, "title": page.title, "status": "done" } }));
                    let hit = SearchHit { title: page.title.clone(), url: page.url.clone(), snippet: String::new() };
                    record_web(job, "fetch", "fetch", None, Some(&url), &[hit], None, ms).await;
                    let mut content = format!("Title: {}\nURL: {}\n\n{}", page.title, page.url, page.text);
                    if page.truncated {
                        content.push_str("\n\n[The page was longer; the rest was cut off.]");
                    }
                    (content, false)
                }
                Err(e) => {
                    hub.publish(json!({ "type": "part", "part": { "type": "fetch", "id": call.id, "url": url, "status": "error", "error": e } }));
                    record_web(job, "fetch", "fetch", None, Some(&url), &[], Some(&e), ms).await;
                    (format!("Couldn't open the page: {e}"), true)
                }
            }
        }
        other => (format!("Unknown tool {other}."), true),
    }
}

/// Runs a tool on the person's computer through their desktop app, shows it in the chat and
/// records it.
async fn run_desktop_tool(
    job: &Job,
    hub: &Hub,
    session: &crate::desktop::Session,
    tool: &crate::desktop::SessionTool,
    call: &ToolCall,
    cancel: &CancellationToken,
    agent: Option<&str>,
    returned: &Mutex<HashMap<usize, Vec<llm::Media>>>,
) -> (String, bool) {
    let started = Instant::now();
    // an id of our own: the model's ids repeat between answers and sub-agents
    let uid = new_id().to_string();
    let input = &crate::desktop::scrub(&call.input);
    let part = |status: &str, output: &str, error: Option<&str>| {
        json!({ "type": "part", "part": {
            "type": "tool", "id": uid, "agent": agent, "feature": tool.feature, "connector": tool.connector.as_ref().map(|c| c.1.as_str()),
            "tool": tool.remote_name, "input": input, "status": status, "output": crate::desktop::shown(output), "error": error } })
    };
    let mut so_far = String::new();
    let mut progress = |text: &str| {
        so_far.push_str(text);
        // only the end is shown
        if so_far.len() > 32_000 {
            so_far = crate::desktop::shown(&so_far);
        }
        hub.publish(part("running", &so_far, None));
    };
    let cloud = session.cloud.as_ref().filter(|_| tool.feature == "code");
    let done = match cloud {
        Some(c) => {
            // (it asks in the chat itself first, when it should)
            if tool.approval != "ask" {
                hub.publish(part("running", "", None));
            }
            let timeout = session.policy.general.tool_timeout_secs.max(c.config.command_timeout_secs + 60);
            crate::cloud::call(
                &job.state,
                &job.user,
                job.chat_id,
                c,
                tool,
                &uid,
                input,
                timeout,
                cancel,
                |status| hub.publish(part(status, "", None)),
                &mut progress,
            )
            .await
        }
        None => {
            hub.publish(part("running", "", None));
            crate::desktop::call(&job.state, session, tool, &uid, job.chat_id, job.assistant_msg, input, cancel, progress).await
        }
    };
    let mut done = done;
    let files = std::mem::take(&mut done.media);
    let mut ended = match done.status {
        "ok" => part("done", &done.content, None),
        status => part(status, "", Some(&done.content)),
    };
    // (a command that failed may still have changed files)
    if !done.changes.is_empty() {
        ended["part"]["changes"] = Value::Array(std::mem::take(&mut done.changes));
    }
    if !files.is_empty() {
        ended["part"]["media"] = kept_media(&job.state, job.assistant_msg, &files).await;
        if job.model.cap("vision") {
            returned.lock().expect("media").insert(call as *const ToolCall as usize, files);
        } else {
            done.content.push_str("\n[The file itself wasn't passed on: this model can't read images or PDFs.]");
        }
    }
    hub.publish(ended);
    crate::desktop::record(&job.state, job.user.id, session, tool, job.chat_id, job.assistant_msg, input, &done, started).await;
    let full = job.settings.audit_content == "full";
    crate::audit::log(
        &job.state,
        Some(&job.user),
        Some(&job.client),
        if cloud.is_some() { "cloud.tool" } else { "desktop.tool" },
        Some(("chat", job.chat_id.to_string())),
        json!({
            "deviceId": session.device_for(tool), "envId": cloud.map(|c| c.env_id()), "feature": tool.feature, "connector": tool.connector.as_ref().map(|c| c.1.as_str()), "tool": tool.remote_name,
            "input": full.then_some(input), "status": done.status, "resultChars": done.content.chars().count(), "messageId": job.assistant_msg,
            "durationMs": started.elapsed().as_millis() as u64,
        }),
    )
    .await;
    (done.content, done.is_error)
}

/// The largest image a tool returned that is kept to be shown in the chat.
const SHOWN_IMAGE_MAX: usize = 10_000_000;
/// Videos a model made (`generate_video`) are kept up to this size.
const SHOWN_VIDEO_MAX: usize = 100_000_000;

/// The files a tool returned, as its part in the chat names them. Images are kept with the
/// answer (as its attachments), so the chat can show them; other files are only named.
async fn kept_media(state: &AppState, message: Uuid, files: &[llm::Media]) -> Value {
    use base64::Engine;
    let mut out = Vec::new();
    for m in files {
        let mut v = json!({ "name": m.name, "mediaType": m.media_type });
        let max = if m.media_type.starts_with("video/") { SHOWN_VIDEO_MAX } else { SHOWN_IMAGE_MAX };
        if matches!(
            m.media_type.as_str(),
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "audio/mpeg"
                | "audio/wav"
                | "audio/ogg"
                | "audio/flac"
                | "audio/aac"
                | "video/mp4"
                | "video/webm"
                | "video/quicktime"
        ) && let Ok(data) = base64::engine::general_purpose::STANDARD.decode(m.data.as_bytes())
            && data.len() <= max
        {
            let id = new_id();
            let saved = sqlx::query("INSERT INTO attachments (id, message_id, name, media_type, size_bytes, data) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(id)
                .bind(message)
                .bind(&m.name)
                .bind(&m.media_type)
                .bind(data.len() as i32)
                .bind(&data)
                .execute(&state.db)
                .await;
            match saved {
                Ok(_) => v["id"] = json!(id),
                Err(e) => tracing::warn!("keeping an image a tool returned: {e}"),
            }
        }
        out.push(v);
    }
    Value::Array(out)
}

/// Runs a tool of the person's mail connectors: asks them first before anything is sent or
/// changed (unless they switched that off), shows the call in the chat and records it.
async fn run_mail_tool(
    job: &Job,
    hub: &Hub,
    mail: &crate::user_connectors::MailTools,
    call: &ToolCall,
    t: &Tooling<'_>,
    agent: Option<&str>,
) -> (String, bool) {
    let started = Instant::now();
    let state = &job.state;
    let uid = new_id().to_string();
    let input = &crate::desktop::scrub(&call.input);
    let name = call.name.strip_prefix("mail_").unwrap_or(&call.name);
    let part = |status: &str, output: &str, error: Option<&str>| {
        json!({ "type": "part", "part": {
            "type": "tool", "id": uid, "agent": agent, "feature": "mcp", "connector": "Mail",
            "tool": name, "input": input, "status": status, "output": crate::desktop::shown(output), "error": error } })
    };
    let run = async {
        hub.publish(part("running", "", None));
        let (text, is_error) = mail.call(&call.name, &call.input, t.cancel).await;
        (text, if is_error { "error" } else { "ok" })
    };
    let (text, status) = if mail.asks(&call.name, &call.input) {
        hub.publish(part("asking", "", None));
        match crate::mcp::ask(state, job.user.id, job.chat_id, &uid, t.cancel).await {
            Some(true) => run.await,
            Some(false) => ("The user declined this action.".to_string(), "denied"),
            None if t.cancel.is_cancelled() => ("Stopped by the user.".to_string(), "error"),
            None => ("The user didn't confirm this action in time; it didn't run.".to_string(), "timeout"),
        }
    } else {
        run.await
    };
    hub.publish(match status {
        "ok" => part("done", &text, None),
        s => part(s, "", Some(&text)),
    });
    let res = sqlx::query(
        "INSERT INTO tool_events (id, user_id, chat_id, message_id, feature, connector, tool, input, status, error, result_chars, duration_ms)
         VALUES ($1, $2, $3, $4, 'mcp', 'Mail', $5, $6, $7, $8, $9, $10)",
    )
    .bind(new_id())
    .bind(job.user.id)
    .bind(job.chat_id)
    .bind(job.assistant_msg)
    .bind(name)
    .bind(input)
    .bind(status)
    .bind((status != "ok").then(|| text.chars().take(2000).collect::<String>()))
    .bind(text.chars().count().min(i32::MAX as usize) as i32)
    .bind(started.elapsed().as_millis().min(i32::MAX as u128) as i32)
    .execute(&state.db)
    .await;
    if let Err(e) = res {
        tracing::error!("tool event record failed: {e}");
    }
    (text, status != "ok")
}

/// Runs a tool of one of the organization's MCP servers: asks the person first when the server
/// wants that, shows the call in the chat and records it.
async fn run_mcp_tool(job: &Job, hub: &Hub, tool: &crate::mcp::McpTool, call: &ToolCall, t: &Tooling<'_>, agent: Option<&str>) -> (String, bool) {
    let started = Instant::now();
    let state = &job.state;
    // an id of our own: the model's ids repeat between answers and sub-agents
    let uid = new_id().to_string();
    let input = &crate::desktop::scrub(&call.input);
    let part = |status: &str, output: &str, error: Option<&str>| {
        json!({ "type": "part", "part": {
            "type": "tool", "id": uid, "agent": agent, "feature": "mcp", "connector": tool.server_name,
            "tool": tool.remote_name, "input": input, "status": status, "output": crate::desktop::shown(output), "error": error } })
    };
    let (out, status) = if tool.approval == "ask" {
        hub.publish(part("asking", "", None));
        match crate::mcp::ask(state, job.user.id, job.chat_id, &uid, t.cancel).await {
            Some(true) => {
                hub.publish(part("running", "", None));
                crate::mcp::call(state, job.user.id, tool, input, t.cancel).await
            }
            Some(false) => (crate::mcp::Output { text: "The user declined this action.".into(), is_error: true, media: vec![] }, "denied"),
            None if t.cancel.is_cancelled() => (crate::mcp::Output { text: "Stopped by the user.".into(), is_error: true, media: vec![] }, "error"),
            None => {
                (crate::mcp::Output { text: "The user didn't confirm this action in time; it didn't run.".into(), is_error: true, media: vec![] }, "timeout")
            }
        }
    } else {
        hub.publish(part("running", "", None));
        crate::mcp::call(state, job.user.id, tool, input, t.cancel).await
    };
    let mut text = out.text;
    let mut ended = match status {
        "ok" => part("done", &text, None),
        s => part(s, "", Some(&text)),
    };
    if !out.media.is_empty() && status == "ok" {
        ended["part"]["media"] = kept_media(state, job.assistant_msg, &out.media).await;
        if job.model.cap("vision") {
            t.media.lock().expect("media").insert(call as *const ToolCall as usize, out.media);
        } else {
            text.push_str("\n[The images weren't passed on: this model can't read images.]");
        }
    }
    hub.publish(ended);
    let ms = started.elapsed().as_millis();
    let res = sqlx::query(
        "INSERT INTO tool_events (id, user_id, chat_id, message_id, feature, connector_id, connector, tool, input, status, error, result_chars, duration_ms)
         VALUES ($1, $2, $3, $4, 'mcp', $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(new_id())
    .bind(job.user.id)
    .bind(job.chat_id)
    .bind(job.assistant_msg)
    .bind(tool.server)
    .bind(&tool.server_name)
    .bind(&tool.remote_name)
    .bind(input)
    .bind(status)
    .bind((status != "ok").then(|| text.chars().take(2000).collect::<String>()))
    .bind(text.chars().count().min(i32::MAX as usize) as i32)
    .bind(ms.min(i32::MAX as u128) as i32)
    .execute(&state.db)
    .await;
    if let Err(e) = res {
        tracing::error!("tool event record failed: {e}");
    }
    let full = job.settings.audit_content == "full";
    crate::audit::log(
        state,
        Some(&job.user),
        Some(&job.client),
        "mcp.tool",
        Some(("chat", job.chat_id.to_string())),
        json!({
            "serverId": tool.server, "server": tool.server_name, "tool": tool.remote_name, "input": full.then_some(input), "status": status,
            "resultChars": text.chars().count(), "messageId": job.assistant_msg, "durationMs": ms as u64,
        }),
    )
    .await;
    (text, status != "ok")
}

/// Stores a search or fetch and audits it.
async fn record_web(job: &Job, kind: &str, engine: &str, query: Option<&str>, url: Option<&str>, results: &[SearchHit], error: Option<&str>, ms: i64) {
    let status = match error {
        None => "ok",
        Some(e) if e.contains("blocked") || e.contains("private networks") => "blocked",
        Some(_) => "error",
    };
    let id = new_id();
    let res = sqlx::query(
        "INSERT INTO web_events (id, user_id, chat_id, message_id, kind, engine, query, url, results, result_count, status, error, duration_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(id)
    .bind(job.user.id)
    .bind(job.chat_id)
    .bind(job.assistant_msg)
    .bind(kind)
    .bind(engine)
    .bind(query)
    .bind(url)
    .bind(serde_json::to_value(results).unwrap_or(Value::Null))
    .bind(results.len() as i32)
    .bind(status)
    .bind(error)
    .bind(ms as i32)
    .execute(&job.state.db)
    .await;
    if let Err(e) = res {
        tracing::error!("web event record failed: {e}");
    }
    let urls: Vec<&str> = results.iter().map(|r| r.url.as_str()).collect();
    crate::audit::log(
        &job.state,
        Some(&job.user),
        Some(&job.client),
        match kind {
            "search" => "web.search",
            "fetch" => "web.fetch",
            _ => "knowledge.search",
        },
        Some(("chat", job.chat_id.to_string())),
        json!({ "engine": engine, "query": query, "url": url, "status": status, "error": error, "results": urls, "messageId": job.assistant_msg }),
    )
    .await;
}

/// Stores what there is of an answer still being written.
async fn save_progress(state: &AppState, hub: &Hub, id: Uuid) -> sqlx::Result<()> {
    let (content, parts) = hub.snapshot();
    sqlx::query("UPDATE messages SET content = $2, parts = $3 WHERE id = $1 AND status = 'streaming'")
        .bind(id)
        .bind(content.replace('\0', ""))
        .bind(crate::desktop::scrub(&Value::Array(parts)))
        .execute(&state.db)
        .await?;
    Ok(())
}

/// Stores the answer, tells the browser, audits it and writes a title.
async fn finish(job: &Job, hub: &Hub, mut out: Outcome, started: Instant) {
    let state = &job.state;
    // stopped by a restart, not by the person
    if out.status == "stopped" && state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
        out.status = "error";
        out.error = Some(INTERRUPTED.into());
    } else if out.status == "stopped" && hub.timed_out.load(std::sync::atomic::Ordering::SeqCst) {
        out.status = "error";
        let minutes = time_limit(job).map_or(0, |t| t.as_secs() / 60);
        out.error = Some(format!("The answer ran past its time limit ({minutes} minutes) and didn't wrap up, so it was stopped."));
    }
    let (mut content, mut parts) = hub.snapshot();
    // a call cut off with the answer (its end never came) isn't shown as still running
    for p in parts.iter_mut().filter(|p| matches!(p["status"].as_str(), Some("running" | "asking"))) {
        p["status"] = json!("stopped");
    }
    if let Some(note) = &out.note {
        let n = format!("\n\n*{note}*");
        hub.publish(json!({ "type": "text", "d": n }));
        content.push_str(&n);
    }
    // Postgres stores no NUL characters
    content = content.replace('\0', "");
    let parts = crate::desktop::scrub(&Value::Array(parts));
    out.raw = out.raw.as_ref().map(crate::desktop::scrub);
    out.error = out.error.map(|e| e.replace('\0', ""));
    let duration = started.elapsed().as_millis() as i32;
    let model_name = if out.model_name.is_empty() { job.model.model.clone() } else { out.model_name.clone() };
    // before the message is done: who waits for that (an agent's report) marks the chat read after it
    let _ = sqlx::query("UPDATE chats SET updated_at = now(), answered_at = now() WHERE id = $1").bind(job.chat_id).execute(&state.db).await;
    let res = sqlx::query(
        "UPDATE messages SET content = $2, parts = $3, raw = $4, status = $5, error = $6, input_tokens = $7, output_tokens = $8, cost_usd = $9,
                duration_ms = $10, model_name = $11 WHERE id = $1",
    )
    .bind(job.assistant_msg)
    .bind(&content)
    .bind(parts)
    .bind(&out.raw)
    .bind(out.status)
    .bind(&out.error)
    .bind(out.usage.input + out.usage.cache_read + out.usage.cache_write)
    .bind(out.usage.output)
    .bind(out.cost)
    .bind(duration)
    .bind(&model_name)
    .execute(&state.db)
    .await;
    if let Err(e) = res {
        tracing::error!(message = %job.assistant_msg, "storing the answer failed: {e}");
        // an answer must never stay "streaming": its text and state alone, without the tool calls
        let res = sqlx::query(
            "UPDATE messages SET content = $2, parts = '[]', status = $3, error = $4, input_tokens = $5, output_tokens = $6, cost_usd = $7,
                    duration_ms = $8, model_name = $9 WHERE id = $1",
        )
        .bind(job.assistant_msg)
        .bind(&content)
        .bind(out.status)
        .bind(&out.error)
        .bind(out.usage.input + out.usage.cache_read + out.usage.cache_write)
        .bind(out.usage.output)
        .bind(out.cost)
        .bind(duration)
        .bind(&model_name)
        .execute(&state.db)
        .await;
        if let Err(e) = res {
            tracing::error!(message = %job.assistant_msg, "storing the answer without its tool calls failed too: {e}");
        }
    }
    // what the person queued meanwhile goes out now, not after the title below
    crate::queue::after_answer(state.clone(), job.user.clone(), job.client.clone(), job.chat_id);
    if let Ok(msg) = crate::routes::chats::load_message(state, job.assistant_msg).await {
        hub.publish(json!({ "type": "done", "message": msg }));
    }
    let full = job.settings.audit_content == "full";
    crate::audit::log(
        state,
        Some(&job.user),
        Some(&job.client),
        "chat.answer",
        Some(("chat", job.chat_id.to_string())),
        json!({
            "messageId": job.assistant_msg, "model": model_name, "modelId": job.model.id, "status": out.status, "error": out.error,
            "inputTokens": out.usage.input + out.usage.cache_read + out.usage.cache_write, "outputTokens": out.usage.output,
            "costUsd": out.cost, "chars": content.chars().count(), "content": full.then_some(&content),
        }),
    )
    .await;
    if job.title_after
        && out.status == "complete"
        && let Some(title) = write_title(job, &content).await
    {
        hub.publish(json!({ "type": "title", "title": title }));
    }
}

/// Asks a model for a short title of the chat (the title model, else the chat's own).
async fn write_title(job: &Job, answer: &str) -> Option<String> {
    let state = &job.state;
    let prompt: String = sqlx::query_scalar("SELECT content FROM messages WHERE id = $1").bind(job.user_msg).fetch_one(&state.db).await.ok()?;
    let fallback: String = {
        let first = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("New chat").trim();
        let t: String = first.chars().take(60).collect();
        if first.chars().count() > 60 { format!("{t}…") } else { t }
    };
    let model = match job.settings.title_model_id {
        Some(id) => crate::catalog::for_user(state, &job.user, id).await.unwrap_or_else(|_| job.model.clone()),
        None => job.model.clone(),
    };
    let ep = crate::catalog::endpoint(state, model.provider_id).await.ok()?;
    let excerpt = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let req = llm::Request {
        model: model.model.clone(),
        system: Some("You name conversations. Reply with a title of at most six words in the language of the conversation: no quotes, no punctuation at the end, nothing else.".into()),
        messages: vec![Msg::user(format!("<user>{}</user>\n<assistant>{}</assistant>\n\nTitle:", excerpt(&prompt, 2000), excerpt(answer, 2000)))],
        effort: (model.kind() == Kind::Anthropic && model.cap("reasoning")).then(|| "low".into()),
        max_tokens: Some(2000),
        ..Default::default()
    };
    let started = Instant::now();
    let res = llm::stream(&llm::client(60), &ep, &req, &CancellationToken::new(), &mut |_| {}).await;
    let title = match res {
        Ok(o) => {
            crate::usage::record(
                state,
                crate::usage::Record {
                    user: Some(job.user.id),
                    chat: Some(job.chat_id),
                    message: None,
                    model: &model,
                    source: "title",
                    usage: o.usage,
                    latency_ms: started.elapsed().as_millis() as i64,
                    status: "ok",
                    error: None,
                },
            )
            .await;
            let t = o.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").trim_matches(['"', '\'', '*', '#', '.', ' ']).to_string();
            let t = t.strip_prefix("Title:").map(str::trim).unwrap_or(&t).to_string();
            if t.is_empty() { fallback } else { t.chars().take(80).collect() }
        }
        Err(e) => {
            tracing::debug!("title generation failed: {e}");
            fallback
        }
    };
    sqlx::query("UPDATE chats SET title = $2 WHERE id = $1 AND title = 'New chat'").bind(job.chat_id).bind(&title).execute(&state.db).await.ok()?;
    Some(title)
}

/// Why an answer ended when the server restarted while it was written.
const INTERRUPTED: &str = "Interrupted: the server restarted while answering. Send the message again to go on.";

/// Answers left streaming by a stopped server are marked as interrupted.
pub async fn recover(state: &AppState) -> anyhow::Result<()> {
    let n =
        sqlx::query("UPDATE messages SET status = 'error', error = $1 WHERE status = 'streaming'").bind(INTERRUPTED).execute(&state.db).await?.rows_affected();
    if n > 0 {
        tracing::warn!("{n} answers were interrupted by a restart");
    }
    Ok(())
}
