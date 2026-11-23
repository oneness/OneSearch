---
name: mental-model
description: Rewrite docs/mental-model.md from the project map after a module, contract or dependency change; keep the one-page ASCII map and verify every citation.
---

# Mental model skill

Use this when a change moves a module boundary, a public contract or a
dependency direction, or when `docs/mental-model.md` no longer matches the
code. The map is the source of truth for names and values; you own the prose.

## Steps

1. Run `./project-map/generate`. It writes `.oneloop/project-map.json`, a
   gitignored build artifact. Read it — do not hand-edit it.
2. Read the current `docs/mental-model.md`.
3. Rewrite **only** that file. Keep the three-part shape: one paragraph, one
   ASCII picture of the path, and `Where to start reading`. Each box names a
   contract; arrows show the direction. No tables, no layer headings, no
   separate boundaries section. Stay within 100 lines, and prefer ASCII over
   prose.
4. Cite the boxes and arrows with ids from the artifact:
   `<!-- module: search::index -->`,
   `<!-- edge: search::index>search::chunking -->`,
   `<!-- fact: search::ranking::RRF_K = 60 -->`. An asserted fact value is
   checked as text; omit `= value` when only the id matters. Every box and
   arrow must be cited, and no named fact or module may be left uncited.
5. Run `./project-map/generate --check`. Fix every error it reports, then show
   the diff. Touch no other document.

A citation proves the id exists in the map, not that the sentence beside it is
true. If a claim has no map backing, drop it rather than inventing an id.
`docs/style-guide.md` and this skill are handwritten and out of scope.
