<#
.SYNOPSIS
    Stage the Windows x64 OpenWhisper release tree into out/stage/win64/.

.DESCRIPTION
    Copies built openwhisper.exe, openwhisper-cli.exe, openwhisper-updater.exe,
    WebView2Loader.dll (when present in the Cargo target tree or specified explicitly),
    and generates THIRD-PARTY-NOTICES.txt plus the .openwhisper-update.json manifest
    with SHA-256 digests for every staged file.

    Refuses to delete any staging directory outside the repository's out/ folder unless
    -AllowExternalStage is specified. Never installs software or modifies system state.

.PARAMETER Version
    Product version X.Y.Z. Defaults to [workspace.package].version in root Cargo.toml.

.PARAMETER TargetDir
    Cargo release target directory holding openwhisper.exe and openwhisper-cli.exe
    (default: target\release).

.PARAMETER StageDir
    Destination staging folder (default: out\stage\win64).

.PARAMETER WebView2Loader
    Optional explicit path to WebView2Loader.dll. When omitted, the script searches
    TargetDir and Cargo build outputs under target\release\build\webview2-com-sys-*.

.PARAMETER NoticesPath
    Optional pre-generated THIRD-PARTY-NOTICES.txt path. When omitted and -SkipNotices
    is not set, packaging\licenses\generate-notices.ps1 is invoked automatically.

.PARAMETER SkipNotices
    Skip generating THIRD-PARTY-NOTICES.txt (not recommended for release builds).

.PARAMETER CreateArchive
    Also pack the staged tree into out\installer\OpenWhisper-<Version>-win64.zip.

.PARAMETER Edition
    Build "full" (default) or "client". Both use the same per-user installation ID.

.PARAMETER RefreshManifest
    Keep the existing staged files in -StageDir (e.g. after in-place Authenticode signing),
    validate them, rewrite .openwhisper-update.json, and optionally pack the archive.

.PARAMETER ArchiveOutDir
    Destination folder for the win64 update ZIP when -CreateArchive is passed
    (default: out\installer).

.PARAMETER AllowExternalStage
    Permit -StageDir outside the repository's out/ folder (e.g. CI runner temp).

.EXAMPLE
    .\packaging\windows\stage-windows.ps1 -Version 0.1.0 -CreateArchive
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$TargetDir,
    [string]$StageDir,
    [string]$WebView2Loader,
    [string]$NoticesPath,
    [switch]$SkipNotices,
    [switch]$CreateArchive,
    [switch]$RefreshManifest,
    [string]$ArchiveOutDir,
    [switch]$AllowExternalStage,
    [ValidateSet('full', 'client')][string]$Edition = 'full'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step {
    param([Parameter(Mandatory)][string]$Message)
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-WorkspaceVersion {
    param([Parameter(Mandatory)][string]$CargoTomlPath)
    if (-not (Test-Path -LiteralPath $CargoTomlPath)) {
        throw "Root Cargo.toml not found at $CargoTomlPath"
    }
    $inWorkspacePackage = $false
    foreach ($line in Get-Content -LiteralPath $CargoTomlPath -Encoding UTF8) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') {
            $inWorkspacePackage = ($Matches[1].Trim() -eq 'workspace.package')
            continue
        }
        if ($inWorkspacePackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not read [workspace.package] version from $CargoTomlPath"
}

function Assert-InsideOutDir {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$OutRoot
    )
    $full = [IO.Path]::GetFullPath($Path).TrimEnd('\')
    $root = [IO.Path]::GetFullPath($OutRoot).TrimEnd('\') + '\'
    if (-not $full.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Stage directory must lie inside $root (got $full). Pass -AllowExternalStage to override."
    }
    return $full
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Content
    )
    $normalized = $Content -replace "`r`n", "`n"
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($Path, $normalized, $encoding)
}

function Find-WebView2Loader {
    param(
        [string]$ExplicitPath,
        [Parameter(Mandatory)][string]$CargoTargetDir
    )
    if ($ExplicitPath) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "WebView2Loader.dll not found at explicit path: $ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }
    $direct = Join-Path $CargoTargetDir 'WebView2Loader.dll'
    if (Test-Path -LiteralPath $direct -PathType Leaf) {
        return $direct
    }
    $buildDir = Join-Path $CargoTargetDir 'build'
    if (Test-Path -LiteralPath $buildDir -PathType Container) {
        $found = Get-ChildItem -LiteralPath $buildDir -Recurse -File -Filter 'WebView2Loader.dll' -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match 'x64' } |
            Sort-Object LastWriteTimeUtc -Descending |
            Select-Object -First 1
        if (-not $found) {
            $found = Get-ChildItem -LiteralPath $buildDir -Recurse -File -Filter 'WebView2Loader.dll' -ErrorAction SilentlyContinue |
                Sort-Object LastWriteTimeUtc -Descending |
                Select-Object -First 1
        }
        if ($found) {
            return $found.FullName
        }
    }
    return $null
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$OutRoot = Join-Path $RepoRoot 'out'

if (-not $Version) {
    $Version = Get-WorkspaceVersion -CargoTomlPath (Join-Path $RepoRoot 'Cargo.toml')
}
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid version '$Version' (expected SemVer X.Y.Z or X.Y.Z-prerelease)"
}

if (-not $TargetDir) { $TargetDir = Join-Path $RepoRoot 'target\release' }
$Edition = $Edition.ToLowerInvariant()
$OutputPrefix = if ($Edition -eq 'client') { 'OpenWhisper-Client' } else { 'OpenWhisper' }
if (-not $StageDir) {
    $StageName = if ($Edition -eq 'client') { 'stage\win64-client' } else { 'stage\win64' }
    $StageDir = Join-Path $OutRoot $StageName
}
if (-not $ArchiveOutDir) { $ArchiveOutDir = Join-Path $OutRoot 'installer' }

$TargetDir = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $TargetDir))
$StageDir = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $StageDir))
$ArchiveOutDir = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $ArchiveOutDir))

if (-not $AllowExternalStage) {
    $StageDir = Assert-InsideOutDir -Path $StageDir -OutRoot $OutRoot
}

$RequiredBins = @('openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe')

if ($RefreshManifest) {
    if (-not (Test-Path -LiteralPath $StageDir -PathType Container)) {
        throw "Cannot refresh manifest: staging directory does not exist at $StageDir"
    }
    foreach ($bin in $RequiredBins) {
        if (-not (Test-Path -LiteralPath (Join-Path $StageDir $bin) -PathType Leaf)) {
            throw "Cannot refresh manifest: required binary '$bin' missing from $StageDir"
        }
    }
    Write-Step "Refreshing manifest for staged OpenWhisper $Version in $StageDir"
} else {
    $normTarget = $TargetDir.TrimEnd('\') + '\'
    $normStage = $StageDir.TrimEnd('\') + '\'
    if ($normTarget.StartsWith($normStage, [StringComparison]::OrdinalIgnoreCase)) {
        throw "TargetDir ($TargetDir) cannot be inside StageDir ($StageDir). Use -RefreshManifest to update an existing stage in place."
    }

    foreach ($bin in $RequiredBins) {
        $binPath = Join-Path $TargetDir $bin
        if (-not (Test-Path -LiteralPath $binPath -PathType Leaf)) {
            throw "Required binary '$bin' not found in $TargetDir. Build release binaries first (cargo build --release --features tauri/custom-protocol --bin openwhisper --bin openwhisper-cli --bin openwhisper-updater)."
        }
    }

    Write-Step "Staging OpenWhisper $Version (win64) into $StageDir"
    if (Test-Path -LiteralPath $StageDir) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

    foreach ($bin in $RequiredBins) {
        Copy-Item -LiteralPath (Join-Path $TargetDir $bin) -Destination (Join-Path $StageDir $bin)
        Write-Host "    staged $bin"
    }

    $LoaderPath = Find-WebView2Loader -ExplicitPath $WebView2Loader -CargoTargetDir $TargetDir
    if ($LoaderPath) {
        Copy-Item -LiteralPath $LoaderPath -Destination (Join-Path $StageDir 'WebView2Loader.dll')
        Write-Host "    staged WebView2Loader.dll ($LoaderPath)"
    } else {
        Write-Host "    WebView2Loader.dll not present as a loose DLL (statically embedded by Tauri or using system Edge WebView2)." -ForegroundColor Yellow
    }

    $NoticeDest = Join-Path $StageDir 'THIRD-PARTY-NOTICES.txt'
    if ($NoticesPath) {
        $ResolvedNotice = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $NoticesPath))
        if (-not (Test-Path -LiteralPath $ResolvedNotice -PathType Leaf)) {
            throw "Notices file not found: $ResolvedNotice"
        }
        Copy-Item -LiteralPath $ResolvedNotice -Destination $NoticeDest
        Write-Host "    staged THIRD-PARTY-NOTICES.txt from $ResolvedNotice"
    } elseif (-not $SkipNotices) {
        Write-Step 'Generating THIRD-PARTY-NOTICES.txt'
        $NoticeScript = Join-Path $RepoRoot 'packaging\licenses\generate-notices.ps1'
        if (-not (Test-Path -LiteralPath $NoticeScript -PathType Leaf)) {
            throw "License notice generator not found at $NoticeScript"
        }
        & $NoticeScript -OutPath $NoticeDest -TargetTriple 'x86_64-pc-windows-msvc'
    }
}

# Write before hashing the update payload. Signing must never accidentally
# change the edition selected during the initial stage.
$EditionPath = Join-Path $StageDir 'edition.json'
if ($RefreshManifest) {
    $existing = Get-Content -LiteralPath $EditionPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($existing.schema_version -ne 1 -or $existing.edition -cne $Edition) {
        throw "Staged edition does not match requested edition '$Edition'."
    }
} else {
    $identity = [ordered]@{ edition = $Edition; schema_version = 1 } | ConvertTo-Json
    Write-Utf8NoBom -Path $EditionPath -Content ($identity + [char]10)
}
if ($Edition -eq 'client') {
    # The speech catalog is compiled into ow-core. Client bundles contain no
    # additional native engines, downloadable data or Python libraries.
    $allowed = $RequiredBins + @('WebView2Loader.dll', 'THIRD-PARTY-NOTICES.txt', 'edition.json', '.openwhisper-update.json')
    foreach ($item in Get-ChildItem -LiteralPath $StageDir -Force) {
        if ($item.PSIsContainer -or $item.Name -notin $allowed -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Unexpected client payload: $($item.Name)"
        }
    }
}

# Reject debug runtime DLLs so release installs never depend on VS debug CRTs.
$DebugDlls = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File -Filter '*.dll' -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^(vcruntime\d+.*d|msvcp\d+.*d|ucrtbased|concrt\d+d)\.dll$' })
if ($DebugDlls.Count -gt 0) {
    $names = ($DebugDlls | ForEach-Object { $_.Name }) -join ', '
    throw "Debug CRT DLLs found in staging directory: $names"
}

Write-Step 'Writing .openwhisper-update.json manifest'
$CommitSha = ''
if (Get-Command git -ErrorAction SilentlyContinue) {
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $gitOut = (& git -C $RepoRoot rev-parse HEAD 2>$null | Out-String).Trim()
        if ($LASTEXITCODE -eq 0 -and $gitOut -match '^[0-9a-f]{40}$') {
            $CommitSha = $gitOut
        }
    } finally {
        $ErrorActionPreference = $prevPref
    }
}

$BuiltAtUtc = if ($env:SOURCE_DATE_EPOCH -and $env:SOURCE_DATE_EPOCH -match '^\d+$') {
    [DateTimeOffset]::FromUnixTimeSeconds([int64]$env:SOURCE_DATE_EPOCH).UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
} else {
    [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
}

$ManifestPath = Join-Path $StageDir '.openwhisper-update.json'
if (Test-Path -LiteralPath $ManifestPath) {
    Remove-Item -LiteralPath $ManifestPath -Force
}

$AppId = '{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}'
$StagePrefix = $StageDir.TrimEnd('\') + '\'
$FileMap = [ordered]@{}
$StagedFiles = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File | Sort-Object FullName)
foreach ($file in $StagedFiles) {
    $rel = $file.FullName.Substring($StagePrefix.Length).Replace('\', '/')
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash.ToLowerInvariant()
    $FileMap[$rel] = [ordered]@{
        size   = [int64]$file.Length
        sha256 = $hash
    }
}

$Manifest = [ordered]@{
    schema_version          = 1
    product                 = 'OpenWhisper'
    app_id                  = $AppId
    version                 = $Version
    minimum_updater_version = '0.1.0'
    architecture            = 'win64'
    files                   = $FileMap
}
$ManifestJson = ($Manifest | ConvertTo-Json -Depth 6) + "`n"
Write-Utf8NoBom -Path $ManifestPath -Content $ManifestJson
Write-Host "    manifest records $($FileMap.Count) file(s)"

if ($CreateArchive) {
    Write-Step 'Packing win64 update archive'
    New-Item -ItemType Directory -Force -Path $ArchiveOutDir | Out-Null
    $ArchivePath = Join-Path $ArchiveOutDir "$OutputPrefix-$Version-win64.zip"
    if (Test-Path -LiteralPath $ArchivePath) {
        Remove-Item -LiteralPath $ArchivePath -Force
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::Open($ArchivePath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        $allFiles = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File | Sort-Object FullName)
        foreach ($file in $allFiles) {
            $rel = $file.FullName.Substring($StagePrefix.Length).Replace('\', '/')
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zip,
                $file.FullName,
                $rel,
                [System.IO.Compression.CompressionLevel]::Optimal
            ) | Out-Null
        }
    } finally {
        $zip.Dispose()
    }
    $archiveHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $ArchivePath).Hash.ToLowerInvariant()
    Write-Host "    archive : $ArchivePath"
    Write-Host "    sha256  : $archiveHash"
}

Write-Host ""
Write-Host "Staging complete: $StageDir" -ForegroundColor Green
