"""Offline checks for archived OMP contracts. No active OMP service is required."""

import argparse
import json
import sys
import zlib
from collections import Counter, defaultdict
from pathlib import Path

from history import readonly
from packet import HERE


def load_contracts():
    return json.loads((HERE / 'omp.json').read_text(encoding='utf-8'))


def lines(db, parts):
    rest = b''
    for key in json.loads(parts):
        packed, = db.execute('SELECT data FROM chunks WHERE hash=?', (key,)).fetchone()
        *complete, rest = (rest + zlib.decompress(packed)).split(b'\n')
        yield from complete
    if rest:
        yield rest


def count(db, cases):
    events = Counter()
    sources = defaultdict(set)
    files = skipped = 0
    rows = db.execute("SELECT path,parts FROM versions WHERE path LIKE '.omp/%.jsonl' "
                      "AND id IN (SELECT max(id) FROM versions GROUP BY path)")
    for path, parts in rows:
        files += 1
        for line in lines(db, parts):
            if b'toolResult' not in line or b'isError' not in line:
                continue
            try:
                record = json.loads(line)
            except ValueError:
                skipped += 1
                continue
            msg = record.get('message', {})
            if msg.get('role') != 'toolResult' or not msg.get('isError'):
                continue
            output = '\n'.join(block.get('text', '') for block in msg.get('content', [])
                               if isinstance(block, dict))
            for case in cases:
                if msg.get('toolName') == case['tool'] and case['match'] in output:
                    events[case['id']] += 1
                    sources[case['id']].add(path)
    return {'paths': files, 'malformed': skipped,
            'signals': {key: [n, len(sources[key])] for key, n in events.items()}}


def questions(cases):
    prompt = ('Offline OMP tool contract trial. Use no tools, files, or delegates. '
              'Return only a JSON object mapping each ID to its best option number, starting at 1.\n')
    return prompt + '\n'.join(json.dumps({k: c[k] for k in ('id', 'tool', 'ask', 'options')})
                              for c in cases)


def score(cases, answers):
    passed = 0
    for case in cases:
        chosen = answers.get(case['id'])
        ok = type(chosen) is int and chosen == case['want']
        passed += ok
        print('PASS' if ok else 'FAIL', case['id'])
    print(f'contract decisions {passed}/{len(cases)}')
    return passed == len(cases) == len(answers)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--archive', type=Path, help='read only the latest OMP transcript per path')
    group.add_argument('--answers', type=Path, help='grade a JSON response')
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding='utf-8')
    cases = load_contracts()
    if args.archive:
        print(json.dumps(count(readonly(args.archive), cases), indent=2, sort_keys=True))
    elif args.answers:
        raise SystemExit(0 if score(cases, json.loads(args.answers.read_text(encoding='utf-8-sig'))) else 1)
    else:
        print(questions(cases))
