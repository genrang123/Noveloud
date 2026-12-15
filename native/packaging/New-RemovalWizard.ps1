[CmdletBinding()]
param([Parameter(Mandatory)][string]$Destination)
. "$PSScriptRoot/Common.ps1"
$nativeRoot = Split-Path -Parent $PSScriptRoot
if (Test-Path -LiteralPath $Destination) { throw 'Wizard output already exists.' }
# Compile the same Slint shell without the installation engine. Stage this
# independently of the portable payload and before the outer Setup build.
$previousEngine = $env:STORY_SETUP_ENGINE
$previousHash = $env:STORY_SETUP_STUDIO_SHA256
Push-Location $nativeRoot
try {
    $env:STORY_SETUP_ENGINE = $null
    $env:STORY_SETUP_STUDIO_SHA256 = $null
    & cargo rustc --release --locked --offline -p story-setup --bin story-setup -- -C strip=symbols
    if ($LASTEXITCODE -ne 0) { throw 'Slint removal wizard build failed.' }
    $binary = Join-Path $nativeRoot 'target/release/story-setup.exe'
    Assert-X64Executable $binary
    Copy-Item -LiteralPath $binary -Destination $Destination
} finally {
    Pop-Location
    $env:STORY_SETUP_ENGINE = $previousEngine
    $env:STORY_SETUP_STUDIO_SHA256 = $previousHash
}
