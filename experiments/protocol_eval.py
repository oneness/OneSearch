#!/usr/bin/env python3
"""Protocol eval: how many calls and bytes does an agent spend to see the answer?

A retrieval number says whether the answer ranked. This says what an agent's
*protocol* costs before the answer's code is in front of it, which is what the
ladder in `skills/onesearch/SKILL.md` spends. Each protocol is a sequence of real
`os` invocations, and the answer is a judged file and line:

  P1  search QUESTION                  one question-shaped query
  P2  P1, then related on the top hit  one call more, only when P1 left the answer out
  P4  P1, then read the argued range   the hit whose line names what the question asks,
                                       read at the range the list printed
  P3  orient, then P1                  the map first, then the question
  P5  batch of two phrasings           the question and its code words, one process
  P6  search, then search a name        a name read off the first result, searched bare
  P7  search the question's code words  the same one call, with the connecting words gone

A protocol "sees" a case when the answer's own line appears in the output it
produced, has "named" it when a printed range contains that line — a place to read
rather than a read — and has "given" its name when that range's annotation carries
the name the line declares. The last is the list doing its job: a reader who has a
range but not its name still has to open the file. P4's second call is not `os`: it models the agent opening
the range the ranking pointed at, which is what the list and `also:` lines are for.

Corpora: the checked-in relevance fixtures, and this repository itself, whose
questions live in `experiments/self-questions.json`. The fixtures are three to
sixteen files, where any answer is nearly always in the top ten; this repository
is forty-two files, which is where that stops being true, so the two are reported
apart.

The search snapshot goes to a temporary directory via `ONELOOP_SEARCH_CACHE_DIR`,
so the user's cache is never touched. `os orient` writes its cache inside the
checkout it reads, so the fixture corpora are cleaned before and after and the
checkout is never asked for a map.

Three exact terms alone (P8) are the worst arm: 44% of answers named on this
checkout, below one prose query (58%), and twice the bytes. One prose line plus
two exact terms (P9) is the best three-line protocol: 63% here and 93% on the
fixtures, with the prose fallback carrying what the name guesses miss.

Two results worth not re-litigating, both measured here: a stripped query (P7)
gains on the forty-file checkout (58% -> 62% named) and collapses on the fixtures
(93% -> 83%, and 82% -> 41% of answers printed), because removing connecting words
can change a symbol query into something else — so it is not a change to make
without deciding what a query is first. A second phrasing in one `batch` (P5) gains
a few points on both corpora for about double the bytes.

The self corpus is the working tree, and the working tree is what this checkout
is editing, so its chunk boundaries move between runs — a doc comment added to one
file moved the answer-naming rate six points. `--snapshot` copies the tree into a
temporary committed repository first, so an A/B against a *code* change measures
the code and not the corpus shifting under it.

`--os` points the whole suite at another build, which is how a change to the
output is compared with the build it replaced:

    git worktree add /tmp/before <ref>
    cargo build --release --manifest-path /tmp/before/Cargo.toml
    experiments/protocol_eval.py --snapshot-dir /tmp/snap \
        --os /tmp/before/target/release/onesearch

Usage:
    experiments/protocol_eval.py            # a table per corpus group
    experiments/protocol_eval.py --snapshot # freeze the checkout before measuring
    experiments/protocol_eval.py --os PATH  # measure another build of `onesearch`
    experiments/protocol_eval.py --verbose  # and the cases a protocol misses
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OS = ROOT / "os"
TOP_K = 10

# (group, repo directory under tests/fixtures or "." for this checkout, judgments,
#  clean orient's cache, ask orient at all). The pairing of corpus and judgments is
# the same one `tests/baseline/main.rs` uses.
CORPORA = [
    ("fixtures", "tests/fixtures/code/hermetic", "tests/baseline-hermetic.json", True, True),
    ("fixtures", "tests/fixtures/code/rust", "tests/baseline-rust.json", True, True),
    ("fixtures", "tests/fixtures/code/scheduling", "tests/baseline-scheduling.json", True, True),
    ("fixtures", "tests/fixtures/code/swift-js", "tests/baseline-swift-js.json", True, True),
    (
        "fixtures",
        "tests/fixtures/code/cross-platform",
        "tests/baseline-cross-platform.json",
        True,
        True,
    ),
    (
        "fixtures",
        "tests/fixtures/code/inline-tests",
        "tests/baseline-inline-tests.json",
        True,
        True,
    ),
    ("this repo", ".", "experiments/self-questions.json", False, False),
]

STOP = set(
    """a an and are as at be by can do does for from how i in is it of on or that
    the this to was we what when where which who why with you""".split()
)

HIT = re.compile(r"^\s*\d+\s+\d+\s+(\S+):(\d+)-(\d+)\s*(.*)$")
ALSO = re.compile(r"^also: (\S+):(\d+)-(\d+)")
BLOCK = re.compile(r"^-- \d+ (\S+):(\d+)-(\d+)$")


def snapshot(dest: Path) -> Path:
    """A committed copy of this checkout, so the corpus cannot move under a run.

    An existing copy is reused, which is what makes an A/B honest: the corpus stays
    fixed while the binary changes.
    """
    if (dest / ".git").exists():
        return dest
    ignore = shutil.ignore_patterns(".git", "target", ".oneloop", ".onesearch", "__pycache__")
    shutil.copytree(ROOT, dest, ignore=ignore, symlinks=True)
    for step in (
        ["git", "init", "--quiet"],
        ["git", "add", "-A"],
        ["git", "-c", "user.email=none@example.com", "-c", "user.name=snapshot",
         "commit", "--quiet", "-m", "snapshot"],
    ):
        subprocess.run(step, cwd=dest, check=True, capture_output=True)
    return dest


def run(args: list[str], env: dict[str, str], stdin: str | None = None) -> str:
    """stdout of one invocation. A failure is empty output, not an exception."""
    done = subprocess.run(
        [str(OS)] + args, capture_output=True, text=True, cwd=ROOT, env=env, input=stdin
    )
    return done.stdout


def tracked(repo: Path, path: str) -> bool:
    """Whether the file is tracked, and so in the index at all.

    The index holds tracked files only, so a judgment against an untracked file
    measures nothing. `tests/baseline` gates this the same way; here the case is
    skipped and counted, because a checkout mid-edit has new files in it.
    """
    done = subprocess.run(
        ["git", "ls-files", "--error-unmatch", path], cwd=repo, capture_output=True, text=True
    )
    return done.returncode == 0


def judged_line(corpus: Path, case: dict) -> str | None:
    """The text that identifies a case's answer line."""
    if case.get("anchor"):
        return case["anchor"]
    if case.get("expected_content"):
        for line in case["expected_content"].splitlines():
            if line.strip():
                return line.strip()
    try:
        lines = (corpus / case["expected_path"]).read_text(errors="replace").splitlines()
        return lines[case["line"] - 1].strip() or None
    except (OSError, IndexError):
        return None


def resolve_line(corpus: Path, case: dict, anchor: str) -> int | None:
    """The line holding the anchor in *this* corpus.

    A judgment records a line and the text that identifies it. Measured against a
    frozen copy, the line may have moved since the record was written, so the
    anchor decides and the recorded line only breaks ties.
    """
    try:
        lines = (corpus / case["expected_path"]).read_text(errors="replace").splitlines()
    except OSError:
        return None
    stored = case["line"]
    if 0 < stored <= len(lines) and anchor in lines[stored - 1]:
        return stored
    found = [index + 1 for index, text in enumerate(lines) if anchor in text]
    return min(found, key=lambda line: abs(line - stored)) if found else None


DECLARES = re.compile(
    r"\b(?:fn|def|func|function|const|let|var|struct|enum|trait|class|type|mod|static|"
    r"interface|protocol|union|macro_rules!?|defun|defmacro)\s+([A-Za-z_][A-Za-z0-9_]*)"
)


KEYWORD = re.compile(r"^(?:fn|def|func|function|const|let|var|struct|enum|trait|class|type|mod|static|interface|protocol|union|impl)$")


def answer_name(anchor: str) -> str | None:
    """The name the answer's own line declares, where the line declares one.

    A line can hold two keywords — `static func recentCommands` — so the first
    capture that is not itself a keyword is the name.
    """
    for match in DECLARES.finditer(anchor):
        if not KEYWORD.match(match.group(1)):
            return match.group(1)
    if match := re.search(r"([A-Za-z_][A-Za-z0-9_]*)s*\(", anchor):
        return match.group(1)
    return None


def given(output: str, path: str, line: int, name: str) -> bool:
    """Whether the range printed for the answer carries the name it declares."""
    for pattern in (HIT, ALSO):
        for row in output.splitlines():
            match = pattern.match(row)
            if not match:
                continue
            if match.group(1) != path or not int(match.group(2)) <= line <= int(match.group(3)):
                continue
            if re.search(rf"\b{re.escape(name)}\b", row):
                return True
    return False


def tells(output: str, target: tuple[str, int], name: str | None) -> bool:
    """Whether the output points at the answer and says what it is called.

    An answer that declares no name — an `impl` header, a doc line — has nothing
    to give, so a printed range is as good as it gets for one.
    """
    return named(output, *target) and (name is None or given(output, *target, name))


def named(output: str, path: str, line: int) -> bool:
    """Whether a range the output printed contains the line.

    The list, the block and the `also:` lines all count: each is somewhere the
    reader was told to look.
    """
    for pattern in (HIT, ALSO, BLOCK):
        for row in output.splitlines():
            match = pattern.match(row)
            if (
                match
                and match.group(1) == path
                and int(match.group(2)) <= line <= int(match.group(3))
            ):
                return True
    return False


def hits(output: str) -> list[tuple[str, int, int, str]]:
    """The list lines: path, start, end, annotation."""
    found = []
    for line in output.splitlines():
        if match := HIT.match(line):
            found.append(
                (match.group(1), int(match.group(2)), int(match.group(3)), match.group(4))
            )
    return found


def read_range(corpus: Path, path: str, start: int, end: int) -> str:
    """The lines a reader gets from opening one printed range."""
    try:
        lines = (corpus / path).read_text(errors="replace").splitlines()
    except OSError:
        return ""
    return "\n".join(lines[start - 1 : end])


def argued_hit(output: str, query: str) -> tuple[str, int, int] | None:
    """The hit whose annotation best answers the question's words.

    A stand-in for the choice an agent makes: the annotation is the names the hit
    declares and its file's purpose, so the overlap is what a reader would weigh.
    """
    words = {word.lower() for word in re.split(r"[^A-Za-z0-9_]+", query) if len(word) > 2}
    ranked = sorted(
        hits(output),
        key=lambda hit: (
            -len(words & set(re.split(r"[^A-Za-z0-9_]+", hit[3].lower()))),
            hit[1],
        ),
    )
    return (ranked[0][0], ranked[0][1], ranked[0][2]) if ranked else None


def best_name(output: str, query: str) -> str | None:
    """The declaration name a reader would pick out of the first result's lines.

    The list annotation is `name, name · purpose`, so the names are the tokens
    before the separator. The pick is by overlap with the question, which is what
    a reader does with a list; it stands in for that judgement, nothing more.
    """
    words = {w.lower() for w in re.split(r"[^A-Za-z0-9_]+", query) if len(w) > 2 and w not in STOP}
    best, best_score = None, 0
    for _, _, _, annotation in hits(output):
        names = annotation.split("·")[0]
        for name in (part.strip() for part in names.split(",")):
            if not name or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
                continue
            score = sum(1 for word in words if name.lower().startswith(word) or word.startswith(name.lower()))
            if score > best_score:
                best, best_score = name, score
    return best


def exact_terms(query: str) -> list[str]:
    """The question's own content words, code-shaped, at most three.

    This stands in for the vocabulary an agent extracts when it reads a
    question: the nouns and verbs that name code, without the connecting words.
    """
    out: list[str] = []
    for word in re.split(r"[^A-Za-z0-9_]+", query):
        if not word or word.lower() in STOP or len(word) < 3:
            continue
        for part in re.split(r"(?<=[a-z0-9])(?=[A-Z])|_", word):
            if len(part) >= 3 and part.lower() not in STOP and part.lower() not in [w.lower() for w in out]:
                out.append(part)
    return out[:3]


def code_words(query: str) -> str:
    """The question with its connecting words removed: one more phrasing."""
    return " ".join(
        word
        for word in re.split(r"[^A-Za-z0-9_]+", query.lower())
        if len(word) > 2 and word not in STOP
    )


def protocols(
    corpus_arg: list[str],
    corpus: Path,
    query: str,
    answer: str,
    target: tuple[str, int],
    name: str | None,
    env: dict[str, str],
    orient: bool,
):
    """Yield (name, calls, bytes, saw, told) for each protocol, cheapest first.

    `saw` is the answer's own line in the output; `told` is a printed range that
    contains it, which is a place to read rather than a read.
    """
    search = corpus_arg + ["search", query, "-k", str(TOP_K), "--filter", "code"]

    # P1: the question, once.
    out = run(search, env)
    p1_calls, p1_bytes = 1, len(out)
    p1_saw = answer in out
    p1_told = named(out, *target)
    p1_named = bool(name) and given(out, *target, name)
    yield "P1 search", p1_calls, p1_bytes, p1_saw, p1_told

    # P2: the same, plus `related` on the top hit when the answer is not there.
    calls, total, saw = p1_calls, p1_bytes, p1_saw
    if not saw and (hit := hits(out)):
        related = run(corpus_arg + ["related", f"{hit[0][0]}:{hit[0][1]}", "-k", "5"], env)
        calls, total = calls + 1, total + len(related)
        saw = answer in (out + related)
    yield "P2 search+related", calls, total, saw, p1_told

    # P4: the same, plus the range of the hit the list argues for.
    calls, total, saw = p1_calls, p1_bytes, p1_saw
    if not saw and (argued := argued_hit(out, query)):
        read = read_range(corpus, *argued)
        calls, total = calls + 1, total + len(read)
        saw = answer in read
    yield "P4 search+read", calls, total, saw, p1_told

    # P5: two phrasings in one process, the second in the code's words.
    if (second := code_words(query)) and second != query:
        both = run(
            corpus_arg + ["batch", "-k", str(TOP_K), "--filter", "code"],
            env,
            stdin=f"{query}\n{second}\n",
        )
        yield "P5 batch 2 phrasings", 1, len(both), answer in both, tells(both, target, name)

    # P7: one call, the question with its connecting words removed.
    if (stripped := code_words(query)) and stripped != query:
        lean = run(corpus_arg + ["search", stripped, "-k", str(TOP_K), "--filter", "code"], env)
        yield "P7 search stripped", 1, len(lean), answer in lean, tells(lean, target, name)

    # P8: three exact terms, one query per line, in one batch call.
    terms = exact_terms(query)
    if terms:
        both = run(
            corpus_arg + ["batch", "-k", "3", "--filter", "code"],
            env,
            stdin="\n".join(terms) + "\n",
        )
        yield "P8 batch 3 exact", 1, len(both), answer in both, tells(both, target, name)

    # P9: one prose line plus two exact terms, three lines in one batch.
    terms = exact_terms(query)
    if terms:
        three = [query] + terms[:2]
        both = run(
            corpus_arg + ["batch", "-k", "3", "--filter", "code"],
            env,
            stdin="\n".join(three) + "\n",
        )
        yield "P9 prose+2 exact", 1, len(both), answer in both, tells(both, target, name)

    # P6: the second query the skill prescribes — a name read off the first result.
    if not p1_saw and (name := best_name(out, query)):
        again = run(corpus_arg + ["search", name, "-k", str(TOP_K), "--filter", "code"], env)
        yield "P6 search+name", 2, p1_bytes + len(again), answer in again, tells(again, target, name)

    # P3: the map first, then the question.
    if not orient:
        return
    map_text = run(corpus_arg + ["orient", "--agent"], env)
    if answer in map_text:
        yield "P3 orient+search", 1, len(map_text), True, True
    else:
        yield "P3 orient+search", p1_calls + 1, len(map_text) + p1_bytes, p1_saw, p1_told


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verbose", action="store_true", help="list each unseen case")
    parser.add_argument(
        "--snapshot",
        action="store_true",
        help="measure a frozen copy of this checkout, not the working tree",
    )
    parser.add_argument(
        "--os",
        type=Path,
        help="binary to measure; an A/B runs the same suite against another build",
    )
    parser.add_argument(
        "--snapshot-dir",
        type=Path,
        help="where to freeze (and reuse) the copy; implies --snapshot",
    )
    args = parser.parse_args()

    global OS
    if args.os:
        OS = args.os
    cache = tempfile.mkdtemp(prefix="onesearch-protocol-")
    frozen = None
    if args.snapshot_dir:
        frozen = snapshot(args.snapshot_dir)
    elif args.snapshot:
        frozen = snapshot(Path(cache) / "checkout")
    env = dict(os.environ, ONELOOP_SEARCH_CACHE_DIR=cache)
    stats: dict[tuple[str, str], list[int]] = {}
    skipped: list[str] = []
    try:
        for group, directory, judgments, clean, orient in CORPORA:
            corpus = ROOT / directory
            if frozen and directory == ".":
                corpus = frozen
            if clean:
                shutil.rmtree(corpus / ".onesearch", ignore_errors=True)
            corpus_arg = ["--repo-dir", str(corpus)]
            for case in json.loads((ROOT / judgments).read_text()):
                answer = judged_line(corpus, case)
                if not answer:
                    continue
                if not tracked(corpus, case["expected_path"]):
                    skipped.append(case["expected_path"])
                    continue
                line = resolve_line(corpus, case, answer)
                if line is None:
                    skipped.append(f"{case['expected_path']} (anchor not found)")
                    continue
                target = (case["expected_path"], line)
                named_by = answer_name(answer)
                for protocol, calls, size, saw, told in protocols(
                    corpus_arg, corpus, case["query"], answer, target, named_by, env, orient
                ):
                    row = stats.setdefault((group, protocol), [0, 0, 0, 0, 0])
                    row[0] += 1
                    row[1] += calls
                    row[2] += size
                    row[3] += 1 if saw else 0
                    row[4] += 1 if told else 0
                    if args.verbose and not saw:
                        print(f"  {protocol:20} {group:10} miss  {case['query'][:56]}")
            if clean:
                shutil.rmtree(corpus / ".onesearch", ignore_errors=True)
    finally:
        shutil.rmtree(cache, ignore_errors=True)

    # Say which binary answered: a stale build measures a change that is not there.
    # The repo's `os` is a wrapper, so report the binary it would exec.
    binary = OS
    if OS.resolve() == (ROOT / "os").resolve():
        release = ROOT / "target/release/onesearch"
        binary = release if release.exists() else OS
    built = os.path.getmtime(binary)
    print(f"measured {binary} (built {time.strftime('%Y-%m-%d %H:%M', time.localtime(built))})")

    if skipped:
        names = sorted(set(skipped))
        print(f"\nskipped {len(skipped)} judgment(s) against untracked files: {', '.join(names)}")

    for group in dict.fromkeys(name for name, _ in stats):
        print(
            f"\n{group}\n{'-' * len(group)}\n"
            f"{'protocol':20} {'cases':>6} {'calls':>6} {'bytes/case':>11}"
            f" {'code shown':>11} {'answer told':>12}"
        )
        for (row_group, name), (cases, calls, size, seen, told) in stats.items():
            if row_group != group:
                continue
            print(
                f"{name:20} {cases:6} {calls / cases:6.2f} {size // cases:11,}"
                f" {100 * seen / cases:10.0f}% {100 * told / cases:11.0f}%"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
