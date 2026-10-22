#!/usr/bin/env bash
set -euo pipefail

# Resolve the binary from this script's own directory rather than a hardcoded
# home path, so a checkout anywhere works. Prefer the release build; a debug
# binary is ~4.6x slower and its timings describe the compiler.
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
for profile in release debug; do
  binary="$root/target/$profile/onesearch"
  if [[ -x $binary ]]; then
    exec "$binary" "$@"
  fi
done

echo "onesearch is not built: run 'cargo build --release' in $root" >&2
exit 1
