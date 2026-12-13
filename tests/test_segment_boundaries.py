"""Analysis-only coverage recovery through the same receipts as Studio."""
from http.server import BaseHTTPRequestHandler
import json

import pytest

from story_audiobook.chat.chat_client import ChatClient, ChatConfig, ChatError
from story_audiobook.pipeline import script_pipeline as pipeline
from story_audiobook.pipeline.backend import UncertainError
from story_audiobook.pipeline.script_wire import ScriptValidationError
from story_audiobook.projects.registry import internal_id, register_character
from story_audiobook.projects.store import Project
from test_chat_client import _LoopbackServer, _read_json_body, _write_json
from test_script_pipeline import Endpoint, _create, _script, _segment


@pytest.mark.parametrize('resume', [False, True])
def test_two_overlaps_keep_fixed_pov_speech_tag_and_paid_reply(tmp_path, monkeypatch, resume):
    root = tmp_path / 'book'
    source = 'I waited. “Go. Stay.” I turned. “Wait,” Alice said. “Come back.”'
    with Project(root, create=True) as project:
        _create(project, source)
        with project.db:
            pov = register_character(project, 'Ben')
            alice = register_character(project, 'Alice')
            project.db.execute('INSERT INTO chapter_povs VALUES (?,?,?)', (1, 'first_person', pov))

        def respond(kind, payload):
            assert kind == 'script' and len(payload['sentences']) == 7
            codes = {r['canonical_name']: r['id'] for r in payload['registry']}
            narrator = {'type': 'narration', 'speaker_id': 'n'}
            speech = {'type': 'dialogue', 'speaker_id': codes['Alice'], 'emotion': 'angry',
                      'addressee_kind': 'character', 'addressee_id': codes['Ben']}
            return {'segments': [dict(narrator, first=1, last=2), dict(speech, first=2, last=3),
                                 dict(narrator, first=4, last=5), dict(speech, first=5, last=7)],
                    'temp_entities': []}

        endpoint = Endpoint(respond)
        if resume:
            with monkeypatch.context() as old:
                old.setattr(pipeline, 'repair_boundaries', lambda rows, *_: rows)
                with pytest.raises(ScriptValidationError, match='phủ mọi câu'):
                    pipeline.analyze_chapter(project, project.chapters()[0], endpoint)
            saved = project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0]
            assert json.loads(saved)['_repair_attempt'] == 1
        else:
            assert pipeline.analyze_chapter(project, project.chapters()[0], endpoint)
        assert len(endpoint.calls) == 1 and 'previous last + 1' in endpoint.calls[0][2]
    with Project(root) as project:
        endpoint = Endpoint(lambda *_: pytest.fail('No new analysis request'))
        chapter = project.chapters()[0]
        assert pipeline.analyze_chapter(project, chapter, endpoint)
        spans = project.spans(1)
        assert ''.join(s.text for s in spans) == source
        assert [s.text.strip() for s in spans] == [
            'I waited.', '“Go. Stay.”', 'I turned.', '“Wait,”', 'Alice said.', '“Come back.”']
        assert [s.speaker_id for s in spans] == [pov, alice] * 3
        assert [s.emotion for s in spans] == ['neutral', 'angry'] * 3
        assert [s.addressee_id for s in spans] == [None, internal_id(project, pov)] * 3
        assert all(s.pov_character_id == pov for s in spans)
        assert not endpoint.calls
        assert pipeline.translate_chapter(project, chapter, endpoint)
        assert [kind for kind, _, _ in endpoint.calls] == ['script_translation']
        assert [(r['first'], r['last']) for r in endpoint.calls[0][1]['segments']] == [
            (1, 1), (2, 3), (4, 4), (5, 5), (6, 6), (7, 7)]
        pipeline.validate_chapter(project, 1, 'vi')


@pytest.mark.parametrize('quote', ['«Viens !»', '「待って」', '“Đi thôi!”', '"Come!"', '„Komm!“'])
@pytest.mark.parametrize('speech_left', [True, False])
def test_shared_quoted_sentence_in_either_direction(tmp_path, quote, speech_left):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, f'Intro. {quote} End.')
        speech = _segment(2, 2, speaker='f', kind='dialogue')
        rows = ([_segment(), speech, _segment(2, 3)] if speech_left
                else [_segment(1, 2), speech, _segment(3, 3)])
        chat = Endpoint(lambda _, payload: _script(payload, rows))
        assert pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == 1
        assert [(s.text.strip(), s.segment_type) for s in project.spans(1)] == [
            ('Intro.', 'narration'), (quote, 'dialogue'), ('End.', 'narration')]


@pytest.mark.parametrize('missing', [2, 3])
def test_missing_edge_of_multisentence_quote(tmp_path, missing):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Intro. “Come. Stay.” End.')
        kept = 5 - missing
        chat = Endpoint(lambda _, payload: _script(payload, [
            _segment(), _segment(kept, kept, kind='dialogue', speaker='m'), _segment(4, 4)]))
        assert pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == 1
        assert [s.text.strip() for s in project.spans(1)] == ['Intro.', '“Come. Stay.”', 'End.']


def _ambiguous(payload, gap=False):
    return _script(payload, [_segment(1, 2 if gap else 3),
                             _segment(4 if gap else 3, 4, speaker='f', kind='dialogue'), _segment(5, 5)])


@pytest.mark.parametrize(('gap', 'owner'), [(True, 'left'), (False, 'right')])
def test_ambiguous_boundary_requests_only_local_context_and_preserves_caller(tmp_path, gap, owner):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Private start. She stood. Stop here! Try again. Private ending.')

        def respond(kind, payload):
            assert kind == 'script'
            if 'boundaries' not in payload:
                return _ambiguous(payload, gap)
            assert set(payload) == {'boundaries', 'sentences'}
            assert payload['boundaries'] == [{'sentence': 3, 'left': 'narration', 'right': 'dialogue'}]
            assert [r['id'] for r in payload['sentences']] == [2, 3, 4]
            assert 'Private' not in str(payload)
            return {'choices': [{'sentence': 3, 'owner': owner}]}

        chat = Endpoint(respond)
        assert pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert len(chat.calls) == 2
        spans = project.spans(1)
        assert spans[1].speaker_id == 'SYS_EXTRA_FEMALE'
        assert 'Stop here!' in spans[0 if owner == 'left' else 1].text
        assert ''.join(s.text for s in spans) == project.chapters()[0].text


def test_mixed_repairs_retain_original_indices_and_send_only_disputed_window(tmp_path):
    source = 'Intro. “Stay,” she said. “Please.” She stood. Wait! Stay here. End.'
    requests = []
    operations = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = _read_json_body(self)
            payload = json.loads(body['messages'][1]['content'])
            requests.append(payload)
            if 'boundaries' in payload:
                reply = {'choices': [{'sentence': 6, 'owner': 'right'}]}
            else:
                reply = _script(payload, [_segment(1, 2), _segment(2, 4, speaker='f', kind='dialogue'),
                                          _segment(5, 6), _segment(6, 7, speaker='m', kind='dialogue'),
                                          _segment(8, 8)])
                for row in reply['segments']:
                    row.pop('text_vi')
            _write_json(self, 200, {'choices': [{'message': {'content': json.dumps(reply)}}],
                                    'usage': {'prompt_tokens': 200, 'completion_tokens': 100}})

    with _LoopbackServer(Handler) as server, Project(tmp_path / 'book', create=True) as project:
        _create(project, source)
        config = ChatConfig(server.url('/v1'), 'local', mode='json_schema', streaming=False)
        project.allow_endpoint(config.base_url)
        chat = ChatClient(config, on_usage=lambda *args: operations.append(args[-1]['operation']))
        assert pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert operations == ['generate', 'field_repair']
        assert len(requests) == 2 and len(requests[0]['sentences']) == 8
        assert [r['id'] for r in requests[1]['sentences']] == [5, 6, 7]
        assert 'Please' not in str(requests[1])
        assert [s.text.strip() for s in project.spans(1)] == [
            'Intro.', '“Stay,”', 'she said.', '“Please.”', 'She stood.', 'Wait! Stay here.', 'End.']


@pytest.mark.parametrize('choices', [[], [{'sentence': 3, 'owner': 'unknown'}],
    [{'sentence': 3, 'owner': 'left'}] * 2, [{'sentence': 4, 'owner': 'left'}],
    [{'sentence': 3, 'owner': 'right', 'speaker_id': 'n'}]])
def test_invalid_boundary_response_cannot_change_paid_metadata(tmp_path, choices):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Intro. She stood. Stop here! Try again. End.')
        chat = Endpoint(lambda _, payload: {'choices': choices} if 'boundaries' in payload else _ambiguous(payload))
        with pytest.raises(ScriptValidationError) as err:
            pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert err.value.code == 'repair_path' and len(chat.calls) == 2
        saved = json.loads(project.db.execute('SELECT result FROM script_chunks WHERE unit=-2').fetchone()[0])
        rows = saved['_repair_candidate']['segments']
        assert rows[0]['last'] == rows[1]['first'] == 3 and rows[1]['speaker_id'] == 'f'
        assert not project.spans(1)


def test_reopen_after_uncertain_boundary_request_requires_consent_and_reuses_original(tmp_path):
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _create(project, 'Intro. She stood. Stop here! Try again. End.')

        def respond(kind, payload):
            if 'boundaries' in payload:
                raise ChatError('Interrupted', uncertain=True)
            return _ambiguous(payload)

        with pytest.raises(UncertainError):
            pipeline.analyze_chapter(project, project.chapters()[0], Endpoint(respond))
        key = project.db.execute("SELECT chapter,kind,version,unit FROM work WHERE state='uncertain'").fetchone()
    with Project(root) as project:
        chat = Endpoint(lambda *_: {'choices': [{'sentence': 3, 'owner': 'right'}]})
        with pytest.raises(UncertainError):
            pipeline.analyze_chapter(project, project.chapters()[0], chat)
        assert not chat.calls
        assert pipeline.analyze_chapter(project, project.chapters()[0], chat, retry_uncertain={key})
        assert len(chat.calls) == 1 and 'boundaries' in chat.calls[0][1]


@pytest.mark.parametrize('fault', ['multiple', 'protected', 'pov', 'out_of_bounds', 'empty_narration'])
def test_unsafe_ranges_are_not_autofixed(tmp_path, fault):
    with Project(tmp_path / 'book', create=True) as project:
        _create(project, 'Intro. “Go. Stay.” End.')
        rows = [_segment(1, 2), _segment(2, 3, speaker='f', kind='dialogue'), _segment(4, 4)]
        if fault == 'multiple':
            rows[0]['last'] = 3
        elif fault == 'protected':
            assert pipeline.prepare_chapter(project, project.chapters()[0], Endpoint())
            project.set_translation(project.spans(1)[0].id, 'vi', 'Giữ nguyên.')
        elif fault == 'pov':
            rows[1]['pov_type'] = 'first_person'
        elif fault == 'out_of_bounds':
            rows[-1]['last'] = 9
        else:
            rows[1]['first'] = rows[0]['last'] = 1
        chat = Endpoint(lambda _, payload: _script(payload, rows))
        with pytest.raises(ScriptValidationError) as err:
            pipeline.analyze_chapter(project, project.chapters()[0], chat, force=True)
        assert err.value.code == 'coverage' and len(chat.calls) == 1
        if fault == 'protected':
            assert project.spans(1, 'vi')[0].translation == 'Giữ nguyên.'
