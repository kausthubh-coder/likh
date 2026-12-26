#!/bin/sh
# A disposable T3 server for the live tests: its own data dir and HOME under
# .iso/, loopback only, no browser, telemetry off. Its only provider is the
# synthetic Codex peer (crates/likh-sessions/fake/codex-app-server.py).
# Usage: scripts/iso-server.sh <port>   (prints nothing; logs to .iso/server.log)
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
iso="${LIKH_T3_ISO:?Set LIKH_T3_ISO to a fresh .iso directory under this checkout}"
case "$iso" in "$here"/../../.agents/qa/*/.iso) ;; *) echo "Use scripts/verify-live-t3.sh" >&2; exit 2;; esac
test ! -e "$iso" || exit 1
port="${1:-47831}"
t3="${LIKH_T3_BIN:-$(ls -d "$HOME"/.t3/runtime/versions/*/t3 | sort -V | tail -1)}"
mkdir -p "$iso/home" "$iso/t3home/userdata" "$iso/tmp" "$iso/project" "$iso/codexhome" "$iso/bin"
cp "$here/../likh-sessions/fake/codex-app-server.py" "$iso/bin/codex"
chmod +x "$iso/bin/codex"
# Thread groups is a Labs setting, off by default; t3_thread_group is hidden without it.
# T3 finds a real `codex` (such as /opt/homebrew/bin/codex) even with a bare PATH,
# so the synthetic one is pinned by path: no turn here can reach an account.
[ -f "$iso/t3home/userdata/settings.json" ] || printf '{"threadGroupsEnabled":true,"providerInstances":{"codex":{"driver":"codex","config":{"binaryPath":"%s","homePath":"%s"}}}}\n' \
  "$iso/bin/codex" "$iso/codexhome" >"$iso/t3home/userdata/settings.json"
exec env -i \
  HOME="$iso/home" TMPDIR="$iso/tmp" T3CODE_HOME="$iso/t3home" CODEX_HOME="$iso/codexhome" \
  PATH="$iso/bin:/usr/bin:/bin" T3CODE_TELEMETRY_ENABLED=false \
  "$t3" serve --base-dir "$iso/t3home" --host 127.0.0.1 --port "$port" --no-browser "$iso/project" \
  >"$iso/server.log" 2>&1
