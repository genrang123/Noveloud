"""Real Inno removal and Slint wizard on an unregistered Windows fixture."""

import argparse
import hashlib
import json
import subprocess
import tempfile
import time
import winreg
from pathlib import Path

from check_setup import NATIVE, USER, ct, find, visible_windows, wait_for
from PIL import ImageGrab

ARGS = ["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"]


def test_key(folder):
    assert folder.parent == NATIVE / "target" and folder.name.startswith("uninstall-")
    return rf"Software\StoryAudiobookTest-{folder.name}"


def data_path(folder):
    return folder / "Data"


def compile_fixture(folder, wizard):
    main = (NATIVE / "packaging/StoryAudiobook.iss").read_text("utf-8-sig")
    helpers = main[
        main.index("function LocalText") : main.index("function SelectedModels")
    ]
    guard = main[
        main.index("function AppStopped") : main.index("function UpgradeAllowed")
    ]
    shortcut, start = [
        line for line in main.splitlines() if 'Filename: "{uninstallexe}"' in line
    ]
    start = start.replace("{group}", str(folder / "Start"))
    file = next(
        line
        for line in main.splitlines()
        if line.startswith('Source: "{#RemovalWizard}"')
    )
    flags = next(
        line for line in main.splitlines() if line.startswith("#define RemovalArgs")
    )
    code = (NATIVE / "packaging/Uninstall.iss").read_text("utf-8-sig")
    # Monitor only the isolated clone and simulate the matching uninstall entry
    # in memory. Only the data path and digest use a disposable HKCU test key.
    code = (
        code.replace(
            "WizardProcess := OpenWizard",
            rf"""
        SaveStringToFile('{folder}\pid', PIDText, False);
        WizardProcess := OpenWizard""",
        )
        .replace(
            "if SaveStringToFile(ExpandConstant('{tmp}\\result'), Status, False) then",
            rf"""SaveStringToFile('{folder}\outcome', Status, False);
    if SaveStringToFile(ExpandConstant('{{tmp}}\result'), Status, False) then""",
        )
        .replace("RegQueryStringValue(", "MockRead(")
        .replace("RegWriteStringValue(", "MockWrite(")
    )
    locale = (
        main[
            main.index("function SupportedLocale") : main.index(
                "function InitializeSetup"
            )
        ]
        + main[
            main.index("function RemovalLanguage") : main.index(
                "function RegistrationKey"
            )
        ]
    )
    locale = locale.replace("RegQueryStringValue(", "ReadLocale(")
    root_script = (NATIVE / "packaging/DataRoot.iss").read_text("utf-8-sig")
    root_script = root_script.replace("{localappdata}", str(folder / "isolated"))
    branding = (NATIVE / "packaging/LegacyBrand.iss").read_text("utf-8-sig")
    branding = (
        branding.replace("{userprograms}", str(folder / "Programs"))
        .replace("{userdesktop}", str(folder / "Desktop"))
        .replace("RegQueryStringValue(", "MockRead(")
        .replace(
            "246342a2a0df71374fd8f044e0a2d252ff7c3a6cde3ac0ceb1c7c892b913afd4",
            hashlib.sha256(b"fixture").hexdigest(),
        )
    )
    assert "{userdesktop}" not in branding and "{userprograms}" not in branding
    data_registry = "\n".join(
        line
        for line in main.splitlines()
        if 'ValueName: "DataRoot' in line or 'ValueName: "InstallRoot"' in line
    )
    assert data_registry.count("Root: HKCU;") == 3
    script = rf"""#define RemovalWizard "{wizard}"
{flags}
[Setup]
AppName=Uninstall fixture {folder.name}
AppVersion=1
DefaultDirName={folder}\app
OutputDir=.
OutputBaseFilename=scope-test
SetupArchitecture=x64
WizardStyle=modern windows11 light
PrivilegesRequired=lowest
UsePreviousAppDir=no
CreateUninstallRegKey=no
DisableProgramGroupPage=yes
UninstallFilesDir={{code:LogDirectory}}
[Files]
Source: "fixture.txt"; DestDir: "{{app}}"
{file}
[Icons]
{shortcut}
{start}
[Registry]
{data_registry}
[Code]
var Vietnamese: Boolean; ChoiceMask:Integer; SetupLocale:String;
{helpers}
{guard}
{root_script}
function PrepareToInstall(var NeedsRestart:Boolean):String;
begin
  Result:='';
  if not PrepareData then Result:='Data folder unavailable';
end;
function ReadLocale(Root: Integer; Key, Name: String; var Value: String):Boolean;
var Data:AnsiString;
begin Result:=LoadStringFromFile('{folder}\language',Data); Value:=Data;end;
{locale}
function InitializeSetup:Boolean;
begin
  SetupLocale:=ExpandConstant('{{param:STORYLANG|}}');
  if SetupLocale='' then ChoiceMask:=0 else ChoiceMask:=1;
  Result:=(ChoiceMask=0) or SupportedLocale(SetupLocale);
end;
procedure CurStepChanged(Step:TSetupStep);
begin if Step=ssPostInstall then SaveStringToFile('{folder}\language',SelectedLanguage(''),False);end;
function RegistrationKey: String;
begin Result := 'test'; end;
function MockRead(Root: Integer; Key, Name: String; var Value: String): Boolean;
begin
  if Name = 'Inno Setup: App Path' then begin Value := ExpandConstant('{{app}}'); Result := True; end
  else begin Value := ExpandConstant('"{{uninstallexe}}"'); Result := Name = 'UninstallString'; end;
end;
{branding}
function MockWrite(Root: Integer; Key, Name, Value: String): Boolean;
begin Result := SaveStringToFile('{folder}\settings', Value, False); end;
{code}
"""
    script = script.replace(r"Software\StoryAudiobook\NativePreview", test_key(folder))
    assert not any(
        word in script.lower()
        for word in (
            "localappdata",
            r"software\storyaudiobook\nativepreview",
            "regwritestringvalue",
            "{group}",
        )
    )
    (folder / "fixture.txt").write_bytes(b"fixture")
    src = folder / "scope.iss"
    src.write_text(script, encoding="utf-8-sig")
    compiler = NATIVE / ".tools/inno/7.1.1/ISCC.exe"
    subprocess.run([compiler, "/Q", src], check=True)
    # A previous installation with a root-level uninstall journal and one file
    # known only to that journal. Upgrading must still remove it.
    old = script.split("UninstallFilesDir=")[0].replace(
        "OutputBaseFilename=scope-test", "OutputBaseFilename=legacy"
    )
    old += '[Files]\nSource: "fixture.txt"; DestDir: "{app}"; DestName: "old.txt"\n'
    old += rf'''Source: "fixture.txt"; DestDir: "{{app}}"; DestName: "story-audiobook-native.exe"
[Icons]
Name: "{folder}\Desktop\StoryAudiobook Native Preview"; Filename: "{{app}}\story-audiobook-native.exe"
Name: "{folder}\Programs\StoryAudiobook Native Preview\StoryAudiobook - TTS Models"; Filename: "{{app}}\story-audiobook-native.exe"; Parameters: "--tts-models"
Name: "{folder}\Programs\StoryAudiobook Native Preview\StoryAudiobook Native Preview"; Filename: "{{app}}\old.txt"
'''
    src.with_name("old.iss").write_text(old, encoding="utf-8-sig")
    subprocess.run([compiler, "/Q", src.with_name("old.iss")], check=True)


def click(window, x, y):
    scale = USER.GetDpiForWindow(window) / 96
    point = round(x * scale) + (round(y * scale) << 16)
    for msg, keys in [(0x200, 0), (0x201, 1), (0x202, 0)]:
        assert USER.PostMessageW(window, msg, keys, point)
        time.sleep(0.045)
    time.sleep(0.18)


def open_wizard(folder, mode):
    (folder / "pid").unlink(missing_ok=True)
    (folder / "outcome").unlink(missing_ok=True)
    app = folder / "app"
    exe = next(app.rglob("unins???.exe"))
    cmd = (folder / "settings").read_text()
    assert cmd == f'"{exe}" ' + " ".join([*ARGS, "/STORYUI"]), cmd
    if mode == "silent":
        return subprocess.Popen([exe, *ARGS]), None
    if mode == "direct":
        process = subprocess.Popen([exe])
    else:
        process = subprocess.Popen(cmd)
    marker = folder / "pid"
    wait_for(lambda: marker.is_file() and marker.stat().st_size, timeout=25)
    window = wait_for(lambda: find(int(marker.read_text())))
    time.sleep(0.6)
    title = ct.create_unicode_buffer(150)
    USER.GetWindowTextW(window, title, 150)
    lang = (folder / "language").read_text()
    catalog = json.loads((NATIVE / "ui/removal-locales.json").read_text("utf8"))
    assert (
        title.value == "Noveloud · " + catalog.get(lang, catalog["en"])["uninstall"]
    ), title.value
    return process, window


def exercise(folder, case):
    app = folder / "app"
    data = data_path(folder)
    if case == "legacy":
        data = folder / "Sách và model 日本"
        data.mkdir()
        (data / ".storyaudiobook-data-v1").write_bytes(b"StoryAudiobook Native data v1")
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, test_key(folder)) as key:
            winreg.SetValueEx(key, "DataRoot", 0, winreg.REG_SZ, str(data))
            winreg.SetValueEx(key, "InstallRoot", 0, winreg.REG_SZ, "")
    tts = data / "TTS/v1"
    keep = [
        "voices/me.wav",
        "omnivoice-voices/preset",
        "models/Other/data",
        "other.bin",
        ".locks/install-setup.lock",
    ]
    managed = [
        "models/" + name + "/data"
        for name in (
            "OmniVoice",
            "eSpeakNG",
            "Supertonic3",
            "Kokoro",
            "models--pnnbao-ump--VieNeu-TTS-v3-Turbo",
            "models--OpenMOSS-Team--MOSS-Audio-Tokenizer-Nano-ONNX",
        )
    ]
    managed += [
        f"env-{engine}/Scripts/python.exe"
        for engine in ("espeak", "kokoro", "omnivoice", "vieneu", "supertonic")
    ]
    managed += [
        "python/patch/python.exe",
        "uv-0.13.15.exe",
        "cache/a",
        ".dl-cache/b",
        ".stg/c",
    ]
    if case == "partial":
        managed = managed[-5:]
    if case == "missing":
        keep, managed = [], []
    for name in keep + managed:
        file = tts / name
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_bytes(b"keep")
    external = data / "Books"
    external.mkdir(exist_ok=True)
    (external / "data").write_bytes(b"book")
    if case in ("junction", "remove"):
        alias = tts / ("models/Kokoro" if case == "junction" else "python/minor")
        if alias.exists():
            alias.rename(tts / "original")
        subprocess.run(
            ["cmd.exe", "/d", "/c", "mklink", "/j", alias, external],
            check=True,
            stdout=subprocess.DEVNULL,
        )
    lang = {
        "remove": "vi",
        "cancel": "vi",
        "keep": "ja",
        "partial": "ko",
        "legacy": "fr",
        "direct": "zh",
        "busy": "de",
        "junction": "es",
    }.get(case, "en")
    if case == "legacy":
        subprocess.run([folder / "legacy.exe", *ARGS], check=True, timeout=20)
        old_desktop = folder / "Desktop/StoryAudiobook Native Preview.lnk"
        old_group = folder / "Programs/StoryAudiobook Native Preview"
        old_models = old_group / "StoryAudiobook - TTS Models.lnk"
        assert old_desktop.exists() and old_models.exists()
        assert (app / "story-audiobook-native.exe").is_file()
    subprocess.run(
        [folder / "scope-test.exe", *ARGS, "/STORYLANG=" + lang, f"/STORYDATA={data}"],
        check=True,
        timeout=20,
    )
    if case == "legacy":
        subprocess.run(
            [folder / "scope-test.exe", *ARGS, f"/STORYDATA={data}"],
            check=True,
            timeout=20,
        )
        assert (app / "old.txt").is_file()
        assert not (app / "story-audiobook-native.exe").exists()
        assert not old_desktop.exists() and not old_models.exists()
        assert (old_group / "StoryAudiobook Native Preview.lnk").exists()
    assert (folder / "language").read_text() == lang
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, test_key(folder)) as key:
        assert winreg.QueryValueEx(key, "DataRoot")[0] == str(data)
    if case == "bad-marker":
        (data / ".storyaudiobook-data-v1").write_bytes(b"changed")
    if case == "bad-digest":
        with winreg.OpenKey(
            winreg.HKEY_CURRENT_USER, test_key(folder), 0, winreg.KEY_SET_VALUE
        ) as key:
            winreg.SetValueEx(key, "DataRootDigest", 0, winreg.REG_SZ, "damaged")
    home = app if case == "legacy" else folder
    shortcut = home / "Uninstall.lnk"
    start = folder / "Start/Uninstall Noveloud.lnk"
    assert shortcut.is_file() and start.is_file()
    visible = [
        f.name for f in home.glob("unins*.lnk") if not f.stat().st_file_attributes & 2
    ]
    assert visible == ["Uninstall.lnk"], visible
    assert not any(
        f
        for f in app.glob("unins*")
        if f != shortcut and not f.stat().st_file_attributes & 2
    )
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, test_key(folder)) as key:
        assert winreg.QueryValueEx(key, "InstallRoot")[0] == (
            "" if case == "legacy" else str(folder)
        )
    engines = list(app.rglob("unins???.exe"))
    assert len(engines) == 1 and engines[0].parent == (
        app if case == "legacy" else app / "Maintenance"
    ), engines
    if case in ("legacy", "keep"):
        subprocess.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-Command",
                r"""
$target=(Get-Content -LiteralPath ./settings -Raw).Trim()
$local = if (Test-Path ./Uninstall.lnk) { './Uninstall.lnk' } else { './app/Uninstall.lnk' }
foreach($link in @($local,'./Start/Uninstall Noveloud.lnk')) {
  $s=(New-Object -ComObject WScript.Shell).CreateShortcut((Resolve-Path -LiteralPath $link).Path)
  if (('"' + $s.TargetPath + '" ' + $s.Arguments) -ne $target) { exit 1 }
}""",
            ],
            cwd=folder,
            check=True,
        )
    locked = (tts / keep[-1]).open("rb") if case == "busy" else None
    process, w = open_wizard(folder, case)
    complete = case in (
        "legacy",
        "silent",
        "keep",
        "remove",
        "partial",
        "missing",
        "direct",
        "bad-marker",
        "bad-digest",
    )
    if w:
        pid = int((folder / "pid").read_text())

        def snap(label):
            time.sleep(0.25)
            ImageGrab.grab(window=w).save(folder / (case + label + ".png"))

        try:
            snap("-only")
            # Long translations wrap the explanation above both radio options.
            frame = ImageGrab.grab(window=w).convert("RGB")
            scale = USER.GetDpiForWindow(w) / 96
            marked = [
                y for y in range(185, 300)
                if any(
                    r < 130 and g < 110 and b > 200
                    for r, g, b in [frame.getpixel((round(29 * scale), round(y * scale)))]
                )
            ]
            assert marked, "The app-only option should be selected by default"
            only = (min(marked) + max(marked)) // 2
            both, consent = only + 50, only + 105
            if case in ("missing", "bad-marker", "bad-digest"):
                click(w, 115, both)
            if case not in (
                "legacy",
                "keep",
                "direct",
                "missing",
                "bad-marker",
                "bad-digest",
            ):
                click(w, 115, both)
                click(w, 500, 456)
                click(w, 100, consent)
                click(w, 105, only)
                click(w, 115, both)
                click(w, 500, 456)
                click(w, 100, consent)
                snap("")
            if case == "cancel":
                click(w, 376, 456)
            else:
                click(w, 500, 456)
                time.sleep(0.5)
                snap("-review")
                if case == "decline":
                    click(w, 390, 456)  # Back to the choice screen, clearing consent.
                    click(w, 390, 456)  # Cancel the wizard.
                else:
                    click(w, 500, 456)
                    outcome = folder / "outcome"
                    wait_for(lambda: outcome.is_file() and outcome.stat().st_size)
                    snap("-finish")
                    assert outcome.read_text() == ("done" if complete else "busy"), (
                        outcome.read_text()
                    )
                    assert find(pid) == w
                    click(w, 500, 456)
            wait_for(lambda: w not in visible_windows(pid))
        finally:
            if w in visible_windows(pid):
                USER.PostMessageW(w, 0x10, 0, 0)
    if case == "direct":
        process.wait(timeout=12)
        wait_for(lambda: not engines[0].exists())
    else:
        assert (process.wait(timeout=12) == 0) == complete, case
    assert start.is_file() != complete
    if case == "legacy":
        assert not (app / "old.txt").exists()
    if locked:
        locked.close()
    assert shortcut.exists() != complete and (app / "fixture.txt").exists() != complete
    if case == "junction":
        alias.rmdir()
        (tts / "original").rename(alias)
    assert (external / "data").read_bytes() == b"book"
    if case == "bad-marker":
        (data / ".storyaudiobook-data-v1").write_bytes(b"StoryAudiobook Native data v1")
    for name in keep:
        assert (tts / name).read_bytes() == b"keep", name
    for name in managed:
        if case in ("remove", "partial"):
            assert not (tts / name).exists(), name
        else:
            assert (tts / name).read_bytes() == b"keep", name
    if not complete:
        subprocess.run([engines[0], *ARGS], check=True, timeout=15)
    # Inno's temporary clone can finish unlinking its original after the stub exits.
    wait_for(lambda: not app.exists() and not start.exists())
    print("PASS", case, lang, flush=True)


def language_repairs(folder):
    # Reinstall in place, change Setup language, then open the same uninstaller.
    app = folder / "app"
    for code in ("it", "pt", "ru", "hi", "th", "id"):
        subprocess.run(
            [
                folder / "scope-test.exe",
                *ARGS,
                "/STORYLANG=" + code,
                f"/STORYDATA={data_path(folder)}",
            ],
            check=True,
            timeout=20,
        )
        assert (folder / "language").read_text() == code
        process, window = open_wizard(folder, "settings")
        ImageGrab.grab(window=window).save(folder / (code + "-only.png"))
        USER.PostMessageW(window, 0x10, 0, 0)
        assert process.wait(timeout=10) != 0 and (app / "fixture.txt").is_file()
        print("PASS repair", code, flush=True)
    # Invalid stored values cannot inject switches, including a removal scope.
    (folder / "language").write_text("vi /STORYUI")
    process, window = open_wizard(folder, "settings")
    USER.PostMessageW(window, 0x10, 0, 0)
    assert process.wait(timeout=10) != 0
    # A corrupted helper must fail closed before any removal.
    (app / "Maintenance/wizard.exe").write_bytes(b"fixture")
    assert subprocess.run((folder / "settings").read_text(), check=False, timeout=12).returncode != 0
    assert (app / "fixture.txt").is_file()
    subprocess.run([next(app.rglob("unins???.exe")), *ARGS], check=True, timeout=15)
    wait_for(lambda: not app.exists())
    print("PASS invalid locale and corrupted wizard", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--wizard", type=Path)
    args = parser.parse_args()
    folder = Path(tempfile.mkdtemp(prefix="uninstall-", dir=NATIVE / "target"))
    print(folder, flush=True)
    if args.wizard:
        wizard = args.wizard.resolve(strict=True)
        assert wizard.is_relative_to(NATIVE / "target") and wizard.name == "wizard.exe"
    else:
        wizard = folder / "wizard.exe"
        subprocess.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                NATIVE / "packaging/New-RemovalWizard.ps1",
                "-Destination",
                wizard,
            ],
            check=True,
        )
    compile_fixture(folder, wizard)
    try:
        verify_locations(folder)
    finally:
        try:
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, test_key(folder))
        except FileNotFoundError:
            pass


def verify_locations(folder):
    data = data_path(folder)
    foreign = folder / "existing"
    foreign.mkdir()
    (foreign / "my.txt").write_bytes(b"unrelated")
    for bad in [folder / "app", folder / "app/subdir", folder, foreign]:
        assert (
            subprocess.run(
                [
                    folder / "scope-test.exe",
                    *ARGS,
                    "/STORYLANG=en",
                    f"/STORYDATA={bad}",
                ],
                check=False,
                timeout=20,
            ).returncode
            != 0
        )
    subprocess.run(
        [folder / "scope-test.exe", *ARGS, "/STORYLANG=en", f"/STORYDATA={data}"],
        check=True,
        timeout=20,
    )
    assert (
        data / ".storyaudiobook-data-v1"
    ).read_bytes() == b"StoryAudiobook Native data v1"
    assert list(foreign.iterdir()) == [foreign / "my.txt"]
    subprocess.run(
        [next((folder / "app").rglob("unins???.exe")), *ARGS], check=True, timeout=20
    )
    wait_for(lambda: not (folder / "app").exists())
    with tempfile.TemporaryDirectory(prefix="native-storage-") as other:
        for root in [Path(other) / "Sách thử 日本", folder]:
            app = root / "App"
            new = root / "Data"
            args = [
                folder / "scope-test.exe",
                *ARGS,
                f"/DIR={app}",
                f"/STORYDATA={new}",
            ]
            for launch in [args, [*args, "/STORYLANG=vi"], args]:
                subprocess.run(launch, check=True, timeout=20)
                assert (app / "fixture.txt").is_file()
                assert (root / "Uninstall.lnk").is_file()
                assert not (app / "Uninstall.lnk").exists()
                assert (new / ".storyaudiobook-data-v1").is_file()
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, test_key(folder)) as key:
                    assert winreg.QueryValueEx(key, "InstallRoot")[0] == str(root)
                    assert winreg.QueryValueEx(key, "DataRoot")[0] == str(new)
                (new / "settings.fixture").write_bytes(b"keep")
            subprocess.run(
                [next(app.rglob("unins???.exe")), *ARGS], check=True, timeout=20
            )
            wait_for(lambda app=app: not app.exists())
            assert not (root / "Uninstall.lnk").exists()
            assert (new / "settings.fixture").read_bytes() == b"keep"
            print(
                "PASS unified root, silent install, repair and removal",
                root.drive,
                flush=True,
            )
    for case in (
        "missing",
        "legacy",
        "partial",
        "cancel",
        "decline",
        "busy",
        "junction",
        "keep",
        "silent",
        "remove",
        "direct",
        "bad-marker",
        "bad-digest",
    ):
        exercise(folder, case)
    language_repairs(folder)


if __name__ == "__main__":
    main()
