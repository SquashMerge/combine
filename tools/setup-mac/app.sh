#!/bin/bash
# Sets this Mac up with the app itself, as its user would: app.sh <Combine.app's zip> <results>.
# It opens the window, chooses Set up this Mac in the app menu, presses the page's button and looks
# at what came of it. Then it removes Combine again, with the commands of docs/install.md. It needs a
# Mac with nothing of Combine and no herdr-core.
# It installs programs and a service, so like run.sh it runs only on GitHub's own throwaway Macs
# (.github/workflows/setup-mac.yml) and refuses every other one.
set -u
[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] ||
  { echo "app: only on a GitHub-hosted runner" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
zip=$1
out=$2
mkdir -p "$out"
exec > >(tee "$out/app.log") 2>&1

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
picture() { screencapture -x "$out/app-$1.png"; }
stop() { # <what>: nothing after this can work
  echo "NOT OK: $1"
  picture stopped
  window read
  echo "--- the app's own output"
  cat "$out/app-output.txt"
  echo "--- running: $(pgrep -x combine-app || echo no)"
  # macOS writes a crash's report a little later.
  sleep 10
  cp "$HOME/Library/Logs/DiagnosticReports/"combine* "$out/" 2>/dev/null
  log show --last 3m --style compact \
    --predicate 'process == "combine-app" OR eventMessage CONTAINS "com.squashmerge.combine"' >"$out/app-system.log" 2>&1
  tail -30 "$HOME/Library/Logs/combined.log"
  exit 1
}
within() { # <seconds> <command...>
  local left=$1; shift
  until "$@"; do left=$((left - 1)); [ "$left" -gt 0 ] || return 1; sleep 1; done
}
running() { launchctl print "gui/$(id -u)/$label" 2>/dev/null | grep -q '^[[:space:]]state = running'; }
quarantined() { xattr -p com.apple.quarantine "$1" >/dev/null 2>&1; }
# Runs the commands of docs/install.md's part <heading>, as they stand there.
guide() {
  local commands
  commands=$(awk -v part="### $1" '/^##/ { on = ($0 == part) } /^```/ { code = !code; next } on && code' \
    "$here/../../docs/install.md")
  echo "--- the guide: $1"
  [ -n "$commands" ] || return 1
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
open_app() { open --stdout "$out/app-output.txt" --stderr "$out/app-output.txt" "$app"; }
quit_app() { window menu "Quit Combine" && within 20 eval '! pgrep -x combine-app >/dev/null'; }
one_host() { # hosts.json has this Mac alone, by the socket of its daemon
  python3 -I - "$client/hosts.json" "$data/com.squashmerge.combined/combined.sock" <<'PY'
import json, sys
hosts = json.load(open(sys.argv[1]))["hosts"]
sys.exit([host.get("socket") for host in hosts] != [sys.argv[2]])
PY
}

sw_vers
for there in "$HOME/.local/bin/combined" "$HOME/.local/bin/herdr-core" "$client" "$app"; do
  [ ! -e "$there" ] || { echo "app: $there is there: this needs a new Mac"; exit 1; }
done
mkdir -p "$HOME/Applications"
ditto -x -k "$zip" "$HOME/Applications"

open_app
window wait 60 "Set up this Mac" || stop "the rail offers the setup"
picture rail
window menu "Set up this Mac…" || stop "the app menu has it"
window wait 120 "Combine will do this on this Mac" || stop "it shows the plan"
picture plan
check "nothing is there before the click" [ ! -e "$HOME/.local/bin/combined" ]
window press "Set up this Mac" || stop "the plan has its button"
sleep 2
picture run
window wait 300 "This Mac is ready." || stop "it is ready"
picture ready
window read

check "hosts.json has this Mac" one_host
check "the marker is gone" within 10 [ ! -e "$client/setup-unfinished.json" ]
check "the service runs" running
check "the core runs" "$HOME/.local/bin/hc" server status --json
check "the unpacked archive is gone" [ -z "$(ls -A "$HOME/Library/Caches/com.squashmerge.combine/setup" 2>/dev/null)" ]
check "combined has no quarantine flag" eval '! quarantined "$HOME/.local/bin/combined"'
check "New space… is pressed" window press "New space…"
check "and it asks for a folder" window wait 20 "Folder on"
picture new-space

# As a user would who keeps the app, and then as one who keeps nothing.
mkdir -p "$HOME/first"
check "a terminal is open" python3 -I "$here/terminal.py" "$data/com.squashmerge.combined/combined.sock" "$HOME/first"
before=$(terminals)
check "the core lists it" [ -n "$before" ]
check "Combine quits" quit_app
guide "Stop Combine"
check "the service is stopped" within 20 eval '! launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1'
check "the guide deletes the programs" guide "Delete the service and the programs"
check "the guide takes this Mac out" guide "Keep the app, without this Mac"
open_app
check "the rail offers the setup again" window wait 60 "Set up this Mac"
picture removed
check "Combine quits again" quit_app
guide "Delete your data too"
rm -r "$app"
left=$(find "$HOME/Library" "$HOME/.config" "$HOME/.local/bin" "$HOME/Applications" -maxdepth 2 \
  \( -name 'com.squashmerge.*' -o -name 'combine*' -o -name '.combine*' -o -name 'Combine.app' \) 2>/dev/null)
check "nothing of Combine is left" [ -z "$left" ]
echo "$left"
after=$(terminals)
check "the same terminal still runs" [ -n "$before" -a "$after" = "$before" ]
printf 'before: %s\nafter:  %s\n' "$before" "$after"

echo; echo "app: $failures not ok"
[ "$failures" = 0 ]
