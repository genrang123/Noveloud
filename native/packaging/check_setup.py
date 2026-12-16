"""Windows Slint → private Inno → harmless argument recorder. No product installation."""

import ctypes as ct
import subprocess
import tempfile
import time
from ctypes import wintypes as wt
from pathlib import Path

from PIL import ImageGrab

NATIVE = Path(__file__).resolve().parents[1]
USER = ct.windll.user32
USER.SetProcessDPIAware()


def build_recorder(folder):
    recorder = folder / "Noveloud.exe"
    stub = folder / "recorder.c"
    stub.write_text(
        r"""#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static int wait_command(HANDLE control, char expected) {
    for (int i=0; i<200; i++) {
        char c; DWORD count;
        if (!ReadFile(control, &c, 1, &count, NULL)) return 0;
        if (count) return c == expected;
        Sleep(100);
    }
    return 0;
}
static void mark(const char *name) {
    FILE *file = fopen(name, "wb");
    if (file) { fprintf(file, "%lu", GetCurrentProcessId()); fclose(file); }
}
int WINAPI WinMain(HINSTANCE a, HINSTANCE b, char *params, int show) {
    FILE *out = fopen("params.txt", "wb");
    if (!out) return 1;
    fputs(params, out);
    fclose(out);
    if (show != SW_HIDE) return 2;
    const wchar_t *dir = _wgetenv(L"STORY_TTS_SESSION");
    if (!dir || wcslen(dir)>32000) return 3;
    wchar_t path[32768];
    swprintf(path,32768,L"%ls\\tts.control",dir);
    HANDLE input = CreateFileW(path,GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,0,NULL);
    if (input==INVALID_HANDLE_VALUE) return 4;
    swprintf(path,32768,L"%ls\\tts.events",dir);
    FILE *events = _wfopen(path,L"wb");
    if (!events) return 5;
    int fail = GetFileAttributesW(L"fail") != INVALID_FILE_ATTRIBUTES;
    int cancel = GetFileAttributesW(L"cancel") != INVALID_FILE_ATTRIBUTES;
    int id = strstr(params,"omnivoice") ? 2 : 3;
    fprintf(events,"{\"Model\":[0,\"Ready\"]}\n{\"Model\":[%d,{\"Download\":[8000000,16000000]}]}\n",id);
    fflush(events); mark("progress");
    if (fail || cancel) {
        if (cancel && !wait_command(input,'C')) return 6;
        if (fail) fprintf(events,"{\"Model\":[%d,\"Failed\"]}\n",id);
        fprintf(events,"{\"Paused\":\"%s\"}\n",fail ? "Packages" : "Cancelled");
        fflush(events); mark("paused");
        if (!wait_command(input,fail ? 'L' : 'R')) return 7;
        mark("answered");
        if (fail) return 17;
    }
    Sleep(1800);
    fprintf(events,"{\"Model\":[%d,\"Ready\"]}\n",id);
    fclose(events); CloseHandle(input);
    return 0;
}""",
        encoding="ascii",
    )
    subprocess.run(["gcc", "-mwindows", "-o", recorder, stub], check=True)
    return recorder


def build(folder, *, smoke_binary=None):
    # Never register or install an app. Only the opt-in eSpeak fixture downloads.
    if smoke_binary is None:
        recorder = build_recorder(folder)
    else:
        import re
        import shutil

        test = Path(smoke_binary).resolve(strict=True)
        assert test.is_relative_to((NATIVE / "target/release/build").resolve())
        assert re.fullmatch(r"story_audiobook_native-[a-f0-9]+\.exe", test.name)
        recorder = folder / "Noveloud.exe"
        shutil.copyfile(test, recorder)
    source = (NATIVE / "packaging/StoryAudiobook.iss").read_text("utf8")
    # Use the real desktop icon rule, redirected to a disposable directory.
    desktop = folder / "Desktop"
    desktop.mkdir()
    icon = next(
        line for line in source.splitlines() if line.startswith('Name: "{autodesktop}')
    )
    icon = icon.replace("{autodesktop}", str(desktop)).replace("{app}", str(folder))
    assert "{autodesktop}" not in icon and "Tasks: desktopicon" in icon
    handler = source[source.index("[Code]") : source.index("function AppStopped")]
    # Only inspect the private argument. This mock must never prepare the real workspace.
    handler = handler.replace('#include "DataRoot.iss"', "")
    handler = handler.replace(
        "  if CurStep <> ssPostInstall then exit;",
        r"""
  if CurStep <> ssPostInstall then exit;
  if CompareText(ExpandConstant('{param:STORYDATA|}'), ExtractFileDir(ExpandConstant('{param:DIR|}')) + '\Data') <> 0 then
    RaiseException('Unexpected data folder');""",
    )
    handler = handler.replace(r"'{app}\Noveloud.exe'", r"'{tmp}\Noveloud.exe'")
    handler = handler.replace("ExpandConstant('{app}')", f"'{folder}'")
    handler = handler.replace(
        "Params := ModelParameters(ChoiceMask);",
        rf"""
  SaveStringToFile('{folder}\received', ActiveLanguage + '-' + IntToStr(ChoiceMask) + '-' + IntToStr(Ord(WizardIsTaskSelected('desktopicon'))), False);
  Params := ModelParameters(ChoiceMask);""",
    )
    if smoke_binary is not None:
        handler = handler.replace(
            "  Started := Exec(Studio, Params,",
            rf"""  if Params <> '--setup-tts espeak' then exit;
  SaveStringToFile('{folder}\session', GetEnv('STORY_TTS_SESSION'), False);
  Params := '--exact model_install::tests::online_tts_install --ignored --nocapture --test-threads=1';
  Started := Exec(Studio, Params,""",
        ).replace(
            "  ModelsIncomplete := (not Started) or (Code <> 0);",
            rf"""  ModelsIncomplete := (not Started) or (Code <> 0);
  if not ModelsIncomplete then SaveStringToFile('{folder}\passed', 'OK', False);""",
        )
        assert "online_tts_install" in handler
    script = folder / "mock.iss"
    script.write_text(
        rf'''#define PayloadDir "{folder}"
[Setup]
AppName=Story setup fixture {folder.name}
AppVersion=1
CreateAppDir=no
CreateUninstallRegKey=no
Uninstallable=no
UsePreviousAppDir=no
UsePreviousTasks=no
PrivilegesRequired=lowest
SetupArchitecture=x64
ShowLanguageDialog=no
UsePreviousLanguage=no
OutputDir=.
OutputBaseFilename=install
RedirectionGuard=yes
[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "vi"; MessagesFile: "compiler:Default.isl,{NATIVE / "packaging/Vietnamese.isl"}"
[Tasks]
Name: desktopicon; Description: "test"; Flags: unchecked
[Files]
Source: "{recorder}"; DestDir: "{{tmp}}"; Flags: ignoreversion
[Icons]
{icon}
{handler}
''',
        encoding="utf-8-sig",
    )
    assert "{app}" not in handler and "CreateAppDir=no" in script.read_text("utf-8-sig")
    subprocess.run([NATIVE / ".tools/inno/7.1.1/ISCC.exe", "/Q", script], check=True)
    subprocess.run(
        [
            "powershell.exe",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            NATIVE / "packaging/New-Setup.ps1",
            "-Engine",
            folder / "install.exe",
            "-Studio",
            recorder,
            "-Destination",
            folder / "mock.exe",
            "-Fixture",
        ],
        check=True,
    )


def wait_for(predicate, timeout=10):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if result := predicate():
            return result
        time.sleep(0.1)
    raise TimeoutError(predicate)


def visible_windows(pid):
    windows = []

    @ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def collect(hwnd, _):
        owner = wt.DWORD()
        USER.GetWindowThreadProcessId(hwnd, ct.byref(owner))
        if owner.value == pid and USER.IsWindowVisible(hwnd):
            rect = wt.RECT()
            USER.GetClientRect(hwnd, ct.byref(rect))
            if rect.right > 0 and rect.bottom > 0:
                windows.append(hwnd)
        return True

    USER.EnumWindows(collect, 0)
    return windows


def find(pid):
    windows = visible_windows(pid)
    return windows[0] if len(windows) == 1 else None


def check_desktop(folder, enabled):
    links = list((folder / "Desktop").glob("*.lnk"))
    assert len(links) == int(enabled), links
    if enabled:
        subprocess.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-Command",
                r"""
$link = (New-Object -ComObject WScript.Shell).CreateShortcut((Resolve-Path -LiteralPath './Desktop/Noveloud.lnk').Path)
if ($link.TargetPath -ne (Resolve-Path -LiteralPath './Noveloud.exe').Path -or
    $link.WorkingDirectory -ne (Get-Location).Path -or $link.Arguments) { exit 1 }
""",
            ],
            cwd=folder,
            check=True,
        )
        links[0].unlink()
    print("PASS desktop shortcut", enabled, flush=True)


def journey(folder, lang):
    en = lang in ("en", "app-only")
    received = folder / "received"
    args = folder / "params.txt"
    received.unlink(missing_ok=True)
    args.unlink(missing_ok=True)
    for flag in ("fail", "cancel", "paused", "progress", "answered"):
        (folder / flag).unlink(missing_ok=True)
    if lang == "en":
        (folder / "fail").touch()
    elif lang == "vi":
        (folder / "cancel").touch()
    exe = folder / "mock.exe"
    process = subprocess.Popen([exe, "/LANG=vi" if en else "/LANG=en"])
    try:
        window = wait_for(lambda: find(process.pid))
    except TimeoutError:
        process.terminate()
        raise
    rect = wt.RECT()
    USER.GetClientRect(window, ct.byref(rect))
    scale = USER.GetDpiForWindow(window) / 96
    assert abs(rect.right / scale - 856) < 2 and abs(rect.bottom / scale - 600) < 2, (
        rect.right,
        rect.bottom,
        scale,
    )

    def click(x, y):
        point = round(x * scale) + (round(y * scale) << 16)
        for msg, keys in [(0x200, 0), (0x201, 1), (0x202, 0)]:
            assert USER.PostMessageW(window, msg, keys, point)
            time.sleep(0.06)
        time.sleep(0.13)

    try:
        time.sleep(0.6)
        if not en:
            click(470, 300)
            click(452, 421 if lang == "vi" else 489)
        click(740, 560)
        if lang == "vi":
            click(370, 386)
        click(740, 560)
        if lang == "app-only":
            click(740, 560)  # Continue with an empty selection.
            click(740, 560)  # Install the recorder only.
            wait_for(lambda: received.exists() and received.stat().st_size)
            assert received.read_text() == "en-0-1"
            check_desktop(folder, True)
            time.sleep(1)
            click(740, 560)
            assert process.wait(timeout=10) == 0 and not args.exists()
            print("PASS interactive app-only, no TTS worker", flush=True)
            return
        click(366, 166)
        click(366, 286 if en else 346)
        # Opening the guide must not affect the model mask received by Inno.
        click(564, 286)
        time.sleep(0.4)
        guide = ImageGrab.grab(window=window).convert("RGB")
        colors = guide.getcolors(guide.width * guide.height) or []
        dark = sum(count for count, rgb in colors if rgb == (39, 33, 70))
        assert dark > 45000 * scale**2
        guide.save(folder / f"guide-{lang}.png")
        for msg in (0x100, 0x101):
            assert USER.PostMessageW(window, msg, 0x1B, 0x00010001)
            time.sleep(0.08)
        click(740, 560)
        time.sleep(0.6)
        if lang == "ja":
            # Paths may wrap differently on the test machine.
            frame = ImageGrab.grab(window=window).convert("RGB")
            ys = [
                y
                for y in range(182, 355)
                if any(
                    r < 125 and g < 105 and b > 210
                    for r, g, b in [
                        frame.getpixel((round(364 * scale), round(y * scale)))
                    ]
                )
            ]
            assert ys, "Desktop option not visible on review"
            click(370, ys[len(ys) // 2])
        click(740, 560)
        wait_for(lambda: args.exists() and args.stat().st_size)
        expected = {"vi": "vi-9-0", "en": "en-5-1", "ja": "en-9-0"}
        assert received.read_text() == expected[lang], received.read_text()
        models = "vieneu,omnivoice" if en else "vieneu,espeak"
        assert args.read_text() == f"--setup-tts {models}", args.read_text()
        wait_for(lambda: (folder / "progress").exists())
        worker = int((folder / "progress").read_text())
        time.sleep(0.65)
        assert find(process.pid) == window and not visible_windows(worker)
        ImageGrab.grab(window=window).save(folder / f"progress-{lang}.png")
        if lang == "vi":
            click(399, 560)
        if en or lang == "vi":
            wait_for(lambda: (folder / "paused").exists())
            time.sleep(0.5)
            assert find(process.pid) == window and not visible_windows(worker)
            ImageGrab.grab(window=window).save(folder / f"retry-{lang}.png")
            click(410 if en else 726, 560)
            wait_for(lambda: (folder / "answered").exists())
        time.sleep(3)
        assert find(process.pid) == window
        ImageGrab.grab(window=window).save(
            folder / ("incomplete.png" if en else f"done-{lang}.png")
        )
        click(740, 560)
        assert process.wait(timeout=6) == 0
        check_desktop(folder, en)
        print("PASS", received.read_text(), args.read_text(), flush=True)
    finally:
        if process.poll() is None:
            USER.PostMessageW(window, 0x10, 0, 0)


def smoke_espeak(folder):
    """Run the guarded Rust worker in a fresh tempdir through the real wizard."""
    import json
    import os

    process = subprocess.Popen(
        [folder / "mock.exe"], env={**os.environ, "NATIVE_TTS_SMOKE": "espeak"}
    )
    window = wait_for(lambda: find(process.pid))
    scale = USER.GetDpiForWindow(window) / 96

    def click(x, y):
        assert find(process.pid) == window
        point = round(x * scale) + (round(y * scale) << 16)
        for msg, keys in [(0x200, 0), (0x201, 1), (0x202, 0)]:
            assert USER.PostMessageW(window, msg, keys, point)
            time.sleep(0.06)
        time.sleep(0.32)

    try:
        time.sleep(0.6)
        for x, y in [
            (470, 300),
            (452, 421),
            (740, 560),
            (740, 560),
            (366, 346),
            (740, 560),
            (740, 560),
        ]:
            click(x, y)
        session = folder / "session"
        wait_for(lambda: session.exists() and session.stat().st_size, timeout=45)
        assert (folder / "received").read_text() == "vi-8-1"
        check_desktop(folder, True)
        events = Path(session.read_text(encoding="utf-8-sig")) / "tts.events"
        wait_for(events.is_file, timeout=15)
        seen = set()
        started = time.monotonic()
        while not (folder / "passed").exists():
            assert time.monotonic() - started < 600 and find(process.pid) == window
            for line in events.read_bytes().split(b"\n")[:-1]:
                event = json.loads(line)
                if "Paused" in event:
                    time.sleep(0.5)
                    ImageGrab.grab(window=window).save(folder / "failure.png")
                    click(410, 560)
                    raise AssertionError(event)
                index, phase = event["Model"]
                assert index == 3
                key = phase if isinstance(phase, str) else "Download"
                if key not in seen:
                    seen.add(key)
                    print("Stage", key, flush=True)
                    time.sleep(0.22)
                    ImageGrab.grab(window=window).save(folder / f"espeak-{key}.png")
            time.sleep(0.1)
        assert {"Python", "Packages", "Download", "Worker", "Ready"} <= seen, seen
        time.sleep(2)
        ImageGrab.grab(window=window).save(folder / "espeak-finish.png")
        click(740, 560)
        assert process.wait(timeout=8) == 0
        print("PASS real eSpeak, same Setup window, isolated storage", flush=True)
    finally:
        if process.poll() is None:
            USER.PostMessageW(window, 0x10, 0, 0)
            try:
                process.wait(timeout=6)
            except subprocess.TimeoutExpired:
                process.terminate()


def check_custom_root(folder):
    """Exercise the public /DIR switch against only the unregistered recorder."""
    with tempfile.TemporaryDirectory(dir=folder) as scratch:
        root = Path(scratch) / "Sách và model 日本"
        received = folder / "received"

        def check(success, *extra):
            received.unlink(missing_ok=True)
            result = subprocess.run(
                [
                    folder / "mock.exe",
                    "/VERYSILENT",
                    "/NORESTART",
                    "/LANG=en",
                    f"/DIR={root}",
                    *extra,
                ],
                check=False,
                timeout=20,
            )
            assert (result.returncode == 0) == success and received.is_file() == success
            if success:
                assert received.read_text() == "en-0-0"

        check(True)
        assert not root.exists()
        check(False, f"/STORYDATA={folder}")
        check(False, f"/dir={folder}")
        data = root / "Data"
        data.mkdir(parents=True)
        book = data / "book.txt"
        book.write_bytes(b"keep")
        check(False)
        (data / ".storyaudiobook-data-v1").write_bytes(b"StoryAudiobook Native data v1")
        check(True)
        outside = Path(scratch) / "outside"
        outside.mkdir()
        link = root / "App"
        subprocess.run(
            ["cmd.exe", "/d", "/c", "mklink", "/j", link, outside],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        try:
            check(False)
            assert not list(outside.iterdir())
        finally:
            link.rmdir()
        assert book.read_bytes() == b"keep"
    print("PASS custom root, saved data, duplicate switches and junction", flush=True)


def main():
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--espeak-test-binary",
        type=Path,
        help="Opt in to live eSpeak provisioning with a trusted local Cargo test binary",
    )
    args = parser.parse_args()
    folder = Path(tempfile.mkdtemp(prefix="setup-check-", dir=NATIVE / "target"))
    print(folder, flush=True)
    build(folder, smoke_binary=args.espeak_test_binary)
    if args.espeak_test_binary is not None:
        smoke_espeak(folder)
        return
    subprocess.run(
        [folder / "mock.exe", "/VERYSILENT", "/NORESTART", "/LANG=en"],
        check=True,
        timeout=20,
    )
    assert (folder / "received").read_text() == "en-0-0"
    assert not (folder / "params.txt").exists()
    check_desktop(folder, False)
    print("PASS silent", flush=True)
    check_custom_root(folder)
    for lang in ("app-only", "vi", "en", "ja"):
        journey(folder, lang)


if __name__ == "__main__":
    main()
