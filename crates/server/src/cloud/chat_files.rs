//! The chat's files in its cloud environment: what the person attached and what other models
//! made (`generate_image`, `generate_audio`, `generate_video`) is kept with the chat's messages, out of the
//! model's reach. `list_chat_files` lists them and `save_chat_file` copies one into the
//! project's folder, so the model can work with it there.

use serde_json::{Value, json};
use uuid::Uuid;

use super::Target;
use crate::app::AppState;
use crate::llm::ToolDef;

pub const TOOLS: [&str; 2] = ["list_chat_files", "save_chat_file"];
pub const SAVE: &str = "save_chat_file";
const MAX_LISTED: i64 = 200;

pub fn tools() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, properties: Value, required: &[&str]| ToolDef {
        name: name.into(),
        description: description.into(),
        schema: json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false }),
    };
    vec![
        def(
            "list_chat_files",
            "The files of this chat, which aren't in the cloud environment: what the user attached and the pictures, audio and videos \
             made with generate_image, generate_audio and generate_video, oldest first, with their ids. Copy one into the project with save_chat_file.",
            json!({}),
            &[],
        ),
        def(
            SAVE,
            "Copy a file of this chat (an attachment of the user's, or a picture, audio or video made with generate_image, generate_audio or \
             generate_video) into the project's folder in the cloud environment. Missing folders are created; a file that is there is replaced.",
            json!({
                "file": { "type": "string", "description": "The file's id, from list_chat_files or the generate tool's answer" },
                "path": { "type": "string", "description": "Where it goes, relative to the project root, such as assets/audio/lino.mp3" }
            }),
            &["file", "path"],
        ),
    ]
}

/// Runs one of the tools for `chat`.
pub async fn tool(state: &AppState, chat: Uuid, target: &Target, name: &str, input: &Value) -> Result<String, String> {
    if name == SAVE { save(state, chat, target, input).await } else { list(state, chat).await }
}

async fn list(state: &AppState, chat: Uuid) -> Result<String, String> {
    // with what it shows: the start of the text spoken or the picture's prompt
    let rows: Vec<(Uuid, String, String, i32, chrono::DateTime<chrono::Utc>, String, Option<String>)> = sqlx::query_as(
        "SELECT a.id, a.name, a.media_type, a.size_bytes, a.created_at, m.role,
                (SELECT left(coalesce(p->'input'->>'text', p->'input'->>'prompt'), 120)
                   FROM jsonb_array_elements(CASE WHEN jsonb_typeof(m.parts) = 'array' THEN m.parts ELSE '[]'::jsonb END) p
                  WHERE p->'media' @> jsonb_build_array(jsonb_build_object('id', a.id::text)) LIMIT 1)
           FROM attachments a JOIN messages m ON m.id = a.message_id
          WHERE m.chat_id = $1
          ORDER BY a.created_at, a.id
          LIMIT $2",
    )
    .bind(chat)
    .bind(MAX_LISTED)
    .fetch_all(&state.db)
    .await
    .map_err(|e| format!("the chat's files can't be read: {e}"))?;
    if rows.is_empty() {
        return Ok("This chat has no files.".into());
    }
    let mut out = format!("{} file(s) of this chat, oldest first (id, name, type, size, from):\n", rows.len());
    for (id, name, kind, size, at, role, about) in rows {
        let from = if role == "user" { "attached by the user".to_string() } else { "made in an answer".to_string() };
        out.push_str(&format!("- {id}  {name}  {kind}  {} kB  {from}, {}", (size as usize).div_ceil(1000), at.format("%Y-%m-%d %H:%M UTC")));
        if let Some(a) = about.map(|a| a.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|a| !a.is_empty()) {
            out.push_str(&format!("  «{a}…»"));
        }
        out.push('\n');
    }
    Ok(out)
}

async fn save(state: &AppState, chat: Uuid, target: &Target, input: &Value) -> Result<String, String> {
    let file = input["file"].as_str().unwrap_or_default().trim();
    let Ok(id) = file.parse::<Uuid>() else {
        return Err(format!("“{file}” isn't a file id: list_chat_files gives them."));
    };
    let path = input["path"].as_str().unwrap_or_default().trim();
    if path.is_empty() || path.trim_end_matches('/') == "/workspace" {
        return Err("Give the path to save it at.".into());
    }
    let row: Option<(String, Vec<u8>)> =
        sqlx::query_as("SELECT a.name, a.data FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = $1 AND m.chat_id = $2")
            .bind(id)
            .bind(chat)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| format!("the file can't be read: {e}"))?;
    let Some((name, data)) = row else {
        return Err(format!("This chat has no file {id}: list_chat_files gives its files."));
    };
    let saved = target.workspace.save_bytes(path, &data).await?;
    Ok(format!("Saved {name} ({} kB) as {saved}.", data.len().div_ceil(1000)))
}
