<#
.SYNOPSIS
    Generate THIRD-PARTY-NOTICES.txt from Cargo metadata for Rune and the CLI.

.DESCRIPTION
    Aggregates third-party Rust crate licenses via `cargo metadata --format-version 1`
    for the desktop, CLI and updater binaries into a
    deterministic UTF-8 (LF, no BOM) THIRD-PARTY-NOTICES.txt file suitable for
    bundling into Windows, Linux, and macOS installers.

.PARAMETER OutPath
    Destination path for THIRD-PARTY-NOTICES.txt (default: out\THIRD-PARTY-NOTICES.txt).

.PARAMETER RepoRoot
    Repository root containing Cargo.toml (default: two levels
    above this script).

.PARAMETER IncludeDevNpm
    Also include legacy frontend dependencies, including devDependencies.

.PARAMETER TargetTriple
    Restrict Cargo to the packaged platform. This allows offline generation
    when crates for unrelated targets have never been downloaded.

.PARAMETER SkipCargo
    Skip running cargo metadata (for testing npm aggregation in isolation).

.EXAMPLE
    .\packaging\licenses\generate-notices.ps1 -OutPath out\stage\win64\THIRD-PARTY-NOTICES.txt
#>
[CmdletBinding()]
param(
    [string]$OutPath,
    [string]$RepoRoot,
    [string]$TargetTriple,
    [switch]$IncludeDevNpm,
    [switch]$SkipCargo
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $RepoRoot) {
    $RepoRoot = (Resolve-Path (Join-Path (Join-Path $PSScriptRoot '..') '..')).Path
} else {
    $RepoRoot = (Resolve-Path -LiteralPath $RepoRoot).Path
}

if (-not $OutPath) {
    $OutPath = Join-Path (Join-Path $RepoRoot 'out') 'THIRD-PARTY-NOTICES.txt'
} else {
    $OutPath = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $OutPath))
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Content
    )
    $parent = Split-Path -Path $Path -Parent
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $normalized = $Content -replace "`r`n", "`n"
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($Path, $normalized, $encoding)
}

function Get-RustCrateNotices {
    param([Parameter(Mandatory)][string]$Root)

    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargo) {
        throw 'cargo not found on PATH; cannot collect Rust crate license metadata.'
    }

    $manifestPath = Join-Path $Root 'Cargo.toml'
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw "Cargo.toml not found at $manifestPath"
    }

    $lockPath = Join-Path $Root 'Cargo.lock'
    $targetArgs = @()
    if ($TargetTriple) {
        $targetArgs = @('--filter-platform', $TargetTriple)
    }
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $rawLines = & $cargo.Source metadata --manifest-path $manifestPath --format-version 1 --locked @targetArgs 2>&1
        if ($LASTEXITCODE -ne 0) {
            # Preserve Cargo.lock if an unlocked metadata read is needed in a dev tree so
            # notice generation never mutates tracked workspace files.
            $hadLock = Test-Path -LiteralPath $lockPath -PathType Leaf
            $savedLock = if ($hadLock) { [IO.File]::ReadAllBytes($lockPath) } else { $null }
            try {
                $rawLines = & $cargo.Source metadata --manifest-path $manifestPath --format-version 1 @targetArgs 2>&1
                if ($LASTEXITCODE -ne 0) {
                    throw "cargo metadata failed (exit code $LASTEXITCODE): $($rawLines -join "`n")"
                }
            } finally {
                if ($hadLock -and $null -ne $savedLock) {
                    [IO.File]::WriteAllBytes($lockPath, $savedLock)
                }
            }
        }
    } finally {
        $ErrorActionPreference = $prevPref
    }

    $jsonText = ($rawLines | Where-Object { $_ -is [string] }) -join "`n"
    $meta = $jsonText | ConvertFrom-Json

    $workspaceIds = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
    foreach ($id in $meta.workspace_members) {
        [void]$workspaceIds.Add([string]$id)
    }

    # Cargo metadata includes every workspace member. Walk only normal
    # dependencies reachable from the binaries in the release archive.
    $nodes = @{}
    foreach ($node in $meta.resolve.nodes) { $nodes[$node.id] = $node }
    $pending = [System.Collections.Generic.Stack[string]]::new()
    $included = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($pkg in $meta.packages) {
        if ($workspaceIds.Contains($pkg.id) -and $pkg.name -in @('openwhisper-rune', 'ow-cli')) {
            $pending.Push($pkg.id)
        }
    }
    if ($pending.Count -ne 2) { throw 'Could not resolve the native release binaries.' }
    while ($pending.Count) {
        $id = $pending.Pop()
        if (-not $included.Add($id)) { continue }
        foreach ($dep in $nodes[$id].deps) {
            foreach ($kind in $dep.dep_kinds) {
                if ($null -eq $kind.kind) { $pending.Push($dep.pkg); break }
            }
        }
    }

    $byKey = @{}
    foreach ($pkg in $meta.packages) {
        if (-not $included.Contains($pkg.id) -or $workspaceIds.Contains([string]$pkg.id)) {
            continue
        }
        $key = "$($pkg.name)@$($pkg.version)"
        if ($byKey.ContainsKey($key)) { continue }

        $license = if ($pkg.license) {
            [string]$pkg.license
        } elseif ($pkg.license_file) {
            "See $($pkg.license_file)"
        } else {
            'UNSPECIFIED'
        }

        $repo = ''
        if ($pkg.PSObject.Properties['repository'] -and $pkg.repository) {
            $repo = [string]$pkg.repository
        } elseif ($pkg.PSObject.Properties['homepage'] -and $pkg.homepage) {
            $repo = [string]$pkg.homepage
        }

        $byKey[$key] = [pscustomobject]@{
            Name       = [string]$pkg.name
            Version    = [string]$pkg.version
            License    = $license
            Repository = $repo
        }
    }

    return @($byKey.Values | Sort-Object Name, Version)
}

function Read-JsonDictionary {
    param([Parameter(Mandatory)][string]$JsonText)
    if ($PSVersionTable.PSVersion.Major -ge 6) {
        return ($JsonText | ConvertFrom-Json -AsHashtable)
    }
    # Windows PowerShell 5.1 ConvertFrom-Json rejects empty-string keys ("") used in
    # npm lockfileVersion 3 ("packages": { "": { ... } }); JavaScriptSerializer handles them.
    Add-Type -AssemblyName System.Web.Extensions
    $serializer = New-Object System.Web.Script.Serialization.JavaScriptSerializer
    $serializer.MaxJsonLength = [int]::MaxValue
    return $serializer.DeserializeObject($JsonText)
}

function Get-NpmPackageNotices {
    param(
        [Parameter(Mandatory)][string]$LockfilePath,
        [switch]$IncludeDev
    )

    if (-not (Test-Path -LiteralPath $LockfilePath -PathType Leaf)) {
        throw "npm lockfile not found at $LockfilePath"
    }

    $rawJson = Get-Content -LiteralPath $LockfilePath -Raw -Encoding UTF8
    $lock = Read-JsonDictionary -JsonText $rawJson
    $byKey = @{}

    if ($null -ne $lock -and $lock.ContainsKey('packages') -and $null -ne $lock['packages']) {
        $packages = $lock['packages']
        foreach ($pkgPath in $packages.Keys) {
            if ([string]::IsNullOrEmpty($pkgPath)) { continue }
            $entry = $packages[$pkgPath]
            if ($null -eq $entry) { continue }

            $isDev = $false
            if ($entry.ContainsKey('dev') -and [bool]$entry['dev']) {
                $isDev = $true
            }
            if ($isDev -and -not $IncludeDev) { continue }

            $name = if ($entry.ContainsKey('name') -and $entry['name']) {
                [string]$entry['name']
            } else {
                # Extract package name from the last node_modules/ segment.
                $idx = $pkgPath.LastIndexOf('node_modules/')
                if ($idx -ge 0) {
                    $pkgPath.Substring($idx + 'node_modules/'.Length)
                } else {
                    $pkgPath
                }
            }

            $version = if ($entry.ContainsKey('version') -and $entry['version']) {
                [string]$entry['version']
            } else {
                'unknown'
            }

            $license = if ($entry.ContainsKey('license') -and $entry['license']) {
                $licVal = $entry['license']
                if ($licVal -is [string]) {
                    $licVal
                } elseif ($licVal -is [System.Collections.IDictionary] -and $licVal.ContainsKey('type')) {
                    [string]$licVal['type']
                } else {
                    ($licVal | ConvertTo-Json -Compress)
                }
            } else {
                'UNSPECIFIED'
            }

            $key = "$name@$version"
            if (-not $byKey.ContainsKey($key)) {
                $byKey[$key] = [pscustomobject]@{
                    Name    = $name
                    Version = $version
                    License = $license
                    IsDev   = $isDev
                }
            }
        }
    }

    return @($byKey.Values | Sort-Object Name, Version)
}

$RustCrates = if ($SkipCargo) { @() } else { @(Get-RustCrateNotices -Root $RepoRoot) }
$UiLockPath = Join-Path (Join-Path $RepoRoot 'ui') 'package-lock.json'
$NpmPackages = @()
if ($IncludeDevNpm -or $SkipCargo) {
    $NpmPackages = @(Get-NpmPackageNotices -LockfilePath $UiLockPath -IncludeDev:$IncludeDevNpm)
}

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('===============================================================================')
$lines.Add('RustyWhisper — Third-Party Software Notices')
$lines.Add('===============================================================================')
$lines.Add('')
$lines.Add('RustyWhisper itself is licensed under the MIT License.')
$lines.Add('This file lists third-party dependencies included in')
$lines.Add('RustyWhisper builds. Each component remains under its respective license.')
$lines.Add('')
$lines.Add('Optional dynamically loaded runtimes (NeMo-Speech.cpp, transcribe.cpp,')
$lines.Add('ONNX Runtime, PDFium) and speech models are downloaded separately by the user')
$lines.Add('and are not statically linked into RustyWhisper binaries.')
$lines.Add('')

$lines.Add('-------------------------------------------------------------------------------')
$lines.Add("1. Rust Crates ($($RustCrates.Count))")
$lines.Add('-------------------------------------------------------------------------------')
if ($RustCrates.Count -eq 0) {
    $lines.Add('(none collected)')
} else {
    foreach ($crate in $RustCrates) {
        if ($crate.Repository) {
            $lines.Add("- $($crate.Name) $($crate.Version) | $($crate.License) | $($crate.Repository)")
        } else {
            $lines.Add("- $($crate.Name) $($crate.Version) | $($crate.License)")
        }
    }
}
$lines.Add('')

$lines.Add('-------------------------------------------------------------------------------')
if ($NpmPackages.Count -gt 0) {
    $lines.Add("2. Legacy frontend npm packages ($($NpmPackages.Count))")
    foreach ($pkg in $NpmPackages) {
        $tag = if ($pkg.IsDev) { ' [dev]' } else { '' }
        $lines.Add("- $($pkg.Name) $($pkg.Version) | $($pkg.License)$tag")
    }
    $lines.Add('')
}

$lines.Add('Interface icons: Tabler Icons')
foreach ($line in [IO.File]::ReadAllLines((Join-Path $RepoRoot 'crates/ow-rune/TABLER_LICENSE.txt'))) {
    $lines.Add($line)
}
$lines.Add('')

$outputText = ($lines -join "`n") + "`n"
Write-Utf8NoBom -Path $OutPath -Content $outputText

Write-Host "Generated $OutPath ($($RustCrates.Count) Rust crates, $($NpmPackages.Count) npm packages)" -ForegroundColor Green
