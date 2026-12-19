#!/bin/sh
# Run from the checkout root after building the combine CLI and the live test.
set -eu
umask 077

fail() { echo "m4-plugin-kind: $*" >&2; exit 1; }

[ "$(uname -s)" = Darwin ] || fail "the live test requires macOS"
. ./tools/herdr-core-lane.sh
LANE_HC=${COMBINE_HC_BIN:-$(command -v hc || true)}
python=$(command -v python3 || true)
[ -x "$LANE_HC" ] && [ -x "$python" ] || fail "needs hc and python3"
case ${CARGO_TARGET_DIR:-} in
  /*) ;;
  *) fail "set CARGO_TARGET_DIR to the checkout's absolute target directory" ;;
esac
[ -x "$CARGO_TARGET_DIR/debug/combine" ] || fail "build the combine CLI first"
case ${1:-1} in
  1|4) threads=${1:-1} ;;
  *) fail "test threads must be 1 (default) or 4 (warm rerun)" ;;
esac

default_extra=${COMBINE_DEFAULT_CORE_IDS:-}
case $default_extra in
  *[!A-Za-z0-9_\ -]*) fail "COMBINE_DEFAULT_CORE_IDS contains an invalid id" ;;
esac

core_id() {
  lane_check_kind "$LANE_SOCKET" socket || return 1
  output=$(lane_hc_socket server status --json) || return 1
  printf '%s\n' "$output" | "$python" -I -c '
import json, re, sys
core = json.load(sys.stdin)["core"]["id"]
if not re.fullmatch(r"[0-9a-f]{32}", core):
    sys.exit("invalid core id")
print(core)'
}

core_down() {
  lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
    lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$HOME" || return 1
  id=$(core_id) || return 1
  lane_check_not_default "$id" "$default_extra" && lane_check_core_id "$id" "$pinned" || return 1
  output=$(lane_hc_socket server stop --json) || return 1
  printf '%s\n' "$output" | "$python" -I -c '
import json, sys
sys.exit(0 if json.load(sys.stdin)["stopped"] is True else 1)' || return 1
  # Do not ask for status again: hc can start a core when none is running.
  waited=0
  while [ "$waited" -lt 100 ] && [ -S "$LANE_SOCKET" ]; do
    sleep 0.1
    waited=$((waited + 1))
  done
  [ ! -e "$LANE_SOCKET" ] && [ ! -L "$LANE_SOCKET" ] &&
    rm -rf -- "$LANE_ROOT"
}

teardown() {
  rc=$?
  trap - EXIT
  if [ -f "$LANE_ROOT/daemon/server.started" ] && [ ! -f "$LANE_ROOT/daemon/server.joined" ]; then
    fail "daemon shutdown was not confirmed; retained $LANE_ROOT without stopping the core"
  fi
  if core_down; then
    echo "m4-plugin-kind: checked the original core pin, stopped the private core and removed scratch"
  else
    fail "core cleanup could not be verified; retained $LANE_ROOT"
  fi
  exit "$rc"
}

cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
LANE_ROOT=$(mktemp -d /tmp/chc.XXXXXX)
pinned=
trap teardown EXIT
# On interruption the test might not have joined its in-process daemon. Leave the core and evidence.
trap 'trap - EXIT; fail "interrupted; retained $LANE_ROOT without stopping the core"' INT TERM
lane_check_kind "$LANE_ROOT" dir
[ "$(stat -f %Lp "$LANE_ROOT")" = 700 ]
LANE_SESSION=c$(lane_root_suffix "$LANE_ROOT")
LANE_SOCKET=$(lane_expected_socket "$LANE_ROOT" "$LANE_SESSION")
HOME="$LANE_ROOT/home"
TMPDIR="$LANE_ROOT/tmp"
lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$HOME"
mkdir -m 700 "$HOME" "$TMPDIR" "$LANE_ROOT/state" "$LANE_ROOT/config" "$LANE_ROOT/run" \
  "$LANE_ROOT/zdot" "$LANE_ROOT/daemon" "$LANE_ROOT/m4-d3-space"
mkdir -m 700 "$LANE_ROOT/config/herdr-core"
printf 'headless = "200x120"\nnotes = false\n' >"$LANE_ROOT/config/herdr-core/config.toml"
printf '{"version":1,"backend":"herdr-core","herdr_core_socket":"%s","data_dir":"%s","socket":"%s"}\n' \
  "$LANE_SOCKET" "$LANE_ROOT/data" "$LANE_ROOT/daemon/wire.sock" >"$LANE_ROOT/daemon/daemon.json"

lane_hc server start --json >/dev/null
pinned=$(core_id)
lane_check_not_default "$pinned" "$default_extra" || fail "refusing to use a default core"

rc=0
env -i PATH="$PATH" HOME="$HOME" TMPDIR="$TMPDIR" \
  CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
  RUSTC_WRAPPER="${RUSTC_WRAPPER:-}" COMBINE_M4_ROOT="$LANE_ROOT" \
  COMBINE_M4_CORE_SOCKET="$LANE_SOCKET" COMBINE_M4_CORE_ID="$pinned" COMBINE_M4_PYTHON="$python" \
  cargo test --locked -p combined --features test-support --test m4_plugin_kind_live \
  live_install_appends_and_selects -- --ignored --exact --test-threads="$threads" \
  >"$LANE_ROOT/test.out" 2>&1 || rc=$?
cat "$LANE_ROOT/test.out"
[ "$rc" -eq 0 ] || exit "$rc"
if ! grep -Fxq 'running 1 test' "$LANE_ROOT/test.out" ||
  ! grep -Fxq 'test live_install_appends_and_selects ... ok' "$LANE_ROOT/test.out" ||
  [ ! -f "$LANE_ROOT/daemon/server.joined" ]; then
  fail "the exact ignored test did not run and pass"
fi
