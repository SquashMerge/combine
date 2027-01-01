# shellcheck shell=bash
# What app.sh and update.sh share. They set `name`, `here` and `out` first, and check where they run.
[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] ||
  { echo "lib: only on a GitHub-hosted runner" >&2; exit 2; }
mkdir -p "$out"
exec > >(tee "$out/$name.log") 2>&1

label=com.squashmerge.combined
data="$HOME/Library/Application Support"
client="$data/com.squashmerge.combine"
# Not a temporary folder: macOS reaches those through a link, and then the app finds no resources.
app=$HOME/Applications/Combine.app
failures=0

check() { # <what> <command...>
  local what=$1; shift
  if "$@"; then echo "ok: $what"; else echo "NOT OK: $what"; failures=$((failures + 1)); fi
}
window() { osascript -l JavaScript "$here/app.js" "$@"; }
picture() { screencapture -x "$out/$name-$1.png"; }
stop() { # <what>: nothing after this can work
  echo "NOT OK: $1"
  picture stopped
  window read
  echo "--- the app's own output"
  cat "$out/$name-output.txt"
  echo "--- running: $(pgrep -x combine-app || echo no)"
  # macOS writes a crash's report a little later.
  sleep 10
  cp "$HOME/Library/Logs/DiagnosticReports/"combine* "$out/" 2>/dev/null
  log show --last 3m --style compact \
    --predicate 'process == "combine-app" OR eventMessage CONTAINS "com.squashmerge.combine"' >"$out/$name-system.log" 2>&1
  tail -30 "$HOME/Library/Logs/combined.log"
  exit 1
}
within() { # <seconds> <command...>
  local left=$1; shift
  until "$@"; do left=$((left - 1)); [ "$left" -gt 0 ] || return 1; sleep 1; done
}
running() { launchctl print "gui/$(id -u)/$label" 2>/dev/null | grep -q '^[[:space:]]state = running'; }
# Runs the commands of docs/install.md's part <heading>, with its #, as they stand there, or for
# another <version> than the one they name.
guide() {
  local commands
  commands=$(awk -v part="$1" '/^##/ { on = ($0 == part) } /^```/ { code = !code; next } on && code' \
    "$here/../../docs/install.md")
  echo "--- the guide: $1"
  [ -n "$commands" ] || return 1
  [ -z "${2:-}" ] ||
    commands="version=$2; target=aarch64-apple-darwin
$(sed -e '/^version=/d' -e '/^target=/d' <<<"$commands")"
  bash -xc "$commands"
}
# The core's live terminals: name, process and when that began. It asks the core's socket, since `hc`
# would start a core that has stopped, and a core that was started again keeps its ID.
terminals() {
  python3 -I - "$HOME/.local/state/herdr-core/default/default.sock" <<'PY'
import json, socket, subprocess, sys
core = socket.socket(socket.AF_UNIX)
core.settimeout(10)
core.connect(sys.argv[1])
core.sendall(b'{"jsonrpc":"2.0","id":0,"method":"hello","params":{"generation":1}}\n'
             b'{"jsonrpc":"2.0","id":1,"method":"terminal.list","params":{}}\n')
replies = core.makefile()
replies.readline()
for terminal in json.loads(replies.readline())["result"]["terminals"]:
    began = subprocess.run(["ps", "-o", "lstart=", "-p", str(terminal["pid"])], capture_output=True, text=True, check=True)
    print(terminal["address"], terminal["pid"], began.stdout.strip())
PY
}
# The layout that the herdr app writes at its first start, without a space yet. Before 0.3.0 Combine
# made no space without one.
first_layout() {
  python3 -I - "$HOME/.local/state/herdr-core/default/default.sock" <<'PY'
import json, socket, sys
core = socket.socket(socket.AF_UNIX)
core.settimeout(10)
core.connect(sys.argv[1])
core.sendall(b'{"jsonrpc":"2.0","id":0,"method":"hello","params":{"generation":1}}\n'
             b'{"jsonrpc":"2.0","id":1,"method":"doc.set","params":'
             b'{"name":"herdr-app","version":0,"value":{"spaces":[]}}}\n')
replies = core.makefile()
replies.readline()
reply = json.loads(replies.readline())
if reply.get("result", {}).get("version") != 1:
    sys.exit(f"no first layout: {reply}")
PY
}
open_app() { open --stdout "$out/$name-output.txt" --stderr "$out/$name-output.txt" "$app"; }
quit_app() { window menu "Quit Combine" && within 20 eval '! pgrep -x combine-app >/dev/null'; }
