//! MCP prompts (reusable task starters) and resources (read-only views).

use crate::app::App;
use crate::imap::Role;
use crate::mcp::{Prompt, PromptArg, Resources};
use anyhow::{Result, bail};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn arg(args: &HashMap<String, String>, k: &str) -> Option<String> {
    args.get(k)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn account_hint(app: &App, args: &HashMap<String, String>) -> Result<String> {
    Ok(match arg(args, "account") {
        Some(a) => {
            app.config.account(&a)?;
            format!("account \"{a}\"")
        }
        None if app.accounts.len() == 1 => {
            format!("account \"{}\"", app.accounts.keys().next().expect("one"))
        }
        None => format!(
            "each account ({})",
            app.accounts.keys().cloned().collect::<Vec<_>>().join(", ")
        ),
    })
}

fn need(args: &HashMap<String, String>, k: &str) -> Result<String> {
    match arg(args, k) {
        Some(v) => Ok(v),
        None => bail!("argument `{k}` is required"),
    }
}

pub fn prompts() -> Vec<Prompt> {
    let account = PromptArg {
        name: "account",
        description: "Account id (default: all / the only one)",
        required: false,
    };
    vec![
        Prompt {
            name: "inbox-briefing",
            description: "Summarize what needs attention in the inbox",
            args: vec![
                PromptArg {
                    name: "account",
                    description: account.description,
                    required: false,
                },
                PromptArg {
                    name: "since",
                    description: "Period, e.g. 1d, 7d or YYYY-MM-DD (default 1d)",
                    required: false,
                },
            ],
            render: |app, args| {
                let since = arg(args, "since").unwrap_or_else(|| "1d".into());
                Ok(format!(
                    "Give me a briefing of my inbox for {} covering mail since {since}.\n\n\
                     1. Use `find` with since=\"{since}\" and snippets=true (page through if there is more).\n\
                     2. Group the messages: needs a reply from me, needs action/decision, FYI from people, newsletters/notifications.\n\
                     3. For anything that seems to need a reply or action, `read` it (strip_quotes=true) before judging.\n\
                     4. Note calendar invitations, deadlines and dates mentioned.\n\n\
                     Answer with a short prioritized list: most important first, one line each with sender, subject and why it matters, \
                     keeping each message's ref so I can follow up. Summarize the low-priority groups in one line each. \
                     Do not change, move or mark anything.",
                    account_hint(app, args)?
                ))
            },
        },
        Prompt {
            name: "reply-draft",
            description: "Draft a reply to a message and save it to Drafts for review",
            args: vec![
                PromptArg {
                    name: "ref",
                    description: "Message to answer",
                    required: true,
                },
                PromptArg {
                    name: "intent",
                    description: "What the reply should say (e.g. 'accept, propose Tuesday')",
                    required: false,
                },
                PromptArg {
                    name: "tone",
                    description: "e.g. formal, friendly, brief",
                    required: false,
                },
            ],
            render: |_, args| {
                let r = need(args, "ref")?;
                let intent = arg(args, "intent")
                    .map(|i| format!("The reply should: {i}.\n"))
                    .unwrap_or_default();
                let tone =
                    arg(args, "tone").unwrap_or_else(|| "matching the original's tone".into());
                Ok(format!(
                    "Draft a reply to message {r}.\n\n\
                     1. Use `thread` on {r} to understand the whole conversation.\n\
                     2. {intent}Write the reply in the language of the conversation, {tone}, concise, without inventing facts, \
                     dates or commitments I have not given you — leave a clearly marked placeholder instead.\n\
                     3. Show me the draft text, then save it with `compose` action=reply, ref={r}, draft=true \
                     (reply_all only if others in the thread clearly need it). Do not send it."
                ))
            },
        },
        Prompt {
            name: "thread-digest",
            description: "Summarize a conversation: decisions, open questions, next steps",
            args: vec![PromptArg {
                name: "ref",
                description: "Any message of the conversation",
                required: true,
            }],
            render: |_, args| {
                let r = need(args, "ref")?;
                Ok(format!(
                    "Use `thread` on {r} and summarize the conversation for someone who has not read it:\n\
                     - one-paragraph summary\n- decisions made (who, when)\n- open questions and who is expected to answer\n\
                     - next steps with owners and any dates\n- attachments that matter\n\
                     Quote sparingly; refer to messages by sender and date."
                ))
            },
        },
        Prompt {
            name: "cleanup-plan",
            description: "Propose (not perform) an inbox cleanup: archive, unsubscribe candidates, bulk senders",
            args: vec![
                account,
                PromptArg {
                    name: "folder",
                    description: "Folder to review (default inbox)",
                    required: false,
                },
            ],
            render: |app, args| {
                let folder = arg(args, "folder").unwrap_or_else(|| "inbox".into());
                Ok(format!(
                    "Help me clean up the {folder} folder of {}.\n\n\
                     1. Run `insights` report=overview for the folder (since 90d) to find the biggest senders and the mix of \
                     people, lists and automated mail.\n\
                     2. Use `find` with origin=list and origin=automated to sample bulk mail; note senders that offer unsubscribe.\n\
                     3. Propose a plan as a table: sender or pattern, number of messages, suggested action (archive, trash, \
                     unsubscribe, keep) and reason. Never suggest deleting mail from real people.\n\n\
                     Do not change anything yet. After I approve, apply it with `update` in batches and report what changed.",
                    account_hint(app, args)?
                ))
            },
        },
    ]
}

pub fn resources(app: &App) -> Resources {
    let mut fixed = vec![
        (
            "mail://accounts".to_string(),
            "accounts".to_string(),
            "Configured accounts and their permissions".to_string(),
        ),
        (
            "mail://queue".to_string(),
            "queue".to_string(),
            "Scheduled mail waiting to be sent".to_string(),
        ),
    ];
    for id in app.accounts.keys() {
        fixed.push((
            format!("mail://{id}/folders"),
            format!("{id} folders"),
            format!("Folders of {id} with counts"),
        ));
        fixed.push((
            format!("mail://{id}/recent"),
            format!("{id} recent"),
            format!("The 20 newest inbox messages of {id}"),
        ));
    }
    Resources {
        fixed,
        templates: vec![
            (
                "mail://{account}/folders",
                "folders",
                "Folders of an account with message counts",
            ),
            (
                "mail://{account}/recent",
                "recent",
                "The 20 newest inbox messages of an account",
            ),
        ],
        read: |app, uri| Box::pin(read(app, uri)),
    }
}

async fn read(app: Arc<App>, uri: String) -> Result<Option<(String, String)>> {
    let Some(path) = uri.strip_prefix("mail://") else {
        return Ok(None);
    };
    let value = match path {
        "accounts" => json!(
            app.accounts
                .values()
                .map(|c| {
                    let mut allow: Vec<String> = c.cfg.allow.iter().map(|p| format!("{p:?}").to_lowercase()).collect();
                    allow.sort();
                    json!({"id": c.cfg.id, "address": c.cfg.address, "name": c.cfg.display_name, "allow": allow})
                })
                .collect::<Vec<_>>()
        ),
        "queue" => json!(app.queue.list().await?.into_iter().filter(|j| j.status == crate::queue::Status::Pending).collect::<Vec<_>>()),
        _ => {
            let Some((account, what)) = path.split_once('/') else { return Ok(None) };
            let Ok(ctx) = app.account(account) else { return Ok(None) };
            match what {
                "folders" => {
                    let folders = ctx.imap.conn().await?.folders(true).await?;
                    json!(folders.iter().map(|f| json!({
                        "path": f.path, "role": f.role.map(|r| format!("{r:?}").to_lowercase()),
                        "messages": f.messages, "unseen": f.unseen,
                    })).collect::<Vec<_>>())
                }
                "recent" => {
                    let mut conn = ctx.imap.conn().await?;
                    let inbox = conn.folder_for(Role::Inbox).await?.unwrap_or_else(|| "INBOX".into());
                    let (sel, uids) = conn.search(&inbox, "UNDELETED").await?;
                    let newest: Vec<u32> = uids.into_iter().take(20).collect();
                    json!(conn.summaries(&sel, &newest, false).await?)
                }
                _ => return Ok(None),
            }
        }
    };
    Ok(Some((
        "application/json".into(),
        serde_json::to_string_pretty(&value)?,
    )))
}
