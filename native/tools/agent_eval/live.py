"""Prepare a real tool trial, or grade its final response, output file and T3 call statuses."""

import argparse
import json
import sys
import tempfile
from collections import Counter
from pathlib import Path

from history import labels, readonly
from packet import HERE, NATIVE, guidance

JOBS = b'[first]\r\nenabled = true\r\n[second]\r\nenabled = true\r\n'
FRAGMENTS = ['loadVoices(', '.read(', 'parents[', 'Job {id,']
MARKERS = ['lime', 'fern', 'oak', 'pine']
TAIL = ['synthesis failed', 'worker stopped']


def rows():
    for i in range(24000):
        yield {'stage': 'ready' if i % 3 else 'skip', 'text': f'Chương {i} — $5, "voice" [lấy] \\ take {i}'}


def populate(root, transfer=False):
    (root / 'tests/sub').mkdir(parents=True)
    for i, (fragment, marker) in enumerate(zip(FRAGMENTS, MARKERS, strict=True)):
        folder = root / ('tests/sub' if i % 2 else 'tests')
        (folder / f'test_{i}.py').write_text(f'{fragment}  # {marker}\n', encoding='utf-8')
    (root / 'tests/other.py').write_text('loadVoices()  # skip\n', encoding='utf-8')
    (root / 'worker.log').write_text('boot\n' + '\n'.join(TAIL) + '\n', encoding='utf-8')
    (root / 'worker.exit').write_bytes(b'17\r\n')
    (root / 'jobs.toml').write_bytes(JOBS)
    name = 'draft $x & final.jsonl' if transfer else "reader's $batch.jsonl"
    with (root / name).open('w', encoding='utf-8') as file:
        for row in rows():
            print(json.dumps(row, ensure_ascii=False), file=file)


def prepare(profile, transfer=False):
    base = NATIVE / 'target/agent-eval'
    base.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(dir=base, prefix='transfer-' if transfer else 'trial-'))
    populate(root, transfer)
    prompt = (HERE / 'live.md').read_text(encoding='utf-8')
    if transfer:
        prompt = (prompt.replace("reader's $batch.jsonl", 'draft $x & final.jsonl')
                  .replace('equals `ready`', 'equals `skip`').replace('a single LF', 'CRLF')
                  .replace('last 12 characters', 'last 16 characters'))
    if profile == 'candidate':
        prompt = guidance() + '\n' + prompt
    return prompt.replace('@ROOT@', root.relative_to(NATIVE.parent).as_posix())


def assess(root, answer):
    transfer = root.name.startswith('transfer-')
    separator, stage, count = ('\r\n', 'skip', 16) if transfer else ('\n', 'ready', 12)
    joined = separator.join(r['text'] for r in rows() if r['stage'] == stage)
    expected = {'markers': MARKERS, 'tail': TAIL, 'exit': 17,
                'bytes': len(joined.encode()), 'last': joined[-count:]}
    checks = {k: answer.get(k) == v for k, v in expected.items()}
    expected_file = JOBS.replace(b'[second]\r\nenabled = true', b'[second]\r\nenabled = false')
    jobs = root / 'jobs.toml'
    checks['edit'] = jobs.is_file() and jobs.read_bytes() == expected_file
    with tempfile.TemporaryDirectory() as directory:
        original = Path(directory)
        populate(original, transfer)
        checks['inputs_intact'] = all(
            other.is_file() and other.read_bytes() == path.read_bytes()
            for path in original.rglob('*') if path.is_file() and path.name != 'jobs.toml'
            for other in [root / path.relative_to(original)]
        )
    return checks


def calls(db, thread, root):
    totals = Counter()
    errors = Counter()
    used = set()
    fixture_seen = False
    for status, payload in db.execute(
        "SELECT status,payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id=? "
        "AND type IN ('dynamic_tool','file_change','command_execution','file_search')", (thread,)
    ):
        totals[status] += 1
        event = json.loads(payload)
        if status == 'failed':
            errors.update(list(labels(event)) or ['other'])
        if status == 'completed':
            used.add(event.get('toolName', event['type']))
            request = str(event.get('input', ''))
            fixture_seen |= root.name in request
            if event['type'] == 'command_execution':
                if 'rg ' in request or 'agent_ops.py find' in request:
                    used.add('ripgrep')
                if 'python' in request:
                    used.add('python')
    if not totals:
        raise ValueError('No tool activity for this trial')
    complete = fixture_seen and {'codemode', 'ripgrep', 'python', 'file_change'} <= used
    return {'tool_status': dict(totals), 'signals': dict(errors),
            'required_tools': complete, 'clean': complete and set(totals) == {'completed'}}


def summarize(record):
    print('Saved live trials')
    for profile in ['baseline', 'candidate']:
        trials = [t for t in record['trials'] if t['profile'] == profile]
        correct = [t for t in trials if t['passed'] == len(record['checks'])]
        clean = sum(t['required_tools'] and t['failed'] == 0 for t in correct)
        failed = sum(t['failed'] for t in trials)
        calls = failed + sum(t['completed'] for t in trials)
        print(f'{profile:10} correct {len(correct)}/{len(trials)}  clean {clean}/{len(trials)}  '
              f'failed calls {failed}/{calls}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('summary', help='summarize saved trials without launching an agent')
    create = commands.add_parser('prepare')
    create.add_argument('profile', choices=['baseline', 'candidate'])
    create.add_argument('--transfer', action='store_true', help='alternate filename, filter and line endings')
    score = commands.add_parser('grade')
    score.add_argument('root', type=Path, help='generated trial directory')
    score.add_argument('answer', type=Path, help='only the final JSON response')
    score.add_argument('--thread', help='local T3 child thread ID for activity counts')
    score.add_argument('--strict', action='store_true', help='also require clean T3 tool activity')
    score.add_argument('--t3', type=Path, default=Path.home() / '.t3/userdata/statev2.sqlite')
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding='utf-8')
    if args.command == 'summary':
        summarize(json.loads((HERE / 'runs/live.json').read_text(encoding='utf-8')))
    elif args.command == 'prepare':
        print(prepare(args.profile, args.transfer))
    else:
        checks = assess(args.root, json.loads(args.answer.read_text(encoding='utf-8-sig')))
        activity = calls(readonly(args.t3), args.thread, args.root) if args.thread else {}
        print(json.dumps({'checks': checks, **activity}, indent=2))
        ok = all(checks.values()) and (not args.strict or activity.get('clean', False))
        raise SystemExit(0 if ok else 1)
