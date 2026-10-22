# Measurement log

The chronological record of how the quality numbers were reached: what was
tried, what it measured, and what was reverted. The current conclusions live in
`README.md`; this file is the evidence trail. Repositories are referred to as
**monorepo A** (a private TypeScript monorepo, ~7.5k files) and **monorepo B**
(a second private TypeScript monorepo, ~3.7k source files).

## Baseline and Semble comparison

`tests/baseline-rust.json` contains 20 manually located **code** targets (15 symbols,
5 natural-language questions). A hit counts only when the returned chunk
contains the target line, not merely when its file name matches. Run both
systems on the **same** OneLoop checkout:

```sh
cargo test --test baseline code -- --nocapture
```

At the initial baseline, OneSearch scored 16/20 top-1 and 17/20 top-5;
Semble scored 16/20 top-1 and 17/20 top-5 on this set. Symbol queries were
15/15 top-1 in both systems. This is a small, single-checkout baseline, **not**
a general parity claim. Semble is compared on code only (no JSONL sessions).

## Broader evaluation (frozen judgments)

The baseline harness accepts several suites, named after the corpus they judge
rather than the checkout they were authored on. `baseline-swift-js.json` holds
the Swift + JavaScript code targets; `baseline-sessions.json` holds eight
specific **user-message** records in synthetic checked-in fixtures (no private
conversation text or external logs are required).
Targets are exact file + original line, and session judgments also check role.
The validation test checks each fixture line contains its identifying fragment.


The bounded parity workflow used for development is documented in the section
near the end of this log. Earlier exploratory 300-query runs and parameter sweeps below are historical measurements; they used an older standalone builder and larger samples. Do not use those workflows as the current routine command.

```sh
cargo test --test baseline code -- --nocapture
cargo test --test baseline sessions -- --nocapture
cargo build
python3 scripts/benchmark.py ~/repos/OneLoop --runs 10
python3 scripts/benchmark.py $REPO --runs 10
```

### One answer-span rule for every suite

A judged line is almost never the whole answer. `search::answer` resolves each
judgment to the enclosing definition **plus the documentation comment attached
to it** (`innermost`, and `bare` for the declaration alone). Measured with that
rule, a system that returns the documented declaration, documentation included,
is credited — which matters, because the query is often that documentation.
Both the Rust suites and the bounded parity script use answer-span matching: a result including the documented declaration and its comment can count as a hit.

| Code suite | OneSearch primary t1/t5 | OneSearch acceptable | Semble primary | Semble acceptable |
|---|---:|---:|---:|---:|
| OneLoop (20) | 16/20 · 18/20 | 19/20 · 20/20 | 16/20 · 17/20 | 18/20 · 20/20 |
| app repo (20) | 16/20 · 18/20 | 17/20 · 19/20 | 13/20 · 14/20 | 14/20 · 16/20 |
| OneScribe (15) | 11/15 · 13/15 | 12/15 · 15/15 | 10/15 · 10/15 | 11/15 · 14/15 |

Symbol declarations rank first in every symbol case in all three suites (40/40).
OneLoop sessions: 7/8 top-1, 8/8 top-5 (not comparable with Semble). "Acceptable"
includes the reviewed alternative locations recorded for NL queries; the
primary column keeps the original target so a broader judgment cannot hide a
regression. These are small, repository-specific suites — the neutral,
mechanically built benchmark above is the stronger evidence.

**Candidate depth is a property of the query class, not of the requested
`top_k`**, so `top_k=1` and `top_k=10` rank answers the same way. Exact
identifiers use a shallower pool (25) than natural language (50); a deeper pool
promotes unrelated declarations over the target. `ONESEARCH_MIN_CANDIDATES`
overrides the NL value.

On this machine, a 10-run **release** CLI benchmark (milliseconds; disposable
isolated cache; `scripts/benchmark.py`) measured:

| Repository | files / chunks | cold index | warm index median/p95 | warm search median/p95 |
|---|---:|---:|---:|---:|
| OneLoop | 200 / 10,193 | 806 | 94.5 / 124.0 | 167.1 / 174.4 |
| pydantic | 793 / 16,571 | 2240 | 203.3 / 207.6 | 295.3 / 304.9 |

Times include process startup; warm search reloads the model per process.
"warm index" is the per-run staleness check — the walk plus one `stat` per
tracked path — which is the floor every invocation pays before any query work.
These are local, non-isolated measurements, not steady-state in-process latency.

> **Superseded: the first version of this table was a debug build**, reporting
> OneLoop at 1993 ms cold, 159 ms warm index and 761 ms warm search. A
> `target/debug` binary is ~4.6x slower here, because the embedding arithmetic
> and the snapshot codec are unoptimised in a debug profile, and it returns
> byte-identical results — which is what let the mistake survive in a document
> about measurement. Both benchmark scripts now default to `target/release` and
> refuse a debug path unless `--allow-debug` is passed. The `app repo` row was
> measured the same debug way and needs re-running before it is quoted.

Steady-state in-process latency (`scripts/benchmark_batch.py`, 200 queries
through one `batch` process, k=5; the first query pays model load):

| Repository | natural language median/p95 | identifier median/p95 | first query |
|---|---:|---:|---:|
| OneLoop | 5.10 / 5.21 | 5.95 / 6.01 | 68 |
| pydantic | 7.53 / 8.05 | 27.05 / 28.13 | 71–93 |

The two query classes are close on a small corpus and diverge by 3.6x on a
larger one: the identifier path costs 6.0 ms at 10.2k chunks and 27.1 ms at
16.5k. That is not proportional to chunk count, so the exact-symbol scan — not
the vector scan — is the first place to look when query latency is attacked.

## BM25 tuning

`scripts/sweep_bm25.sh` runs configurations against the neutral benchmark and
prints one summary line each (about twenty seconds per configuration once the
Semble answers are cached):

```sh
cargo build --release
scripts/sweep_bm25.sh "emph3|ONESEARCH_PLAIN_EMPHASIS=3" "b0.9|ONESEARCH_BM25_B=0.9"
```

Swept on the 129 judgments of monorepo A (retrieved@10 / top-1 / top-5 / MRR):

| configuration | retrieved | top-1 | top-5 | MRR |
|---|---:|---:|---:|---:|
| `k1=2.0` | 112 | 55 | 106 | 0.676 |
| `k1=3.0` | 111 | 53 | 105 | 0.665 |
| `b=0.5` | 113 | 54 | 107 | 0.671 |
| emphasis 1 | 115 | 53 | 106 | 0.651 |
| previous defaults (emphasis 2, b 0.75) | 112 | 54 | 107 | 0.679 |
| emphasis 4 | 114 | 59 | 109 | 0.695 |
| emphasis 5 | 113 | 56 | 109 | 0.688 |
| emphasis 3 | 113 | 59 | 107 | 0.699 |
| emphasis 3 + b 0.9 | 113 | 60 | 107 | 0.703 |
| + query tf, metadata penalty | 112 | 62 | 110 | 0.720 |
| **current defaults** (+ blend 0.4, strict symbol test) | **116** | 62 | **110** | 0.702 |

Four defaults differ from where this started: a plain identifier is counted
three times instead of two, `b` is 0.9 instead of 0.75, and — after
re-measuring the whole switch matrix under the new BM25 values — query term
frequency and the launch/config metadata penalty are **on**. Earlier both had
been rejected; with different BM25 constants they help (query tf +0.008 MRR and
two extra top-5 answers; the metadata penalty +3 top-1 and +0.013 MRR alone),
and together they cost nothing on the hand-built suites. `k1` is unchanged at
1.2; 1.5, 2.0 and 3.0 were all worse.

The blend between semantic and lexical retrieval was swept too: 1.0 ->
103/41/90/0.587, 0.7 -> 106/57/101/0.696, 0.5 -> 112/61/108/0.711,
**0.4 -> 116/62/110/0.702**, 0.3 -> 117/63/110/0.707, 0.0 -> 123/56/113/0.666.
0.4 was chosen because it also helped the more paraphrase-like hand-built
suites; 0.3 retrieves the most but loses too much top-1.

The symbol-query test was also wrong: it marked any query containing an
acronym as an identifier lookup, so "how are groq HTTP requests executed" was
blended as one. It is now anchored — the *whole* query must be an identifier —
which restored a OneScribe answer.

Semble on the same judgments: 116 retrieved / 56 top-1 / 98 top-5 / 0.655, so
coverage is level and the ranked results lead.

The honest caveats: on the 55 hand-built judgments the emphasis and `b` change
costs two acceptable top-1 answers (the app repo and OneScribe, one each), and
differences of one or two queries are noise at this size. The direction is at
least interpretable — code search rewards whole-identifier matches — but treat
these as tuned constants on a small corpus, not as a validated optimum. The
lesson worth keeping: an old "this didn't help" verdict is only valid for the
configuration it was measured in.

## Held-out repository check

The tuned constants were all selected on monorepo A's judgments, so they were
re-measured on a repository they had never seen: `monorepo B`, a second
TypeScript monorepo (3,741 source files, 93k chunks, 259 judgments from its own
doc comments, built the same mechanical way).

```sh
cargo build --release --example enclosing
python3 scripts/build_docstring_eval.py $REPO_B --limit 300 -o /tmp/eval-b.json
ONELOOP_SEARCH_CACHE_DIR=/tmp/bench-cache-b ./target/release/onesearch --repo-dir $REPO_B index
EVAL=/tmp/eval-b.json REPO=$REPO_B \
  scripts/sweep_bm25.sh "pre|<pre-tuning flags>" "current|"   # --ours-only via eval_parity
```

| monorepo B (259) | retrieved@10 | top-1 | top-5 | MRR |
|---|---:|---:|---:|---:|
| pre-tuning configuration | 214 | 116 | 193 | 0.695 |
| current defaults | **219** | **123** | **205** | **0.717** |

53 judgments changed rank: **45 better, 8 worse**. The tuning therefore
transfers to a second repository rather than describing monorepo A, which is
what this check was for.

Checked one knob at a time, the picture is less flattering and worth stating:
emphasis 3 alone is +3 top-1 and alpha 0.4 alone is +8 top-5 on monorepo B, while
`b=0.9` alone and query-tf plus metadata-penalty alone are each **slightly
negative** (−3 top-1) there and only help in combination. At 259 queries a
three-answer difference is noise, so the defensible claim is that the set is
better, not that every member is individually justified. Both repositories
improve, which is the property that matters.

Limits: monorepo B shares monorepo A's language and organisation, and both
query sets are literal doc text. This rules out *repo-specific* overfitting,
not language or paraphrase overfitting.

## Reranking ablation: the boosts hurt

The diagnostic showed 13 candidate answers that never reached the final top ten,
and the blamed mechanisms were the reranking boosts. Ablating them (monorepo A,
129 judgments; `retrieved / top-1 / top-5 / MRR`):

| configuration | retrieved | top-1 | top-5 | MRR |
|---|---:|---:|---:|---:|
| all boosts on | 116 | 62 | 110 | 0.702 |
| − file-stem | 117 | 65 | 110 | 0.718 |
| − file-stem, − embedded-symbol | 117 | 65 | 110 | 0.716 |
| − file-stem, − signature | 116 | 65 | 110 | 0.722 |
| − file-stem, − **file coherence** | 118 | 81 | 110 | 0.795 |
| − all four | 118 | **86** | 110 | **0.816** |

**File coherence was the main culprit** (an additive term worth 40–60% of a
rank-1 fusion contribution, awarded to whichever chunk looks best in a
multi-hit file), with the multiplicative file-stem, embedded-symbol and
signature boosts adding the rest. monorepo B agreed, more strongly:
top-1 123 -> **157**, MRR 0.717 -> **0.799**. All four are now off by default
and remain switchable.

The cost is on the hand-built suites, and it is worth being blunt about:
acceptable top-1 falls from 19/17/12 to 17/16/11. Those 55 judgments were
authored with file names in mind ("where is flashcard progress updated"), so
they reward exactly the boost the mechanical benchmark refutes. Two independent
repositories outvoted my own query set here; the flags let either view be
re-measured.

After this change: monorepo A 118/86/110/0.816 and monorepo B 224/157/209/0.799,
against Semble on monorepo A 116/56/98/0.655.

## Semantic frontier: what the chunk-size sweep actually showed

The remaining weak spot was semantic retrieval: 29 of 129 monorepo A answers sat
outside the semantic top ten while 28 of those were *lexical* rank 1-10. Two
levers were tried.

**Attaching a declaration's doc comment to its chunk** (so the comment is not
stranded at the tail of the previous chunk): measured inert — identical chunk
spans and identical semantic ranks for the judged answers — and slightly
negative on the fused ranking, so it was reverted.

**Smaller chunks.** Chunk size became a measurement knob
(`ONESEARCH_CHUNK_CHARS`, part of the cache identity), and it looked like the
biggest win of the whole effort:

| chunk | retrieved@10 | top-1 | top-5 | MRR | chunks (monorepo A) |
|---|---:|---:|---:|---:|---:|
| 1000 | 117 | 82 | 109 | 0.808 | 127k |
| 750 | 118 | 86 | 110 | 0.816 | 168k |
| 550 | 117 | 86 | 112 | 0.823 | 229k |
| 400 | 125 | 91 | 124 | 0.833 | 317k |
| 350 | 125 | 95 | 123 | 0.849 | 363k |
| 250 | 125 | **103** | 123 | **0.890** | 515k |

monorepo B agreed (750: 157 top-1; 250: 185). Then I checked the instrument,
because the hit rule credits any result that *overlaps* the answer span, and a
smaller chunk is likelier to overlap something. Scoring instead a hit only when
the result contains the **judged declaration line** reverses the conclusion:

| chunk | strict retrieved@10 | strict top-1 | strict top-5 | strict MRR |
|---|---:|---:|---:|---:|
| 400 | 59 | 24 | 48 | 0.584 |
| 550 | 73 | 37 | 61 | 0.642 |
| **750** | **76** | **39** | **64** | **0.658** |
| 350 | 56 | 22 | 47 | 0.566 |
| 250 | 40 | 21 | 36 | 0.697 |

Under the stricter rule larger chunks win, because a 250-character chunk often
holds only the doc comment or only the body: it "overlaps the answer" without
containing the declaration a reader asked for. The chunk-size gain was mostly
**metric sensitivity**, so the size stays at 750 and `--strict` is available in
`eval_parity.py` for anyone repeating the experiment.

The boosts result is *not* affected: with or without them, at 750, the stricter
rule agrees with the lenient one (boosts off: 76/39/64/0.658 strict and
118/86/110/0.816 lenient; boosts on: 74/29/64/0.573 and 116/62/110/0.702).

Two real defects did fall out of this investigation, both now fixed and tested:
the definition boost compared identifiers case-insensitively, so a test helper
named `tool_result` counted as a definition of the type `ToolResult`; and when
several modules declare the same name it now prefers the exported declaration
(3.0) over a private twin (2.0). Symbol cases pass 40/40 again at every size
tested.

## Definition ranking fix

For single-identifier queries, definitions missed by the top candidate cutoff
are admitted explicitly (with a separately explained `exact_definition` score
component). Multi-word natural-language queries do not use this fallback.
`top_k=1` and `top_k=5` now use at least 25 candidates so requesting fewer
results does not silently discard definitions. Across the frozen suites,
The app repo improved from 13/20 to **15/20 top-1** and from 14/20 to **16/20
top-5**, with 15/15 symbol definitions top-1. OneLoop code remains 16/20 and
17/20; OneLoop sessions remain 7/8 and 8/8. The explicit symbol regression
test in `tests/baseline.rs` now requires all 15 definitions to rank first in
each code suite. Natural-language ranking still needs work.

## Natural-language diagnosis and first ablations

The opt-in diagnostic distinguishes an *indexed* judgment from whether it was
in semantic or lexical top-25/top-100 before fusion. Run:

```sh
cargo test --test baseline code::diagnose_natural_language -- --nocapture
```

All ten judged code targets were indexed and reached the union of the top-100
retrieval lists. Only 7/10 reached the union of top-25: OneLoop's session-load
and system-prompt targets, and the app repo target for a count question was missing.
Others were present but ranked too low. The diagnostics show independent
semantic/lexical ranks, not just a fused result. This is still *single-line*
judging: for example, `Session::open_or_create` calls `load_messages`, so a
result at `open_or_create` may answer “how are sessions loaded?” even if it
misses the line we chose for `load_messages`.

First measured changes: BM25 now includes the code file stem twice and immediate
parent directory; NL file-stem/parent boosts recognize word variants, and
CamelCase identifiers embedded in questions boost matching definitions only.
Use `ONESEARCH_PATH_TERMS=0` to ablate path-term indexing; neither session
text nor embeddings are modified. Comparing path terms on/off on the two code
suites changed no top-1/top-5 judgments; the NL path rerank alone improved
OneLoop top-5 from 17/20 to **18/20**, while the app repo stayed 15/20 top-1 and
16/20 top-5. Session judgments stayed 7/8 and 8/8. We have not made any
query-specific synonym rules or claimed general NL parity.

## Multiple valid natural-language answers

The two code suites now record *explicit, line-level* alternative answer
locations for their NL queries. Each alternative has a path, line, source-line
anchor, and a short rationale; validation fails if an anchor moves. Symbol
and session judgments remain exact-line, and the original primary targets are
unchanged. Both primary and "acceptable" (primary **or** an alternative)
metrics are reported, so the broader judgment cannot hide a primary-target
regression. Semble's comparison script uses the same code judgments.

| Suite | OneSearch primary top-1/top-5 | OneSearch acceptable | Semble primary | Semble acceptable |
|---|---:|---:|---:|---:|
| OneLoop code (20) | 16/20 · 18/20 | **18/20 · 20/20** | 16/20 · 17/20 | **18/20 · 20/20** |
| app repo code (20) | 15/20 · 16/20 | **16/20 · 18/20** | 12/20 · 13/20 | **13/20 · 16/20** |

For NL targets specifically, the first acceptable result is top-1 in 3/5
OneLoop queries and 1/5 app-repo queries; top-5 is 5/5 and 3/5 respectively.
All ten primary targets were indexed; all ten queries now have *some*
acceptable answer in the top-25 semantic/lexical candidate union. Two
app-repo questions had no acceptable answer in the top five: their best
acceptable hits ranked 6 and 9 when requesting 100 results. Neither the evaluator nor the searcher has been
tuned to those two queries. A single accepted line can still be subjective;
review the `alternatives` entries in the JSON fixtures before drawing parity
conclusions.

## File-coherence ablation and third-repository check

With `--explain`, the missed app-repo result at
`content.rs:46-60` had semantic rank 2 but lexical rank 21; a desktop launcher
ranked first semantically and was further boosted by its filename, which
echoed the project name.
For a second question, a test assertion and UI references outranked the
implementation that answers it. That does not justify a domain-specific synonym
or a claim that the embedding model failed.

A small file-coherence bonus is now on by default for the best candidate in a
multi-hit code file (and displayed in `--explain`). Set
`ONESEARCH_FILE_COHERENCE=0` to ablate it. On frozen line-level judgments,
it improved acceptable top-1 on OneLoop from 18/20 to **19/20**, and acceptable
top-5 on the app repo from 18/20 to **19/20**. Symbol definitions and session
results did not change. The remaining app-repo count answer is still outside
top-5; we did **not** add a query-specific ranking rule.

Before changing more ranking weights, I also measured a third, previously
unused checkout, OneScribe `80e3953`, using
`tests/baseline-cross-platform.json` (10 symbol definitions, five NL primary
locations):

```sh
cargo test --test baseline code -- --nocapture
The VS Code measurement section records the Semble comparison command and query set.
```

OneSearch scored **10/15 top-1, 11/15 top-5**, Semble **10/15, 10/15**
on the original primary targets. Alternative code locations for all five NL
questions were subsequently reviewed; see the section below. Those primary
numbers alone are not comparable to the multi-answer figures above.

## OneScribe alternatives and noise-prior ablation

The third-suite OneScribe judgments now include reviewed, anchored
alternative code locations for all five NL questions: Linux and macOS
implementations and, where relevant, the call site versus implementation.
They are checked against the local checkout before scores are reported.
Primary scores remain **10/15 top-1, 11/15 top-5** for OneSearch and
**10/15, 10/15** for Semble. Acceptable scores are now **10/15 top-1,
14/15 top-5** for OneSearch and **11/15, 14/15** for Semble. This does not
resolve the weak NL top-1 results: it makes their interpretation fairer.

I separately ablated two generic NL noise penalties. A 0.5× penalty for
launcher/config metadata (`ONESEARCH_METADATA_PENALTY=1`) made **no**
judgment-level improvement across the three code suites. A 0.5× penalty for
chunks containing inline Rust tests improved OneScribe acceptable top-1 by
one but **lost** the app repo's only primary NL top-5 hit. Neither is enabled by
default; avoid baking either in based on these small suites. Existing path-based
noise penalties still apply. Query-agnostic changes should be checked against
all four suites and their primary **and** acceptable scores before adoption.

## Signature-name reranking ablation

A small, generic NL boost (maximum 1.15×) now rewards query words found in
function/type declaration names, rather than incidental matches in the body.
It skips `#[test]`/`#[cfg(test)]` chunks and does not affect single-word symbol
queries or session messages. Disable it with `ONESEARCH_SIGNATURE_BOOST=0`.
Across the three code suites, it improved OneScribe's primary top-1 from
10/15 to **11/15** and acceptable top-1 from 10/15 to **12/15**, without
changing the OneLoop or app-repo totals. A larger boost (1.5×) helped a few
more individual queries but regressed app-repo acceptable top-5, so it was
rejected. No repository-specific synonyms have been added; the remaining NL
misses need broader evidence and better chunk retrieval, not more arbitrary
weight tuning.

## Chunk-level comparison with installed Semble

I inspected Semble 0.5.4's installed chunker and compared its returned
file/line spans on the NL misses. It recursively groups AST children up to
~750 characters; OneSearch currently groups top-level definitions and splits
oversized ones by line. The key judged functions were already indexed
as intact or separately identifiable chunks, and Semble itself placed one
app-repo target fifth and the other outside its top twenty — so those misses
were not evidence of a missing chunk or a broken embedding.

I prototyped Semble's recursive AST grouping on isolated cold indexes across
all four suites and reverted it: OneScribe acceptable top-5 improved
14/15→15/15, but OneLoop acceptable top-1 fell 19/20→17/20 and the app repo
acceptable top-5 fell 19/20→18/20. The existing chunker remains the measured
default.

The tokenizer emits an identifier whole *and* as its components, so a word with
no `_` and no case boundary contributes its identifier twice. That looks like a
defect and I tried removing it: it was a wash on the hand-built suites
(OneLoop acceptable top-1 19/20→20/20, app repo 17/20→16/20) but cost the
neutral benchmark MRR 0.679→0.651 and one top-1 answer, so the behaviour was
**restored and documented as deliberate emphasis** on whole-word matches. Any
change there must be re-tuned with BM25, not applied on its own.

Further quality work should compare the *specific* missed chunks and model
vectors or explore retrieval across more paraphrases, not port a different
chunker on faith.

## Vector-level model check

The optional diagnostic below runs the installed Semble Python Model2Vec and
our Rust Model2Vec on six *non-private* query/code strings using the same
`minishlab/potion-code-16M-v2` model. It requires the current Nix-installed
Semble wrapper and a Rust build, but is **not** part of the OneSearch runtime:

```sh
python3 scripts/compare_embeddings.py
```

On this installation (Semble 0.5.4, Python model2vec 0.8.1 and Rust model2vec-rs
0.3.0), both produced 256 dimensions; pairwise cosine was 0.99999993–0.99999997
and the largest absolute element difference per vector was < 0.00017. Thus a
large embedding-model discrepancy is unlikely to explain the current NL misses.
This checks six short inputs, not every tokenizer/model edge case or exact
retrieval ordering. The diagnostic obtains Python dependencies from the installed
Nix wrapper and fails explicitly if its format changes.

## Candidate-depth check

After confirming the model vectors nearly match Semble, I tested 25, 50 and
100 minimum candidates per retrieval list on the same frozen judgments.
Raising the **natural-language** minimum from 25 to 50 improved OneScribe
primary top-5 from 11/15→12/15 and acceptable top-5 from 14/15→15/15;
OneLoop, the app repo and sessions did not change. At 100 candidates an unrelated
app-repo symbol result outranked its definition, so exact-identifier queries
remain at the established minimum of 25. `ONESEARCH_MIN_CANDIDATES=25` ablates
the NL increase. Candidate depth affects reranking work and should be measured
on larger repositories before increasing it further.

### Deterministic parity sample

`scripts/eval_parity.py` builds and runs a bounded sample (default 75) from
tracked, documented declarations in the selected repository. It runs OneSearch
and Semble on the same query set. The path-sorted declaration list is sampled at
even intervals, so the selection is repeatable for a given checkout and limit.

```sh
cargo build --release --example enclosing
cargo build --release
ONELOOP_SEARCH_CACHE_DIR=/tmp/onesearch-eval-cache \
  python3 scripts/eval_parity.py $REPO --binary target/release/onesearch \
  --limit 75 --semble-cache /tmp/onesearch-semble.json \
  --report /tmp/onesearch-parity.json
```

The Semble cache is keyed by judgment identity (path, span, query). Use
`--ours-only` for a faster OneSearch-only iteration, or `--strict` to require
that results contain the declaration line rather than overlap the documented
answer span. Compare a code change by running the same script before and after
on the same checkout and reading the per-query report. The 75-query score is a
development signal, not a universal parity claim.
it. Semble is ~3 s per query because it starts a fresh process each time.

## Source files only for declaration boosts

Symbol lookup on the OneSwitch suite exposed a defect: a markdown planning
document that quoted `listTabs` inside a code fence was treated as *declaring*
it, so prose outranked the implementation. The definition boost now applies only
to source-file extensions — documentation and configuration no longer count as
declarations. OneSwitch symbol cases went 15/17 to **17/17**, and the other
suites were unchanged.

## Public-repository head-to-head (tauri)

The first measurement on a repository nobody involved here wrote: `tauri-apps/
tauri` at `9c94eef`, 300 judgments harvested from its Rustdoc and JSDoc.

| rule | system | retrieved@10 | top-1 | top-5 | MRR |
|---|---|---:|---:|---:|---:|
| span-overlap | OneSearch | 273 | 171 | 247 | 0.743 |
| span-overlap | Semble | 240 | 114 | 211 | 0.640 |
| declaration-line | OneSearch | 218 | 107 | 182 | 0.640 |
| declaration-line | Semble | 190 | 89 | 164 | 0.631 |

Two changes came out of preparing this set: the judgment builder now skips
licence headers and generated-file banners (they produced meaningless queries
such as a copyright block above a script's first declaration), and it
understands JavaScript and Swift as well as TypeScript, Rust and Python.

## VS Code bounded parity comparison (current workflow)

After replacing the old multi-script evaluation path with a bounded deterministic
sample, I ran the current script on a fresh shallow VS Code clone. The sample is
up to 75 tracked documented declarations, selected evenly from the path-sorted
candidate list. On this run it produced 75 judgments (3 whose doc query contains
the answer name). Scoring uses span overlap, so returning the declaration with
its attached doc comment counts.

| system | retrieved@10 | top-1 | top-5 | MRR |
|---|---:|---:|---:|---:|
| OneSearch | 71/75 | 43/75 | 67/75 | 0.749 |
| Semble | 58/75 | 32/75 | 52/75 | 0.708 |

By subset: for the 3 name-bearing questions, OneSearch was 3/3 retrieved and
1 top-1 (MRR 0.611); Semble 3/3 retrieved, 0 top-1 (MRR 0.417). For the 72
without the answer name, OneSearch was 68/72 retrieved, 42 top-1, 64 top-5
(MRR 0.756); Semble was 55/72, 32 top-1, 49 top-5 (MRR 0.724). The named
subset is too small for a stable conclusion. Total wall time was 13.4 seconds
for OneSearch and 1084.6 seconds for Semble's 75 one-shot CLI calls.

Reproduction command (from the OneSearch repository; requires `semble` on PATH):

```sh
cargo build --release --example enclosing
cargo build --release
ONELOOP_SEARCH_CACHE_DIR=/tmp/onesearch-eval-cache \
  python3 scripts/eval_parity.py ~/repos/vscode \
    --binary target/release/onesearch --limit 75 \
    --semble-cache /tmp/onesearch-vscode-75-cache.json \
    --report /tmp/onesearch-vscode-75-report.json
```

This is better evidence than the earlier OneSearch-only run because both engines
answered the same judgments, but it remains a small sample from one repository
and one doc-comment query style. It supports “OneSearch did better on this
sample,” not a general superiority claim. The checkout was a fresh shallow clone;
it is not the historical `18ab3d9c` revision used in earlier measurements.



Historical results on an older VS Code checkout
351,150 chunks, 300 judgments from its own JSDoc. Indexing took 58 s in release
and the snapshot is ~500 MB.

| judgments | rule | OneSearch | Semble |
|---|---|---|---|
| 75 | span-overlap | 73 retrieved, 43 top-1, 65 top-5, MRR 0.720 | 60, 26, 48, 0.602 |
| 75 | declaration-line | 53, 26, 47, 0.667 | 47, 23, 41, 0.658 |
| 300 | span-overlap | 289, 179, 264, 0.747 | not run (see below) |
| 300 | declaration-line | 235, 125, 206, 0.686 | not run |

The full Semble pass was abandoned rather than left running: on this repository
Semble takes ~13 s per query through its CLI, so 300 judgments would have taken
an hour. The 75-judgment subsample (every fourth judgment) is reported instead,
and is explicit about being a subsample. Latency on the same repository:
OneSearch ~5.5 s startup then 105 ms median per warm query, ~5.3 s for a
one-shot invocation, against Semble's ~13 s per invocation.

## Removal after measurement

The four boosts above and the additive path boost were deleted from the source
rather than left disabled: they were off by default, measurable only through
ablation switches, and measurement on two repositories plus a public one had
already rejected them. The ablation switches went with them, so the numbers
above are the only record — reproducing an ablation now means re-adding the
mechanism. `--explain` no longer prints those multipliers, and the score is
`(semantic_rrf + lexical_rrf + exact_definition_rrf) × definition × noise`.

Deleting them changed no measured number: the four hand-built suites and the VS
Code run report exactly what they reported before (289/300 retrieved, 179 top-1,
MRR 0.747 lenient; 235/125/0.686 strict).

## The approximate index was removed

An `arroy` (Annoy-style trees over LMDB) index was implemented behind
`ONESEARCH_ANN`, with a `VectorIndex`/`ArroyIndex` pair and a recall harness
(`tests/ann_recall.rs`). On one checkout its candidate recall@25 against exact
cosine was 500/500 — identical answers — while being *slower* than the linear
scan at every size tried, because LMDB lookups cost more than scanning a few
hundred thousand contiguous rows. It was therefore deleted rather than kept
behind a flag: the code, its test, its three dependencies (`arroy`, `heed`,
`rand`) and the switch.

Removing it changed no measured number: the four hand-built suites and the VS
Code run are byte-identical (289/300 retrieved, 179 top-1, MRR 0.747 lenient;
235/125/206 at 0.686 strict).

If a corpus ever makes the linear scan too slow (105 ms per query at 351k
chunks), re-adding is: `arroy`, `heed`, `rand` in `Cargo.toml`; open an
`heed::Env` with a `Database<Cosine>`; `Writer::new(db, 0, 256)` /
`add_item` / `builder(&mut rng).build(&mut txn)` to build; `Reader::open` +
`nns(k).by_vector` to query; and map returned `ItemId`s to chunk indices. Measure
recall and latency against the scan before believing it is an improvement.

## Documentation was winning natural-language questions

A hand-run comparison of the same five questions against Semble on the OneLoop
checkout showed the aggregate numbers hiding something: Semble led on four of
them. Reading the results, the cause was not retrieval quality but *what kind of
file wins* — `README.md`, `docs/architecture.md` and `PRINCIPLES.md` were
landing first for questions like "where are sessions loaded" and "how does the
agent store conversation history". Documentation repeats a question's
vocabulary, so it wins on lexical score, while the reader wants the code being
described.

Extending the natural-language metadata penalty to documentation extensions
(`md`, `mdx`, `rst`, `adoc`, `txt`, `org`) fixed it. Before -> after:

| | before | after |
|---|---|---|
| VS Code 300, span-overlap | 289 / 179 top-1 / MRR 0.747 | **290 / 181 / 0.751** |
| VS Code 300, declaration-line | 235 / 125 / 0.686 | **236 / 126 / 0.688** |
| tauri 300, span-overlap | 273 / 171 / 0.747 | **274 / 172 / 0.747** |
| tauri 300, declaration-line | 218 / 107 / 0.640 | 220 / 107 / 0.638 |
| OneLoop suite, acceptable top-1 | 17/20 | **18/20** |
| OneSwitch suite, acceptable top-1 | 18/23 | **20/23** |
| OneSwitch primary top-1 | 18/23 | **19/23** |
| OneScribe primary top-5 | 11/15 | **12/15** |

The same question, after the change, now returns `src/agent/session.rs:29-53`
first — the implementation — exactly where Semble put it.

## related parity with Semble

`related` returns the chunks semantically similar to a seed location
(`path:line`). It ports Semble 0.6.1's `find_related`: embed the seed chunk's
text, cosine-compare it against the other chunks, drop the seed, and restrict to
the seed's language. It deliberately does not use BM25, RRF fusion or the code
rerankers — the caller already has a location and wants its neighbours, not a
fresh hybrid ranking.

The corpus is the checked-in fixture `tests/fixtures/find-related` (a tool trait
with two implementations, and a session module split across two files), with
judgments in `tests/find-related-fixtures.json`: each judgment is a seed plus the
files a reader would call related. Both engines run on the same seeds:

```sh
cargo build
python3 scripts/compare_find_related.py --semble-cache /tmp/find-related-semble.json
```

| seed | kind | OneSearch first-expected | Semble first-expected |
|---|---|---:|---:|
| `src/tools/mod.rs:9` | interface-implementations | 2 | 1 |
| `src/tools/bash.rs:6` | sibling-implementations | 1 | 1 |
| `src/tools/read_file.rs:6` | shared-behaviour | 1 | 1 |
| `src/session/mod.rs:14` | caller-and-callee | 1 | 1 |
| `src/session/io.rs:6` | caller-and-callee | 1 | 1 |

Both engines return **every expected neighbour within the top five** (5/5), and
the result-file sets are identical on 4/5 seeds (mean Jaccard 0.96). The one
difference is the trait seed: OneSearch chunks `src/tools/mod.rs` into the trait
and the registry separately, so it ranks the same-file registry chunk (a real
neighbour) first and the first *other-file* implementation second, while Semble
groups the file into a single chunk and cannot return the sibling at all. That is
the chunker difference already documented above, not a ranking regression — the
finer chunks are also why OneSearch leads on the doc-comment benchmark.

Limits: five seeds, one language, a synthetic corpus. It shows the port behaves
like the reference on a small fixture, not general parity.


## Cold and warm latency against installed Semble (pydantic)

The latency comparison above used Semble 0.5.4 on a VS Code checkout. This one
re-measures against **Semble 0.6.1** on a public repository both tools can index,
clearing the cache on both sides before every cold run. pydantic @ `e3b6f55`,
851 tracked paths, 24 cores, load average 0.7–0.8, runs executed one at a time
(an earlier attempt ran two benchmarks concurrently and inflated the in-process
median by 8x — measurements here are serial).

| | OneSearch (release) | Semble `--content code` | Semble `--content all` |
|---|---:|---:|---:|
| cold index only | 2.23 / 2.40 s | — | — |
| cold, first search (index + query) | **2.27 / 2.48 s** | 4.12 / 4.17 s | 5.08 / 4.95 s |
| warm one-shot CLI, median of 5 | **0.269 / 0.273 s** | 0.797 / 0.777 s | 0.843 / 0.857 s |
| in-process, warm | 7.5 ms NL · 27.1 ms identifier | no CLI analogue | no CLI analogue |
| on disk | 27 MB snapshot | 35 MB index + 46 MB grammars | — |

Two runs each; cold is n=2 and should be read as ±10%, warm is n=5 and tight.
OneSearch indexed 16,571 chunks over 793 files; Semble's file count on this
checkout could not be captured, because its progress bar does not render through
`script`. Its default corpus is code-only, so **`--content all` is the closer
comparison** and the one to quote: OneSearch is ~2.1x faster cold and ~3.1x
faster warm there, while indexing markdown and config Semble's default skips.

Quality parity on the query both were given
(`"Where is snake_case converted to camelCase?"`): all three configurations
return `pydantic/alias_generators.py:25`, the `to_camel` definition. This section
is a latency result only; no ranking claim is made from it.

Two things to keep attached to these numbers. The installed Semble is 0.6.1
while 0.7.0 is published, so pin the version with any figure quoted from here.
And OneSearch's in-process identifier cost (27.1 ms) is the slowest number in
this document that is not an index build — see the query-class table above.

## Where the time goes: phase instrumentation (P0)

`ONESEARCH_TIMING=1` now prints a phase line per phase, with call counts and an
average for the ones that run per file. Measured on pydantic @ `e3b6f55`
(793 files, 16,571 chunks, 26 MB snapshot), release build, load average <1,
one process per measurement.

**Cold index — wall 2.213 s, CPU 8.236 s** (the phase lines sum to the wall):

| phase | time | share | calls |
|---|---:|---:|---:|
| embed | 1.23 s | 56% | 793 (1.55 ms each) |
| chunk (tree-sitter) | 765 ms | 35% | 793 (0.96 ms each) |
| build in-memory index | 155 ms | 7% | lexical 151 ms + vector append 3 ms |
| write cache | 34 ms | 1.5% | 1 |
| read file | 5 ms | — | 850 |
| walk (`git ls-files`) | 2 ms | — | 2 |

**Warm one-shot `search` — 269 ms** (natural language; an identifier query
totals the same, with the declaration scan replacing nothing):

| phase | time | share |
|---|---:|---:|
| build in-memory index | 154 ms | 57% |
| — of which lexical add (re-tokenizing every chunk) | 146 ms | 54% |
| encode query (includes the one-time model load) | 65 ms | 24% |
| read cache | 20 ms | 7.5% |
| declaration scan (identifier queries only) | 22.6 ms | 8% |
| semantic scan | 4.3 ms | 1.6% |
| walk | 2.4 ms | — |
| lexical search | 0.2–0.5 ms | — |

**In-process, warm (the `batch` shape), per query:**

| phase | identifier | natural language |
|---|---:|---:|
| declaration scan | **22.5 ms** | not run |
| semantic scan | 4.4 ms | 4.2 ms |
| lexical search | 0.3 ms | 0.3 ms |
| encode query | 20–46 µs | 20–46 µs |

Three conclusions, in order of recoverable milliseconds:

1. **The lexical index is rebuilt on every process start** — 146 ms of a 269 ms
   one-shot, 54%. It is the same data every time. This is the largest single win
   on the interactive path.
2. **Cold indexing is 91% chunk-and-embed**, and both are per-file: 793 separate
   `encode` calls, and `chunk` constructs a `Parser` per file
   (`chunking/tree_sitter.rs:51`) and runs serially while the encoder is already
   parallel internally (8.2 s CPU against 2.2 s wall overall).
3. **The declaration scan is 83% of an in-process identifier query.** It walks
   every chunk and allocates a `Vec<&str>` per source line
   (`ranking/boosting.rs:45`), which is why the identifier class costs 4.5x more
   on pydantic than on OneLoop.

Nothing here is a ranking change: every phase above sits outside the score.

## Cold-index parallelism (P5)

Chunking was 35% of a cold index and entirely serial, while the encoder already
parallelizes internally (8.2 s CPU against 2.2 s wall). Two changes:
`chunking::Chunker` keeps one `tree_sitter::Parser` per worker instead of
constructing one per file, and reading plus chunking now run across every core
with `std::thread::scope`. Results are keyed by path and joined by index, so the
output cannot depend on which worker finished first. Embedding stays serial
afterwards: nesting a second thread pool inside a rayon-parallel encoder buys
nothing.

pydantic @ `e3b6f55`, release, cold cache each run:

| phase | before | after |
|---|---:|---:|
| read + chunk | 765 ms (serial) | **131 ms** (24 workers) |
| embed | 1.23 s | 1.25 s |
| build in-memory index | 155 ms | 154 ms |
| write cache | 34 ms | 34 ms |
| walk + read | 7 ms | 2 ms |
| **cold index wall** | **2.213 s** | **1.583 s** |

Three runs after: 1.591 / 1.582 / 1.583 s — **28% faster and stable**.

Identical results, checked rather than assumed: the eight-query `--json` output
hashes the same before and after (`76063a6bd…`), and the chunk count with its
reused/rebuilt/deleted summary is unchanged. Chunking one file is a pure function
of (content, path), so the only way this change could alter output is by joining
a result to the wrong file — which the hash covers.

OneLoop, the small-repo shape: 0.69–0.73 s cold, unchanged within noise, so
spawning workers costs nothing measurable at 200 files.

Two consequences. **Embedding is now 79% of a cold index** (1.25 s of 1.58 s), so
batching its 793 per-file `encode` calls is what is left of P5. And the progress
bar had to change with the speed: a bar counting files *read* would reach 100% in
130 ms and sit there for a second, so it is advanced across the embedding phase
instead, which is where the time now is.

## Persisting the lexical index (P1)

A warm start rebuilt BM25 by re-tokenizing all 16,571 chunks: 146 ms, 54% of a
one-shot query, producing the same index every time. The snapshot now carries it
as a flat section and the next start restores it.

Design points that are load-bearing:

- **The stored form is flat** (`bm25::Bm25Snapshot`): term text by id, one
  posting range per term, and the per-document lengths. Nesting the in-memory
  shape (`Vec<Vec<(u32, u32)>>` plus a `HashMap<String, u32>`) would have
  re-created the cost in allocations on the way back.
- **The ordering invariant is explicit.** Document `i` must be chunk `i`, so
  `SearchIndex::build_lexical` walks the same `BTreeMap` in the same order that
  the in-memory index will, and `add_flat_preserving_lexical` appends chunks
  without touching postings. `a_reused_snapshot_answers_the_same_as_a_fresh_build`
  is the test that would catch a misalignment.
- **A policy string, not the config hash.** `path_terms` and `plain_emphasis`
  change *which terms exist*, so a stored index built under other values cannot
  be reused; `k1` and `b` only affect scoring at query time and stay free to
  change. Folding the policy into the config hash instead would have thrown away
  every stored embedding for a tokenization toggle.
- **`FORMAT_VERSION` 1 → 2.** Old snapshots are rejected by the version check
  rather than misread.
- **Failure is rebuild, never error.** A snapshot that fails `restore`'s checks
  is re-tokenized from the chunks.

pydantic @ `e3b6f55`, release, `scripts/benchmark.py --runs 10`:

| metric | before P1 | after P1 |
|---|---:|---:|
| cold index | 1589 ms | 1589 ms |
| warm index floor (walk + snapshot + build) | 203.3 ms | **57.7 ms** |
| warm one-shot `search` | 295.3 ms | **158.8 ms** |
| in-process median (200 queries) | ~26 ms | 25.6 ms |
| snapshot on disk | 26.1 MB | 34 MB |

OneLoop, the small-repo shape: warm index floor 94.5 → **37.0 ms**, warm
one-shot 167.1 → **103.5 ms**, cold index 706 ms, in-process 5.87 ms unchanged.

So the lexical phase went from 146 ms to **7.1 ms** to restore, and the in-memory
build from 154 ms to 6.8 ms (it no longer tokenizes — the same work, now counted
once). The snapshot grew 8 MB and `read cache` went 20 → 34 ms, which the 140 ms
of removed tokenization pays for many times over. In-process latency is
untouched, as expected: it never paid the startup cost.

Result identity was checked, not assumed: the same eight queries hash to
`76063a6bd…` before P1, after P1, and on both the rebuild and restore paths.

## Driving the encoder from our own threads (P5.3)

Batching alone was not the answer, and measuring said so before any code
changed. `examples/embed_batch` embeds the pydantic corpus every way it can and
reports wall time plus the process CPU tick delta, so parallelism is visible:

| shape | wall | parallel |
|---|---:|---:|
| one call per file (the old path) | 1120–1156 ms | 6.2–6.4x |
| batches of 16 | 1144–1191 ms | 6.3x |
| batches of 64 | 1075–1089 ms | 7.2x |
| batches of 256 | 1049–1060 ms | 6.1x |
| one call for all 16,571 chunks | 1134–1174 ms | 5.2–5.4x |
| **8 threads, 64-chunk windows** | **392 ms** | 17.8x |
| **16 threads, 64-chunk windows** | **354 ms** | 20.2x |
| 8 threads, per file | 434 ms | 16.7–17.0x |
| 16 threads, per file | 385–404 ms | 18.1–18.9x |

Two things the earlier expectation had wrong:

1. **Batch size is nearly irrelevant** (1049–1191 ms across a 4x range of batch
   sizes). The encoder's internal parallelism caps at about 6x on 24 cores, so
   the wall clock is set by how many cores one call can fill, not by how many
   calls are made.
2. **Threads are what matter.** The same corpus embedded from 8–16 of our own
   threads reaches 354–434 ms — a 3x win — because each call's work items are
   small enough that one pool is under-filled while several pools are not.

Vectors are identical across every shape (`examples/embed_batch` checks this),
which is expected: the model does not depend on batching.

Landed: `persist::embed_together` embeds the chunked files across
`EMBED_WORKERS = 8` threads. Eight rather than all 24 because the isolated sweep
measured 628 ms at 8 and 733 ms at 24 — two pools contending — with the larger
counts gaining nothing.

pydantic, cold cache, `index`:

| phase | before P5 | after P5 | after P5.3 |
|---|---:|---:|---:|
| embed | 1.23 s | 1.25 s | **0.63–0.75 s** |
| read + chunk | 765 ms | 131 ms | 120 ms |
| lexical index | — | 150 ms | 150 ms |
| write cache | 34 ms | 34 ms | 45 ms |
| **cold index wall** | **2.213 s** | **1.583 s** | **1.055–1.096 s** |

The eight-query `--json` output still hashes to `76063a6bd…`, and 6/6 test suites
pass unchanged.

**Open question, recorded rather than explained away:** the same shape driven
from 8–16 threads inside `examples/embed_batch` measures 385–434 ms, while the
real cold path measures 630–750 ms for that phase. Clone-and-flatten was the
obvious suspect and was ruled out (the bench still measures 385 ms with it
added). What remains is warm-up: the bench embeds the corpus ten times before
its threaded runs, so its allocator arenas and tokenizer buffers are already
grown, and a single cold run must pay for that growth itself. Worth ~250 ms if
someone can make a first run behave like a warm one.

## Parallel lexical build (P5.4) — and a bug worth remembering

The lexical build was 148 ms of a cold index. `examples/lexical_build` split it
before anything was changed:

| stage | time |
|---|---:|
| text build (`format!` + 10 MB copy) | 6 ms |
| tokenize only | 50 ms |
| interning + postings (the remainder) | 86 ms |
| **full add, serial** | **148 ms** |

Tokenizing is only a third of it; interning every term and appending postings is
most of the cost, so the fix had to parallelize the whole build rather than just
the tokenizer. The prototype split the chunks across threads, gave each part its
own `Bm25Index`, and merged by remapping term ids into one dictionary and
offsetting document ids — `Bm25Index::merge`. The merge was checked for equality
against a serial build (same documents, same order, scores within 1e-5: query
terms are summed in hash-map order, so the last bit is not stable in *any* build,
serial included).

Prototype at 8 threads: 44.5 ms, identical to serial.

**The bug.** The first implementation measured *slower* than serial — 224 ms
against 143 — and the reason was a lint fix. This shape:

```rust
ranges.iter()
    .map(|(start, end)| scope.spawn(...))
    .filter_map(|handle| handle.join().ok())   // joins as it spawns
    .collect()
```

spawns and joins inside the same iterator step, so the workers run one after
another. It was written that way to satisfy `clippy::needless_collect`, whose
suggestion is wrong here: collecting the handles first is exactly what makes them
concurrent.

What found it was per-worker instrumentation, not the phase timer: each worker
reported 18–24 ms while the phase reported 190–210 ms. A phase that is slower
than its own parts is arithmetic that does not add up, and the missing 170 ms was
between the spawns.

Correct shape — every handle spawned, then joined:

| | lexical phase |
|---|---:|
| serial | 143–158 ms |
| first attempt (spawn/join interleaved) | 210–235 ms |
| **fixed, 8 workers + merge** | **54–69 ms** |

pydantic, cold cache:

| | before P5.4 | after |
|---|---:|---:|
| lexical index | 148 ms | **54–69 ms** |
| **cold index wall** | **1.055–1.096 s** | **0.869–0.944 s** |

Warm one-shot is unchanged (159 ms), as it should be: it restores the stored
index and never builds one. The eight-query `--json` hash is still `76063a6bd…`.

**Rule for the measurement list:** a parallel phase that is slower than its
serial version is a bug, not a tuning problem. Instrument *inside* the phase
before touching thread counts.

And one that cost two wrong conclusions in this same session: **`cargo clippy`
type-checks but does not rebuild.** `target/release/onesearch` can be older than
the source it was measured against — check that `cargo build --release` ran after
the last edit, not before it.

## Progress bar: only when there is work, and the retry bug it exposed

Two things surfaced while making the bar report its own duration.

**A warm run no longer draws a bar.** The bar's total is now the count of files
that need rebuilding, decided after classification, so a run with nothing to do
has a total of zero and `Progress` stays silent. Before, it filled on reused
files and announced a job it had not done.

**Which exposed a real bug: 57 of pydantic's tracked files are binary or
otherwise non-UTF-8, and they were re-read on every single run.** A file that
fails `read_to_string` never got a snapshot entry, so nothing recorded that it had
been dealt with — every later run classified it as needing work, tried again,
failed again, and kept the bar alive. Those files now store an empty entry for
their size and mtime, which is what makes the next run reuse them. `Stats` grew
an `unreadable` count so the summary explains the gap between the bar's total and
`rebuilt`:

```
Indexing: 100%|████████████████| 850/850 in 0.90 s (949 files/s)
Indexed 16571 chunks in 0.90s (reused 0 files, rebuilt 793, deleted 0, unreadable 57)
```

793 + 57 = 850, and a second run reports `reused 850 files, rebuilt 0` in 40 ms
with no bar at all. Editing one file gives `Indexing: 100%|…| 1/1`, which is the
bar doing what it is for.

Verified unchanged: the eight-query `--json` hash is still `76063a6bd…`, so the
empty entries are invisible to retrieval.
