# project-map

A deterministic map of OneSearch's modules and contracts, and the checker behind
[`docs/mental-model.md`](../docs/mental-model.md). The driver (`main.rs`) owns the
graph, the output format and the citation check. It links the `onesearch`
library, so every fact it records is the constant the code runs — never a regex
over the source.

## Commands

```sh
./project-map/generate                  # write .oneloop/project-map.json
./project-map/generate --stdout         # the same bytes, to stdout
./project-map/generate --check          # validate citations in docs/mental-model.md
./project-map/generate --check --doc path/to/doc.md
./project-map/generate --out path.json  # write the artifact somewhere else
```

`--check` rebuilds the map in memory, writes nothing, and exits 1 when a citation
does not resolve. It also prints *uncited mentions* — modules and facts the prose
names without a marker — as information; those do not fail the check.

## Citation markers

Markers are invisible HTML comments. Three kinds resolve against the map:

```html
<!-- module: search::index::bm25 -->                   <!-- an existing module id -->
<!-- edge: search::index>search::chunking -->          <!-- an existing dependency edge -->
<!-- fact: search::ranking::RRF_K -->                  <!-- an existing fact id -->
<!-- fact: search::ranking::RRF_K = 60 -->             <!-- also asserts its value -->
```

A fact citation may omit the value. When present, the checker compares it with
the map's `value` as text. An unknown kind, an unknown id or a value mismatch is
an error, reported with the document's line number.

## The artifact

`.oneloop/project-map.json` is a build artifact: gitignored, not committed, and
byte-identical across runs. It holds:

- `modules` — id (`search::index::codec`), repo-relative path, the module's
  first `//!` line as its purpose, and line count.
- `edges` — `declares` (the module tree) and `uses` (resolved `crate::` /
  `super::` imports), each with the statements that produced it.
- `facts` — named constants read from the library, and `ONESEARCH_*` /
  `ONELOOP_*` environment variables found in the source, with `file:line`.

Identity never depends on a line number, and every list is sorted.

## Defaults

There is no configuration file. The tool scans `src`, treats `src/main.rs` as
the entry point, writes `.oneloop/project-map.json`, and checks
`docs/mental-model.md`. Those paths are built in; the facts and the graph come
from the code.

## Workflow

The page is short and hand-written: one paragraph, one ASCII picture of the path,
and `Where to start reading`. When a change moves a module, a public contract or
a dependency direction:

1. Run `./project-map/generate` and read the artifact for ids.
2. Rewrite the page from the artifact, citing the modules, edges and facts it
   names with the markers above.
3. Run `./project-map/generate --check` and fix every error before finishing.

`tests/ranking_invariants.rs` gates what a static map cannot see: the score multipliers
and the grammar list. There is no CI hook.
