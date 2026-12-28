#!/bin/sh
# Every timing and memory number, in one go: heavy.sh sh measure.sh   (build everything first; see FINDINGS.md)
# Uses data/real/large.json too when it is there; what is written down of it is sizes and times.
set -eu
cd "$(dirname "$0")"
BENCH=${CARGO_TARGET_DIR:?}/release/spike-554-loader-bench
HOST=build/Spike554.app/Contents/MacOS/host
REAL=; [ ! -f data/real/large.json ] || REAL=real/large
limit() { /usr/bin/perl -e 'alarm shift; exec @ARGV' "$@"; }
echo "started $(date -u +%H:%M:%SZ) load $(sysctl -n vm.loadavg); small lane busy: $(ls -d "$HOME"/.mimir-heavy-locks/heavy.lock.small.lease* 2>/dev/null | wc -l)" > results/when.txt
limit 120 "$BENCH" "$PWD" 15 data/syn/small.json data/syn/large.json ${REAL:+data/$REAL.json} data/syn/xl.json > results/loader.jsonl
limit 120 "$HOST" "$PWD" handover 15 syn/small.rows.page syn/large.rows.page syn/large.full.page syn/xl.full.page > /dev/null
limit 150 "$HOST" "$PWD" draw 15 syn/small.rows.page syn/large.rows.page syn/large.full.page ${REAL:+$REAL.rows.page} ${REAL:+$REAL.full.page} > /dev/null
limit 120 "$HOST" "$PWD" select 40 syn/large.rows.page > /dev/null
limit 240 "$HOST" "$PWD" memory 4 syn/large.rows.page > /dev/null
echo "ended $(date -u +%H:%M:%SZ) load $(sysctl -n vm.loadavg); small lane busy: $(ls -d "$HOME"/.mimir-heavy-locks/heavy.lock.small.lease* 2>/dev/null | wc -l)" >> results/when.txt
