//! Speech through a provider: what someone said becomes text for the message box, and answers
//! are read aloud. Both are metered against the person's budget and recorded. (When the
//! organization chose the browser's own speech instead, nothing of it reaches the server.)

use std::time::Instant;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::AppState;
use crate::audit;
use crate::auth::{Client, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::llm::{self, Endpoint, Kind, LlmError};
use crate::usage::{self, SpeechRecord};

/// What OpenAI's API takes; local servers take more, but a message is never this long.
const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
/// Characters per request to a text-to-speech service (OpenAI's limit). The web app sends long
/// answers in pieces.
pub const MAX_SPEAK_CHARS: usize = 4096;

/// The endpoint of a speech service, if its provider is usable.
async fn service(state: &AppState, provider: Option<Uuid>) -> ApiResult<(Uuid, Endpoint)> {
    let off = || ApiError::bad("the speech service isn't set up");
    let id = provider.ok_or_else(off)?;
    let enabled: Option<bool> = sqlx::query_scalar("SELECT enabled FROM providers WHERE id = $1").bind(id).fetch_optional(&state.db).await?;
    match enabled {
        Some(true) => {}
        Some(false) => return Err(ApiError::bad("the speech service's provider is turned off")),
        None => return Err(off()),
    }
    let ep = crate::catalog::endpoint(state, id).await?;
    if ep.kind != Kind::Openai {
        return Err(off());
    }
    Ok((id, ep))
}

fn failed(e: &LlmError) -> ApiError {
    ApiError::bad(format!("the speech service answered: {e}"))
}

/// File name for a recording: services tell the format from its ending.
fn file_name(media_type: &str) -> Option<&'static str> {
    let essence = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    Some(match essence.as_str() {
        "audio/webm" | "video/webm" => "speech.webm",
        "audio/ogg" | "application/ogg" => "speech.ogg",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "video/mp4" | "audio/aac" => "speech.m4a",
        "audio/mpeg" | "audio/mp3" => "speech.mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "speech.wav",
        "audio/flac" | "audio/x-flac" => "speech.flac",
        _ => return None,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscribeQuery {
    /// how long the recording is, as the recorder measured it (used when the service doesn't say)
    seconds: Option<f64>,
    /// language spoken (ISO 639-1), if the person fixed one
    language: Option<String>,
}

/// `POST /api/speech/transcriptions`: the body is a recording; answers `{ "text": … }`.
pub async fn transcribe(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Query(q): Query<TranscribeQuery>,
    headers: HeaderMap,
    audio: Bytes,
) -> ApiResult<Json<Value>> {
    let s = crate::settings::load(&state).await?;
    if s.speech.input != "provider" {
        return Err(ApiError::bad("dictation through the server isn't set up"));
    }
    let media_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = file_name(media_type).ok_or_else(|| ApiError::bad("the recording must be audio (WebM, Ogg, MP4, MP3, WAV or FLAC)"))?;
    if audio.is_empty() {
        return Err(ApiError::bad("the recording is empty"));
    }
    if audio.len() > MAX_AUDIO_BYTES {
        return Err(ApiError::TooLarge);
    }
    let language = q.language.as_deref().map(str::trim).filter(|l| (2..=8).contains(&l.len()) && l.chars().all(|c| c.is_ascii_alphabetic() || c == '-'));
    usage::check_speech(&state, &user, &s).await?;
    let (provider, ep) = service(&state, s.speech.input_provider_id).await?;
    let bytes = audio.len();
    let started = Instant::now();
    let res = llm::openai::transcribe(&llm::client(state.config.model_timeout_secs), &ep, &s.speech.input_model, audio, media_type, name, language).await;
    let latency_ms = started.elapsed().as_millis() as i64;
    // the service's own measure; otherwise the recorder's, never more than the bytes can hold (8 kbit/s)
    let seconds = match &res {
        Ok(t) => t.seconds,
        Err(_) => None,
    }
    .or(q.seconds)
    .filter(|n| n.is_finite() && *n >= 0.0)
    .unwrap_or(0.0)
    .min(bytes as f64 / 1000.0);
    usage::record_speech(
        &state,
        SpeechRecord {
            user: user.id,
            chat: None,
            message: None,
            provider,
            model: &s.speech.input_model,
            source: "transcription",
            usage: res.as_ref().map(|t| t.usage).unwrap_or_default(),
            cost: seconds / 60.0 * s.speech.input_price_per_minute,
            latency_ms,
            error: res.as_ref().err().map(|e| e.to_string()),
        },
    )
    .await;
    let t = res.map_err(|e| failed(&e))?;
    let mut data = json!({ "model": s.speech.input_model, "bytes": bytes, "seconds": (seconds * 10.0).round() / 10.0, "chars": t.text.chars().count() });
    if s.audit_content == "full" {
        data["text"] = json!(t.text);
    }
    audit::log(&state, Some(&user), Some(&client), "speech.transcribed", None, data).await;
    Ok(Json(json!({ "text": t.text })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeakBody {
    text: String,
    voice: Option<String>,
    /// the answer being read (for the records)
    message_id: Option<Uuid>,
}

/// `POST /api/speech/audio`: answers with the text spoken, as audio (MP3).
pub async fn speak(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Json(req): Json<SpeakBody>) -> ApiResult<Response> {
    let s = crate::settings::load(&state).await?;
    if s.speech.output != "provider" {
        return Err(ApiError::bad("reading aloud through the server isn't set up"));
    }
    let text = req.text.trim();
    let chars = text.chars().count();
    if chars == 0 {
        return Err(ApiError::bad("there is nothing to read"));
    }
    if chars > MAX_SPEAK_CHARS {
        return Err(ApiError::bad(format!("at most {MAX_SPEAK_CHARS} characters per request")));
    }
    // only the organization's voices; anything else is the first of them
    let voice = req.voice.as_deref().and_then(|v| s.speech.voices.iter().find(|o| o.as_str() == v)).or(s.speech.voices.first()).cloned();
    let voice = voice.ok_or_else(|| ApiError::bad("reading aloud has no voice set up"))?;
    usage::check_speech(&state, &user, &s).await?;
    let (provider, ep) = service(&state, s.speech.output_provider_id).await?;
    // the answer it belongs to, if it is the person's own
    let of: Option<(Uuid, Uuid)> = match req.message_id {
        Some(id) => {
            sqlx::query_as("SELECT m.id, m.chat_id FROM messages m JOIN chats c ON c.id = m.chat_id WHERE m.id = $1 AND c.user_id = $2")
                .bind(id)
                .bind(user.id)
                .fetch_optional(&state.db)
                .await?
        }
        None => None,
    };
    let started = Instant::now();
    let res = llm::openai::speak(&llm::client(state.config.model_timeout_secs), &ep, &s.speech.output_model, &voice, text).await;
    usage::record_speech(
        &state,
        SpeechRecord {
            user: user.id,
            chat: of.map(|o| o.1),
            message: of.map(|o| o.0),
            provider,
            model: &s.speech.output_model,
            source: "speech",
            usage: Default::default(),
            cost: chars as f64 / 1_000_000.0 * s.speech.output_price_per_million_chars,
            latency_ms: started.elapsed().as_millis() as i64,
            error: res.as_ref().err().map(|e| e.to_string()),
        },
    )
    .await;
    let resp = res.map_err(|e| failed(&e))?;
    audit::log(
        &state,
        Some(&user),
        Some(&client),
        "speech.read",
        of.map(|o| ("message", o.0.to_string())),
        json!({ "model": s.speech.output_model, "voice": voice, "chars": chars, "chatId": of.map(|o| o.1) }),
    )
    .await;
    let media_type =
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).filter(|t| t.starts_with("audio/")).unwrap_or("audio/mpeg").to_string();
    Ok(([(header::CONTENT_TYPE, media_type), (header::CACHE_CONTROL, "no-store".to_string())], Body::from_stream(resp.bytes_stream())).into_response())
}

#[cfg(test)]
mod tests {
    #[test]
    fn recordings_get_a_name_the_service_understands() {
        assert_eq!(super::file_name("audio/webm;codecs=opus"), Some("speech.webm"));
        assert_eq!(super::file_name("audio/mp4"), Some("speech.m4a"));
        assert_eq!(super::file_name("text/plain"), None);
        assert_eq!(super::file_name(""), None);
    }
}
