#!/usr/bin/env python3
"""Compare two eval_parity.py reports: does a change help or hurt the ranking?

Both reports must cover the same judgments. Prints aggregate ranks for each
side and lists every query whose rank moved, so a gain in one place cannot
hide a loss in another.

Usage: python3 scripts/compare_reports.py before.json after.json [before-label after-label]
"""
import statistics
import sys
import json
from pathlib import Path

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
before_path, after_path = Path(sys.argv[1]), Path(sys.argv[2])
before_label = sys.argv[3] if len(sys.argv) > 3 else before_path.stem
after_label = sys.argv[4] if len(sys.argv) > 4 else after_path.stem
def keyed(path):
    # Two judgments can share a query string, so identify them by location too.
    return {(r['path'], r['start'], r['query']): r for r in json.loads(path.read_text())}


before, after = keyed(before_path), keyed(after_path)
missing = set(before) ^ set(after)
if missing:
    raise SystemExit(f'reports cover different judgments ({len(missing)} differ)')

keys = sorted(before)
MISS = 10**6


def summary(report, label):
    ranks = [report[q]['ours'] for q in keys]
    found = [r for r in ranks if r]
    mrr = statistics.mean(1 / r for r in found) if found else 0.0
    print(f'{label:<24} retrieved {len(found):>3}/{len(keys)} | '
          f'top1 {sum(r == 1 for r in ranks):>3} | top5 {sum(r is not None and r <= 5 for r in ranks):>3} | '
          f'MRR {mrr:.3f}')


summary(before, before_label)
summary(after, after_label)

moved = [(q, before[q]['ours'], after[q]['ours']) for q in keys
         if before[q]['ours'] != after[q]['ours']]
better = [(q, b, a) for q, b, a in moved if (a or MISS) < (b or MISS)]
worse = [(q, b, a) for q, b, a in moved if (a or MISS) > (b or MISS)]
print(f'\nchanged: {len(moved)} ({len(better)} better, {len(worse)} worse)')
for title, group in (('better', better), ('worse', worse)):
    for query, b, a in sorted(group, key=lambda row: row[0]):
        print(f'  {title:<6} {str(b):>4} -> {str(a):<4} {query[:78]}')
