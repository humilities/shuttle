#!/bin/sh
cd "$(dirname "$0")" || exit 1
cargo build --release -p shuttle-linux --bin shuttle --config 'http.proxy=""' || cargo build --release -p shuttle-linux --bin shuttle || exit 1
mkdir -p "$HOME/.local/share/shuttle/bin"
ln -sf "$(pwd)/target/release/shuttle" "$HOME/.local/share/shuttle/bin/shuttle"
exec ./target/release/shuttle "$@"
