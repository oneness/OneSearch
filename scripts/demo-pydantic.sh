#!/usr/bin/env bash
# The same demo as Semble's README: cd into pydantic, ask for the snake_case →
# camelCase conversion in one command, get one answer.
#
#   ./scripts/demo-pydantic.sh /path/to/pydantic
#
# Semble's GIF runs, in their checkout:
#
#   semble search "Where is snake_case converted to camelCase?" -k 1 --format text
#
# so this runs the identical query on the identical repository. There is no
# separate indexing step on either side: the first search builds the index and
# reports its progress, which is what an agent actually does.
#
# Record and render (asciinema-agg, not agg — that one is a C++ graphics lib):
#
#   asciinema record -c "./scripts/demo-pydantic.sh /path/to/pydantic" demo.cast
#   agg --font-size 16 --theme monokai demo.cast demo.gif
set -euo pipefail

repo=${1:?usage: demo-pydantic.sh PATH_TO_PYDANTIC_CHECKOUT}

# Resolve the binary, then put it on PATH under its own name: the prompt line
# printed below is then literally the command that runs, not an abbreviation of
# an absolute path.
binary=${ONESEARCH_BIN:-}
if [[ -z $binary ]]; then
  if command -v onesearch >/dev/null 2>&1; then
    binary=$(command -v onesearch)
  else
    binary=$(cd "$(dirname "$0")/.." && pwd)/target/release/onesearch
  fi
fi
shim=$(mktemp -d)
ln -s "$binary" "$shim/onesearch"
export PATH="$shim:$PATH"

# A disposable cache unless the caller set one: the point of the clip is the
# indexing, which a warm snapshot would skip entirely.
if [[ -z ${ONELOOP_SEARCH_CACHE_DIR:-} ]]; then
  ONELOOP_SEARCH_CACHE_DIR=$(mktemp -d)
  export ONELOOP_SEARCH_CACHE_DIR
  created_cache=$ONELOOP_SEARCH_CACHE_DIR
else
  created_cache=
fi
trap 'rm -rf "$shim" ${created_cache:+"$created_cache"}' EXIT

query='Where is snake_case converted to camelCase?'

# The prompt is printed by this script rather than by a shell, so the recording
# is reproducible without capturing keystrokes.
printf '\033[1;32m$\033[0m cd %s\n' "$(basename "$repo")"
sleep 0.7
cd "$repo"

printf '\033[1;32m$\033[0m onesearch search "%s" -k 1\n' "$query"
sleep 0.7
onesearch search "$query" --filter code -k 1
sleep 1.6
