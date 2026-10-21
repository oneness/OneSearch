#!/usr/bin/env bash
# The same demo as Semble's README: cd into pydantic, ask for the snake_case →
# camelCase conversion, get one answer.
#
#   ./scripts/demo-pydantic.sh /path/to/pydantic
#
# Both halves are Semble's, deliberately: their GIF indexes the pydantic
# checkout and runs
#
#   semble search "Where is snake_case converted to camelCase?" -k 1 --format text
#
# so this script runs the identical query on the identical repository, and the
# two outputs can be compared without rephrasing either side.
#
# Record and render (asciinema-agg, not agg — that one is a C++ graphics lib):
#
#   asciinema record -c "./scripts/demo-pydantic.sh /path/to/pydantic" demo.cast
#   agg --font-size 16 --theme monokai demo.cast demo.gif
#
# The index is warmed before recording, so the `index` step below is the reuse
# path; a cold run spends ~23 s embedding 16.5k chunks and would dominate the
# clip.
set -euo pipefail

repo=${1:?usage: demo-pydantic.sh PATH_TO_PYDANTIC_CHECKOUT}
onesearch=${ONESEARCH:-}
if [[ -z $onesearch ]]; then
  if command -v onesearch >/dev/null 2>&1; then
    onesearch=$(command -v onesearch)
  else
    onesearch=$(cd "$(dirname "$0")/.." && pwd)/target/release/onesearch
  fi
fi

query='Where is snake_case converted to camelCase?'

# Prompt lines are printed by this script, not by a shell, so the recording is
# reproducible without a PTY recording keystrokes.
say() {
  printf '\033[1;32m$\033[0m %s\n' "$*"
  sleep 0.7
}

say "cd $(basename "$repo")"
cd "$repo"

say "onesearch index"
# The cache path is trimmed: it is one long absolute path and it wraps.
"$onesearch" --repo-dir . index | sed 's/; cache:.*//'
sleep 0.9

say "onesearch \"$query\" -k 1"
"$onesearch" "$query" --filter code -k 1
sleep 1.4
