from dataclasses import replace
from pathlib import Path
import sys
from typing import Any, cast

import pytest

from story_audiobook.chat.chat_client import ChatClient, ChatConfig, ChatError
from story_audiobook.pipeline import backend, workflow
from story_audiobook.pipeline.backend import UncertainError
from story_audiobook.pipeline.script_pipeline import validate_chapter
from story_audiobook.pipeline.workflow import PausedError, analyze_book, synthesize_chapters, translate_book
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project
from story_audiobook.speech.local_tts import TtsConfig, Voice


class Endpoint:
    config = ChatConfig('http://127.0.0.1:8765/v1', 'fixture')

    def __init__(self, label: str = 'New', *, fail_at: int | None = None) -> None:
        self.label = label
        self.fail_at = fail_at
        self.calls: list[tuple[str, dict[str, Any]]] = []

    def complete(self, instruction: str, payload: dict[str, Any], schema: dict[str, Any], *, kind: str) -> dict[str, Any]:
        self.calls.append((kind, payload))
        if self.fail_at == len(self.calls):
            raise ChatError('Offline after send', uncertain=True)
        if kind == 'script_translation':
            return {'translations': [{'id': row['id'], 'text_vi': f'{self.label} {row["text"].strip()}'}
                                     for row in payload['sentences']]}
        if kind == 'prescan':
            return {'new_or_updated_characters': [], 'chapter_povs': [
                {'chapter': row['id'], 'pov_type': 'third_person', 'pov_character_id': None}
                for row in payload['chapters']
            ]}
        assert kind == 'script'
        return {'pov_type': 'third_person', 'pov_character_id': None, 'temp_entities': [], 'segments': [
            {'first': row['id'], 'last': row['id'], 'type': 'narration', 'speaker_id': 'SYS_NARRATOR',
             'emotion': 'neutral', 'pov_type': 'third_person', 'pov_character_id': None,
             'addressee_kind': 'unknown', 'addressee_id': None}
            for row in payload['sentences']
        ]}


def _import(project: Project, *texts: str, suffix: str = '.txt') -> None:
    source = project.root.parent / f'source{suffix}'
    source.write_text('\n'.join(texts), encoding='utf-8')
    project.import_book(source, [DraftChapter(f'Chapter {i}', text) for i, text in enumerate(texts, 1)])
    project.allow_endpoint(Endpoint.config.base_url)
    project.set_setting('chapter_concurrency', '1')


def _first_text(call: tuple[str, dict[str, Any]]) -> str:
    return call[1]['sentences'][0]['text']


@pytest.mark.parametrize('interruption', ['pause', 'uncertain', 'changed_model'])
def test_staged_translation_resumes_batches_without_touching_published_text(tmp_path: Path, interruption: str) -> None:
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _import(project, '\n'.join(f'Passage {i} in the old town.' for i in range(1, 121)))
        baseline = cast(ChatClient, Endpoint('Old'))
        analyze_book(project, baseline, lambda _: None, lambda: False)
        translate_book(project, baseline, lambda _: None, lambda: False)
        chapter = project.chapters()[0]
        initial_spans = project.spans(chapter.id, 'vi')
        project.set_translation(initial_spans[36].id, 'vi', 'Bản sửa tay.')
        with project.script_transaction():
            project.db.execute('INSERT INTO audio VALUES (?,?,?,1)', (chapter.id, 'vi', 'audio-before-rerun'))
        old_spans = project.spans(chapter.id, 'vi')
        endpoint = Endpoint(fail_at=2 if interruption == 'uncertain' else None)
        with pytest.raises(UncertainError if interruption == 'uncertain' else PausedError):
            translate_book(
                project, cast(ChatClient, endpoint), lambda _: None,
                lambda: interruption != 'uncertain' and len(endpoint.calls) == 1,
                rerun=True, production_id='translation-1',
            )
        assert project.spans(chapter.id, 'vi') == old_spans
        assert project.db.execute('SELECT current FROM audio').fetchone() == (1,)

    with Project(root) as project:
        endpoint = Endpoint()
        retry: bool | set[tuple[int, str, str, int]] = False
        if interruption == 'uncertain':
            with pytest.raises(UncertainError):
                translate_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                               rerun=True, production_id='translation-1')
            assert not endpoint.calls
            retry = {(chapter.id, 'script_translation', 'vi', old_spans[40].start)}
            with pytest.raises(PausedError):
                translate_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: bool(endpoint.calls),
                               retry, rerun=True, production_id='translation-1')
            validate_chapter(project, chapter.id, 'vi')
            assert project.spans(chapter.id, 'vi') == old_spans
            retry = False
        if interruption == 'changed_model':
            endpoint.config = replace(endpoint.config, model='another-model')
        translate_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False, retry,
                       rerun=True, production_id='translation-1')
        expected_offsets = [0, 40, 80] if interruption == 'changed_model' else [40, 80]
        assert [_first_text(call) for call in endpoint.calls] == [old_spans[i].text for i in expected_offsets]
        assert endpoint.calls[-2][1]['preceding_translations'][-4] == 'Bản sửa tay.'
        assert project.spans(chapter.id, 'vi')[36].translation == 'Bản sửa tay.'
        assert project.spans(chapter.id, 'vi')[0].translation == f'New {old_spans[0].text.strip()}'
        assert project.db.execute('SELECT current FROM audio').fetchone() == (0,)

        endpoint.calls.clear()
        translate_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                       rerun=True, production_id='translation-1')
        assert not endpoint.calls
        translate_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                       rerun=True, production_id='translation-2')
        assert [_first_text(call) for call in endpoint.calls] == [old_spans[i].text for i in (0, 40, 80)]


def test_staged_analyze_resumes_prescan_and_completed_chapter_after_reopen(tmp_path: Path) -> None:
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _import(project, 'Kelly walks home.', 'Charlie goes to work.', suffix='.epub')
        analyze_book(project, cast(ChatClient, Endpoint()), lambda _: None, lambda: False)
        endpoint = Endpoint()
        paused = False

        def progress(message: str) -> None:
            nonlocal paused
            if message.startswith('Chapter 1 · lưu phân tích'):
                paused = True

        with pytest.raises(PausedError):
            analyze_book(project, cast(ChatClient, endpoint), progress, lambda: paused,
                         rerun=True, production_id='analysis-1')
        assert [kind for kind, _ in endpoint.calls] == ['prescan', 'script']

    with Project(root) as project:
        endpoint = Endpoint()
        analyze_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                     rerun=True, production_id='analysis-1')
        assert [(kind, payload['chapter']) for kind, payload in endpoint.calls] == [('script', 'Chapter 2')]
        endpoint.calls.clear()
        analyze_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                     rerun=True, production_id='analysis-2')
        assert [kind for kind, _ in endpoint.calls] == ['prescan', 'script', 'script']


def test_staged_analyze_reuses_validated_metadata_before_publication(tmp_path: Path) -> None:
    root = tmp_path / 'book'
    with Project(root, create=True) as project:
        _import(project, 'Kelly walks home.')
        analyze_book(project, cast(ChatClient, Endpoint()), lambda _: None, lambda: False)
        chapter = project.chapters()[0]
        old_spans = project.spans(chapter.id)
        endpoint = Endpoint()
        with pytest.raises(PausedError):
            analyze_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: bool(endpoint.calls),
                         rerun=True, production_id='analysis-1')
        assert [kind for kind, _ in endpoint.calls] == ['script']
        assert project.spans(chapter.id) == old_spans
    with Project(root) as project:
        endpoint = Endpoint()
        analyze_book(project, cast(ChatClient, endpoint), lambda _: None, lambda: False,
                     rerun=True, production_id='analysis-1')
        assert not endpoint.calls


def test_staged_audio_reuses_published_chapters_with_matching_recipe(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = tmp_path / 'book'
    model = tmp_path / 'model'
    model.mkdir()
    (model / 'tokens.txt').write_text('a 1\n', encoding='utf-8')
    tts = TtsConfig(engine='kokoro', python=Path(sys.executable), model=model)
    clips_rendered: list[str] = []

    class Session:
        def __init__(self, config: TtsConfig) -> None:
            pass

        def __enter__(self) -> 'Session':
            return self

        def __exit__(self, *args: object) -> None:
            pass

        def voices(self, language: str) -> list[Voice]:
            return [Voice('voice', 'Voice', language)]

        def synthesize(self, text: str, voice: str, language: str, output: Path) -> None:
            clips_rendered.append(text)
            output.write_bytes(b'WAV')

    def encode(clips: list[Path], output: Path, *, pauses_ms: list[int]) -> None:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(b'MP3:' + b''.join(clip.read_bytes() for clip in clips))

    monkeypatch.setattr(workflow, 'TtsSession', Session)
    monkeypatch.setattr(backend, 'encode_chapter', encode)
    with Project(root, create=True) as project:
        _import(project, 'Kelly walks home.', 'Charlie goes to work.')
        chat = cast(ChatClient, Endpoint())
        analyze_book(project, chat, lambda _: None, lambda: False)
        translate_book(project, chat, lambda _: None, lambda: False)
        workflow.assign_book_voices(project, tts, lambda _: None, lambda: False, voice_strategy='local')
        completed: list[int] = []
        with pytest.raises(PausedError):
            synthesize_chapters(project, tts, lambda _: None, lambda: bool(completed),
                                rerun=True, production_id='audio-1', on_chapter_done=completed.append)
        assert clips_rendered == ['New Kelly walks home.']

    with Project(root) as project:
        clips_rendered.clear()
        synthesize_chapters(project, tts, lambda _: None, lambda: False, rerun=True, production_id='audio-1')
        assert clips_rendered == ['New Charlie goes to work.']
        project.set_translation(project.spans(1)[0].id, 'vi', 'Bản sửa tay.')
        clips_rendered.clear()
        synthesize_chapters(project, tts, lambda _: None, lambda: False, rerun=True, production_id='audio-1')
        assert clips_rendered == ['Bản sửa tay.']


def test_voice_rerun_paused_after_paid_reply_keeps_assignment_on_reopen(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = tmp_path / 'book'
    model = tmp_path / 'model'
    model.mkdir()
    (model / 'tokens.txt').write_text('a 1\n', encoding='utf-8')
    tts = TtsConfig(engine='kokoro', python=Path(sys.executable), model=model)
    def catalog(*args: object, **kwargs: object) -> list[Voice]:
        return [Voice('v1', 'Voice', 'vi')]

    monkeypatch.setattr(workflow, 'fast_voice_catalog', catalog)
    calls: list[str] = []

    class VoiceEndpoint(Endpoint):
        def complete(self, instruction: str, payload: dict[str, Any], schema: dict[str, Any], *, kind: str) -> dict[str, Any]:
            assert kind == 'voice'
            calls.append(kind)
            return {'assignments': [{'role': role, 'voice': 'v1'} for role in payload['roles']]}

    chat = cast(ChatClient, VoiceEndpoint())
    with Project(root, create=True) as project:
        _import(project, 'Kelly walks home.')
        analyze_book(project, cast(ChatClient, Endpoint()), lambda _: None, lambda: False)
        with pytest.raises(PausedError):
            workflow.assign_book_voices(project, tts, lambda _: None, lambda: bool(calls),
                                        chat=chat, rerun=True, production_id='voices-1')
    with Project(root) as project:
        workflow.assign_book_voices(project, tts, lambda _: None, lambda: False,
                                    chat=chat, rerun=True, production_id='voices-1')
        assert calls == ['voice']
        workflow.assign_book_voices(project, tts, lambda _: None, lambda: False,
                                    chat=chat, rerun=True, production_id='voices-2')
        assert calls == ['voice', 'voice']
