#!/bin/sh
# Runs one command N times and stops at the first failure, for a factory test_plan group that
# repeats a timing-sensitive test:
#
#   sh tools/repeat.sh 20 cargo test --locked -p combined --test detail_modal some_test
#
# The command's words are passed as they are (no eval, no `sh -c`). It exits with the failing
# run's status, naming the run, or 0 after N passes; with N missing, not a positive integer, or
# no command, it prints a usage line and exits 2. Set RUST_TEST_THREADS in the entry's
# `/usr/bin/env` prefix rather than passing `-- --test-threads`, since tools/run-each.sh splits
# its groups at every literal `--`.
set -u

usage() {
  echo "usage: sh tools/repeat.sh N CMD [ARG...]" >&2
  exit 2
}

[ $# -ge 2 ] || usage
count=$1
shift
case $count in
  '' | *[!0-9]*) usage ;;
esac
[ "$count" -gt 0 ] || usage

i=1
while [ "$i" -le "$count" ]; do
  "$@"
  status=$?
  if [ "$status" -ne 0 ]; then
    echo "repeat: run $i of $count failed with status $status: $*" >&2
    exit "$status"
  fi
  i=$((i + 1))
done
echo "repeat: $count of $count runs passed: $*" >&2
