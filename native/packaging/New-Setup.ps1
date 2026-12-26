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
    $outer = [IO.File]::OpenRead($launcher)
    try {
        $inner = [IO.File]::OpenRead($Engine)
        try {
            if (!(Test-EmbeddedBytes $outer $inner)) { throw 'Setup engine and launcher do not match.' }
        } finally { $inner.Dispose() }
        # Keep the verified launcher open through the copy to prevent replacement.
        $outer.Position = 0
        $output = [IO.File]::Open($Destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try { $outer.CopyTo($output) } finally { $output.Dispose() }
    } finally { $outer.Dispose() }
} finally {
    Pop-Location
    $env:STORY_SETUP_ENGINE = $previousEngine
    $env:STORY_SETUP_STUDIO_SHA256 = $previousHash
}
