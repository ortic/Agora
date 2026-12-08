//! Handing events to the local calendar, as configured in `[server.calendar]`:
//! a vdir (one .ics per event, as khal, vdirsyncer and others read them),
//! the system's default handler for .ics files, or a command.

use crate::config::CalendarConfig;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// File name for an event UID: safe characters only, bounded length, and a
/// short hash so distinct UIDs never collide after sanitizing.
pub fn file_name(uid: &str) -> String {
    let clean: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    let clean = clean.trim_start_matches('.');
    let h = ring::digest::digest(&ring::digest::SHA256, uid.as_bytes());
    let tag: String = h.as_ref()[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{clean}-{tag}.ics")
}

fn write_file(path: &Path, text: &str) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    let tmp = path.with_extension("ics.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn opener(path: &Path) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    }
}

async fn run(mut cmd: std::process::Command, what: &str) -> Result<()> {
    cmd.stdin(std::process::Stdio::null());
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .with_context(|| format!("{what} did not finish within 60 s"))?
        .with_context(|| format!("cannot run {what}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!(
            "{what} exited with {}: {}",
            out.status,
            err.trim().chars().take(300).collect::<String>()
        );
    }
    Ok(())
}

pub enum Outcome {
    Written(PathBuf),
    Removed(PathBuf),
    Opened(PathBuf),
    Imported(PathBuf),
}

impl Outcome {
    pub fn describe(&self) -> String {
        match self {
            Outcome::Written(p) => format!("written to {}", p.display()),
            Outcome::Removed(p) => format!("removed {}", p.display()),
            Outcome::Opened(p) => format!(
                "opened {} with the default calendar app (confirm the import there)",
                p.display()
            ),
            Outcome::Imported(p) => format!("imported {} with the configured command", p.display()),
        }
    }
}

/// Add (or, for `cancel`, remove) the event `uid` whose standalone calendar text is `ics`.
pub async fn add(
    cfg: &CalendarConfig,
    state_dir: &Path,
    uid: &str,
    ics: &str,
    cancel: bool,
) -> Result<Outcome> {
    let name = file_name(uid);
    if let Some(dir) = &cfg.vdir {
        if !dir.is_dir() {
            bail!("calendar vdir {} does not exist", dir.display());
        }
        let path = dir.join(&name);
        if cancel {
            if !path.exists() {
                bail!("the cancelled event is not in {}", dir.display());
            }
            std::fs::remove_file(&path)?;
            return Ok(Outcome::Removed(path));
        }
        write_file(&path, ics)?;
        return Ok(Outcome::Written(path));
    }
    if cancel {
        bail!(
            "this is a cancellation; remove the event in your calendar app (only a vdir can be updated automatically)"
        );
    }
    let path = state_dir.join("calendar").join(&name);
    write_file(&path, ics)?;
    if cfg.open {
        run(opener(&path), "the system opener").await?;
        return Ok(Outcome::Opened(path));
    }
    let Some((prog, args)) = cfg.command.split_first() else {
        bail!("[server.calendar] is empty")
    };
    let mut c = std::process::Command::new(prog);
    c.args(args).arg(&path);
    run(c, prog).await?;
    Ok(Outcome::Imported(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let a = file_name("040000008200E00074C5B7101A82E008@outlook.com");
        assert!(
            a.starts_with("040000008200E00074C5B7101A82E008@outlook.com-") && a.ends_with(".ics")
        );
        let b = file_name("../../etc/passwd");
        assert!(!b.contains('/') && !b.starts_with('.'));
        assert_ne!(file_name("a/b"), file_name("a_b"));
    }

    #[tokio::test]
    async fn vdir_add_and_cancel() {
        let d = tempfile::tempdir().unwrap();
        let cfg = CalendarConfig {
            open: false,
            vdir: Some(d.path().into()),
            command: vec![],
        };
        let o = add(
            &cfg,
            d.path(),
            "u1",
            "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n",
            false,
        )
        .await
        .unwrap();
        let Outcome::Written(p) = o else { panic!() };
        assert!(p.exists());
        let o = add(&cfg, d.path(), "u1", "", true).await.unwrap();
        assert!(matches!(o, Outcome::Removed(_)) && !p.exists());
    }

    #[tokio::test]
    async fn command_gets_path() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("log");
        let cfg = CalendarConfig {
            open: false,
            vdir: None,
            command: vec![
                "sh".into(),
                "-c".into(),
                format!("cat \"$0\" > {}", log.display()),
            ],
        };
        add(&cfg, d.path(), "u2", "ICS", false).await.unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "ICS");
        let bad = CalendarConfig {
            command: vec!["false".into()],
            ..cfg
        };
        assert!(add(&bad, d.path(), "u2", "ICS", false).await.is_err());
    }
}
