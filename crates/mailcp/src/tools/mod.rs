//! MCP tool definitions. Each submodule contributes tools; handlers stay thin
//! and delegate to the IMAP/SMTP layers.

pub mod calendar;
pub mod insights;
pub mod read;
pub mod schedule;
pub mod search;
pub mod watch;
pub mod write;

use crate::mcp::Tool;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub fn all() -> Vec<Tool> {
    let mut v = Vec::new();
    v.extend(read::tools());
    v.extend(write::tools());
    v.extend(schedule::tools());
    v.extend(insights::tools());
    v.extend(calendar::tools());
    v.extend(search::tools());
    v.extend(watch::tools());
    v
}

/// Deserialize tool arguments with a readable error.
pub fn args<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| anyhow!("invalid arguments: {e}"))
}

/// Wrap a handler body into the boxed-future form the registry stores.
#[macro_export]
macro_rules! handler {
    ($f:path) => {
        |app, v| Box::pin($f(app, v))
    };
}

/// Accept `YYYY-MM-DD`, RFC 3339, or a relative age like `3d`, `2w`, `6m`, `1y`, `12h`.
pub fn parse_when(s: &str) -> Result<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Ok(d.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).expect("midnight").and_utc());
    }
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().with_context(|| {
        format!("unrecognised date '{s}' (use YYYY-MM-DD, RFC 3339, or e.g. 7d)")
    })?;
    let delta = match unit.trim() {
        "h" => Duration::hours(n),
        "d" => Duration::days(n),
        "w" => Duration::weeks(n),
        "m" => Duration::days(30 * n),
        "y" => Duration::days(365 * n),
        _ => bail!("unrecognised date '{s}' (use YYYY-MM-DD, RFC 3339, or e.g. 7d)"),
    };
    Ok(Utc::now() - delta)
}

/// A future moment: RFC 3339, `YYYY-MM-DD HH:MM` in local time, or a delay
/// like `in 2h`, `+30min`, `1d`. Must lie within the next year.
pub fn parse_future(s: &str) -> Result<DateTime<Utc>> {
    let t = s.trim();
    let bad = || {
        anyhow!(
            "unrecognised time '{s}' (use RFC 3339, 'YYYY-MM-DD HH:MM', or e.g. 'in 2h', '+30min')"
        )
    };
    let at = if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        d.with_timezone(&Utc)
    } else if let Ok(n) = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M") {
        n.and_local_timezone(chrono::Local)
            .earliest()
            .ok_or_else(bad)?
            .with_timezone(&Utc)
    } else {
        let rel = t
            .strip_prefix("in ")
            .or_else(|| t.strip_prefix('+'))
            .unwrap_or(t)
            .trim();
        let split = rel.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
        let n: i64 = rel[..split].parse().map_err(|_| bad())?;
        let delta = match rel[split..].trim() {
            "min" | "mins" | "minute" | "minutes" => Duration::minutes(n),
            "h" | "hour" | "hours" => Duration::hours(n),
            "d" | "day" | "days" => Duration::days(n),
            "w" | "week" | "weeks" => Duration::weeks(n),
            _ => return Err(bad()),
        };
        Utc::now() + delta
    };
    let now = Utc::now();
    if at < now - Duration::minutes(1) {
        bail!("{} is in the past", at.to_rfc3339());
    }
    if at > now + Duration::days(366) {
        bail!("send_at may be at most a year ahead");
    }
    Ok(at.max(now))
}

// ---- JSON schema helpers (keep the hand-written schemas short) -------------

pub fn s_str(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}
pub fn s_bool(desc: &str, default: bool) -> Value {
    json!({"type": "boolean", "description": desc, "default": default})
}
pub fn s_int(desc: &str, min: i64, max: i64, default: i64) -> Value {
    json!({"type": "integer", "description": desc, "minimum": min, "maximum": max, "default": default})
}
pub fn s_enum(desc: &str, values: &[&str], default: &str) -> Value {
    json!({"type": "string", "description": desc, "enum": values, "default": default})
}
pub fn s_strs(desc: &str, min: usize, max: usize) -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": desc, "minItems": min, "maxItems": max})
}
pub fn object(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

pub const ACCOUNT_DESC: &str =
    "Account id (from `accounts`). May be omitted when only one account is configured.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when() {
        assert_eq!(
            parse_when("2026-01-02").unwrap().to_rfc3339(),
            "2026-01-02T00:00:00+00:00"
        );
        assert!(parse_when("2026-01-02T03:04:05+02:00").is_ok());
        let d = parse_when("7d").unwrap();
        assert!((Utc::now() - d).num_days() == 7);
        assert!(parse_when("yesterday").is_err());
        let f = parse_future("in 2h").unwrap();
        assert!((f - Utc::now()).num_minutes() >= 119);
        assert!(parse_future("+30min").is_ok());
        assert!(parse_future("2001-01-01T00:00:00Z").is_err());
        assert!(parse_future("5y").is_err());
    }
}
