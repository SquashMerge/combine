#!/bin/bash
# Updates an older Combine with the app itself, removes it and sets this Mac up again, as its user
# would: update.sh <Combine.app's zip> <older version> <results>.
# The older one is the published release, installed by hand with docs/install.md, with a terminal, an
# item in the Tracker and another machine in the app's list. What must stay is compared each time
# (state.py); a comparison that can't be made ends the run.
# It needs a Mac with nothing of Combine and no herdr-core.
# It installs programs and a service, so like run.sh it runs only on GitHub's own throwaway Macs
# (.github/workflows/setup-mac.yml) and refuses every other one.
set -u
[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] ||
  { echo "update: only on a GitHub-hosted runner" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
zip=$1
from=$2
out=$3
name=update
. "$here/lib.sh"

bin=$HOME/.local/bin
plist=$HOME/Library/LaunchAgents/$label.plist
daemon="$data/com.squashmerge.combined"
socket=$daemon/combined.sock
work=$(mktemp -d)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/../../Cargo.toml" | head -1)

must() { # <what> <command...>: nothing after it can work without it
  local what=$1; shift
  if "$@"; then echo "ok: $what"; else stop "$what"; fi
}
install_app() { # <zip>
  mkdir -p "$HOME/Applications"
  rm -rf "$app"
  ditto -x -k "$1" "$HOME/Applications"
}
pid() { launchctl print "gui/$(id -u)/$label" 2>/dev/null | sed -n 's/^[[:space:]]pid = //p'; }
# Notes what is there as `$1`-`$2`, once it is the same twice: the app writes some files a little later.
look() { # <kept|all> <name>
  local last="" now left=10
  while :; do
    now=$(python3 -I "$here/state.py" "$1" "$HOME" "$terminal") || stop "what is there can be read: $2"
    [ "$now" != "$last" ] || break
    left=$((left - 1))
    [ "$left" -gt 0 ] || stop "what is there stays the same for a moment: $2"
    last=$now
    sleep 3
  done
  printf '%s\n' "$now" >"$out/$1-$2.txt"
  python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["ids_reserved_through"])' \
    "$daemon/ids.json" >"$out/ids-$2.txt" || stop "ids.json has its number: $2"
}
same() { # <kept|all> <name> <name>
  diff "$out/$1-$2.txt" "$out/$1-$3.txt" && [ "$(cat "$out/ids-$2.txt")" -le "$(cat "$out/ids-$3.txt")" ]
}
same_but_notice() { # <name> <name>: a setup closes the license's notice, and no more
  grep -v '/license-notice\.json$' "$out/kept-$2.txt" >"$out/kept-$2-rest.txt" && cp "$out/ids-$2.txt" "$out/ids-$2-rest.txt" &&
    same kept "$1" "$2-rest"
}
# This Mac is in the app's list `$1` times, by its daemon's socket or ID, and the other machine's
# entry is as it was written.
listed() {
  python3 -I - "$client/hosts.json" "$socket" "$daemon/host.json" "$1" <<'PY'
import json, sys
path, socket, host, times = sys.argv[1:]
hosts = json.load(open(path))["hosts"]
own = json.load(open(host))["host_id"]
print(json.dumps(hosts))
here = [each for each in hosts if each.get("socket") == socket or each.get("host_id") == own]
other = {"name": "builder", "ssh": "builder.invalid", "combined_path": "/home/me/.local/bin/combined",
         "host_id": "11111111-2222-4333-8444-555555555555"}
sys.exit(len(here) != int(times) or any((each.get("socket"), each.get("host_id")) != (socket, own) for each in here)
         or [each for each in hosts if each not in here] != [other])
PY
}
# The window was read, down to the end of its rail, and has no such text.
unsaid() { # <text>
  local said
  said=$(window read) || return 1
  grep -qxF "AXButton: Settings" <<<"$said" || { echo "the window wasn't read: $said"; return 1; }
  ! grep -F -- "$1" <<<"$said"
}
only_builder() { # the rail has the other machine's row and no more
  local said
  said=$(window read) || return 1
  [ "$(grep "^AXButton: Spaces on " <<<"$said")" = "AXButton: Spaces on builder" ]
}
nothing_half_done() { # no lock, note, staged file or unpacked archive
  local left cache="$HOME/Library/Caches/com.squashmerge.combine/setup"
  left=$(find "$bin" "$client" "$HOME/Library/LaunchAgents" -maxdepth 1 \
    \( -name '.combine-install*' -o -name '.combine-setup*' -o -name '*-unfinished.json' \)) || return 1
  [ ! -d "$cache" ] || left=$left$(ls -A "$cache") || return 1
  echo "$left"
  [ -z "$left" ]
}
installed() { # the programs and starters are those of the app's own archive
  rm -rf "$work/new" && mkdir "$work/new" &&
    tar -xzf "$app/Contents/Resources/daemon/"combined-*.tar.gz -C "$work/new" --strip-components 1 &&
    cmp "$work/new/combined" "$bin/combined" && cmp "$work/new/combine" "$bin/combine" &&
    diff -r "$work/new/combine-starters" "$bin/combine-starters"
}
absent() { # <path...>
  local there
  for there; do
    [ ! -e "$there" ] && [ ! -L "$there" ] || { echo "there: $there"; return 1; }
  done
}
no_service() { # 113: launchd doesn't know it
  launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1
  [ $? = 113 ]
}
no_process() { # <name>
  pgrep -x "$1"
  [ $? = 1 ]
}
noted() { # outside clients are told where the daemon is
  grep -qF "\"program\":\"$bin/combined\"" "$HOME/.config/combine/client.json"
}
removed() {
  no_service && no_process combined && absent "$plist" "$bin/combined" "$bin/combine" "$bin/combine-starters" \
    "$HOME/.config/combine/client.json"
}
# From the window on, with `$1` in it, until this Mac is removed: the notes are before-$2 and after-$2.
removal() {
  look kept "before-$2"
  check "the app menu has the window" window menu "Set up this Mac…"
  must "it offers the removal" window wait 60 "$1"
  look all "offered-$2"
  must "its button is pressed" window press "Remove from this Mac…"
  must "the plan says what goes" window wait 120 "out of this app’s list"
  picture "removal-$2"
  window read
  look all "planned-$2"
  check "nothing is done before the click" same all "offered-$2" "planned-$2"
  must "the plan has its red button" window press "Remove Combine from this Mac"
  must "it is removed" window wait 120 "Combine is removed from this Mac."
  picture "removed-$2"
  window read
  check "the service and the programs are gone" removed
  check "nothing is left half done" nothing_half_done
  check "only the other machine is listed" listed 0
  look kept "after-$2"
  check "what must stay is the same" same kept "before-$2" "after-$2"
}
saved_space() { grep -qr '"last_space": {' "$client/hosts"; }
in_tracker() { # the app opens the space and shows the item
  window press first && window wait 30 "Look at the release notes"
}

sw_vers
absent "$bin/combined" "$bin/combine" "$bin/combine-starters" "$bin/herdr-core" "$bin/hc" "$plist" \
  "$client" "$daemon" "$app" "$HOME/Library/Logs/combined.log" "$HOME/.config/combine" "$HOME/first" \
  "$HOME/.config/herdr-core" "$HOME/.local/share/herdr-core" "$HOME/.local/state/herdr-core" \
  "$HOME/.local/share/doc/combined" && no_service && no_process combined && no_process herdr-core ||
  { echo "update: this needs a new Mac"; exit 1; }

echo; echo "######## Combine $from, by hand"
cd "$work" || exit 1
core=$(sed -n 's/^version //p' "$here/../release/herdr-core.pin")
curl -fsSL https://releases.herdr.dev/core/install.sh | HC_VERSION=$core sh
"$bin/herdr-core" server start
must "the release is installed" guide '## 1. Install `combined` and `combine`' "$from"
guide "### macOS: launchd" "$from"
must "its daemon runs" within 60 [ -S "$socket" ]
protocol=$("$bin/combined" --version | sed 's/.*(protocol \([0-9]*\)).*/\1/')
file=Combine-$from-aarch64-apple-darwin.app.zip
curl -fLO "https://github.com/SquashMerge/combine/releases/download/v$from/$file"
must "its app is the published one" eval 'grep "  $file\$" SHA256SUMS | shasum -a 256 -c'
install_app "$file"
mkdir -p "$client" "$HOME/.config/combine" "$HOME/first"
echo "made up" >"$HOME/.config/combine/own.key"
echo "a project" >"$HOME/first/notes.txt"
echo 'export PATH=$HOME/.local/bin:"$PATH"' >>"$HOME/.zprofile"
cat >"$client/hosts.json" <<JSON
{"version": 1, "hosts": [
  {"name": "builder", "ssh": "builder.invalid", "combined_path": "/home/me/.local/bin/combined",
   "host_id": "11111111-2222-4333-8444-555555555555"},
  {"name": "laptop", "socket": "$socket"}
]}
JSON
# An agent's call, from the terminal that it runs in.
cat >"$work/ask.sh" <<SH
{
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}'
  echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tracker_add","arguments":{"title":"Look at the release notes","status":"waiting_on_operator","key":"notes"}}}'
  sleep 5
} | "$bin/combine" mcp >"$out/tracker.txt" 2>&1
SH
must "the core has a layout, as after the herdr app" first_layout
opened=$(python3 -I "$here/terminal.py" "$socket" "$HOME/first" "$protocol" "sh $work/ask.sh")
echo "$opened"
terminal=${opened%: the shell answered}
must "a terminal is open" [ -n "$terminal" ]
must "the Tracker has an item" grep -q "Look at the release notes" "$daemon/tracker.json"
open_app
must "the older app connects" window wait 60 "Connected"
must "and knows this Mac by its ID" within 20 listed 1
must "it opens the space" window press first
must "and saves that" within 20 saved_space
picture older
must "it quits" quit_app
sleep 3

echo; echo "######## the update to $version"
look kept older
service=$(shasum "$plist")
before=$(pid)
install_app "$zip"
open_app
must "the rail says it" window wait 60 "Combine on this Mac is older than this app."
picture rail
check "no other machine is called older" unsaid "Combine on builder"
look all rail
must "the rail has its button" window press "Update this Mac…"
must "the plan names both versions" window wait 120 "Combine on this Mac is $from. This app brings $version."
picture plan
check "it connects this Mac again" window wait 5 "Connect this Mac again."
look all plan
check "nothing is done before the click" same all rail plan
check "the older one is still there" [ "$("$bin/combined" --version)" = "combined $from (protocol $protocol)" ]
must "the plan has its button" window press "Update this Mac"
must "it is updated" window wait 300 "This Mac is updated to $version."
picture updated
window read
check "the programs are the new ones" installed
"$bin/combined" --version
check "another process serves" [ -n "$(pid)" -a "$(pid)" != "$before" ]
check "the note for phone apps names it" noted
check "the service's file is the same" [ "$(shasum "$plist")" = "$service" ]
check "nothing is left half done" nothing_half_done
check "the hosts are the same" listed 1
check "an update doesn't close the license's notice" [ ! -e "$client/license-notice.json" ]
look kept updated
check "what must stay is the same" same kept older updated
check "the terminal works" python3 -I "$here/terminal.py" "$socket" "$terminal"

echo; echo "######## the removal"
window press "Close"
check "the Tracker shows the item" in_tracker
picture tracker
removal "This Mac is updated to" first
window press "Close"
check "the rail says it" window wait 20 "Removed. It goes when you open Combine again."
picture removed-rail
check "and its space is no longer shown" unsaid "until the host reconnects"

echo; echo "######## set up again, without opening the app again"
check "the app menu has the window" window menu "Set up this Mac…"
must "it still shows the removal" window wait 30 "Combine is removed from this Mac."
look all gone
must "its button is pressed" window press "Set up this Mac again…"
must "it shows the plan" window wait 120 "Combine will do this on this Mac"
picture again
look all again-plan
check "nothing is done before the click" same all gone again-plan
check "it uses the herdr-core that is there" window wait 5 "It uses the herdr-core you have"
must "the plan has its button" window press "Set up this Mac"
must "it is ready" window wait 300 "This Mac is ready."
picture ready
window read
check "the service runs" running
check "the note for phone apps names it" noted
check "the programs are the app's" installed
check "nothing is left half done" within 10 nothing_half_done
check "this Mac is listed again, with its old ID" listed 1
check "a setup closes the license's notice" within 5 [ -e "$client/license-notice.json" ]
look kept again
check "what must stay is the same" same_but_notice after-first again
check "the terminal works" python3 -I "$here/terminal.py" "$socket" "$terminal"
window press "Close"
check "the Tracker shows the item again" in_tracker
picture tracker-again

echo; echo "######## removed again, and the app quits"
removal "This Mac is ready." second
check "it has a button to quit" window press "Quit Combine"
check "and the app quits" within 20 eval '! pgrep -x combine-app >/dev/null'
look kept end
check "what must stay is the same" same kept before-second end
open_app
check "the other machine is still there" window wait 60 "builder"
picture end
check "and this Mac isn't, in the rail or the list" eval 'only_builder && listed 0'

echo; echo "update: $failures not ok"
[ "$failures" = 0 ]
