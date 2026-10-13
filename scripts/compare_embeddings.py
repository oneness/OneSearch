#!/usr/bin/env python3
"""Compare Rust Model2Vec with installed Semble on a few non-private inputs.

Finds the installed Semble wrapper's interpreter and Python deps, without
changing OneSearch's runtime dependencies. This script is diagnostic only.
"""
import ast
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess

wrapper = Path(shutil.which('semble') or '').resolve().parent / '.semble-wrapped'
if not wrapper.is_file():
    raise SystemExit('semble must be on PATH')
source = wrapper.read_text()
interpreter = source.splitlines()[0].removeprefix('#!')
match = re.search(r'functools.reduce\(lambda k, p: site.addsitedir\(p, k\), (\[.*?\]), site._init_pathinfo\(\)\)', source, re.S)
if not match:
    raise SystemExit('unsupported Semble Nix wrapper; cannot locate its Python dependencies')
paths = ast.literal_eval(match.group(1))
# Neutral inputs: two questions and four short code snippets, so the
# comparison does not depend on any particular checkout.
texts = [
    'how many retries does the client allow',
    'where are the settings loaded',
    'how are HTTP requests executed',
    'pub fn retry_count(attempts: u16) -> Option<u16> { attempts.checked_add(1) }',
    'pub fn load(path: &Path) -> Result<Settings, String> { fs::read_to_string(path)? }',
    'pub fn execute(request: Request) -> Result<String, Error> { client.send(request) }',
]
py = '''import json,sys
import numpy as np
from model2vec import StaticModel
model = StaticModel.from_pretrained("minishlab/potion-code-16M-v2")
for line in sys.stdin:
    print(json.dumps(model.encode([json.loads(line)])[0].tolist()), flush=True)
'''
env = os.environ.copy()
env['PYTHONPATH'] = os.pathsep.join(paths)
payload = ''.join(json.dumps(x) + '\n' for x in texts)
python = subprocess.run([interpreter, '-c', py], input=payload, text=True, capture_output=True, env=env, check=True)
rust = subprocess.run(['cargo', 'run', '--quiet', '--example', 'embed_compare'], input=payload, text=True, capture_output=True, check=True)
for text, p, r in zip(texts, python.stdout.splitlines(), rust.stdout.splitlines(), strict=True):
    a, b = json.loads(p), json.loads(r)
    dot = sum(x*y for x,y in zip(a,b))
    cos = dot / (math.sqrt(sum(x*x for x in a))*math.sqrt(sum(x*x for x in b)))
    print(f'{len(a)} dims cosine={cos:.8f} max_abs={max(abs(x-y) for x,y in zip(a,b)):.7f} {text[:65]}')
