# Project Memory — design notes

> **This is a design direction, not an implementation commitment.** It is kept
> separate from `README.md`, `docs/code-search-plan.md` and
> `docs/measurement-log.md` so the retrieval docs stay about retrieval. When any
> of this ships, the *numbers* go in `docs/measurement-log.md` and the *current
> conclusions* in `README.md`, as with everything else here.
>
> It expands — and supersedes — the sketch that used to sit under "Future:
> source-grounded project memory" in `TODO.md`. `TODO.md` now carries only a
> pointer here (its Phase 5), so the two cannot drift.

OneSearch is the retrieval engine. This document is about the *policy* around it:
what gets written, what gets read into a context window, in what order, and what
gets forgotten. It is deliberately not about retrieval quality, which is already
measured.

---

## 1. The problem, stated once

> **Minimize the probability that the next action is taken without a needed
> piece of information, subject to a fixed context budget.**

That one sentence is the whole objective, and it is the test for any proposal
below: does it reduce that probability, or does it spend budget without reducing
it? A memory system that returns more text has not obviously done anything
useful.

The framing worth keeping from the article this grew out of (Cheikh seck, *The
Memory-Efficient AI Agent: Building a Context Engine in Go*, Towards Dev) is in
its first paragraph: memory "isn't just a database; it's a high-performance
orchestration layer that decides what the agent keeps, what it forgets, and what
it prioritizes." The article body is member-only and could not be read; only the
preview was available. Nothing below depends on its implementation, and we are
not copying it. The useful idea is the *title*: the deliverable is packed
context, not search results.

---

## 2. Mental model: memory as a hierarchy with an MMU

The context window is the only memory the model actually has. Everything else is
a machine it can query. So this is a paging problem, and the pieces already
mostly exist:

| level | what it is | lifetime | status |
|---|---|---|---|
| **L1** | the prompt: system, task state, pinned facts, the last N turns, faulted-in pages, scratchpad | one turn | hand-managed by the harness |
| **L2** | the warm in-process `SearchIndex` — one process, ~18 ms median query | the session | **built** |
| **L3** | the durable store: the binary snapshot, the session JSONL, files on disk | forever | **built** |

What is missing is not a level. It is the **MMU policy** that moves content
between L1 and L2: which pages fault in, in what order, under what budget, and
which get evicted.

### Agent-memory tiers, mapped

| tier | what it is | where it lives | verdict |
|---|---|---|---|
| **Working memory** | the current window: pinned + recent + faulted-in + scratch | L1 | harness's job, not search's |
| **Short-term / live episodic** | this session's turns and intermediate results | the session JSONL (already indexed) | **solved** |
| **Long-term episodic** | what happened in *past* sessions | `session` chunks | **solved** — searching sessions *is* remembering |
| **Long-term semantic** | distilled facts, decisions, preferences — updatable, binding | does not exist yet | **the work** |

The load-bearing claim: **long-term episodic memory is already done.** Searching
`.oneloop/sessions/*.jsonl` through OneSearch answers "have we dealt with this
before" today. What is missing is *semantic* memory — and that is not a search
problem. It is a record problem that sits on top of search.

---

## 3. What search can and cannot do

Search answers one question: *given a cue, find relevant text in a corpus that
was already written and will not change.* That is genuinely most of episodic
recall. It cannot do the rest:

| need | why ranked text cannot satisfy it |
|---|---|
| **"which one is current"** | fusion returns the old and new statement side by side; nothing says one supersedes the other |
| **what to write at all** | search is agnostic to its corpus; memory quality is dominated by the *write* policy |
| **consolidation** | 500 turns → "the user prefers X" is a lossy, model-driven abstraction, not a lookup |
| **budgeting** | the window is fixed size; which *k* hits go in, in what order, compressed how, is a knapsack, not a ranking |
| **freshness** | "stale because the file it cited changed" is a dependency link, not a similarity |
| **forgetting** | TTL, decay, eviction, privacy-deletion propagation |

Everything in section 5 is one of these six rows. Everything already in
`src/search/` is the left-hand side, and is not to be rewritten.

### What the existing engine already provides

- Hybrid BM25 + 256-dim cosine over code and sessions, one index, one process.
- `--explain` prints every multiplier behind a score — a **debuggable** memory,
  which is rare and is the thing that keeps this honest.
- `find-related` — genuine near-duplicate detection: embed a record, get its
  neighbours. This is the dedup primitive.
- The snapshot's per-file **size + mtime manifest** (`index/persist.rs`) — the
  hook for "the file this memory cites has changed".
- `ranking::boosting::exact_symbol_query` — a ready-made test for "does the
  symbol this memory names still exist".

### The two real gaps

1. **No per-record metadata.** `types::Chunk` is content + path + lines +
   language. Memory needs time, scope, status, kind, provenance.
2. **No write path or identity.** The snapshot is *derived* and rebuilt whole;
   memory needs append / update / supersede / delete against stable identity.

---

## 4. Decisions

Recorded so a later reader can see what was settled and why, rather than
re-litigate it.

| # | decision | reason |
|---|---|---|
| **D1** | **Start with an explicit command, not an automatic trigger.** Memory is written by hand — a `memory` CLI subcommand first, a `/memory` command if OneLoop integration lands. Automatic / asynchronous writing (task completion, context overflow, idle) is **deferred and uncommitted**. | The fastest way to learn whether memory helps is to write a few by hand and watch. An automatic trigger needs a definition of "task" that does not exist yet, and automating an unmeasured workflow automates an unknown. |
| **D2** | **A memory is always a hint, never authoritative.** Every memory carries citations and must be re-checked against source. | Makes every hard sub-problem — staleness, contradiction, subtle wrongness — degrade into "go re-check", for which the machinery already exists. Never let a memory be cited *as* proof. |
| **D3** | **Memory is a separate pool, never ranked alongside code.** | A memory competing with the code it summarises is exactly the failure we are trying to avoid. A memory must be able to *cite* code, not displace it. |
| **D4** | **Evaluation reuses the existing culture**: the `tests/baseline*.json` judgment format, the builders in `scripts/`, and `docs/measurement-log.md` as the evidence trail. | Otherwise the harness is a second measurement system with its own blind spots. |
| **D5** | **One index.** No second store, no second query path, no graph database. | The value of OneSearch *is* one process and a warm index. A memory system that adds a second store throws that away and buys nothing. |

---

## 5. The design

### 5.1 A third source kind

`SourceType` gains `Memory`; records are files on disk with front-matter,
indexed by the *existing* pipeline exactly as `code` and `session` are. Because
they are files, they are diffable, reviewable in git, and need no new
persistence code.

```
~/.oneloop/memory/<project>/*.md     # project scope (check-in-able)
~/.config/onesearch/memory/*.md      # user/global scope
```

```yaml
---
id: 2026-10-15-dev-shell
kind: fact | decision | preference | procedure | open_question | episode_summary
scope: project:onesearch | user | workspace
status: draft | approved | rejected | superseded | stale
key: project.onesearch.dev-shell    # optional normalised subject
confidence: 0.8
created_at: 2026-10-15T10:41:00Z
updated_at: 2026-10-15T10:41:00Z
supersedes: 2026-09-02-dev-shell
evidence:
  - src/search/index/mod.rs:120
  - session/2026-10-13.jsonl:44
---
The dev shell comes from flake.nix; `nix develop` is the supported entry point.
```

**One claim per record.** This is not a stylistic preference: an atomic record
is the unit that can be superseded, cited, and rejected. Long prose cannot.

What comes free: BM25 finds it, vectors find it, `find-related` dedups it, the
snapshot persists it, `--explain` explains it.

### 5.2 Addressing and binding — no graph

Retrieval does the heavy lifting. The optional `key` is used *only* to (1) detect
duplicates on write and (2) resolve which of two conflicting facts is current:
highest `updated_at` for a key wins; the others flip to `superseded` rather than
being deleted (so the history survives and a wrong supersession is reversible).

That is the missing "current value of X" semantics without a KV store and
without a knowledge graph.

### 5.3 Read path: a separate filter

`--filter` grows to `code | session | memory | all`, where **`all` stays
code+session** and memory is opt-in (D3). A scope/status predicate joins it:

```
--scope project:onesearch,user      # default: current project + user
--status approved                   # default for agent-facing reads
```

Drafts are visible to the *user*, never to the *agent* (see 5.8).

### 5.4 Score multipliers

`ScoreBreakdown` already multiplies `definition_boost × noise_penalty` into the
RRF fusion. Memory adds factors, all printed by `--explain`:

| multiplier | shape |
|---|---|
| `recency` | exponential decay on `updated_at`, **with a floor**, so an old-but-important decision survives |
| `status` | approved 1.0 · draft 0.7 · stale 0.4 (drafts rank in user-facing listings only, §5.3) |
| `scope` | exact-scope boost; cross-project penalty |

Caveat, in the spirit of this repo: multiplying several factors compounds, and
every weight here is an assertion until measured. These start as switches, get
swept on the eval harness (section 7), and are removed if they do not help —
the same treatment the four reranking boosts got.

### 5.5 The fault detector — the L1→L2 page fault

Not a search per turn. One embed of the current task / last user message,
ANN against the `memory` pool, and if the top hit clears a threshold, inject the
top few as a labelled block:

```
Possibly relevant memory (hints — verify against source):
  • dev shell comes from flake.nix … [project:onesearch, approved, 2026-10-15]
```

Cheap (one embed + one cosine), conservative (a miss is recoverable — the agent
can always call `search`), and only ever surfaces `approved` + in-scope records.

### 5.6 The packer — budgeted context, not top-k

Memory's output is not a ranked list, it is a block under a hard token budget.
Rules: approved over draft; **prefer stable short kinds (decision, preference)
over verbose ones (episode_summary)**; dedupe near-identical records via
`find-related`; keep a short citation on every line so the model can *expand*
through `search`/`find-related`; order pinned → task-relevant → recent. This is
the "context engine" layer: retrieval produces candidates, the packer produces
context.

### 5.7 Freshness — reuse the manifest you already have

For each `evidence` entry of the form `file:line`: if the file's mtime or size
has changed since `updated_at` (the snapshot manifest already records both),
flip a **`stale` / review-needed** flag. Additionally, any symbol named in the
record body that `exact_symbol_query` no longer resolves is a second staleness
signal.

**Flag, never auto-delete or auto-rewrite.** Whether a code change actually
invalidates a claim is not something a tool can decide; pretending otherwise is
worse than admitting ignorance. This is the stance the original sketch took, and
this document inherited it.

### 5.8 The write path — manual first

**The first version is a person typing it.** A `memory` subcommand writes a
record:

```sh
onesearch memory add --kind decision --scope project:onesearch \
  --key project.onesearch.dev-shell \
  --evidence src/search/index/mod.rs:120 \
  "The dev shell comes from flake.nix; nix develop is the entry point."
```

with `memory list`, `memory reject` and `memory supersede` alongside it. Writes
go straight to `approved` — the author *is* the reviewer, so there is no draft
state to manage yet. If OneLoop integration lands, the same thing appears as a
`/memory` command in the agent. **No model is involved, and nothing is
triggered automatically.** This is what M0 builds.

**Later, and not committed: automatic triggers.** Once hand-written memory has
been shown to help (M1's measurement), the write path can become asynchronous.
Which trigger fires is deliberately *undecided* — the candidates, to choose from
later:

| trigger | note |
|---|---|
| explicit command | what we start with; always available |
| task completion | the "after the task" shape; needs a task boundary OneLoop does not define yet, so it cannot be first |
| context-window overflow | a natural moment to spill: when L1 evicts, consolidate what is falling out |
| idle / session end | the "sleep" pass; cheapest to schedule |

Whatever fires, the output is the same five steps the manual path skips:

1. **Inputs**: session turns since the last watermark, artifacts touched, the
   diff, and the outcome.
2. **Extract** candidate claims — the one place a model call belongs, and it is
   offline.
3. **Dedupe / reconcile**: `search` + `find-related` against existing memory;
   same `key` → propose a *supersession*; near-duplicate → propose an *update*,
   not a new record.
4. **Classify** kind and scope; attach `evidence` pointers back to exact turns
   and file:line spans.
5. **Write as `draft`.** Never auto-approve. A draft is a proposal for the
   human, not a belief of the agent.

So drafts only ever exist on the automatic path. Manual writes are already
reviewed by definition.

---

## 6. Failure modes and their guards

| failure | guard |
|---|---|
| **Feedback loop** — a retrieved memory gets boosted, gets retrieved more | small boost weight; decay; never let memory self-evidence |
| **Context pollution** — memories crowd out the code | hard token budget; bias toward *fewer*; stable kinds first |
| **Silent wrongness** — a subtly-wrong distilled fact is trusted forever | D2 (always a hint) + drafts + citations + no-entailment discipline |
| **Privacy** — cross-project leakage; deletion propagation | scope predicate; `memory` never in `all`; deletion must propagate to derived/indexed copies |
| **Ranking contamination** — memory competing with code | D3: separate pool |
| **Stale authority** — an obsolete decision outranks a live one | 5.7 flag; recency multiplier with a floor |

A citation proves the source *says* it. It does not prove the source is right,
and it does not prove the memory entails it. Say so in the output.

---

## 7. Evaluation — the falsifiability clause

Today the plan is unfalsifiable, which is the objection to answer. Reuse
`tests/baseline*.json` + the `scripts/` judgment builders + the measurement-log
convention.

**Cross-session recall.** Tasks whose correct answer requires a fact introduced
in an *earlier* session, planted in checked-in fixtures (no private text, as the
`sessions` suite already does). Metrics: recall@k of the needed memory, tokens
injected, and end-task success with memory on vs off.

**Poison test.** Inject a wrong memory; does the system surface it as a hint
rather than a fact, and does re-checking against source correct it?

**Staleness test.** Change a file a memory cites; does the flag fire? Change a
symbol name; does the second signal fire?

Report all of it in `docs/measurement-log.md`. A memory feature with no numbers
in that file does not exist.

---

## 8. Milestones

| # | deliverable | model calls? |
|---|---|---|
| **M0** | record format; a `memory` command to author records by hand; indexed as a third source; `--filter memory`; scope/status predicate | no |
| **M1** | read path: fault detector + packer + citations; wired into OneLoop at session start; measured on ~10 real tasks (tokens vs success) | no |
| **M2** | freshness flags + supersession resolution | no |
| **M3** | asynchronous write path: an automatic trigger (candidates in §5.8) producing **drafts** | yes, offline |
| **M4** | review workflow: inspect / correct / reject / delete, with deletion propagation | no |

M1 is the first thing that can be judged: does automatic recall help a real task
more than it costs in tokens? M0 exists only to make M1 testable, and is
deliberately unautomated.

---

## 9. Deliberately not doing (yet)

- **A knowledge graph.** Retrieval + an optional `key` covers the needs listed.
- **LLM consolidation before manual memory works.** Automation of an unmeasured
  workflow is automation of an unknown.
- **An automatic write trigger.** Manual first (D1); the trigger is undecided on
  purpose, and the candidates are listed in §5.8 only so the choice is made
  deliberately later.
- **Auto-approving extracted memories.** Drafts only.
- **Auto-deleting on staleness.** Flag.
- **Temporal reasoning (valid-time vs recorded-time).** Start with a flag.
- **A second index, store, or query path.** D5.

---

## 10. Open questions

1. **What fires the automatic write path** — task boundary, context overflow,
   idle / session end, or none at all (manual forever). D1 defers this; nothing
   in M0–M2 depends on the answer.
2. **Scope granularity** — is `project:<name>` the right grain, or does it want
   workspace and repo separately?
3. **Record vs chunk granularity.** Records are atomic, but a long procedure may
   not fit one claim; does it become several records, or an exception kind?
4. **How much of the budget may memory take?** A number, not a feeling.
5. **Are drafts ever agent-visible?** Present position: no — drafts are the
   human's, and only approved records reach the agent.

---

## 11. References

- `TODO.md` — Phase 5; it points here. This document supersedes the older
  "source-grounded project memory" sketch that used to live there.
- `docs/measurement-log.md` — where the numbers will go.
- `docs/code-search-plan.md` — the analogous plan for retrieval; note its
  status banner and how the implementation diverged. Expect the same here.
- Graphicle-AI/graphicle, inspected earlier: `crates/graphicle/STRUCTURED_MEMORY.md`,
  `crates/graphicle/TEMPORAL_HISTORY.md`,
  `crates/graphicle-memory/src/{ingest,retrieval,recall,packing,lifecycle,temporal,cache}.rs`.
  Ideas to evaluate, not copy: reviewed source-backed notes, explicit
  time/revision semantics, eligibility checks before ranking, code-linked
  freshness. Its own docs caveat that structured metadata is caller-supplied and
  that citations are not entailment — the same line this document takes in D2.
- Cheikh seck, *The Memory-Efficient AI Agent: Building a Context Engine in Go*,
  Towards Dev — member-only; only the preview was read. Contributed the framing
  of memory as an orchestration layer over keep/forget/prioritize.
