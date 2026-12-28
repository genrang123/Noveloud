{ Shared by the installed Inno uninstaller and the isolated packaging fixture.
  Pin the validated managed subtree before Inno removes registration. }
var
  RemoveModels: Boolean;
  SetupLease: TFileStream;
  WizardProcess: THandle;
  RemovalResult: String;

function CheckOrRemoveRuntime(DeleteNow: Boolean): Boolean;
var Root, Target: String; Names: TArrayOfString; I, Kind: Integer;
begin
  Result := False;
  Root := ManagedRoot;
  if Root = '' then exit;
  if PinnedData <> '' then begin
    if not SafeParents(PinnedData) then exit;
    if not DataMarker(PinnedData) then exit;
  end;
  if (SetupLease = nil) or not SafeParents(Root + '\models') then exit;
  { Do not delete the v1 root, the voices tree, arbitrary model directories,
    other versions, or other applications and their Python installations. }
  Names := ['models\OmniVoice', 'models\Kokoro', 'models\eSpeakNG',
            'models\Supertonic3', 'models\models--pnnbao-ump--VieNeu-TTS-v3-Turbo',
            'models\models--OpenMOSS-Team--MOSS-Audio-Tokenizer-Nano-ONNX',
            'env-omnivoice', 'env-omnivoice-cuda', 'env-kokoro', 'env-espeak', 'env-supertonic', 'env-vieneu',
            'cache', '.dl-cache', '.stg', 'python'];
  for I := 0 to GetArrayLength(Names) - 1 do begin
    Target := Root + '\' + Names[I];
    Kind := PathKind(Target);
    if Kind = 2 then begin
      { Inno DelTree unlinks nested junctions (including uv's Python alias)
        without recursing into their targets. Reject redirected roots above. }
      if DeleteNow then begin
        if not SafeParents(Target) then exit;
        if not DelTree(Target, True, True, True) then exit;
        if PathKind(Target) <> 0 then exit;
      end;
    end else if Kind <> 0 then exit;
  end;
  Target := Root + '\uv-0.13.15.exe';
  Kind := PathKind(Target);
  if Kind = 1 then begin
    if DeleteNow then begin
      if not SafeParents(Root) then exit;
      if not DeleteFile(Target) then exit;
    end;
  end else if Kind <> 0 then exit;
  if DeleteNow then begin
    if not SafeParents(Root + '\models') then exit;
    RemoveDir(Root + '\models'); { Only if empty. }
  end;
  Result := True;
end;

function ReserveRuntime: Boolean;
var LockPath: String;
begin
  Result := False;
  if ManagedRoot = '' then exit;
  if not SafeParents(ManagedRoot + '\.locks') then exit;
  LockPath := ManagedRoot + '\.locks\install-setup.lock';
  if PathKind(LockPath) <> 1 then exit;
  try
    { A Rust InstallLock holds a read/write handle for the entire install. }
    SetupLease := TFileStream.Create(LockPath, fmOpenReadWrite or fmShareExclusive);
    Result := CheckOrRemoveRuntime(False);
  except
    Result := False;
  end;
end;

{ Keep the original journal on upgrades. Inno can append only in the same
  directory. Hide only the exact files selected by Inno, never a wildcard. }
function LogDirectory(Param: String): String;
var Find: TFindRec;
begin
  Result := ExpandConstant('{app}');
  if FindFirst(Result + '\unins???.dat', Find) then begin
    FindClose(Find);
    exit;
  end;
  Result := Result + '\Maintenance';
end;

function SetAttributes(Path: String; Attr: LongWord): Boolean;
  external 'SetFileAttributesW@kernel32.dll stdcall';

procedure HideLegacyFile(Path: String);
begin
  if PathKind(Path) = 1 then
    if not SetAttributes(Path, AttributesOf(Path) or FILE_ATTRIBUTE_HIDDEN) then
      Log('Could not hide legacy maintenance file');
end;

<event('CurStepChanged')>
procedure RegisterRemoval(Step: TSetupStep);
var Engine, Current: String;
begin
  if Step <> ssPostInstall then exit;
  Engine := ExpandConstant('{uninstallexe}');
  if CompareText(ExtractFileDir(Engine), ExpandConstant('{app}')) = 0 then begin
    HideLegacyFile(Engine);
    HideLegacyFile(ChangeFileExt(Engine, '.dat'));
  end;
  { Leave QuietUninstallString alone. Only update this installation's entry. }
  if RegQueryStringValue(HKCU, RegistrationKey, 'UninstallString', Current) then
    if CompareText(RemoveQuotes(Current), Engine) = 0 then
      if not RegWriteStringValue(HKCU, RegistrationKey, 'UninstallString',
          '"' + Engine + '" {#RemovalArgs}') then Log('Cannot configure Settings entry');
end;

function CurrentPID: LongWord;
  external 'GetCurrentProcessId@kernel32.dll stdcall';
function OpenWizard(Access: LongWord; Inherit: Boolean; PID: LongWord): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitWizard(Handle: THandle; Millis: LongWord): LongWord;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseWizard(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function ValidWizard(Path: String): Boolean;
begin
  Result := False;
  if PathKind(Path) <> 1 then exit;
  Result := CompareText(GetSHA256OfFile(Path), '{#GetSHA256OfFile(RemovalWizard)}') = 0;
end;

function StartWizard: Boolean;
var Source, Temp, Exe, Params, Engine: String; PIDText: AnsiString; Code, I, PID: Integer;
begin
  Result := False;
  Source := ExpandConstant('{app}\Maintenance\wizard.exe');
  if not ValidWizard(Source) then exit;
  if not UninstallSilent then begin
    { Direct launch of the private engine, without shortcut arguments. Its
      initial clone must release the log before the UI host can acquire it. }
    Engine := ExpandConstant('{uninstallexe}');
    Params := '--reopen ' + IntToStr(CurrentPID) + ' ' + ExtractFileName(Engine);
    if CompareText(ExtractFileDir(Engine), ExpandConstant('{app}')) = 0 then
      Params := Params + ' legacy'
    else Params := Params + ' current';
    Exec(Source, Params, ExpandConstant('{sys}'), SW_SHOWNORMAL, ewNoWait, Code);
    exit;
  end;
  Temp := ExpandConstant('{tmp}');
  Exe := Temp + '\removal-ui.exe';
  if not CopyFile(Source, Exe, True) then exit;
  if not ValidWizard(Exe) then exit;
  Params := '--removal-ui ' + IntToStr(CurrentPID) + ' ' + RemovalLanguage;
  if (ManagedRoot = '') or (PathKind(ManagedRoot) = 0) then Params := Params + ' app'
  else Params := Params + ' models';
  if not Exec(Exe, Params, Temp, SW_SHOWNORMAL, ewNoWait, Code) then exit;
  for I := 1 to 400 do begin
    if LoadStringFromFile(Temp + '\wizard.pid', PIDText) then begin
      PID := StrToIntDef(PIDText, 0);
      if PID > 0 then begin
        WizardProcess := OpenWizard($00100000, False, PID);
        break;
      end;
    end;
    Sleep(50);
  end;
  if WizardProcess = 0 then exit;
  while WaitWizard(WizardProcess, 80) = 258 do begin
    if PathKind(Temp + '\confirmed-app') = 1 then begin
      Result := True;
      exit;
    end;
    if PathKind(Temp + '\confirmed-models') = 1 then begin
      RemoveModels := True;
      Result := True;
      exit;
    end;
  end;
end;

procedure ReportResult(Status: String);
begin
  if WizardProcess = 0 then exit;
  if WaitWizard(WizardProcess, 0) = 258 then begin
    if SaveStringToFile(ExpandConstant('{tmp}\result'), Status, False) then
      WaitWizard(WizardProcess, $FFFFFFFF);
  end;
  CloseWizard(WizardProcess);
  WizardProcess := 0;
end;

function InitializeUninstall: Boolean;
var I: Integer; Interactive: Boolean;
begin
  RemoveModels := False;
  PinRuntime;
  Interactive := not UninstallSilent;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/STORYUI') = 0 then Interactive := True;
  Result := False;
  { No command-line option can approve deletion of TTS. Only the verified
    wizard in this clone's private temp directory can opt in. }
  if Interactive then
    if not StartWizard then exit;
  if not AppStopped then begin
    ReportResult('open');
    exit;
  end;
  if RemoveModels then
    if not ReserveRuntime then begin
      ReportResult('busy');
      exit;
    end;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var Removed: Boolean;
begin
  if CurUninstallStep = usPostUninstall then begin
    RemovalResult := 'done';
    if not RemoveModels then exit;
    try
      Removed := False;
      if AppStopped then
        if CheckOrRemoveRuntime(False) then Removed := CheckOrRemoveRuntime(True);
    except
      Removed := False;
    end;
    if not Removed then RemovalResult := 'partial';
  end;
  if CurUninstallStep = usDone then begin
    if SetupLease <> nil then begin SetupLease.Free; SetupLease := nil; end;
    if RemovalResult <> '' then ReportResult(RemovalResult);
  end;
end;

procedure DeinitializeUninstall;
begin
  if SetupLease <> nil then SetupLease.Free;
  ReportResult('error');
end;
