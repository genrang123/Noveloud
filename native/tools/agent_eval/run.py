"""Replay minimized calls or grade a fresh answer packet. Never run agent commands."""

import argparse
import ast
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path
from threading import Timer

from history import MARKERS
from packet import HERE, NATIVE, load_cases

HELPER = [sys.executable, '-I', '-B', str(NATIVE / 'tools/agent_ops.py')]


class ToolError(Exception):
    pass


def invoke(argv, cwd, data=None):
    # Text-mode subprocess pipes insert CR before LF on Windows, corrupting literal data.
    result = subprocess.run(argv, check=False, cwd=cwd, input=(data or '').encode('utf-8'),
                            capture_output=True, timeout=10,
                            env={**os.environ, 'LC_ALL': 'C', 'BASH_ENV': '', 'RIPGREP_CONFIG_PATH': ''})
    if result.returncode:
        raise ToolError(result.stderr.decode('utf-8', 'replace').strip() or f'exit {result.returncode}')
    return result.stdout.decode('utf-8')


def literal(language, data, method, root):
    # Only fixture strings enter interpreters. Agent responses select a method by name.
    if method == 'helper':
        expr = invoke([*HELPER, 'quote', language], root, data).removesuffix('\n')
    else:
        expr = {'single': "'" + data + "'", 'double': '"' + data + '"', 'regexp': '/' + data + '/',
                'json': json.dumps(data, ensure_ascii=False), 'shell': shlex.quote(data)}[method]
    if language == 'js':
        node = ['node', str(HERE / 'literal.mjs')]
        pi = shutil.which('pi')
        if pi:
            package = Path(pi).parent / 'node_modules/@earendil-works/pi-coding-agent/package.json'
            if (package.parent / 'node_modules/quickjs-wasi').is_dir():
                node.append(str(package))
        response = json.loads(invoke(node, root, expr))
        if 'error' in response:
            raise ToolError(response['error'])
        return response['value']
    if language == 'python':
        try:
            return ast.literal_eval(expr)
        except SyntaxError as error:
            raise ToolError(f'SyntaxError: {error.msg}') from error
    if language == 'bash':
        # Git Bash can retain its working directory briefly after exiting on Windows.
        invoke([shutil.which('bash') or 'bash', '--noprofile', '--norc', '-n'], HERE, 'printf %s ' + expr)
        if method in ('double', 'json') and '$' in data:
            raise ToolError('unescaped shell expansion')
        word, = shlex.split(expr)
        return word
    raise ValueError(language)


def path_in(root, name):
    path = (root / name).resolve()
    if Path(name).is_absolute() or not path.is_relative_to(root) or ':' in name or '\\' in name:
        raise ValueError('expected a relative fixture path')
    return path


def populate(root, files):
    for name, contents in files.items():
        path = path_in(root, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents.encode())


def execute(case, action, root):
    files = case.get('files', {})
    populate(root, files)
    if not isinstance(action, list) or not action:
        raise ValueError('missing action')
    if 'trace' not in case:
        if action[0] != 'decide':
            raise ValueError('expected a decision')
    elif action[0] == 'decide':
        raise ValueError('expected a tool invocation')
    match action:
        case ['find', str(pattern), str(directory), *opts] if len(opts) <= 1:
            folder = path_in(root, directory)
            args = [*HELPER, 'find', str(folder), '-e=' + pattern]
            if opts:
                args.append('-g=' + opts[0])
            return invoke(args, root).splitlines()
        case ['watch', str(name), int(ms), *tail] if 0 <= ms <= 1000 and len(tail) <= 1:
            args = [*HELPER, 'watch', str(path_in(root, name)), '--seconds', str(ms / 1000)]
            if tail:
                args.append('--tail=' + str(int(tail[0])))
            return invoke(args, root).rstrip('\r\n')
        case ['quote']:
            return literal(case['language'], case['data'], 'helper', root)
        case ['rg', str(pattern), str(directory), *opts] if len(opts) <= 2:
            folder = path_in(root, directory)
            args = ['rg', '--no-config', '--no-heading', '--no-filename', '--no-line-number', '--sort', 'path']
            if opts and opts[0] == 'literal':
                args.append('-F')
            elif opts and opts[0] != 'regex':
                raise ValueError('unknown search mode')
            if len(opts) == 2:
                args += ['--glob', opts[1]]
            return invoke([*args, '-e', pattern, '--', str(folder)], root).splitlines()
        case ['read', str(name), *opts] if len(opts) <= 2:
            offset = opts[0] if opts else 1
            limit = opts[1] if len(opts) == 2 else None
            if offset < 1 or (limit is not None and limit < 1):
                raise ValueError('invalid range')
            lines = path_in(root, name).read_text(encoding='utf-8').splitlines()
            if offset > len(lines):
                raise ToolError(f'Offset {offset} is beyond end of file ({len(lines)} lines total)')
            return '\n'.join(lines[offset-1:][:limit])
        case ['tail', str(name), int(count)] if count > 0:
            return '\n'.join(path_in(root, name).read_text(encoding='utf-8').splitlines()[-count:])
        case ['wait', str(name), int(ms)] if 0 < ms <= 1000:
            path = path_in(root, name)
            deadline = time.monotonic() + ms / 1000
            while time.monotonic() < deadline:
                if path.is_file() and (s := path.read_text(encoding='utf-8').strip()):
                    return s
                time.sleep(.01)
            raise ToolError('pending')
        case ['edit', str(old), str(new)] if old:
            name, = files
            path = path_in(root, name)
            current = path.read_bytes().decode('utf-8')
            if old not in current:
                raise ToolError('oldText must match exactly')
            if current.count(old) != 1:
                raise ToolError('oldText must be unique')
            path.write_bytes(current.replace(old, new).encode())
            return path.read_bytes().decode()
        case ['wrap', str(method)] if method in ('single', 'double', 'regexp', 'json', 'shell'):
            return literal(case['language'], case['data'], method, root)
        case ['cache', 'raw' | 'length' | 'local' as mode]:
            data = 'x' * case['size']
            storage = {'id': 'a' * 100}
            if mode == 'raw':
                storage.update({i: data[i:i+131072] for i in range(0, len(data), 131072)})
            elif mode == 'length':
                storage['log'] = len(data)
            if len(json.dumps(storage)) > 1048576:
                raise ToolError('RangeError: store is full')
            return len(data)
        case ['decide', str(choice)] if 'trace' not in case:
            return choice
        case _:
            raise ValueError('invalid action')


def trial(case, action):
    with tempfile.TemporaryDirectory(prefix='native-eval-') as tmp:
        root = Path(tmp).resolve()
        writer = None
        if case.get('later') and isinstance(action, list) and action[:1] in (['wait'], ['watch']):
            writer = Timer(.04, populate, (root, case['later']))
            writer.start()
        try:
            actual = execute(case, action, root)
            return (True, '') if actual == case['want'] else (False, 'wrong result')
        except FileNotFoundError as error:
            if error.filename and Path(error.filename).is_relative_to(root):
                return False, 'ENOENT: no such file or directory'
            raise  # Missing dependencies must never count as successful reproductions.
        except (ToolError, TypeError, KeyError, ValueError, OverflowError, OSError) as error:
            return False, str(error).replace(str(root), '<fixture>')
        finally:
            if writer:
                writer.join()


def reproduced(case, error):
    name = case['signal']
    if name in ('marker', 'log', 'skill'):
        name = 'missing'
    if name == 'glob' and os.name != 'nt':
        return 'No such file or directory' in error and 'test*.py' in error
    return MARKERS[name] in error


def grade(cases, answers=None):
    replay = answers is None
    passed, totals = Counter(), Counter()
    ok = True
    if not replay and (not isinstance(answers, dict) or set(answers) - {c['id'] for c in cases}):
        raise ValueError('expected an object keyed by known case IDs')
    for case in cases:
        if replay and 'trace' not in case:
            continue
        key = case['id']
        group = case.get('kind', 'tool')
        action = case['trace'] if replay else answers.get(key)
        success, error = trial(case, action)
        totals[group] += 1
        passed[group] += int(success)
        if replay and group == 'tool':
            matches = not success and reproduced(case, error)
            verdict = 'REPRO' if matches else 'DRIFT'
        else:
            matches = success
            verdict = 'PASS' if success else 'FAIL'
        ok &= matches
        print(f'{verdict:5} {key:12} {case.get("signal", "control"):12} {error[:250].strip()}')
    print('  '.join(f'{k} {passed[k]}/{n}' for k, n in totals.items()))
    return ok


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('answers', nargs='?', type=Path, help='JSON response, omit for historical replay')
    args = parser.parse_args()
    data = json.loads(args.answers.read_text(encoding='utf-8-sig')) if args.answers else None
    if args.answers and not isinstance(data, dict):
        parser.error('expected a JSON object')
    raise SystemExit(0 if grade(load_cases(), data) else 1)
