Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# ParentProcessId can outlive the parent and match a new process with a reused PID.
function Select-ProcessChildren([datetime]$Started, [object[]]$Candidates) {
    foreach ($child in $Candidates) {
        # Keep unknown timestamps and allow for CIM's lower precision.
        if ($null -eq $child.CreationDate -or $child.CreationDate -ge $Started.AddMilliseconds(-1)) {
            $child
        }
    }
}

function Write-Utf8([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, $Text.Replace("`r`n", "`n"), [Text.UTF8Encoding]::new($false))
}

function Get-Sha256([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# Search seekable binary streams with bounded memory. Latin-1 maps each byte to
# one character so ordinal search offsets are also byte offsets.
function Test-EmbeddedBytes([IO.Stream]$Outer, [IO.Stream]$Inner) {
    if (!$Inner.Length -or $Inner.Length -gt $Outer.Length) { return $false }
    $latin = [Text.Encoding]::GetEncoding(28591)
    $block = 32768
    $reader = [IO.BinaryReader]::new($Outer, $latin, $true)
    $payload = [IO.BinaryReader]::new($Inner, $latin, $true)
    try {
        $Inner.Position = 0
        $prefix = $latin.GetString($payload.ReadBytes(64))
        $last = $Outer.Length - $Inner.Length
        for ($offset = 0L; $offset -le $last; $offset += $block) {
            $Outer.Position = $offset
            # Overlap adjacent blocks so the prefix can straddle a boundary.
            $window = $latin.GetString($reader.ReadBytes($block + $prefix.Length - 1))
            $index = $window.IndexOf($prefix, [StringComparison]::Ordinal)
            while ($index -ge 0 -and $offset + $index -le $last) {
                $Outer.Position = $offset + $index + $prefix.Length
                $Inner.Position = $prefix.Length
                while ($Inner.Position -lt $Inner.Length) {
                    $part = $payload.ReadBytes($block)
                    $actual = $reader.ReadBytes($part.Length)
                    if (!$latin.GetString($part).Equals($latin.GetString($actual))) { break }
                    if ($Inner.Position -eq $Inner.Length) { return $true }
                }
                if ($prefix.Length -eq $Inner.Length) { return $true }
                $index = $window.IndexOf($prefix, $index + 1, [StringComparison]::Ordinal)
            }
        }
        return $false
    } finally { $reader.Dispose(); $payload.Dispose() }
}

function Test-DevelopmentBinary([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    $marker = [IO.MemoryStream]::new([Text.Encoding]::ASCII.GetBytes('.noveloud-dev'))
    try { Test-EmbeddedBytes $stream $marker } finally { $stream.Dispose(); $marker.Dispose() }
}

function Assert-SafeRelativePath([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path) -or $Path.Contains('\') -or
        $Path.StartsWith('/') -or $Path.Contains(':') -or
        @($Path.Split('/') | Where-Object { $_ -in @('', '.', '..') }).Count -gt 0) {
        throw "Unsafe package path: $Path"
    }
}

function Get-PayloadFiles([string]$Root) {
    $rootItem = Get-Item -LiteralPath $Root -Force
    if ($rootItem.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse point in payload.' }
    foreach ($item in Get-ChildItem -LiteralPath $Root -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Reparse point: $($item.Name)" }
        if ($item.PSIsContainer) { Get-PayloadFiles $item.FullName } else { $item }
    }
}

function Get-RelativeNames([string]$Root) {
    $prefix = [IO.Path]::GetFullPath($Root).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    [string[]]$names = @(Get-PayloadFiles $Root | ForEach-Object {
        $_.FullName.Substring($prefix.Length).Replace('\', '/')
    })
    [Array]::Sort($names, [StringComparer]::Ordinal)
    $names
}

function Assert-X64Executable([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    $reader = [IO.BinaryReader]::new($stream)
    try {
        if ($stream.Length -lt 128 -or $reader.ReadUInt16() -ne 0x5a4d) { throw 'Expected Windows PE executable.' }
        $stream.Position = 0x3c
        $offset = $reader.ReadUInt32()
        if ($offset -gt ($stream.Length - 6)) { throw 'Invalid PE header offset.' }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Expected a Windows x64 (AMD64) executable.'
        }
    } finally { $reader.Dispose(); $stream.Dispose() }
}

function Assert-NoReparsePoint([string]$Path, [string]$Label) {
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Reparse point rejected ($Label): $Path"
    }
    $item
}

function Get-FFmpegPin([string]$PinPath) {
    if (-not $PinPath) { $PinPath = Join-Path $PSScriptRoot 'ffmpeg-pin.json' }
    $null = Assert-NoReparsePoint $PinPath 'FFmpeg pin'
    $pin = Get-Content -LiteralPath $PinPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($pin.schema -ne 1 -or $pin.platform -cne 'win64' -or $pin.publicReleaseAllowed -ne $false) {
        throw 'Unsupported FFmpeg pin schema, platform or release gate.'
    }
    foreach ($tool in @('ffmpeg', 'ffprobe')) {
        $entry = $pin.binaries.$tool
        if ($null -eq $entry) { throw "Missing pinned binary entry: $tool" }
        Assert-SafeRelativePath ([string]$entry.payloadPath)
        Assert-SafeRelativePath ([string]$entry.archiveEntry)
        if ([string]$entry.payloadPath -cne "ffmpeg/$tool.exe") {
            throw "Unexpected bundled payload path for ${tool}: $($entry.payloadPath)"
        }
        if ([int64]$entry.size -le 0 -or ([string]$entry.sha256) -cnotmatch '^[a-f0-9]{64}$') {
            throw "Invalid pinned size or SHA-256 for $tool."
        }
    }
    if ($null -eq $pin.archiveLicense -or [int64]$pin.archiveLicense.size -le 0 -or
        ([string]$pin.archiveLicense.sha256) -cnotmatch '^[a-f0-9]{64}$') {
        throw 'Invalid archiveLicense entry in FFmpeg pin.'
    }
    Assert-SafeRelativePath ([string]$pin.archiveLicense.archiveEntry)
    $notices = @($pin.notices)
    if ($notices.Count -eq 0) { throw 'FFmpeg pin must list at least one notice file.' }
    foreach ($n in $notices) {
        Assert-SafeRelativePath ([string]$n.sourceFile)
        Assert-SafeRelativePath ([string]$n.payloadPath)
        if ([int64]$n.size -le 0 -or ([string]$n.sha256) -cnotmatch '^[a-f0-9]{64}$') {
            throw "Invalid FFmpeg notice pin: $($n.name)"
        }
    }
    $pin
}

function Assert-FFmpegCapabilities([string]$FfmpegExe, [string]$FfprobeExe, $Pin) {
    $null = Assert-NoReparsePoint $FfmpegExe 'ffmpeg.exe'
    $null = Assert-NoReparsePoint $FfprobeExe 'ffprobe.exe'
    Assert-X64Executable $FfmpegExe
    Assert-X64Executable $FfprobeExe

    $ffVersion = @(& $FfmpegExe -version 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -version failed with exit code $LASTEXITCODE" }
    $ffText = ($ffVersion -join "`n")
    if ($Pin.version -and -not $ffText.Contains([string]$Pin.version)) {
        throw "ffmpeg version does not match pinned version ($($Pin.version))."
    }
    $configLine = ($ffVersion | Where-Object { $_ -like 'configuration:*' } | Select-Object -First 1)
    if (-not $configLine) { throw 'ffmpeg -version did not report configuration flags.' }
    foreach ($forbidden in @($Pin.requiredCapabilities.forbidFlags)) {
        if ($configLine -match "(?:^|\s)$([regex]::Escape($forbidden))(?:\s|$)") {
            throw "Forbidden FFmpeg build flag present: $forbidden"
        }
    }
    foreach ($requiredFlag in @($Pin.requiredCapabilities.requireFlags)) {
        if ($configLine -notmatch "(?:^|\s)$([regex]::Escape($requiredFlag))(?:\s|$)") {
            throw "Required FFmpeg build flag missing: $requiredFlag"
        }
    }

    $fpVersion = @(& $FfprobeExe -version 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffprobe -version failed with exit code $LASTEXITCODE" }
    $fpText = ($fpVersion -join "`n")
    if ($Pin.version -and -not $fpText.Contains([string]$Pin.version)) {
        throw "ffprobe version does not match pinned version ($($Pin.version))."
    }
    $fpConfig = ($fpVersion | Where-Object { $_ -like 'configuration:*' } | Select-Object -First 1)
    if (-not $fpConfig) { throw 'ffprobe -version did not report configuration flags.' }
    foreach ($forbidden in @($Pin.requiredCapabilities.forbidFlags)) {
        if ($fpConfig -match "(?:^|\s)$([regex]::Escape($forbidden))(?:\s|$)") {
            throw "Forbidden FFprobe build flag present: $forbidden"
        }
    }

    $encoders = @(& $FfmpegExe -hide_banner -encoders 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -encoders failed with exit code $LASTEXITCODE" }
    foreach ($enc in @($Pin.requiredCapabilities.encoders)) {
        $pat = "^\s+[A-Z\.]{6}\s+$([regex]::Escape($enc))\b"
        if (-not (@($encoders | Where-Object { $_ -match $pat }).Count -gt 0)) {
            throw "Required FFmpeg encoder missing: $enc"
        }
    }

    $decoders = @(& $FfmpegExe -hide_banner -decoders 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -decoders failed with exit code $LASTEXITCODE" }
    foreach ($dec in @($Pin.requiredCapabilities.decoders)) {
        $pat = "^\s+[A-Z\.]{6}\s+$([regex]::Escape($dec))\b"
        if (-not (@($decoders | Where-Object { $_ -match $pat }).Count -gt 0)) {
            throw "Required FFmpeg decoder missing: $dec"
        }
    }

    $formats = @(& $FfmpegExe -hide_banner -formats 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -formats failed with exit code $LASTEXITCODE" }
    foreach ($fmt in @($Pin.requiredCapabilities.formats)) {
        $pat = "^\s+[DE ]{2}\s+([^ ]*,)?$([regex]::Escape($fmt))(,| |$)"
        if (-not (@($formats | Where-Object { $_ -match $pat }).Count -gt 0)) {
            throw "Required FFmpeg format missing: $fmt"
        }
    }

    $filters = @(& $FfmpegExe -hide_banner -filters 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -filters failed with exit code $LASTEXITCODE" }
    foreach ($flt in @($Pin.requiredCapabilities.filters)) {
        $pat = "^\s+[TSC\.]{2,4}\s+$([regex]::Escape($flt))\b"
        if (-not (@($filters | Where-Object { $_ -match $pat }).Count -gt 0)) {
            throw "Required FFmpeg filter missing: $flt"
        }
    }
}

function Assert-FFmpegDirectory([string]$Directory, $Pin, [switch]$SkipCapabilityCheck) {
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) {
        throw "Staged FFmpeg directory not found: $Directory. Run packaging/Get-FFmpegTools.ps1 first."
    }
    $dirItem = Assert-NoReparsePoint $Directory 'FFmpeg directory'
    $fullDir = [IO.Path]::GetFullPath($dirItem.FullName)
    foreach ($item in Get-ChildItem -LiteralPath $fullDir -Force) {
        $null = Assert-NoReparsePoint $item.FullName "FFmpeg staged item $($item.Name)"
        if ($item.PSIsContainer) { throw "Unexpected subdirectory in staged FFmpeg directory: $($item.Name)" }
        if ($item.Name -notin @('ffmpeg.exe', 'ffprobe.exe', 'LICENSE.txt', 'staged-pin.json')) {
            throw "Unexpected file in staged FFmpeg directory: $($item.Name)"
        }
    }
    $ffmpegPath = Join-Path $fullDir 'ffmpeg.exe'
    $ffprobePath = Join-Path $fullDir 'ffprobe.exe'
    $licensePath = Join-Path $fullDir 'LICENSE.txt'
    foreach ($pair in @(
        @{ path = $ffmpegPath; spec = $Pin.binaries.ffmpeg; exe = $true; label = 'ffmpeg.exe' },
        @{ path = $ffprobePath; spec = $Pin.binaries.ffprobe; exe = $true; label = 'ffprobe.exe' },
        @{ path = $licensePath; spec = $Pin.archiveLicense; exe = $false; label = 'LICENSE.txt' }
    )) {
        if (-not (Test-Path -LiteralPath $pair.path -PathType Leaf)) {
            throw "Missing required staged FFmpeg file: $($pair.label)"
        }
        $item = Assert-NoReparsePoint $pair.path $pair.label
        if ($item.Length -ne [int64]$pair.spec.size) {
            throw "Staged $($pair.label) size mismatch ($($item.Length) != $($pair.spec.size))."
        }
        if ((Get-Sha256 $pair.path) -cne ([string]$pair.spec.sha256)) {
            throw "Staged $($pair.label) SHA-256 mismatch against pinned manifest."
        }
        if ($pair.exe) { Assert-X64Executable $pair.path }
    }
    if (-not $SkipCapabilityCheck) {
        Assert-FFmpegCapabilities -FfmpegExe $ffmpegPath -FfprobeExe $ffprobePath -Pin $Pin
    }
    [pscustomobject]@{
        Directory = $fullDir
        Ffmpeg = $ffmpegPath
        Ffprobe = $ffprobePath
        License = $licensePath
    }
}

function Assert-FFmpegNotices([string]$NativeRoot, $Pin) {
    $resolved = @()
    foreach ($notice in @($Pin.notices)) {
        Assert-SafeRelativePath ([string]$notice.sourceFile)
        Assert-SafeRelativePath ([string]$notice.payloadPath)
        $srcPath = Join-Path $NativeRoot ([string]$notice.sourceFile)
        if (-not (Test-Path -LiteralPath $srcPath -PathType Leaf)) {
            throw "Missing pinned FFmpeg notice file: $($notice.sourceFile)"
        }
        $item = Assert-NoReparsePoint $srcPath ([string]$notice.name)
        if ($item.Length -ne [int64]$notice.size -or (Get-Sha256 $srcPath) -cne ([string]$notice.sha256)) {
            throw "Pinned FFmpeg notice mismatch: $($notice.sourceFile)"
        }
        $resolved += [pscustomobject]@{
            Name = [string]$notice.name
            SourcePath = $srcPath
            PayloadPath = [string]$notice.payloadPath
            Size = [int64]$notice.size
            Sha256 = [string]$notice.sha256
        }
    }
    $resolved
}

function Assert-Payload([string]$Root, [switch]$AllowLegacyStudio, [switch]$AllowLegacyAudioTools) {
    $manifestPath = Join-Path $Root 'package-manifest.json'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    if ($manifest.schema -ne 1 -or $manifest.channel -ne 'internal-preview' -or $manifest.publicReleaseAllowed -ne $false) {
        throw 'Unexpected package manifest or channel.'
    }
    $expected = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $fileMap = [Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
    [void]$expected.Add('package-manifest.json')
    foreach ($entry in $manifest.files) {
        Assert-SafeRelativePath $entry.path
        if (-not $expected.Add($entry.path)) { throw "Duplicate package path: $($entry.path)" }
        $file = Join-Path $Root $entry.path
        if (-not (Test-Path -LiteralPath $file -PathType Leaf) -or
            (Get-Item -LiteralPath $file).Length -ne $entry.size -or
            (Get-Sha256 $file) -cne $entry.sha256) { throw "Payload mismatch: $($entry.path)" }
        $fileMap[$entry.path] = $entry
    }
    foreach ($name in Get-RelativeNames $Root) {
        if (-not $expected.Remove($name)) { throw "Unexpected payload file: $name" }
    }
    if ($expected.Count -ne 0) { throw 'Missing payload file.' }
    $studio = @($manifest.files | Where-Object { $_.path -in @('Noveloud.exe', 'story-audiobook-native.exe') })
    if ($studio.Count -ne 1 -or (!$AllowLegacyStudio -and $studio[0].path -ine 'Noveloud.exe')) {
        throw 'Expected exactly one Studio executable in the payload.'
    }
    Assert-X64Executable (Join-Path $Root $studio[0].path)
    Assert-X64Executable (Join-Path $Root 'reader-mcp.exe')

    $isFixture = $null -ne $manifest.PSObject.Properties['testFixtureOnly'] -and $manifest.testFixtureOnly -eq $true
    if (-not $AllowLegacyAudioTools) {
        $audioProp = $manifest.PSObject.Properties['audioTools']
        if ($null -eq $audioProp -or $null -eq $audioProp.Value) {
            throw 'Payload manifest is missing required audioTools metadata.'
        }
        $audio = $audioProp.Value
        if ([string]$audio.ffmpegPath -cne 'ffmpeg/ffmpeg.exe' -or
            [string]$audio.ffprobePath -cne 'ffmpeg/ffprobe.exe' -or
            [string]$audio.pinPath -cne 'licenses/ffmpeg/ffmpeg-pin.json') {
            throw 'Unexpected bundled FFmpeg/FFprobe paths in package manifest.'
        }
        foreach ($reqPath in @('ffmpeg/ffmpeg.exe', 'ffmpeg/ffprobe.exe', 'licenses/ffmpeg/ffmpeg-pin.json', 'licenses/ffmpeg/FFMPEG-NOTICE.txt')) {
            if (-not $fileMap.ContainsKey($reqPath)) {
                throw "Missing required bundled audio tool artifact: $reqPath"
            }
        }
        if ([string]$fileMap['ffmpeg/ffmpeg.exe'].sha256 -cne [string]$audio.ffmpegSha256 -or
            [string]$fileMap['ffmpeg/ffprobe.exe'].sha256 -cne [string]$audio.ffprobeSha256) {
            throw 'audioTools SHA-256 disagrees with package manifest file inventory.'
        }
        Assert-X64Executable (Join-Path $Root 'ffmpeg/ffmpeg.exe')
        Assert-X64Executable (Join-Path $Root 'ffmpeg/ffprobe.exe')
        if (-not $isFixture) {
            $pinPath = Join-Path $PSScriptRoot 'ffmpeg-pin.json'
            $pin = Get-FFmpegPin $pinPath
            if ([string]$audio.id -cne [string]$pin.id -or
                [string]$audio.ffmpegSha256 -cne [string]$pin.binaries.ffmpeg.sha256 -or
                [string]$audio.ffprobeSha256 -cne [string]$pin.binaries.ffprobe.sha256) {
                throw 'Bundled FFmpeg/FFprobe binaries do not match packaging/ffmpeg-pin.json.'
            }
            if ([string]$fileMap['licenses/ffmpeg/ffmpeg-pin.json'].sha256 -cne (Get-Sha256 $pinPath)) {
                throw 'Bundled licenses/ffmpeg/ffmpeg-pin.json does not match packaging/ffmpeg-pin.json.'
            }
            foreach ($notice in @($pin.notices)) {
                $p = [string]$notice.payloadPath
                if (-not $fileMap.ContainsKey($p) -or
                    [int64]$fileMap[$p].size -ne [int64]$notice.size -or
                    [string]$fileMap[$p].sha256 -cne [string]$notice.sha256) {
                    throw "Missing or mismatched bundled FFmpeg notice: $p"
                }
            }
        }
    }
    $manifest
}

function New-ReproducibleZip([string]$Root, [string]$Destination) {
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $stream = [IO.File]::Open($Destination, [IO.FileMode]::CreateNew)
    $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create, $false)
    try {
        foreach ($name in Get-RelativeNames $Root) {
            Assert-SafeRelativePath $name
            $entry = $archive.CreateEntry($name, [IO.Compression.CompressionLevel]::NoCompression)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $entry.ExternalAttributes = 0
            $inputStream = [IO.File]::OpenRead((Join-Path $Root $name))
            $outputStream = $entry.Open()
            try { $inputStream.CopyTo($outputStream) } finally { $inputStream.Dispose(); $outputStream.Dispose() }
        }
    } finally { $archive.Dispose(); $stream.Dispose() }
}

function Assert-Zip([string]$Path, [string]$PayloadRoot) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $expected = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in Get-RelativeNames $PayloadRoot) { [void]$expected.Add($name) }
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        foreach ($entry in $archive.Entries) {
            Assert-SafeRelativePath $entry.FullName
            if (-not $expected.Remove($entry.FullName)) { throw "Unexpected/duplicate ZIP entry: $($entry.FullName)" }
            $source = Join-Path $PayloadRoot $entry.FullName
            if ($entry.Length -ne (Get-Item -LiteralPath $source).Length) { throw 'ZIP length mismatch.' }
            $entryStream = $entry.Open()
            $sha = [Security.Cryptography.SHA256]::Create()
            try { $hash = [BitConverter]::ToString($sha.ComputeHash($entryStream)).Replace('-', '').ToLowerInvariant() }
            finally { $sha.Dispose(); $entryStream.Dispose() }
            if ($hash -cne (Get-Sha256 $source)) { throw 'ZIP checksum mismatch.' }
        }
        if ($expected.Count -ne 0) { throw 'ZIP has missing files.' }
    } finally { $archive.Dispose() }
}
