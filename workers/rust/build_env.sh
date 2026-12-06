#!/bin/sh
# Build the pinned Rust tool environment env.rust.core into a new directory.
#   workers/rust/build_env.sh <out_dir> [--test-tools]
# Layout: <out>/Cargo.lock, <out>/bin/openbox-rs-worker. The Host pins the
# lock digest and the binary digest (goose_dev::env).
set -eu
out="$1"; shift
here="$(cd "$(dirname "$0")" && pwd)"
[ ! -e "$out" ] || { echo "$out exists; environments are immutable" >&2; exit 1; }
features=""; target="$here/target"
if [ "${1:-}" = "--test-tools" ]; then features="--features test-tools"; target="$here/target-test"; fi
# shellcheck disable=SC2086
cargo build --release --locked --offline --manifest-path "$here/Cargo.toml" --target-dir "$target" $features
mkdir -p "$out/bin"
cp "$here/Cargo.lock" "$out/Cargo.lock"
cp "$target/release/openbox-rs-worker" "$out/bin/openbox-rs-worker"
echo "$out"
