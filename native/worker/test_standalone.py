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

    def test_pcm16_audibility_matches_full_scan(self):
        self.check_helpers('''
            import math, struct, wave

            path = bundle / 'clip.wav'
            rate = 22050
            cases = [[0], [31] * 8, [-32], [32] + [0] * 15, [32] + [0] * 16,
                     [0] * 61 + [-63], [0] * 62 + [63], [-3, 7, -31, 1],
                     [0] * 4096 + [-64], [64] + [0] * 4096, [-32768, 32767]]
            for samples in cases:
                count = len(samples)
                pcm = struct.pack(f'<{count}h', *samples)
                peak = max(abs(x) for x in samples)
                rms = math.sqrt(sum(x * x for x in samples) / count)
                silent = peak < 32 or (peak < 64 and rms < 8.0)
                path.write_bytes(b'original')
                try:
                    worker['_write_mono_pcm16_wav'](path, pcm, rate)
                except ValueError as exc:
                    assert silent, (peak, rms)
                    assert str(exc) == 'TTS engine returned silent or near-silent audio samples'
                    assert exc._tts_diagnostics == {
                        'problem': 'silent', 'shape': [count], 'samples': count, 'sample_rate': rate,
                        'peak_pcm': peak, 'rms_pcm': round(rms, 4), 'nan_samples': 0, 'inf_samples': 0,
                    }
                    assert path.read_bytes() == b'original'
                else:
                    assert not silent, (peak, rms)
                    with wave.open(str(path), 'rb') as wav:
                        assert wav.getparams()[:4] == (1, 2, rate, count)
                        assert wav.readframes(count) == pcm
                assert not list(bundle.glob('.tts-*.wav.tmp'))
        ''')

    def test_pcm16_stops_scanning_at_decisive_peak(self):
        self.check_helpers('''
            import array, struct

            class GuardedSamples(array.array):
                def __iter__(self):
                    yield self[0]
                    raise AssertionError('scanned past a decisive peak')

            array.array = GuardedSamples
            path = bundle / 'clip.wav'
            pcm = struct.pack('<3h', -64, 0, 32767)
            worker['_write_mono_pcm16_wav'](path, pcm, 22050)
            assert path.read_bytes().endswith(pcm)
        ''')

    def test_pcm16_rejects_invalid_input_even_with_loud_prefix(self):
        self.check_helpers('''
            import io, struct, wave

            path = bundle / 'clip.wav'
            path.write_bytes(b'original')
            loud = struct.pack('<h', 32767)
            for pcm, rate, problem in [(loud, 0, None), (loud, -1, None), (b'', 8000, 'empty'),
                                       (b'x', 8000, 'shape'), (loud + b'x', 8000, 'shape')]:
                try:
                    worker['_write_mono_pcm16_wav'](path, pcm, rate)
                except ValueError as exc:
                    if problem is None:
                        assert str(exc) == 'TTS engine returned invalid sample_rate'
                        assert not hasattr(exc, '_tts_diagnostics')
                    else:
                        count = len(pcm) // 2
                        assert str(exc) == 'TTS engine returned invalid mono audio samples'
                        assert exc._tts_diagnostics == {
                            'problem': problem, 'shape': [count], 'samples': count,
                            'sample_rate': rate, 'nan_samples': 0, 'inf_samples': 0,
                        }
                else:
                    raise AssertionError((pcm, rate))
                assert path.read_bytes() == b'original'
                assert not list(bundle.glob('.tts-*.wav.tmp'))

            stereo = io.BytesIO()
            with wave.open(stereo, 'wb') as wav:
                wav.setparams((2, 2, 22050, 0, 'NONE', 'not compressed'))
                wav.writeframes(loud * 2)
            try:
                worker['_parse_espeak_wav_stdout'](stereo.getvalue())
            except RuntimeError as exc:
                assert 'Unsupported eSpeak NG WAV format (fmt=1, ch=2, bits=16, sr=22050)' == str(exc)
            else:
                raise AssertionError('accepted stereo audio')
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
