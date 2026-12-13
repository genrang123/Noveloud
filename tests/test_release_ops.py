"""Focused behavioral tests for RC-04/RC-04b (CLI startup, packaging, upgrade) and RC-06 (pypdf floor)."""

from __future__ import annotations

import base64
from collections.abc import Mapping, Sequence
from email.parser import Parser
import hashlib
import importlib.metadata as importlib_metadata
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tarfile
import venv
import zipfile

from packaging.requirements import Requirement
from packaging.version import Version
import pytest
from setuptools import Distribution
from setuptools.config.pyprojecttoml import apply_configuration

from story_audiobook.web import __main__ as web_cli
from story_audiobook.web.config import WEB_SETTINGS_FILENAME
from story_audiobook.web.routers.static import STATIC_ASSETS

_REPO_ROOT = Path(__file__).resolve().parents[1]
_SKIPPED_DIST_INFO_FILES = frozenset({"RECORD", "INSTALLER", "REQUESTED", "direct_url.json"})
_RETIRED_APP_SCRIPTS = (
    "app.js",
    "reader.js",
    "phase-translation.js",
    "player.js",
    "phase-voices.js",
    "omni-batch.js",
    "sakuga-feedback.js",
    "i18n.js",
    "i18n-shell.js",
    "i18n-workspace.js",
    "i18n-settings.js",
    "i18n-reader.js",
    "components/demo.js",
    "components/sakuga-action.js",
    "components/sakuga-button.js",
    "components/sakuga-checkbox.js",
    "components/sakuga-choice-row.js",
    "components/sakuga-input.js",
    "components/sakuga-progress.js",
    "components/sakuga-select.js",
    "components/sakuga-tabs.js",
    "components/sakuga-toast.js",
    "components/sakuga-toggle.js",
)
_PINNED_VENDOR_SAKUGA_SHA256: dict[str, str] = {
    "button.js": "a44b5b453915ab99dc8f325f51cc11c1d1847fef1f207b6c11f14dbbab3d0fc8",
    "toast.js": "4280e2b7ddf444a8676c2df52afcc2fcedc680e8694855434fbd7673fd90c0ff",
    "tabs.js": "58bfdfa6c72ee78fc3704d6a63015b1d4f9f5f895ebb7261651f8509e5cc8682",
    "progress.js": "195ee9641c1267fc159f48dae178dba67b46d779719bd40fbfaf6958274d55b3",
}


def _normalize_dist_name(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def _wheel_filename_component(name: str) -> str:
    return re.sub(r"[-_.]+", "_", name)


def _compressed_wheel_tag(tags: Sequence[str]) -> str:
    if not tags:
        return "py3-none-any"
    py_tags: list[str] = []
    abi_tags: list[str] = []
    plat_tags: list[str] = []
    for raw in tags:
        parts = raw.split("-")
        if len(parts) != 3:
            continue
        py, abi, plat = parts
        if py not in py_tags:
            py_tags.append(py)
        if abi not in abi_tags:
            abi_tags.append(abi)
        if plat not in plat_tags:
            plat_tags.append(plat)
    if not (py_tags and abi_tags and plat_tags):
        return "py3-none-any"
    return f"{'.'.join(py_tags)}-{'.'.join(abi_tags)}-{'.'.join(plat_tags)}"


def _build_candidate_wheel(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    egg_dir = tmp_path / "egg"
    egg_dir.mkdir(parents=True, exist_ok=True)
    monkeypatch.chdir(_REPO_ROOT)

    dist = Distribution({"script_name": "pyproject.toml"})
    apply_configuration(dist, "pyproject.toml")
    dist.get_command_obj("build").build_base = str(tmp_path / "build")  # type: ignore[attr-defined]
    dist.get_command_obj("egg_info").egg_base = str(egg_dir)  # type: ignore[attr-defined]
    bdist_wheel = dist.get_command_obj("bdist_wheel")
    bdist_wheel.bdist_dir = str(tmp_path / "bdist")  # type: ignore[attr-defined]
    bdist_wheel.dist_dir = str(tmp_path / "dist")  # type: ignore[attr-defined]
    dist.run_command("bdist_wheel")

    wheels = list((tmp_path / "dist").glob("*.whl"))
    assert len(wheels) == 1
    return wheels[0]


def _build_candidate_sdist(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    egg_dir = tmp_path / "egg"
    egg_dir.mkdir(parents=True, exist_ok=True)
    monkeypatch.chdir(_REPO_ROOT)

    dist = Distribution({"script_name": "pyproject.toml"})
    apply_configuration(dist, "pyproject.toml")
    dist.get_command_obj("egg_info").egg_base = str(egg_dir)  # type: ignore[attr-defined]
    sdist = dist.get_command_obj("sdist")
    sdist.dist_dir = str(tmp_path / "dist")  # type: ignore[attr-defined]
    dist.run_command("sdist")

    archives = list((tmp_path / "dist").glob("*.tar.gz"))
    assert len(archives) == 1
    return archives[0]


def _find_dist_info_prefix(names: set[str]) -> str:
    prefixes = {name.split("/", 1)[0] for name in names if ".dist-info/" in name}
    assert len(prefixes) == 1
    return next(iter(prefixes))


def _repack_installed_distribution_wheel(
    dist: importlib_metadata.Distribution,
    dest_dir: Path,
) -> Path:
    """Repack a real locally installed distribution into an offline PEP 427 wheel."""
    wheel_text = dist.read_text("WHEEL") or ""
    tags = [
        line.split(":", 1)[1].strip()
        for line in wheel_text.splitlines()
        if line.startswith("Tag:")
    ]
    tag = _compressed_wheel_tag(tags)
    norm_name = _wheel_filename_component(dist.name)
    wheel_path = dest_dir / f"{norm_name}-{dist.version}-{tag}.whl"
    if wheel_path.is_file():
        return wheel_path

    files = list(dist.files or ())
    assert files, f"Installed distribution {dist.name}=={dist.version} has no recorded files to repack"

    dist_info_dir: str | None = None
    record_lines: list[str] = []
    with zipfile.ZipFile(wheel_path, "w", compression=zipfile.ZIP_STORED) as zf:
        for rel in files:
            parts = rel.parts
            if not parts or ".." in parts:
                continue
            if "__pycache__" in parts or rel.suffix in {".pyc", ".pyo"}:
                continue
            if parts[0].endswith(".dist-info"):
                dist_info_dir = parts[0]
                if len(parts) == 2 and parts[1] in _SKIPPED_DIST_INFO_FILES:
                    continue
            abs_path = Path(str(dist.locate_file(rel)))
            if not abs_path.is_file():
                continue
            payload = abs_path.read_bytes()
            arcname = rel.as_posix()
            zf.writestr(arcname, payload)
            digest = base64.urlsafe_b64encode(hashlib.sha256(payload).digest()).rstrip(b"=").decode("ascii")
            record_lines.append(f"{arcname},sha256={digest},{len(payload)}")

        assert dist_info_dir is not None, f"Missing .dist-info directory for installed distribution {dist.name}"
        record_name = f"{dist_info_dir}/RECORD"
        record_lines.append(f"{record_name},,")
        zf.writestr(record_name, ("\n".join(record_lines) + "\n").encode("utf-8"))
    return wheel_path


def _populate_local_dependency_wheelhouse(wheel_path: Path, dest_dir: Path) -> set[str]:
    """Populate an offline wheelhouse from real locally installed runtime dependencies."""
    with zipfile.ZipFile(wheel_path) as zf:
        names = set(zf.namelist())
        dist_info = _find_dist_info_prefix(names)
        metadata_text = zf.read(f"{dist_info}/METADATA").decode("utf-8")
    msg = Parser().parsestr(metadata_text)

    queue: list[tuple[Requirement, tuple[str, ...]]] = []
    for raw in msg.get_all("Requires-Dist", []):
        req = Requirement(raw)
        if req.marker is not None and not req.marker.evaluate({"extra": ""}):
            continue
        queue.append((req, tuple(sorted(req.extras))))

    packed: set[str] = set()
    visited_extras: set[tuple[str, str]] = set()
    while queue:
        req, extras = queue.pop(0)
        dist = importlib_metadata.distribution(req.name)
        assert Version(dist.version) in req.specifier, (
            f"Locally installed {dist.name}=={dist.version} does not satisfy {req}"
        )
        norm = _normalize_dist_name(dist.name)
        if norm not in packed:
            _repack_installed_distribution_wheel(dist, dest_dir)
            packed.add(norm)

        eval_extras = ("", *extras)
        for active_extra in eval_extras:
            visit_key = (norm, active_extra)
            if visit_key in visited_extras:
                continue
            visited_extras.add(visit_key)
            for dep_raw in dist.requires or ():
                dep_req = Requirement(dep_raw)
                if dep_req.marker is not None and not dep_req.marker.evaluate({"extra": active_extra}):
                    continue
                queue.append((dep_req, tuple(sorted(dep_req.extras))))
    return packed


def _build_synthetic_wheel(
    dest_dir: Path,
    dist_name: str,
    version: str,
    *,
    requires_dist: Sequence[str] = (),
    gui_scripts: Mapping[str, str] = {},
    files: Mapping[str, str] = {},
) -> Path:
    norm = dist_name.replace("-", "_")
    dist_info = f"{norm}-{version}.dist-info"
    wheel_path = dest_dir / f"{norm}-{version}-py3-none-any.whl"

    metadata_lines = [
        "Metadata-Version: 2.1",
        f"Name: {dist_name}",
        f"Version: {version}",
        *(f"Requires-Dist: {req}" for req in requires_dist),
        "",
    ]
    wheel_lines = [
        "Wheel-Version: 1.0",
        "Generator: test-helper",
        "Root-Is-Purelib: true",
        "Tag: py3-none-any",
        "",
    ]

    entries: dict[str, bytes] = {
        f"{dist_info}/METADATA": "\n".join(metadata_lines).encode("utf-8"),
        f"{dist_info}/WHEEL": "\n".join(wheel_lines).encode("utf-8"),
    }
    if gui_scripts:
        ep_lines = ["[gui_scripts]", *(f"{k} = {v}" for k, v in gui_scripts.items()), ""]
        entries[f"{dist_info}/entry_points.txt"] = "\n".join(ep_lines).encode("utf-8")
    for rel_path, content in files.items():
        entries[rel_path] = content.encode("utf-8")

    record_lines: list[str] = []
    with zipfile.ZipFile(wheel_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for arcname, payload in entries.items():
            zf.writestr(arcname, payload)
            digest = base64.urlsafe_b64encode(hashlib.sha256(payload).digest()).rstrip(b"=").decode("ascii")
            record_lines.append(f"{arcname},sha256={digest},{len(payload)}")
        record_name = f"{dist_info}/RECORD"
        record_lines.append(f"{record_name},,")
        zf.writestr(record_name, ("\n".join(record_lines) + "\n").encode("utf-8"))
    return wheel_path


def _pe_subsystem(exe_path: Path) -> int:
    data = exe_path.read_bytes()
    assert data[:2] == b"MZ"
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    assert data[pe_offset : pe_offset + 4] == b"PE\x00\x00"
    opt_offset = pe_offset + 24
    magic = struct.unpack_from("<H", data, opt_offset)[0]
    assert magic in (0x10B, 0x20B)
    return int(struct.unpack_from("<H", data, opt_offset + 68)[0])


def test_web_cli_startup_banner_omits_retired_modes(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    closed = False

    class _FakeServer:
        url = "http://127.0.0.1:43210"

        def serve_forever(self, *, poll_interval: float = 0.5) -> None:
            raise KeyboardInterrupt

        def server_close(self) -> None:
            nonlocal closed
            closed = True

    def _fake_create_server(
        *,
        library_dir: Path,
        port: int = 8765,
        max_upload_bytes: int | None = None,
    ) -> _FakeServer:
        assert library_dir == lib_dir.resolve()
        assert port == 0
        assert max_upload_bytes == 100 * 1024 * 1024
        return _FakeServer()

    monkeypatch.setattr(web_cli, "create_server", _fake_create_server)

    rc = web_cli.main(["--library", str(lib_dir), "--port", "0"])
    captured = capsys.readouterr()

    assert rc == 0
    assert closed is True
    assert "StoryAudiobook — Studio web cục bộ" in captured.out
    assert "http://127.0.0.1:43210" in captured.out
    assert str(lib_dir.resolve()) in captured.out
    for retired in ("Nhanh", "Chuyên nghiệp", "Quick", "Pro"):
        assert retired not in captured.out
    assert captured.err == ""


@pytest.mark.parametrize(
    ("case_name", "raw_bytes"),
    [
        ("invalid_json", b"{not valid json"),
        ("non_dict_root", b"[1, 2, 3]"),
        ("missing_settings", b'{"version": 1}'),
        ("invalid_utf8", b"\xff\xfe\x00"),
    ],
)
def test_web_cli_malformed_settings_diagnostic_preserves_original_file(
    tmp_path: Path,
    case_name: str,
    raw_bytes: bytes,
) -> None:
    lib_dir = tmp_path / case_name
    lib_dir.mkdir()
    settings_path = lib_dir / WEB_SETTINGS_FILENAME
    settings_path.write_bytes(raw_bytes)

    env = os.environ.copy()
    env["PYTHONPATH"] = str(_REPO_ROOT / "src")
    env["PYTHONIOENCODING"] = "utf-8"

    proc = subprocess.run(
        [sys.executable, "-m", "story_audiobook", "--library", str(lib_dir), "--port", "0"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        env=env,
        timeout=15,
        check=False,
    )

    assert proc.returncode == 1
    assert "Traceback" not in proc.stderr
    assert "Traceback" not in proc.stdout
    assert str(settings_path.resolve()) in proc.stderr
    assert "Không thể đọc tệp cấu hình web" in proc.stderr
    assert "Tệp gốc vẫn được giữ nguyên" in proc.stderr
    assert settings_path.read_bytes() == raw_bytes


def test_web_cli_distinguishes_settings_oserror_from_port_bind_oserror(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    settings_path = (lib_dir / WEB_SETTINGS_FILENAME).resolve()

    def _raise_settings_perm(*_args: object, **_kwargs: object) -> object:
        raise PermissionError(13, "Access is denied", str(settings_path))

    monkeypatch.setattr(web_cli, "create_server", _raise_settings_perm)
    rc_settings = web_cli.main(["--library", str(lib_dir), "--port", "8765"])
    err_settings = capsys.readouterr().err
    assert rc_settings == 1
    assert "Không thể đọc tệp cấu hình web" in err_settings
    assert str(settings_path) in err_settings

    def _raise_port_in_use(*_args: object, **_kwargs: object) -> object:
        raise OSError("Address already in use")

    monkeypatch.setattr(web_cli, "create_server", _raise_port_in_use)
    rc_port = web_cli.main(["--library", str(lib_dir), "--port", "8765"])
    err_port = capsys.readouterr().err
    assert rc_port == 1
    assert "Không mở được máy chủ web cục bộ trên 127.0.0.1:8765" in err_port


def test_wheel_metadata_pypdf_floor_entrypoints_notices_and_assets(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    wheel_path = _build_candidate_wheel(tmp_path, monkeypatch)

    with zipfile.ZipFile(wheel_path) as zf:
        names = set(zf.namelist())
        dist_info = _find_dist_info_prefix(names)
        metadata_text = zf.read(f"{dist_info}/METADATA").decode("utf-8")
        entry_points_text = zf.read(f"{dist_info}/entry_points.txt").decode("utf-8")
        msg = Parser().parsestr(metadata_text)

        assert msg["Name"] == "story-audiobook"
        assert msg["Version"] == "0.1.1"
        assert msg["Requires-Python"] == ">=3.11"
        assert msg["Summary"]
        assert msg["License"] is None
        assert msg["License-Expression"] is None

        runtime_reqs = [
            Requirement(raw)
            for raw in msg.get_all("Requires-Dist", [])
            if "; extra ==" not in raw
        ]
        reqs_by_name = {_normalize_dist_name(req.name): req for req in runtime_reqs}
        assert {"pypdf", "fastapi", "uvicorn"} <= set(reqs_by_name)

        pypdf_spec = reqs_by_name["pypdf"].specifier
        assert Version("6.0.0") not in pypdf_spec
        assert Version("6.21.3") not in pypdf_spec
        assert Version("6.21.4") in pypdf_spec
        assert Version("6.99.0") in pypdf_spec
        assert Version("7.0.0") not in pypdf_spec

        fastapi_spec = reqs_by_name["fastapi"].specifier
        assert Version("0.114.9") not in fastapi_spec
        assert Version("0.115.0") in fastapi_spec
        assert Version("1.0.0") not in fastapi_spec

        uvicorn_spec = reqs_by_name["uvicorn"].specifier
        assert Version("0.31.9") not in uvicorn_spec
        assert Version("0.32.0") in uvicorn_spec
        assert Version("1.0.0") not in uvicorn_spec

        assert "[console_scripts]" in entry_points_text
        assert "story-audiobook = story_audiobook.app:main" in entry_points_text
        assert "story-audiobook-mcp = story_audiobook.mcp_server:main" in entry_points_text
        assert "story_audiobook/mcp_server.py" in names
        assert "mcp" in msg.get_all("Provides-Extra", []) and "mcp" not in reqs_by_name
        assert "[gui_scripts]" not in entry_points_text

        license_files = msg.get_all("License-File", [])
        assert "THIRD_PARTY_NOTICES.md" in license_files
        packaged_notice = f"{dist_info}/licenses/THIRD_PARTY_NOTICES.md"
        assert packaged_notice in names
        notice_bytes = zf.read(packaged_notice)
        assert notice_bytes == (_REPO_ROOT / "THIRD_PARTY_NOTICES.md").read_bytes()
        notice_text = notice_bytes.decode("utf-8")
        for expected_notice in ("React, ReactDOM & Scheduler", "scheduler", "Tailwind CSS", "Meta Platforms, Inc.", "Tailwind Labs, Inc."):
            assert expected_notice in notice_text

        static_dir = _REPO_ROOT / "src" / "story_audiobook" / "web" / "static"
        expected_assets = {
            "story_audiobook/web/static/" + p.relative_to(static_dir).as_posix()
            for p in static_dir.rglob("*")
            if p.is_file()
        }
        packaged_assets = {name for name in names if name.startswith("story_audiobook/web/static/")}
        assert packaged_assets == expected_assets
        assert not any(name.startswith("story_audiobook/web/assets/") for name in names), (
            "Legacy story_audiobook/web/assets/ must not be packaged in wheel"
        )
        assert not (_REPO_ROOT / "src" / "story_audiobook" / "web" / "assets").exists(), (
            "Legacy src/story_audiobook/web/assets/ directory must be removed"
        )
        assert not any("node_modules" in name.split("/") for name in names)

        for prebuilt_asset in (
            "story_audiobook/web/static/index.html",
            "story_audiobook/web/static/studio-react.js",
            "story_audiobook/web/static/tailwind.css",
            "story_audiobook/web/static/styles.css",
            "story_audiobook/web/static/omni-batch.css",
            "story_audiobook/web/static/sakuga-feedback.css",
            "story_audiobook/web/static/components/sakuga-core.js",
            "story_audiobook/web/static/components/sakuga-slider.js",
        ):
            assert prebuilt_asset in names, f"Missing prebuilt frontend asset in wheel: {prebuilt_asset}"
            packaged_bytes = zf.read(prebuilt_asset)
            assert len(packaged_bytes) > 0
            disk_path = _REPO_ROOT / "src" / prebuilt_asset
            assert hashlib.sha256(packaged_bytes).hexdigest() == hashlib.sha256(disk_path.read_bytes()).hexdigest()

        for vendor_name, expected_sha in _PINNED_VENDOR_SAKUGA_SHA256.items():
            vendor_arcname = f"story_audiobook/web/static/{vendor_name}"
            assert vendor_arcname in names, f"Missing immutable vendored Sakuga asset in wheel: {vendor_arcname}"
            assert hashlib.sha256(zf.read(vendor_arcname)).hexdigest() == expected_sha

        static_allowlist: dict[str, str] = dict(STATIC_ASSETS)
        for retired_script in _RETIRED_APP_SCRIPTS:
            assert retired_script not in static_allowlist, f"Retired script still in STATIC_ASSETS: {retired_script}"
        for rel_asset in static_allowlist:
            if rel_asset in {"sakuga-fx.js", "slider.js"}:
                continue
            arcname = f"story_audiobook/web/static/{rel_asset}"
            assert arcname in names, f"Phantom static allowlist entry missing from wheel: {rel_asset}"

        index_html = zf.read("story_audiobook/web/static/index.html").decode("utf-8")
        assert "{{CSRF_TOKEN}}" in index_html
        assert "/assets/studio-react.js" in index_html
        assert "/assets/tailwind.css" in index_html
        assert not re.search(r"<(?:script|link)\b[^>]*(?:src|href)=[\"']https?://", index_html, re.IGNORECASE)


def test_sdist_includes_frontend_sources_configs_lock_and_excludes_node_modules(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    sdist_path = _build_candidate_sdist(tmp_path, monkeypatch)

    with tarfile.open(sdist_path, "r:gz") as tf:
        rel_names = {
            member.name.split("/", 1)[1]
            for member in tf.getmembers()
            if member.isfile() and "/" in member.name
        }

    for required in (
        "package.json",
        "package-lock.json",
        "frontend/package.json",
        "frontend/tailwind.config.cjs",
        "THIRD_PARTY_NOTICES.md",
        "docs/HUONG_DAN_NANG_CAO.md",
        "docs/history/UI_REDESIGN_REPORT.md",
        "frontend/scripts/build.mjs",
        "frontend/scripts/build-theme.mjs",
        "frontend/src/app/views.js",
        "frontend/src/styles/tailwind.input.css",
        "tests/e2e/studio_browser_unit_fixture.jsx",
        "src/story_audiobook/web/static/index.html",
        "src/story_audiobook/web/static/studio-react.js",
        "src/story_audiobook/web/static/tailwind.css",
    ):
        assert required in rel_names, f"Missing expected file in sdist: {required}"

    assert any(name.startswith("frontend/src/") and name.endswith(".jsx") for name in rel_names)
    assert not any("node_modules" in name.split("/") for name in rel_names)
    assert not any(name.startswith("src/story_audiobook/web/assets/") for name in rel_names)
    for forbidden_legacy in (
        "tailwind.config.cjs",
        "frontend/build.mjs",
        "frontend/build-theme.mjs",
        "frontend/styles/tailwind.input.css",
        "HUONG_DAN_NANG_CAO.md",
        "UI_REDESIGN_REPORT.md",
        "ANTIGRAVITY_HANDOFF.md",
        "RELEASE_READINESS.md",
    ):
        assert forbidden_legacy not in rel_names, f"Duplicate legacy path still present in sdist: {forbidden_legacy}"
    legacy_frontend_prefixes = (
        "frontend/application/",
        "frontend/audio/",
        "frontend/components/",
        "frontend/i18n/",
        "frontend/presentation/",
        "frontend/reader/",
        "frontend/sakuga/",
        "frontend/shell/",
        "frontend/studio/",
        "frontend/styles/",
        "frontend/theme/",
        "frontend/views/",
        "frontend/voices/",
    )
    assert not any(name.startswith(legacy_frontend_prefixes) for name in rel_names), (
        "Duplicate legacy frontend/* source folders must not be present in sdist"
    )


def test_ordinary_pip_upgrade_replaces_old_gui_wheel_and_stale_pypdf(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Each subprocess must inspect the distribution installed in the upgrade venv.
    monkeypatch.delenv("PYTHONPATH", raising=False)
    candidate_wheel = _build_candidate_wheel(tmp_path / "candidate", monkeypatch)
    old_wheelhouse = tmp_path / "old-wheelhouse"
    old_wheelhouse.mkdir()
    upgrade_wheelhouse = tmp_path / "upgrade-wheelhouse"
    upgrade_wheelhouse.mkdir()

    old_pypdf = _build_synthetic_wheel(
        old_wheelhouse,
        "pypdf",
        "6.0.0",
        files={"pypdf/__init__.py": "__version__ = '6.0.0'\n"},
    )
    old_app = _build_synthetic_wheel(
        old_wheelhouse,
        "story-audiobook",
        "0.1.0",
        requires_dist=["pypdf>=6,<7"],
        gui_scripts={"story-audiobook": "story_audiobook.app:main"},
        files={
            "story_audiobook/__init__.py": "",
            "story_audiobook/app.py": "def main():\n    return 0\n",
        },
    )
    packed_deps = _populate_local_dependency_wheelhouse(candidate_wheel, upgrade_wheelhouse)
    assert {"pypdf", "fastapi", "uvicorn"} <= packed_deps

    venv_dir = tmp_path / "venv"
    venv.create(venv_dir, with_pip=True)
    scripts_dir = venv_dir / ("Scripts" if sys.platform == "win32" else "bin")
    venv_python = scripts_dir / ("python.exe" if sys.platform == "win32" else "python")
    launcher = scripts_dir / ("story-audiobook.exe" if sys.platform == "win32" else "story-audiobook")

    def _run(
        cmd: list[str],
        *,
        cwd: Path | None = None,
        env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            cwd=cwd,
            env=env,
            timeout=90,
            check=False,
        )
        assert proc.returncode == 0, f"Command failed: {cmd}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        return proc

    # 1) Install old 0.1.0 desktop-style GUI wheel + stale pypdf 6.0.0.
    _run([str(venv_python), "-m", "pip", "install", "--no-index", str(old_pypdf), str(old_app)])
    before_meta = _run(
        [
            str(venv_python),
            "-c",
            (
                "import importlib.metadata as m; "
                "d = m.distribution('story-audiobook'); "
                "print(d.version); "
                "print(m.version('pypdf')); "
                "print((d.read_text('entry_points.txt') or '').strip())"
            ),
        ]
    ).stdout
    assert "0.1.0" in before_meta
    assert "6.0.0" in before_meta
    assert "[gui_scripts]" in before_meta
    if sys.platform == "win32":
        assert _pe_subsystem(launcher) == 2  # IMAGE_SUBSYSTEM_WINDOWS_GUI

    # 2) Run ordinary `pip install --upgrade` offline with real local dependency wheels.
    _run(
        [
            str(venv_python),
            "-m",
            "pip",
            "install",
            "--upgrade",
            "--no-index",
            "--find-links",
            str(upgrade_wheelhouse),
            str(candidate_wheel),
        ]
    )
    _run([str(venv_python), "-m", "pip", "check"])

    after_meta = _run(
        [
            str(venv_python),
            "-c",
            (
                "import importlib.metadata as m, fastapi, uvicorn; "
                "d = m.distribution('story-audiobook'); "
                "print(f'app={d.version}'); "
                "print(f'pypdf={m.version(\"pypdf\")}'); "
                "print(f'fastapi={m.version(\"fastapi\")}'); "
                "print(f'uvicorn={m.version(\"uvicorn\")}'); "
                "print((d.read_text('entry_points.txt') or '').strip())"
            ),
        ]
    ).stdout
    assert "app=0.1.1" in after_meta
    pypdf_match = re.search(r"pypdf=(\S+)", after_meta)
    assert pypdf_match is not None
    installed_pypdf = Version(pypdf_match.group(1))
    assert Version("6.21.4") <= installed_pypdf < Version("7.0.0")
    assert "fastapi=" in after_meta
    assert "uvicorn=" in after_meta
    assert "[console_scripts]" in after_meta
    assert "[gui_scripts]" not in after_meta
    if sys.platform == "win32":
        assert _pe_subsystem(launcher) == 3  # IMAGE_SUBSYSTEM_WINDOWS_CUI

    help_out = _run([str(launcher), "--help"]).stdout
    assert "StoryAudiobook" in help_out
    assert "--library" in help_out

    # 3) Verify the upgraded wheel serves prebuilt React/Tailwind assets offline without Node.js.
    with zipfile.ZipFile(candidate_wheel) as zf:
        expected_react_sha = hashlib.sha256(zf.read("story_audiobook/web/static/studio-react.js")).hexdigest()
        expected_core_bytes = zf.read("story_audiobook/web/static/components/sakuga-core.js")
        expected_slider_bytes = zf.read("story_audiobook/web/static/components/sakuga-slider.js")
    expected_sakuga_fx_sha = hashlib.sha256(expected_core_bytes).hexdigest()
    expected_slider_sha = hashlib.sha256(expected_core_bytes + b"\n" + expected_slider_bytes).hexdigest()

    smoke_lib = tmp_path / "offline-lib"
    smoke_lib.mkdir()
    isolated_env = {
        k: v
        for k, v in os.environ.items()
        if k.upper() not in {"PYTHONPATH", "NODE_PATH"}
    }
    isolated_env["PATH"] = str(scripts_dir)
    isolated_env["PYTHONIOENCODING"] = "utf-8"

    smoke_script = (
        "import hashlib, json, pathlib, re, threading, urllib.error, urllib.request\n"
        "from story_audiobook.web.http_server import create_server\n"
        f"server = create_server(library_dir=pathlib.Path({str(smoke_lib)!r}), port=0)\n"
        "thread = threading.Thread(target=server.serve_forever, daemon=True)\n"
        "thread.start()\n"
        "try:\n"
        "    with urllib.request.urlopen(server.url + '/', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        "        csp = resp.headers.get('Content-Security-Policy', '')\n"
        "        assert \"default-src 'self'\" in csp\n"
        "        assert \"script-src 'self'\" in csp\n"
        "        assert \"style-src 'self'\" in csp\n"
        "        html = resp.read().decode('utf-8')\n"
        "    assert 'csrf-token' in html\n"
        "    assert '/assets/studio-react.js' in html\n"
        "    assert '/assets/tailwind.css' in html\n"
        "    assert not re.search(r'<(?:script|link)\\b[^>]*(?:src|href)=[\"\\x27]https?://', html, re.IGNORECASE)\n"
        "    with urllib.request.urlopen(server.url + '/assets/studio-react.js', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        f"        assert hashlib.sha256(resp.read()).hexdigest() == {expected_react_sha!r}\n"
        "    for static_route in (\n"
        "        '/assets/tailwind.css',\n"
        "        '/assets/styles.css',\n"
        "        '/assets/components/sakuga-tokens.css',\n"
        "        '/assets/components/sakuga-controls.css',\n"
        "        '/assets/components/demo.css',\n"
        "        '/assets/components/demo.html',\n"
        "    ):\n"
        "        with urllib.request.urlopen(server.url + static_route, timeout=10) as resp:\n"
        "            assert resp.status == 200\n"
        "            assert len(resp.read()) > 0\n"
        "    with urllib.request.urlopen(server.url + '/assets/sakuga-fx.js', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        f"        assert hashlib.sha256(resp.read()).hexdigest() == {expected_sakuga_fx_sha!r}\n"
        "    with urllib.request.urlopen(server.url + '/assets/slider.js', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        f"        assert hashlib.sha256(resp.read()).hexdigest() == {expected_slider_sha!r}\n"
        f"    for vendor_name, vendor_sha in {_PINNED_VENDOR_SAKUGA_SHA256!r}.items():\n"
        "        with urllib.request.urlopen(server.url + '/assets/' + vendor_name, timeout=10) as resp:\n"
        "            assert resp.status == 200\n"
        "            assert hashlib.sha256(resp.read()).hexdigest() == vendor_sha\n"
        f"    for retired in {_RETIRED_APP_SCRIPTS!r}:\n"
        "        try:\n"
        "            urllib.request.urlopen(server.url + '/assets/' + retired, timeout=10)\n"
        "            raise AssertionError(f'Retired asset unexpectedly returned 200: {retired}')\n"
        "        except urllib.error.HTTPError as exc:\n"
        "            assert exc.code == 404\n"
        "    with urllib.request.urlopen(server.url + '/api/status', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        "        assert isinstance(json.loads(resp.read().decode('utf-8')), dict)\n"
        "    with urllib.request.urlopen(server.url + '/api/projects', timeout=10) as resp:\n"
        "        assert resp.status == 200\n"
        "        payload = json.loads(resp.read().decode('utf-8'))\n"
        "    assert 'projects' in payload\n"
        "finally:\n"
        "    server.shutdown()\n"
        "    thread.join(timeout=10)\n"
        "    server.server_close()\n"
    )
    _run([str(venv_python), "-c", smoke_script], cwd=tmp_path, env=isolated_env)
