//! Agents with a chat of their own. An answer hands a task to another instance of a model with
//! `start_agent`: the agent is a chat (`chats.parent_chat_id`) answered like any other, so it is
//! streamed, stored, summarized when it grows long, metered and audited, the person can open it,
//! read along and write into it, and it may run a different model. The starting answer either
//! waits for the agent's report or lets it work in the background: then the report comes with
//! `wait_agents`, or, when the answer has ended by then, as a message the server sends into the
//! chat (which starts a new answer). In a cloud environment an agent can work in a git worktree
//! of its own, so that several change the same project without getting in each other's way.
//!
//! (The `task` tool in `chat` is the lighter kind: a sub-agent inside one answer, gone with it.)

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{AppState, new_id};
use crate::auth::{Client, User};
use crate::catalog::ModelRow;
use crate::chat::{Hub, Job};
use crate::llm::{Kind, ToolCall, ToolDef};
use crate::routes::chats::{self, CHAT_COLUMNS, ChatRow, MessageRow};
use crate::settings::Settings;

pub const START: &str = "start_agent";
pub const WAIT: &str = "wait_agents";
pub const MESSAGE: &str = "message_agent";
pub const STOP: &str = "stop_agent";

/// Levels of agents starting agents at most, whatever the settings say.
const MAX_DEPTH: u32 = 3;
/// How long `wait_agents` waits unless told otherwise, and at most.
const WAIT_SECS: u64 = 30 * 60;
const MAX_WAIT_SECS: u64 = 6 * 60 * 60;
/// What of a report goes back to the chat that started the agent.
const MAX_REPORT_CHARS: usize = 40_000;
const STOPPED: &str = "Stopped by the user.";

pub fn is_tool(name: &str) -> bool {
    matches!(name, START | WAIT | MESSAGE | STOP)
}

/// What an answer in an agent's chat knows about being one.
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    /// 1: started by a person's chat; 2: by such an agent; …
    pub depth: u32,
    /// its type's instructions
    pub prompt: Option<String>,
    /// only tools that read
    pub read_only: bool,
    /// its git worktree (relative to the project's folder) and branch
    pub worktree: Option<(String, String)>,
}

/// `Some` for the chat of an agent.
pub fn ctx(chat: &ChatRow, settings: &Settings) -> Option<Ctx> {
    chat.parent_chat_id?;
    let a = chat.agent.as_ref()?;
    let kind = a["type"].as_str().and_then(|k| settings.agents.find(k));
    Some(Ctx {
        depth: a["depth"].as_u64().unwrap_or(1) as u32,
        prompt: kind.map(|k| k.prompt.trim().to_string()).filter(|p| !p.is_empty()),
        read_only: kind.is_some_and(|k| k.read_only),
        worktree: a["worktree"].as_str().zip(a["branch"].as_str()).map(|(w, b)| (w.to_string(), b.to_string())),
    })
}

/// What an agent is told about its situation.
pub fn system_note(c: &Ctx) -> String {
    let mut s = "You are a sub-agent working in a chat of your own: another instance of the assistant gave you the task in the first message. \
        It sees nothing of what you do except the final message of each of your answers, which is your report: say what you found or changed, \
        with file paths and the facts that matter, and what remains open. Be brief and exact. Don't ask questions unless you can't go on \
        without the answer: decide what is reasonable and say what you assumed. (The user can open this chat, read along and write to you.)"
        .to_string();
    if let Some((dir, branch)) = &c.worktree {
        s.push_str(&format!(
            " You work in a git worktree of the project of your own ({dir}, branch {branch}), so that other agents can change the project at \
             the same time: stay on this branch, commit your work to it before you report, and name the branch in your report. Don't merge or \
             push it unless the task says so."
        ));
    }
    if c.read_only {
        s.push_str(" You have only tools that read: you can't change anything.");
    }
    if let Some(p) = &c.prompt {
        s.push_str("\n\n");
        s.push_str(p);
    }
    s
}

/// May this answer start agents with a chat of their own? (Whether it may use sub-agents at
/// all is asked first, see `chat::subagents`.)
pub fn may_start(job: &Job) -> bool {
    job.agent.as_ref().map_or(0, |a| a.depth) < job.settings.agents.max_depth.min(MAX_DEPTH)
}

/// The `type` parameter of the tools that start a sub-agent, when the administrators defined types.
pub fn type_property(settings: &Settings) -> Option<Value> {
    let types: Vec<_> = settings.agents.types.iter().filter(|t| !t.name.trim().is_empty()).collect();
    if types.is_empty() {
        return None;
    }
    let list: Vec<String> = types
        .iter()
        .map(|t| {
            let about = t.description.trim();
            format!(
                "\"{}\"{}{}",
                t.name.trim(),
                if about.is_empty() { String::new() } else { format!(": {about}") },
                if t.read_only { " (only reads)" } else { "" }
            )
        })
        .collect();
    Some(json!({
        "type": "string",
        "enum": types.iter().map(|t| t.name.trim()).collect::<Vec<_>>(),
        "description": format!("The kind of agent, when one fits (leave it out for a general one). {}", list.join("; ")),
    }))
}

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// Models listed for a sub-agent at most (the first in the administrators' order).
const MAX_MODELS: usize = 30;

/// The models a sub-agent of this answer may be given, by the name the model calls them:
/// those with tools the person may use. `inside`: for `task`, which Claude Code can't answer.
/// None when the administrators don't let models choose.
pub async fn choices(job: &Job, inside: bool) -> Vec<(String, ModelRow)> {
    if !job.settings.agents.choose_model {
        return vec![];
    }
    let all = crate::catalog::chat_models(&job.state, &job.user).await.unwrap_or_default();
    named(all, job.model.id, inside)
}

fn named(all: Vec<ModelRow>, current: Uuid, inside: bool) -> Vec<(String, ModelRow)> {
    let mut list: Vec<ModelRow> = all.into_iter().filter(|m| m.cap("tools") && !(inside && m.kind() == Kind::ClaudeCode)).collect();
    // (the answer's own model stays, wherever it is in the order)
    if let Some(i) = list.iter().position(|m| m.id == current).filter(|i| *i >= MAX_MODELS) {
        list.swap(i, MAX_MODELS - 1);
    }
    list.truncate(MAX_MODELS);
    let mut out: Vec<(String, ModelRow)> = Vec::new();
    for m in &list {
        let mut name = m.display_name.trim().to_string();
        if list.iter().filter(|o| o.display_name.trim() == name).count() > 1 {
            name = format!("{name} ({}, {})", m.provider_name, m.model);
        }
        out.push((name, m.clone()));
    }
    out
}

fn about(name: &str, m: &ModelRow, current: Uuid) -> String {
    let mut facts = Vec::new();
    if m.id == current {
        facts.push("yours".to_string());
    }
    if m.input_price > 0.0 || m.output_price > 0.0 {
        facts.push(format!("${} in / ${} out per million tokens", m.input_price, m.output_price));
    } else {
        facts.push("no price set".into());
    }
    if m.takes_effort() {
        facts.push("takes effort".into());
    }
    let mut s = format!("\"{name}\" ({})", facts.join(", "));
    if let Some(d) = m.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        s.push_str(&format!(": {}", d.chars().take(200).collect::<String>()));
    }
    s
}

/// Adds the `model` and `effort` parameters to a tool that starts a sub-agent.
pub fn choice_properties(props: &mut Value, choices: &[(String, ModelRow)], current: Uuid) {
    if choices.len() > 1 {
        let list: Vec<String> = choices.iter().map(|(n, m)| about(n, m, current)).collect();
        props["model"] = json!({
            "type": "string",
            "enum": choices.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            "description": format!(
                "The model that does the task; without it, the type's or else your own. Choose what is good enough for the task: a cheaper model \
                 for searching, reading, summarizing and mechanical changes, a strong one for hard reasoning, design and review. One that costs \
                 more than yours only when the user asks for it or the task clearly needs it. {}",
                list.join("; ")
            ),
        });
    }
    if choices.iter().any(|(_, m)| m.takes_effort()) {
        props["effort"] = json!({
            "type": "string",
            "enum": EFFORTS,
            "description": "How hard it thinks, for models that take effort: low for simple lookups and mechanical work, medium for ordinary tasks, \
                high and above for hard ones. Without it: your own level, or the default of the model you chose.",
        });
    }
}

/// The model and effort a call names, if any.
pub async fn chosen(job: &Job, input: &Value, inside: bool) -> Result<(Option<ModelRow>, Option<String>), String> {
    if !job.settings.agents.choose_model {
        return Ok((None, None));
    }
    let given = |k: &str| input[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let effort = match given("effort").map(str::to_lowercase) {
        Some(e) if !EFFORTS.contains(&e.as_str()) => return Err(format!("There is no effort \"{e}\" (levels: {}).", EFFORTS.join(", "))),
        e => e,
    };
    let model = match given("model") {
        None => None,
        Some(name) => {
            let list = choices(job, inside).await;
            match list.iter().find(|(n, m)| n.eq_ignore_ascii_case(name) || m.model == name) {
                Some((_, m)) => Some(m.clone()),
                None => {
                    let names: Vec<&str> = list.iter().map(|(n, _)| n.as_str()).collect();
                    return Err(format!("There is no model \"{name}\" for a sub-agent (models: {}).", names.join(", ")));
                }
            }
        }
    };
    Ok((model, effort))
}

pub fn tool_defs(job: &Job, choices: &[(String, ModelRow)]) -> Vec<ToolDef> {
    let cloud = job.desktop.as_ref().is_some_and(|d| d.cloud.is_some());
    let mut props = json!({
        "description": { "type": "string", "description": "Three to six words naming the task (the title of the agent's chat)" },
        "prompt": { "type": "string", "description": "The task, with everything the agent needs to know and what to report" },
        "background": { "type": "boolean", "description": "true: don't wait for it. You go on working (or end your answer) and get its report later." },
    });
    if let Some(t) = type_property(&job.settings) {
        props["type"] = t;
    }
    choice_properties(&mut props, choices, job.model.id);
    if cloud {
        props["worktree"] = json!({ "type": "boolean", "description":
            "true: the agent works in a git worktree of the project of its own, on a new branch agent/<id> made from the current commit \
             (uncommitted changes aren't in it). Use it when several agents change files at the same time; you merge their branches afterwards." });
    }
    let id = json!({ "type": "string", "description": "The agent's id, as start_agent returned it" });
    vec![
        ToolDef {
            name: START.into(),
            description: "Start an agent: another instance of the assistant that works on a task in a chat of its own, with an empty context and \
                your tools. Use it for work that is large or independent enough to deserve its own context: a part of a bigger change, a long \
                investigation, a review of what you did. It doesn't see this conversation, so say in the prompt everything it needs. Without \
                `background` you get its report as the result of this call (several start_agent calls in one turn run at the same time). With \
                `background: true` the call returns at once: collect the report with wait_agents, or end your answer, and the report is sent \
                to this chat when the agent is done. The user can open an agent's chat, read along and write to it. For a quick search or \
                question prefer `task`, when you have it."
                .into(),
            schema: json!({ "type": "object", "properties": props, "required": ["description", "prompt"], "additionalProperties": false }),
        },
        ToolDef {
            name: WAIT.into(),
            description: "Wait for agents you started in the background and get their reports. Without `ids`: all that haven't reported yet. \
                Returns when all of them are done (or after the timeout, saying which still work)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "ids": { "type": "array", "items": { "type": "string" }, "description": "The agents to wait for (default: all that haven't reported)" },
                    "timeoutSecs": { "type": "integer", "description": format!("How long to wait at most (default {WAIT_SECS})") }
                },
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: MESSAGE.into(),
            description: "Send an agent you started another message: a follow-up task or a correction. It keeps its context (and its worktree). \
                Only when it isn't working. Like start_agent, the call returns its report, or at once with `background: true`."
                .into(),
            schema: json!({
                "type": "object",
                "properties": { "id": id, "message": { "type": "string" }, "background": { "type": "boolean" } },
                "required": ["id", "message"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: STOP.into(),
            description: "Stop an agent you started that is still working. What it did so far stays in its chat.".into(),
            schema: json!({ "type": "object", "properties": { "id": id }, "required": ["id"], "additionalProperties": false }),
        },
    ]
}

/// The card of an agent in the answer that started it.
struct Card {
    id: String,
    chat: Uuid,
    description: String,
    prompt: String,
    kind: Option<String>,
    /// the names of its model and effort
    model: Option<String>,
    effort: Option<String>,
    background: bool,
}

impl Card {
    fn part(&self, status: &str, steps: usize, output: &str, error: Option<&str>) -> Value {
        json!({ "type": "part", "part": {
            "type": "agent", "id": self.id, "chat": self.chat, "description": self.description, "prompt": self.prompt, "agentType": self.kind,
            "model": self.model, "effort": self.effort,
            "background": self.background, "status": status, "steps": steps, "output": crate::desktop::shown(output), "error": error } })
    }

    fn of(chat: Uuid, title: &str, agent: &Value) -> Card {
        Card {
            id: agent["part"].as_str().map(String::from).unwrap_or_else(|| new_id().to_string()),
            chat,
            description: title.to_string(),
            prompt: String::new(),
            kind: agent["type"].as_str().map(String::from),
            model: agent["model"].as_str().map(String::from),
            effort: agent["effort"].as_str().map(String::from),
            background: agent["background"].as_bool().unwrap_or(false),
        }
    }
}

/// Runs one of the agent tools; returns (content for the model, is_error).
pub async fn run(job: &Job, hub: &Hub, call: &ToolCall, cancel: &CancellationToken) -> (String, bool) {
    let res = match call.name.as_str() {
        START => start(job, hub, call, cancel).await,
        WAIT => wait(job, hub, call, cancel).await,
        MESSAGE => message(job, hub, call, cancel).await,
        _ => stop(job, call).await,
    };
    match res {
        Ok(text) => (text, false),
        Err(e) => (e, true),
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "\n\n[… the report was cut off here; the rest is in the agent's chat]"
    }
}

/// The tools of the computer or cloud environment the agent inherits (the SSH bridge is added
/// again for its own answer).
fn inherited(job: &Job) -> Option<crate::desktop::Session> {
    let mut s = job.desktop.clone()?;
    s.tools.retain(|t| t.feature != "bridge");
    s.bridge = Default::default();
    Some(s)
}

async fn set_agent(state: &AppState, chat: Uuid, patch: Value) {
    // (a report that went back needs no reading: the agent's chat doesn't count as unread)
    let _ = sqlx::query(
        "UPDATE chats SET agent = COALESCE(agent, '{}'::jsonb) || $2, read_at = CASE WHEN $2 @> '{\"reported\": true}'::jsonb THEN now() ELSE read_at END WHERE id = $1",
    )
    .bind(chat)
    .bind(patch)
    .execute(&state.db)
    .await;
}

/// The card of a background agent in an answer that has ended ("Runs in the background") is
/// brought up to date in the stored message, once its report went back.
async fn close_card(state: &AppState, agent: &Value, text: &str, failed: bool) {
    let (Some(message), Some(part)) = (agent["parentMessage"].as_str().and_then(|m| m.parse::<Uuid>().ok()), agent["part"].as_str()) else { return };
    let patch = json!({ "status": if failed { "error" } else { "done" }, "output": crate::desktop::shown(text) });
    let _ = sqlx::query(
        "UPDATE messages SET parts = (SELECT jsonb_agg(CASE WHEN p->>'type' = 'agent' AND p->>'id' = $2 THEN p || $3 ELSE p END ORDER BY n)
                                        FROM jsonb_array_elements(parts) WITH ORDINALITY AS e(p, n))
          WHERE id = $1 AND status <> 'streaming' AND parts @> jsonb_build_array(jsonb_build_object('type', 'agent', 'id', $2::text, 'status', 'background'))",
    )
    .bind(message)
    .bind(part)
    .bind(patch)
    .execute(&state.db)
    .await;
}

async fn start(job: &Job, hub: &Hub, call: &ToolCall, cancel: &CancellationToken) -> Result<String, String> {
    let state = &job.state;
    let cfg = &job.settings.agents;
    let prompt = call.input["prompt"].as_str().unwrap_or_default().trim();
    if prompt.is_empty() {
        return Err("The prompt is empty.".into());
    }
    let description: String = call.input["description"].as_str().unwrap_or("Agent").trim().chars().take(120).collect();
    let description = if description.is_empty() { "Agent".to_string() } else { description };
    let background = call.input["background"].as_bool().unwrap_or(false);
    let depth = job.agent.as_ref().map_or(0, |a| a.depth);
    if !may_start(job) {
        return Err("Agents can't start agents of their own here.".into());
    }
    let kind =
        match call.input["type"].as_str().map(str::trim).filter(|k| !k.is_empty()) {
            None => None,
            Some(k) => Some(cfg.find(k).ok_or_else(|| {
                format!("There is no agent type \"{k}\" (types: {}).", cfg.types.iter().map(|t| t.name.trim()).collect::<Vec<_>>().join(", "))
            })?),
        };
    let limit = i64::from(cfg.max_running.clamp(1, 50));
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM chats c WHERE c.user_id = $1 AND c.parent_chat_id IS NOT NULL AND c.deleted_at IS NULL
            AND EXISTS (SELECT 1 FROM messages m WHERE m.chat_id = c.id AND m.status = 'streaming')",
    )
    .bind(job.user.id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    if running >= limit {
        return Err(format!(
            "{running} agents of the user are working already (the limit is {limit}): wait for one to finish (wait_agents) before starting another."
        ));
    }
    // the model the call names; else the type's, when the person may use it; else the one that starts the agent
    let (named, effort) = chosen(job, &call.input, false).await?;
    // (a level chosen for this answer's model isn't meant for another one the call names)
    let effort = effort.or_else(|| job.effort.clone().filter(|_| named.as_ref().is_none_or(|m| m.id == job.model.id)));
    let model = match (named, kind.and_then(|k| k.model_id)) {
        (Some(m), _) => m,
        (None, Some(id)) => crate::catalog::for_user(state, &job.user, id).await.unwrap_or_else(|_| job.model.clone()),
        (None, None) => job.model.clone(),
    };
    let effort = effort.filter(|_| model.takes_effort());
    let shown_effort = effort.clone().or_else(|| model.param_str("effort").filter(|_| model.takes_effort()));
    let id = new_id();
    let cloud = job.desktop.as_ref().and_then(|d| d.cloud.clone());
    let mut agent = json!({
        "description": description, "type": kind.map(|k| k.name.trim()), "background": background, "reported": false,
        "depth": depth + 1, "parentMessage": job.assistant_msg, "model": model.display_name, "effort": shown_effort,
    });
    let mut where_note = String::new();
    if call.input["worktree"].as_bool().unwrap_or(false) {
        let Some(target) = &cloud else {
            return Err("A worktree needs a cloud environment: this answer has none.".into());
        };
        // (the end of the id: ids made close together start alike)
        let hex = id.simple().to_string();
        let name = &hex[hex.len() - 8..];
        let rel = target.workspace.add_worktree(name).await.map_err(|e| format!("The worktree couldn't be made: {e}"))?;
        where_note = format!(
            " It works in the git worktree {rel} on the branch agent/{name}: when it is done, look at the branch (git log, git diff), merge it \
             (git merge agent/{name}) and remove the worktree (git worktree remove {rel})."
        );
        agent["worktree"] = json!(rel);
        agent["branch"] = json!(format!("agent/{name}"));
        // where to find it when the chat is deleted
        agent["env"] = json!(target.env_id());
        agent["root"] = json!(target.workspace.root);
    }
    let card = Card {
        id: new_id().to_string(),
        chat: id,
        description: description.clone(),
        prompt: prompt.chars().take(4000).collect(),
        kind: kind.map(|k| k.name.trim().to_string()),
        model: Some(model.display_name.clone()),
        effort: shown_effort,
        background,
    };
    agent["part"] = json!(card.id);
    let mut settings = json!({ "webSearch": job.web, "knowledge": job.knowledge, "mcp": job.mcp, "cloud": cloud.is_some() });
    if let Some(c) = &cloud {
        settings["cloudEnv"] = json!(c.env_id().to_string());
    }
    if let Some(e) = &effort {
        settings["effort"] = json!(e);
    }
    sqlx::query("INSERT INTO chats (id, user_id, title, model_id, settings, project_id, parent_chat_id, agent) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
        .bind(id)
        .bind(job.user.id)
        .bind(&description)
        .bind(model.id)
        .bind(settings)
        .bind(job.project.as_ref().map(|p| p.id))
        .bind(job.chat_id)
        .bind(&agent)
        .execute(&state.db)
        .await
        .map_err(|e| format!("The agent's chat couldn't be made: {e}"))?;
    crate::audit::log(
        state,
        Some(&job.user),
        Some(&job.client),
        "agent.started",
        Some(("chat", id.to_string())),
        json!({ "parentChat": job.chat_id, "description": description, "type": agent["type"], "model": model.model, "effort": effort, "background": background, "worktree": agent["worktree"] }),
    )
    .await;
    let chat = chats::load_chat(state, id).await.map_err(|e| e.to_string())?;
    let sent = chats::send_unattended_with(state, job.user.clone(), job.client.clone(), &chat, None, prompt, "agent", None, inherited(job)).await;
    let answer = match sent {
        Ok(Some(answer)) => answer,
        Ok(None) => return Err("The agent couldn't be started.".into()),
        Err(e) => {
            let _ = sqlx::query("UPDATE chats SET deleted_at = now() WHERE id = $1").bind(id).execute(&state.db).await;
            return Err(format!("The agent couldn't be started: {e}"));
        }
    };
    if background {
        hub.publish(card.part("background", 0, "", None));
        return Ok(format!(
            "Agent {id} ({description}) works in the background.{where_note} Its report comes with wait_agents; if your answer has ended by then, \
             it is sent to this chat as a message when the agent is done."
        ));
    }
    let report = follow(job, hub, cancel, &card, answer).await?;
    Ok(format!("Agent {id} ({description}) is done.{where_note} Its report:\n\n{report}"))
}

/// While an answer only waits for its agents, its place among the answers the server writes at
/// once is free (for them, not least): taken back when the wait ends.
struct Waiting<'a> {
    state: &'a AppState,
    hub: &'a Hub,
}

impl<'a> Waiting<'a> {
    fn new(state: &'a AppState, hub: &'a Hub) -> Self {
        if hub.wait_begin() {
            state.gate.leave();
        }
        Waiting { state, hub }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.hub.wait_end() {
            self.state.gate.rejoin();
        }
    }
}

/// Waits for an agent's answer and returns its report; stops the agent with the answer that
/// waits for it.
async fn follow(job: &Job, hub: &Hub, cancel: &CancellationToken, card: &Card, answer: Uuid) -> Result<String, String> {
    let state = &job.state;
    let _waiting = Waiting::new(state, hub);
    hub.publish(card.part("running", 0, "", None));
    let mut steps = 0;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                if let Some(live) = state.live.get(&answer) {
                    live.cancel.cancel();
                }
                set_agent(state, card.chat, json!({ "reported": true })).await;
                hub.publish(card.part("stopped", steps, "", None));
                return Err(STOPPED.into());
            }
            _ = tokio::time::sleep(Duration::from_millis(700)) => {}
        }
        // what it did so far: the parts of its answer
        let now = state.live.get(&answer).map(|live| live.hub.snapshot().1.iter().filter(|p| p["type"] != "reasoning").count());
        match now {
            Some(n) if n != steps => {
                steps = n;
                hub.publish(card.part("running", steps, "", None));
            }
            Some(_) => {}
            None => break,
        }
    }
    set_agent(state, card.chat, json!({ "reported": true })).await;
    let m = chats::load_message(state, answer).await.map_err(|e| e.to_string())?;
    let (text, failed) = report(&m);
    hub.publish(card.part(if failed { "error" } else { "done" }, steps, &text, failed.then_some("The agent didn't finish.")));
    if failed { Err(text) } else { Ok(text) }
}

/// What an agent's answer says to the chat that started it; `true` when it didn't finish.
fn report(m: &MessageRow) -> (String, bool) {
    let said = clip(m.content.trim(), MAX_REPORT_CHARS);
    match m.status.as_str() {
        "complete" if said.is_empty() => ("The agent ended without a report (see its chat).".into(), true),
        "complete" => (said, false),
        "streaming" => ("The agent is still working.".into(), true),
        status => {
            let why = if status == "stopped" { "it was stopped".to_string() } else { m.error.clone().unwrap_or_else(|| "it failed".into()) };
            (format!("The agent didn't finish: {why}.{}", if said.is_empty() { String::new() } else { format!(" What it wrote so far:\n\n{said}") }), true)
        }
    }
}

type Child = (Uuid, String, Option<Uuid>, Value, bool);

/// The agents of a chat: id, title, last message, what they are, and whether they work now.
async fn children(state: &AppState, parent: Uuid, ids: Option<&[Uuid]>) -> Result<Vec<Child>, String> {
    sqlx::query_as(
        "SELECT c.id, c.title, c.leaf_id, COALESCE(c.agent, '{}'::jsonb), EXISTS (SELECT 1 FROM messages m WHERE m.chat_id = c.id AND m.status = 'streaming')
           FROM chats c
          WHERE c.parent_chat_id = $1 AND c.deleted_at IS NULL
            AND CASE WHEN $2::uuid[] IS NULL THEN c.agent->>'reported' IS DISTINCT FROM 'true' ELSE c.id = ANY($2) END
          ORDER BY c.created_at, c.id",
    )
    .bind(parent)
    .bind(ids)
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())
}

async fn wait(job: &Job, hub: &Hub, call: &ToolCall, cancel: &CancellationToken) -> Result<String, String> {
    let state = &job.state;
    let ids: Option<Vec<Uuid>> = match call.input["ids"].as_array().filter(|a| !a.is_empty()) {
        Some(a) => {
            Some(a.iter().map(|v| v.as_str().and_then(|s| s.trim().parse().ok()).ok_or(format!("{v} is not an agent's id."))).collect::<Result<_, _>>()?)
        }
        None => None,
    };
    let secs = call.input["timeoutSecs"].as_u64().unwrap_or(WAIT_SECS).clamp(1, MAX_WAIT_SECS);
    let until = Instant::now() + Duration::from_secs(secs);
    let _waiting = Waiting::new(state, hub);
    let list = loop {
        let list = children(state, job.chat_id, ids.as_deref()).await?;
        if list.is_empty() {
            return Ok("There are no agents to wait for: all have reported.".into());
        }
        if !list.iter().any(|c| c.4) || Instant::now() >= until {
            break list;
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(STOPPED.into()),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    };
    let mut out = Vec::new();
    for (id, title, leaf, agent, working) in list {
        if working {
            out.push(format!("## Agent {id} ({title})\n\nStill working."));
            continue;
        }
        let Some(leaf) = leaf else { continue };
        let Ok(m) = chats::load_message(state, leaf).await else { continue };
        let (text, failed) = report(&m);
        set_agent(state, id, json!({ "reported": true })).await;
        close_card(state, &agent, &text, failed).await;
        hub.publish(Card::of(id, &title, &agent).part(if failed { "error" } else { "done" }, 0, &text, failed.then_some("The agent didn't finish.")));
        out.push(format!("## Agent {id} ({title})\n\n{text}"));
    }
    Ok(out.join("\n\n"))
}

/// An agent of this chat, by the id the model gave.
async fn own(job: &Job, call: &ToolCall) -> Result<ChatRow, String> {
    let id: Uuid = call.input["id"].as_str().unwrap_or_default().trim().parse().map_err(|_| "That is not an agent's id.".to_string())?;
    match chats::load_chat(&job.state, id).await {
        Ok(c) if c.parent_chat_id == Some(job.chat_id) && c.user_id == job.user.id && c.deleted_at.is_none() => Ok(c),
        _ => Err(format!("There is no agent {id} of this chat.")),
    }
}

async fn working(state: &AppState, chat: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM messages WHERE chat_id = $1 AND status = 'streaming'").bind(chat).fetch_all(&state.db).await.unwrap_or_default()
}

async fn message(job: &Job, hub: &Hub, call: &ToolCall, cancel: &CancellationToken) -> Result<String, String> {
    let state = &job.state;
    let chat = own(job, call).await?;
    let text = call.input["message"].as_str().unwrap_or_default().trim();
    if text.is_empty() {
        return Err("The message is empty.".into());
    }
    if !working(state, chat.id).await.is_empty() {
        return Err("The agent is still working: wait for it (wait_agents) or stop it (stop_agent) first.".into());
    }
    let background = call.input["background"].as_bool().unwrap_or(false);
    let mut agent = chat.agent.clone().unwrap_or_else(|| json!({}));
    agent["background"] = json!(background);
    let mut card = Card::of(chat.id, &chat.title, &agent);
    card.id = new_id().to_string();
    card.prompt = text.chars().take(4000).collect();
    set_agent(state, chat.id, json!({ "background": background, "reported": false, "part": card.id, "parentMessage": job.assistant_msg })).await;
    let sent = chats::send_unattended_with(state, job.user.clone(), job.client.clone(), &chat, chat.leaf_id, text, "agent", None, inherited(job)).await;
    let answer = match sent {
        Ok(Some(answer)) => answer,
        Ok(None) => return Err("The agent's chat went on meanwhile: try again.".into()),
        Err(e) => return Err(format!("The message couldn't be sent: {e}")),
    };
    if background {
        hub.publish(card.part("background", 0, "", None));
        return Ok(format!("Agent {} works on it in the background.", chat.id));
    }
    let report = follow(job, hub, cancel, &card, answer).await?;
    Ok(format!("Agent {} is done. Its report:\n\n{report}", chat.id))
}

async fn stop(job: &Job, call: &ToolCall) -> Result<String, String> {
    let chat = own(job, call).await?;
    let answers = working(&job.state, chat.id).await;
    if answers.is_empty() {
        return Ok("The agent isn't working.".into());
    }
    for a in answers {
        if let Some(live) = job.state.live.get(&a) {
            live.cancel.cancel();
        }
    }
    Ok("The agent was stopped. What it did so far is in its chat.".into())
}

/// The chat `$1` with the chats of its agents, and of theirs (`family.id`).
const FAMILY: &str = "WITH RECURSIVE family AS (SELECT id FROM chats WHERE id = $1 UNION SELECT c.id FROM chats c JOIN family f ON c.parent_chat_id = f.id)";

/// Deletes a chat (hides it, until the retention period ends) with the chats of its agents, which
/// are stopped first; their git worktrees go too, unless work in them would be lost.
pub async fn delete_chat(state: &AppState, id: Uuid) -> Result<(), sqlx::Error> {
    stop_children(state, id).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("{FAMILY} UPDATE chats SET deleted_at = now() WHERE id IN (SELECT id FROM family) AND deleted_at IS NULL")))
        .bind(id)
        .execute(&state.db)
        .await?;
    let state = state.clone();
    tokio::spawn(async move {
        // (stopped answers take a moment to end; what isn't done by then the housekeeping does)
        for _ in 0..10 {
            match remove_worktrees(&state, Some(id)).await {
                Ok(0) => break,
                Ok(_) => tokio::time::sleep(Duration::from_secs(3)).await,
                Err(e) => {
                    tracing::warn!(chat = %id, "agents: the worktrees couldn't be removed: {e}");
                    break;
                }
            }
        }
    });
    Ok(())
}

/// How long after a chat was deleted its agents' worktrees are looked at again.
const WORKTREE_DAYS: i32 = 90;

/// Removes the git worktrees and branches of agents whose chats are deleted (all, or those of one
/// chat's family). What has uncommitted or unmerged work stays and is looked at again every
/// hour, as is what is in an environment that doesn't run (none is started for this). Returns how
/// many agents were still working.
pub async fn remove_worktrees(state: &AppState, chat: Option<Uuid>) -> Result<usize, sqlx::Error> {
    // an agent's agents first: their worktrees are inside its own
    let list: Vec<(Uuid, Value, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FAMILY} SELECT c.id, c.agent, EXISTS (SELECT 1 FROM messages m WHERE m.chat_id = c.id AND m.status = 'streaming')
           FROM chats c
          WHERE c.deleted_at > now() - make_interval(days => $2) AND ($1::uuid IS NULL OR c.id IN (SELECT id FROM family))
            AND c.agent->>'worktree' IS NOT NULL AND c.agent->>'root' IS NOT NULL AND c.agent->>'worktreeRemoved' IS NULL
          ORDER BY (c.agent->>'depth')::int DESC, c.created_at"
    )))
    .bind(chat)
    .bind(WORKTREE_DAYS)
    .fetch_all(&state.db)
    .await?;
    let mut working = 0;
    for (id, agent, answering) in list {
        if answering {
            working += 1;
            continue;
        }
        let (Some(rel), Some(branch), Some(root), Some(env)) =
            (agent["worktree"].as_str(), agent["branch"].as_str(), agent["root"].as_str(), agent["env"].as_str().and_then(|e| e.parse::<Uuid>().ok()))
        else {
            continue;
        };
        // (an environment that was deleted took the worktree with it)
        if crate::cloud::load(state, env).await?.is_some() {
            let vm = crate::cloud::vm(state, env);
            if !vm.is_ready() {
                continue;
            }
            match (crate::cloud::tools::Workspace { vm, root: root.to_string() }).remove_worktree(rel, branch).await {
                Ok(None) => {}
                Ok(Some(why)) => {
                    tracing::debug!(chat = %id, "agents: the worktree {rel} was kept: {why}");
                    continue;
                }
                Err(e) => {
                    tracing::warn!(chat = %id, "agents: the worktree {rel} couldn't be removed: {e}");
                    continue;
                }
            }
        }
        sqlx::query("UPDATE chats SET agent = agent || '{\"worktreeRemoved\": true}'::jsonb WHERE id = $1").bind(id).execute(&state.db).await?;
    }
    Ok(working)
}

/// Stops the agents of a chat that are working, and theirs (the chat is deleted, or its answer was stopped).
pub async fn stop_children(state: &AppState, parent: Uuid) {
    let answers: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{FAMILY} SELECT m.id FROM messages m JOIN family f ON f.id = m.chat_id WHERE m.chat_id <> $1 AND m.status = 'streaming'"
    )))
    .bind(parent)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    for a in answers {
        if let Some(live) = state.live.get(&a) {
            live.cancel.cancel();
        }
    }
}

/// An answer of `chat_id` ended: the reports of background agents go where they are awaited.
pub fn after_answer(state: AppState, chat_id: Uuid) {
    tokio::spawn(async move {
        if let Err(e) = settle(&state, chat_id).await {
            tracing::warn!(chat = %chat_id, "agents: the reports couldn't be delivered: {e}");
        }
    });
}

async fn settle(state: &AppState, chat_id: Uuid) -> anyhow::Result<()> {
    if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let Some((parent, status)): Option<(Option<Uuid>, Option<String>)> =
        sqlx::query_as("SELECT c.parent_chat_id, (SELECT m.status FROM messages m WHERE m.id = c.leaf_id) FROM chats c WHERE c.id = $1")
            .bind(chat_id)
            .fetch_optional(&state.db)
            .await?
    else {
        return Ok(());
    };
    if status.as_deref() == Some("stopped") {
        // the person stopped the answer: its agents stop with it, and nothing wakes the chat again
        stop_children(state, chat_id).await;
        for (_, _, _, agent, _) in children(state, chat_id, None).await.map_err(anyhow::Error::msg)? {
            close_card(state, &agent, "It was stopped with the answer.", true).await;
        }
        sqlx::query("UPDATE chats SET agent = agent || '{\"reported\": true}'::jsonb, read_at = now() WHERE parent_chat_id = $1 AND agent IS NOT NULL")
            .bind(chat_id)
            .execute(&state.db)
            .await?;
        // an agent that was stopped has nothing new to read (it ends after the answer that stopped it)
        sqlx::query("UPDATE chats SET read_at = now() WHERE id = $1 AND parent_chat_id IS NOT NULL").bind(chat_id).execute(&state.db).await?;
    } else {
        // agents that finished while this answer was written and weren't waited for
        deliver(state, chat_id).await?;
    }
    if let Some(parent) = parent {
        deliver(state, parent).await?;
    }
    Ok(())
}

/// Sends the reports of the chat's background agents that are done into it, as one message
/// (which starts an answer). Not while the chat is answering: then they follow when it ends.
async fn deliver(state: &AppState, parent: Uuid) -> anyhow::Result<()> {
    let Some(chat) = sqlx::query_as::<_, ChatRow>(sqlx::AssertSqlSafe(format!("SELECT {CHAT_COLUMNS} FROM chats WHERE id = $1 AND deleted_at IS NULL")))
        .bind(parent)
        .fetch_optional(&state.db)
        .await?
    else {
        return Ok(());
    };
    let list: Vec<Child> = children(state, parent, None).await.map_err(anyhow::Error::msg)?;
    let done: Vec<&Child> = list.iter().filter(|c| !c.4 && c.2.is_some() && c.3["background"] == true).collect();
    if done.is_empty() || !working(state, parent).await.is_empty() {
        return Ok(());
    }
    let mut text = String::from("Agents you started in the background are done (Agora sent this message, not the user). Their reports:");
    let mut cards = Vec::new();
    for (id, title, leaf, agent, _) in done.iter().copied() {
        let (said, failed) = match leaf {
            Some(leaf) => chats::load_message(state, *leaf).await.map(|m| report(&m)).unwrap_or_else(|_| ("Its report couldn't be read.".into(), true)),
            None => continue,
        };
        cards.push((agent, said.clone(), failed));
        text.push_str(&format!("\n\n## Agent {id} ({title})\n\n{said}"));
    }
    let still = list.iter().filter(|c| c.4).count();
    if still > 0 {
        text.push_str(&format!("\n\n{still} more {} still working; you'll hear when they are done.", if still == 1 { "is" } else { "are" }));
    }
    let user: User = sqlx::query_as("SELECT id, email, name, role, status FROM users WHERE id = $1").bind(chat.user_id).fetch_one(&state.db).await?;
    // only if the chat didn't go on meanwhile; else the reports follow its next answer
    if chats::send_unattended(state, user, Client::default(), &chat, chat.leaf_id, &text, "agent", None).await.map_err(|e| anyhow::anyhow!("{e}"))? {
        let ids: Vec<Uuid> = done.iter().map(|c| c.0).collect();
        sqlx::query("UPDATE chats SET agent = agent || '{\"reported\": true}'::jsonb, read_at = now() WHERE id = ANY($1)").bind(ids).execute(&state.db).await?;
        for (agent, said, failed) in cards {
            close_card(state, agent, &said, failed).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(n: u128, name: &str, kind: &str, price: f64) -> ModelRow {
        ModelRow {
            id: Uuid::from_u128(n),
            provider_id: Uuid::nil(),
            model: format!("m{n}"),
            display_name: name.into(),
            description: None,
            enabled: true,
            input_price: price,
            output_price: price * 5.0,
            cache_read_price: 0.0,
            cache_write_price: 0.0,
            search_price: 0.0,
            context_window: None,
            max_output_tokens: None,
            capabilities: json!({ "reasoning": kind != "openai" }),
            params: json!({}),
            access: "all".into(),
            position: 0,
            provider_kind: kind.into(),
            provider_name: "P".into(),
            provider_enabled: true,
            shared: false,
            provider_online: true,
            withdrawn: false,
        }
    }

    #[test]
    fn models_to_choose_from() {
        let mut no_tools = model(9, "Plain", "openai", 0.0);
        no_tools.capabilities = json!({ "tools": false });
        let all = vec![
            model(1, "Big", "anthropic", 4.0),
            model(2, "Twin", "openai", 0.0),
            model(3, "Twin", "openai", 0.0),
            model(4, "Code", "claude_code", 0.0),
            no_tools,
        ];
        let names = |inside| named(all.clone(), Uuid::from_u128(1), inside).into_iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(names(false), ["Big", "Twin (P, m2)", "Twin (P, m3)", "Code"]);
        assert_eq!(names(true), ["Big", "Twin (P, m2)", "Twin (P, m3)"]);
        // the answer's own model is among them however long the list is
        let many: Vec<_> = (1..=50).map(|n| model(n, &format!("M{n}"), "openai", 0.0)).collect();
        let list = named(many, Uuid::from_u128(45), false);
        assert_eq!(list.len(), MAX_MODELS);
        assert!(list.iter().any(|c| c.0 == "M45"));
    }

    #[test]
    fn parameters_follow_the_models() {
        let props = |all: Vec<ModelRow>| {
            let mut p = json!({});
            choice_properties(&mut p, &named(all, Uuid::from_u128(1), false), Uuid::from_u128(1));
            p
        };
        let p = props(vec![model(1, "Big", "anthropic", 4.0), model(2, "Small", "openai", 0.1)]);
        assert_eq!(p["model"]["enum"], json!(["Big", "Small"]));
        assert!(p["model"]["description"].as_str().unwrap().contains("\"Big\" (yours, $4 in / $20 out per million tokens, takes effort)"));
        assert_eq!(p["effort"]["enum"], json!(EFFORTS));
        // one model: nothing to choose but its effort; none that takes effort: not even that
        assert!(props(vec![model(1, "Big", "anthropic", 4.0)]).get("model").is_none());
        assert_eq!(props(vec![model(1, "Local", "openai", 0.0)]), json!({}));
        assert_eq!(props(vec![]), json!({}));
    }
}
