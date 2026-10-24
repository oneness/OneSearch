#!/usr/bin/env bash
#
# Publish a tested CI build to the public OneSearch-dist channel.
#
# Flow:  git tag v0.1.1 && git push origin v0.1.1   # CI builds (dist.yml)
#        dist/publish.sh v0.1.1                     # this script
#
# What it does:
#   1. finds the passing `dist` run for the tag in the private repo
#   2. downloads the `dist-bundle` artifact (tarballs + SHA256SUMS)
#   3. verifies checksums, smoke-tests the linux binary on linux hosts
#   4. syncs install.sh + SKILL.md into the dist checkout, commits, pushes
#   5. creates the public release at oneness/OneSearch-dist with the assets
#
# Options:
#   --run-id ID        use this CI run instead of looking one up
#   --dist-dir DIR     dist checkout (default: ~/repos/OneSearch-dist)
#   --skip-smoke       skip the local binary smoke test
#   --dry-run          verify + sync locally, but push nothing
set -euo pipefail

SRC_REPO="oneness/OneSearch"
DIST_REPO="oneness/OneSearch-dist"
RUN_ID=""; DIST_DIR="$HOME/repos/OneSearch-dist"; SMOKE=1; DRY_RUN=0
TAG=""

while [ $# -gt 0 ]; do
  case "$1" in
    --run-id) RUN_ID="$2"; shift 2 ;;
    --dist-dir) DIST_DIR="$2"; shift 2 ;;
    --skip-smoke) SMOKE=0; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    v*|*.*) TAG="$1"; shift ;;
    *) echo "error: unknown arg '$1'" >&2; exit 1 ;;
  esac
done
[ -n "$TAG" ] || { echo "usage: dist/publish.sh v0.1.1 [--run-id ID] [--dist-dir DIR] [--skip-smoke] [--dry-run]" >&2; exit 1; }
case "$TAG" in v*) ;; *) TAG="v$TAG" ;; esac

here="$(cd -P -- "$(dirname -- "$0")/.." && pwd)"

say() { printf '%s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

command -v gh >/dev/null 2>&1 || fail "need 'gh'"
command -v sha256sum >/dev/null 2>&1 || fail "need 'sha256sum'"

if [ -z "$RUN_ID" ]; then
  RUN_ID="$(gh run list -R "$SRC_REPO" --workflow dist.yml --limit 30 \
    --json databaseId,headBranch,status,conclusion \
    --jq ".[] | select(.headBranch == \"$TAG\" and .status == \"completed\" and .conclusion == \"success\") | .databaseId" | head -n 1)"
  [ -n "$RUN_ID" ] || fail "no passing dist run for $TAG (push the tag, let CI finish, retry)"
fi
say "using CI run $RUN_ID for $TAG"

work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
gh run download "$RUN_ID" -R "$SRC_REPO" -n dist-bundle -D "$work/bundle"
ls -lh "$work/bundle"
(cd "$work/bundle" && sha256sum -c SHA256SUMS) || fail "checksum verification failed"
say "checksums ok."

if [ "$SMOKE" = "1" ] && [ "$(uname -s)/$(uname -m)" = "Linux/x86_64" ]; then
  mkdir -p "$work/smoke" && tar -xzf "$work"/bundle/onesearch-x86_64-unknown-linux-gnu.tar.gz -C "$work/smoke"
  if "$work/smoke/onesearch" --version 2>/dev/null; then
    say "smoke test ok."
  elif [ -e /etc/NIXOS ]; then
    # NixOS cannot exec portable-linux binaries (no /lib64 loader for them),
    # so fall back to static checks. Checksums above already passed.
    say "warning: NixOS host cannot exec the binary; running static checks."
    if command -v file >/dev/null 2>&1; then
      file "$work/smoke/onesearch"
      file "$work/smoke/onesearch" | grep -q 'ELF 64-bit.*x86-64' \
        || fail "smoke test failed: not an x86-64 ELF binary"
    fi
    # Dump first: `strings bigfile | grep -q` races SIGPIPE under
    # `pipefail` (grep exits at first match, strings dies with 141).
    strings "$work/smoke/onesearch" > "$work/smoke/strings.txt"
    grep -q 'Search a repository' "$work/smoke/strings.txt" \
      || fail "smoke test failed: binary missing expected strings"
    say "static checks ok."
  else
    fail "smoke test failed"
  fi
elif [ "$SMOKE" = "1" ]; then
  say "skipping binary smoke test (not linux-x86_64)."
fi

[ -d "$DIST_DIR/.git" ] || fail "dist checkout missing: $DIST_DIR (clone $DIST_REPO first)"
[ -z "$(git -C "$DIST_DIR" status --porcelain)" ] || fail "dist checkout is dirty: $DIST_DIR"
git -C "$DIST_DIR" rev-parse --abbrev-ref HEAD | grep -qx 'main\|master' || fail "dist checkout not on main"

mkdir -p "$DIST_DIR/skills/onesearch"
cp "$here/dist/install.sh" "$DIST_DIR/install.sh"
cp "$here/skills/onesearch/SKILL.md" "$DIST_DIR/skills/onesearch/SKILL.md"

cat > "$work/NOTES.md" <<EOF
Trial build of OneSearch ($TAG). The source is private during the beta; this
channel ships binaries, the installer, and the agent skill file only.

Install (binary + \`os\` shortcut + skill):

    curl -fsSL https://raw.githubusercontent.com/$DIST_REPO/main/install.sh | bash

Pinned:

    curl -fsSL https://raw.githubusercontent.com/$DIST_REPO/main/install.sh | ONESEARCH_VERSION=$TAG bash

Notes:

- Linux x86_64 (glibc 2.35+) and macOS arm64. Tell us what else you need.
- First search downloads the embedding model once (~33 MB, cached).
- \`--repo-dir\` must be a Git checkout; defaults to the current directory.
- Session results can contain private conversation text — review before sharing.

Feedback and issues: https://github.com/$DIST_REPO/issues
EOF

git -C "$DIST_DIR" add install.sh skills/onesearch/SKILL.md
if git -C "$DIST_DIR" diff --cached --quiet; then
  say "dist files unchanged, skipping dist commit."
else
  git -C "$DIST_DIR" commit -m "Release $TAG: installer + skill" >/dev/null
  say "dist commit ready."
fi

if [ "$DRY_RUN" = "1" ]; then
  say "dry run: not pushing, not releasing. notes:"; cat "$work/NOTES.md"
  exit 0
fi

git -C "$DIST_DIR" push origin HEAD
if gh release view "$TAG" -R "$DIST_REPO" >/dev/null 2>&1; then
  fail "release $TAG already exists in $DIST_REPO (delete it first if re-publishing)"
fi
gh release create "$TAG" -R "$DIST_REPO" --title "OneSearch $TAG (trial)" --notes-file "$work/NOTES.md" \
  "$work"/bundle/onesearch-*.tar.gz "$work/bundle/SHA256SUMS"

cat <<EOF
published $TAG. testers run:
  curl -fsSL https://raw.githubusercontent.com/$DIST_REPO/main/install.sh | bash
EOF
