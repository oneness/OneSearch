#!/usr/bin/env bash
# Sweep ranking parameters against the deterministic, bounded parity sample.
# Example:
#   scripts/sweep_bm25.sh "emph3|ONESEARCH_PLAIN_EMPHASIS=3" "b0.9|ONESEARCH_BM25_B=0.9"
set -euo pipefail
cd "$(dirname "$0")/.."
repo=${REPO:?set REPO to the checkout to evaluate}
semble_cache=${SEMBLE_CACHE:-/tmp/onesearch-semble-$(basename "$repo").json}
export ONELOOP_SEARCH_CACHE_DIR=${ONELOOP_SEARCH_CACHE_DIR:-/tmp/onesearch-eval-cache}
[ -x target/release/onesearch ] || { echo 'build first: cargo build --release' >&2; exit 1; }
[ -x target/release/examples/enclosing ] || { echo 'build first: cargo build --release --example enclosing' >&2; exit 1; }
for combo in "$@"; do
  label=${combo%%|*}
  envs=${combo#*|}
  line=$(env $envs python3 scripts/eval_parity.py "$repo" --binary target/release/onesearch \
      --limit "${LIMIT:-75}" --depth "${DEPTH:-10}" --semble-cache "$semble_cache" \
      --label "$label" 2>/dev/null | sed -n '4p')
  printf '%-28s %s\n' "$label" "$line"
done
