#!/usr/bin/env bash
# Sweep ranking parameters against the neutral benchmark and print one line
# per configuration, for example:
#
#   scripts/sweep_bm25.sh \
#     "emph3|ONESEARCH_PLAIN_EMPHASIS=3" \
#     "emph4|ONESEARCH_PLAIN_EMPHASIS=4" \
#     "b0.9|ONESEARCH_BM25_B=0.9"
#
# Each argument is LABEL|ENV=VAL ENV=VAL; the label must not contain "|".
# Needs a built release binary and a cached Semble pass (see README); every
# configuration after the first is about twenty seconds.
set -euo pipefail
cd "$(dirname "$0")/.."

# All three are required: the benchmark is built per repository by
# scripts/build_docstring_eval.py, so no path can be assumed.
EVAL=${EVAL:?set EVAL to the judgment file, e.g. /tmp/eval-myjudgments.json}
REPO=${REPO:?set REPO to the checkout the judgments refer to}
SEMBLE_CACHE=${SEMBLE_CACHE:-/tmp/semble-cache.json}
export ONELOOP_SEARCH_CACHE_DIR=${ONELOOP_SEARCH_CACHE_DIR:-/tmp/ns-cache}

[ -f "$EVAL" ] || { echo "missing $EVAL; build one with scripts/build_docstring_eval.py" >&2; exit 1; }
[ -x target/release/onesearch ] || { echo "build first: cargo build --release" >&2; exit 1; }

for combo in "$@"; do
  label=${combo%%|*}
  envs=${combo#*|}
  line=$(env $envs python3 scripts/eval_parity.py "$REPO" "$EVAL" \
      --binary target/release/onesearch --depth 10 \
      --semble-cache "$SEMBLE_CACHE" --label "$label" 2>/dev/null | sed -n '3p')
  printf '%-28s %s\n' "$label" "$line"
done
