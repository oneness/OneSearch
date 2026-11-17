# The pitch

## Summary
Coding agents forget everything between sessions and burn their context rediscovering the repo. I built the fastest local retrieval layer for them — seconds to index, milliseconds to query, 50–92% fewer tokens for the same answer, measured on the agent's bill. It is already the closest thing coding agents have to L2 memory. We are turning it into the context layer: what enters the window, in what order, under what budget, and what gets forgotten. Start with search; end up owning agent memory.

## Expanded
Spoken, in deck order. Every number here is measured — where each one comes from
is at the foot of the page.

**Coding agents forget everything.** Each session starts blank and then spends
its first ten minutes rediscovering a repository it has already read a hundred
times: grepping, listing, pasting whole files into a context window that is the
scarcest and most expensive thing in the system. The agent is not short of
intelligence. It is short of memory, and it pays for that on every turn.

**So I built the fastest local retrieval layer for coding agents.** One Rust
binary, no Python, no external service. Hybrid lexical + vector over
tree-sitter chunks, returning ranked ranges instead of file dumps. On VS Code —
351k chunks, a 500 MB snapshot — cold start to a usable index is ~5.5 s and a
warm query is 105 ms. I built it because I used the existing one and it made me
wait minutes for an index. That gap is the reason this exists, and it is
structural: same job, different process model.

**The number that matters is not retrieval recall — it is the agent's bill.** On
three real repositories, paired runs of the same question — one agent with `os`
and the skill, one with only grep and sed — came out at **50%, 88% and 92% fewer
billed input tokens**, for the same answer or a better one. Everyone else
benchmarks the retriever. I benchmark what the agent costs.

**None of it is asserted.** Retrieval quality is a frozen baseline with gates:
symbols 63/63 at rank 1, every judged answer retrievable in the top 5, and a
build that fails when a judged answer ranks lower than its record. Four reranking
boosts and an ANN index were implemented, measured, found worse, and deleted
rather than kept behind switches. Natural language is the weak axis — 14 of 27
primary at rank 1 — and the documents say so.

**Where it goes is a bigger problem than search.** The context window is the only
memory an agent has. There is an **L1** — the prompt — and an **L2** — the warm
index I already ship — and an **L3** — the durable store. What is missing is the
policy between them: which pages fault in, in what order, under what budget, what
gets evicted, what is stale, what is superseded. That is context management, and
it is what long-horizon agents fail on today. The design is written down; it sits
on top of the index I already have, because memory needs a fast local substrate
and nothing else.

**And it is already the closest thing coding agents have to L2 memory.** Session
logs are indexed today, so "what did we decide last Tuesday" answers. Long-term
episodic memory is not a roadmap item — it exists.

**Why now.** Token spend became a line item somebody has to justify. Long-horizon
agents are failing on context, not on model quality. Static CPU embeddings made
millisecond retrieval effectively free. And the major harnesses now read a skills
directory, so 5 KB of instructions installs this everywhere without an
integration.

**What I want:** to make it resident — a daemon, an in-loop integration, memory
inside the agent's own loop — and to prove it at scale with agent-level
token-and-success benchmarks across twenty real repositories, published honestly,
including the ones where I lose.

Start with search. End up owning what the agent remembers.

---

## Where the numbers come from

- Cold start and query latency: [`README.md`](../README.md), "One process, many
  queries" and "Performance and the index cache".
- Retrieval gates, the rejected boosts and the deleted ANN index:
  [`docs/baseline.md`](baseline.md).
- The three paired runs (VS Code, Vendo, Medplum — 15/20, 8/29 and 10/34 model
  turns): recorded in the public channel repository's README.
- The memory direction, L1/L2/L3 and the MMU framing:
  [`docs/project-memory-plan.md`](project-memory-plan.md).
