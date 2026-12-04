#!/usr/bin/env bash
# Install the CI-built `mesh` binary (user-owned) and (re)start the node.
#
#   ./deploy/install.sh <run-id>
#
# Fetches the `mesh-release` artifact from a green CI run, installs it to
# deploy/bin (no sudo), and links it into ~/.local/bin so every session on
# PATH resolves it. Replacing deploy/bin/mesh updates all sessions instantly.
set -euo pipefail

RUN_ID="${1:?usage: deploy/install.sh <github-run-id>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "→ downloading mesh-release from run $RUN_ID"
gh run download "$RUN_ID" -n mesh-release -D "$TMP"

echo "→ installing to $HERE/bin (user-owned)"
mkdir -p "$HERE/bin"
cp "$TMP/mesh" "$HERE/bin/mesh"
chmod 0755 "$HERE/bin/mesh"

echo "→ linking into ~/.local/bin (on PATH, no sudo)"
mkdir -p "$HOME/.local/bin"
ln -sf "$HERE/bin/mesh" "$HOME/.local/bin/mesh"
hash -r
"$HERE/bin/mesh" --version

echo "→ restarting node"
if [ -f "$HERE/logs-serve.pid" ]; then
  kill "$(cat "$HERE/logs-serve.pid")" 2>/dev/null || true
  sleep 1
fi
[ -f "$HERE/.env" ] && { set -a; . "$HERE/.env"; set +a; }
MESH_DATA_DIR="${MESH_DATA_DIR:-$HERE}" \
  nohup "$HERE/bin/mesh" serve > "$HERE/logs-serve.log" 2>&1 &
echo $! > "$HERE/logs-serve.pid"
sleep 2
curl -s "http://${MESH_LOCAL_BIND:-127.0.0.1:4097}/api/health" || true
echo
