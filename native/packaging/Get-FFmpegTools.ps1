[CmdletBinding()]
param(
    [string]$Destination,
    [string]$ArchivePath,
    [string]$CacheDirectory
)
. "$PSScriptRoot/Common.ps1"

$nativeRoot = Split-Path -Parent $PSScriptRoot
$pin = Get-FFmpegPin
$toolRoot = if ($CacheDirectory) { $CacheDirectory } else { Join-Path $nativeRoot '.tools/ffmpeg' }
if (-not $Destination) {
    $Destination = Join-Path $toolRoot ([string]$pin.id)
}

if (Test-Path -LiteralPath $Destination) {
    $verified = Assert-FFmpegDirectory -Directory $Destination -Pin $pin
    Write-Output "Verified existing pinned FFmpeg tools: $($verified.Directory)"
    return
}

$destParent = Split-Path -Parent ([IO.Path]::GetFullPath($Destination))
if (-not (Test-Path -LiteralPath $destParent)) {
    [void](New-Item -ItemType Directory -Path $destParent -Force)
}
$null = Assert-NoReparsePoint $destParent 'FFmpeg destination parent'

$zipPath = $null
if ($ArchivePath) {
    if (-not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) {
        throw "Supplied FFmpeg archive not found: $ArchivePath"
    }
    $null = Assert-NoReparsePoint $ArchivePath 'FFmpeg archive'
    $zipPath = (Resolve-Path -LiteralPath $ArchivePath).Path
} else {
    if (-not (Test-Path -LiteralPath $toolRoot)) {
        [void](New-Item -ItemType Directory -Path $toolRoot -Force)
    }
    $null = Assert-NoReparsePoint $toolRoot 'FFmpeg cache directory'
    $zipPath = Join-Path $toolRoot ([string]$pin.archive.filename)
    if (-not (Test-Path -LiteralPath $zipPath)) {
        $uri = [Uri]([string]$pin.archive.url)
        if ($uri.Scheme -cne 'https' -or -not [string]::IsNullOrEmpty($uri.UserInfo)) {
            throw "Refusing non-HTTPS or credentialed FFmpeg URL: $($pin.archive.url)"
        }
        $partPath = "$zipPath.part-$([guid]::NewGuid().ToString('N'))"
        $previousProgress = $ProgressPreference
        $ProgressPreference = 'SilentlyContinue'
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $client = [Net.WebClient]::new()
        $client.Headers.Add('User-Agent', 'Noveloud-Packaging')
        try {
            $client.DownloadFile($uri, $partPath)
            if ((Get-Item -LiteralPath $partPath).Length -ne [int64]$pin.archive.size -or
                (Get-Sha256 $partPath) -cne ([string]$pin.archive.sha256)) {
                throw 'Downloaded FFmpeg archive size or SHA-256 mismatch; aborting.'
            }
            [IO.File]::Move($partPath, $zipPath)
        } finally {
            $client.Dispose()
            $ProgressPreference = $previousProgress
            if (Test-Path -LiteralPath $partPath) {
                Remove-Item -LiteralPath $partPath -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

$zipItem = Assert-NoReparsePoint $zipPath 'FFmpeg archive'
if ($zipItem.Length -ne [int64]$pin.archive.size) {
    throw "FFmpeg archive size mismatch ($($zipItem.Length) != $($pin.archive.size))."
}
if ((Get-Sha256 $zipPath) -cne ([string]$pin.archive.sha256)) {
    throw 'FFmpeg archive SHA-256 mismatch; binaries will not be extracted.'
}

Add-Type -AssemblyName System.IO.Compression.FileSystem

$stageDir = Join-Path $destParent ('.stage-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $stageDir)
try {
    $allowlist = @(
        @{ entry = [string]$pin.binaries.ffmpeg.archiveEntry; dest = 'ffmpeg.exe'; size = [int64]$pin.binaries.ffmpeg.size; sha256 = [string]$pin.binaries.ffmpeg.sha256 },
        @{ entry = [string]$pin.binaries.ffprobe.archiveEntry; dest = 'ffprobe.exe'; size = [int64]$pin.binaries.ffprobe.size; sha256 = [string]$pin.binaries.ffprobe.sha256 },
        @{ entry = [string]$pin.archiveLicense.archiveEntry; dest = 'LICENSE.txt'; size = [int64]$pin.archiveLicense.size; sha256 = [string]$pin.archiveLicense.sha256 }
    )
    $archive = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $buffer = New-Object byte[] 65536
        foreach ($spec in $allowlist) {
            Assert-SafeRelativePath $spec.entry
            $matches = @($archive.Entries | Where-Object { $_.FullName -ceq $spec.entry })
            if ($matches.Count -ne 1) {
                throw "Expected exactly one archive entry for $($spec.entry), found $($matches.Count)."
            }
            $entry = $matches[0]
            if ($entry.Length -ne $spec.size) {
                throw "Archive entry size mismatch for $($spec.entry): $($entry.Length) != $($spec.size)."
            }
            $outPath = Join-Path $stageDir $spec.dest
            $inStream = $entry.Open()
            $outStream = [IO.File]::Open($outPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try {
                [int64]$written = 0
                while (($read = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                    $written += $read
                    if ($written -gt $spec.size) {
                        throw "Archive entry exceeded declared size: $($spec.entry)"
                    }
                    $outStream.Write($buffer, 0, $read)
                }
                if ($written -ne $spec.size) {
                    throw "Archive entry truncated: $($spec.entry)"
                }
            } finally {
                $outStream.Dispose()
                $inStream.Dispose()
            }
            if ((Get-Sha256 $outPath) -cne $spec.sha256) {
                throw "Extracted file SHA-256 mismatch for $($spec.dest)."
            }
        }
    } finally {
        $archive.Dispose()
    }

    $stagedPin = [ordered]@{
        schema = 1
        id = [string]$pin.id
        version = [string]$pin.version
        license = [string]$pin.license
        archiveSha256 = [string]$pin.archive.sha256
        ffmpegSha256 = [string]$pin.binaries.ffmpeg.sha256
        ffprobeSha256 = [string]$pin.binaries.ffprobe.sha256
        licenseSha256 = [string]$pin.archiveLicense.sha256
    }
    Write-Utf8 (Join-Path $stageDir 'staged-pin.json') (($stagedPin | ConvertTo-Json -Depth 5) + "`n")
    # Static PE/size/SHA-256 verification before moving avoids antivirus scan locks from
    # freshly executed binaries blocking the directory move on Windows.
    $null = Assert-FFmpegDirectory -Directory $stageDir -Pin $pin -SkipCapabilityCheck
    $moved = $false
    for ($attempt = 1; $attempt -le 5; $attempt++) {
        try {
            [IO.Directory]::Move($stageDir, $Destination)
            $moved = $true
            break
        } catch [IO.IOException] {
            if ($attempt -eq 5) { throw }
            Start-Sleep -Milliseconds (200 * $attempt)
        }
    }
    if ($moved) { $stageDir = $null }
} finally {
    if ($stageDir -and (Test-Path -LiteralPath $stageDir)) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

try {
    $verified = Assert-FFmpegDirectory -Directory $Destination -Pin $pin
} catch {
    if (Test-Path -LiteralPath $Destination) {
        Remove-Item -LiteralPath $Destination -Recurse -Force -ErrorAction SilentlyContinue
    }
    throw
}
Write-Output "Verified pinned LGPL FFmpeg/FFprobe tools: $($verified.Directory)"
