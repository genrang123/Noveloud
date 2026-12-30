"""Offline regression suite. From native/ run python -B -m unittest discover -s tools/agent_eval."""

import contextlib
import io
import json
import sqlite3
import tempfile
import unittest
import zlib
from pathlib import Path

from history import archive, labels, t3
from live import JOBS, assess, calls, populate
from omp import load_contracts, questions, score
from packet import HERE, load_cases, packet
from run import HELPER, ToolError, grade, invoke, literal, trial


class RegressionTests(unittest.TestCase):
    def test_replay_and_saved_answers(self):
        cases = load_cases()
        observations = json.loads((HERE / 'observations.json').read_text(encoding='utf-8'))
        for case in cases:
            if 'signal' in case:
                self.assertGreaterEqual(observations['t3']['signals']['all'][case['signal']][1], 2)
        for profile in [None, 'baseline', 'candidate']:
            with self.subTest(profile=profile), contextlib.redirect_stdout(io.StringIO()) as log:
                answers = None
                if profile:
                    answers = json.loads((HERE / f'runs/{profile}.json').read_text(encoding='utf-8'))
                    self.assertEqual(set(answers), {case['id'] for case in cases})
                ok = grade(cases, answers)
                self.assertTrue(ok, log.getvalue())

    def test_packet_excludes_answers(self):
        for profile in ['baseline', 'candidate']:
            tasks = packet(profile).split('## Tasks\n')[-1].splitlines()
            self.assertEqual(len(tasks), len(load_cases()))
            for line in tasks:
                self.assertFalse({'signal', 'want', 'trace', 'later'} & json.loads(line).keys())
        self.assertNotIn('operator.md', packet('baseline'))
        for path in ['operator.md', 'CLAUDE.md', 'native/AGENTS.md', 'SKILL.md', 'extra-tools.json']:
            self.assertIn(path, packet('candidate'))

    def test_bad_answers_cannot_pass(self):
        case = load_cases()[0]
        for action in [None, [], ['read', '../README.md'], ['rg', 'x', '../'],
                       ['decide', case['want']], ['rg', 'loadVoices', 'src']]:
            self.assertFalse(trial(case, action)[0], action)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertFalse(grade([case], {}))
        with self.assertRaises(ValueError):
            grade([case], {'invented': ['read', 'test']})

    def test_helper_preserves_bytes(self):
        data = 'tiếng Việt\r\n"$abc"\n\t\\'
        for language in ['python', 'js', 'bash']:
            self.assertEqual(literal(language, data, 'helper', HERE), data)

    def test_wait_distinguishes_missing_empty_and_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'job.exit'
            cmd = [*HELPER, 'watch', str(path), '--seconds', '0']
            for content in [None, b'', b'   \n']:
                if content is not None:
                    path.write_bytes(content)
                with self.assertRaisesRegex(ToolError, 'pending'):
                    invoke(cmd, HERE)
            path.write_bytes(b'\xef\xbb\xbfstart\r\n17\r\n')
            self.assertEqual(invoke([*cmd, '--tail', '1'], HERE), '17\n')
            with self.assertRaisesRegex(ToolError, 'nonnegative'):
                invoke([*cmd, '--seconds', 'nan'], HERE)

    def test_omp_answers_and_evidence(self):
        cases = load_contracts()
        counts = json.loads((HERE / 'omp-counts.json').read_text(encoding='utf-8'))
        answers = json.loads((HERE / 'runs/omp.json').read_text(encoding='utf-8'))
        for case in cases:
            self.assertGreaterEqual(counts['signals'][case['id']][1], 2)
            self.assertNotIn(case['match'], questions(cases))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(score(cases, answers))
            self.assertFalse(score(cases, {}))

    def test_strict_grade_requires_matching_activity(self):
        with sqlite3.connect(':memory:') as db:
            db.execute('CREATE TABLE orchestration_v2_projection_turn_items(thread_id,payload_json,status,type)')
            for tool in ['dynamic_tool', 'command_execution', 'file_change']:
                event = {'type': tool, 'input': 'cd worker-a && rg fragment && python check.py'}
                if tool == 'dynamic_tool':
                    event['toolName'] = 'codemode'
                db.execute("INSERT INTO orchestration_v2_projection_turn_items VALUES (1,?,'completed',?)",
                           (json.dumps(event), tool))
            self.assertTrue(calls(db, 1, Path('worker-a'))['clean'])
            self.assertFalse(calls(db, 1, Path('worker-b'))['clean'])
            db.execute("INSERT INTO orchestration_v2_projection_turn_items VALUES (1,?,'failed','dynamic_tool')",
                       (json.dumps({'status': 'failed'}),))
            self.assertFalse(calls(db, 1, Path('worker-a'))['clean'])

    def test_saved_live_outputs(self):
        record = json.loads((HERE / 'runs/live.json').read_text(encoding='utf-8'))
        for scenario, answer in record['responses'].items():
            with tempfile.TemporaryDirectory(prefix=scenario + '-') as folder:
                root = Path(folder)
                populate(root, scenario == 'transfer')
                jobs = root / 'jobs.toml'
                jobs.write_bytes(jobs.read_bytes().replace(b'[second]\r\nenabled = true',
                                                          b'[second]\r\nenabled = false'))
                checks = assess(root, answer)
                self.assertEqual(set(checks), set(record['checks']))
                self.assertTrue(all(checks.values()), checks)

    def test_live_integrity(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            populate(root)
            self.assertFalse(assess(root, {})['edit'])
            (root / 'jobs.toml').write_bytes(JOBS.replace(b'true', b'false'))
            (root / 'worker.exit').unlink()
            checks = assess(root, {})
            self.assertFalse(checks['edit'])
            self.assertFalse(checks['inputs_intact'])


class HistoryTests(unittest.TestCase):
    def test_event_labels(self):
        event = {'type': 'dynamic_tool', 'toolName': 'read', 'status': 'failed',
                 'input': {'path': 'run.status'}, 'output': 'ENOENT: no such file or directory'}
        self.assertEqual(list(labels(event)), ['marker'])
        self.assertEqual(list(labels({**event, 'status': 'completed'})), [])
        self.assertEqual(list(labels({**event, 'output': '', 'input': event})), [])
        event.update(toolName='delegate_task', output={'content': [{'text': 'model_unavailable'}]})
        self.assertEqual(list(labels(event)), ['provider'])

    def test_event_and_thread_counts(self):
        with sqlite3.connect(':memory:') as db:
            db.executescript('''
                CREATE TABLE projection_projects(project_id, workspace_root);
                CREATE TABLE orchestration_v2_projection_threads(thread_id,project_id,created_at);
                CREATE TABLE orchestration_v2_projection_turn_items(thread_id,payload_json,status,updated_at,type);
                INSERT INTO projection_projects VALUES (1,'repo');
                INSERT INTO orchestration_v2_projection_threads VALUES (1,1,'a'),(2,2,'a'),(3,1,'z');
            ''')
            event = {'type': 'command_execution', 'status': 'failed',
                     'output': 'error: unclosed group', 'input': 'PRIVATE DATA'}
            db.executemany("INSERT INTO orchestration_v2_projection_turn_items VALUES (?,?,'failed','a','command_execution')",
                           [(k, json.dumps(event)) for k in [1, 1, 2, 3]])
            result = t3(db, 'z', Path('repo'))
            self.assertEqual(result['signals']['all']['group'], [3, 2])
            self.assertEqual(result['signals']['project']['group'], [2, 1])
            self.assertNotIn('PRIVATE', json.dumps(result))

    def test_archive_overlapping_versions_and_split_markers(self):
        with sqlite3.connect(':memory:') as db:
            db.executescript('CREATE TABLE chunks(hash,data); CREATE TABLE versions(path,parts);')
            db.executemany('INSERT INTO chunks VALUES (?,?)',
                           [(1, zlib.compress(b'error: uncl')), (2, zlib.compress(b'osed group'))])
            db.executemany('INSERT INTO versions VALUES (?,?)', [('PRIVATE', '[1,2]')] * 2)
            self.assertEqual(archive(db), {'versions': 2, 'paths': 1, 'paths_with_marker': {'group': 1}})
