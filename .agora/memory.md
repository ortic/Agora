# Notes for later sessions

- Web: `cd web && npm run build` (tsc + vite). Server: `cargo run -p agora` (needs Postgres at
  127.0.0.1:55433 agora/agora/agora: `docker run -d --name agora-pg -e POSTGRES_USER=agora
  -e POSTGRES_PASSWORD=agora -e POSTGRES_DB=agora -p 127.0.0.1:55433:5432 pgvector/pgvector:pg17`)
  and `AGORA_SECRET_KEY`; it serves `./web/dist` on 8790. A cold debug build takes ~7 min.
- API calls with curl need the header `x-agora: 1` on writes; first account via `POST /api/setup`.
- Port 443 in this environment is used by another project's container (tracking-db-web-1).
- Headless check: Playwright in /tmp/pw; the headless shell doesn't download, launch the full
  chromium via `executablePath` (~/.cache/ms-playwright/chromium-*/chrome-linux64/chrome).
  Only `playwright-core` is installed there (import from it). Login: `POST /api/auth/login`;
  test account t@example.com / testtest123. /tmp/pw/mobilebar.mjs screenshots the chat header.
- WORKLOG.md gets a section per change (what, how verified, what not).
- End-to-end without a real model: a mock OpenAI-compatible provider (Python, `/v1/models` +
  streaming `/v1/chat/completions`), added via `POST /api/admin/providers` (kind `openai`,
  baseUrl http://127.0.0.1:PORT/v1) and `/api/admin/models` (access `all`). Restart the server
  with the same `AGORA_SECRET_KEY`, or stored provider keys can't be decrypted.
- Other sessions may edit this working tree at the same time (uncommitted changes that aren't
  yours): don't `git stash`/commit everything; for a fresh test DB use another database
  (`docker exec agora-pg createdb -U agora NAME` + `AGORA_DATABASE_URL`), the `agora` DB has users.
- Playwright's `setOffline` doesn't cut an open stream; to test a dropped connection put a TCP
  proxy in front (a broken-stream test script: /tmp/pw/reconnect.mjs, proxy /tmp/mock/proxy.py).
- The test account no longer logs in on the `agora` DB (2026-12-02): for UI checks make a fresh DB,
  `POST /api/setup` it with t@example.com, and start the server as its own background command.
  /tmp/pw/groupplus.mjs checks the chat list's project groups.
- Don't `pkill -f 'agora serve'` inside a command line containing that text: it kills the shell.
- README images (script /tmp/pw/overview.mjs <base> <out.png>, may be gone): docs/agora-overview.png is a screenshot of `.chart-wrap` on /help/overview (1140 px
  wide, light); docs/agora-help.pdf is Chromium's `page.pdf` of /help/all (cover set to "Agora: help");
  screenshots 1400x880 at scale 2. Install `fonts-inter` first, or they render in DejaVu.
- Pictures check: /tmp/pw/pictures.mjs (server on 8792, DB `agora_img`, mock model /tmp/imgtest/mock_llm.py
  on 18799, mock MCP tool /tmp/imgtest/mcp_img.py returning a PNG; chat id in /tmp/imgtest/chat.id).
- Long-chat check: /tmp/pw/longchat.mjs <port> <chat> (load, stream timing via CDP metrics, "Show
  earlier"); /tmp/perf/gen.py makes a 400-message chat as SQL, /tmp/perf/mock_llm.py streams slowly.
  Old vs new frontend side by side: two servers with `AGORA_STATIC_DIR` on different ports. A DB copied
  from another (`createdb -T`) has provider keys of another `AGORA_SECRET_KEY`: null `api_key_enc`.
- /tmp is emptied when the environment restarts (the scripts named above are gone then) and `agora-pg` is
  stopped (`docker start agora-pg`). For a frontend-only change the existing `target/debug/agora serve` does
  (`AGORA_BIND`, `AGORA_STATIC_DIR=./web/dist`, `AGORA_FETCH_ALLOW_PRIVATE=true` for a mock on 127.0.0.1).
  Sending messages by curl hits the limit of 30 requests a minute.
- 2026-12-04: port 55433 was taken by another project's container (taskcraft-test-pg), so `agora-pg`
  couldn't start; a throwaway `--rm` pgvector container on 127.0.0.1:55444 did instead.
- Notifications check: /tmp/pw/notify.mjs <base> (fakes `/api/chats` and `/api/chats/waiting` with
  page.route, so no mock model or approval tool needed; account t@example.com on a fresh DB).
- Reading-position check: /tmp/pw/readpos.mjs (server 8793, DB `agora_pos`, /tmp/mock/llm.py on 18801,
  /tmp/mock/seed.sh makes the chat).
- CI (GitHub) runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`
  and tests: run fmt + clippy before committing (CI was red Dec 2-4 from unformatted code).
- Speech/conversation check: /tmp/pw/talk.mjs <base> (Chromium `--use-file-for-fake-audio-capture=/tmp/mock/mic.wav`,
  2 s tone + silence; quiet.mjs uses a silent file); mock model + OpenAI audio endpoints /tmp/mock/llm.py;
  set Admin speech input/output to `provider` via PUT /api/admin/settings. Headless can't test the browser's
  own SpeechRecognition (needs Google's service).
- Schedule check: /tmp/pw/schedule.mjs + schedule2.mjs (server 8795, throwaway pg `agora-sched-pg` on 55444, mock
  /tmp/mock/llm.py 18810). To make a schedule due, set `settings.schedule.next` in RFC 3339 (`to_char(... 'YYYY-MM-DD"T"HH24:MI:SS"Z"')`):
  Postgres' own timestamp text doesn't parse and the server removes the schedule as unreadable.
- Chat list filter check: /tmp/pw/filter.mjs <base> (fakes /api/chats + /waiting; server 8796, throwaway pg on 55444).
- MCP per-person sign-in check: /tmp/mcpauth/mock.py <port> (MCP + its own OAuth server; /mcp needs
  Bearer at-N, /tok/mcp X-Api-Key pat-good), flow.sh then chat.sh (mock tool-calling model llm.py);
  server on 8797, throwaway pg `agora-mcpauth-pg` on 55445. /tmp/mcpauth/models.sh checks MCP servers
  limited to models (server 8798, pg on 55446; the mock model's `[]` tool lists are title requests). The MCP catalogue is web/src/pages/admin/mcpCatalogue.ts.
- Android app (2026-12-06): developed in `android/` on branch `android-client` (worktree `.worktrees/android`,
  excluded via .git/info/exclude); published to git@github.com:ortic/AgoraAndroid.git master with
  `git subtree split --prefix=android -b agora-android-split` + push (fast-forwards, no force). Build:
  `cd android && ./gradlew assembleDebug testDebugUnitTest` (SDK in ~/Android/Sdk, JDK 17). Emulator AVD
  `agora-test` (KVM works; `-no-window -gpu swiftshader_indirect`), host server is http://10.0.2.2:PORT;
  drive it with adb + `uiautomator dump` (script /tmp/andr/tap.sh). Root .gitignore must stay `/data/`
  (plain `data/` silently dropped the app's `data` package). `pkill -f`/`pgrep -f PATTERN` in a command
  line match its own shell: kill by PID from a script.
- Personal connectors check (2026-12-08): /tmp/conn (llm.py mock on 18820 calling `mail_find`/`mail_compose`
  on "check my mail"/"send a mail", setup.sh), GreenMail `docker run -d --rm --name agora-conn-greenmail -e GREENMAIL_OPTS='-Dgreenmail.setup.test.all
  -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.users=me:secret@example.com,bob:secret@example.org -Dgreenmail.users.login=email' -p 127.0.0.1:3025:3025
  -p 127.0.0.1:3143:3143 greenmail/standalone:2.1.3` (security `plain`, only with `AGORA_FETCH_ALLOW_PRIVATE=true`), /tmp/pw/connectors.mjs.
  A `curl` that sends a message whose tool call asks for confirmation hangs on the stream: run it with `&`.
- File-changes panel check (2026-12-09): /tmp/pw/changes.mjs <base> (fakes GET /api/chats/c1 with write/edit tool
  parts; needs only a fresh DB set up with t@example.com).
- `crates/mailcp` is vendored from github.com/ortic/rust-mailcp (user's own repo) and keeps upstream's formatting
  (its own rustfmt.toml, `#![allow(clippy::all)]`); changes to it should stay few and be listed in its lib.rs.
- Image/speech generators check (2026-12-09; scripts deleted after): a mock OpenAI-compatible server answering chat with
  tool calls plus `/images/generations` (b64 PNG) and `/audio/speech` (a real WAV: a fake MP3 header doesn't play in Chromium).
- Cleanup: `target/debug/incremental` grows ~6 GB; deleting all but the newest dir per crate is safe (next build ~6 s).
- CI's `docker` job builds with the Dockerfile's pinned `rust:` image, not stable: a dependency needing a newer rustc
  (mail-parser 1.x needs 1.98) breaks only that job. Check locally with `docker buildx build --load -t agora:ci-check .`
  (docker-buildx installed 2026-12-09; plain `docker build` fails on `--mount`).
- Mail rules check (2026-12-10): /tmp/rules (setup.sh on a fresh DB, send.py mails signed with an
  `Authentication-Results` header, llm.py mock on 18830 replying by `mail_compose` to "I allow" mail), server 8794,
  pg `agora-rules-pg` on 55447, GreenMail as above; /tmp/pw/rules.mjs screenshots the listener dialog.
- Desktop local model servers (2026-12-13): branch `desktop-local-servers` (worktree `.worktrees/local-servers`).
  The shared target dir is rebuilt by other sessions: check a copied binary has your change (`grep -c <new string>`).
  E2E: /home/agora/shared-models-test/local-servers-e2e.sh (server on 8799 runs that worktree's build now).
- File-changes panel check (2026-12-14): /tmp/pw/changes.mjs <base> <out.png> (fakes GET /api/chats/c1 incl. a
  run_command part with `changes`; fresh DB set up with t@example.com). Command changes come from git in cloud
  envs only (`cloud/tools.rs` snapshot/changes_since); Desktop would need the app to do the same.
- Queue check (2026-12-17): /tmp/pw/queue.mjs (tab closed/reopened) + queue2.mjs (Stop → Send now), server 8791,
  pg `agora-queue-pg` on 55450, mock /tmp/qtest/llm.py 18830 (slow echo). The queue lives in `queued_messages`.
- Agents check (2026-12-25): mock model /tmp/agents/llm.py (calls start_agent on "fg"/"bg"/"bgwait"/"followup"; answers as an agent when the
  system prompt says "sub-agent working in a chat of your own"), helpers /tmp/agents/lib.sh, /tmp/pw/agents.mjs; server 8794, pg `agora-agents-pg`
  on 55449. Agent tools are only offered when the answer has some other tool: turn on web search (engine searxng, any URL) to test without a cloud env.
- CI's backend job uses the newest stable Rust: a local clippy that is a version behind misses new lints (2026-12-25:
  `items_after_test_module` failed only in CI). `rustup update stable` before trusting a local clippy run.
- A real cloud environment can be tested inside this one (nested KVM; qemu-system-x86 is installed since 2026-12-26): own `AGORA_CLOUD_DIR`
  in /tmp, `AGORA_CLOUD_PORTS=` empty, `AGORA_CLOUD_GPU=none`, a stripped copy of the binary (it goes into the VM), feature `cloud` via
  `PUT /api/admin/desktop/features/cloud` (access all, approval auto); boots in about a minute. Kill its qemu afterwards.
- Chat list filters and sub-agents (2026-12-26): the rules exist three times and must stay alike: `chatEntries` in web `Layout.tsx`,
  `chat_list::entries` in ../agoradesktop, `chatEntries` in ../agoraandroid `ChatListScreen.kt`. Check: /tmp/pw/agentfilter.mjs <base>
  (fakes /api/chats), /tmp/agents/run.sh + flow.sh (mock model, server 8794, throwaway pg on 55449).
- Sub-agent model/effort check (2026-12-27): /tmp/am (llm.py mocks the Anthropic, OpenAI and MCP protocols on 18840: a message `CALL {"tool":…,"input":…}`
  makes the mock call that tool; srv.sh, flow.sh), server 8795, throwaway pg on 55451. The tool-calling answer sends a full request log to req.log.
