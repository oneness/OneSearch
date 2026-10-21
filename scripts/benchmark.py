#!/usr/bin/env python3
"""Wall-clock CLI timing on a disposable cache; never clears the user's cache.

Outputs JSON aggregates only. Warm process times include CLI startup, index
load/reconstruction and the first query embedding. Code/search commands will
read the target repo; they do not modify it.

Benchmarks the release build by default. A debug binary is ~10x slower and
produces numbers that describe the compiler, not the tool, so a debug path is
rejected unless `--allow-debug` is passed explicitly.
"""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

p = argparse.ArgumentParser()
p.add_argument('repo', type=Path)
p.add_argument('--binary', type=Path, default=Path('target/release/onesearch'),
               help='default is the release build; a debug binary is ~10x slower '
                    'and reports latency that belongs to the compiler')
p.add_argument('--allow-debug', action='store_true',
               help='benchmark a debug binary anyway, knowing the numbers are inflated')
p.add_argument('--runs', type=int, default=10)
p.add_argument('--query', default='ToolRegistry')
a = p.parse_args()
if a.runs < 2:
    p.error('--runs must be >= 2 to compute percentiles')
repo, binary = a.repo.expanduser().resolve(), a.binary.expanduser().resolve()
if not binary.is_file():
    p.error(f'{binary} missing; run cargo build first')
if 'debug' in binary.parts and not a.allow_debug:
    p.error(f'{binary} is a debug build, which is ~10x slower than release and '
            'would report inflated latency; run `cargo build --release`, or pass '
            '--allow-debug to measure it deliberately')

def command(env, *args):
    start = time.perf_counter()
    proc = subprocess.run([str(binary), '--repo-dir', str(repo), *args],
                          env=env, capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    return (time.perf_counter()-start)*1000, proc.stdout

def summary(times):
    return {'min_ms': round(min(times),2), 'median_ms': round(statistics.median(times),2),
            'p95_ms': round(sorted(times)[int(0.95*(len(times)-1))],2),
            'max_ms': round(max(times),2)}

with tempfile.TemporaryDirectory(prefix='onesearch-bench-') as cache:
    env = os.environ.copy()
    env['ONELOOP_SEARCH_CACHE_DIR'] = cache
    cold, details = command(env, 'index')
    warm = [command(env, 'index')[0] for _ in range(a.runs)]
    search = [command(env, 'search', a.query, '--filter', 'code', '--top-k','5')[0] for _ in range(a.runs)]
    print(json.dumps({'repo': str(repo), 'cold_index_ms': round(cold,2),
                      'cold_index_details': details.strip(),
                      'warm_index': summary(warm), 'warm_search': summary(search),
                      'runs': a.runs, 'query': a.query}, indent=2))
