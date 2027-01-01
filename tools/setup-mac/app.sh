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
name=app
. "$here/lib.sh"

quarantined() { xattr -p com.apple.quarantine "$1" >/dev/null 2>&1; }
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
guide "### Stop Combine"
check "the service is stopped" within 20 eval '! launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1'
check "the guide deletes the programs" guide "### Delete the service and the programs"
check "the guide takes this Mac out" guide "### Keep the app, without this Mac"
open_app
check "the rail offers the setup again" window wait 60 "Set up this Mac"
picture removed
check "Combine quits again" quit_app
guide "### Delete your data too"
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
