[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDirectory,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedZipSha256
)
. "$PSScriptRoot/Common.ps1"
$root = (Resolve-Path -LiteralPath $PackageDirectory).Path
$payload = Join-Path $root 'payload'
$manifest = Assert-Payload $payload
$zip = Join-Path $root "Noveloud-$($manifest.appVersion)-internal-portable.zip"
Assert-Zip $zip $payload
function Assert-Sidecar([string]$Artifact) {
    $sidecar = (Get-Content -LiteralPath "$Artifact.sha256" -Raw).Trim()
    $expected = (Get-Sha256 $Artifact) + '  ' + [IO.Path]::GetFileName($Artifact)
    if ($sidecar -cne $expected) { throw "Checksum sidecar mismatch: $Artifact" }
}
Assert-Sidecar $zip
if ($ExpectedZipSha256 -and (Get-Sha256 $zip) -ine $ExpectedZipSha256) { throw 'ZIP differs from independently trusted hash.' }
$setup = Join-Path $root "Noveloud-$($manifest.appVersion)-internal-setup.exe"
if (Test-Path -LiteralPath $setup) {
    Assert-X64Executable $setup
    Assert-Sidecar $setup
}
Write-Output "PASS: payload manifest, portable ZIP entries and artifact checksums verified: $root"
Write-Output 'Checksum verification does not authenticate this unsigned preview publisher.'
