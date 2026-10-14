#!/usr/bin/env bash
set -euo pipefail

binary="~/repos/OneSearch/target/debug/onesearch"
exec "$binary" "$@";
