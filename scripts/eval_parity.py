#!/usr/bin/env python3
"""Measure OneSearch and Semble on a neutral, mechanically built query set.

The evaluation file is produced by build_docstring_eval.py: each judgment is
"retrieve the declaration whose own documentation says this", with the answer
being that declaration's enclosing line span. A result counts as a hit when it
overlaps the answer span, so chunk-boundary differences between the two systems
do not decide the outcome.

Usage: python3 scripts/eval_parity.py <repo> /tmp/eval-<repo>.json
"""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser()
parser.add_argument('repo', type=Path)
parser.add_argument('eval_file', type=Path)
parser.add_argument('--depth', type=int, default=10)
parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/onesearch')
parser.add_argument('--semble-cache', type=Path,
                    help='Reuse/store Semble results here instead of re-querying')
parser.add_argument('--strict', action='store_true',
                    help='Count a hit only when the result contains the judged line '
                         'itself, not merely the enclosing span (guards against small '
                         'chunks scoring by covering a fragment)')
parser.add_argument('--ours-only', action='store_true',
                    help='Skip Semble entirely; for comparing OneSearch configurations')
parser.add_argument('--label', default='onesearch', help='Name for this variant')
parser.add_argument('--report', type=Path, help='Write per-query ranks as JSON')
args = parser.parse_args()

repo = args.repo.expanduser().resolve()
entries = json.loads(args.eval_file.read_text())


def hit(candidate, entry):
    path = candidate['file_path'].removeprefix('code/')
    if path != entry['path']:
        return False
    if args.strict:
        return candidate['start_line'] <= entry['line'] <= candidate['end_line']
    return (candidate['start_line'] <= entry['end']
            and candidate['end_line'] >= entry['start'])


def first_hit(hits, entry):
    for i, candidate in enumerate(hits, 1):
        if hit(candidate, entry):
            return i
    return None


env = os.environ.copy()
# Never inherit an empty value: that would put cache files in the cwd.
if not env.get('ONELOOP_SEARCH_CACHE_DIR'):
    env.pop('ONELOOP_SEARCH_CACHE_DIR', None)
payload = ''.join(e['query'] + '\n' for e in entries)
started = time.perf_counter()
proc = subprocess.run(
    [str(args.binary), '--root', str(repo), 'batch', '--filter', 'code',
     '--top-k', str(args.depth), '--json'], input=payload, text=True,
    capture_output=True, check=True, env=env)
ours_time = time.perf_counter() - started
# Pair answers with judgments by position: the batch replies one line per query
# in order, and two judgments can legitimately share a query string.
lines = proc.stdout.splitlines()
if len(lines) != len(entries):
    raise SystemExit(f'expected {len(entries)} answers, got {len(lines)}')
ours_hits = [[r['result']['chunk'] for r in json.loads(line)['results']] for line in lines]
ours_ranks = [first_hit(ours_hits[i], entry) for i, entry in enumerate(entries)]

if args.ours_only:
    semble_by_index = [[] for _ in entries]
    semble_time = 0.0
elif args.semble_cache and args.semble_cache.exists():
    semble = json.loads(args.semble_cache.read_text())
    semble_by_index = [semble[entry['query']] for entry in entries]
    semble_time = 0.0
    print(f'reusing Semble cache {args.semble_cache}', file=__import__('sys').stderr)
else:
    started = time.perf_counter()
    semble = {}
    for index, entry in enumerate(entries, 1):
        print(f'  semble {index}/{len(entries)}', file=__import__('sys').stderr, end='\r', flush=True)
        results = json.loads(subprocess.run(
            ['semble', 'search', entry['query'], str(repo), '-k', str(args.depth),
             '--max-snippet-lines', '0'], capture_output=True, text=True, check=True).stdout)['results']
        semble[entry['query']] = results
    semble_by_index = [semble[entry['query']] for entry in entries]
    semble_time = time.perf_counter() - started
    if args.semble_cache:
        args.semble_cache.write_text(json.dumps(semble))


def report(name, ranks, total):
    found = [r for r in ranks if r is not None]
    mrr = statistics.mean(1 / r for r in ranks if r is not None) if found else 0.0
    print(f'{name:<7} {len(found)}/{total} retrieved | '
          f'top1 {sum(r == 1 for r in ranks)} | top5 {sum(r is not None and r <= 5 for r in ranks)} | '
          f'top{args.depth} {len(found)} | MRR {mrr:.3f}')
    return {'retrieved': len(found), 'top1': sum(r == 1 for r in ranks),
            'top5': sum(r is not None and r <= 5 for r in ranks), 'mrr': mrr}


semble_ranks = [first_hit(semble_by_index[i], entry) for i, entry in enumerate(entries)]

if args.report:
    rows = [{'query': e['query'], 'path': e['path'], 'start': e['start'], 'end': e['end'],
             'mentions_name': e['mentions_name'],
             'ours': ours_ranks[i], 'semble': semble_ranks[i]}
            for i, e in enumerate(entries)]
    args.report.write_text(json.dumps(rows, indent=2) + '\n')

summary = {}
groups = [('all', [i for i in range(len(entries))]),
          ('names-answer', [i for i, e in enumerate(entries) if e['mentions_name']]),
          ('no-name', [i for i, e in enumerate(entries) if not e['mentions_name']])]
for label, indices in groups:
    print(f'\n== {args.label} / {label} ({len(indices)} queries, depth {args.depth})')
    summary[label] = {
        'onesearch': report('ours', [ours_ranks[i] for i in indices], len(indices)),
        'count': len(indices)}
    if not args.ours_only:
        summary[label]['semble'] = report(
            'semble', [semble_ranks[i] for i in indices], len(indices))
print(f'\nwall: ours {ours_time:.1f}s (one process, {len(entries)} queries), '
      f'semble {semble_time:.1f}s ({semble_time / len(entries):.2f}s/query)')
print(json.dumps(summary, indent=2))
