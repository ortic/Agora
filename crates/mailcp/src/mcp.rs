//! Minimal MCP server core: JSON-RPC 2.0 framing, dispatch, and the
//! tool/prompt/resource registries. Transport-agnostic: a transport feeds
//! incoming messages to [`Server::handle`] and writes what it returns.

use crate::app::App;
use anyhow::Result;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

pub const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Result of a tool call: text for the model, optional structured JSON.
pub struct ToolOutput {
    pub text: String,
    pub structured: Option<Value>,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn text(t: impl Into<String>) -> Self {
        ToolOutput {
            text: t.into(),
            structured: None,
            is_error: false,
        }
    }
    pub fn with_json(t: impl Into<String>, v: Value) -> Self {
        ToolOutput {
            text: t.into(),
            structured: Some(v),
            is_error: false,
        }
    }
    pub fn error(t: impl Into<String>) -> Self {
        ToolOutput {
            text: t.into(),
            structured: None,
            is_error: true,
        }
    }
}

pub type Handler = fn(Arc<App>, Value) -> BoxFuture<'static, Result<ToolOutput>>;

pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    /// (read_only, destructive, idempotent, open_world)
    pub hints: (bool, bool, bool, bool),
    pub handler: Handler,
}

pub struct PromptArg {
    pub name: &'static str,
    pub description: &'static str,
    pub required: bool,
}

pub struct Prompt {
    pub name: &'static str,
    pub description: &'static str,
    pub args: Vec<PromptArg>,
    pub render: fn(&App, &HashMap<String, String>) -> Result<String>,
}

pub type ResourceReader =
    fn(Arc<App>, String) -> BoxFuture<'static, Result<Option<(String, String)>>>;

pub struct Resources {
    /// (uri, name, description) of fixed resources.
    pub fixed: Vec<(String, String, String)>,
    /// (uriTemplate, name, description).
    pub templates: Vec<(&'static str, &'static str, &'static str)>,
    /// Returns (mimeType, text) or None if the URI is unknown.
    pub read: ResourceReader,
}

pub struct Server {
    pub app: Arc<App>,
    pub tools: Vec<Tool>,
    pub prompts: Vec<Prompt>,
    pub resources: Resources,
    pub instructions: String,
    running: Mutex<HashMap<String, AbortHandle>>,
}

fn rpc_error(id: &Value, code: i64, msg: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg.into()}})
}

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

impl Server {
    pub fn new(
        app: Arc<App>,
        tools: Vec<Tool>,
        prompts: Vec<Prompt>,
        resources: Resources,
        instructions: String,
    ) -> Self {
        Server {
            app,
            tools,
            prompts,
            resources,
            instructions,
            running: Mutex::new(HashMap::new()),
        }
    }

    fn tool_list(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                let (ro, destructive, idem, open) = t.hints;
                let mut v = json!({
                    "name": t.name,
                    "title": t.title,
                    "description": t.description,
                    "inputSchema": t.input_schema,
                    "annotations": {
                        "title": t.title,
                        "readOnlyHint": ro,
                        "destructiveHint": destructive,
                        "idempotentHint": idem,
                        "openWorldHint": open,
                    }
                });
                if let Some(o) = &t.output_schema {
                    v["outputSchema"] = o.clone();
                }
                v
            })
            .collect();
        json!({ "tools": tools })
    }

    async fn call_tool(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((-32602, "missing tool name".to_string()))?;
        let tool = self
            .tools
            .iter()
            .find(|t| t.name == name)
            .ok_or((-32602, format!("unknown tool '{name}'")))?;
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let started = std::time::Instant::now();
        let out = match (tool.handler)(self.app.clone(), args).await {
            Ok(o) => o,
            Err(e) => ToolOutput::error(format!("{name} failed: {e:#}")),
        };
        tracing::info!(
            tool = name,
            ms = started.elapsed().as_millis() as u64,
            error = out.is_error,
            "tool call"
        );
        let mut result = json!({
            "content": [{"type": "text", "text": out.text}],
            "isError": out.is_error,
        });
        if let Some(s) = out.structured {
            result["structuredContent"] = s;
        }
        Ok(result)
    }

    fn get_prompt(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((-32602, "missing prompt name".to_string()))?;
        let p = self
            .prompts
            .iter()
            .find(|p| p.name == name)
            .ok_or((-32602, format!("unknown prompt '{name}'")))?;
        let args: HashMap<String, String> = params
            .get("arguments")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        for a in &p.args {
            if a.required && !args.contains_key(a.name) {
                return Err((
                    -32602,
                    format!("prompt '{name}' needs argument '{}'", a.name),
                ));
            }
        }
        let text = (p.render)(&self.app, &args).map_err(|e| (-32602, e.to_string()))?;
        Ok(json!({
            "description": p.description,
            "messages": [{"role": "user", "content": {"type": "text", "text": text}}]
        }))
    }

    /// Handle one decoded JSON-RPC message; returns the response, if any.
    /// `scope` keeps request ids of different clients (HTTP sessions) apart
    /// for cancellation.
    pub async fn handle(self: &Arc<Self>, msg: Value, scope: &str) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = id else {
            // Notification.
            if method == "notifications/cancelled"
                && let Some(rid) = params.get("requestId")
                && let Some(h) = self
                    .running
                    .lock()
                    .unwrap()
                    .remove(&format!("{scope}/{rid}"))
            {
                h.abort();
            }
            return None;
        };
        msg.get("method")?;
        let result: Result<Value, (i64, String)> = match method.as_str() {
            "initialize" => {
                let requested = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = if SUPPORTED_PROTOCOLS.contains(&requested) {
                    requested
                } else {
                    SUPPORTED_PROTOCOLS[0]
                };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "prompts": {"listChanged": false},
                        "resources": {"listChanged": false, "subscribe": false},
                        "logging": {},
                    },
                    "serverInfo": {"name": "rust-mailcp", "title": "Mail (IMAP/SMTP)", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": self.instructions,
                }))
            }
            "ping" => Ok(json!({})),
            "logging/setLevel" => Ok(json!({})),
            "tools/list" => Ok(self.tool_list()),
            "tools/call" => self.call_tool(&params).await,
            "prompts/list" => Ok(json!({"prompts": self.prompts.iter().map(|p| json!({
                "name": p.name,
                "description": p.description,
                "arguments": p.args.iter().map(|a| json!({"name": a.name, "description": a.description, "required": a.required})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>()})),
            "prompts/get" => self.get_prompt(&params),
            "resources/list" => Ok(
                json!({"resources": self.resources.fixed.iter().map(|(uri, name, desc)| json!({
                "uri": uri, "name": name, "description": desc, "mimeType": "application/json"
            })).collect::<Vec<_>>()}),
            ),
            "resources/templates/list" => Ok(
                json!({"resourceTemplates": self.resources.templates.iter().map(|(t, n, d)| json!({
                "uriTemplate": t, "name": n, "description": d, "mimeType": "application/json"
            })).collect::<Vec<_>>()}),
            ),
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match (self.resources.read)(self.app.clone(), uri.clone()).await {
                    Ok(Some((mime, text))) => {
                        Ok(json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}))
                    }
                    Ok(None) => Err((-32002, format!("resource not found: {uri}"))),
                    Err(e) => Err((-32603, format!("{e:#}"))),
                }
            }
            other => Err((-32601, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(v) => rpc_ok(&id, v),
            Err((code, m)) => rpc_error(&id, code, m),
        })
    }

    /// Handle one message in its own task, registered so that
    /// `notifications/cancelled` (or dropping the returned future) aborts it.
    pub async fn tracked(self: &Arc<Self>, msg: Value, scope: String) -> Option<Value> {
        let key = msg.get("id").map(|i| format!("{scope}/{i}"));
        let this = self.clone();
        let sc = scope.clone();
        let task = tokio::spawn(async move { this.handle(msg, &sc).await });
        struct Guard<'a> {
            server: &'a Server,
            key: Option<String>,
            abort: AbortHandle,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                // Runs on completion and when the caller gives up (client gone).
                self.abort.abort();
                if let Some(k) = &self.key {
                    self.server.running.lock().unwrap().remove(k);
                }
            }
        }
        if let Some(k) = &key {
            self.running
                .lock()
                .unwrap()
                .insert(k.clone(), task.abort_handle());
        }
        let _guard = Guard {
            server: self,
            key: key.clone(),
            abort: task.abort_handle(),
        };
        match task.await {
            Ok(r) => r,
            Err(e) => {
                if e.is_cancelled() {
                    tracing::debug!("request {} cancelled", key.unwrap_or_default());
                }
                None
            }
        }
    }

    /// Spawn handling of one message; the response goes to `out`.
    pub fn spawn(self: &Arc<Self>, msg: Value, out: mpsc::UnboundedSender<Value>) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Some(resp) = this.tracked(msg, String::new()).await {
                let _ = out.send(resp);
            }
        });
    }

    /// Message for a malformed body.
    pub fn parse_error(e: impl std::fmt::Display) -> Value {
        rpc_error(&Value::Null, -32700, format!("parse error: {e}"))
    }
}

/// Serve over stdin/stdout, one JSON message per line.
pub async fn serve_stdio(server: Arc<Server>) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(v) = rx.recv().await {
            let mut line = serde_json::to_vec(&v).unwrap_or_default();
            line.push(b'\n');
            if stdout.write_all(&line).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                for m in batch {
                    server.spawn(m, tx.clone());
                }
            }
            Ok(m) => server.spawn(m, tx.clone()),
            Err(e) => {
                let _ = tx.send(Server::parse_error(e));
            }
        }
    }
    drop(tx);
    // Let in-flight requests finish (bounded) once the client closes stdin.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(60), writer).await;
    Ok(())
}
