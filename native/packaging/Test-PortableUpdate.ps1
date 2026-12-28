[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

. "$PSScriptRoot/Common.ps1"
. "$PSScriptRoot/UpdatePolicy.ps1"

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.Security

$nativeRoot = Split-Path -Parent $PSScriptRoot
$runId = [guid]::NewGuid().ToString('N')
$root = Join-Path $nativeRoot "target/packaging/tests-portable-$runId"
[void](New-Item -ItemType Directory -Path $root)

$script:checks = 0
function Check([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAIL: $Message" }
    $script:checks++
}

function Reject([scriptblock]$Action, [string]$ExpectedPattern, [string]$Message) {
    $errMsg = ''
    $rejected = $false
    try {
        & $Action | Out-Null
    } catch {
        $rejected = $true
        $errMsg = $_.Exception.Message
    }
    Check $rejected $Message
    if ($ExpectedPattern) {
        Check ($errMsg -like $ExpectedPattern) "$Message (got: $errMsg)"
    }
}

function New-EphemeralSigner {
    param(
        [string]$SubjectName,
        [int]$KeyBits = 2048,
        [int]$NotBeforeOffsetMinutes = -10,
        [int]$NotAfterOffsetDays = 1,
        [string]$CertPath
    )
    $rsa = [System.Security.Cryptography.RSA]::Create($KeyBits)
    $req = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
        $SubjectName,
        $rsa,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
    )
    $req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true)
    )
    $req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
            [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature,
            $true
        )
    )
    $now = [DateTimeOffset]::UtcNow
    $cert = $req.CreateSelfSigned($now.AddMinutes($NotBeforeOffsetMinutes), $now.AddDays($NotAfterOffsetDays))
    $pubBytes = $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert)
    [IO.File]::WriteAllBytes($CertPath, $pubBytes)
    $pubCert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($pubBytes)
    $thumbprint = $pubCert.Thumbprint
    $pubCert.Dispose()
    $cert.Dispose()
    [pscustomobject]@{
        Rsa = $rsa
        CertPath = $CertPath
        Thumbprint = $thumbprint
    }
}

function New-SyntheticX64Executable {
    param(
        [string]$OutputPath,
        [string]$FileVersion
    )
    $parent = Split-Path -Parent $OutputPath
    if (-not (Test-Path -LiteralPath $parent)) {
        [void](New-Item -ItemType Directory -Path $parent -Force)
    }
    $cp = [System.CodeDom.Compiler.CompilerParameters]::new()
    $cp.GenerateExecutable = $true
    $cp.OutputAssembly = $OutputPath
    $cp.CompilerOptions = '/platform:x64'
    $code = @"
using System.Reflection;
[assembly: AssemblyVersion("$FileVersion")]
[assembly: AssemblyFileVersion("$FileVersion")]
public static class SyntheticProgram {
    public static int Main() { return 0; }
}
"@
    $provider = [Microsoft.CSharp.CSharpCodeProvider]::new()
    try {
        $result = $provider.CompileAssemblyFromSource($cp, $code)
        if ($result.Errors.HasErrors) {
            throw ($result.Errors | Out-String)
        }
    } finally { $provider.Dispose() }
    Assert-X64Executable $OutputPath
}

$script:ExeCache = @{}
function Get-CachedSyntheticX64Executable {
    param(
        [string]$CacheDir,
        [string]$FileVersion
    )
    if ($script:ExeCache.ContainsKey($FileVersion)) {
        return $script:ExeCache[$FileVersion]
    }
    $cachedPath = Join-Path $CacheDir "synth-$FileVersion.exe"
    New-SyntheticX64Executable -OutputPath $cachedPath -FileVersion $FileVersion
    $script:ExeCache[$FileVersion] = $cachedPath
    $cachedPath
}

function New-SyntheticPortableBundle {
    param(
        [string]$StageDir,
        [string]$ZipPath,
        [string]$SigPath,
        [string]$AppVersion,
        [string]$PackageVersion,
        [string]$EmbeddedFileVersion,
        $Signer,
        [string]$ExeCacheDir,
        [string]$Channel = 'internal-preview',
        [bool]$PublicReleaseAllowed = $false,
        [string]$Target = 'x86_64-pc-windows-gnu',
        [bool]$IncludeAudioTools = ($PackageVersion -notin @('0.1.0.0', '0.1.0.1'))
    )
    if (Test-Path -LiteralPath $StageDir) { Remove-Item -LiteralPath $StageDir -Recurse -Force }
    [void](New-Item -ItemType Directory -Path $StageDir)

    $cachedExe = Get-CachedSyntheticX64Executable -CacheDir $ExeCacheDir -FileVersion $EmbeddedFileVersion
    # Exercise upgrade of the last pre-rename Portable layout and preservation of its backup.
    $binaryName = if ($PackageVersion -eq '0.1.0.1') { 'story-audiobook-native.exe' } else { 'Noveloud.exe' }
    Copy-Item -LiteralPath $cachedExe -Destination (Join-Path $StageDir $binaryName)
    Copy-Item -LiteralPath $cachedExe -Destination (Join-Path $StageDir 'reader-mcp.exe')
    Write-Utf8 (Join-Path $StageDir 'INTERNAL-PREVIEW.txt') "Synthetic portable fixture $AppVersion ($PackageVersion). Do not distribute.`n"
    Write-Utf8 (Join-Path $StageDir 'LICENSE-REVIEW.md') "# Synthetic fixture license review`n"
    $licDir = Join-Path $StageDir 'licenses/fixture-crate-1.0.0'
    [void](New-Item -ItemType Directory -Path $licDir -Force)
    Write-Utf8 (Join-Path $licDir 'LICENSE') "Fixture MIT license.`n"
    Write-Utf8 (Join-Path $StageDir 'licenses/inventory.json') "{`"schema`":1,`"packages`":[]}`n"

    $audioToolsMeta = $null
    if ($IncludeAudioTools) {
        $ffDir = Join-Path $StageDir 'ffmpeg'
        [void](New-Item -ItemType Directory -Path $ffDir -Force)
        $ffPath = Join-Path $ffDir 'ffmpeg.exe'
        $fpPath = Join-Path $ffDir 'ffprobe.exe'
        Copy-Item -LiteralPath $cachedExe -Destination $ffPath
        Copy-Item -LiteralPath $cachedExe -Destination $fpPath
        $ffLicDir = Join-Path $StageDir 'licenses/ffmpeg'
        [void](New-Item -ItemType Directory -Path $ffLicDir -Force)
        Write-Utf8 (Join-Path $ffLicDir 'FFMPEG-NOTICE.txt') "Synthetic FFmpeg notice fixture.`n"
        Write-Utf8 (Join-Path $ffLicDir 'ffmpeg-pin.json') "{`"schema`":1,`"id`":`"fixture-ffmpeg`"}`n"
        $audioToolsMeta = [ordered]@{
            id = 'fixture-ffmpeg'
            version = 'fixture'
            license = 'LGPL-3.0-or-later'
            ffmpegPath = 'ffmpeg/ffmpeg.exe'
            ffmpegSha256 = Get-Sha256 $ffPath
            ffprobePath = 'ffmpeg/ffprobe.exe'
            ffprobeSha256 = Get-Sha256 $fpPath
            pinPath = 'licenses/ffmpeg/ffmpeg-pin.json'
        }
    }

    $files = @(foreach ($name in Get-RelativeNames $StageDir) {
        $p = Join-Path $StageDir $name
        [ordered]@{ path = $name; size = (Get-Item -LiteralPath $p).Length; sha256 = Get-Sha256 $p }
    })
    $manifest = [ordered]@{
        schema = 1
        appVersion = $AppVersion
        packageVersion = $PackageVersion
        channel = $Channel
        publicReleaseAllowed = $PublicReleaseAllowed
        target = $Target
        testFixtureOnly = $true
        files = $files
    }
    if ($null -ne $audioToolsMeta) {
        $manifest['audioTools'] = $audioToolsMeta
    }
    $manifestPath = Join-Path $StageDir 'package-manifest.json'
    Write-Utf8 $manifestPath (($manifest | ConvertTo-Json -Depth 12) + "`n")
    $manifestSha256 = Get-Sha256 $manifestPath

    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    New-ReproducibleZip $StageDir $ZipPath
    $zipSha256 = Get-Sha256 $ZipPath

    $canonicalLines = @(
        'story-audiobook-portable-release-v1',
        "channel=$Channel",
        "appVersion=$AppVersion",
        "packageVersion=$PackageVersion",
        "target=$Target",
        "zipSha256=$($zipSha256.ToLowerInvariant())",
        "manifestSha256=$($manifestSha256.ToLowerInvariant())",
        "signerThumbprint=$($Signer.Thumbprint.ToUpperInvariant())"
    )
    $canonicalBytes = [Text.Encoding]::UTF8.GetBytes((($canonicalLines -join "`n") + "`n"))
    $sigBytes = $Signer.Rsa.SignData(
        $canonicalBytes,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
    )
    $envelope = [ordered]@{
        schema = 1
        algorithm = 'RSA-SHA256'
        signerThumbprint = $Signer.Thumbprint.ToUpperInvariant()
        payload = [ordered]@{
            schema = 1
            channel = $Channel
            appVersion = $AppVersion
            packageVersion = $PackageVersion
            target = $Target
            zipSha256 = $zipSha256
            manifestSha256 = $manifestSha256
        }
        signatureBase64 = [Convert]::ToBase64String($sigBytes)
    }
    Write-Utf8 $SigPath (($envelope | ConvertTo-Json -Depth 10) + "`n")
    [pscustomobject]@{
        StageDir = $StageDir
        ZipPath = $ZipPath
        SigPath = $SigPath
        ZipSha256 = $zipSha256
        ManifestSha256 = $manifestSha256
    }
}

$updateScript = Join-Path $PSScriptRoot 'Update-Portable.ps1'
$signerA = $null
$signerB = $null
$signerExpired = $null
$signerWeak = $null

try {
    # 1. Generate ephemeral synthetic certificates (zero cert-store writes, public .cer only on disk).
    $certsDir = Join-Path $root 'certs'
    [void](New-Item -ItemType Directory -Path $certsDir)
    $signerA = New-EphemeralSigner -SubjectName 'CN=Noveloud Synthetic Signer A' -CertPath (Join-Path $certsDir 'signer-a.cer')
    $signerB = New-EphemeralSigner -SubjectName 'CN=Noveloud Synthetic Signer B' -CertPath (Join-Path $certsDir 'signer-b.cer')
    $signerExpired = New-EphemeralSigner -SubjectName 'CN=Noveloud Synthetic Expired' `
        -NotBeforeOffsetMinutes -120 -NotAfterOffsetDays 0 -CertPath (Join-Path $certsDir 'signer-expired.cer')
    # Make expired cert genuinely expired in the past.
    $signerExpired.Rsa.Dispose()
    $rsaExp = [System.Security.Cryptography.RSA]::Create(2048)
    $reqExp = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
        'CN=Noveloud Synthetic Expired',
        $rsaExp,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
    )
    $past = [DateTimeOffset]::UtcNow.AddDays(-2)
    $certExp = $reqExp.CreateSelfSigned($past, $past.AddHours(1))
    [IO.File]::WriteAllBytes((Join-Path $certsDir 'signer-expired.cer'), $certExp.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))
    $pubExp = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new((Join-Path $certsDir 'signer-expired.cer'))
    $signerExpired = [pscustomobject]@{ Rsa = $rsaExp; CertPath = (Join-Path $certsDir 'signer-expired.cer'); Thumbprint = $pubExp.Thumbprint }
    $pubExp.Dispose(); $certExp.Dispose()

    $signerWeak = New-EphemeralSigner -SubjectName 'CN=Noveloud Synthetic Weak' -KeyBits 1024 -CertPath (Join-Path $certsDir 'signer-weak.cer')

    # 2. Build synthetic portable installation v1 (0.1.0.1) and candidate bundles v2 (0.1.0.2), v3 (0.1.0.3), v0 (0.0.9.0).
    $installRoot = Join-Path $root 'portable-app'
    $maintRoot = Join-Path $root 'maintenance'
    $userLibraryDir = Join-Path $root 'user-library'
    [void](New-Item -ItemType Directory -Path $userLibraryDir)
    $userSentinelPath = Join-Path $userLibraryDir 'library.sqlite.sentinel'
    Write-Utf8 $userSentinelPath "user-data-must-never-be-touched`n"

    $bundlesDir = Join-Path $root 'bundles'
    $exeCacheDir = Join-Path $root 'bin-cache'
    [void](New-Item -ItemType Directory -Path $bundlesDir)
    [void](New-Item -ItemType Directory -Path $exeCacheDir)
    $v1 = New-SyntheticPortableBundle -StageDir $installRoot -ZipPath (Join-Path $bundlesDir 'v1.zip') `
        -SigPath (Join-Path $bundlesDir 'v1.zip.sig.json') -AppVersion '0.1.0-alpha.1' `
        -PackageVersion '0.1.0.1' -EmbeddedFileVersion '0.1.0.1' -Signer $signerA -ExeCacheDir $exeCacheDir
    $v2 = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2') -ZipPath (Join-Path $bundlesDir 'v2.zip') `
        -SigPath (Join-Path $bundlesDir 'v2.zip.sig.json') -AppVersion '0.1.0-alpha.2' `
        -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerA -ExeCacheDir $exeCacheDir
    $v3 = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v3') -ZipPath (Join-Path $bundlesDir 'v3.zip') `
        -SigPath (Join-Path $bundlesDir 'v3.zip.sig.json') -AppVersion '0.1.0-alpha.3' `
        -PackageVersion '0.1.0.3' -EmbeddedFileVersion '0.1.0.3' -Signer $signerA -ExeCacheDir $exeCacheDir
    $v0 = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v0') -ZipPath (Join-Path $bundlesDir 'v0.zip') `
        -SigPath (Join-Path $bundlesDir 'v0.zip.sig.json') -AppVersion '0.0.9-alpha.0' `
        -PackageVersion '0.0.9.0' -EmbeddedFileVersion '0.0.9.0' -Signer $signerA -ExeCacheDir $exeCacheDir
    $v2Mismatch = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-mismatch') `
        -ZipPath (Join-Path $bundlesDir 'v2-mismatch.zip') -SigPath (Join-Path $bundlesDir 'v2-mismatch.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '9.0.0.0' -Signer $signerA -ExeCacheDir $exeCacheDir
    $v2Public = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-public') `
        -ZipPath (Join-Path $bundlesDir 'v2-public.zip') -SigPath (Join-Path $bundlesDir 'v2-public.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerA -ExeCacheDir $exeCacheDir -PublicReleaseAllowed $true
    $v2SignerB = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-signerB') `
        -ZipPath (Join-Path $bundlesDir 'v2-signerB.zip') -SigPath (Join-Path $bundlesDir 'v2-signerB.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerB -ExeCacheDir $exeCacheDir
    $v2Expired = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-expired') `
        -ZipPath (Join-Path $bundlesDir 'v2-expired.zip') -SigPath (Join-Path $bundlesDir 'v2-expired.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerExpired -ExeCacheDir $exeCacheDir
    $v2Weak = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-weak') `
        -ZipPath (Join-Path $bundlesDir 'v2-weak.zip') -SigPath (Join-Path $bundlesDir 'v2-weak.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerWeak -ExeCacheDir $exeCacheDir
    $v2NoAudioTools = New-SyntheticPortableBundle -StageDir (Join-Path $bundlesDir 'stage-v2-no-ffmpeg') `
        -ZipPath (Join-Path $bundlesDir 'v2-no-ffmpeg.zip') -SigPath (Join-Path $bundlesDir 'v2-no-ffmpeg.zip.sig.json') `
        -AppVersion '0.1.0-alpha.2' -PackageVersion '0.1.0.2' -EmbeddedFileVersion '0.1.0.2' -Signer $signerA -ExeCacheDir $exeCacheDir `
        -IncludeAudioTools:$false

    # 3. Real unmocked gate test: unsigned binaries (including real release EXE) MUST be rejected by real Get-AuthenticodeSignature.
    Reject {
        & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
            -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
            -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
            -MaintenanceRoot $maintRoot -ApplicationIdle
    } '*Authenticode signature is not valid*' 'Unmocked real Get-AuthenticodeSignature rejects unsigned synthetic PE'

    $realExe = Join-Path $nativeRoot 'target/release/story-audiobook-native.exe'
    if (Test-Path -LiteralPath $realExe -PathType Leaf) {
        $realStage = Join-Path $bundlesDir 'stage-real-unsigned'
        [void](New-Item -ItemType Directory -Path $realStage)
        Copy-Item -LiteralPath $realExe -Destination (Join-Path $realStage 'Noveloud.exe')
        Copy-Item -LiteralPath (Join-Path $nativeRoot 'target/release/reader-mcp.exe') -Destination (Join-Path $realStage 'reader-mcp.exe')
        Write-Utf8 (Join-Path $realStage 'INTERNAL-PREVIEW.txt') "Real unsigned EXE test.`n"
        $realFfDir = Join-Path $realStage 'ffmpeg'
        [void](New-Item -ItemType Directory -Path $realFfDir)
        $synthPe = Get-CachedSyntheticX64Executable -CacheDir $exeCacheDir -FileVersion '0.1.0.2'
        Copy-Item -LiteralPath $synthPe -Destination (Join-Path $realFfDir 'ffmpeg.exe')
        Copy-Item -LiteralPath $synthPe -Destination (Join-Path $realFfDir 'ffprobe.exe')
        $realFfLic = Join-Path $realStage 'licenses/ffmpeg'
        [void](New-Item -ItemType Directory -Path $realFfLic -Force)
        Write-Utf8 (Join-Path $realFfLic 'FFMPEG-NOTICE.txt') "Fixture notice.`n"
        Write-Utf8 (Join-Path $realFfLic 'ffmpeg-pin.json') "{`"schema`":1}`n"
        $realFiles = @(foreach ($n in Get-RelativeNames $realStage) {
            $p = Join-Path $realStage $n
            [ordered]@{ path = $n; size = (Get-Item -LiteralPath $p).Length; sha256 = Get-Sha256 $p }
        })
        $info = (Get-Item -LiteralPath $realExe).VersionInfo
        $actual = $info.FileVersionRaw.ToString()
        $actualApp = $info.ProductVersion
        $realManifest = [ordered]@{
            schema = 1; appVersion = $actualApp; packageVersion = $actual; channel = 'internal-preview'
            publicReleaseAllowed = $false; target = 'x86_64-pc-windows-gnu'; testFixtureOnly = $true
            audioTools = [ordered]@{
                id = 'fixture-ffmpeg'; version = 'fixture'; license = 'LGPL-3.0-or-later'
                ffmpegPath = 'ffmpeg/ffmpeg.exe'; ffmpegSha256 = Get-Sha256 (Join-Path $realFfDir 'ffmpeg.exe')
                ffprobePath = 'ffmpeg/ffprobe.exe'; ffprobeSha256 = Get-Sha256 (Join-Path $realFfDir 'ffprobe.exe')
                pinPath = 'licenses/ffmpeg/ffmpeg-pin.json'
            }
            files = $realFiles
        }
        Write-Utf8 (Join-Path $realStage 'package-manifest.json') (($realManifest | ConvertTo-Json -Depth 10) + "`n")
        $realZip = Join-Path $bundlesDir 'real-unsigned.zip'
        New-ReproducibleZip $realStage $realZip
        $realZipSha = Get-Sha256 $realZip
        $realManSha = Get-Sha256 (Join-Path $realStage 'package-manifest.json')
        $realCanon = (@(
            'story-audiobook-portable-release-v1', 'channel=internal-preview', "appVersion=$actualApp",
            "packageVersion=$actual", 'target=x86_64-pc-windows-gnu', "zipSha256=$realZipSha",
            "manifestSha256=$realManSha", "signerThumbprint=$($signerA.Thumbprint.ToUpperInvariant())"
        ) -join "`n") + "`n"
        $realSigBytes = $signerA.Rsa.SignData([Text.Encoding]::UTF8.GetBytes($realCanon), [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
        $realSig = Join-Path $bundlesDir 'real-unsigned.zip.sig.json'
        Write-Utf8 $realSig (([ordered]@{
            schema = 1; algorithm = 'RSA-SHA256'; signerThumbprint = $signerA.Thumbprint.ToUpperInvariant()
            payload = [ordered]@{
                schema = 1; channel = 'internal-preview'; appVersion = $actualApp; packageVersion = $actual
                target = 'x86_64-pc-windows-gnu'; zipSha256 = $realZipSha; manifestSha256 = $realManSha
            }
            signatureBase64 = [Convert]::ToBase64String($realSigBytes)
        } | ConvertTo-Json -Depth 10) + "`n")
        $v0Install = Join-Path $root 'portable-v0-for-real-check'
        $null = New-SyntheticPortableBundle -StageDir $v0Install -ZipPath (Join-Path $bundlesDir 'v0-check.zip') `
            -SigPath (Join-Path $bundlesDir 'v0-check.zip.sig.json') -AppVersion '0.1.0-alpha.0' `
            -PackageVersion '0.1.0.0' -EmbeddedFileVersion '0.1.0.0' -Signer $signerA -ExeCacheDir $exeCacheDir
        Reject {
            & $updateScript -InstallRoot $v0Install -CandidateZip $realZip -ReleaseSignaturePath $realSig `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $realZipSha `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.0' -CandidateVersion $actual `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*Authenticode signature is not valid*' 'Real unsigned Noveloud.exe rejected by Authenticode gate'
    }

    # 4. Scoped synthetic Authenticode mock (no system cert store modification, no real credentials).
    # Only returns Valid + SignerA thumbprint for synthetic EXEs inside this test root.
    $testRootPrefix = ([IO.Path]::GetFullPath($root).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar)
    $trustedThumb = $signerA.Thumbprint
    $realAuthCmd = Get-Command -Name 'Get-AuthenticodeSignature' -CommandType Cmdlet
    $mockAuth = {
        param([string]$LiteralPath)
        $full = [IO.Path]::GetFullPath($LiteralPath)
        if ($full.StartsWith($testRootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
            $certObj = [pscustomobject]@{ Thumbprint = $trustedThumb }
            return [pscustomobject]@{ Status = 'Valid'; SignerCertificate = $certObj }
        }
        & $realAuthCmd -LiteralPath $LiteralPath
    }.GetNewClosure()
    Set-Item -Path Function:\Get-AuthenticodeSignature -Value $mockAuth

    try {
        # 4a. Negative signature, manifest, digest, traversal, PE, version, idle, lock, and reparse tests.
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot
        } '*not confirmed idle*' 'Rejects missing -ApplicationIdle'

        # Simulate active app process and active reader-mcp process using scoped Get-Process wrapper.
        function Get-Process {
            param([string]$ErrorAction)
            @([pscustomobject]@{ ProcessName = 'Noveloud' })
        }
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*not confirmed idle*' 'Rejects when Noveloud process is running'
        } finally { Remove-Item Function:\Get-Process }

        function Get-Process {
            param([string]$ErrorAction)
            @([pscustomobject]@{ ProcessName = 'reader-mcp' })
        }
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*not confirmed idle*' 'Rejects when reader-mcp process is running'
        } finally { Remove-Item Function:\Get-Process }

        # Bundled ffmpeg running inside InstallRoot must block; unrelated external ffmpeg must not.
        $bundledRunningPath = Join-Path $installRoot 'ffmpeg\ffmpeg.exe'
        $mockBundledFfmpeg = {
            param([string]$ErrorAction)
            @([pscustomobject]@{ ProcessName = 'ffmpeg'; Path = $bundledRunningPath })
        }.GetNewClosure()
        Set-Item -Path Function:\Get-Process -Value $mockBundledFfmpeg
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*not confirmed idle*' 'Rejects when bundled ffmpeg process inside InstallRoot is running'
        } finally { Remove-Item Function:\Get-Process }

        $mockExternalFfmpeg = {
            param([string]$ErrorAction)
            @([pscustomobject]@{ ProcessName = 'ffmpeg'; Path = 'C:\ExternalTools\ffmpeg.exe' })
        }
        Set-Item -Path Function:\Get-Process -Value $mockExternalFfmpeg
        try {
            $extVerify = & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle -VerifyOnly
            Check ($extVerify.verifiedOnly -eq $true) 'Unrelated external ffmpeg process does not block portable update'
        } finally { Remove-Item Function:\Get-Process }

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2NoAudioTools.ZipPath -ReleaseSignaturePath $v2NoAudioTools.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2NoAudioTools.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*audioTools*' 'Rejects candidate bundle missing bundled FFmpeg/FFprobe'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v1.ZipPath -ReleaseSignaturePath $v1.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v1.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.1' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*not newer*' 'Rejects same-version update'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v0.ZipPath -ReleaseSignaturePath $v0.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v0.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.0.9.0' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*not newer*' 'Rejects downgrade update'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2Mismatch.ZipPath -ReleaseSignaturePath $v2Mismatch.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2Mismatch.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*FileVersionRaw*' 'Rejects candidate whose embedded FileVersionRaw mismatches CandidateVersion'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 ('0' * 64) `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*SHA-256 mismatch*' 'Rejects wrong ExpectedZipSha256'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2SignerB.ZipPath -ReleaseSignaturePath $v2SignerB.SigPath `
                -TrustedCertificatePath $signerB.CertPath -ExpectedZipSha256 $v2SignerB.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*thumbprint*' 'Rejects untrusted certificate not matching pinned thumbprint'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2Expired.ZipPath -ReleaseSignaturePath $v2Expired.SigPath `
                -TrustedCertificatePath $signerExpired.CertPath -ExpectedZipSha256 $v2Expired.ZipSha256 `
                -ExpectedSignerThumbprint $signerExpired.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*expired*' 'Rejects expired signing certificate'

        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2Weak.ZipPath -ReleaseSignaturePath $v2Weak.SigPath `
                -TrustedCertificatePath $signerWeak.CertPath -ExpectedZipSha256 $v2Weak.ZipSha256 `
                -ExpectedSignerThumbprint $signerWeak.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*at least 2048 bits*' 'Rejects weak 1024-bit RSA certificate'

        # Tampered signature base64
        $tamperedSig = Join-Path $bundlesDir 'v2-tampered.sig.json'
        $sigJson = Get-Content -LiteralPath $v2.SigPath -Raw | ConvertFrom-Json
        $rawSig = [Convert]::FromBase64String($sigJson.signatureBase64)
        $rawSig[0] = $rawSig[0] -bxor 0xFF
        $sigJson.signatureBase64 = [Convert]::ToBase64String($rawSig)
        Write-Utf8 $tamperedSig (($sigJson | ConvertTo-Json -Depth 10) + "`n")
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $tamperedSig `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*verification failed*' 'Rejects tampered release signature'

        # publicReleaseAllowed = $true rejected
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v2Public.ZipPath -ReleaseSignaturePath $v2Public.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2Public.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*manifest or channel*' 'Rejects publicReleaseAllowed=true manifest'

        # Path traversal ZIP rejected before extraction
        $traversalZip = Join-Path $bundlesDir 'v2-traversal.zip'
        Copy-Item -LiteralPath $v2.ZipPath -Destination $traversalZip
        $zArch = [IO.Compression.ZipFile]::Open($traversalZip, [IO.Compression.ZipArchiveMode]::Update)
        try {
            $badEntry = $zArch.CreateEntry('../evil.txt')
            $w = [IO.StreamWriter]::new($badEntry.Open())
            try { $w.Write('bad') } finally { $w.Dispose() }
        } finally { $zArch.Dispose() }
        $travSha = Get-Sha256 $traversalZip
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $traversalZip -ReleaseSignaturePath $v2.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $travSha `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*Unsafe package path*' 'Rejects ZIP path traversal before extraction'

        # Junction as InstallRoot rejected
        $juncInstall = Join-Path $root 'junction-install'
        New-Item -ItemType Junction -Path $juncInstall -Target $installRoot | Out-Null
        try {
            Reject {
                & $updateScript -InstallRoot $juncInstall -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*reparse point*' 'Rejects reparse-point InstallRoot'
        } finally {
            if (Test-Path -LiteralPath $juncInstall) { [IO.Directory]::Delete($juncInstall) }
        }

        # Tampered existing InstallRoot (extra unlisted file) rejected before touching anything
        $tamperedInstall = Join-Path $root 'tampered-install'
        Copy-Item -LiteralPath $installRoot -Destination $tamperedInstall -Recurse
        Write-Utf8 (Join-Path $tamperedInstall 'unexpected.dll') 'rogue'
        Reject {
            & $updateScript -InstallRoot $tamperedInstall -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                -MaintenanceRoot $maintRoot -ApplicationIdle
        } '*Unexpected payload file*' 'Rejects pre-tampered InstallRoot before swap'

        # ECDSA-SHA256 P-256 detached signature verification via -VerifyOnly and tampered rejection
        $ecdsa = [System.Security.Cryptography.ECDsa]::Create([System.Security.Cryptography.ECCurve+NamedCurves]::nistP256)
        try {
            $ecReq = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
                'CN=Noveloud Synthetic ECDSA',
                $ecdsa,
                [System.Security.Cryptography.HashAlgorithmName]::SHA256
            )
            $ecNow = [DateTimeOffset]::UtcNow
            $ecCert = $ecReq.CreateSelfSigned($ecNow.AddMinutes(-5), $ecNow.AddDays(1))
            $ecCertPath = Join-Path $certsDir 'signer-ecdsa.cer'
            [IO.File]::WriteAllBytes($ecCertPath, $ecCert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))
            $ecThumb = $ecCert.Thumbprint
            $ecCert.Dispose()
            $ecCanon = (@(
                'story-audiobook-portable-release-v1', 'channel=internal-preview', 'appVersion=0.1.0-alpha.2',
                'packageVersion=0.1.0.2', 'target=x86_64-pc-windows-gnu', "zipSha256=$($v2.ZipSha256.ToLowerInvariant())",
                "manifestSha256=$($v2.ManifestSha256.ToLowerInvariant())", "signerThumbprint=$($ecThumb.ToUpperInvariant())"
            ) -join "`n") + "`n"
            $ecSigBytes = $ecdsa.SignData([Text.Encoding]::UTF8.GetBytes($ecCanon), [System.Security.Cryptography.HashAlgorithmName]::SHA256)
            $ecSigPath = Join-Path $bundlesDir 'v2-ecdsa.sig.json'
            Write-Utf8 $ecSigPath (([ordered]@{
                schema = 1; algorithm = 'ECDSA-SHA256'; signerThumbprint = $ecThumb.ToUpperInvariant()
                payload = [ordered]@{
                    schema = 1; channel = 'internal-preview'; appVersion = '0.1.0-alpha.2'; packageVersion = '0.1.0.2'
                    target = 'x86_64-pc-windows-gnu'; zipSha256 = $v2.ZipSha256; manifestSha256 = $v2.ManifestSha256
                }
                signatureBase64 = [Convert]::ToBase64String($ecSigBytes)
            } | ConvertTo-Json -Depth 10) + "`n")
            $ecAuthMock = {
                param([string]$LiteralPath)
                $full = [IO.Path]::GetFullPath($LiteralPath)
                if ($full.StartsWith($testRootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                    return [pscustomobject]@{ Status = 'Valid'; SignerCertificate = [pscustomobject]@{ Thumbprint = $ecThumb } }
                }
                & $realAuthCmd -LiteralPath $LiteralPath
            }.GetNewClosure()
            Set-Item -Path Function:\Get-AuthenticodeSignature -Value $ecAuthMock
            try {
                $ecVerify = & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $ecSigPath `
                    -TrustedCertificatePath $ecCertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $ecThumb -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle -VerifyOnly
                Check ($ecVerify.verifiedOnly -eq $true) 'ECDSA-SHA256 release signature passes VerifyOnly'
            } finally {
                Set-Item -Path Function:\Get-AuthenticodeSignature -Value $mockAuth
            }
        } finally { $ecdsa.Dispose() }

        # Maintenance lock contention rejected without modifying InstallRoot
        if (-not (Test-Path -LiteralPath $maintRoot)) { [void](New-Item -ItemType Directory -Path $maintRoot) }
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            $norm = ([IO.Path]::GetFullPath($installRoot).TrimEnd('\', '/')).ToLowerInvariant()
            $lockId = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($norm))).Replace('-', '').ToLowerInvariant().Substring(0, 16)
        } finally { $sha.Dispose() }
        $lockFile = Join-Path $maintRoot "portable-update-$lockId.lock"
        $heldLock = [IO.File]::Open($lockFile, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*Maintenance lock unavailable*' 'Rejects concurrent update when maintenance lock is held'
        } finally {
            $heldLock.Dispose()
            Remove-Item -LiteralPath $lockFile -Force -ErrorAction SilentlyContinue
        }

        # Open handle inside InstallRoot blocks swap and leaves v1 intact
        $openExe = [IO.File]::Open((Join-Path $installRoot 'story-audiobook-native.exe'), [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*' 'Fails closed when file inside InstallRoot has open OS handle'
        } finally { $openExe.Dispose() }
        $stillV1 = Assert-Payload $installRoot -AllowLegacyStudio -AllowLegacyAudioTools
        Check ($stillV1.packageVersion -eq '0.1.0.1') 'InstallRoot remained intact at v1 after failed swap'

        # Reject when bundled ffprobe.exe fails Authenticode even if Studio, MCP and ffmpeg.exe are valid
        $rejectFfprobeMock = {
            param([string]$LiteralPath)
            $full = [IO.Path]::GetFullPath($LiteralPath)
            if ($full.StartsWith($testRootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                if ([IO.Path]::GetFileName($full) -ieq 'ffprobe.exe') {
                    return [pscustomobject]@{ Status = 'NotSigned'; SignerCertificate = $null }
                }
                $certObj = [pscustomobject]@{ Thumbprint = $trustedThumb }
                return [pscustomobject]@{ Status = 'Valid'; SignerCertificate = $certObj }
            }
            & $realAuthCmd -LiteralPath $LiteralPath
        }.GetNewClosure()
        Set-Item -Path Function:\Get-AuthenticodeSignature -Value $rejectFfprobeMock
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*Authenticode signature invalid or signer mismatch*' 'Rejects when bundled ffprobe.exe is unsigned'
        } finally {
            Set-Item -Path Function:\Get-AuthenticodeSignature -Value $mockAuth
        }

        # Reject when reader-mcp.exe fails Authenticode even if Noveloud.exe is valid
        $rejectMcpMock = {
            param([string]$LiteralPath)
            $full = [IO.Path]::GetFullPath($LiteralPath)
            if ($full.StartsWith($testRootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                if ([IO.Path]::GetFileName($full) -ieq 'reader-mcp.exe') {
                    return [pscustomobject]@{ Status = 'NotSigned'; SignerCertificate = $null }
                }
                $certObj = [pscustomobject]@{ Thumbprint = $trustedThumb }
                return [pscustomobject]@{ Status = 'Valid'; SignerCertificate = $certObj }
            }
            & $realAuthCmd -LiteralPath $LiteralPath
        }.GetNewClosure()
        Set-Item -Path Function:\Get-AuthenticodeSignature -Value $rejectMcpMock
        try {
            Reject {
                & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
                    -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
                    -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
                    -MaintenanceRoot $maintRoot -ApplicationIdle
            } '*Authenticode signature invalid or signer mismatch*' 'Rejects when adjacent reader-mcp.exe is unsigned'
        } finally {
            Set-Item -Path Function:\Get-AuthenticodeSignature -Value $mockAuth
        }

        # 4b. VerifyOnly succeeds without modifying InstallRoot
        $verifyRes = & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
            -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
            -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
            -MaintenanceRoot $maintRoot -ApplicationIdle -VerifyOnly
        Check ($verifyRes.verifiedOnly -eq $true -and $verifyRes.updated -eq $false) 'VerifyOnly returns verifiedOnly=true without swapping'
        Check ((Assert-Payload $installRoot -AllowLegacyStudio -AllowLegacyAudioTools).packageVersion -eq '0.1.0.1') 'VerifyOnly leaves InstallRoot at v1'
        Check (-not (Test-Path -LiteralPath $lockFile)) 'Lock file released and cleaned after VerifyOnly'

        # 4c. Happy-path atomic update v1 -> v2
        $resV2 = & $updateScript -InstallRoot $installRoot -CandidateZip $v2.ZipPath -ReleaseSignaturePath $v2.SigPath `
            -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v2.ZipSha256 `
            -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.1' -CandidateVersion '0.1.0.2' `
            -MaintenanceRoot $maintRoot -ApplicationIdle
        Check ($resV2.updated -eq $true -and $resV2.rolledBack -eq $false) 'Atomic update v1 -> v2 succeeds'
        Check ($resV2.installedVersion -eq '0.1.0.2' -and $resV2.previousVersion -eq '0.1.0.1') 'Update result reports expected versions'
        $installedV2 = Assert-Payload $installRoot
        Check ($installedV2.packageVersion -eq '0.1.0.2') 'Installed payload manifest is v2'
        Check ((Get-Item -LiteralPath (Join-Path $installRoot 'Noveloud.exe')).VersionInfo.FileVersionRaw -eq [version]'0.1.0.2') 'Installed EXE FileVersionRaw is 0.1.0.2'
        Check (Test-Path -LiteralPath $resV2.backupPath -PathType Container) 'Preserved backup directory exists'
        $backupV1 = Assert-Payload $resV2.backupPath -AllowLegacyStudio -AllowLegacyAudioTools
        Check (Test-Path -LiteralPath (Join-Path $resV2.backupPath 'story-audiobook-native.exe')) 'Pre-Noveloud Studio is retained in the backup'
        Check ($backupV1.packageVersion -eq '0.1.0.1') 'Preserved backup contains intact v1 payload'
        Check (Test-Path -LiteralPath (Join-Path $installRoot 'ffmpeg/ffmpeg.exe') -PathType Leaf) 'Upgraded v2 payload includes bundled ffmpeg.exe'
        Check (Test-Path -LiteralPath (Join-Path $installRoot 'ffmpeg/ffprobe.exe') -PathType Leaf) 'Upgraded v2 payload includes bundled ffprobe.exe'
        Check (-not (Test-Path -LiteralPath $lockFile)) 'Maintenance lock released after update'
        Check ((Get-Content -LiteralPath $userSentinelPath -Raw) -ceq "user-data-must-never-be-touched`n") 'Sibling user library untouched after update'

        # 4d. Atomic rollback on post-swap failure (v2 -> v3 fails post-swap -> rolled back to v2)
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v3.ZipPath -ReleaseSignaturePath $v3.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v3.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.2' -CandidateVersion '0.1.0.3' `
                -MaintenanceRoot $maintRoot -ApplicationIdle `
                -PostSwapVerify { param($Root) throw 'Simulated post-swap smoke failure' }
        } '*atomically rolled back to 0.1.0.2*' 'Post-swap verification fault triggers atomic rollback to v2'

        $rolledBackV2 = Assert-Payload $installRoot
        Check ($rolledBackV2.packageVersion -eq '0.1.0.2') 'Rolled back InstallRoot manifest is intact v2'
        Check ((Get-Item -LiteralPath (Join-Path $installRoot 'Noveloud.exe')).VersionInfo.FileVersionRaw -eq [version]'0.1.0.2') 'Rolled back EXE FileVersionRaw is intact 0.1.0.2'
        Check (-not (Test-Path -LiteralPath $lockFile)) 'Maintenance lock released after rollback'
        $leftoverStaging = @(Get-ChildItem -LiteralPath $maintRoot -Filter 'staging-*' -ErrorAction SilentlyContinue)
        $leftoverFailed = @(Get-ChildItem -LiteralPath $maintRoot -Filter 'failed-*' -ErrorAction SilentlyContinue)
        Check ($leftoverStaging.Count -eq 0 -and $leftoverFailed.Count -eq 0) 'Temporary staging and failed directories cleaned up after rollback'
        Check ((Get-Content -LiteralPath $userSentinelPath -Raw) -ceq "user-data-must-never-be-touched`n") 'Sibling user library untouched after rollback'

        # Post-swap hook returning $false also triggers atomic rollback
        Reject {
            & $updateScript -InstallRoot $installRoot -CandidateZip $v3.ZipPath -ReleaseSignaturePath $v3.SigPath `
                -TrustedCertificatePath $signerA.CertPath -ExpectedZipSha256 $v3.ZipSha256 `
                -ExpectedSignerThumbprint $signerA.Thumbprint -CurrentVersion '0.1.0.2' -CandidateVersion '0.1.0.3' `
                -MaintenanceRoot $maintRoot -ApplicationIdle `
                -PostSwapVerify { param($Root) $false }
        } '*atomically rolled back to 0.1.0.2*' 'Post-swap hook returning false triggers atomic rollback to v2'
        Check ((Assert-Payload $installRoot).packageVersion -eq '0.1.0.2') 'InstallRoot remains at v2 after boolean-false rollback'

        # 4e. Verify UpdatePolicy.ps1 contract directly as well
        $policyOk = @{
            ActualSha256 = ('a' * 64); ExpectedSha256 = ('a' * 64)
            SignatureStatus = 'Valid'; ActualSigner = $signerA.Thumbprint; ExpectedSigner = $signerA.Thumbprint
            CurrentVersion = [version]'0.1.0.1'; CandidateVersion = [version]'0.1.0.2'
            ActualVersion = [version]'0.1.0.2'; ApplicationIdle = $true; RunningProcessCount = 0
        }
        Check ([string]::IsNullOrEmpty((Get-UpdateRejection @policyOk))) 'UpdatePolicy accepts valid facts'
    } finally {
        Remove-Item Function:\Get-AuthenticodeSignature -ErrorAction SilentlyContinue
    }
} finally {
    if ($signerA -and $signerA.Rsa) { $signerA.Rsa.Dispose() }
    if ($signerB -and $signerB.Rsa) { $signerB.Rsa.Dispose() }
    if ($signerExpired -and $signerExpired.Rsa) { $signerExpired.Rsa.Dispose() }
    if ($signerWeak -and $signerWeak.Rsa) { $signerWeak.Rsa.Dispose() }
}

Write-Output "PASS: $script:checks portable update checks. Artifacts: $root"
Write-Output 'Synthetic fixtures only: no real signing credentials, no cert-store changes, no real installer modifications.'
