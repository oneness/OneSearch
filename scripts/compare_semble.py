#!/usr/bin/env python3
"""Compare Semble against the checked-in code-only relevance judgments.

Semble writes its own cache; it does not index OneLoop's private session logs.
OneSearch baseline is reported by `TEST_REPO=... cargo test --test baseline -- --nocapture`.
"""
import argparse
import json
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument('repo', type=Path)
parser.add_argument('--suite', choices=['oneloop','oneswitch','voicetotext'], default='oneloop')
args = parser.parse_args()
repo = args.repo.expanduser().resolve()
case_file = {'oneloop': 'baseline.json', 'oneswitch': 'baseline-oneswitch.json', 'voicetotext': 'baseline-voicetotext.json'}[args.suite]
ROOT = Path(__file__).resolve().parent.parent
cases = json.loads((ROOT / 'tests' / case_file).read_text())
top1 = top5 = any1 = any5 = 0


def answer_spans():
    """Resolve every judgment to its full answer span with the Rust rule:
    enclosing definition plus attached doc comment (innermost definition)."""
    targets = [t for case in cases for t in [case] + case.get('alternatives', [])]
    payload = ''.join(json.dumps({'path': str(repo / t['expected_path']),
                                  'line': t['line'], 'innermost': True}) + '\n'
                      for t in targets)
    proc = subprocess.run([str(ROOT / 'target/debug/examples/enclosing')], input=payload,
                          text=True, capture_output=True, check=True)
    spans = {}
    for t, out in zip(targets, proc.stdout.splitlines()):
        entry = json.loads(out)
        if 'error' in entry:
            raise SystemExit(f"cannot read {entry['path']}: {entry['error']}")
        spans[(t['expected_path'], t['line'])] = (entry['start'], entry['end'])
    return spans


spans = answer_spans()
for case in cases:
    start = time.monotonic()
    proc = subprocess.run(['semble', 'search', case['query'], str(repo), '-k', '5', '--max-snippet-lines', '0'], capture_output=True, text=True)
    if proc.returncode:
        raise SystemExit(f"semble failed for {case['query']}: {proc.stderr}")
    data = json.loads(proc.stdout)
    if 'results' not in data:
        raise SystemExit(f"unexpected Semble response: {proc.stdout[:500]}")
    def matches(hit, target):
        if hit['file_path'] != target['expected_path']:
            return False
        start, end = spans[(target['expected_path'], target['line'])]
        return hit['start_line'] <= end and hit['end_line'] >= start
    rank = next((i for i, hit in enumerate(data['results'], 1) if matches(hit, case)), None)
    acceptable = next((i for i, hit in enumerate(data['results'], 1) if matches(hit, case) or any(matches(hit, alt) for alt in case.get('alternatives', []))), None)
    top1 += rank == 1
    top5 += rank is not None and rank <= 5
    any1 += acceptable == 1
    any5 += acceptable is not None and acceptable <= 5
    print(f"{case['query']:<40} target {case['expected_path']}:{case['line']} primary {rank} acceptable {acceptable} [{time.monotonic() - start:.2f}s]", flush=True)
print(f'Semble PRIMARY TOTAL: {top1}/{len(cases)} at 1; {top5}/{len(cases)} at 5')
print(f'Semble ACCEPTABLE TOTAL: {any1}/{len(cases)} at 1; {any5}/{len(cases)} at 5')
