"""Exercise the read-only Python comparison before Rust consumes the fixtures."""

from pathlib import Path

import pytest

import generate_fixtures as fixtures


def test_assets_match_current_python_reference():
    fixtures.check()


def test_comparison_reports_drift_without_overwriting_files(tmp_path: Path, monkeypatch):
    def example(root: Path):
        prompts = root / 'src/prompts'
        prompts.mkdir(parents=True)
        (prompts / 'script.txt').write_bytes(b'line one\nline two')
        (prompts / 'analysis.json').write_bytes(b'{}\n')
        (prompts / 'translation.json').write_bytes(b'{}\n')
        (root / 'src/alpha.tsv').write_bytes(b'41\t5A\n')

    monkeypatch.setattr(fixtures, 'generate', example)
    example(tmp_path)
    prompts = tmp_path / 'src/prompts'
    (prompts / 'translation.json').write_bytes(b'{}\r\n')
    (tmp_path / 'src/alpha.tsv').write_bytes(b'41\t5A\r\n')
    fixtures.check(tmp_path)

    (prompts / 'analysis.json').unlink()
    (prompts / 'extra.txt').write_bytes(b'private extra fixture')
    (prompts / 'script.txt').write_bytes(b'line one\r\nline two')
    before = {p: p.read_bytes() for p in tmp_path.rglob('*') if p.is_file()}
    with pytest.raises(SystemExit) as error:
        fixtures.check(tmp_path)
    assert str(error.value) == (
        'Python reference mismatch in src/prompts/analysis.json, src/prompts/extra.txt, src/prompts/script.txt'
    )
    assert before == {p: p.read_bytes() for p in tmp_path.rglob('*') if p.is_file()}
