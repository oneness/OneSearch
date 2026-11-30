#!/usr/bin/env python3
"""Retrieval-only eval: does OneSearch find the gold-patch files?

For each SWE-bench instance:
  1. check out the repo at base_commit in a disposable worktree
  2. run `onesearch search <problem_statement> --json -k N`
  3. compare returned chunks with the files/lines touched by `patch`

Metrics: file hit@k, line hit@k, file/line MRR, file/line recall.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.parse
import urllib.request
from pathlib import Path

HF_ROWS = "https://datasets-server.huggingface.co/rows"


def load_instances(dataset: str, split: str, limit: int) -> list[dict]:
    out: list[dict] = []
    offset = 0
    while len(out) < limit:
        url = (
            f"{HF_ROWS}?dataset={urllib.parse.quote(dataset, safe='')}"
            f"&config=default&split={split}&offset={offset}&length=100"
        )
        with urllib.request.urlopen(url, timeout=60) as response:
            payload = json.load(response)
        rows = payload.get("rows", [])
        if not rows:
            break
        out.extend(row["row"] for row in rows)
        offset += len(rows)
    return out[:limit]


def parse_gold_patch(patch: str) -> tuple[set[str], dict[str, set[int]]]:
    """Changed files, and the new-file line numbers each patch adds or edits."""
    files: set[str] = set()
    lines: dict[str, set[int]] = {}
    path = None
    new_line = 0
    for line in patch.splitlines():
        if line.startswith("+++ b/"):
            path = line[6:]
            files.add(path)
            lines.setdefault(path, set())
        elif line.startswith("@@") and path:
            plus = line.split("+", 1)[1].split(" ", 1)[0]
            new_line = int(plus.split(",", 1)[0])
        elif path and line.startswith("+") and not line.startswith("+++"):
            lines[path].add(new_line)
            new_line += 1
        elif path and line.startswith(" ") and not line.startswith("+++"):
            new_line += 1
    return files, lines


def ensure_repo(repo: str, commit: str, repos_root: Path) -> Path:
    target = repos_root / repo.replace("/", "__")
    if not target.exists():
        repos_root.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [
                "git",
                "clone",
                "--filter=blob:none",
                "--no-checkout",
                f"https://github.com/{repo}.git",
                str(target),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    subprocess.run(
        ["git", "-C", str(target), "fetch", "--depth", "1", "origin", commit],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return target


def make_worktree(repo_dir: Path, commit: str, instance: str, worktrees: Path) -> Path:
    path = worktrees / instance
    if path.exists():
        subprocess.run(
            ["git", "-C", str(repo_dir), "worktree", "remove", "--force", str(path)],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        shutil.rmtree(path, ignore_errors=True)
    subprocess.run(
        ["git", "-C", str(repo_dir), "worktree", "add", "--detach", str(path), commit],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return path


def drop_worktree(repo_dir: Path, path: Path) -> None:
    subprocess.run(
        ["git", "-C", str(repo_dir), "worktree", "remove", "--force", str(path)],
        check=False,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def search(
    worktree: Path,
    query: str,
    onesearch: str,
    k: int,
    rank: str,
    cache: Path,
    timeout: int,
    all_chunks: bool = False,
    plan: bool = False,
) -> dict:
    env = os.environ.copy()
    env["ONELOOP_SEARCH_CACHE_DIR"] = str(cache)
    command = [onesearch, "search", query, "--json", "-k", str(k), "--rank", rank]
    if all_chunks:
        command.append("--all-chunks")
    result = subprocess.run(
        command,
        cwd=worktree,
        env=env,
        text=True,
        capture_output=True,
        timeout=timeout,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip())
    return json.loads(result.stdout)


def evaluate(hits: list[dict], files: set[str], lines: dict[str, set[int]]) -> dict:
    file_rank = None
    line_rank = None
    seen_files: set[str] = set()
    seen_lines: set[str] = set()

    for rank, item in enumerate(hits, 1):
        chunk = item["result"]["chunk"]
        path = chunk["file_path"]
        if path in files:
            seen_files.add(path)
            if file_rank is None:
                file_rank = rank
        for line in lines.get(path, set()):
            if chunk["start_line"] <= line <= chunk["end_line"]:
                seen_lines.add(path)
                if line_rank is None:
                    line_rank = rank
                break

    return {
        "file_hit": file_rank is not None,
        "line_hit": line_rank is not None,
        "file_rank": file_rank,
        "line_rank": line_rank,
        "file_recall": len(seen_files) / len(files) if files else 0.0,
        "line_recall": len(seen_lines) / len(lines) if lines else 0.0,
    }


STOP = {
    "about", "after", "again", "against", "also", "because", "been", "before",
    "being", "between", "both", "could", "does", "doing", "during", "each",
    "from", "have", "having", "here", "into", "just", "more", "most", "much",
    "must", "only", "other", "over", "same", "should", "some", "such", "than",
    "that", "their", "them", "then", "there", "these", "they", "this", "those",
    "through", "under", "until", "very", "were", "what", "when", "where",
    "which", "while", "with", "would", "your", "error", "issue", "test",
}


def query_terms(problem_statement: str, limit: int = 60) -> list[str]:
    """Distinct issue identifiers/words for the grep control."""
    terms: list[str] = []
    for match in re.finditer(r"[A-Za-z_][A-Za-z0-9_]{3,}", problem_statement):
        term = match.group(0)
        if term.lower() in STOP:
            continue
        if term not in terms:
            terms.append(term)
    return terms[:limit]


CODE_EXTENSIONS = {
    ".py", ".pyi", ".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".go",
    ".rs", ".java", ".c", ".h", ".cc", ".cpp", ".hpp", ".rb", ".php",
    ".swift", ".kt", ".kts", ".scala", ".sh", ".bash", ".sql",
}


def is_code_path(path: str) -> bool:
    lowered = path.lower()
    name = lowered.rsplit("/", 1)[-1]
    if any(part in {"test", "tests", "testing", "testdata", "fixtures"} for part in lowered.split("/")):
        return False
    if name.startswith("test_") or "_test." in name or ".test." in name or ".spec." in name:
        return False
    return any(name.endswith(ext) for ext in CODE_EXTENSIONS)


def grep_rank(
    worktree: Path,
    problem_statement: str,
    k: int,
    timeout: int,
    terms_limit: int,
) -> list[str]:
    """Code files ranked by how many distinct issue terms git grep finds."""
    terms = query_terms(problem_statement, terms_limit)
    counts: dict[str, int] = {}
    for term in terms:
        command = ["git", "-C", str(worktree), "grep", "-l", "-i", "-F", "--no-color", "--", term]
        result = subprocess.run(command, text=True, capture_output=True, timeout=timeout)
        if result.returncode not in (0, 1):
            raise RuntimeError(result.stderr.strip() or "git grep failed")
        for line in result.stdout.splitlines():
            path = line.removeprefix("./")
            if is_code_path(path):
                counts[path] = counts.get(path, 0) + 1
    ranked = sorted(counts.items(), key=lambda item: (-item[1], item[0]))
    return [path for path, _ in ranked[:k]]


def evaluate_files(top: list[str], files: set[str]) -> dict:
    rank = next((at for at, path in enumerate(top, 1) if path in files), None)
    seen = {path for path in top if path in files}
    return {
        "file_hit": rank is not None,
        "file_rank": rank,
        "file_recall": len(seen) / len(files) if files else 0.0,
    }


def evaluate_plan(plan: list[dict], files: set[str], lines: dict[str, set[int]]) -> dict:
    file_rank = None
    line_rank = None
    seen_files: set[str] = set()
    seen_lines: set[str] = set()
    for rank, file in enumerate(plan, 1):
        path = file["file_path"]
        if path in files:
            seen_files.add(path)
            if file_rank is None:
                file_rank = rank
        for range_ in file.get("ranges", []):
            for line in lines.get(path, set()):
                if range_["start_line"] <= line <= range_["end_line"]:
                    seen_lines.add(path)
                    if line_rank is None:
                        line_rank = rank
                    break
    return {
        "file_hit": file_rank is not None,
        "line_hit": line_rank is not None,
        "file_rank": file_rank,
        "line_rank": line_rank,
        "file_recall": len(seen_files) / len(files) if files else 0.0,
        "line_recall": len(seen_lines) / len(lines) if lines else 0.0,
    }


def mean(values: list[float]) -> float:
    return sum(values) / len(values) if values else 0.0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--dataset", default="SWE-bench/SWE-bench_Lite")
    parser.add_argument("--split", default="test")
    parser.add_argument("--limit", type=int, default=20)
    parser.add_argument("--offset", type=int, default=0)
    parser.add_argument("--k", type=int, default=10)
    parser.add_argument("--rank", choices=["hybrid", "lexical", "semantic"], default="hybrid")
    parser.add_argument("--onesearch", default="onesearch")
    parser.add_argument(
        "--cache-root",
        type=Path,
        default=Path.home() / ".cache/onesearch-bench",
    )
    parser.add_argument("--max-query-chars", type=int, default=4000)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--grep-terms", type=int, default=60)
    parser.add_argument("--no-grep", action="store_true")
    parser.add_argument("--all-chunks", action="store_true")
    parser.add_argument("--plan", action="store_true")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()

    instances = load_instances(args.dataset, args.split, args.limit + args.offset)
    instances = instances[args.offset :]
    repos = args.cache_root / "repos"
    worktrees = args.cache_root / "worktrees"
    caches = args.cache_root / "indexes"

    rows = []
    for i, row in enumerate(instances, 1):
        instance_id = row["instance_id"]
        files, lines = parse_gold_patch(row["patch"])
        repo_dir = ensure_repo(row["repo"], row["base_commit"], repos)
        worktree = make_worktree(repo_dir, row["base_commit"], instance_id, worktrees)
        cache = caches / instance_id
        query = row["problem_statement"][: args.max_query_chars]
        try:
            payload = search(
                worktree,
                query,
                args.onesearch,
                args.k,
                args.rank,
                cache,
                args.timeout,
                args.all_chunks,
                args.plan,
            )
            metrics = (
                evaluate_plan(payload.get("plan", []), files, lines)
                if args.plan
                else evaluate(payload.get("results", []), files, lines)
            )
            if args.no_grep:
                grep = {"file_hit": False, "file_rank": None, "file_recall": 0.0, "skipped": True}
            else:
                grep_hits = grep_rank(worktree, query, args.k, args.timeout, args.grep_terms)
                grep = evaluate_files(grep_hits, files)
        except Exception as error:  # keep the run going; report per instance
            metrics = {
                "error": str(error),
                "file_hit": False,
                "line_hit": False,
                "file_rank": None,
                "line_rank": None,
                "file_recall": 0.0,
                "line_recall": 0.0,
                "grep_file_hit": False,
                "grep_file_rank": None,
                "grep_file_recall": 0.0,
            }
        finally:
            drop_worktree(repo_dir, worktree)

        if "grep_file_hit" not in metrics:
            metrics["grep_file_hit"] = grep["file_hit"]
            metrics["grep_file_rank"] = grep["file_rank"]
            metrics["grep_file_recall"] = grep["file_recall"]
        rows.append({"instance_id": instance_id, "repo": row["repo"], **metrics})
        print(
            f"{i:3}/{len(instances)} {instance_id}: "
            f"file={metrics['file_hit']} line={metrics['line_hit']} "
            f"file_rank={metrics['file_rank']} "
            f"file_recall={metrics['file_recall']:.2f}",
            file=sys.stderr,
        )

    summary = {
        "dataset": args.dataset,
        "limit": len(rows),
        "k": args.k,
        "rank": args.rank,
        "file_hit_at_k": mean([1.0 if r["file_hit"] else 0.0 for r in rows]),
        "line_hit_at_k": mean([1.0 if r["line_hit"] else 0.0 for r in rows]),
        "file_mrr": mean([1.0 / r["file_rank"] for r in rows if r["file_rank"]]),
        "line_mrr": mean([1.0 / r["line_rank"] for r in rows if r["line_rank"]]),
        "file_recall": mean([r["file_recall"] for r in rows]),
        "line_recall": mean([r["line_recall"] for r in rows]),
        "grep_file_hit_at_k": mean([1.0 if r["grep_file_hit"] else 0.0 for r in rows]),
        "grep_file_mrr": mean([1.0 / r["grep_file_rank"] for r in rows if r["grep_file_rank"]]),
        "grep_file_recall": mean([r["grep_file_recall"] for r in rows]),
    }
    print(json.dumps(summary, indent=2))
    if args.out:
        args.out.write_text(json.dumps({"summary": summary, "instances": rows}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
