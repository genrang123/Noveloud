[CmdletBinding()]
param()
. "$PSScriptRoot/Common.ps1"

# Official immutable release asset digest, obtained from the jrsoftware/issrc
# GitHub release API. Re-review URL, digest and publisher together when updating.
$version = '7.1.1'
$expected = '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0'
$url = 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe'
$nativeRoot = Split-Path -Parent $PSScriptRoot
$toolRoot = Join-Path $nativeRoot '.tools/inno'
$compilerRoot = Join-Path $toolRoot $version
[void](New-Item -ItemType Directory -Path $toolRoot -Force)
$download = Join-Path $toolRoot "innosetup-$version-x64.exe"
if (-not (Test-Path -LiteralPath $download)) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $download
}
if ((Get-Sha256 $download) -cne $expected) { throw 'Inno Setup download SHA-256 mismatch; compiler will not run.' }
$signature = Get-AuthenticodeSignature -LiteralPath $download
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne 'E0AB19C8D38CBF9C44709925122A7A02F8C70CB7') {
    throw "Untrusted Inno Setup installer signature: $($signature.Status)"
}
# Upstream isportable.iss makes /PORTABLE=1 uninstallable=no and skips icons,
# associations and registry installation. All files remain under .tools/inno.
if (Test-Path -LiteralPath $compilerRoot) {
    throw "Compiler directory already exists: $compilerRoot. Use its ISCC.exe, or remove this local tool directory before bootstrapping again."
}
$process = Start-Process -FilePath $download -ArgumentList @(
    '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER',
    '/PORTABLE=1', '/NOICONS', ('/DIR="' + $compilerRoot + '"')
) -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Inno portable extraction failed: $($process.ExitCode)" }
$compiler = Join-Path $compilerRoot 'ISCC.exe'
if (-not (Test-Path -LiteralPath $compiler -PathType Leaf)) { throw 'ISCC.exe was not extracted.' }
$compilerSignature = Get-AuthenticodeSignature -LiteralPath $compiler
if ($compilerSignature.Status -ne 'Valid' -or
    $compilerSignature.SignerCertificate.Thumbprint -ne 'E0AB19C8D38CBF9C44709925122A7A02F8C70CB7') {
    throw 'Extracted ISCC.exe signature is invalid.'
}
Write-Output "Verified local Inno compiler: $compiler"
