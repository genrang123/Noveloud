# Opt-in network test. Run a trusted local Rust test binary under the same
# RedirectionGuard policy as Setup. Never launch the product installer here.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$TestBinary,
    [Parameter(Mandatory)][ValidateSet('espeak','omnivoice','kokoro','vieneu','supertonic')][string]$Engine
)
. "$PSScriptRoot/Common.ps1"
$native = Split-Path -Parent $PSScriptRoot
$compiler = Join-Path $native '.tools/inno/7.1.1/ISCC.exe'
$signature = Get-AuthenticodeSignature -LiteralPath $compiler
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne 'E0AB19C8D38CBF9C44709925122A7A02F8C70CB7') {
    throw 'Unexpected Inno compiler signature.'
}
$binary = (Resolve-Path -LiteralPath $TestBinary).ProviderPath
if ([IO.Path]::GetFileName($binary) -notmatch '^story_audiobook_native-[a-f0-9]+\.exe$') {
    throw 'Expected a local cargo test executable.'
}
Assert-X64Executable $binary
$root = Join-Path $native ('target/packaging/guard-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $root)
$script = @'
[Setup]
AppName=Noveloud TTS regression
AppVersion=1
SetupArchitecture=x64
PrivilegesRequired=lowest
RedirectionGuard=yes
Uninstallable=no
CreateUninstallRegKey=no
CreateAppDir=no
UsePreviousAppDir=no
OutputBaseFilename=guard
OutputDir=.
[Code]
var Passed, Loaded: Boolean;
procedure Observe(const Line: String; const Failed, FirstLine: Boolean);
begin
  if Failed then RaiseException('Test output unavailable');
  if Pos('test result: ok. 1 passed;', Line) > 0 then Passed := True;
  if Pos('result: Ok(())', Line) > 0 then Loaded := True;
  if Pos('Python setup failed', Line) > 0 then Log('Private Python failed');
end;
function InitializeSetup: Boolean;
var Code: Integer;
begin
  Result := False;
  if not ExecAndLogOutput(GetEnv('NATIVE_TEST_BINARY'),
      '--exact model_install::tests::online_tts_install --ignored --nocapture --test-threads=1',
      ExpandConstant('{src}'), SW_HIDE, ewWaitUntilTerminated, Code, @Observe) then exit;
  if Passed and Loaded and (Code = 0) then
    SaveStringToFile(ExpandConstant('{src}\passed'), 'OK', False);
end;
'@
$source = Join-Path $root 'guard.iss'
Write-Utf8 $source $script
& $compiler '/Q' $source
if ($LASTEXITCODE -ne 0) { throw 'Fixture compilation failed.' }
$log = Join-Path $root 'setup.log'
$start = [Diagnostics.ProcessStartInfo]::new((Join-Path $root 'guard.exe'), ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="' + $log + '"'))
$start.UseShellExecute = $false
$start.EnvironmentVariables['NATIVE_TEST_BINARY'] = $binary
$start.EnvironmentVariables['NATIVE_TTS_SMOKE'] = $Engine.ToLowerInvariant()
$process = [Diagnostics.Process]::Start($start)
$process.WaitForExit()
# InitializeSetup deliberately aborts after running the test, before installation.
if ($process.ExitCode -ne 1 -or !(Test-Path -LiteralPath (Join-Path $root 'passed')) -or
    !(Select-String -LiteralPath $log -SimpleMatch 'RedirectionGuard status for current process: Enabled in enforcing mode' -Quiet)) {
    throw "Guarded $Engine installation failed or RedirectionGuard was unavailable. See $log"
}
Write-Output "PASS: $Engine installed, worker loaded and verified under Inno RedirectionGuard."
