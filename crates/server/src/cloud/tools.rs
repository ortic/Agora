//! The code tools in a cloud environment: the same tools, with the same answers, as Agora
//! Desktop's in a dev container (its `tools/code.rs`). Each is a few shell commands run in the
//! project's folder in the VM through the runner; long commands are jobs of their own there
//! whose output goes to a file, so they go on after a call is over (and while nobody watches).

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::vm::Vm;

/// Folders never listed or searched.
const SKIPPED: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__", ".next", ".cache", "vendor"];
const MAX_FILE_BYTES: usize = 2_000_000;
const MAX_OUTPUT_CHARS: usize = 30_000;
const DEFAULT_CHECK_SECS: u64 = 30;
const MAX_MEDIA_BYTES: usize = 4_500_000;
const SCRIPT_SECS: u64 = 120;
pub const INSTRUCTION_FILES: &[&str] = &["AGENTS.md", "CLAUDE.md"];
const MAX_INSTRUCTION_BYTES: usize = 24_000;
const MAX_MEMORY_BYTES: usize = 8_000;

/// What a call gave.
pub struct Output {
    pub content: String,
    pub is_error: bool,
    pub media: Vec<crate::llm::Media>,
}

impl Output {
    fn ok(s: impl Into<String>) -> Output {
        Output { content: s.into(), is_error: false, media: vec![] }
    }
    fn error(s: impl Into<String>) -> Output {
        Output { content: s.into(), is_error: true, media: vec![] }
    }
}

/// A project's folder in an environment.
#[derive(Clone)]
pub struct Workspace {
    pub vm: Arc<Vm>,
    /// absolute, in the VM
    pub root: String,
}

/// How far the output of background jobs has been read, by `<vm>/<job>`.
static OFFSETS: std::sync::LazyLock<DashMap<String, u64>> = std::sync::LazyLock::new(DashMap::new);

/// What the model is told about a project when a session starts.
#[derive(Debug, Default, Clone)]
pub struct Info {
    pub summary: String,
    pub instructions: Option<String>,
    pub memory: Option<String>,
    /// what happened when the folder was made (cloned, or why that failed)
    pub note: Option<String>,
}

impl Workspace {
    async fn sh(&self, script: &str, args: &[&str], stdin: Option<&[u8]>) -> Result<(Vec<u8>, String, i32), String> {
        let r = self.vm.exec(script, args, stdin, Some(&self.root), Duration::from_secs(SCRIPT_SECS)).await?;
        Ok((r.stdout, r.stderr.trim().to_string(), r.code))
    }

    /// Makes the folder (cloning `git_url` into it the first time) and reads what the model
    /// should know about the project.
    pub async fn prepare(&self, git_url: Option<&str>) -> Result<Info, String> {
        let mut info = Info::default();
        let fresh = self.vm.exec("[ -d \"$1\" ] && echo yes || { mkdir -p -- \"$1\" && echo no; }", &[&self.root], None, None, Duration::from_secs(30)).await?;
        let existed = String::from_utf8_lossy(&fresh.stdout).trim() == "yes";
        if let Some(url) = git_url.map(str::trim).filter(|u| !u.is_empty()) {
            let empty = self.sh("[ -z \"$(ls -A . 2>/dev/null)\" ] && echo empty", &[], None).await?;
            if !existed || String::from_utf8_lossy(&empty.0).contains("empty") {
                let r = self
                    .vm
                    .exec("GIT_TERMINAL_PROMPT=0 git clone --recurse-submodules -- \"$1\" . 2>&1", &[url], None, Some(&self.root), Duration::from_secs(600))
                    .await?;
                let out = String::from_utf8_lossy(&r.stdout).to_string();
                info.note = Some(if r.code == 0 {
                    format!("The project's repository {url} was cloned into the folder just now.")
                } else {
                    format!(
                        "Cloning the project's repository {url} failed, the folder is empty: {}. If it needs a key, the user adds the environment's public key (~/.ssh/id_ed25519.pub, shown on the Cloud environment page) to the repository.",
                        out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error").trim()
                    )
                });
            }
        }
        let marks = [
            ("Cargo.toml", "Rust (Cargo)"),
            ("package.json", "Node.js (package.json)"),
            ("pyproject.toml", "Python (pyproject.toml)"),
            ("requirements.txt", "Python (requirements.txt)"),
            ("go.mod", "Go"),
            ("pom.xml", "Java (Maven)"),
            ("build.gradle", "Java/Kotlin (Gradle)"),
            ("composer.json", "PHP (Composer)"),
            ("Gemfile", "Ruby"),
            ("Makefile", "Makefile"),
            ("Dockerfile", "Dockerfile"),
            (".git", "a git repository"),
            ("README.md", "README.md"),
            ("CONTRIBUTING.md", "CONTRIBUTING.md"),
        ];
        // which marker files exist, then the instructions and the notes, separated by \x1e
        let names: Vec<&str> = marks.iter().map(|(f, _)| *f).collect();
        let script = format!(
            "for f in \"$@\"; do [ -e \"$f\" ] && echo \"$f\"; done; printf '\\036'; \
             for f in {}; do [ -f \"$f\" ] && {{ printf '%s\\n' \"$f\"; head -c {MAX_INSTRUCTION_BYTES} -- \"$f\"; break; }}; done; printf '\\036'; \
             [ -f {mem} ] && head -c {MAX_MEMORY_BYTES} -- {mem}; true",
            INSTRUCTION_FILES.join(" "),
            mem = crate::desktop::MEMORY_FILE
        );
        let (out, _, _) = self.sh(&script, &names, None).await?;
        let text = String::from_utf8_lossy(&out).to_string();
        let mut parts = text.split('\u{1e}');
        let present: Vec<&str> = parts.next().unwrap_or_default().lines().collect();
        let found: Vec<&str> = marks.iter().filter(|(f, _)| present.contains(f) && !f.ends_with(".md")).map(|(_, w)| *w).collect();
        let docs: Vec<&str> = ["README.md", "CONTRIBUTING.md"].into_iter().filter(|f| present.contains(f)).collect();
        let mut summary = if found.is_empty() { String::new() } else { format!("Found at the root: {}.", found.join(", ")) };
        if !docs.is_empty() {
            summary.push_str(&format!(" Read {} first for how the project works.", docs.join(", ")));
        }
        if present.is_empty() {
            summary = "The folder is empty.".into();
        }
        info.summary = summary.trim().to_string();
        if let Some((name, body)) = parts.next().and_then(|p| p.split_once('\n')).filter(|(_, b)| !b.trim().is_empty()) {
            info.instructions = Some(format!("# {name} (at the project root)\n\n{body}"));
        }
        info.memory = parts.next().map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        Ok(info)
    }

    pub async fn run_tool(&self, tool: &str, input: &Value, command_limit: u64, cancel: &CancellationToken, progress: &mut (dyn FnMut(&str) + Send)) -> Output {
        let text = |key: &str| input[key].as_str().unwrap_or_default();
        if tool == "read_file"
            && let Some(kind) = media_type(text("path"))
        {
            return self.read_media(&rel(text("path")), kind).await;
        }
        let result = match tool {
            "collect_files" => self.collect_files(input).await,
            "command_output" => match pattern(text("until")) {
                Ok(re) => self.command_output(text("id"), input["waitSecs"].as_u64().unwrap_or(0).min(120), re.as_ref(), cancel, progress).await,
                Err(e) => Err(e),
            },
            "stop_command" => self.stop_command(text("id")).await,
            "list_files" => self.list_files(text("path"), input["depth"].as_u64().unwrap_or(2)).await,
            "read_file" => self.read_file(text("path"), input["offset"].as_u64().unwrap_or(1), input["limit"].as_u64().unwrap_or(800)).await,
            "write_file" => self.write_file(text("path"), text("content")).await,
            "edit_file" => self.edit_file(text("path"), text("old"), text("new"), input["replaceAll"].as_bool().unwrap_or(false)).await,
            "search_files" => self.search_files(text("pattern"), text("path"), text("glob")).await,
            "run_command" => {
                let command = text("command").trim();
                if command.is_empty() {
                    return Output::error("The command is empty.");
                }
                let until = match pattern(text("until")) {
                    Ok(re) => re,
                    Err(e) => return Output::error(e),
                };
                let limit = input["timeoutSecs"].as_u64().unwrap_or(120).clamp(1, command_limit.max(5));
                let check_after = input["checkAfterSecs"].as_u64().unwrap_or(DEFAULT_CHECK_SECS).clamp(1, limit);
                return self.run_command(command, limit, check_after, until.as_ref(), input["background"].as_bool().unwrap_or(false), cancel, progress).await;
            }
            other => Err(format!("Unknown tool {other}.")),
        };
        match result {
            Ok(content) => Output::ok(content),
            Err(e) => Output::error(e),
        }
    }

    async fn list_files(&self, path: &str, depth: u64) -> Result<String, String> {
        let path = rel(path);
        let depth = depth.clamp(1, 6).to_string();
        let prune = SKIPPED.iter().map(|n| format!("-name {n}")).collect::<Vec<_>>().join(" -o ");
        let script = format!(
            "cd -- \"$1\" || exit 2; (find . -mindepth 1 -maxdepth \"$2\" \\( {prune} \\) -prune -o \\( -type d -printf '%P/\\n' -o -printf '%P\\n' \\) 2>/dev/null \
             || find . -mindepth 1 -maxdepth \"$2\" \\( {prune} \\) -prune -o -print | sed 's|^\\./||') | sort | head -n 1501"
        );
        let (out, err, code) = self.sh(&script, &[&path, &depth], None).await?;
        if code == 2 {
            return Err(format!("{path}: {}", if err.is_empty() { "no such folder" } else { &err }));
        }
        let text = String::from_utf8_lossy(&out);
        let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            return Ok("(empty)".into());
        }
        let mut s = lines.iter().take(1500).copied().collect::<Vec<_>>().join("\n");
        if lines.len() > 1500 {
            s.push_str("\n[More files than shown: list a subfolder or use a smaller depth.]");
        }
        Ok(s)
    }

    async fn read_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let (out, err, code) =
            self.sh(&format!("[ -d \"$1\" ] && {{ echo 'is a folder' >&2; exit 3; }}; head -c {} -- \"$1\"", MAX_FILE_BYTES + 1), &[path], None).await?;
        if code != 0 {
            return Err(format!("{path}: {}", clean_error(&err, "can't be read")));
        }
        Ok(out)
    }

    async fn read_file(&self, path: &str, offset: u64, limit: u64) -> Result<String, String> {
        let path = rel(path);
        let bytes = self.read_bytes(&path).await?;
        if bytes.contains(&0) {
            return Err(format!("{path} is a binary file ({} bytes read)", bytes.len()));
        }
        let too_big = bytes.len() > MAX_FILE_BYTES;
        let text = String::from_utf8_lossy(&bytes);
        let total = text.lines().count();
        let first = offset.max(1) as usize;
        let limit = limit.clamp(1, 4000) as usize;
        let mut out = String::new();
        let mut chars = 0usize;
        let mut last = first.saturating_sub(1);
        for (i, line) in text.lines().enumerate().skip(first - 1).take(limit) {
            let line: String = if line.chars().count() > 2000 { line.chars().take(2000).collect::<String>() + " […]" } else { line.to_string() };
            chars += line.len() + 8;
            if chars > 120_000 {
                break;
            }
            out.push_str(&format!("{:>6}\t{line}\n", i + 1));
            last = i + 1;
        }
        if total == 0 {
            return Ok("(the file is empty)".into());
        }
        if first > total {
            return Err(format!("{path} has {total} lines"));
        }
        if last < total || too_big {
            out.push_str(&format!("[Lines {first}–{last} of {}{total}. Read on with offset {}.]", if too_big { "at least " } else { "" }, last + 1));
        }
        Ok(out)
    }

    async fn write_bytes(&self, path: &str, content: &[u8]) -> Result<(), String> {
        let (_, err, code) = self.sh("mkdir -p -- \"$(dirname -- \"$1\")\" && cat > \"$1\"", &[path], Some(content)).await?;
        if code != 0 {
            return Err(format!("{path}: {}", clean_error(&err, "can't be written")));
        }
        Ok(())
    }

    /// Writes `content` at `path` (relative to the project root); returns the path as written.
    pub async fn save_bytes(&self, path: &str, content: &[u8]) -> Result<String, String> {
        let path = rel(path);
        if path == "." || path.ends_with('/') {
            return Err("Give the file's path.".into());
        }
        self.write_bytes(&path, content).await?;
        Ok(path)
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<String, String> {
        let path = rel(path);
        if path == "." {
            return Err("Give the file's path.".into());
        }
        self.write_bytes(&path, content.as_bytes()).await?;
        Ok(format!("Wrote {path} ({} lines).", content.lines().count()))
    }

    async fn edit_file(&self, path: &str, old: &str, new: &str, all: bool) -> Result<String, String> {
        let path = rel(path);
        if old.is_empty() {
            return Err("`old` is empty: give the text to replace (or use write_file for a new file).".into());
        }
        if old == new {
            return Err("`old` and `new` are the same.".into());
        }
        let bytes = self.read_bytes(&path).await?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(format!("{path} is too large to edit this way"));
        }
        let text = String::from_utf8(bytes).map_err(|_| format!("{path} isn't a text file (UTF-8)"))?;
        let count = text.matches(old).count();
        match count {
            0 => return Err(format!("`old` wasn't found in {path}. It must match the file exactly, whitespace included: read the file again.")),
            n if n > 1 && !all => return Err(format!("`old` occurs {n} times in {path}. Add surrounding lines to make it unique, or set replaceAll.")),
            _ => {}
        }
        let updated = if all { text.replace(old, new) } else { text.replacen(old, new, 1) };
        self.write_bytes(&path, updated.as_bytes()).await?;
        let line = text[..text.find(old).unwrap_or(0)].lines().count().max(1);
        Ok(if count > 1 { format!("Replaced {count} occurrences in {path}.") } else { format!("Edited {path} (around line {line}).") })
    }

    async fn collect_files(&self, input: &Value) -> Result<String, String> {
        use super::collect::{self, Request};
        let req = Request::from_input(input);
        if req.terms.is_empty() && req.paths.is_empty() {
            return Err("Give `terms` (identifiers, words, file names the task is about) or `paths`.".into());
        }
        let prune = SKIPPED.iter().map(|n| format!("-name {n}")).collect::<Vec<_>>().join(" -o ");
        let script = format!(
            "l=/tmp/.agora-files-$$; (git ls-files -co --exclude-standard 2>/dev/null || false) > $l; \
             [ -s $l ] || find . \\( {prune} \\) -prune -o -type f -size -2048k -print 2>/dev/null | sed 's|^\\./||' > $l; \
             echo '@@FILES'; head -n 30000 $l; \
             for t in \"$@\"; do echo '@@TERM'; head -n 30000 $l | tr '\\n' '\\0' | xargs -0 grep -HIcFi -e \"$t\" -- 2>/dev/null | grep -v ':0$' | head -n 3000; done; rm -f $l"
        );
        let terms: Vec<&str> = req.terms.iter().map(|(t, _)| t.as_str()).collect();
        let (out, err, code) = self.sh(&script, &terms, None).await?;
        if code != 0 && out.is_empty() {
            return Err(clean_error(&err, "the project couldn't be searched"));
        }
        let text = String::from_utf8_lossy(&out);
        let mut sections = text.split("@@TERM\n");
        let files: Vec<String> = sections
            .next()
            .unwrap_or_default()
            .trim_start_matches("@@FILES\n")
            .lines()
            .filter(|l| !l.is_empty() && !SKIPPED.iter().any(|s| l.split('/').any(|part| part == *s)))
            .map(String::from)
            .collect();
        let counts: Vec<std::collections::HashMap<String, u32>> = sections
            .map(|s| {
                s.lines()
                    .filter_map(|l| l.rsplit_once(':'))
                    .filter_map(|(f, n)| Some((f.trim_start_matches("./").to_string(), n.trim().parse().ok()?)))
                    .collect()
            })
            .collect();
        let ranked = collect::rank(&req, &files, &counts);
        let wanted: Vec<&str> = ranked.iter().take(collect::MAX_READ).map(|r| r.path.as_str()).collect();
        let mut contents = std::collections::HashMap::new();
        if !wanted.is_empty() {
            let (out, _, _) = self.sh("for f in \"$@\"; do printf '\\036%s\\n' \"$f\"; head -c 150000 -- \"$f\" 2>/dev/null; done", &wanted, None).await?;
            for piece in out.split(|b| *b == 0x1e).filter(|p| !p.is_empty()) {
                let end = piece.iter().position(|b| *b == b'\n').unwrap_or(piece.len());
                let body = piece.get(end + 1..).unwrap_or_default();
                if !body.contains(&0) {
                    contents.insert(String::from_utf8_lossy(&piece[..end]).to_string(), String::from_utf8_lossy(body).to_string());
                }
            }
        }
        Ok(collect::render(&req, &files, &ranked, &contents))
    }

    async fn read_media(&self, path: &str, kind: &str) -> Output {
        use base64::Engine;
        let script = format!("[ -f \"$1\" ] || {{ echo 'no such file' >&2; exit 3; }}; head -c {} -- \"$1\"", MAX_MEDIA_BYTES + 1);
        let bytes = match self.sh(&script, &[path], None).await {
            Ok((out, _, 0)) => out,
            Ok((_, err, _)) => return Output::error(format!("{path}: {}", clean_error(&err, "can't be read"))),
            Err(e) => return Output::error(e),
        };
        if bytes.len() > MAX_MEDIA_BYTES {
            return Output::error(format!("{path} is too large to show (at most {} MB).", MAX_MEDIA_BYTES / 1_000_000));
        }
        if bytes.is_empty() {
            return Output::error(format!("{path} is empty."));
        }
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        let mut out = Output::ok(format!("{path} ({kind}, {} bytes) follows as a file.", bytes.len()));
        out.media.push(crate::llm::Media { name, media_type: kind.to_string(), data: base64::engine::general_purpose::STANDARD.encode(&bytes) });
        out
    }

    /// Starts `command` as a job of its own; its output goes to a file in the VM.
    async fn start_job(&self, command: &str, limit: Option<u64>) -> Result<String, String> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() % 100_000).unwrap_or(0);
        let id = format!("bg{stamp}x{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let script = "f=/tmp/.agora-bg-$2; rm -f \"$f.exit\"; sh=sh; command -v bash >/dev/null 2>&1 && sh='bash -l'; \
             lim=''; [ -n \"$3\" ] && command -v timeout >/dev/null 2>&1 && lim=\"timeout -k 5 $3\"; \
             run=nohup; command -v setsid >/dev/null 2>&1 && run=setsid; \
             $run sh -c 'f=$1; shift; \"$@\"; echo $? > \"$f.exit\"' sh \"$f\" $lim $sh -c \"$1\" > \"$f.log\" 2>&1 < /dev/null & echo $! > \"$f.pid\"";
        let limit = limit.map(|l| l.max(1).to_string()).unwrap_or_default();
        let (_, err, code) = self.sh(script, &[command, &id, &limit], None).await?;
        if code != 0 {
            return Err(format!("The command couldn't be started: {}", clean_error(&err, "unknown error")));
        }
        Ok(id)
    }

    async fn follow(
        &self,
        id: &str,
        wait: Duration,
        until: Option<&regex::Regex>,
        cancel: &CancellationToken,
        progress: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Followed, String> {
        const CHUNK: usize = 200_000;
        const KEPT: usize = 600_000;
        let key = format!("{}/{id}", self.vm.id);
        let mut offset = OFFSETS.get(&key).map(|o| *o).unwrap_or(0);
        let script = format!(
            "f=/tmp/.agora-bg-$1; [ -f \"$f.log\" ] || exit 4; \
             if [ -f \"$f.exit\" ]; then echo \"exit $(cat \"$f.exit\")\"; elif kill -0 \"$(cat \"$f.pid\")\" 2>/dev/null; then echo running; else echo ended; fi; \
             tail -c +\"$2\" \"$f.log\" | head -c {CHUNK}"
        );
        let started = Instant::now();
        let mut bytes: Vec<u8> = Vec::new();
        let mut shown = 0usize;
        let mut left_out = 0usize;
        let mut matched = false;
        let (state, cancelled) = loop {
            let (out, _, code) = self.sh(&script, &[id, &(offset + 1).to_string()], None).await?;
            if code == 4 {
                return Err(format!("There is no command {id} (any more)."));
            }
            let line_end = out.iter().position(|b| *b == b'\n').unwrap_or(out.len());
            let state = String::from_utf8_lossy(&out[..line_end]).trim().to_string();
            let new = out.get(line_end + 1..).unwrap_or_default();
            offset += new.len() as u64;
            bytes.extend_from_slice(new);
            let upto = valid_prefix(&bytes);
            if upto > shown {
                let text = String::from_utf8_lossy(&bytes[shown..upto]).to_string();
                progress(&text);
                matched |= until.is_some_and(|re| re.is_match(&text));
                shown = upto;
            }
            if bytes.len() > KEPT {
                let cut = bytes.len() - KEPT;
                bytes.drain(KEPT / 3..KEPT / 3 + cut);
                shown -= cut;
                left_out += cut;
            }
            let cancelled = cancel.is_cancelled();
            let more = new.len() == CHUNK;
            if !more && (state != "running" || matched || cancelled || started.elapsed() >= wait) {
                break (state, cancelled);
            }
            if !more {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                    _ = cancel.cancelled() => {}
                }
            }
        };
        OFFSETS.insert(key, offset);
        let mut output = String::from_utf8_lossy(&bytes).to_string();
        if left_out > 0 {
            output = format!("[… {left_out} bytes in the middle left out …]\n{output}");
        }
        Ok(Followed {
            output: middle_out(&output, MAX_OUTPUT_CHARS),
            exit: state.strip_prefix("exit ").and_then(|c| c.trim().parse().ok()),
            running: state == "running",
            matched,
            cancelled,
        })
    }

    async fn run_command(
        &self,
        command: &str,
        limit: u64,
        check_after: u64,
        until: Option<&regex::Regex>,
        background: bool,
        cancel: &CancellationToken,
        progress: &mut (dyn FnMut(&str) + Send),
    ) -> Output {
        let id = match self.start_job(command, (!background).then_some(limit)).await {
            Ok(id) => id,
            Err(e) => return Output::error(e),
        };
        if background {
            return Output::ok(format!(
                "Started in the background as {id}. It keeps running in the cloud environment after this answer (also when the user's computer is off). Read what it prints with command_output (id \"{id}\"), end it with stop_command."
            ));
        }
        let wait = if check_after >= limit { limit + 8 } else { check_after };
        let run = match self.follow(&id, Duration::from_secs(wait), until, cancel, progress).await {
            Ok(r) => r,
            Err(e) => return Output::error(e),
        };
        let mut text = run.output.clone();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if run.cancelled && run.running {
            let _ = self.stop_command(&id).await;
            text.push_str("[Stopped by the user.]");
            return Output::error(text);
        }
        if run.running {
            text.push_str(&format!(
                "[Still running as {id}{}. It goes on (it is stopped {limit} seconds after its start); read on with command_output (id \"{id}\", with waitSecs and until as needed) or end it with stop_command.]",
                if run.matched { ": the output matched `until`" } else { "" }
            ));
            return Output::ok(text);
        }
        match run.exit {
            Some(124) => {
                text.push_str(&format!("[Stopped after {limit} seconds. Give a longer timeoutSecs if the command needs it, or run it in the background.]"));
                Output::error(text)
            }
            Some(c) => {
                text.push_str(&format!("[exit code {c}]"));
                Output::ok(text)
            }
            None => {
                text.push_str("[The command ended without an exit code.]");
                Output::error(text)
            }
        }
    }

    async fn command_output(
        &self,
        id: &str,
        wait_secs: u64,
        until: Option<&regex::Regex>,
        cancel: &CancellationToken,
        progress: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, String> {
        let id = background_id(id)?;
        let run = self.follow(&id, Duration::from_secs(wait_secs), until, cancel, progress).await?;
        let mut text = run.output.clone();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if run.output.is_empty() {
            text.push_str("[No new output.]\n");
        }
        text.push_str(&match (run.exit, run.running) {
            (Some(124), _) => "[ended: stopped at its time limit]".to_string(),
            (Some(code), _) => format!("[ended with exit code {code}]"),
            (None, true) if run.matched => "[still running: the output matched `until`]".to_string(),
            (None, true) => "[still running]".to_string(),
            (None, false) => "[ended]".to_string(),
        });
        Ok(text)
    }

    async fn stop_command(&self, id: &str) -> Result<String, String> {
        let id = background_id(id)?;
        let script = "f=/tmp/.agora-bg-$1; [ -f \"$f.pid\" ] || exit 4; p=$(cat \"$f.pid\"); kill -0 \"$p\" 2>/dev/null || exit 5; \
             for sig in TERM KILL; do for s in /proc/[0-9]*/stat; do set -- $(cat \"$s\" 2>/dev/null); [ \"$6\" = \"$p\" ] && kill -$sig \"$1\" 2>/dev/null; done; \
             kill -$sig \"$p\" 2>/dev/null; [ $sig = TERM ] && sleep 1; done; true";
        match self.sh(script, &[&id], None).await?.2 {
            4 => Err(format!("There is no command {id}.")),
            5 => Ok(format!("{id} had already ended.")),
            _ => Ok(format!("Stopped {id}.")),
        }
    }

    async fn search_files(&self, pattern: &str, path: &str, glob: &str) -> Result<String, String> {
        if pattern.is_empty() {
            return Err("The pattern is empty.".into());
        }
        let path = rel(path);
        let excludes = SKIPPED.iter().map(|n| format!("--exclude-dir={n}")).collect::<Vec<_>>().join(" ");
        let script = format!(
            "if [ -n \"$3\" ]; then grep -rnIE {excludes} --include=\"$3\" -e \"$1\" -- \"$2\"; else grep -rnIE {excludes} -e \"$1\" -- \"$2\"; fi 2>&1 | head -n 201"
        );
        let (out, _, _) = self.sh(&script, &[pattern, &path, glob], None).await?;
        let text = String::from_utf8_lossy(&out);
        let lines: Vec<String> = text
            .lines()
            .map(|l| l.strip_prefix("./").unwrap_or(l))
            .map(|l| if l.chars().count() > 300 { l.chars().take(300).collect::<String>() + " […]" } else { l.to_string() })
            .collect();
        if lines.is_empty() {
            return Ok("No matches.".into());
        }
        let mut s = lines.iter().take(200).cloned().collect::<Vec<_>>().join("\n");
        if lines.len() > 200 {
            s.push_str("\n[More matches than shown: narrow the pattern or the path.]");
        }
        Ok(s)
    }
}

/// Background jobs still running in a folder of an environment (for its page).
pub async fn jobs(vm: &Vm) -> Vec<(String, String)> {
    let script = "for p in /tmp/.agora-bg-*.pid; do [ -f \"$p\" ] || continue; f=${p%.pid}; [ -f \"$f.exit\" ] && continue; \
         kill -0 \"$(cat \"$p\")\" 2>/dev/null || continue; id=${f#/tmp/.agora-bg-}; \
         c=$(tr '\\0' ' ' < /proc/$(cat \"$p\")/cmdline 2>/dev/null | cut -c1-300); printf '%s\\t%s\\n' \"$id\" \"$c\"; done";
    match vm.exec(script, &[], None, None, Duration::from_secs(15)).await {
        Ok(r) => String::from_utf8_lossy(&r.stdout)
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(id, c)| {
                // `sh -c 'f=$1; …' sh <file> [timeout …] bash -l -c <command>`: the command is the last part
                let cmd = c.rsplit_once(" -c ").map(|(_, x)| x).unwrap_or(c).trim().to_string();
                (id.to_string(), cmd)
            })
            .collect(),
        Err(_) => vec![],
    }
}

struct Followed {
    output: String,
    exit: Option<i32>,
    running: bool,
    matched: bool,
    cancelled: bool,
}

fn pattern(text: &str) -> Result<Option<regex::Regex>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    regex::RegexBuilder::new(text).size_limit(1_000_000).build().map(Some).map_err(|e| format!("`until` isn't a valid regular expression: {e}"))
}

fn background_id(id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() || id.len() > 40 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Give the id run_command returned for the background command.".into());
    }
    Ok(id.to_string())
}

fn middle_out(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max / 3).collect();
    let tail: String = s.chars().skip(n - (max - max / 3)).collect();
    format!("{head}\n[… {} characters left out …]\n{tail}", n - max)
}

fn valid_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) if bytes.len() - e.valid_up_to() < 4 && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => bytes.len(),
    }
}

/// A path as the tools take it: relative to the project root (`.` when empty). Absolute paths
/// stay absolute (the whole VM is the person's own).
fn rel(path: &str) -> String {
    let p = path.trim();
    let p = p.strip_prefix("/workspace/").unwrap_or(if p == "/workspace" { "" } else { p });
    if p.is_empty() { ".".into() } else { p.to_string() }
}

fn clean_error(err: &str, fallback: &str) -> String {
    let e = err.lines().last().unwrap_or_default().trim();
    let e = e.rsplit_once(": ").map_or(e, |(_, m)| m);
    if e.is_empty() { fallback.to_string() } else { e.to_string() }
}

fn media_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths() {
        assert_eq!(super::rel(""), ".");
        assert_eq!(super::rel("/workspace/src/a.rs"), "src/a.rs");
        assert_eq!(super::rel("src"), "src");
        assert!(super::background_id("bg123x4").is_ok());
        assert!(super::background_id("../x").is_err());
    }
}
