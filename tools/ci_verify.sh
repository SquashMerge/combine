#!/bin/sh
# The feature factory's repository `verify` (.factory.json): runs ./tools/verify on this machine
# for the commit checked out here, in a fresh checkout of its own. It mirrors CI's macOS `verify`
# job, which runs on the repository's self-hosted runner for pull requests and pushes to main; the
# factory verifies its integrated top before anything is pushed.
#
#   sh tools/ci_verify.sh
#
# It verifies HEAD's commit, so the tracked tree must be clean (the factory runs it in a clean
# integration worktree). It adds a detached worktree of that commit under the root below, sets
# CARGO_TARGET_DIR beside it, and runs ./tools/verify there. ./tools/verify takes the shared
# heavy-run lease itself (medium tier), so don't wrap this script in a heavy-run wrapper. The
# output goes to <records>/<sha>.log; its last 40 lines are printed at the end. A pass writes
# <records>/<sha>.pass naming the sha, and a later run on the same commit reuses it without
# running again. A pass in which tests couldn't run here (./tools/verify ends with "verify: NOT RUN:"
# lines) is no answer: it exits 75, says which, and leaves no record. The worktree and its build directory are removed on every exit; the log and pass
# records stay.
#
# Each run claims <root>/<first 12 of sha> with one mkdir and writes its pid to `owner` in it, and
# the ./tools/verify pid to `verify`. A claim is cleared only when both are dead (a run killed
# outright), by one run at a time (<root>/.reclaim.<12>), which moves it aside before deleting it;
# one with no owner yet, a link, or anything that isn't a real directory is left alone. A worktree
# git won't remove (a locked one), or a checkout with git metadata that this clone's registry
# doesn't list (another clone sharing the root may own it), is never deleted: it is left and
# reported.
# ./tools/verify runs with COMBINE_VERIFY_COLD_TRELLIS=1, since trellis starts cold in a new
# checkout.
#
# Exit status:
#   0   ./tools/verify passed, now or in a recorded earlier run
#   1   ./tools/verify failed, the tracked tree or index has changes, or HEAD is not a commit
#   75  no answer (.factory.json verify_unavailable_exit): the records, the claim or the checkout
#       couldn't be made, tests couldn't run on this machine (the web page tests need its account
#       to be the one logged in at the screen), another run holds the claim, the pass record couldn't be written, the
#       heavy-run lease wasn't had (see below), or this script got INT, TERM or HUP (it sends TERM
#       to ./tools/verify, which releases the lease, and cleans up first).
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
#   MIMIR_HEAVY_LABEL            the lease's display label, passed on; set to
#                                `combine factory-verify <first 12 of sha>` when unset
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
# The worktree against HEAD, and the index on its own: a staged change undone on disk still counts.
if ! git diff --quiet HEAD -- 2>/dev/null || ! git diff --cached --quiet 2>/dev/null; then
  failed "the tracked tree has changes; this verifies HEAD's commit, so run it on a clean tree"
fi

records=${COMBINE_FACTORY_VERIFY_DIR:-$HOME/.local/state/combine/factory-verify}
mkdir -p "$records" 2>/dev/null || unavailable "cannot make the records directory $records"
log="$records/$sha.log"
pass="$records/$sha.pass"
# Only a regular file whose first line is this commit's sha counts as a pass.
if [ -f "$pass" ] && [ ! -L "$pass" ] && [ "$(sed -n 1p "$pass" 2>/dev/null)" = "$sha" ]; then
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
verify_pid="$work/verify"

reclaim_lock="$root/.reclaim.$short"
stale="$root/.stale.$short.$$"

# Removes a directory of this run's under the root, and nothing else: its claim, or a claim it
# moved aside to clear. Never the root, and never a path that reaches below its own name.
remove_dir() {
  [ -n "$root" ] || return 1
  case $1 in
    "$root"/????????????) ;;
    "$root"/.stale.????????????.*) ;;
    *) return 1 ;;
  esac
  case ${1#"$root"/} in
    */* | *..*) return 1 ;;
  esac
  rm -rf "$1"
}

# Removes the claim's checkout through git, when it is a real directory at its own place and this
# clone's registry lists it there. Returns 0 when it is gone or was never a worktree (no checkout,
# or one without git metadata: removed with the claim); 1 when it is a link, elsewhere, or git
# refuses (a locked worktree); 2 when it has git metadata but this clone's registry doesn't confirm
# it, or can't be read: another clone sharing the root may own it. On 1 or 2 its files are left
# alone, never deleted around git.
remove_checkout() {
  [ ! -L "$work" ] && [ ! -L "$checkout" ] || return 1
  [ -d "$checkout" ] || return 0
  physical=$(cd -P "$checkout" 2>/dev/null && pwd -P) || return 1
  [ "$physical" = "$root_physical/$short/checkout" ] || return 1
  if [ ! -e "$checkout/.git" ] && [ ! -L "$checkout/.git" ]; then
    return 0
  fi
  registry=$(git worktree list --porcelain 2>/dev/null) || return 2
  printf '%s\n' "$registry" | grep -F -x -q -e "worktree $checkout" -e "worktree $physical" || return 2
  git worktree remove --force "$checkout" >/dev/null 2>&1 || return 1
}

# This run's own claim, on exit. A checkout git won't remove is left, with the claim, and reported
# here and in the log; the exit status stays. A registration left behind by a removed directory is
# reused by `worktree add --force` below, so there is no repository-wide prune.
# shellcheck disable=SC2329 # run by cleanup
clear_work() {
  remove_checkout
  case $? in
    0)
      remove_dir "$work"
      return
      ;;
    2) note="cannot confirm who owns $checkout; left it and $work; remove them by hand" ;;
    *) note="could not remove the worktree $checkout (locked?); left it and $work; remove them by hand" ;;
  esac
  say "$note"
  if [ -f "$log" ]; then printf 'ci-verify: %s\n' "$note" >>"$log"; fi
}

alive() {
  case $1 in
    '' | *[!0-9]*) return 1 ;;
  esac
  kill -0 "$1" 2>/dev/null
}

created=0
locked=0
pid=''
# shellcheck disable=SC2329 # run by the EXIT trap
cleanup() {
  status=$?
  trap - EXIT HUP INT TERM
  if [ "$created" = 1 ]; then
    clear_work
  fi
  if [ "$locked" = 1 ]; then
    rmdir "$reclaim_lock" 2>/dev/null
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
if [ -L "$root" ] || [ ! -d "$root" ]; then
  unavailable "$root is not a real directory"
fi
root_physical=$(cd -P "$root" 2>/dev/null && pwd -P) || unavailable "cannot read $root"

# The run's directory is its claim, taken by one mkdir; the owner file names the run that made it.
# A claim with no owner yet is a run still starting, and is never cleared. One whose owner and
# ./tools/verify are both dead was left by a run killed outright: it is cleared and taken again,
# under a per-commit lock beside it (one mkdir too), so two runs never clear the same claim. The
# lock holder looks again before clearing; a lock left by a run killed while holding it gives 75
# until removed by hand.
refuse_odd_work() {
  if [ -L "$work" ] || { [ -e "$work" ] && [ ! -d "$work" ]; }; then
    unavailable "$work is not a real directory; remove it by hand"
  fi
  if [ -L "$checkout" ]; then
    unavailable "$checkout is a link; remove it by hand"
  fi
}
# Exits 75 unless the claim is a dead run's.
refuse_live_claim() {
  refuse_odd_work
  other=$(cat "$owner" 2>/dev/null)
  [ -n "$other" ] || unavailable "another run is starting on $sha ($work has no owner yet)"
  if alive "$other"; then unavailable "another run (pid $other) is verifying $sha"; fi
  case $other in
    *[!0-9]*) unavailable "$owner is unreadable; remove $work by hand" ;;
  esac
  left=$(cat "$verify_pid" 2>/dev/null)
  if alive "$left"; then
    unavailable "./tools/verify (pid $left) from an earlier run is still running in $work"
  fi
}
claim() {
  mkdir "$work" 2>/dev/null || return 1
  created=1
  printf '%s\n' "$$" >"$owner"
}
refuse_odd_work
if ! claim; then
  refuse_live_claim
  mkdir "$reclaim_lock" 2>/dev/null ||
    unavailable "another run is clearing $work (or left $reclaim_lock; remove it by hand if none is)"
  locked=1
  # Its run may have finished and taken its claim away since; otherwise look again under the lock.
  if ! claim; then
    refuse_live_claim
    say "clearing what an earlier run left in $work"
    remove_checkout
    case $? in
      0) ;;
      2) unavailable "cannot confirm who owns $checkout; remove by hand" ;;
      *) unavailable "cannot remove $checkout; remove by hand" ;;
    esac
    mv "$work" "$stale" 2>/dev/null || unavailable "cannot move $work aside"
    remove_dir "$stale" || unavailable "cannot remove $stale; remove by hand"
    claim || unavailable "cannot claim $work"
  fi
  rmdir "$reclaim_lock" 2>/dev/null
  locked=0
fi

git worktree add --quiet --force --detach "$checkout" "$sha" >/dev/null 2>&1 ||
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

# A fresh checkout starts trellis cold, so tools/verify retries its typed cold-start answers.
COMBINE_VERIFY_COLD_TRELLIS=1
export COMBINE_VERIFY_COLD_TRELLIS
# Names this run in the lease's queue and holder views; display only.
MIMIR_HEAVY_LABEL=${MIMIR_HEAVY_LABEL:-combine factory-verify $short}
export MIMIR_HEAVY_LABEL

say "verifying $sha in $checkout; log: $log"
(cd "$checkout" && exec ./tools/verify) >>"$log" 2>&1 </dev/null &
pid=$!
printf '%s\n' "$pid" >"$verify_pid"
wait "$pid"
rc=$?
pid=''

printf '\nfinished: %s, exit %s\n' "$(utc)" "$rc" >>"$log"
say "last lines of $log:"
tail -n 40 "$log" >&2

case $rc in
  0)
    if grep -q '^verify: NOT RUN: ' "$log"; then
      grep '^verify: NOT RUN: ' "$log" >&2
      unavailable "what ran passed, but the tests above can't run here now, and nobody else runs them"
    fi
    if [ -L "$pass" ] || [ -d "$pass" ] || [ -L "$pass.tmp" ] || [ -d "$pass.tmp" ] ||
      ! { printf '%s\n%s\n' "$sha" "$(utc)" >"$pass.tmp" && mv -f "$pass.tmp" "$pass"; }; then
      unavailable "passed, but cannot write record $pass"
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
