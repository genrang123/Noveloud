"""Read-only local history inventory. Only aggregate counts leave this process."""

import argparse
import json
import sqlite3
import zlib
from collections import Counter, defaultdict
from datetime import UTC, datetime
from pathlib import Path

# Literal output markers, never matched against the tool request in T3.
MARKERS = {
    'group': 'error: unclosed group',
    'class': 'error: unclosed character class',
    'brace': 'error: repetition quantifier expects a valid decimal',
    'glob': 'The filename, directory name, or volume label syntax is incorrect',
    'js-string': 'SyntaxError: unexpected end of string',
    'js-regexp': 'SyntaxError: unexpected line terminator in regexp',
    'js-heredoc': "SyntaxError: Unexpected identifier 'PY'",
    'store': 'RangeError: store is full',
    'shell': 'unexpected EOF while looking for matching',
    'python': 'SyntaxError: unterminated string literal',
    'offset': 'is beyond end of file',
    'ambiguous': 'oldText must be unique',
    'stale': 'oldText must match exactly',
    'lock': 'Blocking waiting for file lock',
    'deadline': 'Command timed out after',
    'dependency': 'ModuleNotFoundError:',
    'quota': 'magpie API error (429)',
    'provider': '_unavailable',
    'missing': 'ENOENT: no such file or directory',
}


def labels(event):
    if event['status'] != 'failed':
        return
    output = (event.get('output') or (event.get('failure') or {}).get('message')
              or event.get('result') or '')
    if isinstance(output, dict):
        output = '\n'.join(part.get('text', '') for part in output.get('content', [])
                           if isinstance(part, dict))
    if not isinstance(output, str):
        return
    for name, marker in MARKERS.items():
        if marker not in output:
            continue
        if name == 'missing':
            if event.get('toolName', '').lower() != 'read':
                continue
            suffix = Path(event['input']['path']).suffix.lower()
            if event['input']['path'].lower().endswith('skill.md'):
                yield 'skill'
            elif suffix in {'.status', '.exit', '.done'}:
                yield 'marker'
            elif suffix in {'.log', '.out', '.err'}:
                yield 'log'
            else:
                yield 'other-path'
        elif name == 'provider' and 'delegate_task' not in event.get('toolName', ''):
            continue
        elif name == 'quota' and event['type'] != 'error':
            continue  # A parent often echoes its child's failure.
        elif name == 'glob' and 'rg:' not in output:
            continue
        else:
            yield name


def readonly(path):
    return sqlite3.connect(path.resolve().as_uri() + '?mode=ro', uri=True)


def t3(db, before, repo):
    projects = {k for k, p in db.execute('SELECT project_id,workspace_root FROM projection_projects')
                if Path(p) == repo}
    threads = dict(db.execute('SELECT thread_id,project_id FROM orchestration_v2_projection_threads '
                              'WHERE created_at < ?', (before,)))
    counts = Counter()
    seen = defaultdict(set)
    failures = Counter()
    rows = db.execute("SELECT thread_id,payload_json FROM orchestration_v2_projection_turn_items "
                      "WHERE status='failed' AND updated_at < ? AND type IN "
                      "('command_execution','dynamic_tool','file_change','subagent','error')", (before,))
    for thread, raw in rows:
        if thread not in threads:
            continue
        event = json.loads(raw)
        failures[event['type']] += 1
        for name in labels(event):
            for scope in (['all', 'project'] if threads[thread] in projects else ['all']):
                counts[scope, name] += 1
                seen[scope, name].add(thread)
    return {
        'before': before, 'projects': len(set(threads.values())), 'threads': len(threads),
        'project_threads': sum(p in projects for p in threads.values()), 'failed': dict(failures),
        'signals': {scope: {name: [n, len(seen[s, name])] for (s, name), n in counts.items()
                            if s == scope} for scope in ['all', 'project']},
    }


def archive(db):
    """Corroboration only. Snapshots overlap T3 and can include quoted diagnostics."""
    # '_unavailable' is only meaningful with the T3 delegate tool name.
    needles = {k: v.encode() for k, v in MARKERS.items() if k != 'provider'}
    overlap = max(map(len, needles.values())) - 1
    hits = defaultdict(set)
    versions = 0
    for path, parts in db.execute('SELECT path,parts FROM versions'):
        versions += 1
        found = hits[path]
        tail = b''
        for key in json.loads(parts):
            packed, = db.execute('SELECT data FROM chunks WHERE hash=?', (key,)).fetchone()
            data = tail + zlib.decompress(packed)
            found.update(k for k, v in needles.items() if k not in found and v in data)
            tail = data[-overlap:]
    return {'versions': versions, 'paths': len(hits),
            'paths_with_marker': dict(Counter(name for names in hits.values() for name in names))}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--t3', type=Path, help='local statev2.sqlite')
    parser.add_argument('--archive', type=Path, help='optional local history.sqlite, may take minutes')
    parser.add_argument('--before', default=datetime.now(UTC).isoformat(timespec='milliseconds').replace('+00:00', 'Z'),
                        help='exclusive T3 cutoff in UTC, e.g. 2026-12-29T20:53:35.658Z')
    args = parser.parse_args()
    if not args.t3 and not args.archive:
        parser.error('provide --t3 or --archive')
    result = {}
    if args.t3:
        result['t3'] = t3(readonly(args.t3), args.before, Path(__file__).resolve().parents[3])
    if args.archive:
        result['archive'] = archive(readonly(args.archive))
    print(json.dumps(result, indent=2, sort_keys=True))
