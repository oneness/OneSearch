#!/usr/bin/env python3
"""What a real agent run cost: calls, bytes and turns, read off its session log.

Every other measurement in `experiments/` asks what the *tool* prints. This one
asks what an agent *did*: how many tool calls it made, how much of the context
those results took, and how much of that was spent opening files. The OneLoop
session log records every tool call and result, so a finished run can be costed
without instrumenting anything.

Standard library only; a session is one `.jsonl` line per message.

    experiments/session_cost.py .oneloop/sessions/2026-12-06-003.jsonl
    experiments/session_cost.py --compare before.jsonl after.jsonl

Reading the columns:

  turns      assistant messages: one model round trip each
  calls      tool calls, and how they split by kind
  out        bytes of tool output the model had to read: the context cost
  files      bytes of that spent reading source, which is what the tool exists
             to reduce
  os         bytes returned by `os` itself

`turns` matters more than it looks: the model re-reads the whole conversation on
every round trip, so cost grows with turns × context, not just context.

The A/B protocol this exists for — one task, two builds, same starting point:

  1. Pick a task with a checkable end state (tests pass, a question answered with
     a citation) in a checkout the agent has not seen.
  2. Build both arms once. The "before" arm is any earlier commit:
         git worktree add /tmp/before <ref>
         cargo build --release --manifest-path /tmp/before/Cargo.toml
     Point the agent at /tmp/before/target/release/onesearch for one arm and at
     this checkout's binary for the other.
  3. Run each arm in a fresh session, and record whether the end state was
     reached. A run that costs half the bytes and gets the answer wrong is not a
     win.
  4. Cost both logs with this script and compare. Two runs are a pilot, not a
     result: the same agent knowing it is being measured is not the same agent.
"""

import argparse
import json
import re
from pathlib import Path

# Which kind of work a tool call is, from its command. The categories are about
# cost, not about tools: `os` output is what the tool returns, and a file read is
# what the reader spends when the tool did not answer.
SHELL_READ = re.compile(r"\b(?:cat|sed|head|tail|awk|nl|bat)\b")
SEARCH = re.compile(r"\b(?:rg|grep|find|fd|ls|wc)\b")
# Any mention of `os` is tool cost, including a probe of its own `--help`: that
# probe is part of what the tool adds to a run, not part of a file read.
OS = re.compile(r"\bos\b")
BUILD = re.compile(r"\b(?:cargo|nix|make|pytest|npm|jest)\b")


def kind(tool: str, command: str) -> str:
    if OS.search(command):
        return "os"
    if tool == "read" or (SHELL_READ.search(command) and not OS.search(command)):
        return "files"
    if tool == "skill":
        return "skill"
    if SEARCH.search(command):
        return "search"
    if BUILD.search(command):
        return "build"
    return "other"


def cost(path: Path) -> dict:
    """One session's cost: turns, calls, and bytes by kind."""
    calls: dict[str, tuple[str, str]] = {}
    turns = 0
    answered = 0
    out: dict[str, int] = {}
    order: list[tuple[str, str]] = []
    for line in path.read_text(errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)["message"]
        except (ValueError, KeyError):
            continue
        name = next(iter(message))
        body = message[name]
        if name == "Assistant":
            turns += 1
            answered += len(body.get("content") or "")
        elif name == "ToolCall":
            command = body["arguments"].get("command") or body["arguments"].get("path") or ""
            calls[body["id"]] = (body["name"], command)
            order.append(("call", body["id"]))
        elif name == "ToolResult":
            order.append(("result", body["tool_call_id"], len(body["content"])))
    tool_calls: dict[str, int] = {}
    for entry in order:
        if entry[0] != "result":
            continue
        _, call_id, size = entry
        tool, command = calls.get(call_id, ("", ""))
        k = kind(tool, command)
        tool_calls[k] = tool_calls.get(k, 0) + 1
        out[k] = out.get(k, 0) + size
    return {
        "session": path.name,
        "turns": turns,
        "calls": sum(tool_calls.values()),
        "by_kind": tool_calls,
        "out": sum(out.values()),
        "files": out.get("files", 0),
        "os": out.get("os", 0),
        "answer": answered,
    }


def show(row: dict) -> str:
    kinds = " ".join(f"{k}={v}" for k, v in sorted(row["by_kind"].items()))
    return (
        f"{row['session']:34} turns {row['turns']:3}  calls {row['calls']:3}"
        f"  out {row['out']:8,}  files {row['files']:8,}  os {row['os']:7,}"
        f"  answer {row['answer']:5,}\n{'':34} {kinds}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sessions", nargs="+", type=Path)
    parser.add_argument(
        "--compare",
        action="store_true",
        help="print the second session's cost as a change from the first",
    )
    args = parser.parse_args()

    rows = [cost(path) for path in args.sessions]
    for row in rows:
        print(show(row))
    if args.compare and len(rows) == 2:
        before, after = rows
        print("\nchange (after - before):")
        for key in ("turns", "calls", "out", "files", "os", "answer"):
            delta = after[key] - before[key]
            share = f"{100 * delta / before[key]:+.0f}%" if before[key] else "n/a"
            print(f"  {key:8} {delta:+8,}  {share:>6}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
