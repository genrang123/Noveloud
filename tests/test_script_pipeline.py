from __future__ import annotations

import json
from pathlib import Path

import pytest

from story_audiobook.pipeline.backend import UncertainError
from story_audiobook.chat.chat_client import ChatConfig, ChatError, MAX_SCHEMA_ATTEMPTS
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.registry import internal_id, register_character, registry, resolve_id
from story_audiobook.pipeline.script_pipeline import (
    analyze_chapter,
    prepare_chapter,
    translate_chapter,
    validate_chapter,
    voice_role_for_span,
)
from story_audiobook.projects.store import AnalysisSpan, Project


class Endpoint:
    config = ChatConfig('http://127.0.0.1:8765/v1', 'fixture')

    def __init__(self, respond=None, translate=None):
        self.respond = respond
        self.translate = translate
        self.calls = []
        self.translations = {}

    def complete(self, instruction, payload, schema, *, kind):
        self.calls.append((kind, payload, instruction))
        if kind == 'script_translation':
            assert all('text_vi' not in row for row in payload['segments'])
            assert [row['id'] for row in payload['segments']] == list(range(1, len(payload['segments']) + 1))
            if self.translate:
                return self.translate(payload)
            return {'translations': [{'id': row['id'], 'text_vi': self.translations.get(
                (row['first'], row['last']), 'Bản dịch.')} for row in payload['segments']]}
        result = self.respond(kind, payload) if self.respond else (
            _script(payload) if kind == 'script' else {'mappings': []})
        if kind == 'script' and 'segments' in result:
            result = {**result, 'segments': [dict(row) for row in result['segments']]}
            self.translations = {(row['first'], row['last']): row.pop('text_vi', 'Bản dịch.')
                                 for row in result['segments']}
        return result


def _create(project: Project, *texts: str) -> None:
    source = project.root.parent / 'source.txt'
    source.write_text('\n\n'.join(texts), encoding='utf-8')
    project.import_book(source, [DraftChapter(f'Chapter {index}', text)
                                 for index, text in enumerate(texts, 1)])
    project.allow_endpoint(Endpoint.config.base_url)


def _segment(first=1, last=1, *, speaker='SYS_NARRATOR', kind='narration', pov=None,
             translation='Bản dịch.', listener=None):
    return {'first': first, 'last': last, 'type': kind, 'speaker_id': speaker,
            'emotion': 'neutral', 'text_vi': translation,
            'pov_type': 'first_person' if pov else 'third_person', 'pov_character_id': pov,
            'addressee_kind': 'character' if listener else 'unknown', 'addressee_id': listener}


def _script(payload, segments=None, temps=None):
    if segments is None:
        segments = [_segment(last=len(payload['sentences']))]
    return {'pov_type': 'third_person', 'pov_character_id': None,
            'segments': segments, 'temp_entities': temps or [], 'facts': [], 'aliases': [], 'pauses': []}


def _entity(temp, description, sample, *, gender='unknown', name=''):
    return {'temp_id': temp, 'description': description, 'sample_context': sample,
            'gender': gender, 'canonical_name': name}


def _mapping(temp, action, speaker=None, *, name=None, gender='unknown', evidence=(), aliases=()):
    return {'temp_id': temp, 'action': action, 'speaker_id': speaker, 'canonical_name': name,
            'gender': gender, 'aliases': list(aliases), 'evidence': [{'quote': quote} for quote in evidence]}


def _long_translation(project):
    text = '\n'.join(f'Passage {n} in the old town.' for n in range(1, 121))
    _create(project, text)
    chapter = project.chapters()[0]
    endpoint = Endpoint(lambda _, payload: _script(payload, [
        _segment(row['id'], row['id']) for row in payload['sentences']]))
    assert analyze_chapter(project, chapter, endpoint)
    assert len(project.spans(chapter.id)) == 120
    assert [kind for kind, _, _ in endpoint.calls] == ['script']
    return chapter


def _batch_reply(payload):
    return {'translations': [{'id': row['id'], 'text_vi': 'Dịch ' + row['text'].strip()}
                             for row in payload['sentences']]}


@pytest.mark.parametrize('fault', ['blank', 'pause', 'uncertain'])
def test_translation_batches_reopen_with_context_and_no_paid_replay(tmp_path, fault):
    root = tmp_path / 'book'
    calls = []

    def translate(payload):
        calls.append(payload)
        result = _batch_reply(payload)
        if len(calls) == 1:
            row = result['translations'][5]
            row['text'] = row.pop('text_vi')
        if len(calls) == 2:
            if fault == 'blank':
                result['translations'][-1]['text_vi'] = '  '
            elif fault == 'uncertain':
                raise ChatError('Lost connection', uncertain=True)
        return result

    with Project(root, create=True) as project:
        chapter = _long_translation(project)
        spans = project.spans(chapter.id)
        project.set_translation(spans[36].id, 'vi', 'Giữ bản sửa tay.')
        chat = Endpoint(translate=translate)
        if fault == 'pause':
            assert not translate_chapter(project, chapter, chat, pause=lambda: len(calls) == 1)
        else:
            with pytest.raises(UncertainError if fault == 'uncertain' else ValueError):
                translate_chapter(project, chapter, chat)
        assert project.status(chapter.id, 'translate', 'vi') != 'done'
        assert len(calls[0]['segments']) == 40
        assert calls[0]['following_context'][0] == spans[40].text
        assert calls[0]['chapter_context'] and calls[0]['volume_context']
        assert not any(s.translation and s.id != spans[36].id for s in project.spans(chapter.id, 'vi'))

    with Project(root) as project:
        new_calls = len(calls)
        chat = Endpoint(translate=translate)
        if fault == 'uncertain':
            with pytest.raises(UncertainError):
                translate_chapter(project, chapter, chat)
            assert len(calls) == new_calls
        assert translate_chapter(project, chapter, chat, retry_uncertain={(chapter.id, 'script_translation', 'vi', spans[40].start)})
        assert len(calls) == new_calls + 2
        assert calls[-2]['sentences'][0]['text'] == spans[40].text
        assert calls[-2]['preceding_translations'][-4] == 'Giữ bản sửa tay.'
        assert calls[-1]['preceding_translations'][-1] == 'Dịch ' + spans[79].text.strip()
        assert calls[-1]['following_context'] == []
        result = project.spans(chapter.id, 'vi')
        assert [s.translation for s in result] == [
            'Giữ bản sửa tay.' if s.id == spans[36].id else 'Dịch ' + s.text.strip() for s in spans]
        assert translate_chapter(project, chapter, chat)
        assert len(calls) == new_calls + 2
        assert project.db.execute('SELECT unit FROM script_chunks WHERE unit>=0').fetchall() == [(0,)]


def test_translation_batch_rejects_shift_with_complete_ids_and_preserves_staged_book(tmp_path):
    from story_audiobook.pipeline.workflow import translate_book

    with Project(tmp_path / 'book', create=True) as project:
        sizes = [10, 180, 30, 300, 20, 120, 12, 240, 24, 160] * 8
        _create(project, '\n'.join('x' * size + '.' for size in sizes))
        chapter = project.chapters()[0]
        chat = Endpoint(lambda _, payload: _script(payload, [
            _segment(row['id'], row['id']) for row in payload['sentences']]), translate=_batch_reply)
        assert analyze_chapter(project, chapter, chat)
        translate_book(project, chat, lambda _: None, lambda: False)
        before = project.spans(chapter.id, 'vi')
        receipts = project.db.execute('SELECT * FROM script_chunks ORDER BY unit').fetchall()
        calls = []

        def shifted(payload):
            calls.append(payload)
            rows = _batch_reply(payload)['translations']
            if len(calls) == 2:
                values = [row['text_vi'] for row in rows]
                for row, value in zip(rows, values[1:] + values[:1]):
                    row['text_vi'] = value
            return {'translations': rows}

        with pytest.raises(ValueError, match='nhóm 2/2.*lệch lời'):
            translate_book(project, Endpoint(translate=shifted), lambda _: None, lambda: False, rerun=True)
        assert len(calls) == 2
        assert project.spans(chapter.id, 'vi') == before
        assert project.db.execute('SELECT * FROM script_chunks ORDER BY unit').fetchall() == receipts
        validate_chapter(project, chapter.id, 'vi')


def test_translation_batch_planner_respects_scene_and_source_budget(tmp_path):
    from dataclasses import replace
    from story_audiobook.pipeline.translation_batches import plan_batches

    with Project(tmp_path / 'book', create=True) as project:
        spans = project.spans(_long_translation(project).id)
        spans[36] = replace(spans[36], text='End of scene.\n\n')
        assert plan_batches(spans)[0] == (0, 37)
        spans[0] = replace(spans[0], text='漢' * 2600)
        groups = plan_batches(spans)
        assert groups[0] == (0, 1)
        assert [i for a, b in groups for i in range(a, b)] == list(range(len(spans)))


def test_short_translation_rechecks_then_retries_only_on_continue(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Only one.')
        chapter = project.chapters()[0]
        chat = Endpoint(translate=lambda _: {'translations': [{'id': 1, 'text_vi': ''}]})
        with pytest.raises(ValueError, match='để trống'):
            prepare_chapter(project, chapter, chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']
        resumed = Endpoint(translate=_batch_reply)
        assert translate_chapter(project, chapter, resumed)
        assert [kind for kind, _, _ in resumed.calls] == ['script_translation']


def test_pov_binds_narration_thought_and_dialogue_to_one_voice_without_crowd_character(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice waited.\nA thought returned.\nShe spoke.\nThe crowd roared.')
        with project.db:
            alice = register_character(project, 'Alice', gender='female')
            register_character(project, 'Bob', gender='male')

        def respond(kind, payload):
            assert all('voice_id' not in item and 'novel_id' not in item for item in payload['registry'])
            if kind == 'reconcile':
                return {'mappings': []}
            segments = []
            for sentence in payload['sentences']:
                sid, text = sentence['id'], sentence['text']
                if 'crowd' in text:
                    row = _segment(sid, sid, speaker='SYS_CROWD', kind='dialogue')
                elif 'thought' in text:
                    row = _segment(sid, sid, speaker='SYS_NARRATOR', kind='inner_thought', pov=alice)
                elif 'spoke' in text:
                    row = _segment(sid, sid, speaker=alice, kind='dialogue')
                else:
                    row = _segment(sid, sid, pov=alice)
                segments.append(row)
            return _script(payload, segments)

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        spans = project.spans(1, 'vi')
        roles = [voice_role_for_span(project, span) for span in spans]
        assert roles[:3] == [f'character:{internal_id(project, alice)}'] * 3
        assert roles[-1] == 'crowd'
        assert spans[0].role == 'narrator' and spans[0].character_id == internal_id(project, alice)
        assert len(registry(project)) == 2
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == 2


def test_segment_pov_changes_and_external_narration_do_not_pick_protagonist(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice waited.\nBob remembered.\nThe sun rose.')
        with project.db:
            alice = register_character(project, 'Alice')
            bob = register_character(project, 'Bob')
        chat = Endpoint(lambda kind, payload: {'mappings': []} if kind == 'reconcile' else _script(payload, [
            _segment(1, 1, pov=alice), _segment(2, 2, kind='inner_thought', pov=bob), _segment(3, 3)]))
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [voice_role_for_span(project, span) for span in project.spans(1, 'vi')] == [
            f'character:{internal_id(project, alice)}', f'character:{internal_id(project, bob)}', 'narrator']


@pytest.mark.parametrize('aliases', [(), ('Sudou',), ('red-haired boy', 'Sudou')])
def test_confirmed_descriptor_alias_survives_reopen_and_next_chapter(tmp_path, aliases):
    root = tmp_path / 'book'
    evidence = 'The red-haired boy was Sudou.'
    with Project(root, create=True) as project:
        _create(project, evidence, 'The red-haired boy spoke again.')
        with project.db:
            sudou = register_character(project, 'Sudou', gender='male')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_RED_HAIR_BOY', 'merge', sudou, gender='male',
                                             evidence=[evidence], aliases=aliases)]}
            return _script(payload, [_segment(last=len(payload['sentences']), kind='dialogue',
                speaker='TEMP_RED_HAIR_BOY')], [_entity('TEMP_RED_HAIR_BOY', 'red-haired boy', evidence,
                                                       gender='male')])

        endpoint = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']
        assert resolve_id(project, 'red-haired boy') == sudou
    with Project(root) as project:
        def next_chapter(kind, payload):
            if kind == 'reconcile':
                assert not payload['temp_entities']
                return {'mappings': []}
            entry = next(row for row in payload['registry'] if row['canonical_name'] == 'Sudou')
            assert 'red-haired boy' in entry['aliases']
            return _script(payload, [_segment(last=len(payload['sentences']), speaker=entry['id'], kind='dialogue')])

        assert prepare_chapter(project, project.chapters()[1], Endpoint(next_chapter))
        assert len(registry(project)) == 1
        assert voice_role_for_span(project, project.spans(2, 'vi')[0]) == f'character:{internal_id(project, sudou)}'


@pytest.mark.parametrize('fault', ['missing_descriptor', 'wrong_target', 'conflicting_alias', 'rename'])
def test_known_alias_does_not_allow_temp_merge_without_matching_identity_evidence(tmp_path, fault):
    source = 'The red-haired boy was Sudou.\nSudou met Bob.'
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, source)
        with project.db:
            sudou = register_character(project, 'Sudou', gender='male')
            bob = register_character(project, 'Bob', gender='male')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_BOY', 'merge',
                    bob if fault == 'wrong_target' else sudou, gender='male',
                    name='Bob' if fault == 'rename' else None,
                    evidence=['Sudou met Bob.'] if fault == 'missing_descriptor' else [source],
                    aliases=['Sudou', 'Bob'] if fault == 'conflicting_alias' else ['Sudou'])]}
            return _script(payload, [_segment(last=len(payload['sentences']),
                kind='dialogue', speaker='TEMP_BOY')], [
                _entity('TEMP_BOY', 'red-haired boy', source, gender='male')])

        endpoint = Endpoint(respond)
        if fault == 'missing_descriptor':
            assert prepare_chapter(project, project.chapters()[0], endpoint)
            assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']
            assert resolve_id(project, 'red-haired boy') is None
            assert len(registry(project)) == 2
            assert all('red-haired boy' not in row['aliases'] for row in registry(project))
            span, = project.spans(1, 'vi')
            assert span.speaker_id == 'SYS_EXTRA_MALE' and span.role == 'extra_male' and span.character_id is None
            assert voice_role_for_span(project, span) == 'extra_male'
            warnings = project.db.execute(
                "SELECT code, message FROM script_warnings WHERE chapter=1 AND code='unresolved_temp'"
            ).fetchall()
            assert len(warnings) == 1
            assert 'gộp' in warnings[0][1]
            assert project.status(1, 'reconcile', 'vi') == 'done'
        else:
            with pytest.raises(ValueError) as failure:
                prepare_chapter(project, project.chapters()[0], endpoint)
            assert failure.value.code == ('identity' if fault == 'rename' else 'alias')
            assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile']
            assert resolve_id(project, 'red-haired boy') is None
            assert len(registry(project)) == 2
            assert project.status(1, 'reconcile', 'vi') == 'failed'


@pytest.mark.parametrize('fault', [None, 'shared_name', 'stale_scan', 'invalid_quote', 'wrong_target', 'missing_descriptor'])
def test_temp_short_name_uses_verified_chapter_two_prescan_without_guessing(tmp_path: Path, fault: str | None) -> None:
    from story_audiobook.projects.importers import load_epub
    from story_audiobook.projects.volume_prescan import prescan_volume
    from test_volume_prescan import Endpoint as ScanEndpoint, _povs, _row, build_chapter_two_epub

    source = build_chapter_two_epub(tmp_path)
    chapter_two = next(row for row in load_epub(source)[0] if row.title.startswith('Chapter 2:'))
    quote = 'My name’s Hirata Yousuke.'
    assert quote in chapter_two.text
    with Project(tmp_path / 'book', create=True) as project:
        volume = project.append_volume(source, [chapter_two, DraftChapter('Later', 'Hirata spoke.\nSomeone waited.')])
        project.allow_endpoint(ScanEndpoint.config.base_url)
        project.allow_endpoint(Endpoint.config.base_url)
        scan = ScanEndpoint(lambda payload: {'new_or_updated_characters': [
            _row('char_hirata', 'Hirata Yousuke', project.chapters()[0].id, quote, gender='male')],
            'chapter_povs': _povs(payload)})
        assert prescan_volume(project, volume, scan)
        hirata = resolve_id(project, 'Hirata Yousuke')
        with project.db:
            if fault == 'shared_name':
                register_character(project, 'Hirata Other', gender='male')
            elif fault == 'wrong_target':
                register_character(project, 'Bob', gender='male')
            elif fault in {'stale_scan', 'invalid_quote'}:
                saved = json.loads(project.db.execute('SELECT result FROM volume_prescans').fetchone()[0])
                if fault == 'stale_scan':
                    project.db.execute("UPDATE volume_prescans SET fingerprint='stale'")
                else:
                    saved['new_or_updated_characters'][0]['evidence'][0]['quote'] = 'Hirata Yousuke invented quote.'
                    project.db.execute('UPDATE volume_prescans SET result=?', (json.dumps(saved),))

        def respond(kind, payload):
            if kind == 'reconcile':
                target = next(row['id'] for row in payload['registry']
                              if row['canonical_name'] == ('Bob' if fault == 'wrong_target' else 'Hirata Yousuke'))
                return {'mappings': [_mapping('TEMP_HIRATA', 'merge', target, gender='male',
                    evidence=['Someone waited.' if fault == 'missing_descriptor' else 'Hirata spoke.'])]}
            return _script(payload, [_segment(1, 2, speaker='TEMP_HIRATA', kind='dialogue')],
                           [_entity('TEMP_HIRATA', 'Hirata', 'Hirata spoke.', gender='male', name='Hirata')])

        endpoint = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[1], endpoint)
        if fault:
            assert resolve_id(project, 'Hirata') is None
            assert all('Hirata' not in row['aliases'] for row in registry(project))
            span = project.spans(project.chapters()[1].id, 'vi')[0]
            assert span.speaker_id == 'SYS_EXTRA_MALE' and span.role == 'extra_male' and span.character_id is None
            assert voice_role_for_span(project, span) == 'extra_male'
            warnings = project.db.execute(
                "SELECT code, message FROM script_warnings WHERE chapter=? AND code='unresolved_temp'",
                (project.chapters()[1].id,),
            ).fetchall()
            assert len(warnings) == 1
            assert 'gộp' in warnings[0][1]
        else:
            assert resolve_id(project, 'Hirata') == hirata
            assert project.spans(project.chapters()[1].id, 'vi')[0].speaker_id == hirata
            blocked = Endpoint(lambda *_: pytest.fail('Must reuse paid output'))
            assert prepare_chapter(project, project.chapters()[1], blocked)
            assert not blocked.calls
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']


def test_temp_promotion_and_gendered_fallback_never_create_descriptor_rows(tmp_path):
    text = 'Alice spoke.\nAlice smiled.\nA quiet girl passed.\nAn uncertain voice called.\nThe students cheered.'
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)
        entities = [_entity('TEMP_ALICE', 'Alice', 'Alice spoke.', gender='female', name='Alice'),
                    _entity('TEMP_GIRL', 'quiet girl', 'A quiet girl passed.', gender='female'),
                    _entity('TEMP_UNKNOWN', 'uncertain voice', 'An uncertain voice called.'),
                    _entity('TEMP_CROWD', 'students', 'The students cheered.')]

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [
                    _mapping('TEMP_ALICE', 'promote', name='Alice', gender='female',
                             evidence=['Alice spoke.', 'Alice smiled.']),
                    _mapping('TEMP_GIRL', 'fallback', 'SYS_EXTRA_FEMALE', gender='female'),
                    _mapping('TEMP_UNKNOWN', 'fallback', 'SYS_EXTRA_MALE'),
                    _mapping('TEMP_CROWD', 'promote', name='students', evidence=['The students cheered.'])]}
            rows = [_segment(sentence['id'], sentence['id'], speaker=(
                'TEMP_ALICE' if 'Alice' in sentence['text'] else
                'TEMP_GIRL' if 'girl' in sentence['text'] else
                'TEMP_CROWD' if 'students' in sentence['text'] else 'TEMP_UNKNOWN'), kind='dialogue')
                    for sentence in payload['sentences']]
            return _script(payload, rows, entities)

        endpoint = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']
        roster = registry(project)
        assert len(roster) == 1 and roster[0]['canonical_name'] == 'Alice'
        assert roster[0]['traits'] == 'Alice'
        spans = project.spans(1, 'vi')
        assert [span.speaker_id for span in spans][2:] == ['SYS_EXTRA_FEMALE', 'SYS_EXTRA_MALE', 'SYS_CROWD']
        assert project.db.execute("SELECT count(*) FROM script_warnings WHERE code='unresolved_temp'").fetchone()[0] == 2
        assert not any(span.speaker_id.startswith('TEMP_') for span in spans)


@pytest.mark.parametrize('bad', ['json', 'shape', 'coverage', 'evidence', 'gender', 'undeclared'])
def test_invalid_outputs_retry_only_to_bounded_limit(tmp_path, bad):
    with Project(tmp_path / bad / 'book', create=True) as project:
        _create(project, 'A boy spoke.')

        def respond(kind, payload):
            assert kind == 'script'
            if 'allowed_fields' in payload:
                return {'patches': []}
            if bad == 'json':
                raise ChatError('Chat response content was not valid JSON')
            if bad == 'shape':
                return {'segments': []}
            result = _script(payload)
            if bad == 'coverage':
                result['segments'][0]['first'] = 2
            elif bad == 'undeclared':
                result['segments'][0]['speaker_id'] = 'TEMP_MISSING'
            else:
                result['temp_entities'] = [_entity('TEMP_BOY', 'boy', 'A boy spoke.')]
                if bad == 'evidence':
                    result['temp_entities'][0]['sample_context'] = 'invented'
                else:
                    result['temp_entities'][0]['gender'] = 'invented'
            return result

        chat = Endpoint(respond)
        with pytest.raises((ChatError, ValueError)):
            prepare_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == (MAX_SCHEMA_ATTEMPTS if bad in {'shape', 'gender', 'undeclared', 'evidence'} else 1)
        assert project.status(1, 'translate', 'vi') != 'done'
        assert project.db.execute("SELECT state FROM work WHERE kind='script'").fetchone() == ('failed',)
        with pytest.raises(ValueError):
            validate_chapter(project, 1)


def test_invalid_json_without_paid_candidate_fails_without_resending_source(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'The door opened.')
        def respond(kind, payload):
            raise ChatError('Chat response content was not valid JSON')
        chat = Endpoint(respond)
        with pytest.raises(ChatError):
            prepare_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == 1


def test_metadata_identity_repair_precedes_translation_and_omits_unaffected_source(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A boy spoke.\nThe door opened.')
        def respond(kind, payload):
            if 'allowed_fields' in payload:
                assert payload['allowed_fields'] == {'/segments/0/speaker_id': 'BAD'}
                assert payload['sentences'] == [{'id': 1, 'text': 'A boy spoke.\n'}]
                assert 'source_text' not in payload
                assert 'Bản dịch.' not in json.dumps(payload, ensure_ascii=False)
                return {'patches': [{'path': '/segments/0/speaker_id', 'value': 'n'}]}
            return _script(payload, [_segment(speaker='BAD'), _segment(2, 2)])
        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script', 'script_translation']
        assert all(span.translation == 'Bản dịch.' for span in project.spans(1, 'vi'))


def test_repair_uncertainty_resumes_saved_candidate(tmp_path):
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _create(project, 'A boy spoke.')
        def respond(kind, payload):
            if 'allowed_fields' in payload:
                raise ChatError('Interrupted', uncertain=True)
            return _script(payload, [_segment(speaker='BAD')])
        with pytest.raises(UncertainError):
            prepare_chapter(project, project.chapters()[0], Endpoint(respond))
        key = tuple(project.db.execute("SELECT chapter,kind,version,unit FROM work WHERE state='uncertain'").fetchone())
    with Project(root) as project:
        def repaired(kind, payload):
            assert 'allowed_fields' in payload
            return {'patches': [{'path': '/segments/0/speaker_id', 'value': 'n'}]}
        chat = Endpoint(repaired)
        chat.config = ChatConfig(Endpoint.config.base_url, 'replacement-model')
        with pytest.raises(UncertainError):
            prepare_chapter(project, project.chapters()[0], chat)
        assert not chat.calls
        assert prepare_chapter(project, project.chapters()[0], chat, retry_uncertain={key})
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']


def test_system_listener_uses_targeted_identity_repair(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A boy spoke.')
        def respond(kind, payload):
            if 'allowed_fields' in payload:
                assert payload['allowed_fields'] == {
                    '/segments/0/addressee_kind': 'unknown', '/segments/0/addressee_id': 'n'}
                return {'patches': [{'path': '/segments/0/addressee_kind', 'value': 'unknown'},
                                    {'path': '/segments/0/addressee_id', 'value': None}]}
            result = _script(payload)
            result['segments'][0]['addressee_id'] = 'n'
            return result
        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script', 'script_translation']


@pytest.mark.parametrize('listener', ['m', 'f', 'SYS_EXTRA_MALE', 'SYS_EXTRA_FEMALE'])
def test_extra_character_listener_repairs_pair_without_replaying_source(tmp_path, listener):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice spoke to an unnamed man.\nUnrelated weather changed.')
        with project.db:
            register_character(project, 'Alice')

        def respond(kind, payload):
            if 'allowed_fields' in payload:
                assert payload['allowed_fields'] == {
                    '/segments/0/addressee_kind': 'character', '/segments/0/addressee_id': listener}
                assert payload['sentences'] == [{'id': 1, 'text': 'Alice spoke to an unnamed man.\n'}]
                assert 'source_text' not in payload
                assert 'Unrelated weather' not in json.dumps(payload)
                return {'patches': [{'path': '/segments/0/addressee_kind', 'value': 'unknown'},
                                    {'path': '/segments/0/addressee_id', 'value': None}]}
            code = payload['registry'][0]['id']
            return _script(payload, [_segment(speaker=code, kind='dialogue', listener=listener), _segment(2, 2)])

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        validate_chapter(project, 1)
        first = project.spans(1, 'vi')[0]
        assert (first.addressee_kind, first.addressee_id) == ('unknown', None)
        assert len(registry(project)) == 1
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script', 'script_translation']


@pytest.mark.parametrize('attempt', [1, MAX_SCHEMA_ATTEMPTS, MAX_SCHEMA_ATTEMPTS + 1])
def test_saved_wrong_type_listener_repairs_paid_translation_once(tmp_path, attempt):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice spoke to an unnamed man.')
        with project.db:
            register_character(project, 'Alice')
        chat = Endpoint(lambda kind, payload: _script(payload, [
            _segment(speaker=payload['registry'][0]['id'], kind='dialogue', translation='Hãy đợi tôi.')]))
        assert prepare_chapter(project, project.chapters()[0], chat)
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        saved['segments'][0].update(addressee_kind='character', addressee_id='m')
        with project.script_transaction():
            project.db.execute("UPDATE script_chunks SET state='failed',result=? WHERE unit=0",
                               (json.dumps({'_repair_candidate': saved, '_repair_attempt': attempt}),))
            project.db.execute("UPDATE work SET state='failed' WHERE kind='script'")
            project.db.execute('DELETE FROM script_chunks WHERE unit < -1')
            project.db.execute("DELETE FROM work WHERE kind='script_translation'")
            project.db.execute("UPDATE chapter_runs SET state='failed'")

        def repair(kind, payload):
            assert kind == 'script' and 'allowed_fields' in payload
            assert payload['allowed_fields'] == {
                '/segments/0/addressee_kind': 'character', '/segments/0/addressee_id': 'm'}
            assert 'Hãy đợi tôi.' not in json.dumps(payload, ensure_ascii=False)
            return {'patches': [{'path': '/segments/0/addressee_kind', 'value': 'unknown'},
                                {'path': '/segments/0/addressee_id', 'value': None}]}

        endpoint = Endpoint(repair)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        validate_chapter(project, 1)
        assert [kind for kind, _, _ in endpoint.calls] == ['script']
        span, = project.spans(1, 'vi')
        assert (span.translation, span.addressee_kind, span.addressee_id) == ('Hãy đợi tôi.', 'unknown', None)


def test_exhausted_listener_repair_stays_bounded_after_reopen(tmp_path):
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _create(project, 'A boy spoke.')

        def no_repair(kind, payload):
            if 'allowed_fields' in payload:
                return {'patches': []}
            return _script(payload, [_segment(listener='m')])

        endpoint = Endpoint(no_repair)
        with pytest.raises(ValueError, match='tham chiếu sai loại'):
            prepare_chapter(project, project.chapters()[0], endpoint)
        assert len(endpoint.calls) == MAX_SCHEMA_ATTEMPTS
    with Project(root) as project:
        blocked = Endpoint(lambda *_: pytest.fail('Exhausted repair must not auto-retry again'))
        with pytest.raises(ValueError, match='tham chiếu sai loại'):
            prepare_chapter(project, project.chapters()[0], blocked)
        assert not blocked.calls


@pytest.mark.parametrize('attempt', [1, MAX_SCHEMA_ATTEMPTS, MAX_SCHEMA_ATTEMPTS + 1])
def test_saved_self_listener_candidate_recovers_without_any_llm_request(tmp_path, attempt):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice spoke to herself.')
        with project.db:
            alice = register_character(project, 'Alice')
        def received(kind, payload):
            code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Alice')
            result = _script(payload, [_segment(speaker=code, kind='dialogue', translation='Mình phải đi.')])
            result['segments'][0].update(addressee_kind='self', addressee_id=None)
            return result
        endpoint = Endpoint(received)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        saved['segments'][0]['addressee_id'] = alice
        with project.script_transaction():
            project.db.execute("UPDATE script_chunks SET state='failed',result=? WHERE unit=0",
                               (json.dumps({'_repair_candidate': saved, '_repair_attempt': attempt}),))
            project.db.execute("UPDATE work SET state='failed' WHERE kind='script'")
            project.db.execute('DELETE FROM script_chunks WHERE unit < -1')
            project.db.execute("DELETE FROM work WHERE kind='script_translation' OR (kind='script' AND unit < 0)")
            project.db.execute("UPDATE chapter_runs SET state='failed'")
        blocked = Endpoint(lambda *_: pytest.fail('Recovery must not call LLM'))
        assert prepare_chapter(project, project.chapters()[0], blocked)
        validate_chapter(project, 1)
        assert not blocked.calls
        span, = project.spans(1, 'vi')
        assert (span.translation, span.addressee_kind, span.addressee_id) == ('Mình phải đi.', 'self', None)


@pytest.mark.parametrize('collection', ['temp_entities', 'facts', 'aliases', 'pauses'])
def test_evidence_repair_at_prepare_seam_only_edits_failed_evidence(tmp_path, collection):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice, the red-haired girl, waited.\nBob opened the door.\nUnrelated weather changed.')
        with project.db:
            alice = register_character(project, 'Alice')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_GIRL', 'fallback', 'f')]}
            if 'allowed_fields' in payload:
                fields = {'temp_entities': {'sample_context'}, 'facts': {'sentence', 'quote'},
                          'aliases': {'sentence', 'quote'}, 'pauses': {'sentence', 'after_quote'}}[collection]
                assert set(payload['allowed_fields']) == {f'/{collection}/0/{field}' for field in fields}
                assert 'Unrelated weather' not in json.dumps(payload)
                assert 'text_vi' not in json.dumps(payload)
                field = 'sample_context' if collection == 'temp_entities' else 'after_quote' if collection == 'pauses' else 'quote'
                quote = 'Alice, the red-haired girl, waited.' if collection in {'temp_entities', 'aliases'} else 'Bob opened the door.'
                return {'patches': [{'path': f'/{collection}/0/{field}', 'value': quote}]}
            code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Alice')
            segment = _segment(speaker=code, kind='dialogue', translation='Cô ấy chờ đợi.')
            segment.update(addressee_kind='self', addressee_id=code)
            result = _script(payload, [segment, _segment(2, 2), _segment(3, 3)])
            result['facts'] = [{'sentence': 2, 'quote': 'Bob opened the door.', 'kind': 'diễn biến',
                                'claim': 'Bob opened the door.', 'provenance': 'stated'}]
            result['aliases'] = [{'sentence': 1, 'quote': 'Alice, the red-haired girl, waited.',
                                  'alias': 'red-haired girl', 'canonical_id': code}]
            result['pauses'] = [{'sentence': 2, 'after_quote': 'Bob opened the door.', 'level': 'longer'}]
            if collection == 'temp_entities':
                result['temp_entities'] = [_entity('TEMP_GIRL', 'red-haired girl', 'Bob opened the door.')]
            elif collection == 'aliases':
                result['aliases'][0]['quote'] = 'Alice'
            else:
                result[collection][0]['after_quote' if collection == 'pauses' else 'quote'] = 'Not in the source.'
            return result

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == (
            ['script', 'script', 'reconcile', 'script_translation']
            if collection == 'temp_entities'
            else ['script', 'script', 'script_translation']
        )
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        assert saved['segments'][0]['text_vi'] == 'Cô ấy chờ đợi.'
        assert saved['segments'][0]['addressee_id'] is None
        assert saved['segments'][0]['speaker_id'] == alice
        assert saved['facts'][0]['claim'] == 'Bob opened the door.'
        assert saved['aliases'][0]['alias'] == 'red-haired girl'
        assert saved['pauses'][0]['level'] == 'longer'


def test_unique_exact_quotes_correct_sentence_anchors_without_ai_repair(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice, the red-haired girl, waited.\nBob opened the door.')
        with project.db:
            register_character(project, 'Alice')

        def respond(kind, payload):
            assert 'allowed_fields' not in payload
            code = payload['registry'][0]['id']
            result = _script(payload)
            result['facts'] = [{'sentence': 1, 'quote': 'Bob opened the door.', 'kind': 'diễn biến',
                                'claim': 'Bob opened the door.', 'provenance': 'stated'}]
            result['aliases'] = [{'sentence': 2, 'quote': 'Alice, the red-haired girl, waited.',
                                  'alias': 'red-haired girl', 'canonical_id': code}]
            result['pauses'] = [{'sentence': 999, 'after_quote': 'Bob opened the door.', 'level': 'longer'}]
            return result

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        assert [saved[key][0]['sentence'] for key in ('facts', 'aliases', 'pauses')] == [2, 1, 2]


@pytest.mark.parametrize('listener', ['g', 'SYS_CROWD'])
def test_group_listener_normalizes_without_ai_or_person_guess(tmp_path, listener):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'The crowd listened.')

        def respond(kind, payload):
            assert 'allowed_fields' not in payload
            result = _script(payload)
            result['segments'][0].update(addressee_kind='group', addressee_id=listener)
            return result

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        span, = project.spans(1, 'vi')
        assert (span.addressee_kind, span.addressee_id) == ('group', None)
        assert not registry(project)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']


@pytest.mark.parametrize('repair', [True, False])
def test_other_listener_enum_requires_explicit_valid_patch(tmp_path, repair):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A boy spoke.')

        def respond(kind, payload):
            if 'allowed_fields' in payload:
                assert payload['allowed_fields'] == {'/segments/0/addressee_kind': 'other'}
                return {'patches': [{'path': '/segments/0/addressee_kind',
                                     'value': 'unknown' if repair else 'other'}]}
            result = _script(payload)
            result['segments'][0]['addressee_kind'] = 'other'
            return result

        chat = Endpoint(respond)
        if repair:
            assert prepare_chapter(project, project.chapters()[0], chat)
            assert project.spans(1, 'vi')[0].addressee_kind == 'unknown'
        else:
            with pytest.raises(ChatError) as failure:
                prepare_chapter(project, project.chapters()[0], chat)
            assert 'addressee_kind' in failure.value.schema_detail
            assert all(kind == 'script' for kind, _, _ in chat.calls)


@pytest.mark.parametrize('path', ['/segments/0/text_vi', '/segments/0/first', '/segments/0/speaker_id'])
def test_prepare_rejects_out_of_allowlist_and_duplicate_patches_without_replay(tmp_path, path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A boy spoke.')

        def respond(kind, payload):
            if 'allowed_fields' in payload:
                patch = {'path': '/segments/0/speaker_id', 'value': 'n'}
                return {'patches': [patch, {'path': path, 'value': 'changed'}]}
            return _script(payload, [_segment(speaker='BAD')])

        chat = Endpoint(respond)
        with pytest.raises(ValueError) as failure:
            prepare_chapter(project, project.chapters()[0], chat)
        assert failure.value.path == '/patches/1/path'
        assert path in str(failure.value)
        assert len(chat.calls) == 2
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0])
        assert saved['_repair_candidate']['segments'][0]['speaker_id'] == 'BAD'


def test_saved_paid_translation_repairs_evidence_without_retranslating(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice waited.\nBob opened the door.')
        chat = Endpoint(lambda kind, payload: _script(payload, [
            _segment(1, 1, translation='Alice đã đợi.'), _segment(2, 2, translation='Bob mở cửa.')]))
        assert prepare_chapter(project, project.chapters()[0], chat)
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        saved['facts'] = [{'sentence': 2, 'quote': 'invented', 'kind': 'diễn biến',
                           'claim': 'Bob opened the door.', 'provenance': 'stated'}]
        saved['pauses'] = [{'sentence': 1, 'after_quote': 'Alice waited.', 'level': 'shorter'}]
        with project.script_transaction():
            project.db.execute("UPDATE script_chunks SET state='failed',result=? WHERE unit=0",
                               (json.dumps({'_repair_candidate': saved, '_repair_attempt': 1}),))
            project.db.execute("UPDATE work SET state='failed' WHERE kind='script'")
            project.db.execute('DELETE FROM script_chunks WHERE unit < -1')
            project.db.execute("DELETE FROM work WHERE kind='script_translation'")
            project.db.execute("UPDATE chapter_runs SET state='failed'")

        def repair(kind, payload):
            assert kind == 'script'
            assert payload['allowed_fields'] == {'/facts/0/sentence': 2, '/facts/0/quote': 'invented'}
            assert 'text_vi' not in json.dumps(payload)
            return {'patches': [{'path': '/facts/0/quote', 'value': 'Bob opened the door.'}]}

        recovered = Endpoint(repair)
        assert prepare_chapter(project, project.chapters()[0], recovered)
        assert [kind for kind, _, _ in recovered.calls] == ['script']
        assert [span.translation for span in project.spans(1, 'vi')] == ['Alice đã đợi.', 'Bob mở cửa.']
        result = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        assert result['pauses'] == saved['pauses']
        assert result['facts'][0]['claim'] == saved['facts'][0]['claim']


def test_missing_exact_temp_quote_stays_rejected_without_repair_or_replay(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A boy waited.')

        def respond(kind, payload):
            assert 'allowed_fields' not in payload
            return _script(payload, temps=[_entity('TEMP_GIRL', 'red-haired girl', 'An invented girl waited.')])

        chat = Endpoint(respond)
        with pytest.raises(ValueError) as failure:
            prepare_chapter(project, project.chapters()[0], chat)
        assert failure.value.path == '/temp_entities/0/sample_context'
        assert len(chat.calls) == 1


def test_paraphrased_temp_descriptions_recover_in_one_bounded_repair(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'The younger lady appeared to be an office worker.\nAn astonished student spoke.')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_WORKER', 'fallback', 'f'),
                                     _mapping('TEMP_STUDENT', 'fallback', 'm')]}
            if 'allowed_fields' in payload:
                assert set(payload['allowed_fields']) == {'/temp_entities/0/description', '/temp_entities/1/description'}
                assert 'source_text' not in payload and 'text_vi' not in json.dumps(payload)
                return {'patches': [{'path': '/temp_entities/0/description', 'value': 'younger lady'},
                                    {'path': '/temp_entities/1/description', 'value': 'astonished student'}]}
            return _script(payload, [_segment(1, 1, speaker='TEMP_WORKER', kind='dialogue'),
                                     _segment(2, 2, speaker='TEMP_STUDENT', kind='dialogue')],
                           [_entity('TEMP_WORKER', 'Young worker on a bus', payload['sentences'][0]['text'], gender='female'),
                            _entity('TEMP_STUDENT', 'Unidentified student who speaks', payload['sentences'][1]['text'])])

        chat = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script', 'reconcile', 'script_translation']
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        assert [row['description'] for row in saved['temp_entities']] == ['younger lady', 'astonished student']


def test_ambiguous_source_match_does_not_guess_sentence(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice waited.\nAlice waited.')

        def respond(kind, payload):
            if 'allowed_fields' in payload:
                return {'patches': []}
            result = _script(payload)
            result['facts'] = [{'sentence': 999, 'quote': 'Alice waited.', 'kind': 'diễn biến',
                                'claim': 'Alice waited.', 'provenance': 'stated'}]
            return result

        chat = Endpoint(respond)
        with pytest.raises(ValueError) as failure:
            prepare_chapter(project, project.chapters()[0], chat)
        assert failure.value.path == '/facts/0/sentence'
        assert len(chat.calls) == MAX_SCHEMA_ATTEMPTS
        assert all(kind == 'script' for kind, _, _ in chat.calls)


@pytest.mark.parametrize('listener', ['conflicting', 'unknown'])
def test_self_listener_never_clears_conflicting_or_unknown_id(tmp_path, listener):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice spoke to Bob.')
        with project.db:
            register_character(project, 'Alice')
            register_character(project, 'Bob')

        def respond(kind, payload):
            if 'allowed_fields' in payload:
                assert '/segments/0/addressee_id' in payload['allowed_fields']
                return {'patches': []}
            codes = {row['canonical_name']: row['id'] for row in payload['registry']}
            result = _script(payload, [_segment(speaker=codes['Alice'], kind='dialogue')])
            result['segments'][0].update(addressee_kind='self',
                addressee_id=codes['Bob'] if listener == 'conflicting' else 'char_UNKNOWN')
            return result

        chat = Endpoint(respond)
        with pytest.raises(ValueError):
            prepare_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == MAX_SCHEMA_ATTEMPTS
        assert all(kind == 'script' for kind, _, _ in chat.calls)





@pytest.mark.parametrize('uncertain_kind', ['script', 'reconcile'])
def test_uncertain_receipts_require_exact_approval_and_resume_completed_work(tmp_path, uncertain_kind):
    root = tmp_path / uncertain_kind / 'book'
    with Project(root, create=True) as project:
        _create(project, 'An unknown voice called.')

        def disconnect(kind, payload):
            if kind == uncertain_kind:
                raise ChatError('Connection interrupted', uncertain=True)
            return _script(payload, [_segment(speaker='TEMP_VOICE', kind='dialogue')],
                           [_entity('TEMP_VOICE', 'unknown voice', 'An unknown voice called.')])

        chat = Endpoint(disconnect)
        with pytest.raises(UncertainError):
            prepare_chapter(project, project.chapters()[0], chat)
        key = tuple(project.db.execute("SELECT chapter,kind,version,unit FROM work WHERE state='uncertain'").fetchone())
        before = len(chat.calls)
        with pytest.raises(UncertainError):
            prepare_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == before
    with Project(root) as project:
        chat = Endpoint(lambda kind, payload: {'mappings': [_mapping('TEMP_VOICE', 'fallback', 'SYS_EXTRA_MALE')]}
                        if kind == 'reconcile' else _script(payload, [
                            _segment(speaker='TEMP_VOICE', kind='dialogue')], [
                            _entity('TEMP_VOICE', 'unknown voice', 'An unknown voice called.')]))
        with pytest.raises(UncertainError):
            prepare_chapter(project, project.chapters()[0], chat, retry_uncertain={(1, 'translate', 'vi', 0)})
        assert not chat.calls
        assert prepare_chapter(project, project.chapters()[0], chat, retry_uncertain={key})
        assert [kind for kind, _, _ in chat.calls] == (
            ['script', 'reconcile', 'script_translation']
            if uncertain_kind == 'script'
            else ['reconcile', 'script_translation']
        )


def test_pause_resume_sends_whole_chapter_once(tmp_path):
    text = ' '.join(f'word{index}.' for index in range(2600))
    paused = False
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)

        def pause_after_reply(kind, payload):
            nonlocal paused
            paused = True
            return _script(payload)

        first = Endpoint(pause_after_reply)
        assert not prepare_chapter(project, project.chapters()[0], first, pause=lambda: paused)
        assert len(first.calls) == 1
        with pytest.raises(ValueError):
            validate_chapter(project, 1)
        resumed = Endpoint()
        assert prepare_chapter(project, project.chapters()[0], resumed)
        script_calls = [payload for kind, payload, _ in first.calls + resumed.calls if kind == 'script']
        assert len(script_calls) == 1
        source = ''.join(sentence['text'] for sentence in script_calls[0]['sentences'])
        assert source == text
        assert [kind for kind, _, _ in resumed.calls] == ['script_translation']
        validate_chapter(project, 1)


def test_whole_chapter_replaces_partial_split_receipts(tmp_path):
    text = ' '.join(f'word{index}.' for index in range(2600))
    cut = text.index('word1300.')
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)
        with project.db:
            project.apply_analysis(1, 0, cut, [AnalysisSpan(0, cut, 'narrator', 'SYS_NARRATOR')], [], {})
            for start, end, state in ((0, cut, 'done'), (cut, len(text), 'failed')):
                project.db.execute('INSERT INTO script_chunks VALUES (?,?,?,?,?,?,?)',
                                   (1, 'vi', start, end, 'split-chapter', state, '{}'))
                project.db.execute('INSERT INTO work VALUES (?,?,?,?,?,?)',
                                   (1, 'script', 'vi', start, 'split-chapter', state))
        chat = Endpoint()
        assert prepare_chapter(project, project.chapters()[0], chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']
        assert ''.join(row['text'] for row in chat.calls[0][1]['sentences']) == text
        assert ''.join(span.text for span in project.spans(1, 'vi')) == text
        validate_chapter(project, 1)


def test_manual_speaker_listener_translation_and_valid_metadata_survive_force(tmp_path):
    first = 'Keep this.\n'
    text = first + 'Replace this.'
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)
        with project.db:
            alice = register_character(project, 'Alice')
            bob = register_character(project, 'Bob')
            project.apply_analysis(1, 0, len(text), [
                AnalysisSpan(0, len(first), 'character', alice, 'character', bob),
                AnalysisSpan(len(first), len(text), 'narrator', 'SYS_NARRATOR')], [], {})
            span = project.spans(1)[0]
            project.db.execute('''UPDATE spans SET manual=1,addressee_manual=1,segment_type='inner_thought',
                speaker_id=?,emotion='calm',pov_type='first_person',pov_character_id=? WHERE id=?''',
                               (alice, alice, span.id))
        project.set_translation(span.id, 'vi', 'Bản sửa tay nguyên vẹn.')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': []}
            codes = {row['canonical_name']: row['id'] for row in payload['registry']}
            assert payload['manual_context'][0]['speaker_id'] == codes['Alice']
            return _script(payload, [_segment(sentence['id'], sentence['id'], speaker=bob, kind='dialogue',
                                              listener=alice) for sentence in payload['sentences']])

        assert prepare_chapter(project, project.chapters()[0], Endpoint(respond), force=True)
        kept = project.spans(1, 'vi')[0]
        assert kept.id == span.id and kept.manual and kept.addressee_manual
        assert kept.character_id == internal_id(project, alice)
        assert kept.addressee_id == internal_id(project, bob)
        assert kept.translation == 'Bản sửa tay nguyên vẹn.'
        assert (kept.segment_type, kept.speaker_id, kept.emotion, kept.pov_character_id) == (
            'inner_thought', alice, 'calm', alice)


def test_unknown_ids_warn_locally_and_incomplete_or_missing_translation_never_render(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'An unknown voice called.')
        chat = Endpoint()
        assert prepare_chapter(project, project.chapters()[0], chat)
        with project.db:
            project.db.execute("UPDATE spans SET speaker_id='char_missing' WHERE chapter=1")
        validate_chapter(project, 1)
        span = project.spans(1, 'vi')[0]
        assert span.speaker_id == 'SYS_EXTRA_MALE'
        assert voice_role_for_span(project, span) == 'extra_male'
        assert project.db.execute("SELECT code FROM script_warnings WHERE chapter=1").fetchone() == ('invalid_speaker_id',)
        with project.db:
            project.db.execute('DELETE FROM translations')
        validate_chapter(project, 1, 'original')
        with pytest.raises(ValueError):
            validate_chapter(project, 1, 'vi')
        with project.db:
            project.save_generated(1, 'vi', {span.id: 'Tiếng gọi.'})
            project.db.execute("DELETE FROM script_chunks WHERE unit=-1")
        with pytest.raises(ValueError):
            validate_chapter(project, 1, 'original')
        assert len(chat.calls) == 2


def test_endpoint_consent_is_required_before_any_receipt_or_request(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'The door opened.')
        with project.db:
            project.db.execute('DELETE FROM consent')
        chat = Endpoint()
        with pytest.raises(ValueError, match='quyền'):
            prepare_chapter(project, project.chapters()[0], chat)
        assert not chat.calls
        assert not project.db.execute("SELECT 1 FROM work WHERE state='uncertain'").fetchone()


def test_no_temp_uses_local_completion_sentinel_and_cached_script(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'The door opened.')
        chat = Endpoint(lambda kind, payload: _script(payload) if kind == 'script' else
                        pytest.fail('No TEMP may send a reconciliation request.'))
        chapter = project.chapters()[0]
        assert prepare_chapter(project, chapter, chat)
        sentinel = project.db.execute('''SELECT state,result FROM script_chunks
            WHERE chapter=? AND version='vi' AND unit=-1''', (chapter.id,)).fetchone()
        assert sentinel[0] == 'done' and json.loads(sentinel[1]) == {'mappings': []}
        assert project.status(chapter.id, 'reconcile', 'vi') == 'done'
        validate_chapter(project, chapter.id)
        assert prepare_chapter(project, chapter, chat)
        assert [kind for kind, _, _ in chat.calls] == ['script', 'script_translation']


def test_prescanned_pov_omitted_on_wire_preserves_manual_rows(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Keep this.\nI remembered.\nI spoke.')
        with project.db:
            alice = register_character(project, 'Alice')
            bob = register_character(project, 'Bob')
            chapter = project.chapters()[0]
            end = chapter.text.index('I remembered.')
            project.apply_analysis(chapter.id, 0, len(chapter.text), [
                AnalysisSpan(0, end, 'character', bob),
                AnalysisSpan(end, len(chapter.text), 'narrator', 'SYS_NARRATOR')], [], {})
            manual = project.spans(chapter.id)[0]
            project.db.execute('''UPDATE spans SET manual=1,segment_type='dialogue',speaker_id=?,
                pov_type='third_person',pov_character_id=NULL WHERE id=?''', (bob, manual.id))
            project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (chapter.id, 'first_person', alice))
        project.set_translation(manual.id, 'vi', 'Giữ nguyên.')

        def respond(kind, payload):
            assert kind == 'script'
            codes = {row['canonical_name']: row['id'] for row in payload['registry']}
            assert (payload['pov_type'], payload['pov_character_id']) == ('first_person', codes['Alice'])
            return {'segments': [
                {'first': 1, 'last': 1, 'speaker_id': codes['Alice'], 'type': 'dialogue', 'text_vi': 'Tôi nói.'},
                {'first': 2, 'last': 2, 'speaker_id': 'n', 'type': 'inner_thought', 'text_vi': 'Tôi nhớ lại.'},
                {'first': 3, 'last': 3, 'speaker_id': codes['Alice'], 'type': 'dialogue', 'text_vi': 'Tôi nói.'}],
                'temp_entities': []}

        assert prepare_chapter(project, chapter, Endpoint(respond), force=True)
        spans = project.spans(chapter.id, 'vi')
        assert (spans[0].id, spans[0].speaker_id, spans[0].translation, spans[0].pov_type) == (
            manual.id, bob, 'Giữ nguyên.', 'third_person')
        assert [voice_role_for_span(project, span) for span in spans[1:]] == [
            f'character:{internal_id(project, alice)}'] * 2


def test_shared_alias_never_silently_merges_different_promotions(tmp_path):
    text = 'The red-haired boy was Charlie.\nCharlie spoke.'
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)
        with project.db:
            alice = register_character(project, 'Alice', aliases=['red-haired boy'])
        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_CHARLIE', 'promote', name='Charlie',
                    evidence=['The red-haired boy was Charlie.', 'Charlie spoke.'])]}
            return _script(payload, [_segment(last=len(payload['sentences']),
                speaker='TEMP_CHARLIE', kind='dialogue')], [_entity('TEMP_CHARLIE', 'red-haired boy',
                    'The red-haired boy was Charlie.', name='Charlie')])
        with pytest.raises(ValueError, match='xung đột'):
            prepare_chapter(project, project.chapters()[0], Endpoint(respond))
        assert resolve_id(project, 'red-haired boy') == alice
        assert resolve_id(project, 'Charlie') is None
        assert len(registry(project)) == 1


@pytest.mark.parametrize('fixed', [False, True])
def test_compact_script_persists_complete_translation_and_reconciles_real_ids(tmp_path, fixed):
    text = ('Alice also called Red waited.\nAlice told Bob to wait.\nI must go.\n'
            'The red-haired boy was Bob.\nBob told Alice yes.\nBob called to everyone.')
    translations = ['Alice, còn gọi là Red, chờ đợi.', 'Bob, cậu đợi đã.', 'Mình phải đi.',
                    'Cậu bé tóc đỏ là Bob.', 'Ừ, Alice.', 'Mọi người, đợi đã!']
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, text)
        with project.db:
            alice = register_character(project, 'Alice', gender='female')
            bob = register_character(project, 'Bob', gender='male')
            if fixed:
                project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'first_person', alice))

        def respond(kind, payload):
            codes = {row['canonical_name']: row['id'] for row in payload['registry']}
            assert all(code.startswith('c') and not code.startswith('char_') for code in codes.values())
            if kind == 'reconcile':
                assert payload['segments'][3]['speaker_id'] == 'TEMP_BOY'
                assert payload['segments'][1]['addressee_id'] == codes['Bob']
                return {'mappings': [_mapping('TEMP_BOY', 'merge', codes['Bob'], gender='male',
                    evidence=['The red-haired boy was Bob.'], aliases=['red-haired boy'])]}
            rows = []
            specifications = [('narration', 'n', None), ('dialogue', codes['Alice'], codes['Bob']),
                              ('inner_thought', codes['Alice'], None), ('dialogue', 'TEMP_BOY', None),
                              ('dialogue', codes['Bob'], codes['Alice']), ('dialogue', codes['Bob'], None)]
            for sid, (segment_type, speaker, listener) in enumerate(specifications, 1):
                row = {'first': sid, 'last': sid, 'type': segment_type, 'speaker_id': speaker,
                       'text_vi': translations[sid - 1]}
                if sid == 2:
                    row['emotion'] = 'anxious'
                if listener:
                    row.update(addressee_kind='character', addressee_id=listener)
                elif sid == 6:
                    row.update(addressee_kind='group', addressee_id=None)
                if not fixed:
                    row.update(pov_type='first_person' if sid <= 3 else 'third_person',
                               pov_character_id=codes['Alice'] if sid <= 3 else None)
                rows.append(row)
            result = {'segments': rows, 'temp_entities': [
                _entity('TEMP_BOY', 'red-haired boy', 'The red-haired boy was Bob.', gender='male')],
                'facts': [{'sentence': 4, 'quote': 'The red-haired boy was Bob.', 'kind': 'nhân vật',
                           'claim': 'Cậu bé tóc đỏ là Bob.', 'provenance': 'stated'}],
                'aliases': [{'sentence': 1, 'quote': 'Alice also called Red waited.',
                             'alias': 'Red', 'canonical_id': codes['Alice']}],
                'pauses': [{'sentence': 3, 'after_quote': 'I must go.', 'level': 'longer'}]}
            if not fixed:
                result.update(pov_type='first_person', pov_character_id=codes['Alice'])
            return result

        endpoint = Endpoint(respond)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        validate_chapter(project, 1)
        spans = project.spans(1, 'vi')
        assert [span.translation for span in spans] == translations
        assert [span.speaker_id for span in spans][1:] == [alice, alice, bob, bob, bob]
        assert spans[1].emotion == 'anxious'
        assert [spans[i].addressee_id for i in (1, 4)] == [internal_id(project, bob), internal_id(project, alice)]
        assert spans[5].addressee_kind == 'group'
        assert spans[2].pov_character_id == alice and spans[2].segment_type == 'inner_thought'
        assert resolve_id(project, 'Red') == alice and resolve_id(project, 'red-haired boy') == bob
        assert project.reading_pauses(1, 'original') == {(spans[2].start, len('I must go.')): 'longer'}
        receipts = [json.loads(row[0]) for row in project.db.execute('SELECT result FROM script_chunks')]
        stored = next(row for row in receipts if 'segments' in row)
        assert stored['segments'][1]['speaker_id'] == alice
        assert stored['segments'][1]['addressee_id'] == bob
        assert stored['segments'][0]['emotion'] == 'neutral'
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']


@pytest.mark.parametrize('fault,code', [
    ('missing', 'coverage'), ('duplicate', 'coverage'), ('reversed', 'coverage'),
    ('protected', 'protected_boundary'), ('temp', 'evidence'), ('undeclared', 'temp_identity'),
    ('listener', 'addressee'), ('unknown', 'identity'), ('conflict', 'pov'),
    ('listener_pair', 'addressee'), ('listener_noncharacter', 'addressee'),
])
def test_compact_invalid_semantics_never_persist_translation(tmp_path, fault, code):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice waited.\nBob spoke.')
        with project.db:
            alice = register_character(project, 'Alice')
            project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'first_person', alice))
            if fault == 'protected':
                project.apply_analysis(1, 0, len(project.chapters()[0].text), [
                    AnalysisSpan(0, len('Alice waited.\n'), 'narrator', 'SYS_NARRATOR'),
                    AnalysisSpan(len('Alice waited.\n'), len(project.chapters()[0].text), 'narrator', 'SYS_NARRATOR')], [], {})
                project.set_translation(project.spans(1)[0].id, 'vi', 'Giữ bản sửa tay.')

        def respond(kind, payload):
            assert kind == 'script'
            if 'allowed_fields' in payload:
                return {'patches': []}
            alice_code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Alice')
            rows = [{'first': sid, 'last': sid, 'type': 'dialogue', 'speaker_id': alice_code, 'text_vi': 'Bản dịch.'}
                    for sid in (1, 2)]
            result = {'segments': rows, 'temp_entities': []}
            if fault == 'missing':
                rows.pop()
            elif fault == 'duplicate':
                rows[1]['first'] = 1
            elif fault == 'reversed':
                rows.reverse()
            elif fault == 'protected':
                rows[:] = [{**rows[0], 'last': 2}]
            elif fault == 'temp':
                rows[0]['speaker_id'] = 'TEMP_BOY'
                result['temp_entities'] = [_entity('TEMP_BOY', 'boy', 'invented source')]
            elif fault == 'undeclared':
                rows[0]['speaker_id'] = 'TEMP_MISSING'
            elif fault == 'listener_pair':
                rows[0].update(addressee_kind='character', addressee_id=None)
            elif fault == 'listener_noncharacter':
                code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Alice')
                rows[0].update(addressee_kind='unknown', addressee_id=code)
            elif fault == 'listener':
                rows[0]['addressee_kind'] = 'character'
            elif fault == 'unknown':
                rows[0]['speaker_id'] = 'c99'
            elif fault == 'conflict':
                rows[0].update(pov_type='third_person', pov_character_id=None)
            return result

        endpoint = Endpoint(respond)
        with pytest.raises(ValueError) as failure:
            prepare_chapter(project, project.chapters()[0], endpoint, force=True)
        assert failure.value.code == code
        assert len(endpoint.calls) == (MAX_SCHEMA_ATTEMPTS if fault in {
            'unknown', 'undeclared', 'listener', 'listener_pair', 'listener_noncharacter'} else 1)
        assert [span.translation for span in project.spans(1, 'vi')] == (
            ['Giữ bản sửa tay.', None] if fault == 'protected' else [])
        assert not project.db.execute("SELECT 1 FROM script_chunks WHERE state='done'").fetchone()


def test_legacy_full_receipt_resumes_without_codebook_or_resending_paid_chunk(tmp_path):
    root = tmp_path / 'book'
    paused = False
    with Project(root, create=True) as project:
        _create(project, 'The red-haired boy was Bob.')
        with project.db:
            bob = register_character(project, 'Bob', gender='male')
        def legacy_reply(kind, payload):
            if kind == 'reconcile':
                code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Bob')
                return {'mappings': [_mapping('TEMP_BOY', 'merge', code, gender='male',
                    evidence=['The red-haired boy was Bob.'])]}
            assert kind == 'script'
            return _script(payload, [_segment(speaker='TEMP_BOY', kind='dialogue', listener=bob)], [
                _entity('TEMP_BOY', 'red-haired boy', 'The red-haired boy was Bob.', gender='male')])
        def paid_translation(payload):
            nonlocal paused
            paused = True
            return {'translations': [{'id': row['id'], 'text_vi': 'Bản dịch đã trả tiền.'}
                                     for row in payload['segments']]}
        assert not prepare_chapter(project, project.chapters()[0], Endpoint(
            legacy_reply, translate=paid_translation), pause=lambda: paused)
        receipt = project.db.execute('SELECT fingerprint,result FROM script_chunks WHERE unit=0').fetchone()
        saved = json.loads(receipt[1])
        saved['segments'][0]['speaker_id'] = 'TEMP_BOY'
        assert saved['segments'][0]['addressee_id'] == bob
        with project.db:
            project.db.execute(
                "UPDATE script_chunks SET result=? WHERE unit=0",
                (json.dumps(saved, ensure_ascii=False),),
            )
            project.db.execute('DELETE FROM script_chunks WHERE unit < 0')
            project.db.execute("DELETE FROM work WHERE kind!='script'")
            project.db.execute("UPDATE chapter_runs SET state='pending'")
        with project.db:
            register_character(project, 'Alice')
    with Project(root) as project:
        def finish(kind, payload):
            assert kind == 'reconcile'
            code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Bob')
            return {'mappings': [_mapping('TEMP_BOY', 'merge', code, gender='male',
                evidence=['The red-haired boy was Bob.'])]}
        endpoint = Endpoint(finish)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['reconcile']
        assert project.spans(1, 'vi')[0].speaker_id == bob
        assert project.spans(1, 'vi')[0].translation == 'Bản dịch đã trả tiền.'
        assert project.db.execute('SELECT fingerprint FROM script_chunks WHERE unit=0').fetchone()[0] == receipt[0]
        offline = Endpoint(lambda *_: pytest.fail('Completed receipts must not require paid replay.'))
        assert prepare_chapter(project, project.chapters()[0], offline)


@pytest.mark.parametrize('uncertain', [False, True])
def test_translation_failure_resumes_confirmed_metadata_without_resending_segmentation(tmp_path, uncertain):
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _create(project, 'One.\nTwo.')
        def translate(payload):
            assert [(row['id'], row['first'], row['last']) for row in payload['segments']] == [(1, 1, 1), (2, 2, 2)]
            raise ChatError('Translation interrupted', uncertain=uncertain)
        endpoint = Endpoint(lambda kind, payload: _script(payload, [_segment(), _segment(2, 2)]),
                            translate=translate)
        with pytest.raises(UncertainError if uncertain else ChatError):
            prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'script_translation']
        assert all(span.translation is None for span in project.spans(1, 'vi'))
        metadata = project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0]
        assert all('text_vi' not in row for row in json.loads(metadata)['segments'])
        keys = {tuple(row) for row in project.db.execute(
            "SELECT chapter,kind,version,unit FROM work WHERE state='uncertain'")}
        assert keys == ({(1, 'script_translation', 'vi', 0)} if uncertain else set())
    with Project(root) as project:
        endpoint = Endpoint(lambda *_: pytest.fail('Confirmed metadata must not be regenerated'),
            translate=lambda payload: {'translations': [
                {'id': 1, 'text_vi': 'Một.'}, {'id': 2, 'text_vi': 'Hai.'}]})
        if uncertain:
            with pytest.raises(UncertainError):
                prepare_chapter(project, project.chapters()[0], endpoint)
            assert not endpoint.calls
        assert prepare_chapter(project, project.chapters()[0], endpoint, retry_uncertain=keys)
        assert [kind for kind, _, _ in endpoint.calls] == ['script_translation']
        assert [span.translation for span in project.spans(1, 'vi')] == ['Một.', 'Hai.']
        assert project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0] == metadata


@pytest.mark.parametrize('fault', ['changed_id', 'missing_id', 'duplicate_id', 'metadata_edit', 'blank'])
def test_translation_response_cannot_change_confirmed_metadata_or_segment_ids(tmp_path, fault):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'One.\nTwo.')
        def translate(payload):
            rows = [{'id': 1, 'text_vi': 'Một.'}, {'id': 2, 'text_vi': 'Hai.'}]
            if fault == 'changed_id':
                rows[1]['id'] = 3
            elif fault == 'missing_id':
                rows.pop()
            elif fault == 'duplicate_id':
                rows[1]['id'] = 1
            elif fault == 'metadata_edit':
                rows[0]['speaker_id'] = 'm'
            else:
                rows[0]['text_vi'] = ' '
            return {'translations': rows}
        endpoint = Endpoint(lambda kind, payload: _script(payload, [_segment(), _segment(2, 2)]),
                            translate=translate)
        with pytest.raises((ChatError, ValueError)):
            prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls].count('script') == 1
        assert all(kind == 'script_translation' for kind, _, _ in endpoint.calls[1:])
        assert all(span.translation is None for span in project.spans(1, 'vi'))
        assert project.status(1, 'translate', 'vi') != 'done'


@pytest.mark.parametrize('resume', [False, True])
def test_sentence_translations_merge_into_confirmed_segments_without_paid_replay(tmp_path, monkeypatch, resume):
    from story_audiobook.pipeline import script_pipeline

    root = tmp_path / 'book'
    translations = ['Một.\n\n', 'Hai.', 'Ba.', ' Bốn.']
    parse = script_pipeline._translated_result
    with Project(root, create=True) as project:
        _create(project, 'One.\nTwo.\nThree.\nFour.')
        with project.script_transaction():
            alice = register_character(project, 'Alice')
        def respond(kind, payload):
            return _script(payload, [_segment(1, 2, speaker=alice, kind='dialogue', listener=alice),
                                     _segment(3, 4)])
        endpoint = Endpoint(respond, translate=lambda payload: {'translations': [
            {'id': index, 'text_vi': text} for index, text in enumerate(translations, 1)]})
        if resume:
            def old_parser(raw, metadata):
                raise script_pipeline._InvalidScript('Old segment-only validation', 'translation')
            monkeypatch.setattr(script_pipeline, '_translated_result', old_parser)
            with pytest.raises(ValueError, match='Old segment-only'):
                prepare_chapter(project, project.chapters()[0], endpoint)
            monkeypatch.setattr(script_pipeline, '_translated_result', parse)
            assert all(span.translation is None for span in project.spans(1, 'vi'))
        else:
            assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'script_translation']
        metadata = project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0]
    with Project(root) as project:
        endpoint = Endpoint(lambda *_: pytest.fail('Must reuse paid output'),
                            translate=lambda _: pytest.fail('Must not translate again'))
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert not endpoint.calls
        spans = project.spans(1, 'vi')
        assert [span.translation for span in spans] == ['Một.\n\nHai.', 'Ba. Bốn.']
        assert spans[0].speaker_id == alice and spans[0].addressee_id == internal_id(project, alice)
        assert spans[1].speaker_id == 'SYS_NARRATOR'
        receipt = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        saved = json.loads(metadata)
        assert [{key: value for key, value in row.items() if key != 'text_vi'}
                for row in receipt['segments']] == saved['segments']
        assert project.status(1, 'translate', 'vi') == 'done'


@pytest.mark.parametrize('fault', ['missing', 'duplicate', 'reordered', 'extra', 'blank'])
def test_invalid_sentence_translation_coverage_is_not_guessed_or_persisted(tmp_path, fault):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'One.\nTwo.\nThree.\nFour.')
        def translate(payload):
            rows = [{'id': index, 'text_vi': f'Câu {index}.'} for index in range(1, 5)]
            if fault == 'missing':
                rows.pop()
            elif fault == 'duplicate':
                rows[-1]['id'] = 3
            elif fault == 'reordered':
                rows[0], rows[1] = rows[1], rows[0]
            elif fault == 'extra':
                rows.append({'id': 5, 'text_vi': 'Thừa.'})
            else:
                rows[2]['text_vi'] = ' \n '
            return {'translations': rows}
        endpoint = Endpoint(lambda kind, payload: _script(payload, [_segment(1, 2), _segment(3, 4)]),
                            translate=translate)
        with pytest.raises(ValueError):
            prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'script_translation']
        assert all(span.translation is None for span in project.spans(1, 'vi'))
        assert project.status(1, 'translate', 'vi') != 'done'


@pytest.mark.parametrize('listener_kind,listener_id', [('character', None), ('unknown', 'c1')])
def test_listener_pair_repair_changes_only_metadata_before_translation(tmp_path, listener_kind, listener_id):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Alice spoke.')
        with project.db:
            alice = register_character(project, 'Alice')
        def respond(kind, payload):
            assert kind == 'script'
            if 'allowed_fields' in payload:
                assert payload['allowed_fields'] == {'/segments/0/addressee_kind': listener_kind,
                                                      '/segments/0/addressee_id': listener_id}
                assert 'text_vi' not in json.dumps(payload)
                return {'patches': [{'path': '/segments/0/addressee_kind', 'value': 'character'},
                                    {'path': '/segments/0/addressee_id', 'value': 'c1'}]}
            result = _script(payload, [_segment(kind='dialogue', speaker=alice)])
            result['segments'][0].update(addressee_kind=listener_kind, addressee_id=listener_id)
            return result
        def translate(payload):
            segment, = payload['segments']
            assert (segment['addressee_kind'], segment['addressee_id']) == ('character', 'c1')
            return {'translations': [{'id': 1, 'text_vi': 'Alice, đợi đã.'}]}
        endpoint = Endpoint(respond, translate=translate)
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'script', 'script_translation']
        span, = project.spans(1, 'vi')
        assert (span.translation, span.addressee_kind, span.addressee_id) == (
            'Alice, đợi đã.', 'character', internal_id(project, alice))


def test_legacy_paid_candidate_repairs_metadata_without_regenerating_translation(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'A voice called.')
        assert prepare_chapter(project, project.chapters()[0], Endpoint(lambda kind, payload: _script(
            payload, [_segment(translation='Bản dịch đã thanh toán.')])))
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()[0])
        saved['segments'][0]['speaker_id'] = 'BAD'
        with project.script_transaction():
            project.db.execute("UPDATE script_chunks SET state='failed',result=? WHERE unit=0",
                (json.dumps({'_repair_candidate': saved, '_repair_attempt': 1}),))
            project.db.execute('DELETE FROM script_chunks WHERE unit < 0')
            project.db.execute("DELETE FROM work WHERE kind!='script'")
            project.db.execute("UPDATE work SET state='failed' WHERE kind='script'")
            project.db.execute("UPDATE chapter_runs SET state='failed'")
        def repair(kind, payload):
            assert kind == 'script'
            assert payload['allowed_fields'] == {'/segments/0/speaker_id': 'BAD'}
            assert 'Bản dịch đã thanh toán.' not in json.dumps(payload, ensure_ascii=False)
            return {'patches': [{'path': '/segments/0/speaker_id', 'value': 'n'}]}
        endpoint = Endpoint(repair, translate=lambda _: pytest.fail('Legacy paid text must not be translated again'))
        assert prepare_chapter(project, project.chapters()[0], endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script']
        span, = project.spans(1, 'vi')
        assert span.translation == 'Bản dịch đã thanh toán.' and span.speaker_id == 'SYS_NARRATOR'


@pytest.mark.parametrize('fixed', [False, True])
@pytest.mark.parametrize('pause_stage', ['metadata', 'translation'])
def test_unresolved_first_person_survives_pause_reopen_without_paid_replay(tmp_path, fixed, pause_stage):
    root = tmp_path / 'book'
    paused = False
    unresolved = {'pov_type': 'first_person', 'pov_character_id': None}
    with Project(root, create=True) as project:
        _create(project, 'I waited.\nI must go.\nAlice called.\nThey shouted.')
        with project.db:
            alice = register_character(project, 'Alice', gender='female')
            if fixed:
                project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'first_person', None))
        project.set_voice('vi', f'character:{internal_id(project, alice)}', 'kokoro:fixture', 'saved', locked=True)

        def respond(kind, payload):
            nonlocal paused
            assert kind == 'script' and 'allowed_fields' not in payload
            if fixed:
                assert (payload['pov_type'], payload['pov_character_id']) == ('first_person', None)
            code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Alice')
            rows = [dict(_segment(1, 1, speaker=code), **unresolved),
                    dict(_segment(2, 2, speaker=code, kind='inner_thought'), **unresolved),
                    dict(_segment(3, 3, speaker=code, kind='dialogue'), **unresolved),
                    dict(_segment(4, 4, speaker='g', kind='dialogue'), **unresolved)]
            if fixed:
                for row in rows:
                    del row['pov_type'], row['pov_character_id']
            result = _script(payload, rows)
            if fixed:
                del result['pov_type'], result['pov_character_id']
            else:
                result.update(unresolved)
            paused = pause_stage == 'metadata'
            return result

        def translate(payload):
            nonlocal paused
            assert all((row['pov_type'], row['pov_character_id']) == ('first_person', None)
                       for row in payload['segments'])
            assert [row['speaker_id'] for row in payload['segments']] == ['n', 'n', 'c1', 'g']
            paused = pause_stage == 'translation'
            return {'translations': [{'id': index, 'text_vi': text} for index, text in enumerate(
                ['Tôi đợi.', 'Mình phải đi.', 'Alice gọi.', 'Họ hét lên.'], 1)]}

        first = Endpoint(respond, translate=translate)
        assert not prepare_chapter(project, project.chapters()[0], first, pause=lambda: paused)
        metadata = project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0]
        receipt = project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone()
    with Project(root) as project:
        resumed = Endpoint(lambda *_: pytest.fail('Paid metadata must not be repaired or regenerated'),
                           translate=lambda payload: {'translations': [
                               {'id': index, 'text_vi': text} for index, text in enumerate(
                                   ['Tôi đợi.', 'Mình phải đi.', 'Alice gọi.', 'Họ hét lên.'], 1)]})
        chapter = project.chapters()[0]
        assert prepare_chapter(project, chapter, resumed)
        validate_chapter(project, chapter.id)
        spans = project.spans(chapter.id, 'vi')
        assert [(span.pov_type, span.pov_character_id) for span in spans] == [('first_person', None)] * 4
        assert [span.speaker_id for span in spans] == ['SYS_NARRATOR', 'SYS_NARRATOR', alice, 'SYS_CROWD']
        assert [voice_role_for_span(project, span) for span in spans] == ['narrator', 'narrator', 'character:1', 'crowd']
        assert [span.translation for span in spans] == ['Tôi đợi.', 'Mình phải đi.', 'Alice gọi.', 'Họ hét lên.']
        assert len(registry(project)) == 1
        assert project.voice_assignments('vi', 'kokoro')['character:1'] == ('kokoro:fixture', 'saved', True)
        assert project.db.execute("SELECT DISTINCT code FROM script_warnings WHERE chapter=1").fetchall() == [('unresolved_pov',)]
        assert project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0] == metadata
        if receipt:
            assert project.db.execute('SELECT result FROM script_chunks WHERE unit=0').fetchone() == receipt
        assert [kind for kind, _, _ in first.calls + resumed.calls] == ['script', 'script_translation']
        assert prepare_chapter(project, chapter, resumed)
        assert len(resumed.calls) == (1 if pause_stage == 'metadata' else 0)


def test_unresolved_chapters_do_not_inherit_later_named_or_external_pov(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'I waited.', 'I ran.', 'My name is Alice.', 'Alice waited.')
        with project.db:
            alice = register_character(project, 'Alice', gender='female')
            project.db.executemany('INSERT INTO chapter_povs VALUES (?,?,?)', [
                (1, 'first_person', None), (2, 'first_person', None),
                (3, 'first_person', alice), (4, 'third_person', None)])
        endpoint = Endpoint(lambda kind, payload: {'segments': [
            {'first': 1, 'last': 1, 'type': 'narration', 'speaker_id': 'n'}], 'temp_entities': []})
        for chapter in project.chapters():
            assert prepare_chapter(project, chapter, endpoint)
        spans = [project.spans(chapter.id, 'vi')[0] for chapter in project.chapters()]
        assert [(span.pov_type, span.pov_character_id) for span in spans] == [
            ('first_person', None), ('first_person', None), ('first_person', alice), ('third_person', None)]
        assert [voice_role_for_span(project, span) for span in spans] == [
            'narrator', 'narrator', 'character:1', 'narrator']
        assert [row[0] for row in project.db.execute('SELECT DISTINCT chapter FROM script_warnings ORDER BY chapter')] == [1, 2]
        assert len(registry(project)) == 1


@pytest.mark.parametrize('fallback', ['SYS_EXTRA_MALE', 'SYS_EXTRA_FEMALE', 'SYS_CROWD'])
def test_temp_pov_extra_fallback_retains_unresolved_narration_not_extra_dialogue(tmp_path, fallback):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'I am a traveler.\nI wondered.\nThe traveler called.')
        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_TRAVELER', 'fallback', fallback,
                    gender='female' if fallback == 'SYS_EXTRA_FEMALE' else 'unknown')]}
            result = _script(payload, [
                _segment(1, 1, speaker='TEMP_TRAVELER', pov='TEMP_TRAVELER'),
                _segment(2, 2, speaker='TEMP_TRAVELER', kind='inner_thought', pov='TEMP_TRAVELER'),
                _segment(3, 3, speaker='TEMP_TRAVELER', kind='dialogue', pov='TEMP_TRAVELER')],
                [_entity('TEMP_TRAVELER', 'traveler', 'I am a traveler.')])
            result.update(pov_type='first_person', pov_character_id='TEMP_TRAVELER')
            return result
        assert prepare_chapter(project, project.chapters()[0], Endpoint(respond))
        spans = project.spans(1, 'vi')
        assert [(span.pov_type, span.pov_character_id) for span in spans] == [('first_person', None)] * 3
        assert [span.speaker_id for span in spans] == ['SYS_NARRATOR', 'SYS_NARRATOR', fallback]
        assert [voice_role_for_span(project, span) for span in spans] == [
            'narrator', 'narrator', {'SYS_EXTRA_MALE': 'extra_male', 'SYS_EXTRA_FEMALE': 'extra_female', 'SYS_CROWD': 'crowd'}[fallback]]
        assert registry(project) == []


def test_unresolved_authoritative_pov_preserves_manual_identity_translation_and_voice_lock(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        text = 'Keep this.\nI waited.'
        _create(project, text)
        with project.db:
            alice = register_character(project, 'Alice', gender='female')
            split = text.index('I waited.')
            project.apply_analysis(1, 0, len(text), [
                AnalysisSpan(0, split, 'character', alice),
                AnalysisSpan(split, len(text), 'narrator', 'SYS_NARRATOR')], [], {})
            manual = project.spans(1)[0]
            project.db.execute('''UPDATE spans SET manual=1,segment_type='inner_thought',
                speaker_id=?,pov_type='first_person',pov_character_id=? WHERE id=?''', (alice, alice, manual.id))
            project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'first_person', None))
        project.set_translation(manual.id, 'vi', 'Giữ lời sửa tay.')
        project.set_voice('vi', 'character:1', 'kokoro:fixture', 'saved', locked=True)
        endpoint = Endpoint(lambda kind, payload: {'segments': [
            {'first': 1, 'last': 1, 'type': 'narration', 'speaker_id': 'n'},
            {'first': 2, 'last': 2, 'type': 'inner_thought', 'speaker_id': 'n'}], 'temp_entities': []})
        assert prepare_chapter(project, project.chapters()[0], endpoint, force=True)
        kept, unresolved = project.spans(1, 'vi')
        assert (kept.id, kept.manual, kept.segment_type, kept.speaker_id, kept.pov_type, kept.pov_character_id,
                kept.translation) == (manual.id, True, 'inner_thought', alice, 'first_person', alice, 'Giữ lời sửa tay.')
        assert (unresolved.pov_type, unresolved.pov_character_id, unresolved.speaker_id) == (
            'first_person', None, 'SYS_NARRATOR')
        assert [voice_role_for_span(project, span) for span in (kept, unresolved)] == ['character:1', 'narrator']
        assert project.voice_assignments('vi', 'kokoro')['character:1'] == ('kokoro:fixture', 'saved', True)


def test_invalid_concrete_pov_does_not_become_a_legitimate_unresolved_narrator(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'I waited.')
        assert prepare_chapter(project, project.chapters()[0], Endpoint())
        with project.db:
            project.db.execute("UPDATE spans SET pov_type='first_person',pov_character_id='char_missing' WHERE chapter=1")
        validate_chapter(project, 1)
        span, = project.spans(1, 'vi')
        assert (span.pov_type, span.pov_character_id, span.speaker_id) == ('third_person', None, 'SYS_EXTRA_MALE')
        assert project.db.execute('SELECT code FROM script_warnings').fetchall() == [('invalid_pov_id',)]
        assert voice_role_for_span(project, span) == 'extra_male'


def test_prescanned_third_person_inner_thought_and_saved_metadata_recovery(tmp_path):
    from story_audiobook.pipeline.script_pipeline import _reconciliation

    with Project(tmp_path / 'book', create=True) as project:
        text = 'Alice thought carefully. Bob spoke softly.'
        _create(project, text)
        alice = register_character(project, 'Alice', gender='female')
        bob = register_character(project, 'Bob', gender='male')
        # Legacy protected span with empty speaker_id should normalize cleanly.
        project.apply_analysis(1, 0, len(text), [
            AnalysisSpan(0, len('Alice thought carefully. '), 'character', alice),
            AnalysisSpan(len('Alice thought carefully. '), len(text), 'narrator', ''),
        ], [], {})
        spans = project.spans(1)
        project.set_translation(spans[1].id, 'vi', 'Bob đã nói khẽ.')
        with project.db:
            project.db.execute("UPDATE spans SET speaker_id='' WHERE id=?", (spans[1].id,))
            project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'third_person', None))

        endpoint = Endpoint(lambda kind, payload: {'segments': [
            {'first': 1, 'last': 1, 'type': 'inner_thought',
             'speaker_id': next(r['id'] for r in payload['registry'] if r['canonical_name'] == 'Alice')},
            {'first': 2, 'last': 2, 'type': 'narration', 'speaker_id': 'n'},
        ], 'temp_entities': []})
        assert prepare_chapter(project, project.chapters()[0], endpoint, force=True)
        thought, _ = project.spans(1, 'vi')
        assert thought.speaker_id == alice

        # Cached metadata referencing a character dropped from reduced roster or invalid alias must not crash.
        assert project.db.execute(
            "SELECT 1 FROM script_chunks WHERE chapter=1 AND version='vi' AND unit=-2"
        ).fetchone()
        saved_row = project.db.execute(
            "SELECT result, fingerprint FROM script_chunks WHERE chapter=1 AND version='vi' AND unit=-2"
        ).fetchone()
        cached_meta = json.loads(saved_row[0])
        cached_meta['segments'][0]['speaker_id'] = bob
        with project.db:
            project.db.execute(
                "UPDATE script_chunks SET result=? WHERE chapter=1 AND version='vi' AND unit=-2",
                (json.dumps(cached_meta),),
            )
            project.db.execute("UPDATE chapter_runs SET state='pending' WHERE chapter=1")
            project.db.execute("UPDATE work SET state='pending' WHERE chapter=1")
        # Force saved_metadata validation failure with a bad character ID -> falls back cleanly to regeneration.
        bad_meta = dict(cached_meta, segments=[dict(cached_meta['segments'][0], speaker_id='char_missing'),
                                             cached_meta['segments'][1]])
        with project.db:
            project.db.execute(
                "UPDATE script_chunks SET result=? WHERE chapter=1 AND version='vi' AND unit=-2",
                (json.dumps(bad_meta),),
            )
        assert prepare_chapter(project, project.chapters()[0], endpoint)

        # System/prefix alias in reconciliation must fail validation rather than crashing add_alias.
        with pytest.raises(ValueError):
            _reconciliation(
                project,
                {'mappings': [{
                    'temp_id': 'TEMP_1', 'action': 'merge', 'speaker_id': alice,
                    'canonical_name': None, 'gender': 'female',
                    'aliases': ['SYS_NARRATOR'],
                    'evidence': [{'quote': 'Alice'}],
                }]},
                {'TEMP_1': {'temp_id': 'TEMP_1', 'description': 'Alice', 'gender': 'female'}},
                'Alice SYS_NARRATOR',
            )


def test_translation_prompt_continuity_and_style_guide_reuse_metadata(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        source = tmp_path / 'book.txt'
        source.write_text('First line.\nSecond line.', encoding='utf-8')
        project.append_volume(source, [
            DraftChapter('Ch 1', 'First line.'),
            DraftChapter('Ch 2', 'Second line.'),
        ])
        project.set_setting('translation_style', 'Mộc mạc, súc tích')

        def translate(payload):
            text = 'Bản dịch chương một.' if payload['chapter'] == 'Ch 1' else 'Bản dịch chương hai.'
            return {'translations': [{'id': row['id'], 'text_vi': text} for row in payload['segments']]}

        chat = Endpoint(translate=translate)
        project.allow_endpoint(chat.config.base_url)
        chapters = project.chapters()
        assert prepare_chapter(project, chapters[0], chat)
        assert prepare_chapter(project, chapters[1], chat)

        ch1_script, ch1_trans, ch2_script, ch2_trans = chat.calls
        assert ch1_script[0] == 'script' and ch1_trans[0] == 'script_translation'
        assert ch2_script[0] == 'script' and ch2_trans[0] == 'script_translation'
        assert 'style_guide' not in ch1_script[1]
        assert 'previous_translation_sample' not in ch1_script[1]
        assert ch1_trans[1]['style_guide'] == 'Mộc mạc, súc tích'
        assert 'previous_translation_sample' not in ch1_trans[1]
        assert 'style_guide' not in ch2_script[1]
        assert 'previous_translation_sample' not in ch2_script[1]
        assert ch2_trans[1]['style_guide'] == 'Mộc mạc, súc tích'
        assert ch2_trans[1]['previous_translation_sample'] == 'Bản dịch chương một.'
        for needle in ('inner_thought', 'dialogue', 'registry', 'một cách', 'style_guide'):
            assert needle in ch1_trans[2]

        project.set_setting('translation_style', 'Trang trọng, cổ phong')
        chat2 = Endpoint(translate=translate)
        assert prepare_chapter(project, chapters[1], chat2)
        assert [kind for kind, _, _ in chat2.calls] == ['script_translation']
        assert chat2.calls[0][1]['style_guide'] == 'Trang trọng, cổ phong'
        assert chat2.calls[0][1]['previous_translation_sample'] == 'Bản dịch chương một.'


def test_uncertain_script_chunks_without_work_block_correct_phase_and_allow_explicit_retry(tmp_path):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'One sentence.')
        chapter = project.chapters()[0]
        endpoint = Endpoint(
            lambda kind, payload: _script(payload, [_segment(1, 1)]),
            translate=lambda payload: {'translations': [{'id': 1, 'text_vi': 'Một câu.'}]},
        )

        # 1) Orphan Phase-1 metadata uncertain chunk (unit=-2) with no work row blocks analyze_chapter
        with project.script_transaction():
            project.db.execute(
                "INSERT INTO script_chunks(chapter,version,unit,end_offset,fingerprint,state,result) "
                "VALUES (?,'vi',-2,?,'fp-meta','uncertain','{}')",
                (chapter.id, len(chapter.text)),
            )
        with pytest.raises(UncertainError):
            analyze_chapter(project, chapter, endpoint)
        assert not endpoint.calls
        assert analyze_chapter(project, chapter, endpoint, retry_uncertain={(chapter.id, 'script', 'vi', 0)})
        assert [kind for kind, _, _ in endpoint.calls] == ['script']
        assert project.db.execute(
            "SELECT state FROM script_chunks WHERE chapter=? AND version='vi' AND unit=-2", (chapter.id,)
        ).fetchone() == ('done',)

        # 2) Orphan Phase-1 reconcile uncertain chunk (unit=-1) with no work row blocks analyze_chapter
        endpoint.calls.clear()
        with project.script_transaction():
            project.db.execute("DELETE FROM work WHERE chapter=? AND kind='reconcile'", (chapter.id,))
            project.db.execute(
                "UPDATE script_chunks SET state='uncertain' WHERE chapter=? AND version='vi' AND unit=-1",
                (chapter.id,),
            )
        with pytest.raises(UncertainError):
            analyze_chapter(project, chapter, endpoint)
        assert not endpoint.calls
        assert analyze_chapter(
            project, chapter, endpoint, retry_uncertain={(chapter.id, 'reconcile', 'vi', 0)}, force=True
        )
        assert project.db.execute(
            "SELECT state FROM script_chunks WHERE chapter=? AND version='vi' AND unit=-1", (chapter.id,)
        ).fetchone() == ('done',)

        # 3) Orphan Phase-2 translation uncertain chunk (unit=0) blocks translate_chapter, NOT analyze_chapter
        endpoint.calls.clear()
        with project.script_transaction():
            project.db.execute("DELETE FROM work WHERE chapter=? AND kind='script_translation'", (chapter.id,))
            project.db.execute(
                "INSERT OR REPLACE INTO script_chunks(chapter,version,unit,end_offset,fingerprint,state,result) "
                "VALUES (?,'vi',0,?,'fp-trans','uncertain','{}')",
                (chapter.id, len(chapter.text)),
            )
        assert analyze_chapter(project, chapter, endpoint)
        assert not endpoint.calls
        with pytest.raises(UncertainError):
            translate_chapter(project, chapter, endpoint)
        assert not endpoint.calls
        assert translate_chapter(
            project, chapter, endpoint, retry_uncertain={(chapter.id, 'script_translation', 'vi', 0)}
        )
        assert [kind for kind, _, _ in endpoint.calls] == ['script_translation']
        assert project.db.execute(
            "SELECT state FROM script_chunks WHERE chapter=? AND version='vi' AND unit=0", (chapter.id,)
        ).fetchone() == ('done',)


@pytest.mark.parametrize('descriptor,name,quotes,confirmed', [
    ('the scout', 'Emi', ['I met the scout.', 'Several days later Emi arrived.'], False),
    ('the scout', 'Ann', ['I met the scout Anna.'], False),
    ('the scout', 'Emi', ['I met the scout Emi.'], True),
    ('会長', '田中', ['会長の田中が話した。'], True),
])
def test_temp_merge_checks_a_complete_name_in_the_supporting_quote(tmp_path, descriptor, name, quotes, confirmed):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, '\n'.join(quotes))
        with project.db:
            target = register_character(project, name, gender='female')

        def respond(kind, payload):
            if kind == 'reconcile':
                return {'mappings': [_mapping('TEMP_1', 'merge', target, gender='female', evidence=quotes)]}
            return _script(payload, [_segment(last=len(payload['sentences']), speaker='TEMP_1', kind='dialogue')],
                           [_entity('TEMP_1', descriptor, quotes[0], gender='female')])

        assert analyze_chapter(project, project.chapters()[0], Endpoint(respond))
        assert project.spans(1)[0].speaker_id == (target if confirmed else 'SYS_EXTRA_FEMALE')
        assert resolve_id(project, descriptor) == (target if confirmed else None)


def test_unproven_temp_merge_declines_to_gendered_extra_while_preserving_valid_mappings(tmp_path):
    from story_audiobook.pipeline.script_pipeline import _UNPROVEN_MERGE_REVIEW

    source = (
        'The student council president stepped forward.\n'
        'He was Horikita\u2019s brother.\n'
        'A quiet bystander whispered.\n'
        'The red-haired boy was Sudou.\n'
        'The mysterious upperclassman smiled.'
    )
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, source)
        with project.db:
            horikita = register_character(project, 'Horikita Manabu', gender='male')
            sudou = register_character(project, 'Sudou', gender='male')
            kushida = register_character(project, 'Kushida', gender='female')

        def respond(kind, payload):
            codes = {row['canonical_name']: row['id'] for row in payload['registry']}
            if kind == 'reconcile':
                return {'mappings': [
                    _mapping(
                        'TEMP_1', 'merge', codes['Horikita Manabu'], gender='male',
                        aliases=['student council president'],
                        evidence=[
                            'The student council president stepped forward.',
                            'He was Horikita\u2019s brother.',
                        ],
                    ),
                    _mapping('TEMP_2', 'fallback', 'f', gender='female'),
                    _mapping(
                        'TEMP_3', 'merge', codes['Sudou'], gender='male',
                        aliases=['red-haired boy'],
                        evidence=['The red-haired boy was Sudou.'],
                    ),
                    _mapping(
                        'TEMP_4', 'merge', codes['Kushida'], gender='female',
                        aliases=['mysterious upperclassman'],
                        evidence=['The mysterious upperclassman smiled.'],
                    ),
                ]}
            return _script(
                payload,
                [
                    _segment(1, 2, speaker='TEMP_1', kind='dialogue'),
                    _segment(3, 3, speaker='TEMP_2', kind='dialogue'),
                    _segment(4, 4, speaker='TEMP_3', kind='dialogue'),
                    _segment(5, 5, speaker='TEMP_4', kind='dialogue'),
                ],
                [
                    _entity('TEMP_1', 'student council president', 'The student council president stepped forward.',
                            gender='male', name=''),
                    _entity('TEMP_2', 'quiet bystander', 'A quiet bystander whispered.', gender='female', name=''),
                    _entity('TEMP_3', 'red-haired boy', 'The red-haired boy was Sudou.', gender='male', name=''),
                    _entity('TEMP_4', 'mysterious upperclassman', 'The mysterious upperclassman smiled.',
                            gender='female', name=''),
                ],
            )

        def translate(payload):
            assert all(not row['speaker_id'].startswith('TEMP_') for row in payload['segments'])
            return {'translations': [
                {'id': row['id'], 'text_vi': f'Đoạn dịch {row["id"]}.'}
                for row in payload['segments']
            ]}

        endpoint = Endpoint(respond, translate=translate)
        chapter = project.chapters()[0]
        assert analyze_chapter(project, chapter, endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile']
        reconcile_instruction = endpoint.calls[1][2]
        assert 'action="fallback"' in reconcile_instruction and 'family relationships' in reconcile_instruction

        roster = {row['id']: row for row in registry(project)}
        assert len(roster) == 3
        assert roster[horikita]['aliases'] == []
        assert roster[kushida]['aliases'] == []
        assert 'red-haired boy' in roster[sudou]['aliases']
        assert resolve_id(project, 'student council president') is None
        assert resolve_id(project, 'mysterious upperclassman') is None
        assert resolve_id(project, 'red-haired boy') == sudou

        spans = project.spans(chapter.id)
        assert [span.speaker_id for span in spans] == ['SYS_EXTRA_MALE', 'SYS_EXTRA_FEMALE', sudou, 'SYS_EXTRA_FEMALE']
        assert [span.role for span in spans] == ['extra_male', 'extra_female', 'character', 'extra_female']
        assert [voice_role_for_span(project, span) for span in spans] == [
            'extra_male', 'extra_female', f'character:{internal_id(project, sudou)}', 'extra_female',
        ]
        warnings = {
            (start, end): message
            for start, end, message in project.db.execute(
                "SELECT start, end, message FROM script_warnings WHERE chapter=? AND code='unresolved_temp'",
                (chapter.id,),
            ).fetchall()
        }
        assert warnings[(spans[0].start, spans[0].end)] == _UNPROVEN_MERGE_REVIEW
        assert warnings[(spans[3].start, spans[3].end)] == _UNPROVEN_MERGE_REVIEW
        assert warnings[(spans[1].start, spans[1].end)] != _UNPROVEN_MERGE_REVIEW
        assert (spans[2].start, spans[2].end) not in warnings

        assert translate_chapter(project, chapter, endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile', 'script_translation']
        validate_chapter(project, chapter.id, 'vi')
        blocked = Endpoint(lambda *_: pytest.fail('Must reuse completed Phase 1 + Phase 2 receipts'))
        assert prepare_chapter(project, chapter, blocked)
        assert not blocked.calls


@pytest.mark.parametrize('attempt,switch_model', [
    (1, False),
    (MAX_SCHEMA_ATTEMPTS, False),
    (MAX_SCHEMA_ATTEMPTS + 1, True),
])
def test_persisted_failed_or_exhausted_unproven_merge_candidate_recovers_without_repaying(
    tmp_path, monkeypatch, attempt, switch_model,
):
    from story_audiobook.pipeline import script_pipeline
    from story_audiobook.pipeline.script_wire import ScriptValidationError

    root = tmp_path / 'book'
    quote = 'The student council president stepped forward.'
    with Project(root, create=True) as project:
        _create(project, quote)
        with project.db:
            horikita = register_character(project, 'Horikita Manabu', gender='male')

        def respond(kind, payload):
            if kind == 'reconcile':
                target = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Horikita Manabu')
                return {'mappings': [_mapping('TEMP_1', 'merge', target, gender='male', evidence=[quote])]}
            return _script(payload, [_segment(speaker='TEMP_1', kind='dialogue')],
                           [_entity('TEMP_1', 'student council president', quote, gender='male')])

        def reject_unproven_merge(*args, **kwargs):
            raise ScriptValidationError('Gộp TEMP cần ID nhân vật và bằng chứng xác nhận cả hai danh tính.', 'evidence')

        # Generate a legacy failed receipt through the normal request and persistence path.
        with monkeypatch.context() as legacy:
            legacy.setattr(script_pipeline, '_RECONCILE_MERGE_INSTRUCTION', '')
            legacy.setattr(script_pipeline, '_reconciliation', reject_unproven_merge)
            endpoint = Endpoint(respond)
            with pytest.raises(ScriptValidationError, match='Gộp TEMP'):
                analyze_chapter(project, project.chapters()[0], endpoint)
            assert [kind for kind, _, _ in endpoint.calls] == ['script', 'reconcile']
        saved, = project.db.execute("SELECT result FROM script_chunks WHERE unit=-1 AND state='failed'").fetchone()
        receipt = json.loads(saved)
        assert receipt['_repair_attempt'] == 1 and receipt['_repair_fingerprint']
        receipt['_repair_attempt'] = attempt
        with project.db:
            project.db.execute('UPDATE script_chunks SET result=? WHERE unit=-1', (json.dumps(receipt),))

    with Project(root) as project:
        chapter = project.chapters()[0]
        blocked = Endpoint(lambda *_: pytest.fail('Must reuse the saved analysis and reconcile candidate'))
        if switch_model:
            blocked.config = ChatConfig(Endpoint.config.base_url, 'replacement-model')
        assert analyze_chapter(project, chapter, blocked)
        assert not blocked.calls
        assert project.status(chapter.id, 'reconcile', 'vi') == 'done'
        span, = project.spans(chapter.id)
        assert span.speaker_id == 'SYS_EXTRA_MALE' and span.character_id is None
        assert resolve_id(project, 'student council president') is None
        assert [(row['id'], row['aliases']) for row in registry(project)] == [(horikita, [])]
        assert project.db.execute("SELECT message FROM script_warnings WHERE code='unresolved_temp'").fetchall() == [
            (script_pipeline._UNPROVEN_MERGE_REVIEW,)]
        assert prepare_chapter(project, chapter, blocked)
        assert [kind for kind, _, _ in blocked.calls] == ['script_translation']
        validate_chapter(project, chapter.id, 'vi')


def test_reconciliation_receipt_resume_and_revalidation_keep_declined_fallback_and_review_reason(tmp_path):
    from story_audiobook.pipeline.script_pipeline import _UNPROVEN_MERGE_REVIEW
    from story_audiobook.projects.registry import add_alias

    root = tmp_path / 'book'
    source = (
        'The student council president addressed the quiet girl.\n'
        'He was Horikita\u2019s brother.'
    )
    with Project(root, create=True) as project:
        _create(project, source)
        with project.db:
            horikita = register_character(project, 'Horikita Manabu', gender='male')

        def respond(kind, payload):
            if kind == 'reconcile':
                code = next(row['id'] for row in payload['registry'] if row['canonical_name'] == 'Horikita Manabu')
                return {'mappings': [
                    _mapping(
                        'TEMP_1', 'merge', code, gender='male',
                        aliases=['student council president'],
                        evidence=[
                            'The student council president addressed the quiet girl.',
                            'He was Horikita\u2019s brother.',
                        ],
                    ),
                    _mapping('TEMP_2', 'fallback', 'f', gender='female'),
                ]}
            return _script(
                payload,
                [_segment(1, 2, speaker='TEMP_1', kind='dialogue', listener='TEMP_2')],
                [
                    _entity('TEMP_1', 'student council president',
                            'The student council president addressed the quiet girl.', gender='male', name=''),
                    _entity('TEMP_2', 'quiet girl',
                            'The student council president addressed the quiet girl.', gender='female', name=''),
                ],
            )

        chapter = project.chapters()[0]
        first = Endpoint(respond)
        assert analyze_chapter(project, chapter, first)
        assert [kind for kind, _, _ in first.calls] == ['script', 'reconcile']
        span, = project.spans(chapter.id)
        assert span.speaker_id == 'SYS_EXTRA_MALE'
        assert (span.addressee_kind, span.addressee_id) == ('unknown', None)
        warning_row = project.db.execute(
            "SELECT message FROM script_warnings WHERE chapter=? AND code='unresolved_temp'",
            (chapter.id,),
        ).fetchone()
        assert warning_row == (_UNPROVEN_MERGE_REVIEW,)

        # Simulate later alias addition + pending chapter_runs so receipt resume revalidates raw_rec.
        with project.script_transaction():
            add_alias(project, horikita, 'student council president')
            confirmed_listener = register_character(project, 'Kei', aliases=['quiet girl'], gender='female')
            project.db.execute("UPDATE chapter_runs SET state='pending' WHERE chapter=? AND kind='analyze'", (chapter.id,))
            project.db.execute("DELETE FROM script_warnings WHERE chapter=?", (chapter.id,))

    with Project(root) as project:
        chapter = project.chapters()[0]
        blocked = Endpoint(lambda *_: pytest.fail('Receipt resume must not make any LLM calls'))
        assert analyze_chapter(project, chapter, blocked)
        assert not blocked.calls
        span, = project.spans(chapter.id)
        assert span.speaker_id == 'SYS_EXTRA_MALE' and span.role == 'extra_male' and span.character_id is None
        assert (span.addressee_kind, span.addressee_id) == ('character', internal_id(project, confirmed_listener))
        warning_row = project.db.execute(
            "SELECT message FROM script_warnings WHERE chapter=? AND code='unresolved_temp'",
            (chapter.id,),
        ).fetchone()
        assert warning_row == (_UNPROVEN_MERGE_REVIEW,)
        saved_rec = json.loads(project.db.execute(
            "SELECT result FROM script_chunks WHERE chapter=? AND version='vi' AND unit=-1",
            (chapter.id,),
        ).fetchone()[0])
        temp1_row = next(item for item in saved_rec['mappings'] if item['temp_id'] == 'TEMP_1')
        assert temp1_row['action'] == 'fallback'
        assert temp1_row['speaker_id'] == 'SYS_EXTRA_MALE'
        assert temp1_row['aliases'] == []
        assert temp1_row['review'] == _UNPROVEN_MERGE_REVIEW


@pytest.mark.parametrize('fault,expected_code', [
    ('fabricated_quote', 'evidence'),
    ('blank_quote', 'evidence'),
    ('alias_not_in_evidence', 'evidence'),
    ('invalid_speaker_branch2', 'identity'),
    ('invalid_speaker_branch1', 'identity'),
    ('explicit_rename_branch2', 'identity'),
    ('explicit_rename_branch1', 'identity'),
    ('gender_contradiction_branch2', 'temp_identity'),
    ('gender_contradiction_branch1', 'temp_identity'),
    ('alias_ownership_conflict', 'alias'),
    ('missing_temp_coverage', 'temp_identity'),
    ('duplicate_temp', 'temp_identity'),
    ('unknown_temp', 'temp_identity'),
])
def test_strict_reconciliation_rejections_remain_enforced_with_unproven_merge_fallback(tmp_path, fault, expected_code):
    from story_audiobook.pipeline.script_pipeline import _reconciliation

    source = (
        'The student council president stepped forward.\n'
        'He was Horikita\u2019s brother.\n'
        'Horikita Manabu waited.\n'
        'Other Char waited.\n'
        'A bystander watched.'
    )
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, source)
        with project.db:
            horikita = register_character(project, 'Horikita Manabu', gender='male')
            other = register_character(project, 'Other Char', gender='male')

        temp1_gender = 'female' if fault.startswith('gender_contradiction') else 'male'
        temps = {
            'TEMP_1': _entity('TEMP_1', 'student council president', 'The student council president stepped forward.',
                              gender=temp1_gender, name=''),
            'TEMP_2': _entity('TEMP_2', 'bystander', 'A bystander watched.', gender='unknown', name=''),
        }

        def build_mappings(horikita_id):
            base = _mapping(
                'TEMP_1', 'merge', horikita_id, gender=temp1_gender,
                aliases=['student council president'],
                evidence=['The student council president stepped forward.', 'He was Horikita\u2019s brother.'],
            )
            valid_fallback = _mapping('TEMP_2', 'fallback', 'SYS_EXTRA_MALE', gender='unknown')
            if fault == 'fabricated_quote':
                base['evidence'] = [{'quote': 'Invented quote not in source.'}]
                base['aliases'] = []
            elif fault == 'blank_quote':
                base['evidence'] = [{'quote': '   '}]
                base['aliases'] = []
            elif fault == 'alias_not_in_evidence':
                base['aliases'] = ['Other Char']
            elif fault == 'invalid_speaker_branch2':
                base['speaker_id'] = None
            elif fault == 'invalid_speaker_branch1':
                base['speaker_id'] = None
                base['aliases'] = ['Horikita Manabu']
                base['evidence'] = [{'quote': 'Horikita Manabu waited.'}]
            elif fault == 'explicit_rename_branch2':
                base['canonical_name'] = 'Renamed Person'
            elif fault == 'explicit_rename_branch1':
                base['canonical_name'] = 'Renamed Person'
                base['aliases'] = ['Horikita Manabu']
                base['evidence'] = [{'quote': 'Horikita Manabu waited.'}]
            elif fault == 'gender_contradiction_branch2':
                pass
            elif fault == 'gender_contradiction_branch1':
                base['aliases'] = ['Horikita Manabu']
                base['evidence'] = [{'quote': 'Horikita Manabu waited.'}]
            elif fault == 'alias_ownership_conflict':
                base['aliases'] = ['Other Char']
                base['evidence'] = [{'quote': 'Other Char waited.'}]
            elif fault == 'missing_temp_coverage':
                return {'mappings': [base]}
            elif fault == 'duplicate_temp':
                return {'mappings': [base, dict(base), valid_fallback]}
            elif fault == 'unknown_temp':
                extra = _mapping('TEMP_EXTRA', 'fallback', 'SYS_EXTRA_MALE', gender='unknown')
                return {'mappings': [base, valid_fallback, extra]}
            return {'mappings': [base, valid_fallback]}

        def respond(kind, payload):
            if kind == 'reconcile':
                codes = {row['canonical_name']: row['id'] for row in payload['registry']}
                raw = build_mappings(codes['Horikita Manabu'])
                for row in raw['mappings']:
                    if row['action'] == 'fallback' and row['speaker_id'] == 'SYS_EXTRA_MALE':
                        row['speaker_id'] = 'm'
                return raw
            return _script(
                payload,
                [
                    _segment(1, 4, speaker='TEMP_1', kind='dialogue'),
                    _segment(5, 5, speaker='TEMP_2', kind='dialogue'),
                ],
                list(temps.values()),
            )

        # Direct _reconciliation validation check as well as full analyze_chapter seam.
        with pytest.raises(ValueError) as direct_err:
            _reconciliation(project, build_mappings(horikita), temps, source, 1)
        assert direct_err.value.code == expected_code

        endpoint = Endpoint(respond)
        with pytest.raises(ValueError) as analyze_err:
            analyze_chapter(project, project.chapters()[0], endpoint)
        assert analyze_err.value.code == expected_code
        assert resolve_id(project, 'student council president') is None
        assert len(registry(project)) == 2
        assert {row['id']: row['aliases'] for row in registry(project)} == {horikita: [], other: []}
        assert project.status(1, 'reconcile', 'vi') == 'failed'
