//! The `calendar` tool: read invitations in a message, export them, reply.

use super::*;
use crate::app::App;
use crate::config::Permission;
use crate::delivery::{Outgoing, deliver};
use crate::handler;
use crate::ics::{self, Answer, Calendar, Event};
use crate::mail::{Message, MsgRef, calendar_parts};
use crate::mcp::{Tool, ToolOutput};
use crate::smtp::{Draft, build};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "calendar",
        title: "Calendar invitations",
        description: "Work with calendar invitations (iCalendar) inside a message. action=events lists the events with time, \
            place, organizer, attendees and your own response status; export saves the .ics to download_dir (to import into a \
            calendar app); add puts the event into the user's calendar as configured in [server.calendar] (a cancellation \
            removes it again when the calendar is a vdir); respond sends accept/decline/tentative to the organizer as a standard iTIP reply (needs the send \
            permission). With several events in one message, pick one with `uid`."
            .into(),
        input_schema: object(
            json!({
                "ref": s_str("Message containing the invitation"),
                "action": s_enum("What to do", &["events", "export", "add", "respond"], "events"),
                "response": s_enum("respond: your answer", &["accept", "decline", "tentative"], "accept"),
                "comment": s_str("respond: optional note to the organizer"),
                "uid": s_str("Event UID when the message holds several events"),
            }),
            &["ref"],
        ),
        output_schema: None,
        hints: (false, false, false, true),
        handler: handler!(calendar),
    }]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(default = "events")]
    action: String,
    response: Option<String>,
    comment: Option<String>,
    uid: Option<String>,
}
fn events() -> String {
    "events".into()
}

fn describe(ev: &Event, method: Option<&str>, me: &str) -> String {
    let mut t = format!("• {}", ev.summary);
    if let Some(s) = &ev.status {
        let _ = write!(t, " [{s}]");
    }
    if method == Some("CANCEL") {
        t.push_str(" — CANCELLED by the organizer");
    }
    let when = match (&ev.start, &ev.end) {
        (Some(s), Some(e)) => format!("{} → {}", s.display(), e.display()),
        (Some(s), None) => s.display(),
        _ => "time not given".into(),
    };
    let _ = write!(
        t,
        "\n  When: {when}{}",
        if ev.all_day { " (all day)" } else { "" }
    );
    if let Some(r) = &ev.recurrence {
        let _ = write!(t, "\n  Repeats: {r}");
    }
    if let Some(l) = &ev.location {
        let _ = write!(t, "\n  Where: {l}");
    }
    if let Some(o) = &ev.organizer {
        let _ = write!(
            t,
            "\n  Organizer: {}",
            o.name
                .as_ref()
                .map(|n| format!("{n} <{}>", o.email))
                .unwrap_or(o.email.clone())
        );
    }
    if !ev.attendees.is_empty() {
        let list: Vec<String> = ev
            .attendees
            .iter()
            .map(|a| {
                format!(
                    "{} ({})",
                    a.name.clone().unwrap_or(a.email.clone()),
                    a.status.as_deref().unwrap_or("?").to_lowercase()
                )
            })
            .collect();
        let _ = write!(t, "\n  Attendees: {}", list.join(", "));
    }
    if let Some(mine) = ev
        .attendees
        .iter()
        .find(|a| a.email.eq_ignore_ascii_case(me))
    {
        let _ = write!(
            t,
            "\n  Your status: {}",
            mine.status.as_deref().unwrap_or("unknown").to_lowercase()
        );
    }
    if let Some(u) = &ev.url {
        let _ = write!(t, "\n  Link: {u}");
    }
    if let Some(d) = &ev.description {
        let _ = write!(
            t,
            "\n  Notes: {}",
            crate::mail::cap(d.trim(), 1500).replace('\n', "\n    ")
        );
    }
    let _ = write!(t, "\n  uid: {}", ev.uid);
    t
}

async fn calendar(app: Arc<App>, v: Value) -> Result<ToolOutput> {
    let a: Args = args(v)?;
    let r: MsgRef = a.reference.parse()?;
    let ctx = app.account(&r.account)?;
    let (raw, flags) = ctx.imap.conn().await?.fetch_raw(&r).await?;
    let texts = calendar_parts(&raw);
    if texts.is_empty() {
        bail!("no calendar data (text/calendar or .ics) in {r}");
    }
    let cals: Vec<(Calendar, &String)> = texts.iter().map(|t| (ics::parse(t), t)).collect();
    let me = ctx.cfg.address.clone();
    let all: Vec<(&Event, Option<&str>, &String)> = cals
        .iter()
        .flat_map(|(c, t)| c.events.iter().map(move |e| (e, c.method.as_deref(), *t)))
        .collect();
    let pick = || -> Result<(&Event, Option<&str>, &String)> {
        match &a.uid {
            Some(u) => all
                .iter()
                .find(|(e, _, _)| e.uid == *u)
                .copied()
                .ok_or_else(|| anyhow!("no event with uid {u}")),
            None if all.len() == 1 => Ok(all[0]),
            None if all.is_empty() => bail!("the calendar data holds no events"),
            None => bail!("{} events in this message; pass `uid`", all.len()),
        }
    };
    match a.action.as_str() {
        "events" => {
            let method = cals.iter().find_map(|(c, _)| c.method.clone());
            let mut t = match method.as_deref() {
                Some("REQUEST") => "Invitation".to_string(),
                Some("CANCEL") => "Cancellation".to_string(),
                Some("REPLY") => "Response to an invitation".to_string(),
                Some(m) => format!("Calendar data ({m})"),
                None => "Calendar data".to_string(),
            };
            let _ = write!(t, " — {} event(s):\n\n", all.len());
            t.push_str(
                &all.iter()
                    .map(|(e, m, _)| describe(e, *m, &me))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
            let evs: Vec<&Event> = all.iter().map(|x| x.0).collect();
            Ok(ToolOutput::with_json(
                t,
                json!({"method": method, "events": evs}),
            ))
        }
        "export" => {
            let (ev, _, text) = if all.len() <= 1 && texts.len() == 1 {
                (all.first().map(|x| x.0), None, &texts[0])
            } else {
                let (e, m, t) = pick()?;
                (Some(e), m, t)
            };
            let name = format!(
                "{}.ics",
                ev.map(|e| e.summary.as_str()).unwrap_or("invitation")
            );
            let path = super::read::save_download(&app, &name, text.as_bytes()).await?;
            Ok(ToolOutput::with_json(
                format!("Saved {}", path.display()),
                json!({"path": path.display().to_string()}),
            ))
        }
        "add" => {
            let Some(cal) = app.config.server.calendar.as_ref() else {
                bail!(
                    "no calendar is configured; add a [server.calendar] section (open, vdir or command) to the config"
                );
            };
            let (ev, method, text) = pick()?;
            let cancel = method == Some("CANCEL");
            if method == Some("REPLY") {
                bail!("this is someone's answer to an invitation, not an event to add");
            }
            let entry = ics::standalone(text, &ev.uid)
                .ok_or_else(|| anyhow!("event {} has no UID to file it under", ev.summary))?;
            let out =
                crate::oscal::add(cal, &app.config.server.state_dir(), &ev.uid, &entry, cancel)
                    .await?;
            let what = if cancel { "Cancelled" } else { "Added" };
            Ok(ToolOutput::with_json(
                format!("{what} \"{}\": {}", ev.summary, out.describe()),
                json!({"uid": ev.uid, "cancelled": cancel, "result": out.describe()}),
            ))
        }
        "respond" => {
            ctx.cfg.require(Permission::Send)?;
            let answer = match a.response.as_deref().unwrap_or("accept") {
                "accept" => Answer::Accept,
                "decline" => Answer::Decline,
                "tentative" => Answer::Tentative,
                other => bail!("unknown response '{other}' (accept, decline, tentative)"),
            };
            let (ev, method, _) = pick()?;
            match method {
                Some("REQUEST") | None => {}
                Some(m) => bail!("this is a {m}, not an invitation; nothing to respond to"),
            }
            let organizer = ev
                .organizer
                .as_ref()
                .ok_or_else(|| anyhow!("the invitation names no organizer to reply to"))?;
            if organizer.email.eq_ignore_ascii_case(&me) {
                bail!("you are the organizer of this event");
            }
            let original = Message::parse(&r, &raw, flags)?;
            let name = ctx.cfg.display_name.as_deref();
            let ics_text = ics::reply(ev, &me, name, answer, a.comment.as_deref());
            let who = name.unwrap_or(&me);
            let mut body = format!(
                "{who} {} the invitation \"{}\".",
                answer.verb().to_lowercase(),
                ev.summary
            );
            if let Some(c) = a.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                let _ = write!(body, "\n\n{c}");
            }
            let to = match &organizer.name {
                Some(n) => format!("\"{}\" <{}>", n.replace('"', ""), organizer.email),
                None => organizer.email.clone(),
            };
            let mut references = original.references.clone();
            references.extend(original.message_id.clone());
            let draft = Draft {
                to: vec![to],
                subject: format!("{}: {}", answer.verb(), ev.summary),
                text: body,
                in_reply_to: original.message_id.clone(),
                references,
                calendar: Some(("REPLY".into(), ics_text)),
                ..Default::default()
            };
            let (msg, id) = build(&ctx.cfg, &draft, None, false)?;
            let report = deliver(ctx, &Outgoing::from_message(&msg), Some(&r), None).await?;
            Ok(ToolOutput::with_json(
                format!(
                    "{} \"{}\" — reply sent to {}.\n{}",
                    answer.verb(),
                    ev.summary,
                    organizer.email,
                    report.describe()
                ),
                json!({"message_id": id, "response": answer.partstat(), "sent_copy": report.sent_copy}),
            ))
        }
        other => bail!("unknown action '{other}' (events, export, add, respond)"),
    }
}
