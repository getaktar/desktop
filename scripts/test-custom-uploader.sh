#!/bin/bash
# Runs the custom uploader integration tests (src-tauri/src/storage/http/
# live_tests.rs) against scripts/custom-uploader-server.py on a free local
# port, serving a temporary folder. The server is stopped and the folder
# deleted afterwards.
#
# Usage: scripts/test-custom-uploader.sh [extra cargo test arguments]
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
TOKEN="aktar-test-$(python3 -c 'import secrets; print(secrets.token_hex(8))')"
DATA_DIR="$(mktemp -d -t aktar-uploader.XXXXXX)"

cleanup() {
  if [[ -n "${SERVER_PID:-}" ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$DATA_DIR"
}
trap cleanup EXIT

python3 -I scripts/custom-uploader-server.py "$PORT" "$TOKEN" "$DATA_DIR" &
SERVER_PID=$!
for _ in $(seq 1 40); do
  curl -fs -o /dev/null "http://127.0.0.1:$PORT/health" && break
  sleep 0.25
done
curl -fs -o /dev/null "http://127.0.0.1:$PORT/health" || { echo "The test server didn't start" >&2; exit 1; }

cd src-tauri
AKTAR_TEST_UPLOADER_BASE="http://127.0.0.1:$PORT" \
AKTAR_TEST_UPLOADER_TOKEN="$TOKEN" \
AKTAR_TEST_UPLOADER_DIR="$DATA_DIR" \
  cargo test --lib storage::http::live_tests "$@"
