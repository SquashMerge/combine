#!/bin/sh
# The live M4-D3 plugin-kind test (tests/m4_plugin_kind_live.rs) on a private herdr-core.
#
#   sh crates/combined/tests/m4_plugin_kind/run-with-core.sh           build, then run on a fresh core
#   sh crates/combined/tests/m4_plugin_kind/run-with-core.sh --build   build only
#
# tools/verify-herdr-core runs it as a segment of the herdr-core run. Run alone, run it whole under
# heavy-medium.sh (see AGENTS.md). Needs macOS, an absolute CARGO_TARGET_DIR, hc (COMBINE_HC_BIN,
# else PATH) and python3.
#
# It builds the combine CLI and the test binary, then creates /tmp/chc.XXXXXX with its own
# HC_SESSION, XDG paths and HOME, starts a core there and pins that core's id. The test binary
# runs as this script's own child under an `env -i` allowlist. On exit, INT or TERM it stops that
# child (TERM, then KILL, each only after `lane_check_own_child` on a fresh `ps` look), waits for
# the test's installer helper and its installer to be gone (install.lock, below), then stops the
# core only after a fresh status reply carries the pinned, non-default id, and removes the root.
# Every `hc` call runs under a deadline (within.py), so cleanup ends within about a minute even
# when the core stops answering. A root whose cleanup can't be verified is kept and named.
# Nothing here touches the default core: every `hc` call goes through lane_hc against the
# private session only.
set -eu
umask 077

fail() {
  echo "m4-plugin-kind: $*" >&2
  exit 1
}

root=$(cd "$(dirname "$0")/../../../.." && pwd)
cd "$root"
within="$root/crates/combined/tests/m4_plugin_kind/within.py"

build_only=
case $# in
  0) ;;
  1)
    [ "$1" = --build ] || fail "usage: run-with-core.sh [--build]"
    build_only=1
    ;;
  *) fail "usage: run-with-core.sh [--build]" ;;
esac

[ "$(uname -s)" = Darwin ] || fail "the live test requires macOS"
. "$root/tools/herdr-core-lane.sh"
LANE_HC=${COMBINE_HC_BIN:-$(command -v hc || true)}
python=$(command -v python3 || true)
[ -n "$python" ] && [ -x "$python" ] || fail "needs python3"
case ${CARGO_TARGET_DIR:-} in
  /*) ;;
  *) fail "set CARGO_TARGET_DIR to the checkout's absolute target directory" ;;
esac
export CARGO_TARGET_DIR

# The CLI the test installs with, and the test binary.
build_log=$(mktemp "${TMPDIR:-/tmp}/combine-m4-build.XXXXXX")
cargo build --locked -p combine@0.1.0 --bin combine
cargo test --locked -p combined --features test-support --test m4_plugin_kind_live --no-run \
  --message-format=json >"$build_log"
test_exe=$("$python" -I -c '
import json, sys
for line in open(sys.argv[1]):
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target", {})
    if message.get("reason") == "compiler-artifact" and target.get("name") == "m4_plugin_kind_live" and message.get("executable"):
        print(message["executable"])
' "$build_log")
rm -f "$build_log"
[ -n "$test_exe" ] && [ -x "$test_exe" ] || fail "no test binary built"
[ -x "$CARGO_TARGET_DIR/debug/combine" ] || fail "no combine CLI built"
if [ -n "$build_only" ]; then
  exit 0
fi

[ -n "$LANE_HC" ] && [ -x "$LANE_HC" ] || fail "needs hc (COMBINE_HC_BIN)"
default_extra=${COMBINE_DEFAULT_CORE_IDS:-}
case $default_extra in
  *[!A-Za-z0-9_\ -]*) fail "COMBINE_DEFAULT_CORE_IDS contains an invalid id" ;;
esac

LANE_ROOT=
LANE_SESSION=
LANE_SOCKET=
started=0
pinned=
test_pid=
shown=0

# hc_within SECONDS lane_hc|lane_hc_socket ARGS...: that `hc` call, in the lane's one
# environment, given up after SECONDS (status 124; within.py kills and reaps its own `hc` child).
hc_within() {
  limit=$1
  call=$2
  shift 2
  real_hc=$LANE_HC
  LANE_HC=$python
  hc_status=0
  "$call" -I "$within" "$limit" "$real_hc" "$@" || hc_status=$?
  LANE_HC=$real_hc
  return "$hc_status"
}

core_id() {
  lane_check_kind "$LANE_SOCKET" socket || return 1
  output=$(hc_within 5 lane_hc_socket server status --json) || return 1
  printf '%s\n' "$output" | "$python" -I -c '
import json, re, sys
core = json.load(sys.stdin)["core"]["id"]
if not re.fullmatch(r"[0-9a-f]{32}", core):
    sys.exit("invalid core id")
print(core)'
}

# Stops the private core, only when it was pinned at start and a fresh status reply carries that
# pin, which is not a default id. Fails when it can't verify the stop.
core_stop() {
  [ -n "$pinned" ] || return 1
  lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
    lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$HOME" || return 1
  # A start that was interrupted may still be bringing its socket up.
  waited=0
  while [ "$waited" -lt 100 ] && ! lane_check_kind "$LANE_SOCKET" socket; do
    sleep 0.1
    waited=$((waited + 1))
  done
  id=$(core_id) || return 1
  lane_check_not_default "$id" "$default_extra" && lane_check_core_id "$id" "$pinned" || return 1
  output=$(hc_within 10 lane_hc_socket server stop --json) || return 1
  printf '%s\n' "$output" | "$python" -I -c '
import json, sys
sys.exit(0 if json.load(sys.stdin)["stopped"] is True else 1)' || return 1
  # Do not ask for status again: hc can start a core when none is running.
  waited=0
  while [ "$waited" -lt 100 ] && [ -S "$LANE_SOCKET" ]; do
    sleep 0.1
    waited=$((waited + 1))
  done
  [ ! -e "$LANE_SOCKET" ] && [ ! -L "$LANE_SOCKET" ]
}

# True when no installer helper (install-pty.py) or installer holds install.lock: each takes it
# before the installer starts and keeps it until it exits. A helper that takes it later finds the
# test gone and starts nothing. Waits up to 10 s.
helpers_gone() {
  [ -f "$LANE_ROOT/install.lock" ] || return 0
  "$python" -I -c '
import fcntl, os, sys, time
fd = os.open(sys.argv[1], os.O_RDWR)
deadline = time.monotonic() + 10
while True:
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        sys.exit(0)
    except BlockingIOError:
        if time.monotonic() >= deadline:
            sys.exit(1)
        time.sleep(0.1)' "$LANE_ROOT/install.lock"
}

# Removes the root: only this script's own fresh /tmp/chc.XXXXXX directory.
root_remove() {
  lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir || return 1
  rm -rf -- "$LANE_ROOT"
  [ ! -e "$LANE_ROOT" ]
}

# True while the test binary runs: listed, and not a zombie waiting to be reaped.
test_running() {
  state=$(ps -o stat= -p "$test_pid" 2>/dev/null | tr -d ' ' || true)
  case $state in
    '' | Z*) return 1 ;;
  esac
  return 0
}

test_is_own() {
  obs=$(ps -o ppid=,comm= -p "$test_pid" 2>/dev/null | sed 's/^ *//' || true)
  lane_check_own_child "$test_pid" "$test_exe" "${obs%% *}" "${obs#* }" "$$"
}

# Waits up to $1 tenths of a second for the test binary to exit.
test_exits_within() {
  waited=0
  while [ "$waited" -lt "$1" ] && test_running; do
    sleep 0.1
    waited=$((waited + 1))
  done
  ! test_running
}

# Stops this script's own test binary, TERM then KILL, each after a fresh check, and reaps it.
# Fails when the binary can't be accounted for.
stop_test() {
  [ -n "$test_pid" ] || return 0
  if test_running; then
    if ! test_is_own; then
      echo "m4-plugin-kind: refusing to signal $test_pid: not this script's own test binary" >&2
      return 1
    fi
    kill -TERM -- "$test_pid" 2>/dev/null || true
    if ! test_exits_within 100; then
      test_is_own || return 1
      kill -KILL -- "$test_pid" 2>/dev/null || true
      test_exits_within 50 || return 1
    fi
  fi
  wait "$test_pid" 2>/dev/null || true
  test_pid=
}

show_output() {
  if [ "$shown" = 0 ] && [ -n "$LANE_ROOT" ] && [ -f "$LANE_ROOT/test.out" ]; then
    cat "$LANE_ROOT/test.out"
  fi
  shown=1
}

# On exit, INT or TERM: the test binary, its helpers, then the pinned core and the root. Bounded:
# about 15 s for the test, 10 s for the helpers, and 45 s for the core.
teardown() {
  rc=$?
  trap '' INT TERM
  trap - EXIT
  keep=
  if ! stop_test; then
    echo "m4-plugin-kind: could not stop the test binary $test_pid" >&2
    keep="the test binary may still run"
  fi
  show_output
  if [ -n "$LANE_ROOT" ]; then
    if [ -z "$keep" ] && ! helpers_gone; then
      keep="the installer helper or its installer may still run"
    fi
    if [ "$started" = 1 ]; then
      if core_stop; then
        echo "m4-plugin-kind: checked the core pin and stopped the private core"
      else
        keep="${keep:+$keep; }its core may still run: the stop could not be verified"
      fi
    fi
    if [ -z "$keep" ] && root_remove; then
      echo "m4-plugin-kind: removed $LANE_ROOT"
    else
      echo "m4-plugin-kind: kept $LANE_ROOT (session ${LANE_SESSION:-none}): ${keep:-it could not be removed}" >&2
      if [ "$rc" -eq 0 ]; then rc=1; fi
    fi
  fi
  exit "$rc"
}
trap teardown EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

LANE_ROOT=$(mktemp -d /tmp/chc.XXXXXX)
lane_check_root "$LANE_ROOT" || fail "unexpected root $LANE_ROOT"
LANE_SESSION=c$(lane_root_suffix "$LANE_ROOT")
LANE_SOCKET=$(lane_expected_socket "$LANE_ROOT" "$LANE_SESSION")
lane_check_kind "$LANE_ROOT" dir
[ "$(stat -f %Lp "$LANE_ROOT")" = 700 ]
HOME="$LANE_ROOT/home"
TMPDIR="$LANE_ROOT/tmp"
lane_check_session "$LANE_SESSION" "$LANE_ROOT"
lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$HOME"
mkdir -m 700 "$HOME" "$TMPDIR" "$LANE_ROOT/state" "$LANE_ROOT/config" "$LANE_ROOT/run" \
  "$LANE_ROOT/zdot" "$LANE_ROOT/daemon" "$LANE_ROOT/m4-d3-space"
mkdir -m 700 "$LANE_ROOT/config/herdr-core"
printf 'headless = "200x120"\nnotes = false\n' >"$LANE_ROOT/config/herdr-core/config.toml"
printf '{"version":1,"backend":"herdr-core","herdr_core_socket":"%s","data_dir":"%s","socket":"%s"}\n' \
  "$LANE_SOCKET" "$LANE_ROOT/data" "$LANE_ROOT/daemon/wire.sock" >"$LANE_ROOT/daemon/daemon.json"
: >"$LANE_ROOT/install.lock"

# Start and pin as one step: an INT or TERM meanwhile is held until the pin is read, so
# teardown never stops a core without a pin read at start.
interrupted=
trap 'interrupted=130' INT
trap 'interrupted=143' TERM
started=1
if hc_within 20 lane_hc server start --json >/dev/null; then
  pinned=$(core_id) || pinned=
fi
trap 'exit 130' INT
trap 'exit 143' TERM
[ -z "$interrupted" ] || exit "$interrupted"
[ -n "$pinned" ] || fail "the private core did not start or answer its status"
lane_check_not_default "$pinned" "$default_extra" || fail "refusing to use a default core"
echo "m4-plugin-kind: lane $LANE_ROOT, session $LANE_SESSION, core $pinned"

# In the background, so a signal reaches the trap at once rather than after the test.
set +e
env -i PATH="$PATH" HOME="$HOME" TMPDIR="$TMPDIR" RUST_BACKTRACE=1 \
  ${COMBINE_REVISION:+"COMBINE_REVISION=$COMBINE_REVISION"} COMBINE_M4_ROOT="$LANE_ROOT" \
  COMBINE_M4_CORE_SOCKET="$LANE_SOCKET" COMBINE_M4_CORE_ID="$pinned" COMBINE_M4_PYTHON="$python" \
  "$test_exe" live_install_appends_and_selects --ignored --exact --test-threads=1 \
  >"$LANE_ROOT/test.out" 2>&1 &
test_pid=$!
wait "$test_pid"
rc=$?
test_pid=
set -e
show_output
[ "$rc" -eq 0 ] || exit "$rc"
if ! grep -Fxq 'running 1 test' "$LANE_ROOT/test.out" ||
  ! grep -Fxq 'test live_install_appends_and_selects ... ok' "$LANE_ROOT/test.out" ||
  [ ! -f "$LANE_ROOT/daemon/server.joined" ]; then
  fail "the exact ignored test did not run and pass"
fi
