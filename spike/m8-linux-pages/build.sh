#!/bin/sh
# Builds view/ in a container of its own that may reach the internet; run through heavy-medium.sh.
# The tool chain, the crates and the target folder are in the volume combine-lx-rust.
cd "$(dirname "$0")"
exec docker run --rm --name combine-lx-build --cpus 6 --memory 6g -v "$PWD:/spike:ro" -v combine-lx-rust:/rust \
  -e CARGO_HOME=/rust/cargo -e RUSTUP_HOME=/rust/rustup -e CARGO_TARGET_DIR=/rust/target -e CARGO_BUILD_JOBS=6 \
  combine-lx-img:noble sh -c 'set -e; DO='${DO:-build}'
    test -x /rust/cargo/bin/cargo || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.98.1 --no-modify-path
    cp -r /spike/view /tmp/view && cd /tmp/view && test ! -f /rust/Cargo.lock || cp /rust/Cargo.lock .
    /rust/cargo/bin/cargo ${DO:-build} '"$*"' && cp Cargo.lock /rust/Cargo.lock'
