#!/usr/bin/env python3
"""Compare OneSearch and Semble `find-related` on the same seeds.

Each judgment is a seed location (`file_path` + `line`) plus the files a reader
would call related. Both engines answer the same seeds, and the report shows, for
each, whether the expected files appear and how highly they rank, plus how much
the two engines agree. The default corpus is the checked-in hermetic fixture, so
the result does not depend on any external checkout; pass a repository and a
judgments file to use it elsewhere.

Semble is invoked once per seed (its index is rebuilt per call, so this is slow
on a large repo); results are cached by seed identity, like `eval_parity.py`.
"""
import argparse
import json
from pathlib import Path
import statistics
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent


def seed_identity(judgment):
    return f"{judgment['file_path']}:{judgment['line']}"


def run_onesearch(binary, repo, judgment, top_k):
    proc = subprocess.run(
        [str(binary), '--root', str(repo), 'find-related', judgment['file_path'],
         str(judgment['line']), '--top-k', str(top_k), '--filter', 'code', '--json'],
        capture_output=True, text=True, check=True)
    return [row['chunk']['file_path'] for row in json.loads(proc.stdout)['results']]


def run_semble(repo, judgment, top_k):
    proc = subprocess.run(
        ['semble', 'find-related', judgment['file_path'], str(judgment['line']),
         str(repo), '-k', str(top_k), '--max-snippet-lines', '0'],
        capture_output=True, text=True, check=True)
    return [row['file_path'] for row in json.loads(proc.stdout).get('results', [])]


def first_rank(paths, expect):
    """1-based rank of the first expected file, or None when none is present."""
    for rank, path in enumerate(paths, 1):
        if path in expect:
            return rank
    return None


def coverage(paths, expect):
    return len(set(expect) & set(paths)) == len(set(expect))


def summarise(label, ranks, covered, total):
    found = [rank for rank in ranks if rank is not None]
    mrr = statistics.mean(1 / rank for rank in found) if found else 0.0
    print(f'{label:<10} first-expected: top-1 {sum(r == 1 for r in ranks):>2} | '
          f'@k {len(found):>2} | MRR {mrr:.3f} | all-expected-present {covered:>2}/{total}')
    return {'top1': sum(r == 1 for r in ranks), 'present': len(found),
            'mrr': mrr, 'all_expected_present': covered, 'total': total}


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('repo', type=Path, nargs='?', default=ROOT / 'tests/fixtures/find-related',
                    help='repository to search (default: the checked-in fixture)')
parser.add_argument('--judgments', type=Path, default=ROOT / 'tests/find-related-fixtures.json',
                    help='seed/expectation judgments (default: the fixture judgments)')
parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/onesearch')
parser.add_argument('--semble', default='semble')
parser.add_argument('--semble-cache', type=Path, help='reuse/store Semble results in a JSON cache')
parser.add_argument('--ours-only', action='store_true', help='skip Semble')
args = parser.parse_args()

repo = args.repo.expanduser().resolve()
judgments = json.loads(args.judgments.read_text())

print(f'find-related: {len(judgments)} seeds against {repo}')
rows = []
for judgment in judgments:
    top_k = judgment.get('top_k', 5)
    expect = set(judgment['expect'])
    ours = run_onesearch(args.binary, repo, judgment, top_k)

    semble = None
    if not args.ours_only:
        cache = {}
        if args.semble_cache and args.semble_cache.exists():
            cache = json.loads(args.semble_cache.read_text())
        key = f'{seed_identity(judgment)}:{top_k}'
        if key not in cache:
            cache[key] = run_semble(repo, judgment, top_k)
            if args.semble_cache:
                args.semble_cache.parent.mkdir(parents=True, exist_ok=True)
                args.semble_cache.write_text(json.dumps(cache, indent=0))
        semble = cache[key]

    rows.append({'judgment': judgment, 'ours': ours, 'semble': semble,
                 'ours_rank': first_rank(ours, expect),
                 'semble_rank': None if semble is None else first_rank(semble, expect),
                 'ours_cover': coverage(ours, expect),
                 'semble_cover': None if semble is None else coverage(semble, expect)})
    line = (f'{judgment["file_path"]}:{judgment["line"]:<4} {judgment["kind"]:<24} '
            f'ours first={rows[-1]["ours_rank"]} cover={rows[-1]["ours_cover"]}')
    if semble is not None:
        overlap = len(set(ours) & set(semble))
        line += (f' | semble first={rows[-1]["semble_rank"]} '
                 f'cover={rows[-1]["semble_cover"]} files-overlap={overlap}/{top_k}')
    print(line)

print()
summary = {'onesearch': summarise('OneSearch', [r['ours_rank'] for r in rows],
                                  sum(r['ours_cover'] for r in rows), len(rows))}
if not args.ours_only:
    summary['semble'] = summarise('Semble', [r['semble_rank'] for r in rows],
                                  sum(r['semble_cover'] for r in rows), len(rows))
    exact = sum(set(r['ours']) == set(r['semble']) for r in rows)
    top1_same = sum((r['ours'] or [None])[0] == (r['semble'] or [None])[0] for r in rows)
    mean_overlap = statistics.mean(
        len(set(r['ours']) & set(r['semble'])) / max(len(set(r['ours']) | set(r['semble'])), 1)
        for r in rows)
    print(f'\nAgreement: identical file set on {exact}/{len(rows)} seeds; '
          f'same top-1 file on {top1_same}/{len(rows)}; mean Jaccard {mean_overlap:.2f}')
    summary['agreement'] = {'identical_set': exact, 'same_top1': top1_same,
                            'mean_jaccard': mean_overlap}
print()
print(json.dumps(summary, indent=2))
