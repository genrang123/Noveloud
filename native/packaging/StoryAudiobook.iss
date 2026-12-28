; Build through Build-Packages.ps1, which verifies and stages the allowlisted payload.
#ifndef PayloadDir
  #error PayloadDir is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef PackageVersion
  #error PackageVersion is required
#endif

#ifndef RemovalWizard
  #error RemovalWizard is required
#endif
#define RemovalArgs "/VERYSILENT /NORESTART /SUPPRESSMSGBOXES /STORYUI"

[Setup]
AppId={{E064FE16-92EF-4B61-AB0B-4BC083FF32AB}
AppName=Noveloud
AppVersion={#AppVersion}
AppVerName=Noveloud {#AppVersion} (internal preview)
VersionInfoVersion={#PackageVersion}
AppPublisher=Noveloud
DefaultDirName={localappdata}\Programs\Noveloud\App
DefaultGroupName=Noveloud
PrivilegesRequired=lowest
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=install
Compression=lzma2
SolidCompression=yes
WizardStyle=modern windows11 light
SetupIconFile=art\studio.ico
DisableWelcomePage=yes
DisableProgramGroupPage=yes
DisableDirPage=no
AllowNetworkDrive=no
AllowUNCPath=no
UsePreviousAppDir=yes
UsePreviousGroup=no
ShowLanguageDialog=no
UsePreviousLanguage=no
LanguageDetectionMethod=uilanguage
RedirectionGuard=yes
UninstallDisplayIcon={app}\Maintenance\wizard.exe
UninstallFilesDir={code:LogDirectory}
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "vi"; MessagesFile: "compiler:Default.isl,Vietnamese.isl"

[Messages]
en.SetupWindowTitle=%1 Setup

[CustomMessages]
vi.DesktopIcon=Tạo lối tắt trên màn hình nền
en.DesktopIcon=Create a desktop shortcut

[Tasks]
Name: desktopicon; Description: "{cm:DesktopIcon}"; Flags: unchecked

[Files]
Source: "{#RemovalWizard}"; DestDir: "{app}\Maintenance"; DestName: "wizard.exe"; Flags: ignoreversion
Source: "{#PayloadDir}\reader-mcp.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\Noveloud.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\ffmpeg\ffmpeg.exe"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion
Source: "{#PayloadDir}\ffmpeg\ffprobe.exe"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion
Source: "{#PayloadDir}\INTERNAL-PREVIEW.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\LICENSE-REVIEW.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\package-manifest.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{code:ShortcutFolder}\Uninstall"; Filename: "{uninstallexe}"; Parameters: "{#RemovalArgs}"; WorkingDir: "{sys}"; Comment: "Uninstall Noveloud"
Name: "{group}\Uninstall Noveloud"; Filename: "{uninstallexe}"; Parameters: "{#RemovalArgs}"; WorkingDir: "{sys}"
Name: "{group}\Noveloud - TTS Models"; Filename: "{app}\Noveloud.exe"; Parameters: "--tts-models"; WorkingDir: "{app}"
Name: "{group}\Noveloud"; Filename: "{app}\Noveloud.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Noveloud"; Filename: "{app}\Noveloud.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\StoryAudiobook\NativePreview"; ValueType: string; ValueName: "InstallRoot"; ValueData: "{code:SelectedRoot}"; Check: StoreData
Root: HKCU; Subkey: "Software\StoryAudiobook\NativePreview"; ValueType: string; ValueName: "DataRoot"; ValueData: "{code:SelectedData}"; Check: StoreData
Root: HKCU; Subkey: "Software\StoryAudiobook\NativePreview"; ValueType: string; ValueName: "DataRootDigest"; ValueData: "{code:DataDigest}"; Check: StoreData
Root: HKCU; Subkey: "Software\StoryAudiobook\NativePreview"; ValueType: string; ValueName: "SetupLanguage"; ValueData: "{code:SelectedLanguage}"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKCU; Subkey: "Software\StoryAudiobook\NativePreview"; ValueType: string; ValueName: "PackageVersion"; ValueData: "{#PackageVersion}"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Code]
var
  Vietnamese, ModelsIncomplete: Boolean;
  ChoiceMask: Integer;
  SetupLocale: String;

function LocalText(Vi, En: String): String;
begin
  if Vietnamese then Result := Vi else Result := En;
end;

function SelectedModels(Mask: Integer): String;
var Names: TArrayOfString; I: Integer;
begin
  Result := '';
  if (Mask < 1) or (Mask > 31) then exit;
  Names := ['vieneu', 'kokoro', 'omnivoice', 'espeak', 'supertonic'];
  for I := 0 to 4 do
    if (Mask and (1 shl I)) <> 0 then begin
      if Result <> '' then Result := Result + ',';
      Result := Result + Names[I];
    end;
end;

function ModelParameters(Mask: Integer): String;
var Models: String;
begin
  Result := '';
  Models := SelectedModels(Mask);
  if Models = '' then exit;
  Result := '--setup-tts ' + Models;
end;

{ End of standalone TTS selection fixture }

#include "DataRoot.iss"

function SupportedLocale(Code: String): Boolean;
begin
  Result := (Length(Code) = 2) and
    (Pos(',' + Code + ',', ',en,vi,zh,ja,ko,fr,de,es,it,pt,ru,hi,th,id,') > 0);
end;

function InitializeSetup: Boolean;
begin
  { Only the embedded engine runs here. Slint handles all interactive pages.
    The public launcher rejects external /STORYTTS switches in deployment mode. }
  Vietnamese := ActiveLanguage = 'vi';
  SetupLocale := ExpandConstant('{param:STORYLANG|en}');
  ChoiceMask := StrToIntDef(ExpandConstant('{param:STORYTTS|0}'), -1);
  Result := WizardSilent and (ChoiceMask >= 0) and (ChoiceMask <= 31) and
    SupportedLocale(SetupLocale);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var Params, Studio: String; Code: Integer; Started: Boolean;
begin
  if CurStep <> ssPostInstall then exit;
  Params := ModelParameters(ChoiceMask);
  if Params = '' then exit;
  ModelsIncomplete := True;
  Studio := ExpandConstant('{app}\Noveloud.exe');
  if CompareText(GetSHA256OfFile(Studio), '{#GetSHA256OfFile(PayloadDir + "\Noveloud.exe")}') <> 0 then exit;
  { The verified worker has no UI. Keep Inno's RedirectionGuard for provisioning. }
  Started := Exec(Studio, Params, ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code);
  ModelsIncomplete := (not Started) or (Code <> 0);
end;

function GetCustomSetupExitCode: Integer;
begin
  if ModelsIncomplete then Result := 17 else Result := 0;
end;

function AppStopped: Boolean;
var
  Locator, Services, Processes, Item, RawPath: Variant;
  BundledFfmpeg, BundledFfprobe, ExePath: String;
  I: Integer;
begin
  Result := False;
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Services := Locator.ConnectServer('.', 'root\CIMV2');
    Processes := Services.ExecQuery('SELECT ProcessId FROM Win32_Process WHERE Name = ''story-audiobook-native.exe'' OR Name = ''Noveloud.exe'' OR Name = ''reader-mcp.exe''');
    if Processes.Count <> 0 then exit;
    BundledFfmpeg := AddBackslash(ExpandConstant('{app}')) + 'ffmpeg\ffmpeg.exe';
    BundledFfprobe := AddBackslash(ExpandConstant('{app}')) + 'ffmpeg\ffprobe.exe';
    Processes := Services.ExecQuery('SELECT ExecutablePath FROM Win32_Process WHERE Name = ''ffmpeg.exe'' OR Name = ''ffprobe.exe''');
    for I := 0 to Processes.Count - 1 do begin
      Item := Processes.ItemIndex(I);
      RawPath := Item.ExecutablePath;
      if not VarIsNull(RawPath) and not VarIsEmpty(RawPath) then begin
        ExePath := RawPath;
        if (CompareText(ExePath, BundledFfmpeg) = 0) or (CompareText(ExePath, BundledFfprobe) = 0) then exit;
      end;
    end;
    Result := True;
  except
    Log('Cannot verify that the application is stopped: ' + GetExceptionMessage);
  end;
end;

function UpgradeAllowed: Boolean;
var
  Previous: String;
  OldVersion, NewVersion: Int64;
begin
  Result := True;
  if not RegQueryStringValue(HKCU, 'Software\StoryAudiobook\NativePreview', 'PackageVersion', Previous) then
    exit;
  Result := False;
  if not StrToVersion(Previous, OldVersion) then exit;
  if not StrToVersion('{#PackageVersion}', NewVersion) then exit;
  Result := ComparePackedVersion(NewVersion, OldVersion) >= 0;
  { Allow repair of the same numeric version. }
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not UpgradeAllowed then
    Result := LocalText('Phiên bản đã cài mới hơn hoặc không thể xác minh. Không thể hạ phiên bản.',
      'The installed version is newer or cannot be verified. Downgrade is blocked.')
  else if not AppStopped then
    Result := LocalText('Hãy hoàn tất hoặc hủy tác vụ và đóng Noveloud trước khi cài đặt.',
      'Finish or cancel running tasks and close Noveloud before installing.')
  else if not PrepareData then begin
    if GetEnv('STORY_TTS_SESSION') <> '' then Log('Data folder unavailable');
    Result := LocalText('Không thể dùng thư mục dữ liệu.', 'Data folder unavailable.');
  end;
end;

function RemovalLanguage: String;
begin
  if not RegQueryStringValue(HKCU, 'Software\StoryAudiobook\NativePreview', 'SetupLanguage', Result) then
    Result := ActiveLanguage;
  if not SupportedLocale(Result) then Result := ActiveLanguage;
  if not SupportedLocale(Result) then Result := 'en';
end;

function SelectedLanguage(Param: String): String;
begin
  { App-only interactive installs also select a language. }
  if ExpandConstant('{param:STORYLANG|}') <> '' then Result := SetupLocale
  else Result := RemovalLanguage;
end;

function RegistrationKey: String;
begin
  Result := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{E064FE16-92EF-4B61-AB0B-4BC083FF32AB}_is1';
end;

#include "LegacyBrand.iss"
#include "Uninstall.iss"
