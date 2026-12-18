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
int WINAPI WinMain(HINSTANCE a, HINSTANCE b, char *params, int show) {
    FILE *out = fopen("params.txt", "wb");
    if (!out) return 1;
    fputs(params, out);
    fclose(out);
    return 0;
}""",
        encoding="ascii",
    )
    subprocess.run(["gcc", "-mwindows", "-o", recorder, stub], check=True)
    return recorder


def build(folder):
    # Never register or install an app. Setup is app-only and never downloads TTS models.
    recorder = build_recorder(folder)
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
  SaveStringToFile('{folder}\received', ActiveLanguage + '-' + IntToStr(ChoiceMask) + '-' + IntToStr(Ord(WizardIsTaskSelected('desktopicon'))) + '-' + SetupLocale, False);
  Params := ModelParameters(ChoiceMask);""",
    )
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


def find_checkbox_y(window, scale):
    frame = ImageGrab.grab(window=window).convert("RGB")
    ys = [
        y
        for y in range(340, 470)
        if any(
            r < 125 and g < 105 and b > 200
            for r, g, b in [frame.getpixel((round(347 * scale), round(y * scale)))]
        )
    ]
    assert ys, "Desktop shortcut checkbox not visible on G2"
    return ys[len(ys) // 2]


def find_close_x(window, scale):
    frame = ImageGrab.grab(window=window).convert("RGB")
    xs = [
        x
        for x in range(600, 840)
        if any(
            r < 125 and g < 105 and b > 200
            for r, g, b in [frame.getpixel((round(x * scale), round(562 * scale)))]
        )
    ]
    assert xs, "Primary action button not visible on G4"
    return min(xs) - 42


def journey(folder, lang):
    en = lang == "en"
    received = folder / "received"
    args = folder / "params.txt"
    received.unlink(missing_ok=True)
    args.unlink(missing_ok=True)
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
        time.sleep(0.15)

    try:
        time.sleep(0.6)
        # G1 · Language selection
        if not en:
            click(470, 242)
            click(452, 362 if lang == "vi" else 430)
        click(780, 562)
        time.sleep(0.4)
        # G2 · Install Noveloud (app-only, no model step)
        if not en:
            click(370, find_checkbox_y(window, scale))
        click(780, 562)
        wait_for(lambda: received.exists() and received.stat().st_size)
        expected = {"en": "en-0-1-en", "vi": "vi-0-0-vi", "ja": "en-0-0-ja"}
        assert received.read_text() == expected[lang], received.read_text()
        assert not args.exists(), "App-only setup must never launch the TTS worker"
        check_desktop(folder, en)
        # G4 · Installed -> click Close without launching the stub recorder
        time.sleep(0.8)
        assert find(process.pid) == window
        ImageGrab.grab(window=window).save(folder / f"done-{lang}.png")
        click(find_close_x(window, scale), 562)
        assert process.wait(timeout=8) == 0 and not args.exists()
        print("PASS interactive app-only", received.read_text(), flush=True)
    finally:
        if process.poll() is None:
            USER.PostMessageW(window, 0x10, 0, 0)


def check_custom_root(folder):
    """Exercise public /DIR and quiet switches against only the unregistered recorder."""
    with tempfile.TemporaryDirectory(dir=folder) as scratch:
        root = Path(scratch) / "Sách và model 日本"
        received = folder / "received"

        def check(success, *extra, mode="/VERYSILENT"):
            received.unlink(missing_ok=True)
            cmd = [folder / "mock.exe", mode]
            if mode == "/VERYSILENT":
                cmd.append("/NORESTART")
            cmd.extend(["/LANG=en", f"/DIR={root}", *extra])
            result = subprocess.run(cmd, check=False, timeout=20)
            assert (result.returncode == 0) == success and received.is_file() == success
            if success:
                assert received.read_text() == "en-0-0-en", received.read_text()

        check(True)
        check(True, mode="/QUIET")
        check(True, mode="/Q")
        assert not root.exists()
        check(False, f"/STORYDATA={folder}")
        check(False, "/STORYTTS=4", mode="/QUIET")
        check(False, f"/dir={folder}")
        data = root / "Data"
        data.mkdir(parents=True)
        book = data / "book.txt"
        book.write_bytes(b"keep")
        check(False)
        (data / ".storyaudiobook-data-v1").write_bytes(b"StoryAudiobook Native data v1")
        check(True)
        check(True, mode="/QUIET")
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
    print("PASS custom root, saved data, quiet switches and junction", flush=True)


def main():
    folder = Path(tempfile.mkdtemp(prefix="setup-check-", dir=NATIVE / "target"))
    print(folder, flush=True)
    build(folder)
    for quiet_args, expected in [
        (["/VERYSILENT", "/NORESTART", "/LANG=en"], "en-0-0-en"),
        (["/QUIET", "/LANG=vi"], "vi-0-0-vi"),
        (["/Q", "/LANG=ja"], "en-0-0-ja"),
    ]:
        (folder / "received").unlink(missing_ok=True)
        subprocess.run([folder / "mock.exe", *quiet_args], check=True, timeout=20)
        assert (folder / "received").read_text() == expected
        assert not (folder / "params.txt").exists()
        check_desktop(folder, False)
    print("PASS silent and quiet compatibility", flush=True)
    check_custom_root(folder)
    for lang in ("en", "vi", "ja"):
        journey(folder, lang)


if __name__ == "__main__":
    main()
