#!/bin/sh
# Runs one command N times and stops at the first failure, for a factory test_plan group that
# repeats a timing-sensitive test. With --expect-passed=K, every run's output must also contain
# libtest's summary `test result: ok. K passed`, so a name filter that matches no test, which still
# exits 0, fails instead of counting as a pass. The option is one word, so it survives the
# factory's split of a test_plan entry on spaces:
#
#   sh tools/repeat.sh 20 --expect-passed=1 cargo test --locked -p combined --test <target> <test_name>
#
# <target> and <test_name> are placeholders. The command's words are passed as they are (no
# eval, no `sh -c`), and its output is shown. It exits with the failing run's status (1 when the
# summary is missing), naming the run, or 0 after N passes; with N or K missing or not a positive
# integer, or no command, it prints a usage line and exits 2. Set
# RUST_TEST_THREADS in the entry's `/usr/bin/env` prefix rather than passing `-- --test-threads`,
# since tools/run-each.sh splits its groups at every literal `--`.
set -u

usage() {
  echo "usage: sh tools/repeat.sh N [--expect-passed=K] CMD [ARG...]" >&2
  exit 2
}

[ $# -ge 2 ] || usage
count=$1
shift
case $count in
  '' | *[!0-9]*) usage ;;
esac
[ "$count" -gt 0 ] || usage

expect=
case $1 in
  --expect-passed=*)
    k=${1#--expect-passed=}
    case $k in
      '' | *[!0-9]*) usage ;;
    esac
    [ "$k" -gt 0 ] || usage
    [ $# -ge 2 ] || usage
    expect="test result: ok. $k passed"
    shift
    ;;
esac

out=
if [ -n "$expect" ]; then
  out=$(mktemp "${TMPDIR:-/tmp}/repeat.XXXXXX") || exit 2
  trap 'rm -f "$out"' EXIT
fi

i=1
while [ "$i" -le "$count" ]; do
  if [ -n "$expect" ]; then
    "$@" >"$out" 2>&1
    status=$?
    cat "$out"
    if [ "$status" -eq 0 ] && ! grep -qF -- "$expect" "$out"; then
      echo "repeat: run $i of $count passed but its output lacks \"$expect\": $*" >&2
      exit 1
    fi
  else
    "$@"
    status=$?
  fi
  if [ "$status" -ne 0 ]; then
    echo "repeat: run $i of $count failed with status $status: $*" >&2
    exit "$status"
  fi
  i=$((i + 1))
done
echo "repeat: $count of $count runs passed: $*" >&2
