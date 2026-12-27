# Agora

An internal AI platform for your organization: everyone chats with the models the organization
allows (Claude, any OpenAI-compatible service, models running on your own hardware, even local
llama.cpp or Ollama models that people share from their own computers), answers can
draw on your internal wiki and your services' tools, models can work on code in a virtual machine
on the server (or on people's computers), and the organization stays in control: who used what, what it cost,
what was searched on the web, and a tamper-evident audit trail of all of it.

Built on the same stack as [WikiCraft](https://github.com/ortic/WikiCraft): a **Rust** backend
(axum, sqlx, PostgreSQL) and a **React + TypeScript** web app, shipped as a single binary.
Inspired by [LibreChat](https://github.com/danny-avila/LibreChat) and
[Open WebUI](https://github.com/open-webui/open-webui), with the focus on what companies need
when they roll such a tool out.

![A chat in Agora: in a project, the model searches the issue tracker through an MCP server and draws what it found; the cloud environment and the model in the header](docs/screenshots/chat.png)

<sub>Screenshot with demo data. Dark theme: [docs/screenshots/chat-dark.png](docs/screenshots/chat-dark.png)</sub>

## How it fits together

![People and their computers, the Agora server, and where the models run](docs/agora-overview.png)

## Features

**Chat**
- Streaming answers with Markdown, tables and highlighted code (with copy buttons)
- Model picker per chat; Claude's reasoning and local models' `<think>` shown as a collapsible thought process
- Edit a message or regenerate an answer: each becomes a branch you can flip through (‹ 1 / 2 ›)
- Answers keep being written when you close the tab; reopen the chat and it picks up the stream; *Stop* at any time
- Chat list with search, pinning, renaming and automatic titles, grouped by day or project, filtered (unread & active by default, or all, pinned, …); chats with an answer being written, an answer not read yet or a tool call waiting for you stand out
- **Commands** in the message box (`/model`, `/effort`, `/project`, `/server`, `/web`, `/new`, `/retry`, `/export`, …); messages typed while an answer is written are queued and sent after it
- **`/continue 5h`**: "continue" is sent whenever an answer ends, until then, by the server (also with the browser closed and across restarts), for long unattended work
- **`/schedule`**: repeating tasks: `/schedule weekdays 08:00 <prompt>` (or `daily`, `mon,thu 09:30`, `every 2h`, …) sends the prompt in that chat on a schedule, by the server, in the person's time zone; scheduled chats are marked in the chat list, which asks before deleting one
- **Pictures**: images returned by tools shown in the chat, `svg` and `mermaid` code blocks drawn
- **Pictures, speech and videos by other models**: models marked in Admin → Models as making images (`/images/generations`), speech (`/audio/speech`) or videos (`/videos`, OpenAI's Videos API as Sora and LTX servers offer it: the job is asked about until done, then downloaded; a video can start from a picture of the chat, sent as `input_reference`) of an OpenAI-compatible provider are offered to chat models (Claude Code too) as the tools `generate_image`, `generate_audio` and `generate_video`; the result is shown in the chat (picture, audio or video player), kept with the message and charged to the generating model (price per picture, per million characters or per second of video); for speech, the voices and languages an administrator lists for a model are offered to the chat model to choose from (`language` is sent to servers that take it, such as Qwen3-TTS). In a cloud environment, `list_chat_files` and `save_chat_file` copy the chat's files (attachments, made pictures, audio and videos) into the project
- Per-chat instructions; light and dark theme; works on phones (an answer stream that breaks off reconnects)
- **Projects**: chats that belong together, with instructions and files (text, images, PDFs) the model gets with every message; private, or shared with everyone or with groups (the others start chats of their own in it); optionally with its repository and the cloud environment its chats work in
- **Images and PDFs** attached to a message (button, drop or paste), for models that read them
- Tokens, cost and time under every answer

**Models**
- **Claude** through the Anthropic Messages API: adaptive thinking, effort levels, prompt caching, server-side fallback on declined requests, Claude's own web search
- **Claude Code** (`claude -p` on the server) as a model, with Agora's tools only (also in cloud environments); images and PDFs too
- **Any OpenAI-compatible API**: OpenAI, DeepSeek, Azure-style gateways, LiteLLM, OpenRouter, and models in your own network: **Ollama, vLLM, llama.cpp, LM Studio, LocalAI**
- **Models shared from people's computers** through Agora Desktop, which starts `llama-server`, Ollama or other local model servers on demand (see below)
- Model discovery (`/models`), list prices for Claude filled in automatically, your own prices for the rest
- Access per model: everyone, or selected groups; per-model instructions, default effort, temperature

**Knowledge (RAG)**
- **WikiCraft** as a knowledge source: the model searches the wiki while answering (hybrid keyword + semantic retrieval) and cites the pages
- Everyone connects their **own read-only token**, so the wiki's permissions apply to every search: Agora never sees a page the person couldn't open

**Tools of your services (MCP)**
- **Connectors of one's own**: a person connects their **mailbox** (IMAP/SMTP: models find, read and summarize their mail in their chats, and write, file or delete it as far as the person allows, asking first) and **listeners** (new mail, or an HTTP address for webhooks) that hand what arrives to a chat, where a model answers it
- **MCP servers** the Agora server connects to (at a URL, or a program it starts): their tools in every chat, the web app included, for the groups you choose; only the tools you allow; optionally each call confirmed by the person in the chat (who may let a server's read-only tools, or all of them, run without asking in a project of theirs, unless it always asks); every call recorded
- **Per server or per person**: the organization's credentials, or each person's own (a token they paste, or an **OAuth** sign-in per the MCP authorization spec), so calls act with their permissions
- A **catalogue** of well-known servers (GitHub, Atlassian, Notion, Linear, Sentry, …) to start from

**Web search, tracked**
- SearXNG, Brave Search API, Serper (Google results) or Tavily, plus page reads, as tools the model decides to use; or Claude's own web search
- **Every search and page read is recorded**: who, which chat, query or URL, engine, result URLs, status
- Private network addresses are never fetched (DNS checked and pinned, redirects re-checked); block list for domains

**Speech**
- **Dictation** (a microphone in the message box) and **answers read aloud** (a speaker under each answer; optionally every answer by itself), and an optional hands-free **conversation** mode, turned on in the settings (speak, pause: it is sent, the answer is read aloud, it listens again)
- Each is off, done by the browser itself (no setup; the computer's own voices, the browser's speech recognition), or done by a **speech service**: any OpenAI-compatible provider with `/audio/transcriptions` and `/audio/speech` (OpenAI, or Whisper and Kokoro/Piper on your own server through Speaches or LocalAI)
- Through a speech service it is priced (per minute, per million characters), counts toward budgets and is recorded in the audit log; recordings are not stored

**Usage, cost and budgets**
- One record per model call: tokens (input, output, cache read and write), provider-side searches, cost, latency, status
- Dashboards per day, person, model and group; CSV export; everyone sees their own usage
- **Monthly budgets** per person, per group or a default, enforced before each request; rate limit per person

**Audit**
- Append-only audit log: sign-ins (and failures), every prompt and answer (full text or metadata only, your choice), searches, page reads, knowledge searches, API calls, every administrative change
- **Hash-chained in the database**: every event's hash covers its content and the previous hash; triggers refuse `UPDATE`, `DELETE` and `TRUNCATE`. Verify the chain in the UI or with `agora verify-audit`
- **Auditor** role: reads the audit log, usage and conversations, but changes nothing. Opening someone's conversation is itself audited
- Deleted chats disappear for their owner but stay available to auditors for a retention period; audit retention configurable
- Filters and CSV / JSONL export

**Accounts and sign-in**
- Local accounts, **single sign-on** with OpenID Connect (Microsoft Entra ID, Google, GitLab, Okta, Keycloak, Authentik, …), GitHub, **LDAP / Active Directory** and **SAML 2.0**, several at once, with **group sync** from the identity provider
- Roles: owner, admin, auditor, member; personal API tokens

**Cloud environments (VMs on the server, one or several per person)**
- Models work on code in a **virtual machine on the Agora server** (QEMU, started by Agora itself): with the person's computer off, from the web app or a phone; the *Server* switch in the message box
- One per person, or as many as administrators allow (for everyone and per person); each has a name, a project names the one its chats work in, and a chat can choose another
- **Shared per environment**: its owner shares one with everyone or with groups, who then work in the same machine
- A folder per project, its repository cloned; usual development tools installed at first boot
- **Apps being built are reachable**: every folder gets a port of the server (HTTPS on the tailnet name with Tailscale), plus ports for databases and other apps
- A **terminal** and a **file manager** in the browser; started on first use, stopped when idle, removed after a question to the owner when no longer used
- Granted by administrators, with sizes, network access, and whether people confirm each command and file change (or let chosen commands run without asking per project)
- **Every tool call is recorded** (tool activity and audit log), like the desktop app's

**On people's computers (Agora Desktop)**
- [Agora Desktop](https://github.com/ortic/AgoraDesktop) is a client of this server: models work on **code in dev containers**, drive **a browser**, and use **local connectors** (MCP servers) on the person's computer
- **Local models for everyone**: the app starts model servers on the person's computer when their model is asked for (**llama-server** / llama.cpp, Ollama, or servers for speech, pictures and video) and stops them when idle, within a GPU memory budget; people allowed to *Share models* offer them to the whole organization. Requests go down the app's connection (the server needn't reach the computer); access, budgets, usage and audit apply as for any model
- **Nothing is available until an administrator grants it**: the app itself, code, the browser and each connector, to everyone or to groups; allowed container images, allowed and blocked sites, and whether the person confirms each change
- **Long work** (also in cloud environments): no limit on tool calls unless you set one, a time limit per answer, and a model can hand parts of the work to **sub-agents** with a context of their own (admins can turn that off), calls that only read run at the same time, and a conversation that outgrows the model's context window is **summarized** and goes on; a project's `AGENTS.md` or `CLAUDE.md` and its notes in `.agora/memory.md` are given to the model
- **Sub-agents**: a model with tools can hand work to other instances of a model. A quick one runs inside the answer (`task`); a larger
  one gets a **chat of its own** (`start_agent`) that you can open, read along and write into, and that is stored, metered and audited
  like any chat. The answer waits for its report, or lets it work **in the background**: the report then comes with `wait_agents`, or
  the server sends it into the chat as a message when the agent is done (also with the browser closed). In a cloud environment an agent
  can work in a **git worktree** of its own on a branch `agent/<id>`; deleting the
  chat removes both once the work is committed and merged. Administrators set how many run at once per person, whether agents
  may start agents, whether the model that starts one may choose its **model and effort** (a cheaper one for searching, say; among the
  models the person may use), and define **kinds of agents** (instructions, a model, only tools that read) under Administration → Settings
- **Slash commands** for the app are defined by administrators (`/name` stands for a prompt); commands from people's own files can be turned off
- Devices sign in through the browser (so single sign-on applies), are listed per person and can be signed out by them or by an administrator
- **Every tool call is recorded**: who, which computer, which tool with which input, how it ended; in the audit log too

**API**
- **OpenAI-compatible API** (`/api/v1/models`, `/api/v1/chat/completions`, streaming) with personal tokens: point your editor, scripts or tools at Agora and the same access rules, budgets, usage records and audit apply

## Quick start (Docker)

```bash
export AGORA_DB_PASSWORD=$(openssl rand -hex 16) AGORA_SECRET_KEY=$(openssl rand -hex 32)
docker compose up -d            # builds the image the first time
open http://localhost:8790      # the first visit creates the owner account
```

Then: **Administration → Models → Connect a provider**, add models, and start chatting.
**Help** in the web app (bottom left) explains using Agora and, for administrators, setting it up: the
ways to run models (the Claude API, Claude Code on the server, Ollama or other hardware of your own),
single sign-on, groups and budgets, web search, audit, MCP servers, Agora Desktop, cloud environments and the server's settings. The
same as a document: [docs/agora-help.pdf](docs/agora-help.pdf).
Keep `AGORA_SECRET_KEY` safe and unchanged: it encrypts provider keys and connector tokens.

## Running it on your own machine (systemd)

Without Docker: Agora as a systemd user service, rebuilt from your checkout in one command.
Needs PostgreSQL (with a role named like your login and a database `agora`), Rust and Node.js,
and lingering so it starts at boot without a login:

```bash
sudo -u postgres createuser $USER && sudo -u postgres createdb -O $USER agora
sudo loginctl enable-linger $USER
./scripts/deploy.sh --install   # writes ~/.config/agora/agora.env and the agora.service unit, builds, starts
./scripts/deploy.sh             # every later deploy: build web app + server, swap the binary, restart
```

The binary and its data live in `~/.local/share/agora/`; the running version is only replaced
after a successful build. Settings are in `~/.config/agora/agora.env` (back it up: it holds
`AGORA_SECRET_KEY`); logs with `journalctl --user -u agora -f`. With [Tailscale](https://tailscale.com),
`--install` sets the base URL to the machine's tailnet name; then serve it over HTTPS with
`tailscale serve --bg --https=443 http://127.0.0.1:8790`. The unit stops only Agora itself on a
restart (`KillMode=process`): the cloud environments it started keep running and are picked up
again.

## Claude Code as a model

A provider of the kind **Claude Code** makes the server answer with `claude -p`: Claude Code's
own agent loop (its context handling, planning, sub-agents) writes the answer, and Agora relays
it. Claude Code must be installed on the server (`AGORA_CLAUDE_BIN`, default `claude`).

- It gets **none of its built-in tools** for files, commands or the web, so nothing runs on
  the server. Its tools are Agora's, offered over MCP for the length of an answer: web search
  and page fetches, your knowledge sources, and the tools on the person's computer through
  Agora Desktop. Grants, confirmations and the record of every call are the same as with any
  other model. Its sub-agents are kept when the Desktop settings allow sub-agents.
- The server account's own Claude Code setup (settings, hooks, commands, MCP servers) isn't used.
- **Who pays:** with an API key on the provider, that Anthropic account; without one, the
  account `claude` is signed in with on the server. Check Anthropic's terms before serving
  several people from one personal subscription.
- A chat continues the Claude Code session of its previous answer; sessions are kept by Claude
  Code in the server account's home (per chat, under `AGORA_CLAUDE_DIR`). A session that is gone
  is replaced by a new one that is given the conversation as text.
- Add the models by name as `claude --model` takes them (`sonnet`, `opus`, `haiku`, or a full
  model name). Set their prices if you want Agora's own cost figures; without prices the cost
  Claude Code reports is shown.

## Running a model on your own hardware

Any server with an OpenAI-compatible API works. With [Ollama](https://ollama.com):

```bash
ollama serve                        # listens on 127.0.0.1:11434
ollama pull gpt-oss:20b             # or qwen3, llama3.3, mistral-small, …
```

Set a sensible context length: Ollama otherwise sizes it from the GPU memory (up to 256k tokens),
and that KV cache alone can exhaust memory: `OLLAMA_CONTEXT_LENGTH=32768 ollama serve`.

**Windows on ARM / WSL (e.g. NVIDIA RTX Spark):** Ollama's Linux ARM64 build uses the GPU through
WSL with its CUDA 13 backend (compute capability 12.1; the CUDA 12 backend skips it). Start it with
`LD_LIBRARY_PATH=/usr/lib/wsl/lib`. The GPU shares memory with WSL, so WSL's memory limit
(`memory=` in `%UserProfile%\.wslconfig`, default half the RAM) caps the model size: raise it
(e.g. `memory=96GB`, then `wsl --shutdown`) for models beyond ~20 GB such as `gpt-oss:120b`.

In Agora: *Connect a provider → Ollama on this machine* (base URL `http://127.0.0.1:11434/v1`),
then *Add models*. Mark it in its description as the model for confidential data: nothing leaves
your network. vLLM (`vllm serve <model>`, base URL `http://host:8000/v1`) is the better choice for
many concurrent users.

**Models on someone's own computer (Agora Desktop):** people you grant *Share models* (Admin →
Desktop) can offer the models of their computer to everyone: those of its Ollama, and **local model
servers** the app runs itself, such as `llama-server` (llama.cpp) for a GGUF chat model or a Python
server for speech, pictures or video (which kinds besides chat may be shared is ticked under *Share
models*). The app starts such a server when its model is asked for, waits until it has loaded, and
stops it after it was idle; servers that don't fit its GPU memory budget together take turns. The
server needn't reach that computer: requests go down the app's WebSocket and the answers come
back the same way. Shared models are ordinary models in Admin → Models (rename, restrict to groups,
disable, set prices); speech, picture and video ones become the `generate_audio`, `generate_image`
and `generate_video` tools. Such a model is offered only while the computer is on and the app is
connected, and other people's messages to it are processed there. How to set up the servers on the
computer: [AgoraDesktop's README](https://github.com/ortic/AgoraDesktop#local-model-servers).

## Answers from your wiki (WikiCraft)

1. *Administration → Settings → Knowledge sources → Add a WikiCraft wiki*: its address and a line
   on what's in it.
2. Everyone: *Settings & usage → Knowledge sources → Connect*, with a **read-only** API token
   created in WikiCraft (*Settings → API tokens*).
3. The composer gets a toggle with the wiki's name; with it on, the model searches the wiki
   (WikiCraft's `/api/retrieve`) and cites the pages it used.

For semantic (not only keyword) retrieval, set up embeddings in WikiCraft
(`WIKICRAFT_EMBEDDINGS_URL`, e.g. a local Ollama embedding model).

## Tools of your services (MCP servers)

*Administration → MCP servers → Add a server*: a Model Context Protocol server the Agora server
connects to.

| Setting | What it decides |
|---|---|
| **Kind** | an MCP server at a URL (streamable HTTP), or a program the server starts (stdio: command and arguments) |
| **Headers / environment** | credentials (`Authorization: Bearer …`, `API_KEY=…`): stored encrypted, never shown again; everyone who may use the server acts with them |
| **Sign-in** (servers at a URL) | the organization's credentials above; or **each person's own**: a token they paste, or an **OAuth** sign-in (MCP authorization: discovery, dynamic client registration or your client ID, PKCE, refresh; redirect URI `{AGORA_BASE_URL}/api/mcp/oauth/callback`) |
| **Tools** | *Check the connection* lists the server's tools; all of them, or only the ones you tick |
| **Before a tool runs** | the person allows each call in the chat (they may choose per project, for their own chats, that the server's read-only tools or all its tools run without asking); the person allows each call, always; or calls run without asking |
| **Who may use it** | everyone, or chosen groups |

*Add a server* starts from a small catalogue of well-known servers (GitHub, GitLab, Atlassian, Notion,
Linear, Sentry, Stripe, Hugging Face, Context7, Microsoft Learn, Grafana, Playwright) or an empty form.
Servers people sign in to themselves are connected under *Settings & usage → Tools of your
services*; their tools are offered to a person once they have, and act with that person's permissions.

People get a toggle with the server's name (or *Tools*) in the message box. Calls show in the
chat, go to *Tool activity* on the same page and to the audit log (`mcp.tool`, `mcp.decision`).
A server is started (or connected) on first use and kept; a change to its settings starts it
anew. Programs run in a folder of their own under `AGORA_MCP_DIR`, with an empty environment
except `PATH`, `HOME`, locale and proxy variables and what you configure; `AGORA_MCP_STDIO=false`
allows servers at a URL only. For MCP servers on people's own computers, use local connectors
(Agora Desktop).

## People's own connectors (mail, HTTP listeners)

*Connectors* in the sidebar, above Projects, is where a person connects things for themselves
(unless *Administration → Settings → People may connect things of their own* is off).

- **A mailbox** (IMAP and SMTP, with a password or app password; servers of common providers are
  filled in from the address). In the person's chats, models get its tools as `mail_…` (`find`,
  `read`, `thread`, `attachment`, `compose`, `update`, `folders`, `schedule`, `insights`,
  `calendar`, `otp`). Reading is always possible; sending, filing and deleting each only if the
  person ticked it, and then the chat asks before each such call unless they switched that off.
  Calls are recorded like those of MCP servers. The password is stored encrypted with
  `AGORA_SECRET_KEY`.
- **Mail listeners**: any number per mailbox, each with its own filter (senders, subjects),
  instructions and chat. New inbox messages that pass a listener's filter are handed to its chat;
  a message that fits several goes to each. Ordered **rules** (senders by address or domain,
  subject words) choose the project a message is handled in (a chat of the listener per project)
  and what its sender may do: information only (default), give instructions (mail writes wait for
  the person's confirmation), act (replies to them and mail to the rule's senders and domains go out
  without asking), or ignore. Instructions count only from senders the receiving mail server
  confirmed (DMARC or DKIM in `Authentication-Results`); other mail is information.
- **HTTP listeners**, any number, each with its own address, token, instructions and chat: `POST {AGORA_BASE_URL}/api/hooks/{id}` with the token shown once at
  creation, as `Authorization: Bearer …` or `?token=…`. The body (JSON, a form, text; 256 kB, 120
  requests an hour) is handed to a chat; an `Idempotency-Key` header makes a repeated request
  arrive once.

"Handed to a chat" works like `/schedule`: the server sends a message in the connector's own chat
(made at the first event, in the person's chat list), with the connector's instructions and what
arrived, and the chat's model answers, with the browser closed. Several events that arrive while
an answer is written go into the next message together. What arrives is marked as coming from
outside, but it is still text a model reads: keep "ask me first" on for mailboxes that may send.

The mail code is the library half of [rust-mailcp](https://github.com/ortic/rust-mailcp) in
`crates/mailcp` (kept as upstream formats it). On the server, secrets are always literal (no
`env:`/`file:`/`cmd:` references) and mail servers at loopback or private addresses are refused
unless `AGORA_FETCH_ALLOW_PRIVATE` is on. Scheduled mail and OAuth tokens would live under
`AGORA_MCP_DIR/mail/<person>`. Not there yet: OAuth sign-in (Gmail and Microsoft 365 without app
passwords), the local full-text index, and mail tools for Claude Code models.

## Cloud environments

A virtual machine per person (and per project, when its owner wants one) that Agora runs on its
own server with QEMU, without libvirt. Models get the same code tools as in Agora Desktop's dev
containers (commands, files, background jobs, `collect_files`), and the work goes on while the
person's computer is off. Granted under *Administration → Cloud*; nobody has one until then.

- **The server needs** `qemu-system-x86_64` (or `-aarch64`, then also `AGORA_CLOUD_FIRMWARE`) and
  `qemu-img` (`apt install qemu-system-x86 qemu-utils`), and `/dev/kvm` for the user Agora runs as
  (`AGORA_CLOUD_ACCEL=kvm:tcg` emulates without it, slowly). The Docker image doesn't include QEMU:
  use the systemd setup above, or add QEMU and `--device /dev/kvm` to your own image.
- **System images**: Ubuntu 26.04 (default) or 24.04, Debian 13, Fedora 44, AlmaLinux 10, Rocky
  Linux 10, or any cloud image with cloud-init and glibc 2.39 or newer; downloaded once to
  `AGORA_CLOUD_DIR`. The first boot installs git, compilers, Python, Node.js and the like.
- **No network between server and machine**: Agora puts its own binary into each one as the
  runner (seed disk, cloud-init) and talks to it over a serial port.
- **Folders**: one per project under `/home/agora/projects` (the project's repository cloned into
  it), and one for chats without a project. `AGENTS.md`/`CLAUDE.md` and `.agora/memory.md` there
  are given to the model.
- **App ports**: every folder gets a port from `AGORA_CLOUD_PORTS` that leads to port 443 in the
  machine (changeable); more ports, also plain TCP for databases, can be added on the
  environment's page. With a `ts.net` base URL they are published with `tailscale serve` (the user
  Agora runs as must be Tailscale's operator): HTTPS for the tailnet, no sign-in of Agora's.
  Otherwise they are on 127.0.0.1 of the server only.
- **Housekeeping**: idle machines stop (unless kept running, if allowed); after some days without
  use the owner is asked whether it is still needed, and it is deleted after a grace period.
- Recorded like the desktop app's tools: *Tool activity* and the audit log (`cloud.*`).
- Machines run on the replica that started them: with several replicas, run them on one.

## Configuration

Everything that changes at runtime (models, groups, budgets, web search, retention, knowledge
sources) is set in the admin UI. The server itself takes flags or environment variables:

| Variable | Default | |
|---|---|---|
| `AGORA_DATABASE_URL` | `postgres://agora:agora@127.0.0.1:55433/agora` | PostgreSQL |
| `AGORA_BIND` | `127.0.0.1:8790` | listen address |
| `AGORA_BASE_URL` | `http://127.0.0.1:8790` | public URL (SSO redirects) |
| `AGORA_SECRET_KEY` | — | encrypts provider keys and tokens (**set it**) |
| `AGORA_SECURE_COOKIES` | `false` | `true` behind HTTPS |
| `AGORA_TRUST_PROXY` | `false` | take client addresses from `X-Forwarded-For` |
| `AGORA_SESSION_DAYS` / `AGORA_SESSION_IDLE_MINUTES` | `14` / `0` | session lifetime, idle timeout |
| `AGORA_CLAUDE_BIN` / `AGORA_CLAUDE_DIR` | `claude` / `./data/claude-code` | Claude Code, for models that answer through it, and where it runs |
| `AGORA_MCP_STDIO` / `AGORA_MCP_DIR` | `true` / `./data/mcp` | may admins define MCP servers that are programs started on the server; where they run |
| `AGORA_CLOUD_DIR` | `./data/cloud` | cloud environments' images and disks (keep the path short: sockets live in it) |
| `AGORA_CLOUD_ACCEL` | `kvm` | `kvm`, `tcg` (emulation) or `kvm:tcg` (KVM where it can be used) |
| `AGORA_QEMU` / `AGORA_QEMU_IMG` | `qemu-system-<arch>` / `qemu-img` | the QEMU programs |
| `AGORA_CLOUD_PORTS` | `8401-8499` | the server's ports for apps in cloud environments (empty: none) |
| `AGORA_CLOUD_PUBLISH` | `auto` | `tailscale`, `none` (127.0.0.1 only) or `auto` (Tailscale with a ts.net base URL) |
| `AGORA_CLOUD_FIRMWARE` | — | UEFI firmware for cloud environments on ARM |
| `AGORA_AUTH_PROVIDERS` / `_FILE` | — | single sign-on providers (JSON, below) |
| `AGORA_DISABLE_PASSWORD_LOGIN` | `false` | SSO only (LDAP still works) |
| `AGORA_FETCH_ALLOW_PRIVATE` | `false` | let models open private network addresses |
| `AGORA_MODEL_TIMEOUT_SECS` | `300` | wait for a model's first byte / between chunks |
| `AGORA_GENERATE_TIMEOUT_SECS` | `900` | wait for a picture, speech or video from a model offered as `generate_image` / `generate_audio` / `generate_video` (a video: until downloaded) |
| `AGORA_MCP_CALL_TIMEOUT_SECS` | `900` | wait for one tool call of an MCP server (connector) |
| `AGORA_STATIC_DIR` | `./web/dist` | the web app's files, when there is a build (otherwise the copy in the binary) |
| `AGORA_LOG_FORMAT` | `text` | `json` for log collectors |

### Single sign-on

```json
[
  { "type": "oidc", "id": "entra", "preset": "microsoft", "tenant": "<tenant id>",
    "clientId": "…", "clientSecret": "…", "syncGroups": true, "groupsClaim": "groups" },
  { "type": "oidc", "id": "keycloak", "name": "Company login", "issuer": "https://sso.example.com/realms/acme",
    "clientId": "agora", "clientSecret": "…", "allowedDomains": ["example.com"] },
  { "type": "ldap", "id": "ad", "url": "ldaps://dc.example.com:636", "baseDn": "dc=example,dc=com",
    "bindDn": "cn=agora,ou=services,dc=example,dc=com", "bindPassword": "…", "syncGroups": true },
  { "type": "github", "id": "github", "clientId": "…", "clientSecret": "…", "allowedOrgs": ["acme"] }
]
```

Redirect URI to register: `{AGORA_BASE_URL}/api/auth/sso/{id}/callback`. SAML needs the image
built with `--build-arg FEATURES=saml` (libxmlsec1); its ACS is `/api/auth/sso/{id}/acs`.
New accounts are created at first sign-in (unless `autoCreate: false`); groups from the provider
are mirrored and can carry budgets and model access.

## Using the API

Create a token under *Settings & usage → API tokens*, then use any OpenAI client:

```bash
curl http://localhost:8790/api/v1/chat/completions \
  -H "Authorization: Bearer agt_…" -H "Content-Type: application/json" \
  -d '{"model": "claude-opus-5-5", "messages": [{"role": "user", "content": "Hello"}], "stream": true}'
```

## Agora Desktop

The desktop app has no models and no rules of its own: it signs in to this server, and the
model's tool loop keeps running here. A tool that needs the person's computer is sent to their
app over a WebSocket (`/api/desktop/ws`) and answered from there.

Under *Administration → Desktop*:

| Setting | What it decides |
|---|---|
| **Agora Desktop** | who may sign in with the app at all (nobody by default); tool calls per answer and minutes an answer may work (0: no limit), seconds a tool may take |
| **Code in dev containers** | who gets file and command tools; the container images projects may use, the default image, network access of containers, whether the person confirms commands and file changes |
| **Browser** | who gets the browser tools; allowed and blocked sites; whether the person confirms clicks and typing |
| **Local connectors** | MCP servers the app may start (`command`, arguments, environment) or reach (URL) on the computer; which of their tools models get; for whom |
| **SSH bridge** | whose models may run commands over SSH from the person's computer (`bridge_ssh`), for hosts a cloud environment doesn't reach: which hosts, and whether the person confirms commands. Only while the person has the bridge open in the app, which shows every command and can end it |
| **Share models** | who may offer the models of their computer (Ollama, and local model servers the app starts, e.g. `llama-server`) to everyone; which kinds besides chat (speech, pictures, video). Requests are relayed through `/api/desktop/relay/…` |
| **Devices** | signed-in computers, with a sign-out |
| **Tool activity** | every call a model made on someone's computer |

What is enforced where: the server offers a model only the tools its user was granted, only for
messages the app itself sent (the SSH bridge: for messages from any client, while the person has it
open in the app), and refuses blocked sites and hosts before a call leaves. The app checks each
call against the same policy again and is what asks the person and keeps to the allowed images
and sites on the computer. A connector's settings are sent to the apps of the people it is
granted to: don't put secrets in them.

## Development

```bash
docker run -d --name agora-pg -e POSTGRES_USER=agora -e POSTGRES_PASSWORD=agora -e POSTGRES_DB=agora \
  -p 127.0.0.1:55433:5432 pgvector/pgvector:pg17
cargo run -p agora -- serve                 # API on :8790 (migrations run at start)
cd web && npm install && npm run dev        # web app on :5200, proxies /api
cargo test -p agora                          # unit tests
```

Commands: `agora serve | migrate | verify-audit | healthcheck`.

Layout: `crates/server` (the binary: `llm/` provider adapters, `chat.rs` and `chat/` answering,
the tool loop and Claude Code, `connectors.rs` knowledge sources, `user_connectors.rs` people's own mail and listeners (with `crates/mailcp`), `mcp.rs` MCP servers,
`desktop.rs` the desktop app's policy and tool bridge, `cloud/` cloud environments (QEMU, the
runner inside the machines, their tools and files), `web.rs` search and page reads, `audit.rs`,
`usage.rs`, `sso/`, `routes/`), `web/` (React app). The tests that boot a real VM (`vm_end_to_end`,
`vm_files`) are ignored by default; how to run them is in their comments (`crates/server/src/cloud/mod.rs`). See [PLAN.md](PLAN.md) for the roadmap and
[WORKLOG.md](WORKLOG.md) for what's been done.
