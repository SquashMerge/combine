#!/bin/sh
# The feature factory's repository `verify` (.factory.json): runs ./tools/verify on this machine
# for the commit checked out here, in a fresh checkout of its own. It mirrors what CI's macOS job
# would run; hosted macOS runners aren't available, so that job runs only when dispatched by hand.
#
#   sh tools/ci_verify.sh
#
# It verifies HEAD's commit, so the tracked tree must be clean (the factory runs it in a clean
# integration worktree). It adds a detached worktree of that commit under the root below, sets
# CARGO_TARGET_DIR beside it, and runs ./tools/verify there. ./tools/verify takes the shared
# heavy-run lease itself (medium tier), so don't wrap this script in a heavy-run wrapper. The
# output goes to <records>/<sha>.log; its last 40 lines are printed at the end. A pass writes
# <records>/<sha>.pass, and a later run on the same commit reuses it without running again. The
# worktree and its build directory are removed on every exit; the log and pass records stay.
#
# Exit status:
#   0   ./tools/verify passed, now or in a recorded earlier run
#   1   ./tools/verify failed, the tracked tree is dirty, or HEAD is not a commit
#   75  no answer (.factory.json verify_unavailable_exit): the records or checkout couldn't be
#       made, another run is verifying the same commit, the heavy-run lease wasn't had (see
#       below), or this script got INT, TERM or HUP (it sends TERM to ./tools/verify, which
#       releases the lease, and cleans up first).
# The factory pauses on 75 and picks the run up again later.
#
# The lease wrapper's statuses read as "no lease" rather than a failure: heavy-medium.sh runs the
# command under `gtimeout -k 10s <MIMIR_HEAVY_LOCK_TIMEOUT>s` (4 h, queueing included), so 124 is
# that timeout (TERM sent), 137 the same timeout once KILL followed TERM, and 125 timeout itself
# failing (also the small lane's cap). The wrapper's refusals exit 1, like a failure, so a 1 counts
# as no lease only when the log has the wrapper's own refusal line ("heavy_run: cannot use
# configured lease" or "heavy_run: configured lease requires").
#
# Settings (environment):
#   COMBINE_FACTORY_VERIFY_DIR   records (default: $HOME/.local/state/combine/factory-verify)
#   COMBINE_FACTORY_VERIFY_ROOT  checkouts and build directories, one <first 12 of sha>
#                                directory each, removed after the run; an absolute path
#                                (default: $HOME/projects/squashmerge/combine-targets/factory-verify)
#   RUSTC_WRAPPER                passed on; set to sccache when unset and sccache is on PATH
#
# Nothing here uses the network, gh or a push.
set -u

say() { printf 'ci-verify: %s\n' "$*" >&2; }
unavailable() {
  say "no answer (exit 75): $*"
  exit 75
}
failed() {
  say "failed (exit 1): $*"
  exit 1
}
utc() { date -u +%Y-%m-%dT%H:%M:%SZ; }

sha=$(git rev-parse --verify --quiet 'HEAD^{commit}' 2>/dev/null) || failed "HEAD does not resolve to a commit"
case $sha in
  *[!0-9a-f]* | '') failed "HEAD is not a commit id" ;;
esac
short=$(printf '%s' "$sha" | cut -c1-12)
[ "${#short}" -eq 12 ] || failed "HEAD is not a full commit id"
if ! git diff --quiet HEAD -- 2>/dev/null; then
  failed "the tracked tree has changes; this verifies HEAD's commit, so run it on a clean tree"
fi

records=${COMBINE_FACTORY_VERIFY_DIR:-$HOME/.local/state/combine/factory-verify}
mkdir -p "$records" 2>/dev/null || unavailable "cannot make the records directory $records"
log="$records/$sha.log"
pass="$records/$sha.pass"
if [ -f "$pass" ]; then
  say "reused: $sha passed before ($pass)"
  exit 0
fi

root=${COMBINE_FACTORY_VERIFY_ROOT:-$HOME/projects/squashmerge/combine-targets/factory-verify}
case $root in
  /*) ;;
  *) unavailable "COMBINE_FACTORY_VERIFY_ROOT is not an absolute path" ;;
esac
root=${root%/}
case $root in
  '' | */. | */.. | */./* | */../*) unavailable "COMBINE_FACTORY_VERIFY_ROOT must name a plain directory" ;;
esac
work="$root/$short"
checkout="$work/checkout"
owner="$work/owner"

# Removes the run's directory, and only that: a literal path under the root, never the root.
remove_work() {
  case $work in
    "$root"/????????????) ;;
    *) return 1 ;;
  esac
  [ -n "$root" ] || return 1
  rm -rf "$work"
}

created=0
pid=''
# shellcheck disable=SC2329 # run by the EXIT trap
cleanup() {
  status=$?
  trap - EXIT HUP INT TERM
  if [ "$created" = 1 ]; then
    if ! git worktree remove --force "$checkout" >/dev/null 2>&1; then
      remove_work
      git worktree prune >/dev/null 2>&1
    fi
    remove_work
  fi
  exit "$status"
}
# shellcheck disable=SC2329 # run by the HUP, INT and TERM trap
on_signal() {
  trap '' HUP INT TERM
  if [ -n "$pid" ]; then
    say "stopping ./tools/verify"
    kill -TERM "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    pid=''
  fi
  unavailable "interrupted while verifying $sha"
}
trap cleanup EXIT
trap on_signal HUP INT TERM

mkdir -p "$root" 2>/dev/null || unavailable "cannot make $root"
# The run's directory is its claim: a live owner means another run is verifying this commit; a dead
# one left it behind (killed outright), so it is cleared first.
if [ -e "$work" ]; then
  other=$(cat "$owner" 2>/dev/null)
  case $other in
    '' | *[!0-9]*) ;;
    *) if kill -0 "$other" 2>/dev/null; then unavailable "another run (pid $other) is verifying $sha"; fi ;;
  esac
  say "clearing what an earlier run left in $work"
  git worktree remove --force "$checkout" >/dev/null 2>&1 || :
  remove_work || unavailable "cannot clear $work"
  git worktree prune >/dev/null 2>&1
fi
mkdir "$work" 2>/dev/null || unavailable "cannot make $work"
created=1
printf '%s\n' "$$" >"$owner"

git worktree add --quiet --detach "$checkout" "$sha" >/dev/null 2>&1 ||
  unavailable "cannot add a worktree of $sha at $checkout"

CARGO_TARGET_DIR="$work/target"
export CARGO_TARGET_DIR
if [ -z "${RUSTC_WRAPPER:-}" ] && command -v sccache >/dev/null 2>&1; then
  RUSTC_WRAPPER=sccache
  export RUSTC_WRAPPER
fi

{
  printf 'ci-verify: %s\n' "$sha"
  printf 'started: %s\n' "$(utc)"
  printf 'checkout: %s\n\n' "$checkout"
} >"$log" || unavailable "cannot write $log"

say "verifying $sha in $checkout; log: $log"
(cd "$checkout" && exec ./tools/verify) >>"$log" 2>&1 </dev/null &
pid=$!
wait "$pid"
rc=$?
pid=''

printf '\nfinished: %s, exit %s\n' "$(utc)" "$rc" >>"$log"
say "last lines of $log:"
tail -n 40 "$log" >&2

case $rc in
  0)
    if ! { printf '%s\n%s\n' "$sha" "$(utc)" >"$pass.tmp" && mv -f "$pass.tmp" "$pass"; }; then
      unavailable "passed, but cannot write $pass"
    fi
    say "passed: $sha"
    exit 0
    ;;
  124 | 137) unavailable "the heavy-run lease timed out (exit $rc)" ;;
  125) unavailable "the heavy-run lease wrapper failed (exit 125)" ;;
  1)
    if grep -q -e '^heavy_run: cannot use configured lease' -e '^heavy_run: configured lease requires' "$log"; then
      unavailable "the heavy-run lease refused the run"
    fi
    ;;
esac
failed "./tools/verify exited $rc on $sha"
