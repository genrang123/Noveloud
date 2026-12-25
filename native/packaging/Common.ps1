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

function Assert-Payload([string]$Root, [switch]$AllowLegacyStudio) {
    $manifestPath = Join-Path $Root 'package-manifest.json'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    if ($manifest.schema -ne 1 -or $manifest.channel -ne 'internal-preview' -or $manifest.publicReleaseAllowed -ne $false) {
        throw 'Unexpected package manifest or channel.'
    }
    $expected = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    [void]$expected.Add('package-manifest.json')
    foreach ($entry in $manifest.files) {
        Assert-SafeRelativePath $entry.path
        if (-not $expected.Add($entry.path)) { throw "Duplicate package path: $($entry.path)" }
        $file = Join-Path $Root $entry.path
        if (-not (Test-Path -LiteralPath $file -PathType Leaf) -or
            (Get-Item -LiteralPath $file).Length -ne $entry.size -or
            (Get-Sha256 $file) -cne $entry.sha256) { throw "Payload mismatch: $($entry.path)" }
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
