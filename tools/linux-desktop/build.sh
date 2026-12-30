#!/bin/sh
# Runs in the build image: compiles the checkout that comes in on stdin (a tar) and puts the
# programs into /work/out. Called by env.sh.
set -eu
export CARGO_TARGET_DIR=/work/target CARGO_HOME=/work/cargo npm_config_cache=/work/npm CARGO_INCREMENTAL=0
mkdir -p "$CARGO_HOME" /work/out
cd /src
tar -xf -
npm ci --prefix app/web --ignore-scripts
npm run build --prefix app/web
# `custom-protocol` makes the app carry its own page, as `tauri build` does.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --locked --release -p combined -p "combine@$version"
cargo build --locked --release -p combine-app --features tauri/custom-protocol
target=$(rustc -vV | sed -n 's/^host: //p')
rm -rf /tmp/core && mkdir /tmp/core
python3 -I -B tools/release/herdr_core.py fetch --pin tools/release/herdr-core.pin --target "$target" --out /tmp/core
tar -xzf /tmp/core/*.tar.gz -C /tmp/core
core=$(find /tmp/core -name herdr-core -type f | head -1)
# By rename: a program that runs in the desktop can't be written over.
for f in "$CARGO_TARGET_DIR/release/combined" "$CARGO_TARGET_DIR/release/combine" "$CARGO_TARGET_DIR/release/combine-app" "$core"; do
  install -m 755 "$f" "/work/out/.new" && mv "/work/out/.new" "/work/out/$(basename "$f")"
done
ln -sf herdr-core /work/out/hc
cp app/src-tauri/icons/icon.png /work/out/combine.png
ls -l /work/out
