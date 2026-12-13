//! OpenAI-compatible chat completions (`POST {base}/chat/completions`), streaming. Works with
//! OpenAI and with servers that copy its API: Ollama (`http://ollama:11434/v1`), vLLM, llama.cpp,
//! LM Studio, LocalAI, LiteLLM, OpenRouter, Azure-style gateways, …

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::sse::Reader;
use super::{Block, Discovered, Endpoint, Event, LlmError, Msg, Outcome, Request, Role, Stop, ThinkSplitter, ToolCall, Usage};

fn text_of(blocks: &[Block]) -> String {
    blocks.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n\n")
}

/// DeepSeek's thinking mode wants the reasoning before tool calls back within the turn (it
/// rejects the request without it); other servers get no field they may not know.
fn wants_reasoning_back(model: &str) -> bool {
    model.to_ascii_lowercase().contains("deepseek")
}

pub fn messages_json(system: Option<&str>, msgs: &[Msg], reasoning_back: bool) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(s) = system.filter(|s| !s.trim().is_empty()) {
        out.push(json!({ "role": "system", "content": s }));
    }
    for m in msgs {
        match m {
            Msg::AnthropicRaw { fallback_text, .. } => out.push(json!({ "role": "assistant", "content": fallback_text })),
            Msg::Plain { role: Role::Assistant, content } => {
                let calls: Vec<Value> = content
                    .iter()
                    .filter_map(|b| match b {
                        Block::ToolUse { id, name, input } => {
                            Some(json!({ "id": id, "type": "function", "function": { "name": name, "arguments": input.to_string() } }))
                        }
                        _ => None,
                    })
                    .collect();
                let mut msg = json!({ "role": "assistant", "content": text_of(content) });
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                if reasoning_back {
                    let r: String = content.iter().filter_map(|b| if let Block::Reasoning(r) = b { Some(r.as_str()) } else { None }).collect();
                    if !r.is_empty() {
                        msg["reasoning_content"] = json!(r);
                    }
                }
                out.push(msg);
            }
            Msg::Plain { role: Role::User, content } => {
                // tool results are messages of their own
                // (the files a tool returned can't be in a tool message: they follow as the user's)
                let mut returned: Vec<Block> = Vec::new();
                for b in content {
                    if let Block::ToolResult { id, content, media, .. } = b {
                        out.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                        returned.extend(media.iter().map(|m| m.block()));
                    }
                }
                let images: Vec<&Block> = content.iter().chain(returned.iter()).filter(|b| matches!(b, Block::Image { .. } | Block::Document { .. })).collect();
                let mut text = text_of(content);
                if !returned.is_empty() && text.is_empty() {
                    text = "[The files the tool calls above returned.]".into();
                }
                if images.is_empty() {
                    if !text.is_empty() {
                        out.push(json!({ "role": "user", "content": text }));
                    }
                } else {
                    let mut parts: Vec<Value> = images
                        .iter()
                        .filter_map(|b| match b {
                            Block::Image { media_type, data } => {
                                Some(json!({ "type": "image_url", "image_url": { "url": format!("data:{media_type};base64,{data}") } }))
                            }
                            Block::Document { media_type, data, name } => {
                                Some(json!({ "type": "file", "file": { "filename": name, "file_data": format!("data:{media_type};base64,{data}") } }))
                            }
                            _ => None,
                        })
                        .collect();
                    if !text.is_empty() {
                        parts.push(json!({ "type": "text", "text": text }));
                    }
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
        }
    }
    out
}

pub fn body(req: &Request) -> Value {
    let mut body = json!({
        "model": req.model,
        "messages": messages_json(req.system.as_deref(), &req.messages, wants_reasoning_back(&req.model)),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(n) = req.max_tokens {
        body["max_tokens"] = json!(n);
    }
    if let Some(e) = req.effort.as_deref().filter(|e| !e.is_empty()) {
        body["reasoning_effort"] = json!(e);
    }
    if !req.tools.is_empty() {
        body["tools"] = json!(
            req.tools
                .iter()
                .map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.schema } }))
                .collect::<Vec<_>>()
        );
    }
    if let Some(Value::Object(extra)) = &req.extra_body {
        for (k, v) in extra {
            body[k] = v.clone();
        }
    }
    body
}

fn request(http: &reqwest::Client, ep: &Endpoint, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let base = ep.base_url.trim_end_matches('/');
    let mut r = http.request(method, format!("{base}{path}"));
    if let Some(k) = ep.api_key.as_deref().filter(|k| !k.is_empty()) {
        r = r.bearer_auth(k);
    }
    for (k, v) in &ep.headers {
        r = r.header(k, v);
    }
    r
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

pub async fn stream(
    http: &reqwest::Client,
    ep: &Endpoint,
    req: &Request,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(Event) + Send),
) -> Result<Outcome, LlmError> {
    let body = serde_json::to_vec(&body(req)).map_err(|e| LlmError::Http(e.to_string()))?;
    let resp = super::send(
        || request(http, ep, reqwest::Method::POST, "/chat/completions").header("content-type", "application/json").body(body.clone()),
        cancel,
        ep.timeout_secs,
    )
    .await?;
    let mut reader = Reader::new(resp, ep.timeout_secs);
    let mut splitter = ThinkSplitter::default();
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls: BTreeMap<u64, PartialCall> = BTreeMap::new();
    let mut usage = Usage::default();
    let mut finish: Option<String> = None;
    let mut model = req.model.clone();
    let mut done = false;
    while let Some(ev) = reader.next(cancel).await? {
        let data = ev.data.trim();
        if data == "[DONE]" {
            done = true;
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            let msg = e["message"].as_str().or(e.as_str()).unwrap_or("the model service reported an error").to_string();
            return Err(LlmError::Status { status: 500, message: msg });
        }
        if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
            model = m.to_string();
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            let prompt = u["prompt_tokens"].as_i64().unwrap_or(0);
            // DeepSeek reports its cache as `prompt_cache_hit_tokens`
            let cached = u["prompt_tokens_details"]["cached_tokens"].as_i64().or(u["prompt_cache_hit_tokens"].as_i64()).unwrap_or(0);
            usage.input = (prompt - cached).max(0);
            usage.cache_read = cached;
            usage.output = u["completion_tokens"].as_i64().unwrap_or(0);
        }
        let Some(choice) = v["choices"].get(0) else { continue };
        let d = &choice["delta"];
        // reasoning as a separate field (DeepSeek, vLLM, Ollama, OpenRouter use one of these names)
        for f in ["reasoning_content", "reasoning"] {
            if let Some(r) = d[f].as_str().filter(|r| !r.is_empty()) {
                reasoning.push_str(r);
                on_event(Event::Reasoning(r.to_string()));
            }
        }
        if let Some(c) = d["content"].as_str().filter(|c| !c.is_empty()) {
            let (t, r) = splitter.push(c);
            if !r.is_empty() {
                on_event(Event::Reasoning(r));
            }
            if !t.is_empty() {
                text.push_str(&t);
                on_event(Event::Text(t));
            }
        }
        for tc in d["tool_calls"].as_array().into_iter().flatten() {
            let idx = tc["index"].as_u64().unwrap_or(calls.len() as u64);
            let entry = calls.entry(idx).or_default();
            if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                entry.id = id.to_string();
            }
            if let Some(n) = tc["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                if entry.name.is_empty() {
                    on_event(Event::ToolStart { id: entry.id.clone(), name: n.to_string() });
                }
                entry.name.push_str(n);
            }
            if let Some(a) = tc["function"]["arguments"].as_str() {
                entry.args.push_str(a);
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            finish = Some(f.to_string());
        }
    }
    let (t, r) = splitter.finish();
    if !r.is_empty() {
        on_event(Event::Reasoning(r));
    }
    if !t.is_empty() {
        text.push_str(&t);
        on_event(Event::Text(t));
    }
    if finish.is_none() && !done {
        return Err(LlmError::Http("the model's answer broke off".into()));
    }
    // reasoning whose opening tag was part of the prompt template: `…</think>answer`
    if let Some(end) = text.find("</think>")
        && !text[..end].contains("<think>")
    {
        text = text[end + "</think>".len()..].trim_start().to_string();
    }
    let tool_calls: Vec<ToolCall> = calls
        .into_values()
        .filter(|c| !c.name.is_empty())
        .enumerate()
        .map(|(i, c)| ToolCall {
            id: if c.id.is_empty() { format!("call_{i}") } else { c.id },
            name: c.name,
            input: serde_json::from_str(if c.args.trim().is_empty() { "{}" } else { &c.args }).unwrap_or(Value::Null),
        })
        .collect();
    let stop = match finish.as_deref() {
        _ if !tool_calls.is_empty() => Stop::ToolUse,
        Some("stop") | None => Stop::End,
        Some("length") => Stop::MaxTokens,
        Some("content_filter") => Stop::Refusal,
        Some("tool_calls") => Stop::End,
        Some(other) => Stop::Other(other.to_string()),
    };
    Ok(Outcome { text, tool_calls, stop, usage, model, reasoning, raw_content: None })
}

pub async fn list_models(http: &reqwest::Client, ep: &Endpoint) -> Result<Vec<Discovered>, LlmError> {
    let resp = super::send(|| request(http, ep, reqwest::Method::GET, "/models"), &CancellationToken::new(), ep.timeout_secs).await?;
    let v: Value = resp.json().await.map_err(|e| LlmError::Http(e.to_string()))?;
    let mut out: Vec<Discovered> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            Some(Discovered {
                display_name: m["name"].as_str().unwrap_or(&id).to_string(),
                model: id,
                context_window: m["context_length"].as_i64().or(m["max_model_len"].as_i64()),
                max_output_tokens: None,
            })
        })
        .collect();
    out.sort_by(|a, b| a.model.cmp(&b.model));
    Ok(out)
}

/// What a speech-to-text service heard.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    pub text: String,
    /// length of the audio, when the service says it
    pub seconds: Option<f64>,
    /// tokens, for services that count them
    pub usage: Usage,
}

/// Speech to text (`POST {base}/audio/transcriptions`): OpenAI, and servers that copy it
/// (Speaches / faster-whisper, LocalAI, vLLM, Groq, …).
pub async fn transcribe(
    http: &reqwest::Client,
    ep: &Endpoint,
    model: &str,
    audio: bytes::Bytes,
    media_type: &str,
    file_name: &str,
    language: Option<&str>,
) -> Result<Transcript, LlmError> {
    reqwest::multipart::Part::bytes(Vec::new()).mime_str(media_type).map_err(|_| LlmError::Http("the recording's type isn't valid".into()))?;
    let resp = super::send(
        || {
            let len = audio.len() as u64;
            let file = reqwest::multipart::Part::stream_with_length(audio.clone(), len).file_name(file_name.to_string()).mime_str(media_type).expect("checked");
            let mut form = reqwest::multipart::Form::new().part("file", file).text("model", model.to_string()).text("response_format", "json");
            if let Some(l) = language {
                form = form.text("language", l.to_string());
            }
            request(http, ep, reqwest::Method::POST, "/audio/transcriptions").multipart(form)
        },
        &CancellationToken::new(),
        ep.timeout_secs,
    )
    .await?;
    let v: Value = resp.json().await.map_err(|e| LlmError::Http(format!("the speech service's answer can't be read: {e}")))?;
    let Some(text) = v["text"].as_str() else {
        return Err(LlmError::Http("the speech service's answer has no text".into()));
    };
    let u = &v["usage"];
    Ok(Transcript {
        text: text.trim().to_string(),
        seconds: u["seconds"].as_f64().or(v["duration"].as_f64()),
        usage: Usage { input: u["input_tokens"].as_i64().unwrap_or(0), output: u["output_tokens"].as_i64().unwrap_or(0), ..Default::default() },
    })
}

/// Text to speech (`POST {base}/audio/speech`), as MP3. The answer's body is the audio.
pub async fn speak(http: &reqwest::Client, ep: &Endpoint, model: &str, voice: &str, text: &str) -> Result<reqwest::Response, LlmError> {
    let body =
        serde_json::to_vec(&json!({ "model": model, "voice": voice, "input": text, "response_format": "mp3" })).map_err(|e| LlmError::Http(e.to_string()))?;
    super::send(
        || request(http, ep, reqwest::Method::POST, "/audio/speech").header("content-type", "application/json").body(body.clone()),
        &CancellationToken::new(),
        ep.timeout_secs,
    )
    .await
}

/// A picture, sound or video a model made.
#[derive(Debug, Clone, Default)]
pub struct Generated {
    pub data: Vec<u8>,
    pub media_type: String,
    /// the prompt as the model rewrote it (DALL·E 3)
    pub revised_prompt: Option<String>,
    /// tokens, for models that count them (gpt-image)
    pub usage: Usage,
    /// how long a video is, as its service says
    pub seconds: Option<f64>,
}

/// The type of a picture, sound or video, from its first bytes.
pub fn sniff(data: &[u8]) -> Option<&'static str> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "audio/wav",
        [b'I', b'D', b'3', ..] | [0xFF, 0xFB | 0xFA | 0xF3 | 0xF2 | 0xE3 | 0xE2, ..] => "audio/mpeg",
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        [b'f', b'L', b'a', b'C', ..] => "audio/flac",
        [0xFF, 0xF1 | 0xF9, ..] => "audio/aac",
        [_, _, _, _, b'f', b't', b'y', b'p', b'q', b't', ..] => "video/quicktime",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "video/mp4",
        [0x1A, 0x45, 0xDF, 0xA3, ..] => "video/webm",
        _ => return None,
    })
}

/// Text to picture (`POST {base}/images/generations`): OpenAI's gpt-image and DALL·E, and
/// servers that copy the endpoint (LiteLLM, OpenRouter, LocalAI, …). The picture comes back
/// as base64 or as a URL it is downloaded from.
pub async fn generate_image(
    http: &reqwest::Client,
    ep: &Endpoint,
    model: &str,
    prompt: &str,
    size: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Generated, LlmError> {
    let mut body = json!({ "model": model, "prompt": prompt, "n": 1 });
    if let Some(s) = size.filter(|s| !s.trim().is_empty()) {
        body["size"] = json!(s.trim());
    }
    let body = serde_json::to_vec(&body).map_err(|e| LlmError::Http(e.to_string()))?;
    let resp = super::send(
        || request(http, ep, reqwest::Method::POST, "/images/generations").header("content-type", "application/json").body(body.clone()),
        cancel,
        ep.timeout_secs,
    )
    .await?;
    let v: Value = resp.json().await.map_err(|e| LlmError::Http(format!("the image service's answer can't be read: {e}")))?;
    let first = &v["data"][0];
    let data = if let Some(b64) = first["b64_json"].as_str() {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| LlmError::Http("the image service sent an unreadable picture".into()))?
    } else if let Some(url) = first["url"].as_str() {
        let r = http.get(url).send().await.map_err(|e| LlmError::Http(format!("the picture couldn't be downloaded: {e}")))?;
        if !r.status().is_success() {
            return Err(LlmError::Http(format!("the picture couldn't be downloaded ({})", r.status())));
        }
        r.bytes().await.map_err(|e| LlmError::Http(format!("the picture couldn't be downloaded: {e}")))?.to_vec()
    } else {
        return Err(LlmError::Http("the image service's answer has no picture".into()));
    };
    let media_type =
        sniff(&data).filter(|t| t.starts_with("image/")).ok_or_else(|| LlmError::Http("the image service sent something that isn't a picture".into()))?;
    let u = &v["usage"];
    Ok(Generated {
        data,
        media_type: media_type.into(),
        revised_prompt: first["revised_prompt"].as_str().map(String::from),
        usage: Usage { input: u["input_tokens"].as_i64().unwrap_or(0), output: u["output_tokens"].as_i64().unwrap_or(0), ..Default::default() },
        seconds: None,
    })
}

/// Text to sound (`POST {base}/audio/speech`) with a voice and, for models that take them,
/// instructions on how to speak and the text's language (Qwen3-TTS and other servers that take
/// `language`; OpenAI refuses it); as MP3.
#[allow(clippy::too_many_arguments)]
pub async fn generate_speech(
    http: &reqwest::Client,
    ep: &Endpoint,
    model: &str,
    voice: &str,
    text: &str,
    instructions: Option<&str>,
    language: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Generated, LlmError> {
    let mut body = json!({ "model": model, "voice": voice, "input": text, "response_format": "mp3" });
    if let Some(i) = instructions.filter(|i| !i.trim().is_empty()) {
        body["instructions"] = json!(i.trim());
    }
    if let Some(l) = language.filter(|l| !l.trim().is_empty()) {
        body["language"] = json!(l.trim());
    }
    let body = serde_json::to_vec(&body).map_err(|e| LlmError::Http(e.to_string()))?;
    let resp = super::send(
        || request(http, ep, reqwest::Method::POST, "/audio/speech").header("content-type", "application/json").body(body.clone()),
        cancel,
        ep.timeout_secs,
    )
    .await?;
    let data = resp.bytes().await.map_err(|e| LlmError::Http(format!("the audio couldn't be read: {e}")))?.to_vec();
    let media_type =
        sniff(&data).filter(|t| t.starts_with("audio/")).ok_or_else(|| LlmError::Http("the speech service sent something that isn't audio".into()))?;
    Ok(Generated { data, media_type: media_type.into(), ..Default::default() })
}

/// How long to wait between asking whether a video is done.
const VIDEO_POLL_SECS: u64 = if cfg!(test) { 0 } else { 5 };

/// A picture a video starts from (`input_reference`).
pub struct Reference {
    pub name: String,
    pub media_type: String,
    pub data: bytes::Bytes,
}

/// Text (and a picture) to video, OpenAI's Videos API as Sora and servers copying it (LTX) offer
/// it: the job is created (`POST {base}/videos`, as JSON, or as a form with the picture as the
/// file `input_reference` the video starts from), asked about until it is done
/// (`GET {base}/videos/{id}`) and the file downloaded (`GET {base}/videos/{id}/content`), all
/// within `ep.timeout_secs`.
#[allow(clippy::too_many_arguments)]
pub async fn generate_video(
    http: &reqwest::Client,
    ep: &Endpoint,
    model: &str,
    prompt: &str,
    seconds: Option<u32>,
    size: Option<&str>,
    reference: Option<&Reference>,
    cancel: &CancellationToken,
    on_progress: &mut (dyn FnMut(Option<f64>) + Send),
) -> Result<Generated, LlmError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(ep.timeout_secs);
    // OpenAI takes the length as a string ("4"); servers that copy it read it either way
    let mut fields: Vec<(&str, String)> = vec![("model", model.to_string()), ("prompt", prompt.to_string())];
    if let Some(s) = seconds {
        fields.push(("seconds", s.to_string()));
    }
    if let Some(s) = size.map(str::trim).filter(|s| !s.is_empty()) {
        fields.push(("size", s.to_string()));
    }
    if let Some(r) = reference {
        reqwest::multipart::Part::bytes(Vec::new()).mime_str(&r.media_type).map_err(|_| LlmError::Http("the picture's type isn't valid".into()))?;
    }
    let body = serde_json::to_vec(&fields.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>())
        .map_err(|e| LlmError::Http(e.to_string()))?;
    let resp = super::send(
        || {
            let r = request(http, ep, reqwest::Method::POST, "/videos");
            match reference {
                None => r.header("content-type", "application/json").body(body.clone()),
                Some(pic) => {
                    let file = reqwest::multipart::Part::stream_with_length(pic.data.clone(), pic.data.len() as u64)
                        .file_name(pic.name.clone())
                        .mime_str(&pic.media_type)
                        .expect("checked");
                    let form = fields.iter().fold(reqwest::multipart::Form::new(), |f, (k, v)| f.text(*k, v.clone())).part("input_reference", file);
                    r.multipart(form)
                }
            }
        },
        cancel,
        ep.timeout_secs,
    )
    .await?;
    let mut job: Value = resp.json().await.map_err(|e| LlmError::Http(format!("the video service's answer can't be read: {e}")))?;
    // goes into the path: only a plain name
    let id = job["id"]
        .as_str()
        .filter(|i| !i.is_empty() && i.len() <= 200 && i.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && *i != "." && *i != "..")
        .map(String::from)
        .ok_or_else(|| LlmError::Http("the video service didn't name the video it makes".into()))?;
    let path = format!("/videos/{id}");
    loop {
        match video_state(&job) {
            VideoState::Done => break,
            VideoState::Failed(why) => return Err(LlmError::Http(format!("the video service gave up: {why}"))),
            VideoState::Working(p) => on_progress(p),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(LlmError::Timeout(ep.timeout_secs));
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Http("stopped".into())),
            _ = tokio::time::sleep(Duration::from_secs(VIDEO_POLL_SECS)) => {}
        }
        let resp = super::send(|| request(http, ep, reqwest::Method::GET, &path), cancel, ep.timeout_secs).await?;
        job = resp.json().await.map_err(|e| LlmError::Http(format!("the video service's answer can't be read: {e}")))?;
    }
    let content = format!("{path}/content");
    let resp = super::send(|| request(http, ep, reqwest::Method::GET, &content), cancel, ep.timeout_secs).await?;
    let data = tokio::select! {
        _ = cancel.cancelled() => return Err(LlmError::Http("stopped".into())),
        d = resp.bytes() => d.map_err(|e| LlmError::Http(format!("the video couldn't be downloaded: {e}")))?.to_vec(),
    };
    let media_type =
        sniff(&data).filter(|t| t.starts_with("video/")).ok_or_else(|| LlmError::Http("the video service sent something that isn't a video".into()))?;
    let seconds = job["seconds"].as_f64().or_else(|| job["seconds"].as_str().and_then(|s| s.trim().parse().ok())).or(seconds.map(f64::from));
    Ok(Generated { data, media_type: media_type.into(), seconds, ..Default::default() })
}

#[derive(Debug, PartialEq)]
enum VideoState {
    /// how far along, 0 to 100, when the service says
    Working(Option<f64>),
    Done,
    Failed(String),
}

/// Where a video job stands (`status`: queued, in_progress, completed, failed; some servers
/// say succeeded, processing or error).
fn video_state(job: &Value) -> VideoState {
    let status = job["status"].as_str().unwrap_or_default().to_ascii_lowercase();
    match status.as_str() {
        "completed" | "succeeded" | "success" | "done" => VideoState::Done,
        "failed" | "error" | "cancelled" | "canceled" | "expired" => {
            let e = &job["error"];
            let why = e["message"].as_str().or(e.as_str()).or(job["message"].as_str()).unwrap_or(status.as_str());
            VideoState::Failed(why.to_string())
        }
        _ => VideoState::Working(job["progress"].as_f64()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Videos API that makes the video on the second question, and what it was sent.
    async fn video_service() -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>) {
        use axum::routing::{get, post};
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let s = seen.clone();
        let app = axum::Router::new()
            .route(
                "/v1/videos",
                post(move |h: axum::http::HeaderMap, body: bytes::Bytes| async move {
                    let ct = h.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                    s.lock().unwrap().push((ct, body.to_vec()));
                    axum::Json(json!({ "id": "video_1", "object": "video", "status": "queued" }))
                }),
            )
            .route(
                "/v1/videos/{id}",
                get(move || async move {
                    let n = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(if n == 0 { json!({ "status": "in_progress", "progress": 50 }) } else { json!({ "status": "completed", "seconds": "4" }) })
                }),
            )
            .route("/v1/videos/{id}/content", get(|| async { b"\0\0\0\x20ftypisom-a-video".to_vec() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/v1"), seen)
    }

    #[tokio::test]
    async fn makes_videos_from_text_and_pictures() {
        let (base, seen) = video_service().await;
        let ep = Endpoint { kind: super::super::Kind::Openai, base_url: base, api_key: Some("k".into()), headers: Default::default(), timeout_secs: 30 };
        let http = reqwest::Client::new();
        let mut progress = Vec::new();
        let g = generate_video(&http, &ep, "ltx-2.5", "a red ball", Some(4), Some("768x512"), None, &CancellationToken::new(), &mut |p| progress.push(p))
            .await
            .unwrap();
        assert_eq!(g.media_type, "video/mp4");
        assert_eq!(g.seconds, Some(4.0));
        assert_eq!(progress, [None, Some(50.0)]);
        let (ct, body) = seen.lock().unwrap()[0].clone();
        assert_eq!(ct, "application/json");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, json!({ "model": "ltx-2.5", "prompt": "a red ball", "seconds": "4", "size": "768x512" }));

        let pic = Reference { name: "cat.png".into(), media_type: "image/png".into(), data: bytes::Bytes::from_static(b"\x89PNG-picture") };
        generate_video(&http, &ep, "ltx-2.5", "the cat jumps", None, None, Some(&pic), &CancellationToken::new(), &mut |_| {}).await.unwrap();
        let (ct, body) = seen.lock().unwrap()[1].clone();
        assert!(ct.starts_with("multipart/form-data; boundary="), "{ct}");
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("name=\"input_reference\"; filename=\"cat.png\""), "{body}");
        assert!(body.contains("Content-Type: image/png") && body.contains("PNG-picture"), "{body}");
        assert!(body.contains("name=\"prompt\"\r\n\r\nthe cat jumps") && !body.contains("name=\"seconds\""), "{body}");
    }

    #[test]
    fn video_jobs() {
        assert_eq!(video_state(&json!({ "id": "v1", "status": "queued" })), VideoState::Working(None));
        assert_eq!(video_state(&json!({ "status": "in_progress", "progress": 40 })), VideoState::Working(Some(40.0)));
        assert_eq!(video_state(&json!({ "status": "completed" })), VideoState::Done);
        assert_eq!(video_state(&json!({ "status": "failed", "error": { "message": "out of memory" } })), VideoState::Failed("out of memory".into()));
        assert_eq!(video_state(&json!({ "status": "error" })), VideoState::Failed("error".into()));
        assert_eq!(sniff(b"\0\0\0\x20ftypisom"), Some("video/mp4"));
        assert_eq!(sniff(b"\x1A\x45\xDF\xA3...."), Some("video/webm"));
    }

    #[test]
    fn sniffs_media() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff(b"ID3\x04\x00...."), Some("audio/mpeg"));
        assert_eq!(sniff(b"\xFF\xFB\x90\x00"), Some("audio/mpeg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVEfmt "), Some("audio/wav"));
        assert_eq!(sniff(b"<html>"), None);
    }

    #[test]
    fn tool_turns_and_images() {
        let msgs = vec![
            Msg::Plain { role: Role::User, content: vec![Block::Image { media_type: "image/png".into(), data: "AAA".into() }, Block::Text("what?".into())] },
            Msg::Plain { role: Role::Assistant, content: vec![Block::ToolUse { id: "c1".into(), name: "web_search".into(), input: json!({"query": "x"}) }] },
            Msg::Plain { role: Role::User, content: vec![Block::ToolResult { id: "c1".into(), content: "r".into(), is_error: false, media: vec![] }] },
            Msg::AnthropicRaw { messages: vec![], fallback_text: "earlier answer".into() },
        ];
        let out = messages_json(Some("sys"), &msgs, false);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[1]["content"][0]["image_url"]["url"], "data:image/png;base64,AAA");
        assert_eq!(out[2]["tool_calls"][0]["function"]["arguments"], "{\"query\":\"x\"}");
        assert_eq!(out[3]["role"], "tool");
        assert_eq!(out[4]["content"], "earlier answer");
    }

    #[test]
    fn deepseek_gets_its_reasoning_back() {
        let turn = Msg::Plain {
            role: Role::Assistant,
            content: vec![
                Block::Reasoning("let me look".into()),
                Block::Text(String::new()),
                Block::ToolUse { id: "c1".into(), name: "f".into(), input: json!({}) },
            ],
        };
        let req = Request { model: "deepseek-reasoner".into(), messages: vec![turn.clone()], ..Default::default() };
        assert_eq!(body(&req)["messages"][0]["reasoning_content"], "let me look");
        let req = Request { model: "gpt-5".into(), messages: vec![turn], ..Default::default() };
        assert!(body(&req)["messages"][0].get("reasoning_content").is_none());
    }
}
