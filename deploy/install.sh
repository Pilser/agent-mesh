#!/usr/bin/env bash
# Install the CI-built `mesh` binary system-wide and (re)start the node.
#
#   ./deploy/install.sh <run-id>
#
# Fetches the `mesh-release` artifact from a green CI run, installs it to
# /usr/local/bin (system PATH) and deploy/bin, restarts `mesh serve` under
# deploy/.env. Requires sudo for the system install.
set -euo pipefail

RUN_ID="${1:?usage: deploy/install.sh <github-run-id>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "→ downloading mesh-release from run $RUN_ID"
gh run download "$RUN_ID" -n mesh-release -D "$TMP"

echo "→ installing to $HERE/bin and /usr/local/bin"
cp "$TMP/mesh" "$HERE/bin/mesh"
chmod 0755 "$HERE/bin/mesh"
sudo install -m 0755 "$TMP/mesh" /usr/local/bin/mesh
hash -r
/usr/local/bin/mesh --version

echo "→ restarting node"
if [ -f "$ROOT/deploy/logs-serve.pid" ]; then
  kill "$(cat "$ROOT/deploy/logs-serve.pid")" 2>/dev/null || true
  sleep 1
fi
if [ -f "$ROOT/deploy/.env" ]; then
  set -a; . "$ROOT/deploy/.env"; set +a
fi
MESH_DATA_DIR="${MESH_DATA_DIR:-$HERE}" \
  nohup /usr/local/bin/mesh serve > "$HERE/logs-serve.log" 2>&1 &
echo $! > "$HERE/logs-serve.pid"
sleep 2
curl -s "${MESH_LOCAL_BIND:-127.0.0.1:4097}" >/dev/null 2>&1 || true
curl -s "http://${MESH_LOCAL_BIND:-127.0.0.1:4097}/api/health" || true
echo
