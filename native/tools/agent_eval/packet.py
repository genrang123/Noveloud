"""Render only the agent-visible side of the experiment."""

import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
NATIVE = HERE.parents[1]


def load_cases():
    cases = json.loads((HERE / 'cases.json').read_text(encoding='utf-8'))
    if not cases or len({c['id'] for c in cases}) != len(cases):
        raise ValueError('Expected non-empty cases with unique IDs')
    return cases


def section(path):
    return f'## {path.relative_to(NATIVE.parent).as_posix()}\n{path.read_text(encoding="utf-8")}'


def guidance():
    return '\n'.join(section(p) for p in [HERE / 'operator.md', NATIVE / 'AGENTS.md',
                     NATIVE / 'CLAUDE.md', NATIVE / '.agents/skills/native-tools/SKILL.md'])


def packet(profile):
    sections = [section(HERE / 'system.md'), section(NATIVE.parent / 'AGENTS.md')]
    if profile == 'candidate':
        sections.append(guidance())
    sections.append(section(HERE / 'tools.json'))
    if profile == 'candidate':
        sections.append(section(HERE / 'extra-tools.json'))
    visible = [{k: c[k] for k in ('id', 'ask', 'files', 'language', 'data', 'size') if k in c}
               for c in load_cases()]
    sections.append('## Tasks\n' + '\n'.join(json.dumps(c, ensure_ascii=False) for c in visible))
    return '\n'.join(sections)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile', choices=['baseline', 'candidate'])
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding='utf-8')
    print(packet(args.profile))
