#!/bin/bash
# Updates an older Combine with the app itself, removes it and sets this Mac up again, as its user
# would: update.sh <Combine.app's zip> <older version> <results>.
# The older one is the published release, installed by hand with docs/install.md, with a terminal, an
# item in the Tracker and another machine in the app's list. What must stay is compared each time.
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
# What neither an update nor a removal touches, by its hash: the daemon's data, its settings, the
# app's, the project, a shell file and herdr-core's programs. Locks, sockets and hosts.json aren't in it,
# and neither is ids.json: each start of a daemon takes the next numbers there.
kept() { # <name>
  (
    cd "$HOME" || exit
    find "Library/Application Support/com.squashmerge.combined" "Library/Application Support/com.squashmerge.combine" \
      .config/combine first .zprofile .local/share/herdr-core -type f \
      ! -name '*.lock' ! -name hosts.json ! -name ids.json ! -name license-notice.json ! -path '*/com.squashmerge.combined/scratch/*' \
      -exec shasum -a 256 {} + | sort -k 2
    readlink .local/bin/herdr-core .local/bin/hc
  ) >"$out/kept-$1.txt"
  wc -l <"$out/kept-$1.txt"
}
same() { # <name> <name>
  [ "$(cat "$out/ids-$1.txt")" -le "$(cat "$out/ids-$2.txt")" ] &&
    diff "$out/kept-$1.txt" "$out/kept-$2.txt" && diff "$out/terminals-$1.txt" "$out/terminals-$2.txt"
}
look() { # <name>
  terminals >"$out/terminals-$1.txt"
  sed -n 's/.*"ids_reserved_through": \([0-9]*\).*/\1/p' "$daemon/ids.json" >"$out/ids-$1.txt"
  kept "$1"
}
# This Mac is in the app's list `$1` times, by its daemon's socket and ID, and the other machine's
# entry is as it was written.
listed() {
  python3 -I - "$client/hosts.json" "$socket" "$daemon/host.json" "$1" <<'PY'
import json, sys
path, socket, host, times = sys.argv[1:]
hosts = json.load(open(path))["hosts"]
own = json.load(open(host))["host_id"]
print(json.dumps(hosts))
here = [each for each in hosts if each.get("socket") == socket]
other = {"name": "builder", "ssh": "builder.invalid", "combined_path": "/home/me/.local/bin/combined",
         "host_id": "11111111-2222-4333-8444-555555555555"}
sys.exit(len(here) != int(times) or any(each["host_id"] != own for each in here)
         or [each for each in hosts if each not in here] != [other])
PY
}
nothing_half_done() { # no lock, note, staged file or unpacked archive
  local left
  left=$(find "$bin" "$client" "$HOME/Library/LaunchAgents" -maxdepth 1 \
    \( -name '.combine-install*' -o -name '.combine-setup*' -o -name '*-unfinished.json' \)
    ls -A "$HOME/Library/Caches/com.squashmerge.combine/setup" 2>/dev/null)
  echo "$left"
  [ -z "$left" ]
}
installed() { # the programs and starters are those of the app's own archive
  rm -rf "$work/new" && mkdir "$work/new" &&
    tar -xzf "$app/Contents/Resources/daemon/"combined-*.tar.gz -C "$work/new" --strip-components 1 &&
    cmp "$work/new/combined" "$bin/combined" && cmp "$work/new/combine" "$bin/combine" &&
    diff -r "$work/new/combine-starters" "$bin/combine-starters"
}
removed() {
  ! launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1 && ! pgrep -x combined &&
    [ ! -e "$plist" ] && [ ! -e "$bin/combined" ] && [ ! -e "$bin/combine" ] && [ ! -e "$bin/combine-starters" ]
}
in_tracker() { # the app opens the space and shows the item
  window press first && window wait 30 "Look at the release notes"
}

sw_vers
for there in "$bin/combined" "$bin/herdr-core" "$client" "$daemon" "$app"; do
  [ ! -e "$there" ] || { echo "update: $there is there: this needs a new Mac"; exit 1; }
done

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
must "a terminal is open" [ -n "$terminal" -a -n "$(terminals)" ]
must "the Tracker has an item" grep -q "Look at the release notes" "$daemon/tracker.json"
open_app
must "the older app connects" window wait 60 "Connected"
must "and knows this Mac by its ID" within 20 listed 1
picture older
must "it quits" quit_app
sleep 3

echo; echo "######## the update to $version"
look older
service=$(shasum "$plist")
before=$(pid)
install_app "$zip"
open_app
must "the rail says it" window wait 60 "Combine on this Mac is older than this app."
picture rail
check "no other machine is called older" eval '! window read | grep "Combine on builder"'
must "the rail has its button" window press "Update this Mac…"
must "the plan names both versions" window wait 120 "Combine on this Mac is $from. This app brings $version."
picture plan
check "it connects this Mac again" window wait 5 "Connect this Mac again."
check "nothing is done before the click" [ "$("$bin/combined" --version)" = "combined $from (protocol $protocol)" ]
must "the plan has its button" window press "Update this Mac"
must "it is updated" window wait 300 "This Mac is updated to $version."
picture updated
window read
check "the programs are the new ones" installed
"$bin/combined" --version
check "another process serves" [ -n "$(pid)" -a "$(pid)" != "$before" ]
check "the service's file is the same" [ "$(shasum "$plist")" = "$service" ]
check "nothing is left half done" nothing_half_done
check "the hosts are the same" listed 1
check "an update doesn't close the license's notice" [ ! -e "$client/license-notice.json" ]
look updated
check "what must stay is the same" same older updated
check "the terminal works" python3 -I "$here/terminal.py" "$socket" "$terminal"

echo; echo "######## the removal"
window press "Close"
check "the Tracker shows the item" in_tracker
picture tracker
check "the app notes the space it showed" within 10 grep -qr '"last_space": {' "$client/hosts"
look before
check "the app menu has the window" window menu "Set up this Mac…"
must "it offers the removal" window wait 60 "This Mac is updated to"
must "its button is pressed" window press "Remove from this Mac…"
must "the plan says what goes" window wait 120 "out of this app’s list"
picture removal
window read
check "nothing is done before the click" listed 1
must "the plan has its red button" window press "Remove Combine from this Mac"
must "it is removed" window wait 120 "Combine is removed from this Mac."
picture removed
window read
check "the service and the programs are gone" removed
check "nothing is left half done" nothing_half_done
check "only the other machine is listed" listed 0
look removed
check "what must stay is the same" same before removed
window press "Close"
check "the rail says it" window wait 20 "Removed. It goes when you open Combine again."
picture removed-rail
check "and its space is no longer shown" eval '! window read | grep "until the host reconnects"'

echo; echo "######## set up again, without opening the app again"
check "the app menu has the window" window menu "Set up this Mac…"
must "it still shows the removal" window wait 30 "Combine is removed from this Mac."
must "its button is pressed" window press "Set up this Mac again…"
must "it shows the plan" window wait 120 "Combine will do this on this Mac"
picture again
check "it uses the herdr-core that is there" window wait 5 "It uses the herdr-core you have"
must "the plan has its button" window press "Set up this Mac"
must "it is ready" window wait 300 "This Mac is ready."
picture ready
window read
check "the service runs" running
check "the programs are the app's" installed
check "nothing is left half done" within 10 nothing_half_done
check "this Mac is listed again, with its old ID" listed 1
check "a setup closes the license's notice" within 5 [ -e "$client/license-notice.json" ]
look again
check "what must stay is the same" same removed again
check "the terminal works" python3 -I "$here/terminal.py" "$socket" "$terminal"
window press "Close"
check "the Tracker shows the item again" in_tracker
picture tracker-again

echo; echo "######## removed again, and the app quits"
window menu "Set up this Mac…"
must "it offers the removal" window wait 60 "This Mac is ready."
must "its button is pressed" window press "Remove from this Mac…"
must "the plan says what goes" window wait 120 "out of this app’s list"
must "the plan has its red button" window press "Remove Combine from this Mac"
must "it is removed" window wait 120 "Combine is removed from this Mac."
check "the service and the programs are gone" removed
check "it has a button to quit" window press "Quit Combine"
check "and the app quits" within 20 eval '! pgrep -x combine-app >/dev/null'
look end
check "the terminals are the same" diff "$out/terminals-older.txt" "$out/terminals-end.txt"
open_app
check "the other machine is still there" window wait 60 "builder"
picture end
check "and this Mac isn't" eval '! window read | grep -i "removed\|laptop"'

echo; echo "update: $failures not ok"
[ "$failures" = 0 ]
