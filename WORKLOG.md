# Agora — Work log

## 2026-11-17

Started from an empty directory, on WikiCraft's stack. Dev Postgres: docker container `agora-pg` on
`127.0.0.1:55433` (agora/agora/agora); server on 8790, Vite on 5200. Node isn't installed on the
host: npm runs in the `node:22-bookworm-slim` image.

- Backend (crates/server): config, sessions and API tokens (from WikiCraft), SSO ported (OIDC,
  GitHub, LDAP, SAML behind a feature; workspaces removed: single tenant)
- Audit log hash-chained by a `BEFORE INSERT` trigger (advisory lock, sha256 over the row and the
  previous hash); `audit_guard` trigger refuses UPDATE/DELETE/TRUNCATE except inside the retention
  purge (`set_config('agora.audit_purge', 'on', true)`). Verified: tampering attempts fail.
- Provider adapters: Anthropic Messages API over raw HTTP/SSE (`anthropic-version: 2026-10-21`: no
  sampling parameters; adaptive thinking with summaries; `fallbacks: "default"` for the 5.x
  models; automatic prompt caching; `web_search_20260209`), OpenAI-compatible chat completions
  (tool calls, `reasoning_content`, `<think>` splitting, usage with cached tokens)
- Claude replays: an answer's raw content blocks (thinking signatures, server tool results) are
  stored and sent back unchanged on later turns; other models get the text
- Chat: generation in a background task with a hub (snapshot + broadcast with sequence numbers, so a
  reattaching tab sees every event once), branching via `parent_id` + `chats.leaf_id`, titles,
  stop, restart recovery
- Tools: web_search (SearXNG/Brave/Tavily), fetch_url (SSRF-safe), WikiCraft retrieval per user
- Usage per model call with cost from model prices; budgets (user > max(group) > default); rate limit
- OpenAI-compatible API for personal tokens
- Web app: chat, settings, admin (overview, users, groups, models, usage, audit, web activity,
  conversation inspector, settings incl. knowledge sources)
- Verified end to end against a mock server speaking both APIs (scratchpad, not committed):
  streaming, cost arithmetic, thinking replay, blocked private fetch, tool loop, WikiCraft
  retrieval contract, OpenAI API (stream and not), audit chain; UI walkthrough in Chromium
  (Playwright in docker) without console errors, light/dark/mobile
- RAG research: WikiCraft has `POST /api/retrieve` (hybrid, permission-filtered per token) and an
  MCP server, no impersonation → per-user read-only tokens. TaskCraft: not on this machine and
  not reachable on GitHub from here; waiting for its location.
- Local model: the machine has an NVIDIA RTX Spark N1X (~96 GB GPU memory, CUDA 13.4 in WSL; WSL
  itself has 24 GB RAM). Ollama for linux-arm64 is unpacked in `~/.local/ollama` (CUDA 12/13
  backends); starting it is left to the user.

- Local model on the GPU, verified (2026-11-18): Ollama 0.40 linux-arm64 in WSL sees the RTX Spark
  N1X through the CUDA 13 backend (cc 12.1, `type=iGPU`, 110 GiB total but only ~21.7 GiB
  available: shared with WSL's 24 GB limit). qwen3:4b: 37/37 layers on the GPU, ~45 tok/s output,
  ~5,000 tok/s prompt. Through Agora it called the wiki tool on its own and answered with a
  citation. But Ollama's default context (262,144 tokens, sized from the GPU memory) made the
  chat take ~3 min and drove WSL out of memory → set `OLLAMA_CONTEXT_LENGTH` (e.g. 32768) and
  raise `memory=` in .wslconfig for bigger models.

## 2026-11-19

Agora Desktop: a desktop client (new repository `../AgoraDesktop`, egui on DbCraft's foundation)
with Agora as its backend.

- Server (`desktop.rs`, `routes/desktop.rs`, migration 0003): features `desktop` / `code` /
  `browser` granted to nobody, everyone or groups, each with settings; local connectors (MCP);
  device sign-in confirmed in the web app; device tokens; a WebSocket per connected app over
  which the chat's tool loop runs tools on the person's computer (progress, cancel, timeout);
  `tool_events` and audit events; policy pushed to connected apps on change
- Chat: a message sent from the app may name the tools of that computer it wants; the server
  intersects that with the person's grants. Tool budget per answer is the desktop's own
  (default 60) when its tools are in use. Web sessions never get a device's tools
- Web app: *Administration → Desktop* (features, connectors, devices, tool activity),
  `/desktop/link` to confirm a device (the code survives signing in), devices under Settings,
  tool calls shown in chats and the conversation inspector
- Verified end to end with a scripted mock model and a throwaway Postgres: sign-in refused
  before the grant; code tools in a `debian:bookworm-slim` dev container (list, read, edit,
  write, search, run, timeout); approval `ask` declined and approved; revoking `code` removes the
  tools; a web session asking for device tools gets none; an MCP stdio connector with a tool
  allow-list (and one that fails to start); browser tools against headless Chromium with an
  allowed-sites policy (leaving the allowed site is caught, password fields refused); audit
  chain verifies. Web pages checked in Chromium (Playwright in docker), no console errors
- Not verified: Windows and macOS (CI only), several replicas (a device connects to one)

Desktop, second round (same day): what long coding work needs, and a review of the first round.

- Tool loop (`chat.rs`): `task` tool runs a sub-agent (same model and tools without `task`, empty
  context, budget `maxSubagentToolCalls`, default 30; its calls show under it in the chat and are
  recorded like any other); consecutive read-only calls of a turn run concurrently; a conversation
  is summarized at 70% of the context window (Claude models without one on record: 200k), before
  an answer or between tool rounds, stored as `raw.compact` and used by `history()` afterwards
- System prompt gets the project's instructions and notes the app sends (clipped)
- From the review: device calls carry an id of our own (model ids repeat between answers and
  sub-agents), the person's policy is checked again before every call, NUL characters are removed
  from tool input and output (Postgres refused them, which lost the answer or the record), the
  progress buffer is bounded
- Verified with the mock model: three reads in one turn, two sub-agents at once writing files,
  summary during an answer and before one, the follow-up turn starting from the summary
- Review findings not fixed yet are listed in the README of AgoraDesktop ("Known weaknesses")
  and below

Desktop, third round (same day):

- Attachments: `attachments` table (migration 0004), `attachments` on a sent message (images up
  to 5 MB, PDFs, 20 MB per message, only for models with the vision capability), named in the
  user message's `parts`, `GET /api/attachments/{id}` for the owner; `Block::Document`; a tool
  result may carry files (`media`), which Claude gets inside the tool result and other models
  in a user message after it
- Dev container tools: `run_command` with `background`, `command_output`, `stop_command`
- Slash commands: `commands` and `fileCommands` in the `desktop` feature's settings (admin page
  has an editor); a message with `command: "compact"` summarizes instead of answering
- Web app: Attach button, drop and paste in the composer; files shown on messages
- Verified with the mock model: a background command read while running, stopped, exit code
  kept; a PNG and a PDF read by the model and attached by the person arrive as `image_url` and
  `file` parts; organization and project commands expand; files-off hides project commands;
  `/compact` and the turn after it; the web pages in Chromium without console errors
- Not verified: PDFs and tool-returned files against a real Claude or OpenAI model (the mock
  only shows what is sent)

- Commands give the model their output while they run: `run_command` returns after
  `checkAfterSecs` (default 30) or when the output matches `until`, the command goes on under
  its time limit, `command_output` reads on (also with `until`). Verified live: partial output
  after 2 s, a pattern reached at the right moment, the limit ending a command, stop ending a
  command with child processes

Claude Code as a backend (same day): provider kind `claude_code` (migration 0005),
`chat/claude_code.rs`.

- An answer runs `claude -p --output-format stream-json --input-format stream-json --tools ""
  (or `Task`) --strict-mcp-config --mcp-config … --allowedTools mcp__agora --permission-prompts
  none --setting-sources "" --disable-slash-commands --append-system-prompt …`, in an empty
  folder per chat; flags checked against Claude Code 2.1.328
- Its tools are ours: an MCP endpoint per running answer (`POST /api/mcp/{token}`, JSON-RPC
  over HTTP) calls the same `run_tool` as the tool loop, so device tools, approvals,
  `tool_events` and audit are unchanged; the per-answer tool limit applies
- Sessions: `raw.claudeCode.sessionId` on the answer, `--resume … --fork-session` for the next
  one; fresh session with the conversation as text when there is none (or it is gone)
- `collect_files` (device tool, also for the other models): terms from the model and from its
  sentence, files ranked by matches, names and what belongs together, content within a budget
- Verified with the real CLI (Haiku): one `collect_files`, two edits, a test run in the dev
  container, 13 s; a follow-up that resumed the session; a follow-up after the session was
  removed; stopping an answer (no process left)
- Not verified: with an API key instead of the signed-in account; several answers at once;
  images returned by tools through MCP; Claude Code's own sub-agents (`Task`)

### Projects (2026-11-20)
- `projects`, `project_groups`, `project_files`, `chats.project_id` (migration 0006);
  `routes/projects.rs`: list, create, change, share, delete, files
- A project belongs to its maker. Shared with everyone or groups (members: their own groups,
  admins: all), others read it and start chats of their own; chats are never shared
- For an answer: `projects::Context` on the `Job`. Instructions (only when
  `allowUserSystemPrompt`) and text files go into the system prompt, images and PDFs in front of
  the first message of every request (also after a summary), for models with vision
- Claude Code: instructions over 60 kB go through `--append-system-prompt-file`; a new session
  gets the project's images and PDFs, a resumed one has them (files added later reach it only
  with a new session)
- The size of the system prompt counts toward the point where a conversation is summarized
- Web: `/projects`, `/projects/{id}`, project chip and picker in a chat, tag in the chat list.
  Desktop: project list above the chats, folder remembered per project, `agora-agent ask --project`
- Verified with the mock model (two users, a group) and in Chromium; not with a real model, and
  not through Claude Code
- Open: auditors don't see a project's files from a conversation; no search inside files (all of
  it is sent each time); the OpenAI-compatible API has no projects

### MCP servers on the server side (2026-11-20)
- `mcp_servers`, `mcp_server_groups` (migration 0007): like local connectors (`mcp_stdio` /
  `mcp_http`, tool allow-list, `ask`/`auto`, everyone or groups), plus `secrets_enc`: env and
  headers encrypted with the provider-key cipher; the admin API only returns their names
- `mcp.rs`: async MCP client (stdio: one JSON-RPC message per line; streamable HTTP: JSON or SSE
  answer, `mcp-session-id`, a forgotten session restarts the connection). `Pool` keeps one
  connection per server and replica, restarted when `updated_at` changes or it died. Programs get
  `env_clear()` plus PATH/HOME/locale/proxy and their own env, run in `AGORA_MCP_DIR/<id>`;
  `AGORA_MCP_STDIO=false` refuses them
- Chat: `mcp` flag on send/regenerate (stored in `chats.settings`, absent = off, so the desktop
  app doesn't get them until it sends it). Tools named `<server>__<tool>`; read-only (by the
  server's `readOnlyHint`) auto calls run in parallel; at least 20 tool calls per answer when
  offered; Claude Code gets them through `/api/mcp/{token}` like the others
- Approval: the part goes out with status `asking`; `POST /api/tool-calls/{id}/decision` (only
  the chat's owner, same replica) answers a oneshot in `state.approvals`; 10 minutes, then
  `timeout`. Grant re-checked per call. Recorded in `tool_events` (feature `mcp`, no device) and
  audit (`mcp.tool`, `mcp.decision`, `mcp.server_*`)
- Web: Administration → MCP servers (list, dialog with *Check the connection* and tool
  checkboxes, tool activity), toggle in the message box, Allow/Decline on the call; help page
- Verified: unit test with a shell MCP server (env passed, server env not); end to end with a
  mock model and a mock HTTP MCP server (401 without the header, stored secret reused for checks,
  allow, decline, auto, toggle off, withdrawn access, allow-list), a stdio server through the
  running server, and in Chromium. Not verified: a real MCP server, a real model, Claude Code
- Open: credentials are the organization's, not per person (no OAuth per user); approval and
  stop only reach the replica running the answer; the desktop app doesn't send `mcp` yet

### Speech: dictation and reading aloud (2026-11-25)
- `settings.speech`: `input` and `output` are each `off`, `browser` or `provider`; defaults: no
  dictation, reading aloud by the browser. A provider is an OpenAI-compatible one from
  `providers` (it needs no chat models), with a model, voices, and prices per minute of audio and
  per million characters. No migration: it is part of the settings row
- `routes/speech.rs`: `POST /api/speech/transcriptions` (the recording as the body, up to 25 MB;
  sent on as multipart to `{base}/audio/transcriptions`) and `POST /api/speech/audio` (up to 4096
  characters to `{base}/audio/speech`, the audio streamed back). Only the organization's voices;
  an unknown one becomes the first
- Usage: `usage::record_speech` writes `usage_events` without a model row (sources
  `transcription` and `speech`); the length of a recording is the service's figure, else the
  recorder's, capped by the bytes. Speech doesn't count toward the requests-per-minute limit of
  messages; it has its own (90 per minute) and the budget check. Audit: `speech.transcribed`
  (the text only with `auditContent: full`) and `speech.read`
- Web: `speech.ts` (recorder with MediaRecorder or the browser's `SpeechRecognition`; reading
  with `speechSynthesis`, local voices only, or audio from the server in pieces cut at sentence
  ends, the next fetched while one plays; markdown reduced to what is worth hearing, code blocks
  left out). Microphone in the message box, speaker under answers, Settings & usage → Speech
  (language, voice, read every answer, send dictation right away; kept in the browser),
  Administration → Settings → Speech, help for both. CSP: `media-src 'self' blob:`
- Verified with a mock speech service: both endpoints, the limits and refusals, usage rows and
  audit events, the chain; in Chromium with a fake microphone: dictate, discard, read, stop, read
  every answer, the voice choice; the browser's own speech with stand-ins for its recognizer and
  voices (headless Chromium has neither); no console errors
- Not verified: a real speech service (OpenAI, Speaches), a real browser recognizer and real
  system voices, Safari (records MP4)
- Open: the desktop app has no speech; the OpenAI-compatible API has no `/v1/audio/*`; with the
  browser's recognition nothing is metered or recorded; docs/agora-help.pdf not regenerated

### Cloud environments: a VM per person on the server (2026-11-30)
- `cloud/`: QEMU run by Agora itself (no libvirt, no new dependencies). `vm.rs`: a qcow2 overlay
  on a cloud image (downloaded once, SHA-256 optional), seed ISO written by `iso.rs` (cloud-init:
  user `agora`, the runner as a systemd service), daemonized with pid file, QMP for power-off,
  reattached at start-up. `runner.rs`: `agora runner` (the server's own binary, copied from the
  seed at every boot) speaks JSON lines over virtio-serial; no network between server and VM.
  The service chowns the port itself at start (a udev rule alone didn't take effect)
- `tools.rs`/`collect.rs`: the desktop app's code tools ported (same scripts, limits, background
  jobs as files under /tmp in the VM). A folder per project under `/home/agora/projects`, fixed
  at first use (`cloud_folders`), `chats` for chats without one; the project's `gitUrl` is cloned
  into an empty folder; AGENTS.md/CLAUDE.md and `.agora/memory.md` go into the system note
- `cloud/mod.rs`: feature `cloud` in `desktop_features` (image, cpus, memory, disk, network,
  approval, command limit, idle stop, notice/delete days, keep running allowed, shared projects,
  max running). `cloud::session` gives an answer the code tools in the person's environment, or
  the project's when `projects.shared_env`; the desktop app's code tools give way. The VM is
  started and the folder prepared in `chat::start` before the model runs (a `cloud` part shows
  the progress), so Claude Code models get it too. Approvals reuse the MCP ones (Allow/Decline in
  the chat). Housekeeping every minute: idle stop unless `keep_running`, kept ones restarted,
  `notice_at` after the days without use (shown in the app; no email: Agora sends none), deleted
  after the grace period. Audit `cloud.created|started|stopped|kept|notice|deleted|updated|tool`;
  `tool_events.env_id`
- Routes: `GET /api/cloud`, `POST /api/cloud/envs`, `PATCH|DELETE /api/cloud/envs/{id}`,
  `…/start`, `…/stop`, `…/console`, `GET /api/admin/cloud`; `cloud` on send/regenerate (kept in
  `chats.settings`) and in the desktop app's `Wanted`; `policy.cloud` for the app
- Web: Server toggle in the message box, Cloud environment page (state, keep running, folders,
  background jobs, SSH key, console, delete, the "still needed?" notice), project section
  (repository, own environment), Administration → Cloud (settings, all environments), help for
  both. Agora Desktop: Server chip (turns Code off), `cloud` in `Wanted` and `Policy`
- Migration 0008 (cloud feature key, `cloud_envs`, `cloud_folders`, `projects.git_url`,
  `projects.shared_env`, `tool_events.env_id`)
- Verified end to end with a scripted mock model, a throwaway Postgres and a real Ubuntu 26.04
  cloud image under QEMU (`kvm:tcg`, ~60 s to the first answer): environment made at first use,
  folder `chats`, command, file write, a background web server fetched by a later command, the
  job and SSH key on the page, `tool_events.env_id`, `cloud.*` audit events; a shared project
  (its own VM, repository cloned, approvals: allowed calls ran, a declined write didn't); stop,
  delete (also while it was starting), keep running, reconnect to a running VM after Agora
  restarted. Unit tests: folder names, settings, repository URLs
- Not verified: the web pages in a browser (built and type-checked only), Agora Desktop's chip
  against a server, a real model, KVM itself (this host's user has no /dev/kvm), ARM, idle stop
  and the notice/delete timers (their queries ran, the times didn't pass)
- Open: VMs live on the replica that started them; a dev server in a VM can't be reached from the
  browser yet; environments made before a change to the seed's systemd unit keep the old unit
  (cloud-init writes it once); `cloud.tool` input follows `auditContent` like `desktop.tool`

### Cloud environments: system images and first-boot tools (2026-11-30)
- Projects: the Repository field is always shown to the owner (it was hidden until the Cloud
  feature was granted) and is in the New project dialog
- Administration → Cloud: the system image is a dropdown of the usual cloud images for the
  server's architecture (`cloud::images`: Ubuntu 26.04 — now the default — and 24.04, Debian 13,
  Fedora 44, AlmaLinux 10, Rocky Linux 10) or Other (URL or path). Older releases are left out:
  the runner (the server's binary) needs glibc 2.39. The model is told which system it is on
- First boot (`seed.rs`, `/usr/local/sbin/agora-setup`): git before the runner starts, then
  compilers, Python, Node.js/npm, yarn, pnpm, ripgrep, jq and the like (apt, dnf with EPEL/CRB
  on EL, zypper; missing packages skipped); the model is told to `cloud-init status --wait`
  rather than install in parallel. `vm_end_to_end` checks the tools with `AGORA_TEST_SETUP=1`

### Claude Code: tool calls written out as text (2026-11-30)
- A Claude Code model without Agora's code tools (Server toggle off) was asked something that
  needs a shell; Claude Code's built-in instructions still describe Bash, Read and the rest, so it
  wrote `<invoke name="Bash">` calls out as text, again and again, and the chat showed the markup.
  Reproduced with the real CLI and Agora's flags against a stub MCP server; with the code tools
  offered (also among 80+ tools) it calls `mcp__agora__run_command` as it should
- Every run is told which tools it has (`tools_note`): Claude Code's own aren't there, their
  counterparts are `run_command`, `read_file`, … (or there are none: say so, and the Server
  toggle / Agora Desktop would give them). Checked with Opus: no tools → plain answer; code
  tools → `run_command`
- `TextGuard` holds back text that may start a written-out call (`<invoke name="`,
  `<function_calls>`, not inside ``` blocks); one found stops the answer with an error that says
  how to get the tools. Such an answer's session isn't resumed, and the transcript for a new one
  cuts the markup
- Cloud asked for but not given (`cloud::session` → None) is no longer silent: logged, and the
  model is told (`Job.cloud_unavailable`, any model)

### Cloud environments: app ports (2026-11-30)
- Every folder of an environment gets a port of the server from `AGORA_CLOUD_PORTS` (8401-8499),
  for good (`cloud_folders.port`, migration 0009), leading to `guest_port` in the VM (443 unless
  changed on the environment's page). QEMU forwards it on 127.0.0.1: in `-nic user,id=net0,
  hostfwd=…` at start, and through the monitor (`hostfwd_add`) for a running VM when a folder gets
  its port or the guest port changes; at Agora's start every running VM gets its forwards
- Published with `tailscale serve --bg --https=<port>` (to `https+insecure://` for 443, `http://`
  otherwise) when the base URL is a ts.net name (`AGORA_CLOUD_PUBLISH`); unpublished when the
  environment is deleted. Needs the service user to be Tailscale's operator (it is here)
- The model is told the folder's address and port; the chat's cloud line and the environment's
  page show it. No sign-in of Agora's on app ports: tailnet-only
- A wildcard domain (`*.apps.ortic.dev` → the Tailscale IP, Caddy with Cloudflare DNS-01, routing
  by host name with a sign-in) was considered and put off: Caddy would have to take port 443 from
  `tailscale serve`
- Verified: `vm_end_to_end` (KVM) serves two apps in a VM, one forwarded at start and one added
  live, both fetched through their ports; `hostfwd_add`/`remove` on the running environment
  (started before the network was named); `tailscale serve` on a test port and off again

### Cloud environments: terminal, and deploys that killed VMs (2026-11-30)
- `deploy.sh`'s unit had the default `KillMode=control-group`: every restart of Agora killed
  the QEMU processes it had started (no clean shutdown). Now `KillMode=process` (also set in the
  installed unit). An earlier check that the VM survived a deploy matched its own `pgrep -f`
- Terminal: the serial console is a socket (`-chardev socket,…,logfile=console.log`), bridged to
  a WebSocket (`GET /api/cloud/envs/{id}/terminal`, the owner only, one connection at a time)
  and shown with xterm.js on `/cloud/:id/terminal` (loaded lazily). The `agora` user's password
  is made per environment (`cloud_envs.console_password_enc`, migration 0010), shown above the
  terminal with New password, and set with `chpasswd` at every start and when renewed. "Fit
  size" sends `stty rows/cols`. VMs started before this need one restart for the socket
- App ports that something else holds on the server are left out at start (QEMU would refuse
  to start with them)
- Verified with `vm_end_to_end` (KVM): password set, login on the socket, a command run

### Projects: Server by default, and what runs without asking (2026-11-30)
- Per person and project (`project_prefs`, migration 0011; `PUT /api/projects/{id}/prefs`),
  set under "On the server" on the project's page: new chats start with Server on; file changes
  and commands (none | those beginning like a listed one | all) run in the cloud environment
  without asking. Applies to existing chats of the project too (read when an answer starts)
- Listed commands (`cloud/auto.rs`): every part of a line (split on `&&`, `||`, `;`, `|`, `&`,
  line ends) must begin with a listed one as whole words; `$(…)`, backticks, `<(…)` and output
  redirected to a file always ask. Quotes aren't parsed, which only ever makes a line ask
- Admin: Cloud → "People may let commands and file changes run without asking"
  (`personalAuto`, on by default; only matters with approval `ask`)

### Chat list: chats waiting for the person (2026-12-01)
- A call waiting to be allowed remembers its chat (`mcp::Pending.chat_id`); `GET /api/chats/waiting`
  lists the person's chats with one (in memory, on this replica, like the decision itself)
- The sidebar asks every 4 s (also in a background tab): those chats get a pulsing dot and a
  highlight, the phone's menu button a dot, the tab's title the count, e.g. "(2) Agora"

### Cloud environments: more ports, for databases and other apps (2026-12-01)
- `cloud_ports` (migration 0012): name, the server's port (same `AGORA_CLOUD_PORTS` range as the
  folders'), the port in the VM, and the kind: `tcp` passed on as it is (`tailscale serve
  --tcp=<port> tcp://127.0.0.1:<port>`, checked by hand on 1.104), or `http` like the folders'.
  Folders take free ports from the bottom of the range, these from the top
- Added and removed on the environment's page (`POST/DELETE /api/cloud/envs/{id}/ports`, the
  owner only, audited): forwarded at once in a running VM (`hostfwd_add`/`hostfwd_remove`), at
  every start, and restored with the rest at Agora's start; unpublished when the environment is
  deleted. At most 20 per environment; one per port in the VM
- The model is told the ports and that services must listen on 0.0.0.0 with users allowed from
  other hosts (QEMU's forwards arrive on the VM's network card, not on 127.0.0.1)

### Cloud environments: a file manager (2026-12-01)
- `/cloud/:id/files` (button Files beside Terminal; for whoever may use the terminal, while it
  runs): folders with breadcrumbs or a typed path, hidden files on request, upload (button or
  drop, with progress, Replace/Skip when the name is taken), download of files and of folders
  as `.tar.gz`, new folder, rename/move, delete, text files up to 1 MiB shown and changed, new files
- `cloud/files.rs` over `Vm::exec` (shell scripts, paths only as arguments): `find -printf` for
  listings (5,000 entries at most), `dd` for reads in 8 MiB chunks (the runner replies with 24 MiB
  at most), uploads streamed in 4 MiB chunks into a temporary file next to the target and moved
  into place at the end (4 GiB at most; the API's 32 MB body limit doesn't apply to a streamed
  body, tested), folders packed with tar in /tmp and removed after the download
- Responses with `Content-Disposition` aren't compressed, so downloads keep their length
- Audited as `cloud.files` (download, upload, folder, move, delete, write); no runner change
- Verified: `vm_files` (KVM, ignored by default) boots a VM and runs every operation, a 9 MiB
  upload read back identical; and a TCP port: a server on 0.0.0.0:3306 in the VM reached through
  `hostfwd_add`, gone after `hostfwd_remove`

### Chat: commands, a queue, and the cloud environment in the header (2026-12-01)
- Commands in the message box (`/` lists them; arrows, Tab, Enter; values offered for
  /model, /effort, /project): /clear and /new (a new chat in the same project, taking over model
  and switches), /model, /effort, /server, /web, /project, /rename, /retry, /copy, /export
  (Markdown), /stop, /instructions. They run in the browser; a line under the box says what they
  did. `/etc/hosts …` (no command word) is a message; an unknown `/word` is an error, kept in the box
- Messages typed while an answer is written are queued above the box (× removes one) and sent
  as one message when it is done; after Stop they wait (Send now). No second message goes out
  between sending and the answer's start (`starting`)
- Header: a Cloud menu left of the model (status dot; Start/Stop; Terminal; Files in the chat's
  folder; the chat's app; the other ports, TCP ones to copy; the environment's page). The
  project's environment when it has one, otherwise the person's. Folders carry their `projectId`
- Checked in a headless browser with mocked API data (menu, completion, unknown command, queue,
  the menu at 390 px); the queue going out when a real answer ends isn't exercised there

### Chat list: answers running and answers not opened yet (2026-12-01)
- `chats.answered_at` (set when an answer is stored) and `chats.read_at` (`POST /chats/{id}/read`,
  sent when the chat is opened and when an answer finishes while it is shown); migration 0013
  counts everything before it as seen
- `GET /chats` gives each chat `answering` (a message is `streaming`) and `unread`
- Sidebar, next to the waiting dot: a spinner while answering, a dot and bold title for an unread
  answer, the other chats dimmed; the list is fetched every 3 s while an answer runs, else every
  30 s (an answer started elsewhere shows up within that). Help (user) updated
- Verified with a mock model and a throwaway Postgres: answering while the browser is gone, unread
  after it ends, cleared by `read`; in Chromium: spinner, then dot, opened chat read, no console errors
- Not verified: the desktop app (shows no markers, doesn't mark chats read)

### Sidebar: chat list menu (2026-12-01)
- Projects moved to the lower box above Administration; a "Chats" heading with a menu (sliders
  icon, a dot on it when not on the defaults): Search (the field shows only when asked for or
  while it has text; Esc clears it), Mark all as read (`POST /chats/read`), Show: all / active
  (answering or waiting) / unread / pinned / without a project, Group by: day / project / none
- Filtering is client-side over the list `GET /chats` returns (its 200 latest); a chip under the
  heading shows a filter and clears it. Group headings fold (not while searching), show the count
  on hover and, folded, whether a chat in them wants attention. Choices in localStorage
  (`agora-chat-list`). Grouped by project, the project tag on each chat is left out
- Verified in Chromium against a throwaway Postgres (DOM, not visually): each grouping, folding,
  filter + search, mark all read

### Claude Code models: images and PDFs (2026-12-01)
- Claude Code models were created without `vision`, so attachments were refused. `claude -p
  --input-format stream-json` takes image and document blocks as the API does (checked with a
  PNG and a PDF), and the message already goes to it as blocks: only the capability was missing
- Default capabilities for `claude_code` models match Anthropic's; the manual model form ticks
  Images for Claude and Claude Code; migration 0014 turns `vision` on for existing ones
- Not covered: a session started over (the old one gone) gets earlier messages as text only, so
  their files are left out; PDFs returned by tools still aren't passed to Claude Code

### Answers cut off by a restart (2026-12-01)
- A deploy stopped an answer waiting in `command_output`: it was stored as `stopped` with that
  call still `running` (its end never came), so the chat showed a spinner on an idle chat
- `finish` stores calls still running or asking as `stopped` (shown as such), and an answer
  stopped because the server shuts down as an error saying so, like `recover` does

### Long unattended answers (2026-12-01)
- A model asked to work for 10 hours refused: tool calls per answer were capped (desktop policy,
  default 60, at most 500 in code), and it didn't know its limits
- Desktop policy: tool calls per answer 0 = no limit (cap removed); new `maxAnswerMinutes`
  (0 = no limit, the default). Past it, tool calls return `TIME_UP` and the model sums up; one
  that doesn't is stopped 15 minutes later (`WRAP_UP`), stored as an error saying so
- The model is told its limits in the system prompt (desktop and cloud sessions), and to keep
  going rather than ask whether to continue
- The monthly budget is checked before each tool call, not only when the answer starts
- Not covered: no automatic follow-up answer when one ends; a restart still cuts an answer off

### Chat: /continue (2026-12-02)
- `/continue 5h` (or `60m`, `1.5h`, up to 48h; `off`): until then "continue" is sent whenever an
  answer of the chat ends, so long work goes on unattended. Stored as `settings.continueUntil`
  of the chat (no migration); the server sends it (`routes::chats::after_answer`, called when an
  answer ends), so it goes on with the browser closed and, via `resume_continues`, after a restart
- 10 s after a finished answer, 60 s after a failed one; not after one the person stopped (Stop
  also turns /continue off), nor when the chat went on otherwise (the leaf is claimed with
  `UPDATE … WHERE leaf_id = <answer>`, so two replicas or the person can't both go on)
- If the answer already ended when the command is given, the page sends "continue" at once. An
  open chat polls `GET /chats/{id}` every 4 s while on and idle to follow answers the server
  started; a line above the message box shows until when, with Turn off
- Verified against a throwaway Postgres and a mock OpenAI-compatible provider: a 12 s cadence
  that ends at the deadline with no client, resume after a restart mid-answer, no continue after
  Stop; in Chromium: the command, the line, answers appearing, Turn off; no console errors
- Not covered: the desktop app (no command there); a failing provider is retried every 60 s
  until the deadline

### Chat header on phones
- Up to 860 px (sidebar hidden) the top bar has a + (New chat) on the right; up to 600 px the model
  picker is a bot icon (the name in its tooltip and the menu, like the cloud button), the chat's
  title gives its room to the project picker, and the model and cloud menus span the header
- Verified in Chromium at 390 px and 1200 px (desktop unchanged); not on a real phone

### Reconnect after a broken answer stream (phones)
- Chat.tsx: when the stream of an answer fails with a network error (or closes before `done`),
  the banner says "reconnecting…"; the chat is loaded again and its live answers followed
  (`/messages/{id}/stream`, which starts with a snapshot) after 1 s, backing off to 30 s, and at
  once when the page becomes visible, gets focus or goes online. One reader per answer
  (`following`), so text isn't applied twice
- Verified in headless Chromium through a TCP proxy that drops all connections mid-answer
  (with and without emulated offline): the answer completes, no doubled text, banner cleared.
  Not on a real phone. Not covered: a message whose POST broke off before the server got it
  (it is not re-sent); file uploads (Files.tsx) don't resume

### Chat list: new chat from a project's group (2026-12-02)
- Grouped by project, a project's heading shows a + left of the chat count on hover (always on
  touch screens): it opens `/?project=<id>`, a new chat in that project. The heading is now a
  div holding the fold button, the + link and the count (a link can't sit inside a button)
- Verified in headless Chromium (fresh database): + appears on hover, leads to the project's new
  chat without folding the group; clicking the label or count still folds. Not on a phone

### Pictures in the chat (2026-12-02)
- Images a tool returns (PNG/JPEG/GIF/WebP up to 10 MB) are kept as attachments of the answer
  (`kept_media` in chat.rs); the tool part's `media` carries their id, the chat shows thumbnails
- `svg` code blocks (and `xml` ones holding an SVG) and `mermaid` blocks are drawn as images
  (data: URL, so scripts in them don't run; sized from the viewBox); toggle picture/code; Mermaid
  is loaded on first use; a block that can't be drawn stays code. The system prompt says so
- Verified in headless Chromium (fresh database, mock model + mock MCP tool returning a PNG):
  tool image, SVG and Mermaid shown in dark mode, script in the SVG didn't run, broken diagram
  stays code. Not checked: a follow-up turn after a kept tool image, real Desktop/cloud tools

### README brought up to date (2026-12-02)
- README: cloud environments (features, a section with what the server needs, their variables in
  the configuration table), chat commands, queue, `/continue`, pictures, chat list, `KillMode` in
  the systemd setup, `AGORA_STATIC_DIR`, the source layout (`cloud/`, `mcp.rs`, `chat/`)
- Help → Overview chart: cloud environments in the server column (tool calls to them, app ports
  from people's side); `docs/agora-overview.png` taken from it
- New screenshots (light and dark) with demo data: a project chat with an MCP tool call, a drawn
  Mermaid diagram, the Cloud menu in the header; `docs/agora-help.pdf` printed again from
  `/help/all` (it predated speech, MCP servers and cloud environments)
- How: a throwaway database, a mock OpenAI-compatible model and a mock stdio MCP server; only
  `GET /api/cloud` was faked in the browser (no VM here). Scripts in /tmp/readme (not kept)
- Not checked: the chart in dark mode and in the printed help beyond the first pages

### Several cloud environments per person, shared per environment (2026-12-02)
- Settings: environments per person (`maxEnvs`, 1 by default), of one person running at once
  (`maxRunningPerPerson`), `sharing` (was `sharedProjects`); per person another number under
  Admin → Cloud → Per person (`cloud_users.max_envs`, 0–50; `PUT /api/admin/cloud/users/{id}`)
- An environment has a name and an owner, who shares it like a project: everyone or groups
  (`cloud_envs.access`, `cloud_env_groups`). Those it is shared with start it and work in it;
  the owner manages it. Projects' own environments are gone: migration 0015 gives each to its
  project's owner, shared the way the project was, and sets it as the project's environment
- Where a chat works (`cloud::resolve`): the chat's (`settings.cloudEnv`, kept from its first
  answer, chosen in the Cloud menu), else the person's choice for the project
  (`project_prefs.env_id`), else the project's (`projects.env_id`), each only if they may work in
  it; else their default (`cloud_users.default_env`, else their oldest), made at first use
- Verified: migration 0015 over old-style rows (a person's, a shared project's and an unshared
  project's environment) in a throwaway PostgreSQL; on a test server with a mock model: limits and
  the per-person number, default, rename, sharing with a group, what a sharee may not do, and the
  environment of chats across project default, personal choice, unsharing, sharing turned off and
  a limit of 0; the pages in headless Chromium. Not checked: with a VM that really starts (the
  test image didn't exist on purpose), `maxRunningPerPerson` with running VMs, Agora Desktop

### Next
- Desktop review, server side: a device token is a full account credential (can approve another
  device, create API tokens, use admin routes): restrict what `agd_` tokens may call; group and
  user changes in `routes/admin.rs` don't push policies; `tool_events.input` ignores the
  `audit_content` setting; `login_start` rate limit is per IP behind a proxy
- Integration tests in `crates/server/tests` (mock provider, fresh database per test)
- TaskCraft connector once its API is known; per-person credentials (OAuth) for MCP servers; `mcp` in the desktop app
- Desktop: packages and installers, replay of tool results for non-Claude models, calls routed between replicas
- File attachments (images, PDFs), knowledge bases of Agora's own (pgvector)
- TOTP/passkeys (port from WikiCraft), SIEM export of audit events, budget alerts

## Chat: readable labels for background-command tool calls

- `command_output` and `stop_command` were shown as "Tool command_output" with raw JSON. They now read
  "Follow <command>" / "Stop <command>": the command is looked up from the `run_command` in the same
  answer whose output says "… as bgNNN …" (falls back to the id). Opened, they show `$ command`, the id,
  and what it waits for (waitSecs / until). `collect_files` reads "Gather files <query>" with terms/paths.
- Verified: `npm run build`; the id regex against both run_command messages. Not checked in a browser.

## Chat: long chats stay fast

- Every streamed piece of text re-rendered every message of the chat and parsed all of their Markdown
  (with highlighting) again: the cost of a token grew with the chat. Now: `Markdown` is memoized
  (plugins/components hoisted), `UserMessage`/`AssistantMessage` are `memo` with stable callbacks
  (latest-ref) and siblings compared by id; stream events are applied in batches (60 ms;
  `start`/`part`/`done` at once); a chat shows its newest 30 messages, "Show earlier messages" adds 30
  more (keeping the scroll position, starting at a message of the person); messages before the last 4
  get `content-visibility: auto`.
- Verified in headless Chromium, 400-message chat (Markdown, code, tables, 3 tool calls per answer),
  a 3 KB answer streamed in 8-character pieces: before 4.5 s script, 0.9 s layout, 7 long tasks
  (longest 957 ms); after 0.3 s script, 22 ms layout, no long tasks. Load 2.0 s → 0.6 s. Stays at the
  bottom while streaming; "Show earlier" moves nothing on screen. Script: /tmp/pw/longchat.mjs.
- Not done: the server still sends the whole chat (all branches, tool outputs) in one response;
  find-in-page only sees the messages shown.

## Chat: the reading position survives a trip to another app (phone)

- Coming back to a long chat on a phone, the thread stood somewhere else: the browser had either
  reloaded the page (it then opened at the end, with only the newest 30 messages) or laid it out anew
  (other viewport height, off-screen messages measured again) while nothing held the position.
- Now the chat notes the first message in view and where its top stands (`agora.pos.<chat>` in
  sessionStorage, written 250 ms after scrolling and when the page is hidden). Returning to the page
  scrolls back to it (again after two frames and 350 ms, for layout that settles late); a reload
  shows enough earlier messages to include it and scrolls there, unless the chat went on since
  (another leaf): then it opens at the end. A thread following its end stays at the end, also when
  its height changes (address bar, keyboard: `ResizeObserver`). Messages carry `data-mid`.
- Verified: `npm run build`; headless Chromium at 390x844 on a 60-message chat
  (/tmp/pw/readpos.mjs): reload in the middle and among the earlier messages, hidden → resized and
  scrolled away → visible, at the end with a smaller viewport: same message, same offset each time.
- Not checked on a real phone (iOS Safari, Android Chrome): going to the background is simulated
  with a `visibilitychange` event.

## Chat: optional browser notifications when a chat waits for you

- Optional, per browser (Settings → Notifications, off by default, `agora-notify` in localStorage):
  when a chat starts waiting for the person (a call they have to allow, `/chats/waiting`, polled every
  4 s also in the background), the browser shows a notification with the chat's title. Not for what
  already waited when the page loaded, not again while it keeps waiting, not for the chat open in a
  focused tab. One per chat across tabs (`tag`). Shown through a small service worker
  (`web/public/notify-sw.js`, caches nothing; phones show notifications only that way); a click
  focuses an Agora tab and opens the chat there (or opens a new tab). Help text in help/User.tsx.
- Only while Agora is open in a tab: no Web Push (would need VAPID keys and a server-side sender).
- Verified: `npm run build`; headless Chromium against the real server with `/chats` and
  `/chats/waiting` faked (/tmp/pw/notify.mjs): off by default, nothing while off, permission +
  service worker on turning on, nothing for chats waiting at load, one notification for a new one
  (the browser's `getNotifications()` lists it), no repeat, the worker's click message opens the
  chat, nothing after turning off.
- Not checked: a real click on a system notification (headless has none), phones, Safari/Firefox.

## DeepSeek

- DeepSeek works as an OpenAI-compatible provider; Admin → Models has a "DeepSeek" preset
  (`https://api.deepseek.com/v1`), the help page and README name it.
- Its thinking mode returns 400 in a tool loop unless the assistant turn carries its
  `reasoning_content` back. The OpenAI adapter now keeps the streamed reasoning (`Outcome.reasoning`),
  the tool loops (chat and sub-agents) put it in the assistant turn as `Block::Reasoning`, and it is
  sent as `reasoning_content` only to models whose name contains "deepseek" (also through OpenRouter or
  vLLM); others and Anthropic leave it out. Not stored: later turns get no old reasoning, as DeepSeek asks.
- Cached tokens: DeepSeek's `prompt_cache_hit_tokens` count as cache reads.
- Verified: `cargo test -p agora llm::` (new test for the body), `npm run build`, clippy.
- Not checked: against the real DeepSeek API (no key here).

## Hands-free conversation

- Off by default: Settings → Speech "Hands-free conversations" (`handsFree`, kept in the browser)
  shows the button. A button beside the microphone starts a conversation: it listens, ends the recording by itself
  after a pause (Settings → Speech: 1–4 s, default 1.5), sends it, reads the answer aloud (whether
  or not "read every answer" is on), then listens again. Ends with the button, when nobody speaks for
  ~45–60 s (silent recordings aren't uploaded), on a microphone error, or on leaving the chat pages;
  it carries over from the start page to the new chat. State lives in `speech.ts` (`useConversation`).
- Pause detection: the browser's recognition, by the time since its last result; the speech
  service, by a loudness meter (Web Audio analyser, adaptive noise floor) on the recording.
- The starting tap unlocks sound for later (one shared `<audio>` element, an AudioContext, an empty
  utterance: Safari) and takes a screen wake lock while it lasts.
- Verified: `npm run build`; headless Chromium with a fake microphone file (2 s tone, silence)
  against the real server with a mock model + mock OpenAI audio endpoints: seven turns without a
  click (~3.3 s each), new chat carried over, silent microphone ends it after ~60 s without uploads.
- Not checked: real speech, the browser's own recognition (needs Google's service), phones/Safari,
  noisy rooms.

## Chat: /schedule (repeating tasks), 2026-12-05

- `/schedule <when> <prompt>`: `daily 08:00`, `weekdays 08:00`, `weekends 10:00`, `mon,thu 09:30`,
  `weekly fri 16:00`, `every monday 9am`, `hourly`, `every 30m|2h|1d` (5 min to 30 days); `run`
  (once now), `off`; without arguments it says what is set. On the start page it creates the chat
  (titled after the prompt). Parsing, labels and next runs are on the server (`schedule.rs`,
  chrono-tz, the browser's time zone; summer time handled, missed runs not made up for)
- Stored as `settings.schedule` of the chat (no migration); set only through
  `PUT/DELETE /api/chats/{id}/schedule` (PATCH ignores the key); audit `chat.schedule_set` /
  `chat.schedule_removed`, runs are `chat.prompt` with `command: schedule`. At most 25 per person
- Server loop every 20 s (`schedule::spawn`): a due run is claimed by replacing the schedule only
  if unchanged (one replica wins), then sent like `/continue` (`chats::send_unattended`, shared
  now). Skipped while an answer is being written; why a run failed is kept as `lastError`
- Chat list: `schedule` per chat; calendar icon (red after a failed run), not dimmed, tooltip with
  the next run, filter *Scheduled*; deleting one asks with a message naming the schedule. Chat page:
  a line above the message box (next run, Run now, Remove, asks first); polls every 20 s for runs
- Verified: unit tests (parsing, labels, next runs incl. time zones/summer time, intervals);
  against a throwaway Postgres and a mock model: due runs started the chat (title written) and
  followed the last answer, next run moved on; PATCH can't set it; Chromium: options, new chat via
  the command, sidebar icon/tooltip, delete confirmation, `/schedule run`, Remove declined/accepted,
  no console errors; fmt + clippy clean
- Not covered: the desktop app (no command there); several replicas only reasoned about

## 2026-12-05: chat list shows unread & active chats by default

- New filter *Unread & active* (unread, answering or waiting for you), the default; two tabs
  *Unread & active* (with a count) / *All* above the list in place of the "Chats" label. The other
  filters stay in the sliders menu (chip as before). The open chat always stays in the list (it is
  read once open); a search looks through all chats under this filter; empty: "Nothing unread or
  active. Show all chats"
- Stored list prefs get `v: 2`; older ones lose their `filter` (their `all` was the old default),
  so everyone starts on the new default once
- Verified: `npm run build`; Chromium against a real server with `/api/chats` faked
  (/tmp/pw/filter.mjs): default shows the 3 of 5, All shows 5 and is kept over a reload, an old
  stored `all` is reset, open quiet chat stays, empty state + its button; help and README updated
- Not covered: the mobile layout (only the desktop sidebar was looked at)

## 2026-12-05: MCP servers: people's own sign-in (token or OAuth), and a catalogue

- `mcp_servers.auth`: `server` (the organization's credentials, as before), `token` (each person
  pastes one; header and prefix configurable, default `Authorization: Bearer`) or `oauth` (MCP
  authorization spec: 401 `resource_metadata` / well-known protected-resource metadata → the
  authorization server's metadata (RFC 8414, OIDC, or the 2025-03-26 defaults) → dynamic client
  registration unless the admin gives a client ID/secret → code flow with PKCE and `resource` →
  refresh when a token runs out or the server answers 401). Only for servers at a URL
- `mcp_auth.rs`; tables `mcp_user_auth` (encrypted per person), `mcp_oauth_pending` (15 min);
  the registered client is kept encrypted in `mcp_servers.oauth_client_enc` (cleared when the
  address, scope or client change; changing address or sign-in removes people's sign-ins)
- Pool keyed by (server, person) for personal servers; a person's tools only once they connected;
  `GET /api/mcp-servers` says `auth`/`connected`; `PUT …/{id}/token`, `DELETE …/{id}/connection`,
  `POST …/{id}/oauth`, `GET /api/mcp/oauth/callback` (→ `/settings?mcpConnected|mcpError#tools`);
  audit `mcp.connected`/`mcp.disconnected`. Admin *Check the connection* uses the admin's own sign-in
- Web: Settings → *Tools of your services* (Connect token / Sign in / Disconnect); admin dialog
  *Sign-in* section; *Add a server* opens a catalogue (`web/src/pages/admin/mcpCatalogue.ts`: GitHub,
  GitLab, Atlassian, Notion, Linear, Sentry, Stripe, Hugging Face, Context7, Microsoft Learn,
  Grafana, Playwright); chat toggle counts only connected servers
- Verified: against a mock MCP server with its own authorization server (/tmp/mcpauth/mock.py,
  flow.sh, chat.sh; throwaway pg on 55445): stdio+personal refused, wrong/right token, discovery +
  registration + PKCE + callback, replayed callback refused, a token running out refreshed, a chat
  with a mock model called both tools with the person's own credentials, after disconnecting only
  the other was offered; Chromium screens (/tmp/pw/mcpauth.mjs), no console errors; unit tests,
  fmt, clippy
- Not covered: the catalogue's real services (addresses from the vendors' docs, not connected
  here); Claude Code as the model (same `tools_for`, so it should just work); several replicas
  (pending sign-ins are in the DB, connections per replica as before)

## 2026-12-06: MCP servers limited to certain models

- What: an MCP server can be offered to chosen models only (Admin → MCP servers → "With which models";
  empty = every model). Migration 0018 adds `mcp_servers.models uuid[]`; `mcp::tools_for` takes the
  chat's model and skips servers not meant for it (normal and Claude Code chats); `/api/mcp-servers`
  returns `modelIds` so the chat's Tools switch only lists servers for the chosen model. Unknown model
  ids are dropped on save (all unknown: 400). Help → Admin documents it.
- Verified: /tmp/mcpauth/models.sh (server 8798, throwaway pg on 55446, mock MCP + mock model): with the
  server limited to model A, A's request offered `tokenmock__whoami` and B's offered no tools; after
  resetting to every model, B got it too. fmt, clippy -D warnings, tests and the web build pass.
- Not done: limiting single tools of a server per model; the admin dialog wasn't checked in a browser.

## 2026-12-07: chats seen before open at once (kept in the browser)

- What: `web/src/chatCache.ts` keeps chats as last seen: the last 8 in memory (switching chats), the
  last 30 in IndexedDB `agora-chats` (reload, new tab), per person, emptied on sign-out and when a
  chat is deleted. `ChatPage` shows the copy at once and loads `GET /api/chats/{id}` as before; the
  server's copy replaces it entirely (messages gone elsewhere disappear). While the copy is shown
  (`refreshing`) a thin bar runs over the thread and nothing is sent from it: typed messages are
  queued and sent once the chat has loaded; edit, regenerate and *Run now* wait. The copy is
  updated after loading, when an answer ends and when the page is left. `ChatData` moved to api.ts.
  IndexedDB rather than sessionStorage: its ~5 MB limit is too small for the long chats this is for.
- Verified: throwaway server 8799 + pg 55449, a chat of 600 messages (3.4 MB JSON), Chromium with
  `/api/chats/{id}` delayed 3 s (/tmp/pw/chatcache.mjs): first open 3.65 s; back to it in the tab
  0.2 s; after a reload 0.6 s, both with the bar until the server's copy arrived; a message added
  on the server meanwhile was absent from the copy and there after loading; sign-out left 0 chats
  in IndexedDB. Typecheck and web build pass.
- Not covered: sending while the copy is shown was not tried with a model (the queue is the one
  used while an answer is written); chats never opened still load in full (paging or `since` on
  `GET /api/chats/{id}` would be the next step).

## 2026-12-08: project choice in the middle of a new chat

- What: like the Android app, a new chat shows its project choice below "How can I help" (a larger
  button "Project: X" / "No project: choose one", dashed while none is chosen) with a line on what a
  project brings; the header's project menu is hidden while it is shown (it returns once the chat
  has messages, for moving it). Shown only when the person has projects. `ProjectMenu` got a `hero`
  variant (menu centred below the button) in web/src/pages/Chat.tsx, styles `.project-hero`.
- Verified: web build passes; throwaway server 8799 with two projects, Chromium at 1400x880 and
  390x800 (/tmp/pw/hero.mjs): menu opens centred, picking sets `?project=`, button and hint update,
  no header picker on the new-chat page.
- Not covered: sending a first message with a mock model (the project id path is unchanged).

## 2026-12-08: connectors of one's own (mailbox, mail and HTTP listeners)

- What: *Connectors* in the sidebar above Projects (`/connectors`, web/src/pages/Connectors.tsx).
  `crates/mailcp` is the library half of github.com/ortic/rust-mailcp (without its CLI, setup
  wizard and MCP transports; secrets literal only, `net::forbid_private`, `watch::start` returns
  its tasks). `user_connectors.rs`: table `user_connectors` (+ `user_connector_events`, migration
  0019), API `/api/me/connectors` (+ `/check`, `/token`), public `POST /api/hooks/{id}`; one mailcp
  application per person (an account per mail connector) kept in `state.mail`, rebuilt when a
  connector's `updated_at` changes; mail tools `mail_…` in chats (chat.rs `run_mail_tool`: asks
  before writes, recorded in `tool_events`); new mail (IMAP IDLE) and HTTP requests become events,
  handed to the connector's chat with `send_unattended` like `/schedule` (up to 10 per message,
  waiting while an answer is written). Admin switch `personalConnectors` (Settings), audit
  actions `userconnector.*`.
- Verified: throwaway server 8799 + pg 55448 + GreenMail (docker, 3143/3025) + mock model
  (/tmp/conn): creating (validation errors), *Check* signs in to IMAP and SMTP; a mail sent to the
  box arrived in its chat within seconds with its text; hook: 401 without/wrong token, 202 with
  Bearer and with `?token=`, a repeated `Idempotency-Key` arrived once; in a chat `mail_find` ran
  unasked, `mail_compose` waited for the decision and the mail reached the other mailbox; tool
  events and audit rows written. Chromium (/tmp/pw/connectors.mjs): sidebar order, list, both
  dialogs, token dialog, phone width, no console errors. fmt, clippy -D warnings, unit tests.
- Not covered: a real provider (Gmail, Fastmail: TLS, app passwords, IDLE over hours); OAuth
  sign-in isn't there; several replicas (events are deduplicated by key, scheduled mail lives on
  the replica's disk); the mail tools aren't given to Claude Code models; the admin switch was
  not clicked through in the browser.

## 2026-12-08: several listeners per mailbox

- What: mail listeners are connectors of their own (kind `mail_listener`, `config.mailboxId`, migration
  0020 which also converts a mailbox's former `listen` setting): a mailbox can have any number, each
  with filter, instructions, model and chat; a message goes to every listener it fits. A mailbox is
  watched while it has an enabled listener; removing a mailbox removes its listeners. Up to 50
  connectors a person. Page: buttons Mailbox / Mail listener / HTTP listener.
- Verified: on the test instance (GreenMail), one mailbox with two listeners (all mail / subject
  "invoice") and a second mailbox with one: "Invoice 43" reached both listeners' chats with their own
  instructions, mail to the second mailbox its listener only; a listener for someone else's mailbox id
  is refused; migration 0020 turned the existing `listen` mailbox into a listener keeping its chat.
  Chromium: list (listeners under their mailbox), the listener dialog, no console errors.
- Found: of two mails sent within milliseconds, the second became an event only when the next mail
  arrived: the watcher checks, then starts IDLE, and GreenMail doesn't announce what came in between.
  IDLE is now refreshed every 2 minutes (crates/mailcp/src/watch.rs), which bounds that delay; the
  race itself is upstream's (rust-mailcp) and not closed. Not tried against a real IMAP server.

## 2026-12-09 — Pictures and speech by other models

- A model of an OpenAI-compatible provider can be marked "makes pictures" or "makes speech"
  (`capabilities.generates` = `image` | `audio`, price in `params.unitPrice`: per picture or per
  million characters; default voice `params.voice`). No migration: both live in the JSON columns.
- Such models leave the model picker, `/v1/models` and `catalog::for_user`; chat models with tools
  get `generate_image` (prompt, size, model) / `generate_audio` (text, voice, instructions, model)
  for the ones the person may use (`chat/generate.rs`, also offered to Claude Code over its MCP).
- `llm::openai::generate_image` (b64_json or a URL it downloads) and `generate_speech`; the type is
  sniffed from the bytes. The result is a tool part (`feature: generate`) with media kept as an
  attachment (audio types now kept too); pictures go back to models with vision. Usage recorded
  under the generating model (`source = 'generate'`, tokens + units × unitPrice, via
  `usage::record_extra`), added to the message's cost; tool_events + audit `generate.image|audio`.
- Web: picture/speech summary lines, an audio player with download, admin "What it does" field.
- Verified end to end with a mock provider (chat tool calls, `/images/generations`,
  `/audio/speech`): picker hides the generators, image reaches the chat model as image_url, costs
  0.04 per picture and 15/M chars recorded, player plays a WAV in headless Chromium.
- Not done: Gemini/OpenRouter image output through chat completions (`modalities`), music or sound
  effects APIs, image editing (an input image), streaming audio.


## 2026-12-09 — File changes side panel in the chat

- Web only: `components/ChangesPanel.tsx` collects the `write_file`/`edit_file` calls (feature
  `code`: cloud environment, Agora Desktop, Claude Code via our MCP tools) of the shown branch,
  per file in order of the first change; declined/blocked/failed calls are left out, ones waiting
  or running are marked. Edits are shown as a line diff (LCS of `old`/`new`, prefix/suffix trimmed),
  writes as all-added lines, with +/− counts per file. A header button (file count) toggles it;
  open/closed is remembered in localStorage (`agora.changesPanel`). Right panel on wide screens
  (the chat column makes room via `.main:has(> .changes-panel)`), full-screen over the chat ≤ 860 px.
- Verified with /tmp/pw/changes.mjs (fresh DB, chat faked with page.route): counts, declined edit
  left out, reload keeps it open, close; screenshots at 1400 px and 390 px.
- Not done: the file's whole current content or a net diff over several edits (the server only has
  the tool inputs), jumping from a change to its call in the thread.

## 2026-12-10: rules of mail listeners (senders → projects, who may instruct or act)

- What: a mail listener has ordered rules (senders as addresses or domains, subject words → project,
  access); the first that fits decides; a default project and "mail no rule fits: information / ignore".
  Access: `inform` (as before), `instruct` (the sender's requests are carried out, mail writes wait for
  the person's confirmation), `act` (also without asking: replies (not to all) to the mail that arrived,
  mail to the rule's senders/domains, filing, drafts in that mailbox; anything else asks), `ignore`.
  `instruct`/`act` need the sender confirmed by the topmost `Authentication-Results` (dmarc=pass, or
  dkim=pass for the From domain); otherwise the event is downgraded to `inform` with a note. A listener
  has a chat per project (`user_connector_chats`, migration 0021); events keep project, access, sender
  and allowed recipients and are batched per (project, access). The grant reaches the answer as
  `Job.mail_grant` (`send_unattended`'s new argument). HTTP listeners got a project too.
- Verified: unit tests (rule order, sender/domain matching, header verification incl. forged lower and
  body headers, grants per call); end to end on GreenMail with a mock model (/tmp/rules: setup.sh,
  send.py, llm.py): signed "shop" mail from bob → Shop chat, `mail_compose` reply ran unasked and reached
  bob; signed other mail → Acme chat, reply waited for confirmation; unsigned mail → downgraded, spam
  ignored, others → Acme; chats carry their project's context. Chromium: the rule editor, no console errors.
- Not covered / known risk: a provider that adds no `Authentication-Results` leaves a forged one in the
  incoming mail as the topmost header, which would pass; Gmail, Fastmail, M365 add theirs. Not tried with
  a real provider. A sender in several projects is handled by ordered rules (subject words), not by the
  model choosing the project.

## 2026-12-13: videos by other models (LTX-2.5)

- A model of an OpenAI-compatible provider can be marked "makes videos" (`capabilities.generates` =
  `video`; `params.unitPrice` per second of video, `params.seconds` default length). Chat models with
  tools get `generate_video` (prompt, seconds 1–60, size, model).
- `llm::openai::generate_video`: OpenAI's Videos API (`POST /videos` with `seconds` as a string as
  OpenAI takes it, `GET /videos/{id}` every 5 s until completed/failed, `GET /videos/{id}/content`),
  all within `AGORA_GENERATE_TIMEOUT_SECS`; stoppable; progress shown in the tool part ("40% done").
  The job id must be a plain name (it goes into the path). mp4/webm/mov sniffed; videos kept as
  attachments up to 100 MB (pictures and audio stay at 10 MB). Usage `units` = the job's `seconds`,
  else the one asked for; audit `generate.video`. The chat model can't watch the result.
- `/api/attachments/{id}` serves single byte ranges (206, `Accept-Ranges`), which Safari needs for video.
- Web: video player with download in the chat, "Makes videos" in Admin → Models with default length.
- Not done: remix, audio models that make music. Not yet tried against the LTX server itself (its
  OpenAPI doesn't describe bodies).

## 2026-12-13: videos from a picture

- `generate_video` takes `image`: a picture of the chat (PNG, JPEG, WebP; attached by the user or
  made with generate_image) by file id, attachment name or `latest`; an unknown one is answered with
  the chat's pictures. The job is then sent as multipart/form-data with the picture as the file
  `input_reference` (OpenAI's Videos API), the other fields as text; without one, JSON as before.
- The chat names such calls "Video from a picture by …" (film icon; video calls were labelled
  "Picture by" before).
- Verified: `makes_videos_from_text_and_pictures` runs both requests against an in-process mock
  Videos API (JSON body, multipart with the file part, progress, download, seconds); picking by
  id/name/latest. Not tried against the LTX server, and not whether it wants the picture's size to
  match `size` (OpenAI does).

## 2026-12-13: models shared from people's computers (Agora Desktop + Ollama)

- What: a desktop feature `models` ("Share models"). A device that may share announces the models of its
  Ollama over its WebSocket (`models`); the server keeps a provider per device (kind `openai`, base URL = its
  own relay route `/api/desktop/relay/{provider}`, a random token as key) and model rows for them. Requests to
  such a model go down the socket (`llm`) and come back as `llmHead`/`llmChunk`/`llmEnd`; a dropped request
  sends `cancel`. Models are offered only while the device is connected (`providers.online`) and shares them
  (`models.withdrawn`); administrators can rename, restrict and disable them like any model. Migration 0022.
- Verified: unit tests; end to end with a scripted device and with the real `agora-agent serve` against a
  stand-in for Ollama: a second user sees the models, a chat streams, Stop cancels at Ollama, Ollama stopped
  or app closed removes the models, server restart marks them offline, grant withdrawn and given back.
- Not covered / known: an error before the answer starts (Ollama not running) is a 502, which the model
  client retries (three requests to the device). Admin pages built, not looked at in a browser. Speech
  settings can still pick a shared provider (no audio routes). Needs a single replica. Not tried with a real Ollama.

## 2026-12-13 — Agora Desktop: local model servers of any kind (speech, pictures, video)

Server side of the design "running and sharing local model servers" (app side: AgoraDesktop
`local_servers.rs`). Generalizes the Ollama sharing of `desktop-shared-models`.

- Policy `shareKinds`: the "models" feature's config `{ kinds: [speech, image, video] }`; chat
  is always included. Administration → Desktop → Share models has a checkbox per kind.
- `models` entries carry `kind` (and `state`, ignored); kinds the policy doesn't take are left
  out. Speech, image and video models get `capabilities.generates` = audio/image/video, so they
  are the generate_audio / generate_image / generate_video tools (and can be the read-aloud model).
- One relay route `GET|POST /api/desktop/relay/{provider}/{*path}` for the paths of all four kinds
  (`relay_path_allowed`). An app that says `modelRequests: true` gets `model_request` (JSON body,
  or `body_base64` for multipart) and answers with `model_status`, `model_response_head`, binary
  frames (id length byte, id, data) and `model_response_end`/`model_error`; older apps keep `llm`
  for chat. `queued`/`starting` extend the wait for the head by the app's `timeoutSeconds`.
- Video jobs: the id of a `POST /videos` answer is kept per connection (job → model); polling a
  job of a connection that is gone answers 404 "the video was lost: … disconnected".
- Verified: unit tests (kinds, paths, frames, multipart model name, relays both ways); end to end
  with the test server in /home/agora/shared-models-test (`local-servers-e2e.sh`): real
  agora-agent with a stand-in TTS server that loads 3 s, `/api/speech/audio` with the device's
  model as read-aloud model → it started on demand, 300 KB audio came back in binary chunks (4.1 s),
  Ctrl+C on the agent stopped the server and took the model offline.
- Not verified: a video end to end (needs a chat model that calls generate_video); the chat
  doesn't show "starting … on …" (the status only lengthens the wait); a cold start longer than
  the HTTP client's read timeout (`AGORA_MODEL_TIMEOUT_SECS`, 300 s) still fails.

## 2026-12-13: README and overview chart: local models shared from Agora Desktop

- What: README (intro, Features → Models and Agora Desktop, "Models on someone's own computer", the Desktop
  settings table gets *Share models*) says that Agora Desktop starts local model servers (llama-server,
  Ollama, speech/picture/video servers) on demand and shares them. The help overview chart
  (`web/src/pages/help/Overview.tsx`) gets a "Local models, shared" box in Agora Desktop, a "model requests"
  arrow from the server to it, a line in the Agora box and an "On people's computers" box among the models;
  the overview text and the Ollama section of help/Models say the same. docs/agora-overview.png re-rendered.
- Verified: `npm run build`; the chart looked at in a 1140 px screenshot (that is the new PNG).
- Not redone: docs/agora-help.pdf (still the old chart and text).

## 2026-12-14: A message that wasn't sent goes back into the message box

- What: the composer empties when the person presses Enter; if the server then doesn't get the message
  (the connection drops before the stream's `start`, an HTTP error, creating a new chat fails, no model),
  `Chat.tsx` puts the text and attachments back in the box (before anything typed since) and the error
  banner says so. `run()` now returns whether the server took the message. Automatic prompts (/continue,
  /schedule "run") aren't given back. The start page now shows the error banner too (it showed none).
- Verified: `npm run build`; Playwright on a throwaway DB with a mock model, requests broken with
  `page.route`: new chat failing (connection reset), a chat message with the connection reset (text stays
  after the reconnect too), a 500, then a normal send (box empties).
- Not handled: if the connection breaks after the server saved the message but before `start` arrived,
  the message is both in the thread (after the reconnect) and in the box.

## 2026-12-14: File changes panel shows what commands changed (cloud environments)

- What: the panel only knew `write_file`/`edit_file` calls, so files a script, `sed`, a generator or
  `git checkout` changed through `run_command` were missing. Now, in a cloud environment, each `run_command`
  is bracketed by a git snapshot of the folder (`cloud/tools.rs`: `git add -A` into Agora's own index
  `.git/agora-changes.index`, `write-tree`; the person's index and stash stay untouched) and a
  `git diff --relative` against it afterwards; the files it changed (path, added/modified/deleted, +/−, the
  hunks, capped at 200 files / 20k chars per file / 100k per command) go on the tool part as `changes`
  (`Done.changes`). `ChangesPanel.tsx` lists them per file as "Changed/Created/Deleted by a command" with
  the command line; binary files without a diff.
- Verified: unit tests `cloud::tools::tests::changes` (parsing) and `changes_in_git` (the scripts against a
  real repo: modified/added/deleted, ignored files skipped, own index untouched, subfolder paths relative);
  clippy, fmt, `npm run build`; the panel in Playwright with a faked chat (write, command with 4 files,
  edit, a command that changed nothing).
- Not tested: a real answer in a running VM (runner exec of the scripts).
- Not covered: folders outside git; Agora Desktop dev containers (the app runs the tools, it would have to
  do the same); a background command's changes are attributed to the next `run_command`; untracked big
  files a command writes are hashed into the repo's objects (loose, unreferenced, removed by git gc).

### Chat: the queue is kept by the server (2026-12-17)

- Messages typed while an answer is written are stored on the server (`queued_messages`, migration
  0023) instead of the tab's sessionStorage, so closing the tab loses nothing. When the answer is
  stored the server sends them together as one message (`queue.rs`, called from `chat::finish` and
  after the job), with the model/options of the last one; after a restart pending queues go out.
- Stop holds the queue (`chats.queue_held = 'stopped'`); a failed send holds it with the reason.
  Routes: `POST /chats/{id}/queue` (`send: true` sends at once), `POST /chats/{id}/queue/send`,
  `DELETE /chats/{id}/queue/{item}`; `GET /chats/{id}` returns `queue`. At most 20 per chat.
- The page shows the server's queue and polls (1 s) while it is about to go out, following the answer
  the server started.
- Verified with a mock model: by API (tab gone, remove one, stop + send now, nothing running, model
  disabled → held with reason, restart mid-answer); headless Chromium (/tmp/pw/queue.mjs: tab closed
  and reopened, combined message streams on the new page; queue2.mjs: tab open, Stop → Send now).
  fmt, clippy, tests pass.
- Not covered: Android/desktop apps (they don't use this queue).

### Queue: the desktop app's tools go with a queued message (2026-12-18)

- `POST /chats/{id}/queue` keeps the device and its `desktop` choice (code, browser, connectors); when the
  queue goes out the answer gets those tools if the app is still connected. The Android and desktop apps
  now use the server's queue (their in-memory queue stays as a fallback for older servers).
- Verified by API: desktop- and Android-format requests are stored and sent together. Not covered: a
  signed-in device (tools reaching the queued answer).

### Recent projects on the start page (2026-12-20)

- `GET /api/projects` gives `lastChatAt` (latest `updated_at` of the person's own chats in the project).
  The new-chat page shows the five most recently used projects as buttons below the project menu; a
  click starts the chat in that project, a click on the chosen one goes back to no project.
- Verified: web build, fmt, clippy; headless Chromium on a fresh DB with chats in 3 of 4 projects
  (buttons in recency order, project without chats left out, click selects the project). Not covered:
  Android/desktop apps.

### `/effort` for Claude Code models, and kept with the chat (2026-12-23)

- The effort menu and `/effort` are offered for models that answer through Claude Code too (the server
  already passed `--effort` on). `/effort` opens the list of levels.
- A level chosen in an existing chat is saved in its settings: it was lost on reload, and `default` fell
  back to the level the chat was started with. The saved level is only used for Claude models that think.
- Verified: web build, fmt, clippy, tests; headless Chromium with a stand-in `claude` logging its arguments
  (high, max after a reload, default after a reload, a wrong level). Not tested: the real Claude Code,
  switching to an OpenAI-compatible model; Android/desktop apps not looked at.

### SSH bridge through Agora Desktop (2026-12-23)

- New feature `bridge` (migration 0024; hosts, approval) under *Administration → Desktop*. While a person has
  the bridge open in their app (`{"type":"bridge","open":true}` on its WebSocket), answers with a cloud environment
  or the app's tools get `bridge_ssh` and `bridge_hosts`, whichever client the message came from. The calls go to the
  device that has it open (`Session::device_for`), which runs its own `ssh`. Closed: the model is told how the user
  opens it. Opening and closing are audited (`desktop.bridge_opened`/`_closed`), calls like any tool.
- Not covered: files between an environment and a host other than as text on `stdin`; port forwarding; several
  replicas (the app must be connected to the one that answers, as for its other tools).
- Verified: fmt, clippy, tests, web build; end to end with a mock model, `agora-agent serve --bridge` and a real sshd, the message
  sent as the web app does with a cloud environment (its VM couldn't start there): closed, declined, approved with input, exit code,
  host not allowed, unknown and changed host key, time limit, app ended mid-command; the admin card and the call in the chat in Chromium.

## 2026-12-24: a NUL character in a file diff no longer leaves an answer "streaming" forever

- Chat 01a2a780 looked stuck: its answer had ended, but Postgres refused to store it (`\u0000` in
  `parts`). Tool inputs and outputs were stripped of NULs; the diffs of what a command changed weren't.
- `parse_changes` strips them; the saves while streaming and the final one scrub everything. Failing
  saves while streaming are logged (once in a row) instead of ignored. When the final save fails, the
  answer's text and state are stored without its tool calls.
- Database: that message restored from the audit log, tool events and Claude Code's session file (the
  file diffs of its last two commands are missing).
## 2026-12-25: orchestration: agents with a chat of their own

- `task` (the sub-agent inside an answer) no longer needs the tools of a computer or cloud environment: any answer with tools gets it
  (`settings.agents.enabled`; with such tools the Desktop policy's switch must allow it too). Its tool calls that only read run at the
  same time; it takes a `type`.
- New `crates/server/src/agents.rs`: `start_agent` makes a chat with `parent_chat_id` (migration 0025, plus `chats.agent` jsonb) and sends
  the prompt through `send_unattended_with`, so the agent is answered by the normal pipeline (any model, Claude Code too, compaction,
  stop, usage, audit) and inherits the web/knowledge/MCP/cloud switches and the desktop session of the answer that started it. Without
  `background` the call follows the agent's answer and returns its report (several run side by side); with it the call returns at once.
  `wait_agents` collects reports, `message_agent` sends a follow-up (same context), `stop_agent` stops one.
- Background reports: when an answer ends, `agents::after_answer` sends the reports of the chat's finished, unreported background agents
  into it as one message (command `agent`), unless the chat is answering (then after that answer). The person stopping an answer stops
  its agents and nothing wakes the chat; deleting a chat stops and deletes its agents' chats. The "Runs in the background" card in the
  stored message is updated when the report went back.
- Kinds of agents (`settings.agents.types`: name, description, prompt, model, read-only), limits `maxRunning` (per person) and `maxDepth`
  (0-3; default 1: agents start none). A read-only agent is offered only tools that read and `run_tool` refuses others.
- Worktrees: `start_agent` with `worktree: true` (cloud environments) runs `git worktree add -b agent/<id> .worktrees/agent-<id>` in the
  project folder (excluded through `.git/info/exclude`); the agent's answers get a `Target` rooted there (`Target::in_worktree`).
- Claude Code: its sub-agent tool arrives as `Agent` in newer versions; the relay now takes both names, so its cards show again. Claude
  Code models get the four agent tools through the same MCP endpoint.
- `GET /api/chats` leaves agents' chats out unless `?agents=true` (other clients keep their flat list); items carry `parentId`,
  `GET /api/chats/{id}` carries `parent`.
- Web: agent cards with Open, agents nested under their chat in the list, a banner in an agent's chat, Administration → Settings →
  Sub-agents, help pages.
- Verified with a mock OpenAI-compatible model against a fresh DB: two foreground agents in one turn (one of a read-only kind: no `task`,
  no agent tools), follow-up with `message_agent` (second turn in the same chat), background agent waking the parent, `wait_agents`
  (no second delivery), Stop on the parent (agent stopped, no wake-up), delete; the list with and without `agents=true`; the pages in
  Chromium (cards, nested list, banner, admin section; no page errors). fmt, clippy -D warnings, tests.
- Not verified: the worktree inside a real cloud environment (only its git script, in a scratch repository), agents under a Claude Code
  model and the `Agent` name (no `claude` binary here), agents with the tools of a desktop device. An answer without any tool gets no
  agent tools. A background agent that needs a confirmation waits in its own chat (it shows in the list and in the waiting notice).
  The Android and Desktop apps don't show agents' chats yet (cards work, without Open).

### Limit of answers at once (same day)

- `settings.maxRunningAnswers` (Administration → Settings; empty: unlimited). Past the limit an answer isn't refused but waits in line
  (`crates/server/src/gate.rs`, first come first): the message is stored and "streaming" as usual, the chat shows "Waiting for a free
  place on the server (N ahead)" (activity `queued`), Stop works, and it starts when a place is free. The answer's time limit runs from
  then. Everything goes through it: send, regenerate, the chat's queue, schedules, `/continue`, agents and their reports.
- An answer that only waits for its agents (`start_agent` without background, `wait_agents`) gives its place up meanwhile and takes it
  back without waiting, so a limit of 1 can't deadlock an answer with its agent; for a moment there can be a few more than the limit.
- Per server process; answers that wait are lost with a restart like those being written (marked interrupted). Requests through the
  OpenAI-compatible API aren't counted.

## 2026-12-26: agents' worktrees go with their chats

- Deleting a chat now covers the agents of its agents too (stopped and hidden; before, only the first level).
- Deleting an agent's chat, or the chat above it, removes its git worktree and `agent/<id>` branch (`agents::remove_worktrees`,
  script `REMOVE_WORKTREE` in `cloud/tools.rs`). Never forced: uncommitted, new or unmerged work (also commits on no branch, and
  worktrees of its own agents inside) keeps both. Files git ignores go with the worktree. Kept ones, and those in an environment that
  doesn't run, are looked at again every hour for 90 days; no environment is started for it.
- "Merged" means contained in the commit the project's folder is on; squashed or cherry-picked work counts as unmerged and stays.
- Agents started before this don't have their place stored (`agent.env`, `agent.root`): their worktrees aren't touched.
- Verified: a test of the script in a scratch repository, and end to end in a real (nested) cloud environment with a mock model: merged,
  idle, nested and still working agents removed; an unmerged commit and a new file kept; the unmerged one removed by the housekeeping
  after it was merged and the server restarted.

### The chat list's filters and sub-agents (same day; also in the Desktop and Android apps)

- "Unread & active", "Active" and "Unread" go for each sub-agent's chat by itself (`chatEntries` in `Layout.tsx`): before, all agents of
  the open chat showed, finished ones too, and "Active" listed unread ones. The open chat stays.
- Agents of agents show under the topmost chat (they were counted on the tab but never listed), and an agent whose chat isn't in the
  list (a search that found only the agent, a chat past the list's limit) is an entry itself. A search shows every agent it found. A
  folded group's dot counts the agents in it.
- Server: an agent stopped with its parent's answer stayed unread for good (it ended after it had been marked read); `answered_at` is
  now set before the message is done, so that marking a report as read always comes after it.
- The Desktop and Android apps have the same rules and now load the list again by themselves (before, only after something was done in them).
- Verified: agents stopped, waited for, in the foreground and in the background against a mock model; the web list's filters in Chromium with faked chats;
  unit tests of the rules in both apps. Not verified: the apps' own reloading of the list on a device.

### Only what changed of a chat (same day; used by the Android app)

- `GET /chats/{id}` answers with `syncedAt`; given back as `?since=`, only the messages that changed since (and those being written) are
  sent, with `ids`, every message the chat has. Without `since` the whole chat comes as before (the web app).
- Migration 0026: `messages.changed_at`, set by a trigger on every update. `syncedAt` lies a minute back, so that a change whose
  transaction was still open isn't missed.
- Verified: a 5.8 MB chat (120 messages) with nothing new is 618 bytes instead of 945 KB compressed; an edited, a new and a removed message
  arrive in the Android app (emulator). Not covered by an automated test.

## 2026-12-27: a sub-agent's model and effort chosen for its task

- `start_agent` and `task` take `model` and `effort` (`agents::choice_properties`): the models with tools the person may use, with price,
  description and whether they take effort (at most 30, the answer's own always among them; `task` without Claude Code models). The model
  is told to take a cheaper one for simple work and a dearer one only when asked or clearly needed.
- Order: what the call names, then the model of the kind of agent, then the answer's own. Without `effort` an agent inherits the answer's
  level, unless the call names another model: then that model's default. Models that take no effort level get none (`ModelRow::takes_effort`).
- `task` with another model (`chat::with_model`) runs with that model's endpoint, instructions, parameters and prices, and without the tools
  of MCP servers that aren't offered to it.
- `settings.agents.chooseModel` (Administration → Settings → Sub-agents, on by default) turns it off. Cards name the model and effort.
- Verified against a mock of both APIs: default, cheaper model with and without effort, an OpenAI-compatible model from a Claude one and
  the other way round, an unknown name, the switch off, an MCP server limited to one model; usage recorded under the model that ran; the
  card and the settings page in Chromium. Unit tests of the list and the parameters. fmt, clippy, tests.
- Not verified: how well real models choose; agents under a Claude Code model (its own sub-agents inside an answer are unchanged).
  `message_agent` can't change the model or effort. The Android and Desktop apps don't show them on their cards.

## 2026-12-29: the web app loads only what changed of a chat

- The web app showed its kept copy of a chat (`chatCache.ts`) but loaded the whole chat again behind it, and nothing could be sent
  until that was there. Now it asks with `?since=` as the Android app does (`openChat` / `fetchChat`): also when it reconnects, and
  when it polls for what `/continue`, a schedule or the queue started (before: the whole chat every 1 to 20 s).
- Without a copy (first time in a browser, not among the last 30 chats, a copy from before this change), or when a message is missing
  after putting both together, the whole chat is loaded as before.
- `ids` of `GET /chats/{id}?since=` comes in the messages' order.
- Verified in Chromium at 20 Mbit/s with a 17 MB chat (204 messages): 3.3 s and 5.1 MB before and at first opening, then 0.4 s and 4 KB;
  an edited, a new and a removed message; polling with `/continue`. Not verified: reconnecting after a broken stream. No automated test.
