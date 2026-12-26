#!/bin/sh
# Exercise the real local T3 server without touching the desktop app or the user's sessions.
set -eu
cd "$(dirname "$0")/.."
mkdir -p .agents/qa
export LIKH_T3_BIN="${LIKH_T3_BIN:-$(ls -d "$HOME"/.t3/runtime/versions/*/t3 | sort -V | tail -1)}"
test -x "$LIKH_T3_BIN"
cargo test -p likh-sessions --release --test native_t3 --test run_control --no-run
unique=$(mktemp -d "$PWD/.agents/qa/t3-XXXXXXXX")
export LIKH_T3_ISO="$PWD/crates/likh-t3/../../.agents/qa/${unique##*/}/.iso"
export LIKH_FAKE_CODEX_LOG="$unique/.iso/codex-peer.ndjson"
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
sh crates/likh-t3/scripts/iso-server.sh "$port" &
pid=$!
cleanup() {
    kill "$pid" 2>/dev/null || :
    wait "$pid" 2>/dev/null || :
    case "$unique" in "$PWD"/.agents/qa/t3-????????) rm -rf -- "$unique";; esac
}
trap cleanup EXIT
trap 'exit 130' INT TERM
i=0
while [ ! -s "$LIKH_T3_ISO/t3home/userdata/server-runtime.json" ]; do
    kill -0 "$pid" 2>/dev/null || { echo "Disposable server exited." >&2; exit 1; }
    i=$((i+1))
    test "$i" -lt 160 || { echo "Disposable server didn't become ready." >&2; exit 1; }
    sleep .1
done
cargo test -p likh-sessions --release --test native_t3 --test run_control -- --ignored --nocapture --test-threads=1
