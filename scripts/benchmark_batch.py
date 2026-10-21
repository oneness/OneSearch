#!/usr/bin/env python3
"""In-process latency: many queries through one process, using the `batch`
command. Reports the first-query (model warm-up) time and the steady-state
distribution. Uses a disposable cache and never clears the user's cache.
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
p.add_argument('--binary', type=Path, default=Path('target/debug/onesearch'))
p.add_argument('--repeats', type=int, default=25)
p.add_argument('--top-k', type=int, default=5)
a = p.parse_args()
repo, binary = a.repo.expanduser().resolve(), a.binary.expanduser().resolve()
if not binary.is_file():
    p.error(f'{binary} missing; run cargo build first')

queries = ['ToolRegistry', 'where are builtin tools registered', 'how are sessions loaded',
           'how is system prompt built', 'resolve_path', 'format_tool_call',
           'first_line', 'ToolResult']
payload = '\n'.join(queries * a.repeats) + '\n'
with tempfile.TemporaryDirectory(prefix='onesearch-batch-') as cache:
    env = os.environ.copy()
    env['ONELOOP_SEARCH_CACHE_DIR'] = cache
    index = subprocess.run([str(binary), '--repo-dir', str(repo), 'index'], env=env,
                           capture_output=True, text=True, check=True)
    started = time.perf_counter()
    proc = subprocess.run([str(binary), '--repo-dir', str(repo), 'batch', '--filter', 'code',
                           '--top-k', str(a.top_k), '--timing'], input=payload, env=env,
                          capture_output=True, text=True, check=True)
    wall = (time.perf_counter() - started) * 1000
    times = [float(line.split('ms\t')[0]) for line in proc.stderr.splitlines() if 'ms\t' in line]
assert times, 'no timing lines; is --timing supported?'
first, rest = times[0], times[1:]
print(json.dumps({
    'repo': str(repo), 'queries': len(times), 'top_k': a.top_k,
    'wall_ms': round(wall, 1),
    'first_query_ms': round(first, 2),
    'warm_ms': {'min': round(min(rest), 2), 'median': round(statistics.median(rest), 2),
                'p95': round(sorted(rest)[int(0.95 * (len(rest) - 1))], 2), 'max': round(max(rest), 2)},
    'index_summary': index.stdout.strip(),
}, indent=2))
