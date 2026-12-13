"""Shared isolated server, fixture media, and Node CDP helpers for web E2E tests."""

from __future__ import annotations

from collections.abc import Generator
from contextlib import contextmanager
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import threading
import zipfile

import pytest

from story_audiobook.web import WebServer

REPO_ROOT = Path(__file__).resolve().parents[1]
WEB_ASSETS_DIR = REPO_ROOT / "src" / "story_audiobook" / "web" / "static"
E2E_SCRIPTS_DIR = REPO_ROOT / "tests" / "e2e"
MIN_NODE_MAJOR = 22


def build_epub_bytes(
    title: str, chapters: list[tuple[str, str]], *, lang: str = "en", cover_png: bytes | None = None
) -> bytes:
    """Build a minimal valid EPUB 3 archive in memory for isolated upload tests."""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?>'
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
            "</rootfiles></container>",
        )
        manifest_items: list[str] = []
        spine_items: list[str] = []
        if cover_png is not None:
            zf.writestr("OEBPS/art.png", cover_png)
            manifest_items.append('<item id="art" href="art.png" media-type="image/png" properties="cover-image"/>')
        for idx, (ch_title, ch_body) in enumerate(chapters, 1):
            href = f"ch{idx}.xhtml"
            manifest_items.append(f'<item id="ch{idx}" href="{href}" media-type="application/xhtml+xml"/>')
            spine_items.append(f'<itemref idref="ch{idx}"/>')
            zf.writestr(
                f"OEBPS/{href}",
                f'<?xml version="1.0" encoding="utf-8"?>'
                f'<html xmlns="http://www.w3.org/1999/xhtml"><head><title>{ch_title}</title></head>'
                f"<body><h1>{ch_title}</h1><p>{ch_body}</p></body></html>",
            )
        opf = (
            '<?xml version="1.0" encoding="utf-8"?>'
            '<package xmlns="http://www.idpf.org/opf" version="3.0">'
            '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            f"<dc:title>{title}</dc:title><dc:language>{lang}</dc:language></metadata>"
            f"<manifest>{''.join(manifest_items)}</manifest>"
            f"<spine>{''.join(spine_items)}</spine></package>"
        )
        zf.writestr("OEBPS/content.opf", opf)
    return buf.getvalue()


def build_silent_mp3_bytes(frames: int = 115) -> bytes:
    """Build valid MPEG-1 Layer III silent frames (128 kbps, 44.1 kHz, mono, ~26.1 ms/frame).

    Default 115 frames (~3.0 seconds, ~48 KB) gives Chromium <audio> deterministic playback and seeking.
    """
    frame = b"\xff\xfb\x90\xc4" + (b"\x00" * 413)
    return frame * max(1, int(frames))


def find_node_binary() -> tuple[str | None, int | None]:
    """Return (node_path, major_version) if node is on PATH."""
    node_bin = shutil.which("node")
    if node_bin is None:
        return None, None
    proc = subprocess.run(
        [node_bin, "--version"],
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    if proc.returncode != 0:
        return node_bin, None
    match = re.match(r"v?(\d+)", proc.stdout.strip())
    return node_bin, (int(match.group(1)) if match else None)


def find_browser_binary() -> str | None:
    """Locate Chrome or Edge, honoring optional CHROME_BIN override first."""
    override = os.environ.get("CHROME_BIN", "").strip()
    if override:
        if Path(override).is_file():
            return override
        raise FileNotFoundError(f"CHROME_BIN points to a missing file: {override}")

    candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ]
    for candidate in candidates:
        if Path(candidate).is_file():
            return candidate
    return shutil.which("chrome") or shutil.which("msedge") or shutil.which("chromium")


def require_browser_prereqs() -> tuple[str, str]:
    """Return (node_bin, chrome_bin) or skip/fail depending on STORY_E2E_REQUIRE_BROWSER."""
    strict = os.environ.get("STORY_E2E_REQUIRE_BROWSER", "").strip().lower() in {"1", "true", "yes"}
    node_bin, major = find_node_binary()
    if node_bin is None or major is None or major < MIN_NODE_MAJOR:
        msg = f"Node.js >= {MIN_NODE_MAJOR} with native WebSocket is required for browser E2E (found: {node_bin} v{major})."
        if strict:
            pytest.fail(msg)
        pytest.skip(msg)

    try:
        chrome_bin = find_browser_binary()
    except FileNotFoundError as exc:
        if strict:
            pytest.fail(str(exc))
        pytest.skip(str(exc))

    if chrome_bin is None:
        msg = "Chrome or Microsoft Edge not found for browser E2E (set CHROME_BIN to override)."
        if strict:
            pytest.fail(msg)
        pytest.skip(msg)

    return node_bin, chrome_bin


@contextmanager
def running_web_server(server: WebServer) -> Generator[WebServer, None, None]:
    """Serve a WebServer in a background daemon thread and guarantee shutdown/close on exit."""
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5.0)


def resolve_artifact_dir(tmp_path: Path) -> str:
    """Return an optional screenshot artifact directory (always outside the repo by default)."""
    configured = os.environ.get("STORY_E2E_ARTIFACT_DIR", "").strip()
    if configured:
        out = Path(configured)
        out.mkdir(parents=True, exist_ok=True)
        return str(out)
    out = tmp_path / "e2e-artifacts"
    out.mkdir(parents=True, exist_ok=True)
    return str(out)


def run_node_cdp_script(
    node_bin: str,
    script_path: Path,
    args: list[str],
    *,
    timeout: int = 90,
) -> subprocess.CompletedProcess[str]:
    """Execute a Node CDP test script with explicit timeout and captured UTF-8 output."""
    return subprocess.run(
        [node_bin, str(script_path), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
    )
