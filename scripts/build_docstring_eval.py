#!/usr/bin/env python3
"""Build a neutral NL evaluation mechanically from a repository's own docs.

Queries are the first sentence of a doc comment attached to a declaration; the
answer is that declaration's enclosing span. Nothing here consults search
output, so the set cannot be biased toward either system. Verbatim docstrings
mean lexical overlap is possible (as in CodeSearchNet-style tasks); the
`mentions_name` flag records whether the query also names its answer.

Usage: python3 scripts/build_docstring_eval.py <repo> --limit 200 -o /tmp/eval-<repo>.json
"""
import argparse
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
EXTS = {'.ts': 'ts', '.tsx': 'tsx', '.rs': 'rs', '.py': 'py',
        '.js': 'js', '.mjs': 'js', '.jsx': 'js', '.swift': 'swift'}
TS_DECL = re.compile(
    r'^(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?'
    r'(?:function\s*\*?|class|interface|type|enum|const|let)\s+([A-Za-z_$][\w$]*)')
RUST_DECL = re.compile(r'^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?'
                       r'(?:fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_]\w*)')
PY_DECL = re.compile(r'^(?:async\s+)?(?:def|class)\s+([A-Za-z_]\w*)')
JS_DECL = re.compile(
    r'^(?:export\s+)?(?:default\s+)?(?:async\s+)?'
    r'(?:function\s*\*?|class|const|let|var)\s+([A-Za-z_$][\w$]*)')
SWIFT_DECL = re.compile(
    r'^(?:(?:public|private|internal|fileprivate|open|final|static|class)\s+)*'
    r'(?:func|class|struct|enum|protocol|extension|actor|typealias)\s+([A-Za-z_]\w*)')
TEST_FILE = re.compile(r'\.(test|spec|stories)\.[jt]sx?$')
WORD = re.compile(r'[A-Za-z_][A-Za-z0-9_]*')
# Comment blocks that document the file rather than a declaration: licence
# headers and generated-file banners make meaningless queries.
_BOILERPLATE = re.compile(
    r'copyright|spdx|licen[cs]e|all rights reserved|permission is hereby|'
    r'without warranty|do not edit|@generated|code generated',
    re.IGNORECASE)


def strip_comment(line):
    line = line.strip()
    for prefix in ('/**', '/*', '*', '///', '//!', '//', '#'):
        if line.startswith(prefix):
            line = line[len(prefix):]
    return line.strip(' */').strip()


def first_sentence(text):
    text = ' '.join(text.split())
    if not text:
        return ''
    parts = re.split(r'(?<=[.!?])\s', text, maxsplit=1)
    return parts[0].strip()


def candidates(path, limit_per_file=40):
    """Yield (sentence, declaration_line, name, first_comment_line).

    The comment line matters: the query is the comment, so the answer must
    include the comment. Otherwise a search engine that returns the documented
    declaration *with its documentation* would be scored as a miss."""
    language = EXTS[path.suffix]
    declaration = {'ts': TS_DECL, 'tsx': TS_DECL, 'rs': RUST_DECL, 'py': PY_DECL,
                   'js': JS_DECL, 'swift': SWIFT_DECL}[language]
    lines = path.read_text(errors='ignore').splitlines()
    found = []
    comment = []
    comment_start = 0
    for number, line in enumerate(lines, 1):
        stripped = line.strip()
        if not stripped:
            if comment:
                continue
            comment = []
            comment_start = 0
            continue
        if stripped.startswith(('#', '//', '/*', '*')) and not stripped.startswith('/*!'):
            if not comment:
                comment_start = number
            comment.append(strip_comment(line))
            continue
        match = declaration.match(stripped)
        if match and comment:
            text = first_sentence(' '.join(part for part in comment if part))
            words = WORD.findall(text)
            if (len(text) >= 40 and len(words) >= 6 and any(c.isalpha() for c in text)
                    and not _BOILERPLATE.search(text)):
                found.append((text, number, match.group(1), comment_start))
                if len(found) >= limit_per_file:
                    return found
        comment = []
        comment_start = 0
    return found


parser = argparse.ArgumentParser()
parser.add_argument('repo', type=Path)
parser.add_argument('--limit', type=int, default=200)
parser.add_argument('-o', '--output', type=Path, required=True)
args = parser.parse_args()
repo = args.repo.expanduser().resolve()

_SKIP = ('node_modules', 'dist', 'build', '.next', 'coverage', '__tests__',
         '.design-sync', 'fixtures', '__mocks__', 'e2e', '/test/', 'storybook')
tracked = subprocess.run(['git', '-C', str(repo), 'ls-files'], capture_output=True, text=True, check=True).stdout.split()
entries = []
for relative in tracked:
    path = repo / relative
    if path.suffix not in EXTS or not path.is_file() or any(s in relative for s in _SKIP):
        continue
    for text, number, name, comment_start in candidates(path):
        entries.append({'query': text, 'path': relative, 'line': number, 'name': name,
                        'comment_start': comment_start})

# Evenly spread across the (path-sorted) repository instead of taking only the
# alphabetically first files, which would over-represent one top-level module.
entries.sort(key=lambda e: (e['path'], e['line']))
if len(entries) > args.limit:
    step = len(entries) / args.limit
    entries = [entries[int(i * step)] for i in range(args.limit)]

# Resolve each answer to its enclosing definition span (innermost) so the
# judgment is about the right function/class, not one line of it.
payload = ''.join(json.dumps({'path': str(repo / e['path']), 'line': e['line'],
                              'innermost': True}) + '\n' for e in entries)
proc = subprocess.run([str(ROOT / 'target/debug/examples/enclosing')], input=payload,
                      text=True, capture_output=True, check=True)
spans = [json.loads(out) for out in proc.stdout.splitlines()]
assert len(spans) == len(entries), 'span/entry count mismatch'

for entry, span in zip(entries, spans):
    if 'error' in span:
        entry['start'] = entry['end'] = entry['line']
    else:
        entry['start'], entry['end'] = span['start'], span['end']
    # The query is the documentation, so a hit must be able to include it.
    entry['start'] = min(entry['start'], entry['comment_start'])
    entry['span_lines'] = entry['end'] - entry['start'] + 1
    entry['mentions_name'] = entry['name'].lower() in entry['query'].lower()

# Keep only judgments whose answer is a real multi-line definition outside
# test files: test-file answers are affected by path penalties and make the
# benchmark about priors rather than about description matching.
entries = [e for e in entries
           if e['span_lines'] >= 2 and not TEST_FILE.search(e['path'])]

args.output.write_text(json.dumps(entries, indent=2) + '\n')
named = sum(1 for e in entries if e['mentions_name'])
spans = sorted(e['span_lines'] for e in entries)
print(f'{len(entries)} queries from {repo} -> {args.output}')
print(f'  {named} mention their identifier; median answer span {spans[len(spans)//2]} lines')
if entries:
    first = entries[0]
    print(f'  sample: {first["query"][:88]!r} -> {first["path"]}:{first["start"]}-{first["end"]}')
