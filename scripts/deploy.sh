#!/usr/bin/env bash
# Build Agora from this checkout and (re)start the local service.
#   ./scripts/deploy.sh            build web app + release binary, install, restart
#   ./scripts/deploy.sh --install  also (re)write the systemd user service and env file
# The running server is only replaced after a successful build.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="${AGORA_APP_DIR:-$HOME/.local/share/agora}"
CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/agora"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
ENV_FILE="$CONF_DIR/agora.env"

if [[ "${1:-}" == "--install" ]]; then
  mkdir -p "$APP_DIR/data" "$CONF_DIR" "$UNIT_DIR"
  if [[ ! -f "$ENV_FILE" ]]; then
    host="$(tailscale status --json 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))' 2>/dev/null || true)"
    base="${host:+https://$host}"
    umask 077
    cat > "$ENV_FILE" <<ENV
# Agora service settings (see README → Configuration). Restart after changes:
#   systemctl --user restart agora
AGORA_DATABASE_URL=postgres://$USER@localhost/agora?host=/var/run/postgresql
AGORA_BIND=127.0.0.1:8790
AGORA_BASE_URL=${base:-http://127.0.0.1:8790}
# encrypts provider keys and connector tokens: keep it safe, never change it
AGORA_SECRET_KEY=$(openssl rand -hex 32)
# served over HTTPS by \`tailscale serve\`
AGORA_SECURE_COOKIES=$([[ -n "$base" ]] && echo true || echo false)
AGORA_TRUST_PROXY=$([[ -n "$base" ]] && echo true || echo false)
AGORA_STATIC_DIR=/nonexistent
AGORA_CLAUDE_BIN=$HOME/.local/bin/claude
AGORA_CLAUDE_DIR=$APP_DIR/data/claude-code
AGORA_MCP_DIR=$APP_DIR/data/mcp
PATH=$HOME/.local/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin
ENV
    echo "wrote $ENV_FILE"
  fi
  cat > "$UNIT_DIR/agora.service" <<UNIT
[Unit]
Description=Agora AI platform
After=network-online.target

[Service]
WorkingDirectory=$APP_DIR
EnvironmentFile=$ENV_FILE
ExecStart=$APP_DIR/agora serve
Restart=always
# only Agora itself: the cloud environments (QEMU) it started keep running across restarts
KillMode=process
RestartSec=3

[Install]
WantedBy=default.target
UNIT
  systemctl --user daemon-reload
  systemctl --user enable agora.service
fi

echo "==> web app"
cd "$REPO/web"
npm ci --no-audit --no-fund --silent
npm run build

echo "==> server"
cd "$REPO"
cargo build --release -p agora

echo "==> install + restart"
mkdir -p "$APP_DIR"
install -m 755 target/release/agora "$APP_DIR/agora.new"
mv -f "$APP_DIR/agora.new" "$APP_DIR/agora"
systemctl --user restart agora.service

for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null http://127.0.0.1:8790/api/health; then
    echo "==> Agora is up ($(git rev-parse --short HEAD))"; exit 0
  fi
  sleep 1
done
echo "!! Agora didn't answer after 30s:"; journalctl --user -u agora -n 30 --no-pager; exit 1
