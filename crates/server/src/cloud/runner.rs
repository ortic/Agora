//! `agora runner`: the program inside a cloud environment's VM. It is the server's own binary,
//! put on the VM's seed disk at every start and run by systemd as the environment's user.
//!
//! It talks to the server over a virtio-serial port (no network involved: the port is a
//! socket of the VM's QEMU process on the server), one JSON object per line:
//!
//! - server → runner: `{"id": n, "op": "exec", "script", "args": [..], "stdin"?: base64, "cwd"?, "timeoutSecs"?}`
//!   runs `sh -c script sh args…`; `{"op": "poweroff"}` shuts the VM down
//! - runner → server: `{"op": "hello", "version"}` when it starts (and on `{"op": "hello"}`),
//!   `{"id": n, "stdout": base64, "stderr", "code"}` when a script ended
//!
//! The file and command tools themselves are on the server (`cloud::tools`); here are only
//! processes.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

pub const PORT_NAME: &str = "org.agora.runner";
/// The most of a script's output that is sent back.
const MAX_STDOUT: usize = 24 * 1024 * 1024;
const MAX_STDERR: usize = 64 * 1024;

pub fn main(port: &str) -> anyhow::Result<()> {
    loop {
        match serve(port) {
            Ok(()) => {}
            Err(e) => eprintln!("agora runner: {e}"),
        }
        // the server went away (it restarts, or the port isn't there yet): try again
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn serve(port: &str) -> anyhow::Result<()> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(port).map_err(|e| anyhow::anyhow!("{port}: {e}"))?;
    let out = Arc::new(Mutex::new(file.try_clone()?));
    send(&out, &json!({ "op": "hello", "version": env!("CARGO_PKG_VERSION") }));
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else { continue };
        match msg["op"].as_str().unwrap_or_default() {
            "hello" => send(&out, &json!({ "op": "hello", "version": env!("CARGO_PKG_VERSION") })),
            "poweroff" => {
                let _ = Command::new("sudo").args(["-n", "systemctl", "poweroff"]).status();
            }
            "exec" => {
                let out = out.clone();
                std::thread::spawn(move || {
                    let reply = exec(&msg);
                    send(&out, &reply);
                });
            }
            _ => {}
        }
    }
}

fn send(out: &Mutex<std::fs::File>, msg: &Value) {
    let mut line = msg.to_string();
    line.push('\n');
    let mut f = out.lock().expect("port");
    let _ = f.write_all(line.as_bytes()).and_then(|_| f.flush());
}

fn exec(msg: &Value) -> Value {
    let id = msg["id"].clone();
    let b64 = base64::engine::general_purpose::STANDARD;
    let stdin = msg["stdin"].as_str().and_then(|s| b64.decode(s).ok());
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(msg["script"].as_str().unwrap_or_default()).arg("sh");
    for a in msg["args"].as_array().into_iter().flatten() {
        cmd.arg(a.as_str().unwrap_or_default());
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let cwd = msg["cwd"].as_str().filter(|c| std::path::Path::new(c).is_dir()).unwrap_or(&home).to_string();
    cmd.current_dir(cwd).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return json!({ "id": id, "stdout": "", "stderr": format!("sh can't be started: {e}"), "code": -1 }),
    };
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let read = |pipe: Option<Box<dyn Read + Send>>, max: usize| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(p) = pipe {
                let _ = p.take(max as u64).read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), MAX_STDOUT);
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>), MAX_STDERR);
    let limit = Duration::from_secs(msg["timeoutSecs"].as_u64().unwrap_or(300).clamp(1, 3600));
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) if started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                break 124;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break -1,
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    json!({ "id": id, "stdout": b64.encode(stdout), "stderr": String::from_utf8_lossy(&stderr), "code": code })
}
