//! Minimal iCalendar (RFC 5545) reader for invitations, and RFC 5546 replies.

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Serialize;
use std::collections::HashMap;

/// One content line: NAME;PARAM=V;...:VALUE
#[derive(Debug, Clone)]
pub struct Prop {
    pub name: String,
    pub params: HashMap<String, String>,
    pub value: String,
}

impl Prop {
    pub fn param(&self, k: &str) -> Option<&str> {
        self.params.get(k).map(String::as_str)
    }
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let l = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = l.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(cont);
            continue;
        }
        if !l.is_empty() {
            lines.push(l.to_string());
        }
    }
    lines
}

fn parse_line(line: &str) -> Option<Prop> {
    // Split at the first ':' that is not inside a quoted parameter value.
    let mut in_quotes = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = Vec::new();
    let mut cur = String::new();
    in_quotes = false;
    for c in head.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    let name = parts.first()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let params = parts[1..]
        .iter()
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.to_string()))
        })
        .collect();
    Some(Prop {
        name,
        params,
        value: value.to_string(),
    })
}

/// TEXT value unescaping.
pub fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// Windows zone names some clients put in TZID, for the zones seen most.
fn windows_zone(name: &str) -> Option<&'static str> {
    Some(match name {
        "W. Europe Standard Time" => "Europe/Berlin",
        "Central Europe Standard Time" => "Europe/Budapest",
        "Romance Standard Time" => "Europe/Paris",
        "Central European Standard Time" => "Europe/Warsaw",
        "GMT Standard Time" => "Europe/London",
        "GTB Standard Time" => "Europe/Bucharest",
        "FLE Standard Time" => "Europe/Kiev",
        "Russian Standard Time" => "Europe/Moscow",
        "Eastern Standard Time" => "America/New_York",
        "Central Standard Time" => "America/Chicago",
        "Mountain Standard Time" => "America/Denver",
        "Pacific Standard Time" => "America/Los_Angeles",
        "India Standard Time" => "Asia/Kolkata",
        "China Standard Time" => "Asia/Shanghai",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "AUS Eastern Standard Time" => "Australia/Sydney",
        "UTC" | "Coordinated Universal Time" => "UTC",
        _ => return None,
    })
}

fn zone(tzid: &str) -> Option<chrono_tz::Tz> {
    let t = tzid.trim_matches('"');
    // Some producers prefix a path like "/mozilla.org/20070129_1/Europe/Berlin".
    let candidates = [
        Some(t),
        windows_zone(t),
        t.rsplit_once('/').and_then(|_| t.splitn(2, '/').last()),
    ];
    for c in candidates.into_iter().flatten() {
        if let Ok(z) = c.parse::<chrono_tz::Tz>() {
            return Some(z);
        }
    }
    // Last two path segments, e.g. ".../Europe/Berlin".
    let segs: Vec<&str> = t.split('/').collect();
    if segs.len() >= 2 {
        let tail = segs[segs.len() - 2..].join("/");
        if let Ok(z) = tail.parse::<chrono_tz::Tz>() {
            return Some(z);
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum When {
    /// All-day: a calendar date.
    Date(NaiveDate),
    /// A resolved instant.
    Instant(DateTime<Utc>),
    /// Local time whose zone could not be resolved (floating or unknown TZID).
    Local {
        local: NaiveDateTime,
        tzid: Option<String>,
    },
}

impl When {
    pub fn display(&self) -> String {
        match self {
            When::Date(d) => d.to_string(),
            When::Instant(t) => t.to_rfc3339(),
            When::Local { local, tzid } => format!(
                "{} {}",
                local.format("%Y-%m-%d %H:%M"),
                tzid.as_deref().unwrap_or("(floating)")
            ),
        }
    }
}

fn parse_when(p: &Prop) -> Option<When> {
    let v = p.value.trim();
    if p.param("VALUE") == Some("DATE") || (v.len() == 8 && v.chars().all(|c| c.is_ascii_digit())) {
        return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(When::Date);
    }
    if let Some(u) = v.strip_suffix('Z') {
        return NaiveDateTime::parse_from_str(u, "%Y%m%dT%H%M%S")
            .ok()
            .map(|n| When::Instant(n.and_utc()));
    }
    let local = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    let tzid = p.param("TZID").map(|s| s.trim_matches('"').to_string());
    if let Some(z) = tzid.as_deref().and_then(zone)
        && let Some(t) = z.from_local_datetime(&local).earliest()
    {
        return Some(When::Instant(t.with_timezone(&Utc)));
    }
    Some(When::Local { local, tzid })
}

/// RFC 5545 DURATION like P1D, PT1H30M, P2W, -PT15M.
pub fn parse_duration(v: &str) -> Option<chrono::Duration> {
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let v = v.strip_prefix('P')?;
    let mut total = chrono::Duration::zero();
    let mut num = String::new();
    let mut in_time = false;
    for c in v.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' => in_time = true,
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match (c, in_time) {
                    ('W', false) => chrono::Duration::weeks(n),
                    ('D', false) => chrono::Duration::days(n),
                    ('H', true) => chrono::Duration::hours(n),
                    ('M', true) => chrono::Duration::minutes(n),
                    ('S', true) => chrono::Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    if !num.is_empty() {
        return None;
    }
    Some(if neg { -total } else { total })
}

#[derive(Debug, Clone, Serialize)]
pub struct Person {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

fn person(p: &Prop) -> Person {
    let v = p.value.trim();
    let email = v
        .strip_prefix("mailto:")
        .or_else(|| v.strip_prefix("MAILTO:"))
        .unwrap_or(v)
        .to_string();
    Person {
        name: p
            .param("CN")
            .map(|s| s.trim_matches('"').to_string())
            .filter(|s| !s.is_empty()),
        email,
        status: p.param("PARTSTAT").map(str::to_ascii_uppercase),
        role: p.param("ROLE").map(str::to_ascii_uppercase),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub uid: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<When>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<When>,
    pub all_day: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub sequence: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recurrence_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Original lines needed to build a reply that matches the event.
    #[serde(skip)]
    pub raw: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Calendar {
    /// iTIP method: REQUEST, CANCEL, REPLY, PUBLISH...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub events: Vec<Event>,
}

pub fn parse(text: &str) -> Calendar {
    let mut method = None;
    let mut events = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cur: Option<(Vec<Prop>, Vec<String>)> = None;
    for line in unfold(text) {
        let Some(p) = parse_line(&line) else { continue };
        match p.name.as_str() {
            "BEGIN" => {
                let comp = p.value.trim().to_ascii_uppercase();
                // Only top-level events; alarms etc. nested inside are skipped.
                if comp == "VEVENT" && cur.is_none() {
                    cur = Some((Vec::new(), Vec::new()));
                }
                stack.push(comp);
            }
            "END" => {
                let comp = stack.pop().unwrap_or_default();
                if comp == "VEVENT"
                    && !stack.iter().any(|c| c == "VEVENT")
                    && let Some((props, raw)) = cur.take()
                {
                    events.push(build_event(&props, raw));
                }
            }
            "METHOD" if stack.len() == 1 => method = Some(p.value.trim().to_ascii_uppercase()),
            _ => {
                if stack.last().map(String::as_str) == Some("VEVENT")
                    && let Some((props, raw)) = cur.as_mut()
                {
                    raw.push(line.clone());
                    props.push(p);
                }
            }
        }
    }
    Calendar { method, events }
}

fn build_event(props: &[Prop], raw: Vec<String>) -> Event {
    let get = |n: &str| props.iter().find(|p| p.name == n);
    let text = |n: &str| {
        get(n)
            .map(|p| unescape(&p.value))
            .filter(|s| !s.trim().is_empty())
    };
    let start = get("DTSTART").and_then(parse_when);
    let end = get("DTEND").and_then(parse_when).or_else(|| {
        let d = parse_duration(get("DURATION")?.value.trim())?;
        Some(match start.as_ref()? {
            When::Date(x) => When::Date(*x + d),
            When::Instant(x) => When::Instant(*x + d),
            When::Local { local, tzid } => When::Local {
                local: *local + d,
                tzid: tzid.clone(),
            },
        })
    });
    Event {
        uid: get("UID")
            .map(|p| p.value.trim().to_string())
            .unwrap_or_default(),
        summary: text("SUMMARY").unwrap_or_else(|| "(no title)".into()),
        all_day: matches!(start, Some(When::Date(_))),
        start,
        end,
        location: text("LOCATION"),
        description: text("DESCRIPTION"),
        organizer: get("ORGANIZER").map(person),
        attendees: props
            .iter()
            .filter(|p| p.name == "ATTENDEE")
            .map(person)
            .collect(),
        status: get("STATUS").map(|p| p.value.trim().to_ascii_uppercase()),
        sequence: get("SEQUENCE")
            .and_then(|p| p.value.trim().parse().ok())
            .unwrap_or(0),
        recurrence: get("RRULE").map(|p| p.value.trim().to_string()),
        recurrence_id: get("RECURRENCE-ID").map(|p| p.value.trim().to_string()),
        url: get("URL").map(|p| p.value.trim().to_string()),
        raw,
    }
}

/// Fold to 75 octets per line (RFC 5545 §3.1), never splitting a UTF-8 char.
pub fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Accept,
    Decline,
    Tentative,
}

impl Answer {
    pub fn partstat(self) -> &'static str {
        match self {
            Answer::Accept => "ACCEPTED",
            Answer::Decline => "DECLINED",
            Answer::Tentative => "TENTATIVE",
        }
    }
    pub fn verb(self) -> &'static str {
        match self {
            Answer::Accept => "Accepted",
            Answer::Decline => "Declined",
            Answer::Tentative => "Tentatively accepted",
        }
    }
}

fn param_value(v: &str) -> String {
    if v.contains([':', ';', ',']) {
        format!("\"{}\"", v.replace('"', "'"))
    } else {
        v.to_string()
    }
}

/// A standalone calendar holding the event(s) with `uid` (the master and any
/// overridden occurrences) plus the time zones they use, without an iTIP
/// METHOD, so calendar stores treat it as an entry rather than a message.
/// For an invitation from `me`'s point of view, set its own PARTSTAT.
pub fn standalone(text: &str, uid: &str) -> Option<String> {
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut cur: Option<(String, Vec<String>, bool)> = None; // (component, lines, keep)
    let mut depth = 0usize;
    for line in unfold(text) {
        let Some(p) = parse_line(&line) else { continue };
        let comp = p.value.trim().to_ascii_uppercase();
        match p.name.as_str() {
            "BEGIN" => {
                depth += 1;
                if depth == 2 && (comp == "VEVENT" || comp == "VTIMEZONE") {
                    cur = Some((comp.clone(), Vec::new(), comp == "VTIMEZONE"));
                }
                if let Some((_, l, _)) = cur.as_mut() {
                    l.push(line);
                }
            }
            "END" => {
                if let Some((_, l, _)) = cur.as_mut() {
                    l.push(line);
                }
                if depth == 2
                    && let Some((_, l, keep)) = cur.take()
                    && keep
                {
                    blocks.push(l);
                }
                depth = depth.saturating_sub(1);
            }
            _ => {
                if let Some((c, l, keep)) = cur.as_mut() {
                    if depth == 2 && c == "VEVENT" && p.name == "UID" && p.value.trim() == uid {
                        *keep = true;
                    }
                    l.push(line);
                }
            }
        }
    }
    if !blocks.iter().any(|b| {
        b.first()
            .is_some_and(|l| l.eq_ignore_ascii_case("BEGIN:VEVENT"))
    }) {
        return None;
    }
    let mut s = String::new();
    for l in [
        "BEGIN:VCALENDAR",
        "PRODID:-//rust-mailcp//EN",
        "VERSION:2.0",
    ] {
        s.push_str(&fold(l));
    }
    for l in blocks.iter().flatten() {
        s.push_str(&fold(l));
    }
    s.push_str(&fold("END:VCALENDAR"));
    Some(s)
}

/// An iTIP REPLY for `ev` from `me`. Copies the lines that identify the
/// event (UID, DTSTART, RECURRENCE-ID, SEQUENCE, ORGANIZER) unchanged.
pub fn reply(
    ev: &Event,
    me_email: &str,
    me_name: Option<&str>,
    answer: Answer,
    comment: Option<&str>,
) -> String {
    let mut s = String::new();
    for l in [
        "BEGIN:VCALENDAR",
        "PRODID:-//rust-mailcp//EN",
        "VERSION:2.0",
        "METHOD:REPLY",
        "BEGIN:VEVENT",
    ] {
        s.push_str(&fold(l));
    }
    let keep = [
        "UID",
        "DTSTART",
        "DTEND",
        "DURATION",
        "RECURRENCE-ID",
        "SEQUENCE",
        "ORGANIZER",
        "SUMMARY",
    ];
    for l in &ev.raw {
        if let Some(p) = parse_line(l)
            && keep.contains(&p.name.as_str())
        {
            s.push_str(&fold(l));
        }
    }
    s.push_str(&fold(&format!(
        "DTSTAMP:{}",
        Utc::now().format("%Y%m%dT%H%M%SZ")
    )));
    let mut att = format!("ATTENDEE;PARTSTAT={}", answer.partstat());
    if let Some(n) = me_name {
        att.push_str(&format!(";CN={}", param_value(n)));
    }
    att.push_str(&format!(":mailto:{me_email}"));
    s.push_str(&fold(&att));
    if let Some(c) = comment.filter(|c| !c.trim().is_empty()) {
        s.push_str(&fold(&format!("COMMENT:{}", escape(c))));
    }
    for l in ["END:VEVENT", "END:VCALENDAR"] {
        s.push_str(&fold(l));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:abc-123\r\nSEQUENCE:2\r\nSUMMARY:Planning\\, Q3\r\nDESCRIPTION:Line one\\nLine two\r\nDTSTART;TZID=W. Europe Standard Time:20260715T100000\r\nDURATION:PT1H30M\r\nLOCATION:Room 4\r\nORGANIZER;CN=\"Ann: Boss\":mailto:ann@x.org\r\nATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION;ROLE=REQ-PARTICIPANT;RSVP=TRUE:mailto:me@\r\n example.com\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nDESCRIPTION:alarm\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn invite() {
        let c = parse(INVITE);
        assert_eq!(c.method.as_deref(), Some("REQUEST"));
        assert_eq!(c.events.len(), 1);
        let e = &c.events[0];
        assert_eq!(e.summary, "Planning, Q3");
        assert_eq!(e.description.as_deref(), Some("Line one\nLine two"));
        assert_eq!(
            e.start,
            Some(When::Instant("2026-07-15T08:00:00Z".parse().unwrap()))
        );
        assert_eq!(
            e.end,
            Some(When::Instant("2026-07-15T09:30:00Z".parse().unwrap()))
        );
        assert_eq!(
            e.organizer.as_ref().unwrap().name.as_deref(),
            Some("Ann: Boss")
        );
        assert_eq!(e.attendees[0].email, "me@example.com");
        assert_eq!(e.attendees[0].status.as_deref(), Some("NEEDS-ACTION"));
        assert_eq!(e.sequence, 2);
    }

    #[test]
    fn all_day_and_floating() {
        let c = parse(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20260101\nDTEND;VALUE=DATE:20260102\nEND:VEVENT\nBEGIN:VEVENT\nUID:2\nDTSTART;TZID=Mars/Olympus:20260101T090000\nEND:VEVENT\nEND:VCALENDAR",
        );
        assert!(c.events[0].all_day);
        assert_eq!(c.events[0].start.as_ref().unwrap().display(), "2026-01-01");
        assert!(matches!(c.events[1].start, Some(When::Local { .. })));
        assert_eq!(c.events[1].summary, "(no title)");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("P1W"), Some(chrono::Duration::weeks(1)));
        assert_eq!(parse_duration("P1DT2H"), Some(chrono::Duration::hours(26)));
        assert_eq!(
            parse_duration("-PT15M"),
            Some(chrono::Duration::minutes(-15))
        );
        assert_eq!(parse_duration("PT5"), None);
        assert_eq!(parse_duration("1H"), None);
    }

    #[test]
    fn reply_round_trip() {
        let e = &parse(INVITE).events[0];
        let r = reply(
            e,
            "me@example.com",
            Some("Me, Myself"),
            Answer::Accept,
            Some("See you; bring slides"),
        );
        assert!(r.lines().all(|l| l.len() <= 75));
        let back = parse(&r);
        assert_eq!(back.method.as_deref(), Some("REPLY"));
        let ev = &back.events[0];
        assert_eq!(ev.uid, "abc-123");
        assert_eq!(ev.sequence, 2);
        assert_eq!(ev.start, e.start);
        assert_eq!(ev.attendees.len(), 1);
        assert_eq!(ev.attendees[0].status.as_deref(), Some("ACCEPTED"));
        assert_eq!(ev.attendees[0].name.as_deref(), Some("Me, Myself"));
        assert!(r.contains("COMMENT:See you\\; bring slides"));
        assert!(!r.contains("VALARM"));
    }

    #[test]
    fn folding_respects_utf8() {
        let long = format!("SUMMARY:{}", "ü".repeat(60));
        let f = fold(&long);
        assert!(f.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(unfold(&f)[0], long);
    }

    #[test]
    fn standalone_keeps_event_and_zones() {
        let text = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nPRODID:x\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Zurich\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:a@x\r\nSUMMARY:A\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:b@x\r\nSUMMARY:B\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let out = standalone(text, "a@x").unwrap();
        assert!(!out.contains("METHOD"));
        assert!(out.contains("TZID:Europe/Zurich"));
        assert!(out.contains("SUMMARY:A"));
        assert!(out.contains("BEGIN:VALARM"));
        assert!(!out.contains("SUMMARY:B"));
        let c = parse(&out);
        assert_eq!(c.events.len(), 1);
        assert!(standalone(text, "zzz").is_none());
    }
}
