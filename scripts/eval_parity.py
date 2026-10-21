#!/usr/bin/env python3
"""Compare OneSearch and Semble on a deterministic doc-comment retrieval sample.

Builds at most 75 judgments from tracked source files, runs both engines on the
same queries, and reports overlap-based ranks. Requires the release `enclosing`
example and (unless --ours-only) Semble on PATH.
"""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
EXTS = {'.ts': 'ts', '.tsx': 'tsx', '.rs': 'rs', '.py': 'py',
        '.js': 'js', '.mjs': 'js', '.jsx': 'js', '.swift': 'swift'}
DECLARATIONS = {
    'ts': re.compile(r'^(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?(?:function\s*\*?|class|interface|type|enum|const|let)\s+([A-Za-z_$][\w$]*)'),
    'rs': re.compile(r'^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_]\w*)'),
    'py': re.compile(r'^(?:async\s+)?(?:def|class)\s+([A-Za-z_]\w*)'),
    'js': re.compile(r'^(?:export\s+)?(?:default\s+)?(?:async\s+)?(?:function\s*\*?|class|const|let|var)\s+([A-Za-z_$][\w$]*)'),
    'swift': re.compile(r'^(?:(?:public|private|internal|fileprivate|open|final|static|class)\s+)*(?:func|class|struct|enum|protocol|extension|actor|typealias)\s+([A-Za-z_]\w*)'),
}
WORD = re.compile(r'[A-Za-z_][A-Za-z0-9_]*')
BOILERPLATE = re.compile(r'copyright|spdx|licen[cs]e|all rights reserved|permission is hereby|without warranty|do not edit|@generated|code generated', re.I)
SKIP = ('node_modules', 'dist', 'build', '.next', 'coverage', '__tests__', '.design-sync', 'fixtures', '__mocks__', 'e2e', '/test/', 'storybook')


def clean_comment(line):
    line = line.strip()
    for prefix in ('/**', '/*', '*', '///', '//!', '//', '#'):
        if line.startswith(prefix):
            line = line[len(prefix):]
    return line.strip(' */').strip()


def first_sentence(text):
    return re.split(r'(?<=[.!?])\s', ' '.join(text.split()), maxsplit=1)[0].strip()


def file_candidates(path, max_per_file=40):
    language = 'ts' if path.suffix == '.tsx' else 'js' if path.suffix in ('.mjs', '.jsx') else EXTS[path.suffix]
    declaration = DECLARATIONS[language]
    lines = path.read_text(errors='ignore').splitlines()
    comments, comment_start, found = [], 0, []
    for number, line in enumerate(lines, 1):
        stripped = line.strip()
        if not stripped:
            if not comments:
                comment_start = 0
            continue
        if stripped.startswith(('#', '//', '/*', '*')) and not stripped.startswith('/*!'):
            if not comments:
                comment_start = number
            comments.append(clean_comment(line))
            continue
        match = declaration.match(stripped)
        if match and comments:
            text = first_sentence(' '.join(part for part in comments if part))
            if len(text) >= 40 and len(WORD.findall(text)) >= 6 and not BOILERPLATE.search(text):
                found.append((text, number, match.group(1), comment_start))
                if len(found) >= max_per_file:
                    break
        comments, comment_start = [], 0
    return found


def build_judgments(repo, limit):
    tracked = subprocess.run(['git', '-C', str(repo), 'ls-files', '-z'], capture_output=True, check=True).stdout.split(b'\0')
    entries = []
    for raw in tracked:
        if not raw:
            continue
        relative = os.fsdecode(raw)
        path = repo / relative
        if path.suffix not in EXTS or not path.is_file() or any(part in relative for part in SKIP):
            continue
        for query, line, name, comment_start in file_candidates(path):
            entries.append({'query': query, 'path': relative, 'line': line, 'name': name,
                            'comment_start': comment_start})
    entries.sort(key=lambda e: (e['path'], e['line']))
    if len(entries) > limit:
        step = len(entries) / limit
        entries = [entries[int(i * step)] for i in range(limit)]
    payload = ''.join(json.dumps({'path': str(repo / e['path']), 'line': e['line'], 'innermost': True}) + '\n' for e in entries)
    enclosing = ROOT / 'target/release/examples/enclosing'
    proc = subprocess.run([str(enclosing)], input=payload, text=True, capture_output=True, check=True)
    spans = [json.loads(row) for row in proc.stdout.splitlines()]
    if len(spans) != len(entries):
        raise RuntimeError(f'enclosing returned {len(spans)} spans for {len(entries)} targets')
    result = []
    for entry, span in zip(entries, spans):
        if 'error' in span:
            continue
        entry['start'] = min(span['start'], entry['comment_start'])
        entry['end'] = span['end']
        entry['mentions_name'] = entry['name'].lower() in entry['query'].lower()
        if entry['end'] > entry['start'] and not re.search(r'\.(test|spec|stories)\.[jt]sx?$', entry['path']):
            result.append(entry)
    return result


def identity(entry):
    return f"{entry['path']}:{entry['start']}:{entry['end']}:{entry['query']}"


def hit(candidate, entry, strict):
    if candidate.get('file_path') != entry['path']:
        return False
    if strict:
        return candidate['start_line'] <= entry['line'] <= candidate['end_line']
    return candidate['start_line'] <= entry['end'] and candidate['end_line'] >= entry['start']


def rank(hits, entry, strict):
    return next((i for i, candidate in enumerate(hits, 1) if hit(candidate, entry, strict)), None)


def stats(label, ranks, total, depth):
    found = [value for value in ranks if value is not None]
    mrr = statistics.mean(1 / value for value in found) if found else 0.0
    print(f'{label:<10} retrieved {len(found):>2}/{total} | top1 {sum(r == 1 for r in ranks):>2} | '
          f'top5 {sum(r is not None and r <= 5 for r in ranks):>2} | top{depth} {len(found):>2} | MRR {mrr:.3f}')
    return {'retrieved': len(found), 'top1': sum(r == 1 for r in ranks),
            'top5': sum(r is not None and r <= 5 for r in ranks), 'mrr': mrr}


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('repo', type=Path)
parser.add_argument('--limit', type=int, default=75, help='maximum deterministic judgments (default: 75)')
parser.add_argument('--depth', type=int, default=10)
parser.add_argument('--binary', type=Path, default=ROOT / 'target/release/onesearch')
parser.add_argument('--strict', action='store_true', help='require the judged declaration line, not answer-span overlap')
parser.add_argument('--ours-only', action='store_true', help='skip Semble (for quick local checks)')
parser.add_argument('--label', default='current')
parser.add_argument('--report', type=Path, help='write per-judgment ranks for later comparison')
parser.add_argument('--semble-cache', type=Path, help='reuse/store Semble results in a JSON cache')
args = parser.parse_args()
if args.limit < 1 or args.depth < 1:
    parser.error('--limit and --depth must be positive')
repo = args.repo.expanduser().resolve()
entries = build_judgments(repo, args.limit)
if not entries:
    raise SystemExit('no eligible documented declarations found; check repository/language coverage')
print(f'Benchmark: {len(entries)} judgments from {repo} (limit {args.limit}; '
      f'{sum(e["mentions_name"] for e in entries)} mention answer name)')

env = os.environ.copy()
if not env.get('ONELOOP_SEARCH_CACHE_DIR'):
    env.pop('ONELOOP_SEARCH_CACHE_DIR', None)
payload = ''.join(e['query'] + '\n' for e in entries)
start = time.perf_counter()
ours = subprocess.run([str(args.binary), '--repo-dir', str(repo), 'batch', '--filter', 'code',
                       '--top-k', str(args.depth), '--json'], input=payload, text=True,
                      capture_output=True, check=True, env=env)
ours_time = time.perf_counter() - start
ours_lines = ours.stdout.splitlines()
if len(ours_lines) != len(entries):
    raise SystemExit(f'OneSearch returned {len(ours_lines)} results for {len(entries)} judgments')
ours_hits = [[row['result']['chunk'] for row in json.loads(line)['results']] for line in ours_lines]
ours_ranks = [rank(hits, entry, args.strict) for hits, entry in zip(ours_hits, entries)]

semble_ranks = [None] * len(entries)
semble_time = 0.0
if not args.ours_only:
    cached = {}
    cache_path = args.semble_cache
    if cache_path and cache_path.exists():
        cached = json.loads(cache_path.read_text())
    missing = [(i, e) for i, e in enumerate(entries) if identity(e) not in cached]
    start = time.perf_counter()
    for n, (i, entry) in enumerate(missing, 1):
        print(f'  Semble {n}/{len(missing)}', file=sys.stderr, end='\r', flush=True)
        proc = subprocess.run(['semble', 'search', entry['query'], str(repo), '-k', str(args.depth),
                               '--max-snippet-lines', '0'], capture_output=True, text=True, check=True)
        cached[identity(entry)] = json.loads(proc.stdout)['results']
    semble_time = time.perf_counter() - start
    if cache_path:
        cache_path.parent.mkdir(parents=True, exist_ok=True)
        cache_path.write_text(json.dumps(cached))
    semble_ranks = [rank(cached[identity(e)], e, args.strict) for e in entries]

print(f'\n== {args.label} / all ({len(entries)} judgments, depth {args.depth}, '
      f'{"strict" if args.strict else "span-overlap"})')
summary = {'onesearch': stats('OneSearch', ours_ranks, len(entries), args.depth), 'count': len(entries)}
if not args.ours_only:
    summary['semble'] = stats('Semble', semble_ranks, len(entries), args.depth)
for label, subset in [('names-answer', [i for i, e in enumerate(entries) if e['mentions_name']]),
                      ('no-name', [i for i, e in enumerate(entries) if not e['mentions_name']])]:
    if subset:
        print(f'\n{label} ({len(subset)})')
        stats('OneSearch', [ours_ranks[i] for i in subset], len(subset), args.depth)
        if not args.ours_only:
            stats('Semble', [semble_ranks[i] for i in subset], len(subset), args.depth)
if args.report:
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps([{'id': identity(e), 'query': e['query'], 'path': e['path'],
                                       'start': e['start'], 'end': e['end'],
                                       'mentions_name': e['mentions_name'],
                                       'onesearch': ours_ranks[i], 'semble': semble_ranks[i]}
                                      for i, e in enumerate(entries)], indent=2) + '\n')
print(f'\nwall: OneSearch {ours_time:.1f}s; Semble {semble_time:.1f}s')
