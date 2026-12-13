//! Pictures and sound made by other models: the models an administrator marked as making
//! images or audio (`capabilities.generates`) are offered to the chat model as the tools
//! `generate_image` and `generate_audio`. The chat model writes the prompt; the server calls the
//! other model, shows the result in the chat, keeps it with the message and passes pictures back
//! to models that can see them. Only models the person may use are offered, and every call is
//! recorded under the model that made it (usage, cost, tool events, audit).

use super::*;

pub const GENERATE_IMAGE: &str = "generate_image";
pub const GENERATE_AUDIO: &str = "generate_audio";
/// What `/audio/speech` takes at most (OpenAI's limit).
const MAX_SPEECH_CHARS: usize = 4096;
const MAX_PROMPT_CHARS: usize = 32_000;
const DEFAULT_VOICE: &str = "alloy";

pub fn is_generate(name: &str) -> bool {
    matches!(name, GENERATE_IMAGE | GENERATE_AUDIO)
}

fn of<'a>(models: &'a [ModelRow], what: &'a str) -> impl Iterator<Item = &'a ModelRow> + 'a {
    models.iter().filter(move |m| m.generates() == Some(what))
}

/// The `model` parameter: which of several models to use.
fn model_param(models: &[&ModelRow]) -> Option<Value> {
    if models.len() < 2 {
        return None;
    }
    let names: Vec<&str> = models.iter().map(|m| m.display_name.as_str()).collect();
    let about: Vec<String> = models
        .iter()
        .map(|m| match m.description.as_deref().filter(|d| !d.trim().is_empty()) {
            Some(d) => format!("{}: {}", m.display_name, d.trim()),
            None => m.display_name.clone(),
        })
        .collect();
    Some(json!({ "type": "string", "enum": names, "description": format!("The model to use (default: {}). {}", names[0], about.join("; ")) }))
}

/// A list an administrator set on a model (`params.voices`, `params.languages`): an array, or
/// names separated by commas.
fn list(m: &ModelRow, name: &str) -> Vec<String> {
    let v = &m.params[name];
    let items: Vec<String> = match v.as_array() {
        Some(a) => a.iter().filter_map(|x| x.as_str()).map(String::from).collect(),
        None => v.as_str().unwrap_or_default().split(',').map(String::from).collect(),
    };
    items.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The voice a model speaks with when none is asked for.
fn default_voice(m: &ModelRow) -> String {
    m.param_str("voice").or_else(|| list(m, "voices").into_iter().next()).unwrap_or_else(|| DEFAULT_VOICE.into())
}

/// The `voice` parameter: the voices the administrator listed, else OpenAI's.
fn voice_param(models: &[&ModelRow]) -> Value {
    let listed: Vec<(&ModelRow, Vec<String>)> = models.iter().map(|m| (*m, list(m, "voices"))).collect();
    match listed.as_slice() {
        [(m, v)] if !v.is_empty() => {
            json!({ "type": "string", "enum": v, "description": format!("The voice (default: {}). Pick one that speaks the text's language natively when there is one.", default_voice(m)) })
        }
        _ => {
            let each: Vec<String> = listed
                .iter()
                .map(|(m, v)| {
                    if v.is_empty() {
                        format!(
                            "{}: as the provider names them (OpenAI: alloy, ash, ballad, coral, echo, fable, nova, onyx, sage, shimmer, verse)",
                            m.display_name
                        )
                    } else {
                        format!("{}: {}", m.display_name, v.join(", "))
                    }
                })
                .collect();
            json!({ "type": "string", "description": format!("The voice; leave out for the model's default. Voices: {}", each.join("; ")) })
        }
    }
}

/// Whether a model takes a `language` (`params.takesLanguage`, or a list of them): OpenAI's
/// speech API takes none and refuses what it doesn't know.
fn takes_language(m: &ModelRow) -> bool {
    m.params["takesLanguage"].as_bool().unwrap_or(false) || !list(m, "languages").is_empty()
}

/// The `language` parameter, for models that take one: a choice when every such model lists its
/// languages, else any name.
fn language_param(models: &[&ModelRow]) -> Option<Value> {
    let taking: Vec<&ModelRow> = models.iter().copied().filter(|m| takes_language(m)).collect();
    if taking.is_empty() {
        return None;
    }
    let mut all: Vec<String> = Vec::new();
    for m in &taking {
        for l in list(m, "languages") {
            if !all.contains(&l) {
                all.push(l);
            }
        }
    }
    let open = taking.iter().any(|m| list(m, "languages").is_empty());
    let mut about = "The language the text is written in, so it is pronounced right; leave out to let the model detect it".to_string();
    if open {
        about.push_str(". Give its English name, such as German, English or French");
        if !all.is_empty() {
            about.push_str(&format!(" (known: {})", all.join(", ")));
        }
    }
    let ignoring: Vec<&str> = models.iter().filter(|m| !takes_language(m)).map(|m| m.display_name.as_str()).collect();
    if !ignoring.is_empty() {
        about.push_str(&format!(" (ignored by {})", ignoring.join(", ")));
    }
    Some(if open { json!({ "type": "string", "description": about }) } else { json!({ "type": "string", "enum": all, "description": about }) })
}

/// The tools for the models the person may use.
pub fn tool_defs(models: &[ModelRow]) -> Vec<ToolDef> {
    let mut out = Vec::new();
    let images: Vec<&ModelRow> = of(models, "image").collect();
    if !images.is_empty() {
        let mut props = json!({
            "prompt": { "type": "string", "description": "What the picture shows, in detail: subject, composition, style, colours, text in it" },
            "size": { "type": "string", "description": "Width x height in pixels, such as 1024x1024 (square), 1536x1024 (landscape) or 1024x1536 (portrait); leave out for the model's default" }
        });
        if let Some(p) = model_param(&images) {
            props["model"] = p;
        }
        out.push(ToolDef {
            name: GENERATE_IMAGE.into(),
            description: format!(
                "Make a picture with an image model ({}). The picture is shown to the user in the chat. Use it when the user asks for a \
                 picture, illustration, photo, logo or the like; for diagrams and charts prefer an svg or mermaid code block.",
                images.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>().join(", ")
            ),
            schema: json!({ "type": "object", "properties": props, "required": ["prompt"], "additionalProperties": false }),
        });
    }
    let audio: Vec<&ModelRow> = of(models, "audio").collect();
    if !audio.is_empty() {
        let mut props = json!({
            "text": { "type": "string", "description": format!("What is said, word for word (at most {MAX_SPEECH_CHARS} characters)") },
            "voice": voice_param(&audio),
            "instructions": { "type": "string", "description": "How to speak: tone, pace, accent, emotion (only some models follow them)" }
        });
        if let Some(l) = language_param(&audio) {
            props["language"] = l;
        }
        if let Some(p) = model_param(&audio) {
            props["model"] = p;
        }
        let about = match audio.as_slice() {
            [m] => m.description.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(|d| format!(" About the model: {d}")).unwrap_or_default(),
            _ => String::new(),
        };
        out.push(ToolDef {
            name: GENERATE_AUDIO.into(),
            description: format!(
                "Turn text into speech with an audio model ({}). The recording is shown to the user in the chat as a player. Use it when \
                 the user asks for audio, a recording or something read aloud. Pick a voice and, where offered, the language that suit the text.{about}",
                audio.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>().join(", ")
            ),
            schema: json!({ "type": "object", "properties": props, "required": ["text"], "additionalProperties": false }),
        });
    }
    out
}

/// What the chat model is told about them.
pub fn note(models: &[ModelRow]) -> String {
    let img = of(models, "image").next().is_some();
    let aud = of(models, "audio").next().is_some();
    let what = match (img, aud) {
        (true, true) => "make pictures (generate_image) and speech (generate_audio)",
        (true, false) => "make pictures (generate_image)",
        (false, true) => "make speech (generate_audio)",
        (false, false) => return String::new(),
    };
    format!(
        "\n\nYou can {what} with other models. What they make is shown to the user in the chat below your tool call: don't link to it or \
         describe it as an attachment, and don't claim you can't make pictures or audio."
    )
}

/// Makes a picture or a sound; returns (content for the model, is_error).
pub(super) async fn run(job: &Job, hub: &Hub, call: &ToolCall, t: &Tooling<'_>, agent: Option<&str>) -> (String, bool) {
    let started = Instant::now();
    let state = &job.state;
    let what = if call.name == GENERATE_IMAGE { "image" } else { "audio" };
    let candidates: Vec<&ModelRow> = of(t.generators, what).collect();
    let wanted = call.input["model"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let model = match wanted {
        Some(w) => candidates.iter().find(|m| m.display_name == w || m.model == w).or(candidates.first()),
        None => candidates.first(),
    };
    let Some(model) = model.copied() else {
        return (format!("No {what} model is available to you."), true);
    };
    let input = crate::desktop::scrub(&call.input);
    let uid = new_id().to_string();
    let part = |status: &str, output: &str, error: Option<&str>| {
        json!({ "type": "part", "part": {
            "type": "tool", "id": uid, "agent": agent, "feature": "generate", "connector": model.display_name,
            "tool": call.name, "input": input, "status": status, "output": output, "error": error } })
    };
    // what goes to the model
    let (text, voice, size, instructions) = if what == "image" {
        let p = call.input["prompt"].as_str().unwrap_or_default().trim();
        (p, None, call.input["size"].as_str(), None)
    } else {
        let p = call.input["text"].as_str().unwrap_or_default().trim();
        let v = call.input["voice"].as_str().map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        (p, Some(v.unwrap_or_else(|| default_voice(model))), None, call.input["instructions"].as_str())
    };
    // sent only to models that take a language, and only one they know
    let languages = if what == "audio" { list(model, "languages") } else { Vec::new() };
    let language = call.input["language"]
        .as_str()
        .map(str::trim)
        .filter(|l| !l.is_empty() && what == "audio" && takes_language(model))
        .map(|l| languages.iter().find(|k| k.eq_ignore_ascii_case(l)).cloned().unwrap_or_else(|| l.to_string()));
    let limit = if what == "image" { MAX_PROMPT_CHARS } else { MAX_SPEECH_CHARS };
    let problem = if text.is_empty() {
        Some(if what == "image" { "The prompt is empty.".to_string() } else { "The text is empty.".to_string() })
    } else if text.chars().count() > limit {
        Some(format!("The {} is too long: at most {limit} characters.", if what == "image" { "prompt" } else { "text" }))
    } else {
        None
    };
    if let Some(p) = problem {
        hub.publish(part("error", "", Some(&p)));
        return (p, true);
    }
    hub.publish(part("running", "", None));
    let res = match crate::catalog::endpoint(state, model.provider_id).await {
        Err(e) => Err(format!("the model's provider isn't usable: {e}")),
        Ok(mut ep) => {
            // longer than for chat models: the answer comes all at once
            ep.timeout_secs = state.config.generate_timeout_secs.max(10);
            let http = llm::client(ep.timeout_secs);
            let r = if what == "image" {
                llm::openai::generate_image(&http, &ep, &model.model, text, size, t.cancel).await
            } else {
                llm::openai::generate_speech(
                    t.http,
                    &ep,
                    &model.model,
                    voice.as_deref().unwrap_or(DEFAULT_VOICE),
                    text,
                    instructions,
                    language.as_deref(),
                    t.cancel,
                )
                .await
            };
            r.map_err(|e| e.to_string())
        }
    };
    let ms = started.elapsed().as_millis() as i64;
    let stopped = t.cancel.is_cancelled();
    // usage and cost, under the model that made it
    let (usage, units) = match &res {
        Ok(g) => (g.usage, if what == "image" { 1.0 } else { text.chars().count() as f64 / 1_000_000.0 }),
        Err(_) => (Default::default(), 0.0),
    };
    let cost = crate::usage::record_extra(
        state,
        crate::usage::Record {
            user: Some(job.user.id),
            chat: Some(job.chat_id),
            message: Some(job.assistant_msg),
            model,
            source: "generate",
            usage,
            latency_ms: ms,
            status: if res.is_ok() {
                "ok"
            } else if stopped {
                "stopped"
            } else {
                "error"
            },
            error: res.as_ref().err().filter(|_| !stopped).cloned(),
        },
        units * model.unit_price(),
    )
    .await;
    t.spent.lock().expect("spent").1 += cost;
    let (content, status) = match res {
        Ok(g) => {
            use base64::Engine;
            let ext = g.media_type.rsplit('/').next().unwrap_or("bin").replace("mpeg", "mp3").replace("jpeg", "jpg");
            let media = llm::Media {
                name: format!("{}.{ext}", if what == "image" { "picture" } else { "speech" }),
                data: base64::engine::general_purpose::STANDARD.encode(&g.data),
                media_type: g.media_type.clone(),
            };
            let mut said = if what == "image" {
                format!("{} made the picture ({} kB); it is shown to the user.", model.display_name, g.data.len().div_ceil(1000))
            } else {
                format!(
                    "{} spoke the text with the voice {}{} ({} kB of {}); the player is shown to the user.",
                    model.display_name,
                    voice.as_deref().unwrap_or(DEFAULT_VOICE),
                    language.as_deref().map(|l| format!(" in {l}")).unwrap_or_default(),
                    g.data.len().div_ceil(1000),
                    g.media_type
                )
            };
            if let Some(r) = g.revised_prompt.as_deref().filter(|r| !r.trim().is_empty()) {
                said.push_str(&format!(" The model rewrote the prompt as: {r}"));
            }
            let mut ended = part("done", &said, None);
            ended["part"]["media"] = kept_media(state, job.assistant_msg, std::slice::from_ref(&media)).await;
            if let Some(id) = ended["part"]["media"][0]["id"].as_str() {
                said.push_str(&format!(" It is kept with the chat as file {id}"));
                said.push_str(if job.desktop.as_ref().is_some_and(|d| d.cloud.is_some()) { "; save_chat_file copies it into the project." } else { "." });
            }
            if what == "image" {
                if job.model.cap("vision") {
                    said.push_str(" The picture follows, so you can check it.");
                    t.media.lock().expect("media").insert(call as *const ToolCall as usize, vec![media]);
                } else {
                    said.push_str(" You can't see it yourself (this model doesn't read images).");
                }
            }
            hub.publish(ended);
            (said, "ok")
        }
        Err(e) => {
            let e = if stopped { "Stopped by the user.".to_string() } else { format!("The {what} couldn't be made: {e}") };
            hub.publish(part("error", "", Some(&e)));
            (e, "error")
        }
    };
    let res = sqlx::query(
        "INSERT INTO tool_events (id, user_id, chat_id, message_id, feature, connector_id, connector, tool, input, status, error, result_chars, duration_ms)
         VALUES ($1, $2, $3, $4, 'generate', $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(new_id())
    .bind(job.user.id)
    .bind(job.chat_id)
    .bind(job.assistant_msg)
    .bind(model.id)
    .bind(&model.display_name)
    .bind(&call.name)
    .bind(&input)
    .bind(status)
    .bind((status != "ok").then(|| content.chars().take(2000).collect::<String>()))
    .bind(content.chars().count().min(i32::MAX as usize) as i32)
    .bind(ms.min(i32::MAX as i64) as i32)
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
        if what == "image" { "generate.image" } else { "generate.audio" },
        Some(("chat", job.chat_id.to_string())),
        json!({ "modelId": model.id, "model": model.model, "input": full.then_some(&input), "status": status, "costUsd": cost, "messageId": job.assistant_msg, "durationMs": ms }),
    )
    .await;
    (content, status != "ok")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(name: &str, generates: Option<&str>) -> ModelRow {
        ModelRow {
            id: Uuid::nil(),
            provider_id: Uuid::nil(),
            model: name.into(),
            display_name: name.to_uppercase(),
            description: None,
            enabled: true,
            input_price: 0.0,
            output_price: 0.0,
            cache_read_price: 0.0,
            cache_write_price: 0.0,
            search_price: 0.0,
            context_window: None,
            max_output_tokens: None,
            capabilities: generates.map_or(json!({}), |g| json!({ "generates": g })),
            params: json!({ "unitPrice": 0.04 }),
            access: "all".into(),
            position: 0,
            provider_kind: "openai".into(),
            provider_name: "p".into(),
            provider_enabled: true,
            shared: false,
            provider_online: true,
            withdrawn: false,
        }
    }

    #[test]
    fn tools_follow_the_models() {
        assert!(tool_defs(&[]).is_empty());
        let one = tool_defs(&[model("gpt-image-1", Some("image"))]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].name, GENERATE_IMAGE);
        assert!(one[0].schema["properties"].get("model").is_none());
        let both = tool_defs(&[model("a", Some("image")), model("b", Some("image")), model("tts", Some("audio"))]);
        assert_eq!(both.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), [GENERATE_IMAGE, GENERATE_AUDIO]);
        assert_eq!(both[0].schema["properties"]["model"]["enum"], json!(["A", "B"]));
        assert!(note(&[model("tts", Some("audio"))]).contains("generate_audio"));
        assert_eq!(model("x", Some("video")).generates(), None);
        assert_eq!(model("x", Some("image")).unit_price(), 0.04);
    }

    #[test]
    fn voices_and_languages() {
        let plain = tool_defs(&[model("tts-1", Some("audio"))]);
        assert!(plain[0].schema["properties"].get("language").is_none());
        assert!(plain[0].schema["properties"]["voice"]["description"].as_str().unwrap().contains("alloy"));
        assert_eq!(default_voice(&model("tts-1", Some("audio"))), "alloy");

        let mut q = model("qwen3-tts", Some("audio"));
        q.params = json!({ "voices": "Aiden, Ryan ,Vivian", "languages": ["Auto", "German", "English"] });
        assert_eq!(default_voice(&q), "Aiden");
        let d = tool_defs(&[q.clone()]);
        let p = &d[0].schema["properties"];
        assert_eq!(p["voice"]["enum"], json!(["Aiden", "Ryan", "Vivian"]));
        assert_eq!(p["language"]["enum"], json!(["Auto", "German", "English"]));
        q.params["voice"] = json!("Ryan");
        assert_eq!(default_voice(&q), "Ryan");

        let both = tool_defs(&[q, model("tts-1", Some("audio"))]);
        let p = &both[0].schema["properties"];
        assert!(p["voice"].get("enum").is_none());
        assert!(p["language"]["description"].as_str().unwrap().contains("ignored by TTS-1"));

        let mut open = model("qwen3-tts", Some("audio"));
        open.params = json!({ "takesLanguage": true });
        let d = tool_defs(&[open]);
        let l = &d[0].schema["properties"]["language"];
        assert!(l.get("enum").is_none());
        assert!(l["description"].as_str().unwrap().contains("German"));
    }
}
