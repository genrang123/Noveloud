[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$MetadataPath,
    [Parameter(Mandatory)][string]$Destination
)
. "$PSScriptRoot/Common.ps1"

$metadata = Get-Content -LiteralPath $MetadataPath -Raw | ConvertFrom-Json
$app = @($metadata.packages | Where-Object name -eq 'story-audiobook-native')
if ($app.Count -ne 1) { throw 'Cannot find exactly one app in Cargo metadata.' }
$packages = @{}
$nodes = @{}
foreach ($package in $metadata.packages) { $packages[$package.id] = $package }
foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }
$visited = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$pending = [Collections.Generic.Queue[string]]::new()
$pending.Enqueue($app[0].id)
foreach ($launcher in @($metadata.packages | Where-Object name -eq 'story-setup')) {
    $pending.Enqueue($launcher.id)
}
while ($pending.Count -gt 0) {
    $id = $pending.Dequeue()
    if (-not $visited.Add($id)) { continue }
    foreach ($dependency in $nodes[$id].deps) {
        # Cargo metadata cannot prove which static objects survive linking. Keep normal
        # and build edges as a conservative inventory; omit dev-only edges.
        if (@($dependency.dep_kinds | Where-Object { $_.kind -ne 'dev' }).Count -gt 0) {
            $pending.Enqueue($dependency.pkg)
        }
    }
}
[void](New-Item -ItemType Directory -Path $Destination)
$pins = Get-Content -LiteralPath "$PSScriptRoot/notices/index.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$rows = @()
foreach ($package in @($visited | ForEach-Object { $packages[$_] } | Sort-Object name, version)) {
    $packageRoot = Split-Path -Parent $package.manifest_path
    $licenseNames = @()
    $upstream = $null
    if ($package.source) {
        $licenseDir = Join-Path $Destination "$($package.name)-$($package.version)"
        $candidates = @(Get-ChildItem -LiteralPath $packageRoot -File -Force | Where-Object {
            $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE)([.\-_]|$)'
        })
        # REUSE-style crates store individual license texts under LICENSES.
        # Preserve this level so a nested notice cannot overwrite a root file.
        $texts = Join-Path $packageRoot 'LICENSES'
        if (Test-Path -LiteralPath $texts -PathType Container) {
            if ((Get-Item -LiteralPath $texts -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Unsafe license directory: $($package.name)"
            }
            $candidates += @(Get-ChildItem -LiteralPath $texts -File -Force | Where-Object {
                $_.Extension -in @('.txt', '.md')
            })
        }
        if ($package.license_file) {
            $declared = [IO.Path]::GetFullPath((Join-Path $packageRoot $package.license_file))
            $prefix = [IO.Path]::GetFullPath($packageRoot).TrimEnd('\') + '\'
            if (-not $declared.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
                throw "License outside crate: $($package.name)"
            }
            if (Test-Path -LiteralPath $declared -PathType Leaf) { $candidates += Get-Item -LiteralPath $declared }
        }
        foreach ($candidate in @($candidates | Sort-Object FullName -Unique)) {
            if ($candidate.Length -gt 1MB -or ($candidate.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Unsafe license candidate: $($package.name)"
            }
            $relative = if ($candidate.DirectoryName -eq $texts) { "LICENSES/$($candidate.Name)" } else { $candidate.Name }
            $target = Join-Path $licenseDir $relative
            [void](New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force)
            if (Test-Path -LiteralPath $target) { throw "License name collision: $($package.name)" }
            Copy-Item -LiteralPath $candidate.FullName -Destination $target
            $licenseNames += "$($package.name)-$($package.version)/$relative"
        }
        $key = "$($package.name)-$($package.version)"
        $pin = $pins.PSObject.Properties[$key]
        if ($licenseNames.Count -eq 0 -and $null -ne $pin) {
            $upstream = $pin.Value.revision
            $vcs = Get-Content -LiteralPath (Join-Path $packageRoot '.cargo_vcs_info.json') -Raw -Encoding UTF8 | ConvertFrom-Json
            if ($upstream -cnotmatch '^[a-f0-9]{40}$' -or $vcs.git.sha1 -cne $upstream) { throw "Unverified upstream revision for $key" }
            foreach ($notice in $pin.Value.files) {
                if ($notice.file -cnotmatch '^LICENSE(-MIT|-APACHE)?$') { throw "Unknown notice for $key" }
                $item = Get-Item -LiteralPath "$PSScriptRoot/notices/$upstream-$($notice.file).txt" -Force
                if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.Length -gt 1MB -or (Get-Sha256 $item.FullName) -ine $notice.sha256) {
                    throw "Unverified upstream notice for $key"
                }
                $relative = "$key/upstream/$($notice.file)"
                $target = Join-Path $Destination $relative
                [void](New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force)
                [IO.File]::Copy($item.FullName, $target, $false)
                $licenseNames += $relative
            }
        }
    }
    $rows += [ordered]@{
        name = $package.name
        version = $package.version
        declaredLicense = $package.license
        repository = $package.repository
        source = if ($package.source) { $package.source } else { 'workspace (private; distribution grant pending)' }
        licenseFiles = @($licenseNames)
        upstreamRevision = $upstream
        reviewRequired = ($null -ne $upstream -or -not $package.license -or $licenseNames.Count -eq 0 -or $package.name -match 'slint')
    }
}
$inventory = [ordered]@{
    schema = 1
    scope = 'Cargo target-filtered app normal/build dependency closure; conservative, not a linked-binary SBOM'
    publicReleaseAllowed = $false
    packages = @($rows)
}
Write-Utf8 (Join-Path $Destination 'inventory.json') (($inventory | ConvertTo-Json -Depth 12) + "`n")
Write-Output "License inventory: $($rows.Count) packages; $(@($rows | Where-Object reviewRequired).Count) require review."
