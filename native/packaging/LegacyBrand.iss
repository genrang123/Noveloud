{ Retire only known preview binaries and their original shortcuts after a
  successful in-place upgrade. Leave custom builds and edited links alone. }
var
  LegacyStudio: String;

function KnownStudio(Path: String): Boolean;
var Digest: String;
begin
  Result := False;
  if not SafeParents(ExtractFileDir(Path)) or (PathKind(Path) <> 1) then exit;
  Digest := Lowercase(GetSHA256OfFile(Path));
  { SHA-256 of the Studio payload in previews 20/21, 22 and 23. }
  Result := (Digest = 'c9d20172a99badf18060aa9e3b2734c27c9043075c94fd2145f7db9744e6c357') or
            (Digest = 'b923918588b344c433f9bfeca1fd3deb9224c8dd974a0ad4bae5095d96bb8209') or
            (Digest = '246342a2a0df71374fd8f044e0a2d252ff7c3a6cde3ac0ceb1c7c892b913afd4');
end;

procedure RetireShortcut(Path, Target, Args: String);
var Shell, Link: Variant;
begin
  if not SafeParents(ExtractFileDir(Path)) or (PathKind(Path) <> 1) then exit;
  try
    Shell := CreateOleObject('WScript.Shell');
    Link := Shell.CreateShortcut(Path);
    if (CompareText(Link.TargetPath, Target) = 0) and (Link.Arguments = Args) then
      if not DeleteFile(Path) then Log('Previous shortcut is in use');
  except
    Log('Could not verify previous shortcut');
  end;
end;

<event('CurStepChanged')>
procedure RetirePreviousBrand(Step: TSetupStep);
var Previous, OldGroup, Exe: String;
begin
  try
    if Step = ssInstall then begin
      LegacyStudio := '';
      if not RegQueryStringValue(HKCU, RegistrationKey, 'Inno Setup: App Path', Previous) then exit;
      if CompareText(Previous, ExpandConstant('{app}')) <> 0 then exit;
      Exe := Previous + '\story-audiobook-native.exe';
      if KnownStudio(Exe) then LegacyStudio := Exe;
    end else if (Step = ssDone) and (LegacyStudio <> '') then begin
      if not KnownStudio(LegacyStudio) then exit;
      OldGroup := ExpandConstant('{userprograms}\StoryAudiobook Native Preview');
      RetireShortcut(ExpandConstant('{userdesktop}\StoryAudiobook Native Preview.lnk'), LegacyStudio, '');
      RetireShortcut(OldGroup + '\StoryAudiobook Native Preview.lnk', LegacyStudio, '');
      RetireShortcut(OldGroup + '\StoryAudiobook - TTS Models.lnk', LegacyStudio, '--tts-models');
      RetireShortcut(OldGroup + '\Uninstall StoryAudiobook.lnk', ExpandConstant('{uninstallexe}'), '{#RemovalArgs}');
      if SafeParents(OldGroup) then RemoveDir(OldGroup);
      if not DeleteFile(LegacyStudio) then Log('Previous Studio is in use');
    end;
  except
    Log('Previous Studio could not be verified for cleanup');
  end;
end;
