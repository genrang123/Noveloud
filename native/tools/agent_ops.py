"""Small shell adapters for Native agents. Run with Python 3.12 from native/."""

import argparse
import json
import math
import shlex
import subprocess
import sys
import time
from collections import deque
from pathlib import Path


def search_args(directory, needles, glob=None):
    args = ['rg', '--no-config', '--no-heading', '--no-filename', '--no-line-number', '--sort', 'path', '-F']
    if glob:
        args += ['--glob', glob]
    for needle in needles:
        args += ['-e', needle]
    return [*args, '--', str(directory)]


def watch(path, seconds, tail=None):
    """Return text or None when no nonempty file arrived. Surface all other I/O errors."""
    if not math.isfinite(seconds) or seconds < 0 or (tail is not None and tail < 1):
        raise ValueError('expected finite nonnegative seconds and a positive line count')
    deadline = time.monotonic() + seconds
    while True:
        try:
            with path.open(encoding='utf-8-sig') as file:
                text = file.read() if tail is None else ''.join(deque(file, maxlen=tail))
            if text.strip():
                return text.rstrip('\r\n')
        except FileNotFoundError:
            pass
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None
        time.sleep(min(0.1, remaining))


def quote(language, data):
    if language == 'bash':
        return shlex.quote(data)
    if language == 'python':
        return repr(data)
    if language == 'js':
        return json.dumps(data, ensure_ascii=False)
    raise ValueError('unsupported language')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    search = commands.add_parser('find', help='search literal fragments with ripgrep')
    search.add_argument('directory', type=Path)
    search.add_argument('-e', dest='needles', action='append', required=True)
    search.add_argument('-g', dest='glob')
    status = commands.add_parser('watch', help='wait for a nonempty status file or read a log tail')
    status.add_argument('path', type=Path)
    status.add_argument('--seconds', type=float, default=5)
    status.add_argument('--tail', type=int)
    encode = commands.add_parser('quote', help='encode UTF-8 stdin as one literal')
    encode.add_argument('language', choices=['js', 'python', 'bash'])
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding='utf-8', newline='\n')
    if args.command == 'find':
        return subprocess.run(search_args(args.directory, args.needles, args.glob), check=False).returncode
    if args.command == 'watch':
        try:
            result = watch(args.path, args.seconds, args.tail)
        except ValueError as error:
            parser.error(str(error))
        if result is None:
            print('pending', file=sys.stderr)
            return 3
        print(result)
    else:
        print(quote(args.language, sys.stdin.buffer.read().decode('utf-8')))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
