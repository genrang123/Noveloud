"""Exercise the four files shipped by Native without site packages or the WebApp."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest


FILES = ('tts_worker.py', 'espeak_spec.py', 'supertonic_spec.py', 'omni_presets.py')
BOOTSTRAP = '''
from pathlib import Path
import runpy, sys

class BlockWebApp:
    def find_spec(self, fullname, *args):
        if fullname.split('.')[0] == 'story_audiobook':
            raise AssertionError(f'Unexpected WebApp import: {fullname}')

sys.meta_path.insert(0, BlockWebApp())
bundle = Path(sys.argv[1])
worker = runpy.run_path(str(bundle / 'tts_worker.py'))
'''


class StandaloneWorkerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.bundle = self.root / 'Giọng đọc 日本'
        self.bundle.mkdir()
        for name in FILES:
            shutil.copyfile(Path(__file__).with_name(name), self.bundle / name)

    def run_python(self, *args, stdin=''):
        env = {k: v for k, v in os.environ.items() if k.upper() != 'PYTHONPATH'}
        proc = subprocess.run(
            [sys.executable, '-I', '-S', '-B', '-X', 'utf8', *args],
            cwd=self.root, env=env, input=stdin, capture_output=True, encoding='utf-8', timeout=30,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc.stdout

    def check_helpers(self, code):
        self.run_python('-c', BOOTSTRAP + textwrap.dedent(code), self.bundle)

    def test_load_siblings_from_bundle(self):
        self.check_helpers('''
            for loader, filename in [('_load_omni_presets', 'omni_presets.py'),
                                     ('_load_espeak_spec', 'espeak_spec.py'),
                                     ('_load_supertonic_helpers', 'supertonic_spec.py')]:
                module = worker[loader]()
                assert worker[loader]() is module
                assert Path(module.__file__).samefile(bundle / filename)
            omni = worker['_load_omni_presets']()
            assert list(omni.normalize_supported_languages(['en-US', 'VI', 'en'])) == ['en', 'vi']
            assert len(omni.OMNI_SUPPORTED_LANGUAGES) == 14
            assert len(worker['_load_supertonic_helpers']().SUPERTONIC_STOCK_PRESETS) == 10
        ''')

    def test_incomplete_bundle_cannot_use_host_helpers(self):
        for name in FILES[1:]:
            (self.bundle / name).unlink()
        self.check_helpers('''
            for loader in ('_load_espeak_spec', '_load_supertonic_helpers', '_load_omni_presets'):
                try:
                    worker[loader]()
                except ModuleNotFoundError:
                    continue
                raise AssertionError(f'{loader} loaded a missing helper')
        ''')

    def test_json_lines_without_a_model(self):
        commands = [{'command': 'voices'}, {'command': 'unknown'}, {'command': 'close'}]
        output = self.run_python('-u', self.bundle / 'tts_worker.py',
                                 stdin=''.join(json.dumps(c) + '\n' for c in commands))
        voices, unknown, closed = map(json.loads, output.splitlines())
        self.assertFalse(voices['ok'])
        self.assertIn('No TTS model is loaded', voices['error'])
        self.assertEqual(unknown['error_type'], 'ValueError')
        self.assertEqual(closed, {'ok': True, 'result': None})


if __name__ == '__main__':
    unittest.main()
