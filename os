#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="$(dirname "$(readlink -f "$0")")"

cd $BIN_DIR
binary="./target/release/onesearch"
if [[ -x "$binary" ]] \
  && ! find src Cargo.toml Cargo.lock flake.nix flake.lock -newer "$binary" -print -quit | grep -q .; then
  echo using newer binary "$binary"
  exec "$binary" "$@"
fi

echo using cargo run
exec nix develop -c cargo run --quiet -- "$@"
