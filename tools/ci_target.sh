#!/bin/sh
# Keeps the build directory of verify.yml's macOS job from filling the runner's disk: deletes it when
# it is over 30 GiB, or when the disk has under 210 GiB free. The job runs it before anything builds.
#
#   sh tools/ci_target.sh
#
# One build's files are about 20 GiB. Cargo names them after a hash of versions, features and
# compiler, and never deletes those of an older hash, so each change of these leaves another 10 to
# 20 GiB behind.
#
# It deletes only $HOME/ci-targets/combine (and combine.old), on a self-hosted runner, when that is the job's
# CARGO_TARGET_DIR and no part of it is a link; otherwise it fails. The folder itself goes too: Cargo
# marks a target directory (CACHEDIR.TAG, by which the host's own cleanup finds it) only when it
# makes it.
#
# It moves the folder aside first, to combine.old beside it, and a later run deletes what is left
# there. Cargo can't repair a folder that is half deleted: it doesn't run a build script again whose
# output is gone.
#
# Exit status: 0 when it deleted the folder or left it, 1 when it refuses, can't measure or can't
# delete.
set -eu

max_gib=30
min_free_gib=210

fail() {
  echo "ci_target: $1" >&2
  exit 1
}

kib_per_gib=1048576

[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = self-hosted ] ||
  fail "this isn't a self-hosted runner's job"
case ${HOME:-} in
  /?*) ;;
  *) fail "HOME isn't an absolute path" ;;
esac
dir=$HOME/ci-targets/combine
[ "${CARGO_TARGET_DIR:-}" = "$dir" ] || fail "CARGO_TARGET_DIR isn't $dir"

parent=$HOME/ci-targets
if [ ! -e "$parent" ] && [ ! -L "$parent" ]; then
  echo "ci_target: no $dir yet"
  exit 0
fi
# From here on names are relative to the folder that was checked, whatever its path leads to later.
cd -P -- "$parent" || fail "$parent can't be entered"
[ "$(pwd -P)" = "$parent" ] || fail "$parent leads to $(pwd -P)"
for name in combine combine.old; do
  if [ -L "$name" ] || { [ -e "$name" ] && [ ! -d "$name" ]; }; then fail "$parent/$name is no folder"; fi
done

# Left here by a run that was stopped.
[ ! -e combine.old ] || rm -rf -- combine.old || fail "$dir.old can't be deleted"
if [ ! -e combine ]; then
  echo "ci_target: no $dir yet"
  exit 0
fi

# du fails when a file goes away meanwhile. What it says then is too little, never too much.
used=$(du -sk -- combine | awk 'END { print $1 }') || used=
free=$(df -Pk -- combine) || free=
free=$(printf '%s\n' "$free" | awk 'NR == 2 { print $4 }')
for kib in "$used" "$free"; do
  case $kib in
    '' | *[!0-9]*) fail "can't measure $dir or its disk" ;;
  esac
done

sizes="$((used / kib_per_gib)) GiB, $((free / kib_per_gib)) GiB free on its disk"
if [ "$used" -le $((max_gib * kib_per_gib)) ] && [ "$free" -ge $((min_free_gib * kib_per_gib)) ]; then
  echo "ci_target: keeping $dir ($sizes)"
  exit 0
fi
echo "ci_target: deleting $dir ($sizes; at most $max_gib GiB, and at least $min_free_gib GiB free)"
mv -- combine combine.old || fail "$dir can't be moved aside"
rm -rf -- combine.old || fail "$dir.old can't be deleted"
