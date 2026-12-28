[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$InstallRoot,
    [Parameter(Mandatory)][string]$CandidateZip,
    [Parameter(Mandatory)][string]$ReleaseSignaturePath,
    [Parameter(Mandatory)][string]$TrustedCertificatePath,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedZipSha256,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$ExpectedSignerThumbprint,
    [Parameter(Mandatory)][version]$CurrentVersion,
    [Parameter(Mandatory)][version]$CandidateVersion,
    [switch]$ApplicationIdle,
    [string]$MaintenanceRoot,
    [scriptblock]$PostSwapVerify,
    [switch]$VerifyOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

. "$PSScriptRoot/Common.ps1"
. "$PSScriptRoot/UpdatePolicy.ps1"

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.Security

$script:MaxManifestBytes = 2MB
$script:MaxSignatureEnvelopeBytes = 256KB
$script:MaxCertificateBytes = 64KB
$script:MaxZipEntries = 4096
# Covers Studio, reader-mcp, bundled static LGPL FFmpeg/FFprobe (~264 MiB), and notices.
$script:MaxTotalExtractedBytes = 768MB
$script:ExpectedChannel = 'internal-preview'
$script:ExpectedTarget = 'x86_64-pc-windows-gnu'

function Assert-NotReparsePoint([string]$Path, [string]$Label) {
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "$Label must not be a reparse point: $Path"
    }
    $item
}

function Assert-RegularFile([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Label does not exist as a file: $Path"
    }
    $item = Assert-NotReparsePoint $Path $Label
    $full = [IO.Path]::GetFullPath($item.FullName)
    $parent = Split-Path -Parent $full
    if ($parent -and (Test-Path -LiteralPath $parent)) {
        $null = Assert-NotReparsePoint $parent "$Label parent directory"
    }
    $full
}

function Assert-RegularDirectory([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "$Label does not exist as a directory: $Path"
    }
    $item = Assert-NotReparsePoint $Path $Label
    [IO.Path]::GetFullPath($item.FullName).TrimEnd('\', '/')
}

function Get-StringSha256([string]$Text) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
        [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '').ToLowerInvariant()
    } finally { $sha.Dispose() }
}

function Get-BytesSha256([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        [BitConverter]::ToString($sha.ComputeHash($Bytes)).Replace('-', '').ToLowerInvariant()
    } finally { $sha.Dispose() }
}

function Get-RequiredProperty($Object, [string]$Name, [string]$Context) {
    if ($null -eq $Object) { throw "Missing $Context object." }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop -or $null -eq $prop.Value) {
        throw "Missing required property '$Name' in $Context."
    }
    $prop.Value
}

function Get-RunningAppProcessCount([string]$TargetRoot) {
    $targetPrefix = if ([string]::IsNullOrWhiteSpace($TargetRoot)) { '' } else {
        [IO.Path]::GetFullPath($TargetRoot).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    }
    $count = 0
    foreach ($proc in @(Get-Process -ErrorAction Stop)) {
        if ($proc.ProcessName -in @('Noveloud', 'story-audiobook-native', 'reader-mcp')) {
            $count++
            continue
        }
        if ($targetPrefix -and $proc.ProcessName -in @('ffmpeg', 'ffprobe')) {
            $procPath = ''
            $pathProp = $proc.PSObject.Properties['Path']
            if ($null -ne $pathProp -and -not [string]::IsNullOrWhiteSpace([string]$pathProp.Value)) {
                $procPath = [string]$pathProp.Value
            }
            if ($procPath) {
                try {
                    $fullProcPath = [IO.Path]::GetFullPath($procPath)
                    if ($fullProcPath.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                        $count++
                    }
                } catch {}
            }
        }
    }
    $count
}

function Assert-ApplicationIdleState([string]$TargetRoot, [bool]$IdleConfirmed) {
    if (-not $IdleConfirmed) {
        throw 'Update rejected: application or tasks are not confirmed idle'
    }
    $runningCount = Get-RunningAppProcessCount $TargetRoot
    if ($runningCount -ne 0) {
        throw 'Update rejected: application or tasks are not confirmed idle'
    }
}

function Get-TrustedCertificate([string]$CertPath, [string]$ExpectedThumbprint) {
    $info = Get-Item -LiteralPath $CertPath -Force
    if ($info.Length -le 0 -or $info.Length -gt $script:MaxCertificateBytes) {
        throw 'Trusted certificate size is out of bounds.'
    }
    $cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($CertPath)
    if ($cert.Thumbprint -ine $ExpectedThumbprint) {
        $cert.Dispose()
        throw 'Trusted certificate does not match expected signer thumbprint.'
    }
    $now = [DateTimeOffset]::UtcNow
    $notBefore = [DateTimeOffset]$cert.NotBefore.ToUniversalTime()
    $notAfter = [DateTimeOffset]$cert.NotAfter.ToUniversalTime()
    if ($now -lt $notBefore -or $now -gt $notAfter) {
        $cert.Dispose()
        throw 'Trusted certificate is expired or not yet valid.'
    }
    foreach ($ext in $cert.Extensions) {
        if ($ext -is [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]) {
            if (-not ($ext.KeyUsages -band [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature)) {
                $cert.Dispose()
                throw 'Trusted certificate key usage does not permit digital signatures.'
            }
        }
    }
    $cert
}

function Build-CanonicalReleaseText(
    [string]$Channel,
    [string]$AppVersion,
    [string]$PackageVersion,
    [string]$Target,
    [string]$ZipSha256,
    [string]$ManifestSha256,
    [string]$SignerThumbprint
) {
    $lines = @(
        'story-audiobook-portable-release-v1',
        "channel=$Channel",
        "appVersion=$AppVersion",
        "packageVersion=$PackageVersion",
        "target=$Target",
        "zipSha256=$($ZipSha256.ToLowerInvariant())",
        "manifestSha256=$($ManifestSha256.ToLowerInvariant())",
        "signerThumbprint=$($SignerThumbprint.ToUpperInvariant())"
    )
    ($lines -join "`n") + "`n"
}

function Assert-ReleaseSignature(
    [string]$SignaturePath,
    [System.Security.Cryptography.X509Certificates.X509Certificate2]$Cert,
    [string]$ExpectedThumbprint,
    [string]$ExpectedZipHash,
    [string]$ManifestSha256,
    $Manifest,
    [version]$ExpectedCandidateVersion
) {
    $sigInfo = Get-Item -LiteralPath $SignaturePath -Force
    if ($sigInfo.Length -le 0 -or $sigInfo.Length -gt $script:MaxSignatureEnvelopeBytes) {
        throw 'Release signature envelope size is out of bounds.'
    }
    $envelope = Get-Content -LiteralPath $SignaturePath -Raw -Encoding UTF8 | ConvertFrom-Json
    $schema = Get-RequiredProperty $envelope 'schema' 'release signature'
    if ([int]$schema -ne 1) { throw 'Unsupported release signature schema.' }
    $algorithm = [string](Get-RequiredProperty $envelope 'algorithm' 'release signature')
    $signerThumb = [string](Get-RequiredProperty $envelope 'signerThumbprint' 'release signature')
    if ($signerThumb -notmatch '^[a-fA-F0-9]{40}$' -or $signerThumb -ine $ExpectedThumbprint) {
        throw 'Release signature thumbprint does not match trusted signer pin.'
    }

    $payload = Get-RequiredProperty $envelope 'payload' 'release signature'
    if ([int](Get-RequiredProperty $payload 'schema' 'signature payload') -ne 1) {
        throw 'Unsupported release signature payload schema.'
    }
    $channel = [string](Get-RequiredProperty $payload 'channel' 'signature payload')
    $appVersion = [string](Get-RequiredProperty $payload 'appVersion' 'signature payload')
    $pkgVersion = [string](Get-RequiredProperty $payload 'packageVersion' 'signature payload')
    $target = [string](Get-RequiredProperty $payload 'target' 'signature payload')
    $zipSha = [string](Get-RequiredProperty $payload 'zipSha256' 'signature payload')
    $manSha = [string](Get-RequiredProperty $payload 'manifestSha256' 'signature payload')

    if ($channel -cne [string]$Manifest.channel) { throw 'Release signature channel mismatch.' }
    if ($appVersion -cne [string]$Manifest.appVersion) { throw 'Release signature appVersion mismatch.' }
    if ($pkgVersion -cne $ExpectedCandidateVersion.ToString() -or $pkgVersion -cne [string]$Manifest.packageVersion) {
        throw 'Release signature packageVersion mismatch.'
    }
    if ($target -cne [string]$Manifest.target) { throw 'Release signature target mismatch.' }
    if ($zipSha -ine $ExpectedZipHash) { throw 'Release signature zipSha256 mismatch.' }
    if ($manSha -ine $ManifestSha256) { throw 'Release signature manifestSha256 mismatch.' }

    $canonical = Build-CanonicalReleaseText -Channel $channel -AppVersion $appVersion `
        -PackageVersion $pkgVersion -Target $target -ZipSha256 $zipSha `
        -ManifestSha256 $manSha -SignerThumbprint $ExpectedThumbprint
    $canonicalBytes = [Text.Encoding]::UTF8.GetBytes($canonical)
    $sigBase64 = [string](Get-RequiredProperty $envelope 'signatureBase64' 'release signature')
    $sigBytes = [Convert]::FromBase64String($sigBase64)

    $verified = $false
    if ($algorithm -ceq 'RSA-SHA256') {
        $rsa = [System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($Cert)
        if ($null -eq $rsa) { throw 'Trusted certificate does not contain an RSA public key.' }
        if ($rsa.KeySize -lt 2048) { throw 'Trusted RSA key size must be at least 2048 bits.' }
        $verified = $rsa.VerifyData($canonicalBytes, $sigBytes, [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
    } elseif ($algorithm -ceq 'ECDSA-SHA256') {
        $ecdsa = [System.Security.Cryptography.X509Certificates.ECDsaCertificateExtensions]::GetECDsaPublicKey($Cert)
        if ($null -eq $ecdsa) { throw 'Trusted certificate does not contain an ECDSA public key.' }
        if ($ecdsa.KeySize -lt 256) { throw 'Trusted ECDSA key size must be at least 256 bits.' }
        $verified = $ecdsa.VerifyData($canonicalBytes, $sigBytes, [System.Security.Cryptography.HashAlgorithmName]::SHA256)
    } else {
        throw "Unsupported release signature algorithm: $algorithm"
    }

    if (-not $verified) {
        throw 'Release cryptographic signature verification failed.'
    }
}

function Read-ZipManifestAndPreflight([IO.Compression.ZipArchive]$Archive, [version]$ExpectedCandidateVersion) {
    $entries = @($Archive.Entries)
    if ($entries.Count -eq 0) { throw 'Candidate ZIP is empty.' }
    if ($entries.Count -gt $script:MaxZipEntries) { throw 'Candidate ZIP exceeds maximum entry count.' }

    $entryMap = [Collections.Generic.Dictionary[string, IO.Compression.ZipArchiveEntry]]::new([StringComparer]::OrdinalIgnoreCase)
    [int64]$totalDeclaredBytes = 0
    foreach ($entry in $entries) {
        Assert-SafeRelativePath $entry.FullName
        if ($entryMap.ContainsKey($entry.FullName)) {
            throw "Duplicate ZIP entry: $($entry.FullName)"
        }
        if ($entry.Length -lt 0) { throw "Negative ZIP entry size: $($entry.FullName)" }
        $totalDeclaredBytes += $entry.Length
        if ($totalDeclaredBytes -gt $script:MaxTotalExtractedBytes) {
            throw 'Candidate ZIP total uncompressed size exceeds safety limit.'
        }
        $entryMap[$entry.FullName] = $entry
    }

    if (-not $entryMap.ContainsKey('package-manifest.json')) {
        throw 'Candidate ZIP is missing package-manifest.json.'
    }
    $manifestEntry = $entryMap['package-manifest.json']
    if ($manifestEntry.Length -le 0 -or $manifestEntry.Length -gt $script:MaxManifestBytes) {
        throw 'Candidate package-manifest.json size is out of bounds.'
    }

    $ms = [IO.MemoryStream]::new()
    $stream = $manifestEntry.Open()
    try {
        $buffer = New-Object byte[] 65536
        [int64]$readTotal = 0
        while (($read = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
            $readTotal += $read
            if ($readTotal -gt $script:MaxManifestBytes -or $readTotal -gt $manifestEntry.Length) {
                throw 'package-manifest.json stream exceeds declared size.'
            }
            $ms.Write($buffer, 0, $read)
        }
        if ($readTotal -ne $manifestEntry.Length) {
            throw 'package-manifest.json stream length mismatch.'
        }
    } finally { $stream.Dispose() }

    $manifestBytes = $ms.ToArray()
    $ms.Dispose()
    $manifestSha256 = Get-BytesSha256 $manifestBytes
    $manifestJson = [Text.Encoding]::UTF8.GetString($manifestBytes)
    $manifest = $manifestJson | ConvertFrom-Json

    if ($manifest.schema -ne 1 -or $manifest.channel -cne $script:ExpectedChannel -or $manifest.publicReleaseAllowed -ne $false) {
        throw 'Unexpected candidate package manifest or channel.'
    }
    $targetVal = [string](Get-RequiredProperty $manifest 'target' 'candidate manifest')
    if ($targetVal -cne $script:ExpectedTarget) {
        throw "Unsupported package target architecture: $targetVal"
    }
    $pkgVerText = [string](Get-RequiredProperty $manifest 'packageVersion' 'candidate manifest')
    if ($pkgVerText -notmatch '^\d+\.\d+\.\d+\.\d+$') {
        throw "Invalid candidate packageVersion in manifest: $pkgVerText"
    }
    if ([version]$pkgVerText -ne $ExpectedCandidateVersion) {
        throw 'Candidate manifest packageVersion does not match trusted CandidateVersion.'
    }
    $null = Get-RequiredProperty $manifest 'appVersion' 'candidate manifest'
    $manifestFiles = @(Get-RequiredProperty $manifest 'files' 'candidate manifest')
    if ($manifestFiles.Count -eq 0) { throw 'Candidate manifest files list is empty.' }

    $expectedPaths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    [void]$expectedPaths.Add('package-manifest.json')
    foreach ($f in $manifestFiles) {
        $fPath = [string](Get-RequiredProperty $f 'path' 'manifest file entry')
        Assert-SafeRelativePath $fPath
        if (-not $expectedPaths.Add($fPath)) {
            throw "Duplicate manifest file entry: $fPath"
        }
        if (-not $entryMap.ContainsKey($fPath)) {
            throw "ZIP is missing file listed in manifest: $fPath"
        }
        $zipEntry = $entryMap[$fPath]
        $declaredSize = [int64](Get-RequiredProperty $f 'size' "manifest entry $fPath")
        $declaredHash = [string](Get-RequiredProperty $f 'sha256' "manifest entry $fPath")
        if ($declaredSize -lt 0 -or $zipEntry.Length -ne $declaredSize) {
            throw "ZIP entry size mismatch with manifest: $fPath"
        }
        if ($declaredHash -notmatch '^[a-fA-F0-9]{64}$') {
            throw "Invalid SHA-256 format in manifest: $fPath"
        }
    }
    if (-not $expectedPaths.Contains('Noveloud.exe')) {
        throw 'Candidate manifest does not contain Noveloud.exe.'
    }
    $audioTools = Get-RequiredProperty $manifest 'audioTools' 'candidate manifest'
    if ([string](Get-RequiredProperty $audioTools 'ffmpegPath' 'candidate audioTools') -cne 'ffmpeg/ffmpeg.exe' -or
        [string](Get-RequiredProperty $audioTools 'ffprobePath' 'candidate audioTools') -cne 'ffmpeg/ffprobe.exe' -or
        [string](Get-RequiredProperty $audioTools 'pinPath' 'candidate audioTools') -cne 'licenses/ffmpeg/ffmpeg-pin.json') {
        throw 'Candidate manifest has invalid audioTools paths.'
    }
    foreach ($reqAudio in @('ffmpeg/ffmpeg.exe', 'ffmpeg/ffprobe.exe', 'licenses/ffmpeg/ffmpeg-pin.json', 'licenses/ffmpeg/FFMPEG-NOTICE.txt')) {
        if (-not $expectedPaths.Contains($reqAudio)) {
            throw "Candidate manifest does not contain required bundled audio artifact: $reqAudio"
        }
    }
    foreach ($zipPath in $entryMap.Keys) {
        if (-not $expectedPaths.Contains($zipPath)) {
            throw "ZIP contains unlisted entry: $zipPath"
        }
    }

    [pscustomobject]@{
        Manifest = $manifest
        ManifestSha256 = $manifestSha256
    }
}

function Expand-VerifiedZip([IO.Compression.ZipArchive]$Archive, [string]$DestinationRoot) {
    $destPrefix = [IO.Path]::GetFullPath($DestinationRoot).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    $buffer = New-Object byte[] 65536
    foreach ($entry in $Archive.Entries) {
        Assert-SafeRelativePath $entry.FullName
        $relativeWin = $entry.FullName.Replace('/', [IO.Path]::DirectorySeparatorChar)
        $targetPath = [IO.Path]::GetFullPath((Join-Path $DestinationRoot $relativeWin))
        if (-not $targetPath.StartsWith($destPrefix, [StringComparison]::OrdinalIgnoreCase)) {
            throw "ZIP traversal blocked: $($entry.FullName)"
        }
        $parent = Split-Path -Parent $targetPath
        if (-not (Test-Path -LiteralPath $parent)) {
            [void](New-Item -ItemType Directory -Path $parent -Force)
        }
        $null = Assert-NotReparsePoint $parent "staging directory $parent"
        $inStream = $entry.Open()
        $outStream = [IO.File]::Open($targetPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try {
            [int64]$written = 0
            while (($read = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                $written += $read
                if ($written -gt $entry.Length) {
                    throw "ZIP entry exceeded declared length during extraction: $($entry.FullName)"
                }
                $outStream.Write($buffer, 0, $read)
            }
            if ($written -ne $entry.Length) {
                throw "ZIP entry truncated during extraction: $($entry.FullName)"
            }
        } finally {
            $outStream.Dispose()
            $inStream.Dispose()
        }
    }
}

function Assert-InstalledDirectory(
    [string]$Root,
    [version]$ExpectedPackageVersion,
    [string]$ExpectedSignerThumbprint,
    [bool]$RequireAuthenticode,
    [bool]$IdleConfirmed,
    [version]$PreviousVersionForPolicy
) {
    $null = Assert-RegularDirectory $Root 'application directory'
    # An installed or rolled-back pre-Noveloud/pre-43 release may still use the old layout without bundled FFmpeg.
    $manifest = Assert-Payload $Root -AllowLegacyStudio:(!$RequireAuthenticode) -AllowLegacyAudioTools:(!$RequireAuthenticode)
    $pkgVer = [string](Get-RequiredProperty $manifest 'packageVersion' 'installed manifest')
    if ($pkgVer -notmatch '^\d+\.\d+\.\d+\.\d+$' -or [version]$pkgVer -ne $ExpectedPackageVersion) {
        throw "Payload packageVersion ($pkgVer) does not match expected version ($ExpectedPackageVersion)."
    }

    $manifestEntry = @($manifest.files | Where-Object { $_.path -in @('Noveloud.exe', 'story-audiobook-native.exe') })[0]
    $exePath = Join-Path $Root $manifestEntry.path
    Assert-X64Executable $exePath
    $actualVersion = (Get-Item -LiteralPath $exePath).VersionInfo.FileVersionRaw
    if (-not $actualVersion -or $actualVersion -ne $ExpectedPackageVersion) {
        throw "Noveloud.exe FileVersionRaw ($actualVersion) does not match expected version ($ExpectedPackageVersion)."
    }

    $mcpPath = Join-Path $Root 'reader-mcp.exe'
    if (Test-Path -LiteralPath $mcpPath -PathType Leaf) {
        Assert-X64Executable $mcpPath
    }
    if ($RequireAuthenticode) {
        Assert-X64Executable (Join-Path $Root 'ffmpeg/ffmpeg.exe')
        Assert-X64Executable (Join-Path $Root 'ffmpeg/ffprobe.exe')
    }

    if ($RequireAuthenticode) {
        $exeSig = Get-AuthenticodeSignature -LiteralPath $exePath
        $exeSigner = if ($exeSig.SignerCertificate) { $exeSig.SignerCertificate.Thumbprint } else { '' }
        $runningCount = Get-RunningAppProcessCount $Root
        $rejection = Get-UpdateRejection `
            -ActualSha256 (Get-Sha256 $exePath) `
            -ExpectedSha256 ([string]$manifestEntry.sha256) `
            -SignatureStatus ([string]$exeSig.Status) `
            -ActualSigner $exeSigner `
            -ExpectedSigner $ExpectedSignerThumbprint `
            -CurrentVersion $PreviousVersionForPolicy `
            -CandidateVersion $ExpectedPackageVersion `
            -ActualVersion $actualVersion `
            -ApplicationIdle $IdleConfirmed `
            -RunningProcessCount $runningCount
        if ($rejection) {
            throw "Update rejected: $rejection"
        }

        foreach ($file in Get-PayloadFiles $Root) {
            $ext = $file.Extension.ToLowerInvariant()
            if ($ext -in @('.exe', '.dll') -and $file.FullName -ine $exePath) {
                $peSig = Get-AuthenticodeSignature -LiteralPath $file.FullName
                $peSigner = if ($peSig.SignerCertificate) { $peSig.SignerCertificate.Thumbprint } else { '' }
                if ([string]$peSig.Status -ne 'Valid' -or $peSigner -ine $ExpectedSignerThumbprint) {
                    throw "Update rejected: Authenticode signature invalid or signer mismatch for $($file.Name)"
                }
            }
        }
    }
    $manifest
}

# --- Entry validation (fail-closed before acquiring lock) ---
$installFull = Assert-RegularDirectory $InstallRoot 'InstallRoot'
$zipFull = Assert-RegularFile $CandidateZip 'CandidateZip'
$sigFull = Assert-RegularFile $ReleaseSignaturePath 'ReleaseSignaturePath'
$certFull = Assert-RegularFile $TrustedCertificatePath 'TrustedCertificatePath'

if ($CandidateVersion -le $CurrentVersion) {
    throw 'Update rejected: candidate is not newer than the installed version'
}
Assert-ApplicationIdleState $installFull ([bool]$ApplicationIdle)

$installParent = Split-Path -Parent $installFull
if (-not $installParent) { throw 'InstallRoot must have a parent directory for atomic same-volume maintenance.' }
if (-not $MaintenanceRoot) {
    $MaintenanceRoot = Join-Path $installParent '.portable-maintenance'
}
$null = Assert-NotReparsePoint $installParent 'InstallRoot parent'
if (Test-Path -LiteralPath $MaintenanceRoot) {
    $maintFull = Assert-RegularDirectory $MaintenanceRoot 'MaintenanceRoot'
} else {
    $maintParent = Split-Path -Parent ([IO.Path]::GetFullPath($MaintenanceRoot))
    if ($maintParent -and (Test-Path -LiteralPath $maintParent)) {
        $null = Assert-NotReparsePoint $maintParent 'MaintenanceRoot parent'
    }
    [void](New-Item -ItemType Directory -Path $MaintenanceRoot)
    $maintFull = Assert-RegularDirectory $MaintenanceRoot 'MaintenanceRoot'
}

if ([IO.Path]::GetPathRoot($maintFull) -ine [IO.Path]::GetPathRoot($installFull)) {
    throw 'MaintenanceRoot must reside on the same volume as InstallRoot for atomic swap.'
}
$installPrefix = $installFull + [IO.Path]::DirectorySeparatorChar
$maintPrefix = $maintFull + [IO.Path]::DirectorySeparatorChar
if ($maintFull -ieq $installFull -or
    $maintFull.StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase) -or
    $installFull.StartsWith($maintPrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'MaintenanceRoot and InstallRoot must be disjoint directories.'
}

$lockId = (Get-StringSha256 ($installFull.ToLowerInvariant())).Substring(0, 16)
$lockPath = Join-Path $maintFull "portable-update-$lockId.lock"
if (Test-Path -LiteralPath $lockPath) {
    $null = Assert-NotReparsePoint $lockPath 'maintenance lock file'
}

$launchGate = Join-Path $installParent '.StoryAudiobookNative.updating'
$launchGuard = $null
$lockStream = $null
$zipGuard = $null
$sigGuard = $null
$certGuard = $null
$trustedCert = $null
$archive = $null
$stagingDir = $null
$backupDir = $null
$failedDir = $null

try {
    try {
        $lockStream = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    } catch {
        throw "Maintenance lock unavailable ($lockPath): $($_.Exception.Message)"
    }
    $lockRecord = ([ordered]@{
        pid = $PID
        startedUtc = [DateTimeOffset]::UtcNow.ToString('o')
        installRoot = $installFull
        currentVersion = $CurrentVersion.ToString()
        candidateVersion = $CandidateVersion.ToString()
    } | ConvertTo-Json -Compress) + "`n"
    $lockBytes = [Text.Encoding]::UTF8.GetBytes($lockRecord)
    $lockStream.SetLength(0)
    $lockStream.Position = 0
    $lockStream.Write($lockBytes, 0, $lockBytes.Length)
    $lockStream.Flush()

    # Always use the same sibling gate, including with a custom MaintenanceRoot.
    # Never truncate, overwrite or delete an existing file in the install parent.
    if (Test-Path -LiteralPath $launchGate) {
        $null = Assert-RegularFile $launchGate 'Application launch gate'
    }
    $launchGuard = [IO.File]::Open($launchGate, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    # Re-check idle state under the maintenance lock and hold read guards on input artifacts.
    Assert-ApplicationIdleState $installFull ([bool]$ApplicationIdle)
    $zipGuard = [IO.File]::Open($zipFull, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    $sigGuard = [IO.File]::Open($sigFull, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    $certGuard = [IO.File]::Open($certFull, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)

    # Verify the currently installed portable directory before touching anything.
    $null = Assert-InstalledDirectory -Root $installFull -ExpectedPackageVersion $CurrentVersion `
        -ExpectedSignerThumbprint $ExpectedSignerThumbprint -RequireAuthenticode:$false `
        -IdleConfirmed ([bool]$ApplicationIdle) -PreviousVersionForPolicy $CurrentVersion

    # Verify trusted ZIP digest and inspect ZIP metadata before extracting.
    $actualZipSha256 = Get-Sha256 $zipFull
    if ($actualZipSha256 -ine $ExpectedZipSha256) {
        throw 'Update rejected: candidate ZIP SHA-256 mismatch'
    }
    $trustedCert = Get-TrustedCertificate $certFull $ExpectedSignerThumbprint
    $archive = [IO.Compression.ZipFile]::OpenRead($zipFull)
    $zipInfo = Read-ZipManifestAndPreflight $archive $CandidateVersion

    # Verify detached cryptographic signature over canonical release envelope before staging files.
    Assert-ReleaseSignature -SignaturePath $sigFull -Cert $trustedCert `
        -ExpectedThumbprint $ExpectedSignerThumbprint -ExpectedZipHash $actualZipSha256 `
        -ManifestSha256 $zipInfo.ManifestSha256 -Manifest $zipInfo.Manifest `
        -ExpectedCandidateVersion $CandidateVersion

    # Stage and verify extracted payload + PE Authenticode + UpdatePolicy gate.
    $runTag = [DateTimeOffset]::UtcNow.ToString('yyyyMMddTHHmmssZ') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 12)
    $stagingDir = Join-Path $maintFull "staging-$runTag"
    [void](New-Item -ItemType Directory -Path $stagingDir)
    Expand-VerifiedZip $archive $stagingDir
    $archive.Dispose()
    $archive = $null

    $stagedManifest = Assert-InstalledDirectory -Root $stagingDir -ExpectedPackageVersion $CandidateVersion `
        -ExpectedSignerThumbprint $ExpectedSignerThumbprint -RequireAuthenticode:$true `
        -IdleConfirmed ([bool]$ApplicationIdle) -PreviousVersionForPolicy $CurrentVersion

    # Final idle re-check under the lock immediately before swap.
    Assert-ApplicationIdleState $installFull ([bool]$ApplicationIdle)

    if ($VerifyOnly) {
        return [pscustomobject]@{
            updated = $false
            verifiedOnly = $true
            rolledBack = $false
            installRoot = $installFull
            previousVersion = $CurrentVersion.ToString()
            candidateVersion = $CandidateVersion.ToString()
            appVersion = [string]$stagedManifest.appVersion
            zipSha256 = $actualZipSha256
            manifestSha256 = $zipInfo.ManifestSha256
            signerThumbprint = $ExpectedSignerThumbprint.ToUpperInvariant()
            backupPath = $null
            lockPath = $lockPath
        }
    }

    $backupsParent = Join-Path $maintFull 'backups'
    if (-not (Test-Path -LiteralPath $backupsParent)) {
        [void](New-Item -ItemType Directory -Path $backupsParent)
    } else {
        $null = Assert-NotReparsePoint $backupsParent 'backups directory'
    }
    $installLeaf = Split-Path -Leaf $installFull
    $backupDir = Join-Path $backupsParent "$installLeaf-$CurrentVersion-$runTag"
    $failedDir = Join-Path $maintFull "failed-$runTag"

    $movedOldToBackup = $false
    $movedNewToInstall = $false
    try {
        [IO.Directory]::Move($installFull, $backupDir)
        $movedOldToBackup = $true

        [IO.Directory]::Move($stagingDir, $installFull)
        $movedNewToInstall = $true
        $stagingDir = $null

        $installedManifest = Assert-InstalledDirectory -Root $installFull -ExpectedPackageVersion $CandidateVersion `
            -ExpectedSignerThumbprint $ExpectedSignerThumbprint -RequireAuthenticode:$true `
            -IdleConfirmed ([bool]$ApplicationIdle) -PreviousVersionForPolicy $CurrentVersion

        if ($PostSwapVerify) {
            $hookResult = & $PostSwapVerify $installFull
            if ($hookResult -is [bool] -and -not $hookResult) {
                throw 'Post-swap verification hook returned false.'
            }
        }
    } catch {
        $swapError = $_.Exception.Message
        if ($movedOldToBackup) {
            try {
                if ($movedNewToInstall -and (Test-Path -LiteralPath $installFull)) {
                    [IO.Directory]::Move($installFull, $failedDir)
                }
                if (-not (Test-Path -LiteralPath $installFull)) {
                    [IO.Directory]::Move($backupDir, $installFull)
                }
                $null = Assert-InstalledDirectory -Root $installFull -ExpectedPackageVersion $CurrentVersion `
                    -ExpectedSignerThumbprint $ExpectedSignerThumbprint -RequireAuthenticode:$false `
                    -IdleConfirmed ([bool]$ApplicationIdle) -PreviousVersionForPolicy $CurrentVersion
            } catch {
                throw "CRITICAL: Portable update failed ($swapError) AND atomic rollback verification failed ($($_.Exception.Message)). Backup location: $backupDir"
            }
            if (Test-Path -LiteralPath $failedDir) {
                Remove-Item -LiteralPath $failedDir -Recurse -Force -ErrorAction SilentlyContinue
            }
            throw "Portable update failed and was atomically rolled back to ${CurrentVersion}: $swapError"
        }
        throw
    }

    [pscustomobject]@{
        updated = $true
        verifiedOnly = $false
        rolledBack = $false
        installRoot = $installFull
        previousVersion = $CurrentVersion.ToString()
        installedVersion = $CandidateVersion.ToString()
        appVersion = [string]$installedManifest.appVersion
        zipSha256 = $actualZipSha256
        manifestSha256 = $zipInfo.ManifestSha256
        signerThumbprint = $ExpectedSignerThumbprint.ToUpperInvariant()
        backupPath = $backupDir
        lockPath = $lockPath
    }
} finally {
    if ($archive) { $archive.Dispose() }
    if ($trustedCert) { $trustedCert.Dispose() }
    if ($certGuard) { $certGuard.Dispose() }
    if ($sigGuard) { $sigGuard.Dispose() }
    if ($zipGuard) { $zipGuard.Dispose() }
    if ($stagingDir -and (Test-Path -LiteralPath $stagingDir)) {
        Remove-Item -LiteralPath $stagingDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($launchGuard) { $launchGuard.Dispose() }
    if ($lockStream) {
        $lockStream.Dispose()
        Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
    }
}
