#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="$(dirname "$(readlink -f "$0")")"
# An installed `os` is a symlink into the repo; its binary sits beside the link.
SCRIPT_DIR="$(dirname "$0")"
binary="$BIN_DIR/target/release/onesearch"
if [[ ! -x "$binary" ]]; then
  binary="$SCRIPT_DIR/onesearch"
fi
echo binary $binary

exec "$binary" "$@"
