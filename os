#!/usr/bin/env bash
set -euo pipefail

# Resolve this script's real location, following symlinks: `os` is usually a
# symlink on PATH (e.g. ~/.local/bin/os -> repo/os), and dirname of the symlink
# would point at the link's directory, not the checkout.
source=${BASH_SOURCE[0]}
while [[ -L $source ]]; do
  dir=$(cd -P -- "$(dirname -- "$source")" && pwd)
  source=$(readlink -- "$source")
  [[ $source != /* ]] && source=$dir/$source
done
root=$(cd -P -- "$(dirname -- "$source")" && pwd)

# Prefer the release build; a debug binary is ~4.6x slower and its timings
# describe the compiler.
for profile in release debug; do
  binary="$root/target/$profile/onesearch"
  echo "Using $binary"  
  if [[ -x $binary ]]; then
    exec "$binary" "$@"
  fi
done

echo "onesearch is not built: run 'cargo build --release' in $root" >&2
exit 1
