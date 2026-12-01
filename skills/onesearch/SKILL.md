---
name: onesearch
description: Semantic code and session search over the current repo. Use before grepping when exploring unfamiliar code; use `os orient` to get familiar with a repo before changing it.
---

# OneSearch

Semantic retrieval over the current repository (and its OneLoop session logs).
One process, a warm index, milliseconds per query.

## Reach for it first

Unfamiliar code, no context, or a question about behavior rather than a name:
invoke OneSearch **before** grepping, listing, or guessing at paths. Treat the
answer as a pointer into the codebase — a librarian giving you a section range,
not the book itself.

Phrase the query the way the code would: **name the resource, operation or
symbol, and the verb it performs.** Naming the thing beats repeating the
user's own words.

Keep the user's phrasing only for genuine prose questions — "why was this
designed this way" — and pair it with `--rank semantic`; add `--filter docs`
when the answer is likely prose. For anything about behavior, name the code.

**Ask twice — two aspects, not two phrasings.** Turn the question into two
queries that reach its core from different sides — most often the definition
and the behaviour ("what declares and constrains X" and "what happens to X
when Y runs"), or the read path and the write path. Two aspects of one
question, not a rewording of one phrase: a paraphrase mostly returns the
chunks you already had. `batch` runs both in one pass, for one tool call.

```sh
printf '%s\n' \
  "where <subject> is declared, configured and validated" \
  "what happens to <subject> when <event> runs" | os batch
```

Skip the second query when the first already names the thing precisely and the
index confirms it.

## Orient before changing a repo

When asked to get familiar with a repository, or before implementing a feature,
run `os orient` first. It prints a cited map — purpose, entry points,
applications, core flows and the files that carry them — from tracked source
and docs, without loading a search index or a model. Use that map to decide
where to search or read, then use `search` and `related` for details. Add
`--agent` when compact, cited flow lines are enough instead of ASCII diagrams.

## Setup

If `os` is not on PATH, install it (binary + this skill):

```sh
curl -fsSL https://raw.githubusercontent.com/oneness/OneSearch/main/install.sh | bash
```

`os` is shorthand for `onesearch`. `--repo-dir` must be a Git checkout and
defaults to the current directory. The first search downloads the embedding
model once (~33 MB, cached); afterwards a warm query is milliseconds.

## Filter

Omit it unless the question is not about source code. The default is `code`.

| value | contents | use |
|---|---|---|
| `code` | repository source files | **the default**; every question about behavior |
| `docs` | documentation, prose, notes | "where is this documented", design rationale |
| `config` | build, package and data files | settings, manifests, CI |
| `session` | OneLoop conversation logs: prose, tool calls and tool results | only when the user asks about past sessions |
| `all` | everything | rarely; docs and logs then rank against the code |

Documentation and configuration repeat a question's vocabulary and win on words
alone, so they are searched only when asked for. If a conceptual question
returns nothing useful in code, try `--filter docs` before giving up.
`--filter` is global, so it may come before or after the subcommand.

## search or related

- **`search`** — nothing pinned down yet. Describe the behavior, get candidate
  ranges back.
- **`related FILE:LINE`** (alias `rel`) — one chunk is already right and you
  want its neighbours: sibling implementations, callers, tests, the rest of an
  interface. It compares the seed chunk's own text by similarity and stays
  inside the seed's language. Defaults to `-k 5`.

## Choose --rank before searching

Say what kind of question it is; do not leave it to the blend when the kind is
clear.

- **A name you already have** — symbol, error string, path, config key — search
  the bare name with `--rank lexical`. It skips the model and admits
  declarations directly; "where is X defined" becomes `X`.
- **A behavior you cannot name** — prose question, paraphrase, rationale — use
  `--rank semantic`. It skips BM25, so word frequency in generated files cannot
  bury the answer.
- **Unsure** — omit `--rank`; hybrid is the default. If its top hit is wrong,
  run the other mode once with `--explain` before rewriting the query.
  `[rank not run]` names the half that was skipped; `[rank None]` means it ran
  and missed this chunk.
- `related` is always semantic; `--rank` does not apply.

Follow the ladder: **lexical** to find the anchor, **`related`** to walk its
neighbors, **semantic** to understand the behavior.

## Reading the results

1. **The list is the map.** Default `search` prints every hit once as
   `path:start-end` with its score and declaration label, then its full block.
   Read the whole list before opening any one block.
2. **Read the printed range, not the file.** `path:start-end` is the answer's
   neighbourhood; jumping to a whole-file read is the expensive failure mode.
3. **`--agent` is the compact view.** It keeps the ordered file list but prints
   only the top hit's block, in the same `-- 1 file:range` style. Hits 2..k stay
   as locations — open one or use `related` if it matters.
4. Ranks are reading order, not probability. `--explain` prints semantic and
   lexical ranks with every score multiplier, `--json` carries both `results`
   and a `plan` of ranges per file, `--timing` reports cost.
4. **Open before searching again.** After a search, read one returned range
   before issuing another search or a grep. A grep is justified only by a
   literal you already hold; rewriting a hit into a grep throws away the ranking
   you just paid for.
5. If the top chunks are wrong, requery with the vocabulary the results actually
   used. The index holds the code's words, and their words are often not the
   user's.

## Command shape

The first argument is always a subcommand — `search`, `related`, `batch` (one
query per stdin line, loading the model and index once), `index`, `clear` — so
a query that happens to be a command word is still searchable. `search`
reindexes a stale snapshot by itself.

```sh
os search "how are sessions persisted"
os search "how are sessions persisted" --agent
os search "how is the retry policy designed" --filter docs
printf 'first phrasing\nsecond phrasing\n' | os batch
os related src/session.ts:120-160 -k 5
os --repo-dir ~/other/checkout --session-dir ~/logs search "retry logic"
```

`-k` caps output (10 files for `search`, 5 for `related`). Text output keeps one
hit per file and prints every matched block; `--agent` prints only the top
block, and `--all-chunks` keeps repeats of a file and prints every body. Pipe
through `head` knowingly. Sessions keep one hit per turn, not per day's file.

`index` builds or refreshes the snapshot and prints its size; `clear` deletes
it (safe — the next search rebuilds). A `session` hit can be a tool call or a
tool result as well as prose — `ToolCall: bash cargo test ...` answers "what was
run", `ToolResult: bash ...` carries the head and tail of the output, so an
error's verdict is at the end of the chunk. Session results can contain private
conversation text — review before sharing.
