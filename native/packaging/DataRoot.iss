{ This setting survives application removal so portable Studio and subsequent
  installations can still find books. Never use uninstall command-line paths. }
var
  DataFolder, InstallRoot, PinnedRuntime, PinnedData: String;

function AttributesOf(Path: String): LongWord;
  external 'GetFileAttributesW@kernel32.dll stdcall';

{ 0 absent, 1 regular file, 2 directory, -1 unsafe or unreadable. }
function PathKind(Path: String): Integer;
var Attr: LongWord; Err: Integer;
begin
  Result := -1;
  Attr := AttributesOf(Path);
  if Attr = $FFFFFFFF then begin
    Err := DLLGetLastError;
    if (Err = 2) or (Err = 3) then Result := 0;
  end else if (Attr and FILE_ATTRIBUTE_REPARSE_POINT) = 0 then begin
    if (Attr and FILE_ATTRIBUTE_DIRECTORY) <> 0 then Result := 2
    else Result := 1;
  end;
end;

function SafeParents(Path: String): Boolean;
var Parent: String;
begin
  Result := False;
  Parent := ExtractFileDir(Path);
  if (Parent <> Path) and (Parent <> '') then
    if not SafeParents(Parent) then exit;
  Result := PathKind(Path) in [0, 2];
end;

function VolumeType(Path: String): LongWord;
  external 'GetDriveTypeW@kernel32.dll stdcall';

function DefaultData: String;
begin Result := ExpandConstant('{localappdata}\StoryAudiobookNative'); end;

function SeparateData(Path: String): Boolean;
var App, Full: String; I: Integer;
begin
  Result := False;
  if (Length(Path) < 4) or (Length(Path) > 150) or (Copy(Path,2,2) <> ':\') then exit;
  if Pos(Uppercase(Copy(Path,1,1)), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') = 0 then exit;
  if not (VolumeType(Copy(Path,1,3)) in [2,3]) then exit;
  for I := 4 to Length(Path) do
    if Ord(Path[I]) < 128 then
      if (Ord(Path[I]) < 32) or (Pos(Path[I], '/:*?"<>|{}') > 0) then exit;
  Full := AddBackslash(Uppercase(Path));
  if (Pos('.\',Full)>0) or (Pos(' \',Full)>0) or (Pos('\\',Full)>0) then exit;
  App := AddBackslash(Uppercase(ExpandConstant('{app}')));
  if (Pos(App,Full)=1) or (Pos(Full,App)=1) then exit;
  Result := SafeParents(Path + '\TTS\v1') and SafeParents(Path + '\Books');
end;

function DataMarker(Path: String): Boolean;
var Marker: String;
begin
  Result := False;
  Marker := Path + '\.storyaudiobook-data-v1';
  if PathKind(Marker) <> 1 then exit;
  try
    Result := GetSHA256OfFile(Marker) = GetSHA256OfString('StoryAudiobook Native data v1');
  except
    Result := False;
  end;
end;

function EmptyData(Path: String): Boolean;
var F: TFindRec;
begin
  Result := False;
  if FindFirst(Path+'\*', F) then begin
    try
      repeat
        if (F.Name<>'.') and (F.Name<>'..') then exit;
      until not FindNext(F);
    finally FindClose(F); end;
    Result := True;
  end;
end;

function SavedData(var Value: String): Boolean;
begin
  Result := RegQueryStringValue(HKCU, 'Software\StoryAudiobook\NativePreview', 'DataRoot', Value);
end;

function PrepareData: Boolean;
var I: Integer; Arg, Marker, Previous: String;
begin
  Result := False;
  DataFolder := '';
  InstallRoot := '';
  for I := 1 to ParamCount do begin
    Arg := ParamStr(I);
    if CompareText(Copy(Arg,1,11),'/STORYDATA=')=0 then begin
      if DataFolder <> '' then exit;
      DataFolder := Copy(Arg,12,Length(Arg));
    end;
  end;
  if not SafeParents(ExpandConstant('{app}\Maintenance')) then exit;
  if not SafeParents(ExpandConstant('{app}\ffmpeg')) then exit;
  if not SeparateData(DataFolder) then exit;
  { For new installations both locations must derive from the same root.
    A legacy repair may only reuse the previous or historical data path. }
  if (CompareText(ExtractFileName(ExpandConstant('{app}')), 'App') = 0) and
      (CompareText(DataFolder, ExtractFileDir(ExpandConstant('{app}')) + '\Data') = 0) then begin
    InstallRoot := ExtractFileDir(ExpandConstant('{app}'));
    if Length(InstallRoot) < 4 then exit;
  end else if SavedData(Previous) then begin
    if CompareText(Previous, DataFolder) <> 0 then exit;
  end else if CompareText(DataFolder, DefaultData) <> 0 then exit;
  if DataMarker(DataFolder) then begin Result := True; exit; end;
  if SavedData(Previous) then
    if CompareText(Previous, DataFolder)=0 then exit;
  if not ForceDirectories(DataFolder) then exit;
  if not SeparateData(DataFolder) then exit;
  if not EmptyData(DataFolder) then
    if (CompareText(DataFolder,DefaultData)<>0) or (PathKind(DataFolder+'\TTS')<>0) then exit;
  Marker := DataFolder + '\.storyaudiobook-data-v1';
  if PathKind(Marker) <> 0 then exit;
  if not SaveStringToFile(Marker, 'StoryAudiobook Native data v1', False) then exit;
  Result := DataMarker(DataFolder);
end;

function StoreData: Boolean;
begin Result := DataFolder <> ''; end;

function SelectedRoot(Param: String): String;
begin Result := InstallRoot; end;

function ShortcutFolder(Param: String): String;
begin
  Result := InstallRoot;
  if Result = '' then Result := ExpandConstant('{app}');
end;

function SelectedData(Param: String): String;
begin Result := DataFolder; end;

function DataDigest(Param: String): String;
begin Result := GetSHA256OfUnicodeString(DataFolder); end;

procedure PinRuntime;
var Root, Digest: String;
begin
  PinnedData := '';
  PinnedRuntime := '';
  if SavedData(Root) then begin
    if not SeparateData(Root) then exit;
    if not DataMarker(Root) then exit;
    if not RegQueryStringValue(HKCU, 'Software\StoryAudiobook\NativePreview', 'DataRootDigest', Digest) then exit;
    if Digest <> GetSHA256OfUnicodeString(Root) then exit;
    PinnedData := Root;
    PinnedRuntime := Root + '\TTS\v1';
  end else begin
    if RegValueExists(HKCU, 'Software\StoryAudiobook\NativePreview', 'DataRoot') or
       RegValueExists(HKCU, 'Software\StoryAudiobook\NativePreview', 'DataRootDigest') then exit;
    PinnedRuntime := ExpandConstant('{localappdata}\StoryAudiobookNativeTTS\v1');
    if PathKind(PinnedRuntime)=0 then begin
      PinnedRuntime := '';
      if not SeparateData(DefaultData) then exit;
      if not DataMarker(DefaultData) then exit;
      PinnedData := DefaultData;
      PinnedRuntime := DefaultData + '\TTS\v1';
    end;
  end;
end;

function ManagedRoot: String;
begin Result := PinnedRuntime; end;
