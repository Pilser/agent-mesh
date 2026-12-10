#!/usr/bin/env bash
# Install the CI-built `mesh` binary (user-owned) and (re)start the node.
#
#   ./deploy/install.sh v0.1.0     # released version (curl, no gh)
#   ./deploy/install.sh 47539310648 # unreleased CI run artifact (needs gh)
#
# Replacing deploy/bin/mesh updates every session instantly: ~/.local/bin/mesh
# is a symlink to it, so nothing else needs to change.
set -euo pipefail

ARG="${1:?usage: deploy/install.sh <version|run-id>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [[ "$ARG" == v* ]]; then
  BASE="https://github.com/Pilser/agent-mesh/releases/download/$ARG"
  ASSET="mesh-linux-x86_64"
  echo "→ downloading release $ARG"
  curl -fL -o "$TMP/$ASSET" "$BASE/$ASSET"
  curl -fL -o "$TMP/$ASSET.sha256" "$BASE/$ASSET.sha256"
  (cd "$TMP" && sha256sum -c "$ASSET.sha256")
  BIN="$TMP/$ASSET"
else
  echo "→ downloading mesh-release artifact from run $ARG"
  gh run download "$ARG" -n mesh-release -D "$TMP"
  BIN="$TMP/mesh"
fi

echo "→ installing to $HERE/bin (user-owned)"
mkdir -p "$HERE/bin"
install -m 0755 "$BIN" "$HERE/bin/mesh"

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
