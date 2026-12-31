#!/bin/sh
# The pictures of the README, from the real output on a made-up machine.
# With rsvg-convert (brew install librsvg) also as PNG, twice the size.
set -eu
cd "$(dirname "$0")/.."
cargo build --quiet
SINCE_BIN="$PWD/target/debug/since" cargo run --quiet --example demo -- assets
if command -v rsvg-convert >/dev/null; then
  for f in assets/*.svg; do rsvg-convert -z 2 "$f" -o "${f%.svg}.png"; done
fi
