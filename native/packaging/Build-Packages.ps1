[CmdletBinding()]
param(
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}$')][string]$OutputName = 'internal-preview',
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')][string]$PackageVersion,
    [string]$InnoCompiler,
    [string]$FFmpegDir,
    [switch]$SkipInstaller
)
. "$PSScriptRoot/Common.ps1"
$nativeRoot = Split-Path -Parent $PSScriptRoot
$output = Join-Path $nativeRoot "target/packaging/$OutputName"
if (Test-Path -LiteralPath $output) { throw "Output already exists: $output. Choose a fresh -OutputName." }
$exe = Join-Path $nativeRoot 'target/release/story-audiobook-native.exe'
Assert-X64Executable $exe
$ffmpegPinPath = Join-Path $PSScriptRoot 'ffmpeg-pin.json'
$ffmpegPin = Get-FFmpegPin $ffmpegPinPath
if (-not $FFmpegDir) {
    $FFmpegDir = Join-Path $nativeRoot ".tools/ffmpeg/$($ffmpegPin.id)"
}
$ffmpegTools = Assert-FFmpegDirectory -Directory $FFmpegDir -Pin $ffmpegPin
$ffmpegNotices = Assert-FFmpegNotices -NativeRoot $nativeRoot -Pin $ffmpegPin
[void](New-Item -ItemType Directory -Path $output)
$metadataPath = Join-Path $output 'cargo-metadata.private.json'
Push-Location $nativeRoot
try {
    # Offline and locked: packaging cannot update/download dependencies or change Cargo.lock.
    $metadataJson = & cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-gnu
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed. Activate .tools/env.sh or the matching Cargo toolchain first.' }
} finally { Pop-Location }
Write-Utf8 $metadataPath ($metadataJson -join "`n")
$metadata = ($metadataJson -join "`n") | ConvertFrom-Json
$app = @($metadata.packages | Where-Object name -eq 'story-audiobook-native')[0]
$appVersion = [string]$app.version
if ($appVersion -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-alpha\.(\d+))?$') {
    throw "Unsupported app version for preview packaging: $appVersion"
}
$revision = if ($Matches[4]) { $Matches[4] } else { '65535' }
$expected = "$($Matches[1]).$($Matches[2]).$($Matches[3]).$revision"
if ($PackageVersion -and $PackageVersion -ne $expected) { throw 'Bump the workspace version before packaging a new revision.' }
$PackageVersion = $expected
# Numbered builds are distributable revisions. Never publish a letter suffix
# under the same Windows version as a previous installer.
if ($OutputName -match '^m6-internal-(\d+)(.*)$' -and ($Matches[1] -ne $revision -or $Matches[2])) {
    throw 'Numbered packages must match the workspace alpha revision. Increment it for each new build.'
}
function Assert-ReleaseVersion([string]$Path) {
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    $numeric = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart).$($info.FilePrivatePart)"
    if ($numeric -ne $PackageVersion -or $info.ProductVersion -ne $appVersion) { throw "Stale release binary: $Path ($numeric)" }
}
Assert-ReleaseVersion $exe
if ($env:NOVELOUD_DEV_DATA -or (Test-Path -LiteralPath (Join-Path $nativeRoot '../.noveloud-dev') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $nativeRoot '.cargo/config.toml'))) { throw 'Use a release tree outside the dev Cargo configuration.' }
if (Test-DevelopmentBinary $exe) { throw 'Development binary cannot be packaged.' }
foreach ($part in $PackageVersion.Split('.')) {
    if ([uint64]$part -gt 65535) { throw 'Installer version components must fit in 16 bits.' }
}
$payload = Join-Path $output 'payload'
[void](New-Item -ItemType Directory -Path $payload)
Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'Noveloud.exe')
$adapter = Join-Path $nativeRoot 'target/release/reader-mcp.exe'
Assert-X64Executable $adapter
Assert-ReleaseVersion $adapter
Copy-Item -LiteralPath $adapter -Destination (Join-Path $payload 'reader-mcp.exe')
foreach ($name in @('INTERNAL-PREVIEW.txt', 'LICENSE-REVIEW.md')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination (Join-Path $payload $name)
}
& "$PSScriptRoot/New-LicenseInventory.ps1" -MetadataPath $metadataPath -Destination (Join-Path $payload 'licenses')
foreach ($notice in @('nunito.OFL.txt', 'ibm-plex-mono.OFL.txt')) {
    Copy-Item -LiteralPath (Join-Path $nativeRoot "ui/fonts/$notice") -Destination (Join-Path $payload "licenses/$notice")
}
$ffmpegPayloadDir = Join-Path $payload 'ffmpeg'
[void](New-Item -ItemType Directory -Path $ffmpegPayloadDir)
Copy-Item -LiteralPath $ffmpegTools.Ffmpeg -Destination (Join-Path $ffmpegPayloadDir 'ffmpeg.exe')
Copy-Item -LiteralPath $ffmpegTools.Ffprobe -Destination (Join-Path $ffmpegPayloadDir 'ffprobe.exe')
$ffmpegLicenseDir = Join-Path $payload 'licenses/ffmpeg'
[void](New-Item -ItemType Directory -Path $ffmpegLicenseDir)
foreach ($notice in $ffmpegNotices) {
    $destPath = Join-Path $payload $notice.PayloadPath
    [void](New-Item -ItemType Directory -Path (Split-Path -Parent $destPath) -Force)
    Copy-Item -LiteralPath $notice.SourcePath -Destination $destPath
}
Copy-Item -LiteralPath $ffmpegPinPath -Destination (Join-Path $ffmpegLicenseDir 'ffmpeg-pin.json')
$files = @(foreach ($name in Get-RelativeNames $payload) {
    $path = Join-Path $payload $name
    [ordered]@{ path = $name; size = (Get-Item -LiteralPath $path).Length; sha256 = Get-Sha256 $path }
})
$manifest = [ordered]@{
    schema = 1
    appVersion = $appVersion
    packageVersion = $PackageVersion
    channel = 'internal-preview'
    publicReleaseAllowed = $false
    target = 'x86_64-pc-windows-gnu'
    cargoLockSha256 = Get-Sha256 (Join-Path $nativeRoot 'Cargo.lock')
    audioTools = [ordered]@{
        id = [string]$ffmpegPin.id
        version = [string]$ffmpegPin.version
        license = [string]$ffmpegPin.license
        ffmpegPath = [string]$ffmpegPin.binaries.ffmpeg.payloadPath
        ffmpegSha256 = [string]$ffmpegPin.binaries.ffmpeg.sha256
        ffprobePath = [string]$ffmpegPin.binaries.ffprobe.payloadPath
        ffprobeSha256 = [string]$ffmpegPin.binaries.ffprobe.sha256
        pinPath = 'licenses/ffmpeg/ffmpeg-pin.json'
    }
    files = $files
}
Write-Utf8 (Join-Path $payload 'package-manifest.json') (($manifest | ConvertTo-Json -Depth 12) + "`n")
$null = Assert-Payload $payload
$zip = Join-Path $output "Noveloud-$appVersion-internal-portable.zip"
New-ReproducibleZip $payload $zip
Assert-Zip $zip $payload
Write-Utf8 "$zip.sha256" ((Get-Sha256 $zip) + '  ' + [IO.Path]::GetFileName($zip) + "`n")
if (-not $SkipInstaller) {
    if (-not $InnoCompiler) { $InnoCompiler = Join-Path $nativeRoot '.tools/inno/7.1.1/ISCC.exe' }
    $signature = Get-AuthenticodeSignature -LiteralPath $InnoCompiler
    if ($signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.Thumbprint -ne 'E0AB19C8D38CBF9C44709925122A7A02F8C70CB7') {
        throw 'Compiler signature does not match the reviewed Inno release. Run Get-InnoCompiler.ps1 first.'
    }
    $engineDir = Join-Path $output 'engine.private'
    [void](New-Item -ItemType Directory -Path $engineDir)
    $removal = Join-Path $engineDir 'wizard.exe'
    & "$PSScriptRoot/New-RemovalWizard.ps1" -Destination $removal
    & $InnoCompiler "/DRemovalWizard=$removal" "/DPayloadDir=$payload" "/DOutputDir=$engineDir" "/DAppVersion=$appVersion" "/DPackageVersion=$PackageVersion" "$PSScriptRoot/StoryAudiobook.iss"
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup compilation failed: $LASTEXITCODE" }
    $setup = Join-Path $output "Noveloud-$appVersion-internal-setup.exe"
    & "$PSScriptRoot/New-Setup.ps1" -Engine (Join-Path $engineDir 'install.exe') -Studio $exe -Destination $setup
    Assert-X64Executable $setup
    Assert-ReleaseVersion $setup
    Assert-ReleaseVersion $removal
    Write-Utf8 "$setup.sha256" ((Get-Sha256 $setup) + '  ' + [IO.Path]::GetFileName($setup) + "`n")
    # Inno may add build timestamps: reproducibility is promised only for the ZIP.
}
Write-Output "Verified internal package: $zip"
Write-Output 'Unsigned internal preview only. Public release and automatic update remain blocked.'
