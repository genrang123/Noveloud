[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Engine,
    [Parameter(Mandatory)][string]$Studio,
    [Parameter(Mandatory)][string]$Destination,
    [switch]$Fixture
)
. "$PSScriptRoot/Common.ps1"
$nativeRoot = Split-Path -Parent $PSScriptRoot
Assert-X64Executable $Engine
Assert-X64Executable $Studio
if (Test-Path -LiteralPath $Destination) { throw 'Setup output already exists.' }
$previousEngine = $env:STORY_SETUP_ENGINE
$previousHash = $env:STORY_SETUP_STUDIO_SHA256
Push-Location $nativeRoot
try {
    $env:STORY_SETUP_ENGINE = (Resolve-Path -LiteralPath $Engine).Path
    $env:STORY_SETUP_STUDIO_SHA256 = Get-Sha256 $Studio
    $flags = @('-C','strip=symbols')
    if ($Fixture) {
        if ([IO.Path]::GetFileName($Destination) -ne 'mock.exe') { throw 'Recorder must be named mock.exe.' }
        $flags += @('--cfg','setup_fixture')
    }
    & cargo rustc --release --locked --offline -p story-setup --bin story-setup -- @flags
    if ($LASTEXITCODE -ne 0) { throw 'Slint setup build failed.' }
    $launcher = Join-Path $nativeRoot 'target/release/story-setup.exe'
    Assert-X64Executable $launcher
    # The outer executable must contain exactly the engine that was staged here.
    # An ordinary workspace build contains no payload and cannot be published.
    $bytes = [IO.File]::ReadAllBytes($launcher)
    $inner = [IO.File]::ReadAllBytes($Engine)
    $latin = [Text.Encoding]::GetEncoding(28591)
    if ($latin.GetString($bytes).IndexOf($latin.GetString($inner), [StringComparison]::Ordinal) -lt 0) {
        throw 'Setup engine and launcher do not match.'
    }
    [IO.File]::WriteAllBytes($Destination, $bytes)
} finally {
    Pop-Location
    $env:STORY_SETUP_ENGINE = $previousEngine
    $env:STORY_SETUP_STUDIO_SHA256 = $previousHash
}
