---
name: onesearch
description: Code and session search over the current repo, matched against the words the code uses. Use before grepping on any question about behavior; use `os orient` when you need a repo's shape or its vocabulary.
---

# OneSearch

Retrieval over the current repository (and its OneLoop session logs), matched
against the words the code uses. One process, a warm index, a fraction of a
millisecond per query.

## Ask first, before grep

Unfamiliar code, no context, or a question about behavior rather than a name:
invoke OneSearch **before** grepping, listing, or guessing at paths. Then pick one
of two modes — they are not the same call.

### A question: exact queries, one batch

The retriever is BM25 over the code's own words: no synonyms, no notion of
meaning. The words that matter are the ones the code would use, and finding them
is your job, not the tool's.

1. **Pull the core terms out of the question** — the nouns that name a thing
   (resource, operation, config key, error string) and the verbs that name the
   behaviour. Drop the connecting words: they match prose everywhere.
2. **Write each term the way the code would declare it**: `CamelCase`,
   `snake_case`, `path/file.ts`, the quoted error text, `Resource $operation`, and
   the plausible alternatives for one idea — `reschedule` / `rebook` / `moved`.
3. **Add one line in the user's own words** as the fallback, and only one: a name
   *appended* to a question ranks worse than either half alone (better in 1 of 7
   paired cases, worse in 6).
4. **Run them in one `batch`: three lines, `-k 3`.** One line in the user's
   words plus two exact terms is the measured best — 93% of answers named on the
   small suites, 63% on a large repo, against 58% for one prose query. Each line
   is ranked on its own, so an exact identifier gets its declaration admitted at
   first-rank weight while the prose line catches what the guess missed. Three
   guessed names *alone* do worse (44%): a name guess needs the prose fallback
   beside it. Past the third line `os batch` still searches but prints only
   locations, with a note; run that query alone when its block matters. `--all`
   opts out of the cap.
5. **Read the list, then the printed range.** One query puts the answer's file in
   the top ten nearly always and prints the answer's own lines 82% of the time on
   small corpora but a fifth of the time on a large one, where the `also:` lines
   name the rest.

```sh
printf '%s\n' \
  'appointmentRescheduleHandler' \
  'ignore-appointment' \
  'reschedule' \
  'how is an appointment rescheduled' | os batch
```

### Exploring a repo: orient

"What is this", "how does it fit together" is `os orient`, not search: a
short cited map — purpose, main call flows, where to start, and the files that
carry each role. Demo, fixture and experiment trees are excluded, so on a monorepo
the flows run through the product rather than the example apps. Every claim cites
a file and line: use those names and paths as the exact queries above. It is a
vocabulary source, not a locator — it cites the answer's line in about a third of
questions and never cites one a search misses. `orient --all` adds the ASCII map.

## Setup

The installer puts `os` on PATH — call it directly instead of probing `--help`.
It is shorthand for `onesearch`; `--repo-dir` must be a Git checkout and defaults
here. The first search builds the index; nothing is downloaded.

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
alone, so they are searched only when asked for; if a conceptual question finds
nothing in code, try `--filter docs`. The flag is global.

## search or related

- **`batch`** — a question, turned into several exact queries (above). One process,
  one index load, every line ranked independently.
- **`search`** — one query, when you already know which single line to ask.
- **`related FILE:LINE`** (alias `rel`) — one chunk is already right and you
  want its neighbours: sibling implementations, callers, tests, the rest of an
  interface. It searches with the seed chunk's own text — the names it declares
  first, then its body — and stays inside the seed's language. Defaults to
  `-k 5`. It is a comprehension move, not a recovery one: on a forty-file checkout
  it costs a call and doubles the bytes for five points of recall. Reading the
  `also:` range is the cheaper way to reach a declaration you were pointed at.

## Reading the results

```text
 1 100  src/search/index/mod.rs:117-167  candidates  · The `SearchIndex`: add chunks…
 2  97  src/output.rs:44-59  ranked  · How a result set is rendered…
also: src/search/index/mod.rs:168-181  candidate_depth
next: related src/search/index/mod.rs:117
```

1. **The list is the map.** Every hit is one line: `path:start-end`, then the
   names it declares, then its file's purpose. Read the whole list before
   opening anything; the answer is often a range you have not read yet.
2. **Read the printed range, and pass its numbers to your reader.** Every line
   gives `path:start-end`; open *that span* — `offset`/`limit`, or
   `sed -n 'START,ENDp'` — rather than the bare path. A bare-path read costs what
   having no tool costs, and the search output is then paid for on top: in one
   measured run ten of eleven reads were whole files, so the tool's own answer
   was pure extra context. The range is the declaration the hit belongs to, not
   the three lines that matched. Every line of the block carries its own number:
   quote those rather than counting them off a range. When you read a range
   yourself, read it numbered (`cat -n`, `grep -n`) — a citation is the one thing
   arithmetic over an unnumbered page gets wrong.
3. **`also:` names the other declarations in the same file.** The ranking often
   picks a neighbour of the declaration you asked for, so read the `also:` range
   that matches your question — still a range, never the file. It is the
   difference between a fifth and three fifths of answers being pointed at
   directly on a real checkout.
4. **`next:` is the move to make**, with the exact argument: `related` on the
   hit that scored. Use it to walk to callers, callees and siblings.
5. **Ranks are reading order, not probability.** `--explain` adds the retrieval
   rank and every multiplier, `--json` carries `results` and a `plan` of ranges
   per file, `--all` prints every hit's block at about five times the
   bytes. There is **no `--agent` flag** — the compact view is the default; the
   flag was retired and passing it costs a failed call and a retry.
6. **Open before searching again.** A grep is justified only by a literal you
   already hold; rewriting a hit into a grep throws away the ranking you paid
   for. If the chunks are wrong, requery with the words the results used.

## Command shape

The first argument is always a subcommand — `search`, `related`, `batch` (one
query per stdin line, loading the index once), `orient`, `index`, `clear` — so
a query that happens to be a command word is still searchable. `search`
reindexes a stale snapshot by itself.

```sh
os search "how are sessions persisted"
printf 'first query\nsecond query\n' | os batch
os related src/session.ts:120-160 -k 5
os --repo-dir ~/other/checkout search "retry logic"
```

`-k` caps output (10 files for `search`, 5 for `related`); text output keeps one
hit per file and ends with the `next:` command. `index` rebuilds the snapshot,
`clear` deletes it (safe — the next search rebuilds). A `session` hit can be a
tool call or a result as well as prose: `ToolResult: bash ...` carries the head
and tail, so an error's verdict is at the end. Session text can hold private
conversation — review before sharing.
