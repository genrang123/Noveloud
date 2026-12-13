"""The compact HTTP prompt must preserve source identity and the canonical request for repair."""
from copy import deepcopy
import json
from typing import Any

import pytest

from story_audiobook.chat.prompt_wire import compact_json, prepare_prompt


def test_analysis_keeps_all_sentence_ids_exact_text_and_protected_boundaries() -> None:
    sentences = [{'id': i, 'text': text} for i, text in enumerate(['“A?”\n', ' B. ', '私の本。'], 1)]
    payload = dict(sentences=sentences, protected_boundaries=[2], system_roles={'n': 'Narrator'})
    before = deepcopy(payload)
    instruction, packed = prepare_prompt('script', 'Analyze.', payload)
    assert '[id,text]' in instruction
    assert packed['sentences'] == [[s['id'], s['text']] for s in sentences]
    assert packed['protected_boundaries'] == [2]
    assert payload == before
    assert len(compact_json(packed)) < len(json.dumps(before, ensure_ascii=False))
    assert json.loads(compact_json(packed)) == packed
    with pytest.raises(ValueError):
        compact_json({'x': float('nan')})


def _translation() -> dict[str, Any]:
    chapter = dict(pov_type='first_person', pov_character_id='c1')
    rows = [dict(id=1, first=1, last=2, type='narration', speaker_id='c1', emotion='neutral',
                 addressee_kind='unknown', addressee_id=None, **chapter),
            dict(id=2, first=3, last=3, type='dialogue', speaker_id='c2', emotion='sad',
                 addressee_kind='character', addressee_id='c3', pov_type='third_person', pov_character_id=None)]
    return dict(**chapter, sentences=[{'id': i, 'text': s} for i, s in enumerate(
        ['Tôi bước vào. ', '\nTôi đợi. ', '“Bác Hải đâu rồi?”'], 1)], segments=rows, protected_boundaries=[3],
        registry=[dict(id=f'c{i}', canonical_name=f'Person {i}', aliases=['HẢI'] if i in (4, 5) else [],
                       gender='unknown', traits='soft') for i in range(1, 11)],
        previous_translation_sample='An opening sample', previous_context='x' * 800,
        preceding_translations=['Câu trước. ' * 10] * 10, following_context=['Câu kế. ' * 12] * 9 + ['Person 9'],
        chapter_context=dict(facts=['a'], source_excerpts=['Tôi bước vào.', 'Trích đoạn khác.']),
        volume_context={'chapters': ['I', 'II']}, manual_context=[{'speaker_id': 'c6', 'text_vi': 'Sửa tay'}],
        address_preferences=[{'addressee_id': 'c7'}], prior_pov_character_ids=['c8'],
        glossary={'A': 'B'}, style_guide='Giọng trầm.', source_language='vi', target_language='en')


def test_translation_merges_exact_ranges_and_keeps_characters_listener_pov_and_edits() -> None:
    payload = _translation()
    before = deepcopy(payload)
    instruction, packed = prepare_prompt('script_translation', 'Translate.', payload)
    assert 'segments[].text' in instruction
    assert 'sentences' not in packed
    a, b = packed['segments']
    assert a == dict(id=1, text='Tôi bước vào. \nTôi đợi. ', speaker_id='c1', type='narration')
    assert b == dict(id=2, text='“Bác Hải đâu rồi?”', speaker_id='c2', type='dialogue', emotion='sad',
                     addressee_kind='character', addressee_id='c3', pov_type='third_person', pov_character_id=None)
    assert packed['registry'] == payload['registry'][:-1]
    for key in ('volume_context', 'style_guide', 'glossary', 'manual_context', 'address_preferences',
                'source_language', 'target_language', 'pov_type', 'pov_character_id'):
        assert packed[key] == payload[key]
    assert packed['chapter_context'] == dict(facts=['a'], source_excerpts=['Trích đoạn khác.'])
    assert packed['preceding_translations'] == payload['preceding_translations'][-5:]
    assert packed['following_context'] == payload['following_context'][:5]
    assert 'previous_translation_sample' not in packed
    assert payload == before
    assert len(compact_json(packed)) < len(compact_json(payload))


def test_short_turns_keep_wider_context_and_no_silent_range_repair() -> None:
    payload = _translation()
    payload.update(preceding_translations=['Ừ.'] * 10, following_context=['Ai?'] * 10)
    _, packed = prepare_prompt('script_translation', 'Translate.', payload)
    for key in ('preceding_translations', 'following_context', 'previous_translation_sample'):
        assert packed[key] == payload[key]
    payload['segments'][1]['first'] = 2
    assert prepare_prompt('script_translation', 'Translate.', payload) == ('Translate.', payload)


def _chapter() -> dict[str, Any]:
    texts = [f'{i}. ' + 'It was raining. ' * 5 for i in range(80)]
    texts[3] += 'The visitor '
    texts[4] = 'in red left.'
    texts[27] += 'The visitor returned.'
    texts[70] += 'Aiko.'
    rows: list[dict[str, Any]] = []
    start = 0
    for text in texts:
        rows.append(dict(start=start, end=start + len(text), type='narration', speaker_id='n', emotion='neutral'))
        start += len(text)
    rows[6].update(speaker_id='TEMP_red', type='dialogue')
    rows[41].update(addressee_id='TEMP_red', addressee_kind='character')
    rows[53].update(pov_character_id='TEMP_red', pov_type='first_person')
    return dict(source_text=''.join(texts), segments=rows, registry=[{'id': 'c1'}, {'id': 'c2'}],
                temp_entities=[dict(temp_id='TEMP_red', description='The visitor',
                                    sample_context='The visitor in red left.', canonical_name='Aiko')])


def test_reconciliation_keeps_all_mentions_disjoint_verbatim_evidence_and_full_registry() -> None:
    payload = _chapter()
    before = deepcopy(payload)
    instruction, packed = prepare_prompt('reconcile', 'Resolve.', payload)
    assert 'single window' in instruction and 'source_text' not in packed
    assert packed['registry'] == payload['registry'] and packed['temp_entities'] == payload['temp_entities']
    selected = {row['start'] for row in packed['segments']}
    expected = {i for anchor in (3, 4, 6, 27, 41, 53, 70) for i in range(anchor - 2, anchor + 3)}
    assert selected == {payload['segments'][i]['start'] for i in expected}
    assert len(packed['source_excerpts']) == 5
    for window in packed['source_excerpts']:
        assert payload['source_text'].startswith(window['text'], window['start'])
    assert 'The visitor in red left.' in packed['source_excerpts'][0]['text']
    assert payload == before


@pytest.mark.parametrize('reason', ['dense', 'unknown', 'missing_quote', 'bad_range'])
def test_reconciliation_falls_back_to_whole_chapter_before_sending(reason: str) -> None:
    payload = _chapter()
    if reason == 'dense':
        for row in payload['segments'][::3]:
            row['speaker_id'] = 'TEMP_red'
    elif reason == 'unknown':
        payload['temp_entities'][0]['temp_id'] = 'TEMP_unplaced'
    elif reason == 'missing_quote':
        payload['temp_entities'][0]['sample_context'] = 'Not verbatim'
    else:
        payload['segments'][0]['end'] -= 1
    assert prepare_prompt('reconcile', 'Resolve.', payload) == ('Resolve.', payload)
