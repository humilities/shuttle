#!/bin/sh
cd "$(dirname "$0")" || exit 1
if [ ! -x target/release/shuttle ]; then
  cargo build --release --config 'http.proxy=""' || cargo build --release || exit 1
fi
exec ./target/release/shuttle "$@"
