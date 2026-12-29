#!/bin/bash
# Sets this Mac up from a release's daemon archive, with the real herdr-core and launchd, in the
# ways SPEC.md names ("Setting up a Mac from the app", Tests): run.sh <archive> <results>.
# It installs, deletes and switches off what it finds, so it runs only on GitHub's own throwaway
# Macs (.github/workflows/setup-mac.yml) and refuses every other one.
set -u
[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] ||
  { echo "run: only on a GitHub-hosted runner" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
archive=$1
out=$2
mkdir -p "$out"
work=$(mktemp -d)
exec > >(tee "$out/run.log") 2>&1

label=com.squashmerge.combined
domain=gui/$(id -u)
plist=$HOME/Library/LaunchAgents/$label.plist
data="$HOME/Library/Application Support"
failures=0

part() { echo; echo "######## $*"; }
check() { # <what> <command...>
  local what=$1; shift
  if "$@"; then echo "ok: $what"; else echo "NOT OK: $what"; failures=$((failures + 1)); fi
}
# As the app will: the archive unpacked in a folder of its own, and a cleared environment.
unpack() {
  unpacked=$(mktemp -d "$work/app.XXXXXX")
  # Through a pipe: from a file, also a redirected one, tar copies a download's quarantine flag.
  cat "$archive" | tar -xzf - -C "$unpacked"
  release=$(echo "$unpacked"/combined-*)
}
shell=$(dscl . -read "/Users/$USER" UserShell | sed 's/^UserShell: //')
helper() { env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL="$shell" PATH=/usr/bin:/bin:/usr/sbin:/sbin "$release/combine" setup "$@"; }
field() { python3 -I -c 'import json,sys
for line in sys.stdin: last=json.loads(line)
v=last
for k in sys.argv[1:]: v=v[int(k)] if isinstance(v,list) else v.get(k)
print(v)' "$@"; }
found() { # the codes of what a plan found
  python3 -I -c 'import json,sys; print(" ".join(f["code"] for f in json.load(sys.stdin)["found"]))'
}
new_space() { # <a plan or a run's lines> <project>: New space in the project, and its shell answers
  mkdir -p "$HOME/$2"
  python3 -I "$here/terminal.py" "$(field host socket <"$1")" "$HOME/$2"
}
plan() { helper plan | tee "$out/$1.json"; id=$(field id <"$out/$1.json"); kind=$(field plan <"$out/$1.json"); }
loaded() { launchctl print "$domain/$label" >/dev/null 2>&1; }
gone() { # Combine's own files; herdr-core stays
  launchctl bootout "$domain/$label" 2>/dev/null; sleep 3
  rm -rf "$plist" "$HOME/.local/bin/"combine* "$data/com.squashmerge.combine" "$data/com.squashmerge.combined"
}
# Sets the switch of `combined` in System Settings to 0 or 1. Its place is that of the runners' screen.
flip() { # <screenshot> <0 or 1>
  open "x-apple.systempreferences:com.apple.LoginItems-Settings.extension"; sleep 10
  check "the switch is $1" "$work/click" 0.805 0.649 "$2"; sleep 5
  screencapture -x "$out/$1.png" 2>&1
  killall "System Settings" 2>/dev/null; sleep 2
}
cc -framework ApplicationServices "$here/click.c" -o "$work/click"
sw_vers; id -u; ls -la "$HOME/.local/bin" "$HOME/Library/LaunchAgents" 2>&1

part "fresh"
unpack; plan fresh-plan; check "set_up" [ "$kind" = set_up ]
check "the bundled herdr-core" [ "$(field herdr_core <"$out/fresh-plan.json" | grep -c bundled)" = 1 ]
time helper run "$id" --delete-archive >"$out/fresh-run.json"; echo "exit $?"; cat "$out/fresh-run.json"
check "ready" [ "$(field type <"$out/fresh-run.json")" = ready ]
[ "$(field type <"$out/fresh-run.json")" = ready ] || { tail -30 "$HOME/Library/Logs/combined.log"; launchctl print "$domain/$label"; exit 1; }
check "the archive is gone" [ ! -e "$unpacked" ]
check "the core runs" "$HOME/.local/bin/hc" server status --json
check "New space has a live terminal" new_space "$out/fresh-run.json" first
"$HOME/.local/bin/herdr-core" --version; ls -la "$HOME/.local/bin"
ls -la@ "$HOME/.local/bin/combined"; tail -5 "$HOME/Library/Logs/combined.log"
unpack; plan fresh-again; check "connect: the daemon answers" [ "$kind" = connect ]

part "own_core, and nobody reads the output"
gone; core=$(shasum "$HOME/.local/bin/herdr-core" "$HOME/.local/share/herdr-core/active/"*/Contents/MacOS/herdr-core)
unpack; plan own-plan; check "set_up" [ "$kind" = set_up ]
check "the installed herdr-core" [ "$(field herdr_core <"$out/own-plan.json" | grep -c "$HOME/.local/bin/herdr-core")" = 1 ]
helper run "$id" --delete-archive | head -1
for _ in $(seq 100); do [ -e "$unpacked" ] || break; sleep 1; done
check "it went on to its end" [ ! -e "$unpacked" ]
unpack; plan own-again; check "connect" [ "$kind" = connect ]
check "New space has a live terminal" new_space "$out/own-again.json" second
check "the core is the same" [ "$core" = "$(shasum "$HOME/.local/bin/herdr-core" "$HOME/.local/share/herdr-core/active/"*/Contents/MacOS/herdr-core)" ]

part "switched_off in Login Items & Extensions"
flip off 0; gone
unpack; plan off-plan; check "set_up: without a file nobody knows" [ "$kind" = set_up ]
helper run "$id" >"$out/off-run.json"; echo "exit $?"; cat "$out/off-run.json"
check "failed: switched off" grep -q '"switched_off"' "$out/off-run.json"
check "not started" eval '! loaded'
plan off-again; check "stop" [ "$kind" = stop ]
check "because it is switched off, and nothing else" [ "$(found <"$out/off-again.json")" = switched_off ]
flip on 1
sleep 5
# macOS loads the service itself when it is switched on.
plan on-again; check "connect" [ "$kind" = connect ]

part "disabled with launchctl"
gone
check "launchctl disabled it" launchctl disable "$domain/$label"
plan disabled-plan; check "stop" [ "$kind" = stop ]
check "because it is disabled, and nothing else" [ "$(found <"$out/disabled-plan.json")" = service_disabled ]
launchctl enable "$domain/$label"

echo; echo "run: $failures not ok"
[ "$failures" = 0 ]
