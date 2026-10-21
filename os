#!/usr/bin/env bash
set -euo pipefail

binary="~/repos/OneSearch/target/release/onesearch"
exec "$binary" "$@";
