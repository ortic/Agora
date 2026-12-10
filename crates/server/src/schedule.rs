//! `/schedule`: a chat whose prompt is sent again and again on a schedule (every 30 minutes, daily
//! at 08:00, on weekdays, on some days of the week), by the server, so it runs with the browser
//! closed and across restarts. The schedule is part of the chat's settings (`settings.schedule`);
//! every run is a message of the person in that chat, answered with the chat's model, tools and
//! settings like any other.

use std::str::FromStr;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Datelike, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::{Client, CurrentUser, User};
use crate::error::{ApiError, ApiResult};
use crate::routes::chats;

/// Where a chat keeps its schedule in its settings.
pub const KEY: &str = "schedule";
/// The shortest time between two runs.
const MIN_EVERY_MINUTES: u32 = 5;
const MAX_EVERY_MINUTES: u32 = 30 * 24 * 60;
/// Chats with a schedule a person may have.
const MAX_PER_USER: i64 = 25;
const MAX_PROMPT_CHARS: usize = 20_000;
/// How often the server looks for schedules that are due.
const TICK: Duration = Duration::from_secs(20);

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    /// What is sent at every run.
    pub prompt: String,
    /// How it was described to the person ("daily at 08:00").
    pub label: String,
    /// Minutes between runs (a schedule by interval).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_minutes: Option<u32>,
    /// Or: the days of the week (0 = Monday) …
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<u8>,
    /// … and the time of day (`HH:MM`), in `tz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The person's time zone (IANA name).
    pub tz: String,
    /// When it runs next.
    pub next: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<DateTime<Utc>>,
    /// Why the last run didn't happen or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// When a schedule runs.
#[derive(Debug, Clone, PartialEq)]
enum When {
    Every(u32),
    At { days: Vec<u8>, time: NaiveTime },
}

fn day_of(s: &str) -> Option<u8> {
    let i = match s.to_ascii_lowercase().as_str() {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    };
    Some(i)
}

/// `8`, `08:30`, `8.30`, `8am`, `5:30pm`, `17h`.
fn time_of(s: &str) -> Option<NaiveTime> {
    let s = s.to_ascii_lowercase();
    let (s, pm) = if let Some(x) = s.strip_suffix("pm") {
        (x, Some(true))
    } else if let Some(x) = s.strip_suffix("am") {
        (x, Some(false))
    } else {
        (s.strip_suffix('h').unwrap_or(&s), None)
    };
    let (h, m) = match s.split_once([':', '.']) {
        Some((h, m)) if m.len() == 2 => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        Some(_) => return None,
        None => (s.parse::<u32>().ok()?, 0),
    };
    let h = match pm {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// `30m`, `2h`, `1d`, `90` (minutes), or a number and a unit as two words.
fn minutes_of(n: &str, unit: Option<&str>) -> Option<(u32, bool)> {
    let split = n.find(|c: char| !c.is_ascii_digit()).unwrap_or(n.len());
    let (num, attached) = n.split_at(split);
    let value: u32 = if num.is_empty() { 1 } else { num.parse().ok()? };
    let (unit, used_next) = if attached.is_empty() { (unit.unwrap_or("m"), unit.is_some()) } else { (attached, false) };
    let per = match unit.to_ascii_lowercase().as_str() {
        "m" | "min" | "mins" | "minute" | "minutes" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60,
        "d" | "day" | "days" => 24 * 60,
        _ => return None,
    };
    Some((value.checked_mul(per)?, used_next))
}

/// Splits `<when> <prompt>` into the schedule and what is sent.
fn parse(text: &str) -> Result<(When, String), String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
    let first = lower.first().map(String::as_str).unwrap_or("");
    let mut i;
    let when = match first {
        "" => return Err("say when, e.g. /schedule daily 08:00 <what to send>".into()),
        "hourly" => {
            i = 1;
            When::Every(60)
        }
        "every" => {
            let n = lower.get(1).ok_or("every how often? e.g. every 30m or every 2h")?;
            // `every day 08:00` / `every monday 9:00` read like the days below
            if n == "day" || day_of(n).is_some() || n == "weekday" {
                return parse(&words[1..].join(" ").replacen("day", "daily", usize::from(n == "day")).replacen("weekday", "weekdays", 1));
            }
            let (m, used_next) = minutes_of(n, lower.get(2).map(String::as_str)).ok_or("every how often? e.g. every 30m, every 2h or every 1d")?;
            i = if used_next { 3 } else { 2 };
            When::Every(m)
        }
        _ => {
            let days: Vec<u8> = match first {
                "daily" | "day" => (0..7).collect(),
                "weekdays" | "weekday" => (0..5).collect(),
                "weekends" | "weekend" => vec![5, 6],
                "weekly" => {
                    let d = lower.get(1).and_then(|d| day_of(d)).ok_or("weekly on which day? e.g. weekly mon 09:00")?;
                    vec![d]
                }
                list => {
                    let mut d: Vec<u8> = list.split(',').filter(|s| !s.is_empty()).map(day_of).collect::<Option<_>>().ok_or_else(|| {
                        format!("unknown schedule \"{}\": use every 30m, hourly, daily 08:00, weekdays 08:00, weekends 10:00 or mon,thu 09:30", words[0])
                    })?;
                    d.sort_unstable();
                    d.dedup();
                    d
                }
            };
            i = if first == "weekly" { 2 } else { 1 };
            if lower.get(i).is_some_and(|w| w == "at") {
                i += 1;
            }
            let time = lower.get(i).and_then(|t| time_of(t)).ok_or("at what time? e.g. daily 08:00")?;
            i += 1;
            When::At { days, time }
        }
    };
    if let When::Every(m) = when
        && !(MIN_EVERY_MINUTES..=MAX_EVERY_MINUTES).contains(&m)
    {
        return Err(format!("between every {MIN_EVERY_MINUTES} minutes and every 30 days"));
    }
    // the prompt as it was typed (line breaks included): what follows the schedule's words
    let mut rest = text.trim_start();
    for _ in 0..i {
        rest = rest.trim_start_matches(|c: char| !c.is_whitespace()).trim_start();
    }
    let prompt = rest.trim_end().to_string();
    if prompt.is_empty() {
        return Err("say what to send, e.g. /schedule daily 08:00 Summarize what is new".into());
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(format!("the prompt is too long (at most {MAX_PROMPT_CHARS} characters)"));
    }
    Ok((when, prompt))
}

fn label(when: &When) -> String {
    match when {
        When::Every(m) if m % (24 * 60) == 0 => match m / (24 * 60) {
            1 => "every day".into(),
            d => format!("every {d} days"),
        },
        When::Every(m) if m % 60 == 0 => match m / 60 {
            1 => "hourly".into(),
            h => format!("every {h} hours"),
        },
        When::Every(m) => format!("every {m} minutes"),
        When::At { days, time } => {
            let t = time.format("%H:%M");
            match days.as_slice() {
                [0, 1, 2, 3, 4, 5, 6] => format!("daily at {t}"),
                [0, 1, 2, 3, 4] => format!("weekdays at {t}"),
                [5, 6] => format!("weekends at {t}"),
                d => format!("{} at {t}", d.iter().map(|&d| DAYS[d as usize]).collect::<Vec<_>>().join(", ")),
            }
        }
    }
}

impl Schedule {
    fn when(&self) -> When {
        match (self.every_minutes, self.at.as_deref().and_then(|t| NaiveTime::parse_from_str(t, "%H:%M").ok())) {
            (Some(m), _) => When::Every(m.max(MIN_EVERY_MINUTES)),
            (None, Some(time)) => When::At { days: self.days.clone(), time },
            (None, None) => When::Every(24 * 60),
        }
    }

    /// The run after `now` (runs missed while the server was down aren't made up for).
    fn following(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        next_run(&self.when(), &self.tz.parse().unwrap_or(Tz::UTC), self.next, now)
    }
}

/// The first run after `now`: by interval counted on from `prev`, else on the next day and time.
fn next_run(when: &When, tz: &Tz, prev: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    match when {
        When::Every(m) => {
            let step = chrono::Duration::minutes(i64::from(*m));
            if prev > now {
                return prev;
            }
            let missed = (now - prev).num_seconds() / step.num_seconds() + 1;
            prev + step * missed as i32
        }
        When::At { days, time } => {
            let today = now.with_timezone(tz).date_naive();
            for d in 0..=8 {
                let date = today + chrono::Days::new(d);
                if !days.contains(&(date.weekday().num_days_from_monday() as u8)) {
                    continue;
                }
                let local = date.and_time(*time);
                // a time skipped by a change to summer time: an hour later
                let at = tz.from_local_datetime(&local).earliest().or_else(|| tz.from_local_datetime(&(local + chrono::Duration::hours(1))).earliest());
                if let Some(at) = at.map(|a| a.with_timezone(&Utc)).filter(|a| *a > now) {
                    return at;
                }
            }
            now + chrono::Duration::days(1)
        }
    }
}

/// What the chat list and the chat page show of a schedule.
pub fn summary(v: &Value) -> Value {
    json!({ "label": v["label"], "next": v["next"], "prompt": v["prompt"], "tz": v["tz"], "lastRun": v["lastRun"], "lastError": v["lastError"] })
}

// ---- routes --------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SetSchedule {
    /// `<when> <prompt>`, as typed after `/schedule`
    text: String,
    /// the person's time zone (IANA name), for times of day
    tz: Option<String>,
}

/// `PUT /api/chats/{id}/schedule`: the chat's prompt runs on a schedule (replacing its schedule).
pub async fn set(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: Client,
    Path(id): Path<Uuid>,
    Json(req): Json<SetSchedule>,
) -> ApiResult<Json<Value>> {
    let chat = chats::own_chat(&state, &user, id).await?;
    let (when, prompt) = parse(&req.text).map_err(ApiError::bad)?;
    let tz_name = req.tz.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("UTC");
    let tz = Tz::from_str(tz_name).map_err(|_| ApiError::bad(format!("unknown time zone {tz_name}")))?;
    if chat.settings.get(KEY).is_none() {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM chats WHERE user_id = $1 AND deleted_at IS NULL AND settings ? 'schedule'")
            .bind(user.id)
            .fetch_one(&state.db)
            .await?;
        if n >= MAX_PER_USER {
            return Err(ApiError::bad(format!("you have {n} scheduled chats already, the most there may be: remove one first")));
        }
    }
    let now = Utc::now();
    let (every_minutes, days, at) = match &when {
        When::Every(m) => (Some(*m), vec![], None),
        When::At { days, time } => (None, days.clone(), Some(time.format("%H:%M").to_string())),
    };
    // an interval starts counting now; the first run is one interval away
    let first = match when {
        When::Every(m) => now + chrono::Duration::minutes(i64::from(m)),
        _ => next_run(&when, &tz, now, now),
    };
    let s = Schedule { prompt, label: label(&when), every_minutes, days, at, tz: tz.name().to_string(), next: first, last_run: None, last_error: None };
    let v = serde_json::to_value(&s).map_err(|e| ApiError::Internal(e.into()))?;
    sqlx::query("UPDATE chats SET settings = jsonb_set(settings, '{schedule}', $2) WHERE id = $1").bind(id).bind(&v).execute(&state.db).await?;
    crate::audit::log(
        &state,
        Some(&user),
        Some(&client),
        "chat.schedule_set",
        Some(("chat", id.to_string())),
        json!({ "schedule": s.label, "tz": s.tz, "next": s.next, "chars": s.prompt.chars().count() }),
    )
    .await;
    Ok(Json(summary(&v)))
}

/// `DELETE /api/chats/{id}/schedule`: the chat runs no more.
pub async fn remove(State(state): State<AppState>, CurrentUser(user): CurrentUser, client: Client, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    let chat = chats::own_chat(&state, &user, id).await?;
    if let Some(s) = chat.settings.get(KEY) {
        sqlx::query("UPDATE chats SET settings = settings - 'schedule' WHERE id = $1").bind(id).execute(&state.db).await?;
        crate::audit::log(&state, Some(&user), Some(&client), "chat.schedule_removed", Some(("chat", id.to_string())), json!({ "schedule": s["label"] })).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- running -------------------------------------------------------------------------------

/// Looks for schedules that are due, every few seconds.
pub fn spawn(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            if let Err(e) = tick(&state).await {
                tracing::warn!("schedules: {e}");
            }
        }
    });
}

async fn tick(state: &AppState) -> ApiResult<()> {
    let due: Vec<(Uuid, Uuid, Value)> = sqlx::query_as(
        "SELECT c.id, c.user_id, c.settings->'schedule' FROM chats c JOIN users u ON u.id = c.user_id
          WHERE c.deleted_at IS NULL AND u.status = 'active' AND c.settings ? 'schedule'
            AND (c.settings->'schedule'->>'next')::timestamptz <= now()",
    )
    .fetch_all(&state.db)
    .await?;
    for (chat_id, user_id, old) in due {
        let Ok(mut s) = serde_json::from_value::<Schedule>(old.clone()) else {
            tracing::warn!(chat = %chat_id, "a schedule that can't be read: removed");
            sqlx::query("UPDATE chats SET settings = settings - 'schedule' WHERE id = $1").bind(chat_id).execute(&state.db).await?;
            continue;
        };
        let now = Utc::now();
        s.next = s.following(now);
        s.last_run = Some(now);
        s.last_error = None;
        // the run is this replica's only if the schedule is still the one it read
        let claimed = sqlx::query("UPDATE chats SET settings = jsonb_set(settings, '{schedule}', $2) WHERE id = $1 AND settings->'schedule' = $3")
            .bind(chat_id)
            .bind(serde_json::to_value(&s).unwrap_or_default())
            .bind(&old)
            .execute(&state.db)
            .await?
            .rows_affected();
        if claimed != 1 {
            continue;
        }
        if let Err(e) = run(state, chat_id, user_id, &s.prompt).await {
            tracing::warn!(chat = %chat_id, "a scheduled run didn't happen: {e}");
            let _ = sqlx::query(
                "UPDATE chats SET settings = jsonb_set(settings, '{schedule,lastError}', to_jsonb($2::text)) WHERE id = $1 AND settings ? 'schedule'",
            )
            .bind(chat_id)
            .bind(e.to_string())
            .execute(&state.db)
            .await;
        }
    }
    Ok(())
}

/// One run: the prompt, sent at the chat's end.
async fn run(state: &AppState, chat_id: Uuid, user_id: Uuid, prompt: &str) -> ApiResult<()> {
    let chat = chats::load_chat(state, chat_id).await?;
    let parent = match chat.leaf_id {
        Some(leaf) => {
            let m = chats::load_message(state, leaf).await?;
            if m.status == "streaming" {
                return Err(ApiError::Conflict("skipped: an answer was still being written".into()));
            }
            if m.role != "assistant" {
                return Err(ApiError::Conflict("skipped: the chat ends with a message without an answer".into()));
            }
            Some(leaf)
        }
        None => None,
    };
    let user: User = sqlx::query_as("SELECT id, email, name, role, status FROM users WHERE id = $1").bind(user_id).fetch_one(&state.db).await?;
    if !chats::send_unattended(state, user, Client::default(), &chat, parent, prompt, "schedule", None).await? {
        return Err(ApiError::Conflict("skipped: the chat went on at the same moment".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn parses_schedules() {
        assert_eq!(parse("every 30m check the build"), Ok((When::Every(30), "check the build".into())));
        assert_eq!(parse("every 2 hours look"), Ok((When::Every(120), "look".into())));
        assert_eq!(parse("hourly ping").unwrap().0, When::Every(60));
        assert_eq!(parse("daily 08:00 news").unwrap(), (When::At { days: (0..7).collect(), time: t(8, 0) }, "news".into()));
        assert_eq!(parse("every day at 7am news").unwrap().0, When::At { days: (0..7).collect(), time: t(7, 0) });
        assert_eq!(parse("weekdays at 5:30pm wrap up").unwrap(), (When::At { days: (0..5).collect(), time: t(17, 30) }, "wrap up".into()));
        assert_eq!(parse("weekly fri 16 report").unwrap().0, When::At { days: vec![4], time: t(16, 0) });
        assert_eq!(parse("thu,mon 9.30 standup").unwrap().0, When::At { days: vec![0, 3], time: t(9, 30) });
        assert_eq!(parse("every monday 9:00 plan").unwrap().0, When::At { days: vec![0], time: t(9, 0) });
        assert_eq!(parse("daily 8:00 line one\n\nline  two").unwrap().1, "line one\n\nline  two");
        assert!(parse("every 1m too often").is_err());
        assert!(parse("daily news").is_err());
        assert!(parse("daily 25:00 x").is_err());
        assert!(parse("sometimes 8:00 x").is_err());
        assert!(parse("daily 08:00").is_err());
    }

    #[test]
    fn labels() {
        assert_eq!(label(&When::Every(60)), "hourly");
        assert_eq!(label(&When::Every(90)), "every 90 minutes");
        assert_eq!(label(&When::Every(1440)), "every day");
        assert_eq!(label(&When::At { days: vec![0, 3], time: t(9, 30) }), "Mon, Thu at 09:30");
        assert_eq!(label(&When::At { days: (0..5).collect(), time: t(8, 0) }), "weekdays at 08:00");
    }

    #[test]
    fn next_runs() {
        let tz: Tz = "Europe/Zurich".parse().unwrap();
        let utc = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        // Saturday 2026-12-05 10:00 in Zurich (09:00 UTC): weekdays at 08:00 → Monday 07:00 UTC
        let now = utc("2026-12-05T09:00:00Z");
        assert_eq!(next_run(&When::At { days: (0..5).collect(), time: t(8, 0) }, &tz, now, now), utc("2026-12-07T07:00:00Z"));
        // later today
        assert_eq!(next_run(&When::At { days: (0..7).collect(), time: t(18, 0) }, &tz, now, now), utc("2026-12-05T17:00:00Z"));
        // summer time
        let june = utc("2026-06-01T12:00:00Z");
        assert_eq!(next_run(&When::At { days: (0..7).collect(), time: t(8, 0) }, &tz, june, june), utc("2026-06-02T06:00:00Z"));
        // an interval keeps its cadence and skips what was missed
        let prev = utc("2026-12-05T08:00:00Z");
        assert_eq!(next_run(&When::Every(30), &tz, prev, utc("2026-12-05T08:00:10Z")), utc("2026-12-05T08:30:00Z"));
        assert_eq!(next_run(&When::Every(30), &tz, prev, utc("2026-12-05T09:40:00Z")), utc("2026-12-05T10:00:00Z"));
    }
}
