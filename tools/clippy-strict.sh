#!/bin/sh
# Runs clippy with warnings as errors, the way ./tools/verify does, for one factory test_plan
# group: `sh tools/clippy-strict.sh -p combined --all-targets` runs
# `cargo clippy --locked -p combined --all-targets -- -D warnings`. It exists because
# tools/run-each.sh splits its groups at every literal `--`, so the `-- -D warnings` can't be
# written in a test_plan entry directly. Arguments go to cargo clippy unchanged.
set -eu
exec cargo clippy --locked "$@" -- -D warnings
