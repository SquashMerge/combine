#!/bin/sh
# `trellis rules check` for ./tools/verify on CI (CI=true) and in the factory verify's fresh
# checkout (COMBINE_VERIFY_COLD_TRELLIS=1), run from the checkout root.
#
# A CI runner or a fresh checkout starts the trellis daemon cold, so this checkout's first index
# and architecture build can outlast the CLI's own waits (90 s and 30 s), and the index can be
# locked while it is written. trellis then answers with a typed index_not_ready,
# deadline_exceeded, rebuild_in_progress or storage_busy, keeps building, and answers a retry.
# classify.py recognises exactly those four; this retries them every 20 s and starts no new
# attempt after 7 minutes. It counts time, not attempts, since such an answer can take 90 s or, from a locked index, 10 s. A
# deviation and every other failure fail at once with trellis's exit status, as they do locally.
# A report trellis printed is summarized (summary.py); the summary never changes the exit status.
set -u

here=$(cd "$(dirname "$0")" && pwd)
limit=420
pause=20
dir=$(mktemp -d "${TMPDIR:-/tmp}/combine-trellis.XXXXXX") || exit 1
trap 'rm -rf "$dir"' EXIT

start=$(date +%s)
while :; do
  status=0
  python3 -I -B "$here/rules_check.py" >"$dir/report.json" 2>"$dir/stderr" || status=$?
  cat "$dir/stderr" >&2
  if [ "$status" -eq 0 ]; then
    python3 -I -B "$here/summary.py" "$dir/report.json" || :
    exit 0
  fi
  if ! code=$(python3 -I -B "$here/classify.py" "$status" "$dir/report.json" "$dir/stderr"); then
    # A final answer, such as a deviation: summarize the report if trellis printed one.
    if [ -s "$dir/report.json" ]; then
      python3 -I -B "$here/summary.py" "$dir/report.json" || :
    fi
    exit "$status"
  fi
  elapsed=$(($(date +%s) - start))
  if [ $((elapsed + pause)) -le "$limit" ]; then
    echo "verify: trellis answered $code after $elapsed s; retrying in $pause s" >&2
    sleep "$pause"
    # A Mac that slept or was overloaded can come back much later.
    elapsed=$(($(date +%s) - start))
    [ "$elapsed" -gt "$limit" ] || continue
  fi
  echo "verify: trellis was still building after $elapsed s ($code)" >&2
  exit "$status"
done
