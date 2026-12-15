"""Offline checks for the internal TTS wheel inventory."""

import hashlib
import zipfile
from dataclasses import replace

import pytest

import audit_tts_wheels as audit

URL = "https://files.pythonhosted.org/packages/aa/bb/cc/test-1-py3-none-any.whl"


def sample(root):
    path = root / "test.whl"
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr(
            "test-1.dist-info/METADATA",
            (
                "Name: Test\nVersion: 1\nLicense-Expression: MIT\n"
                "License-File: LICENSE\nLicense-File: NOTICE\n\n"
            ),
        )
        archive.writestr("test-1.dist-info/licenses/LICENSE", b"sample")
        archive.writestr("../COPYING", b"sample")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    wheel = audit.Wheel("test", "1", URL, path.stat().st_size, digest)
    return wheel, path.rename(root / (digest + ".whl"))


def test_digest_paths_preserve_bytes_and_never_extract_member_paths(tmp_path):
    wheel, path = sample(tmp_path)
    output = tmp_path / "notices"
    output.mkdir()
    row = audit.inspect(path, wheel, output)
    assert row["expression"] == "MIT"
    assert row["missingDeclaredFiles"] == ["NOTICE"]
    assert len(row["notices"]) == 2
    assert not (tmp_path / "COPYING").exists()
    (notice,) = output.iterdir()
    assert notice.read_bytes() == b"sample"
    with pytest.raises(ValueError, match="identity mismatch"):
        audit.inspect(path, replace(wheel, name="other"), output)


def test_verify_even_cached_wheels_and_reject_unknown_hosts(tmp_path):
    wheel, path = sample(tmp_path)
    with pytest.raises(ValueError):
        replace(wheel, url=URL.replace(".org/", ".org.example/"))
    assert audit.acquire(tmp_path, wheel, False) == path
    path.write_bytes(b"x" * wheel.size)
    with pytest.raises(ValueError, match="integrity failure"):
        audit.acquire(tmp_path, wheel, True)
    path.unlink()
    with pytest.raises(FileNotFoundError):
        audit.acquire(tmp_path, wheel, False)


def test_binary_hashes_are_case_insensitive_bounded_and_never_extracted(tmp_path):
    _, path = sample(tmp_path)
    with zipfile.ZipFile(path, "a") as z:
        z.writestr("../payload.DLL", b"example")
        z.writestr("test/extension.pyd", b"example")
        z.writestr("test/ignore.dll.txt", b"text")
    rows = audit.binary_members(path)
    assert [r["member"] for r in rows] == ["../payload.DLL", "test/extension.pyd"]
    assert not (tmp_path / "payload.DLL").exists()
    assert all(r["sha256"] == hashlib.sha256(b"example").hexdigest() for r in rows)
    with zipfile.ZipFile(path, "a") as z:
        z.writestr("test/extension.PYD", b"other")
    with pytest.raises(ValueError, match="ambiguous"):
        audit.binary_members(path)


def test_current_locks_are_deduplicated_and_cover_all_models():
    locks, wheels = audit.catalog()
    assert set(locks) == {f"pylock.{name}.toml" for name in audit.MODELS}
    assert set.union(*(wheel.models for wheel in wheels)) == set(audit.MODELS)
    assert len({wheel.digest for wheel in wheels}) == len(wheels)
    assert any(len(wheel.models) > 1 for wheel in wheels)
