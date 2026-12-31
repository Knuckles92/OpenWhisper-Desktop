# Exercise both package trees with inert files. Never install, sign, execute
# the staged files, modify the registry or launch the desktop.
[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$windows = Join-Path $repo 'packaging\windows'
$stageScript = Join-Path $windows 'stage-windows.ps1'
$qualifyScript = Join-Path $windows 'qualify-release.ps1'
$installer = Get-Content -LiteralPath (Join-Path $windows 'OpenWhisper.iss') -Raw -Encoding UTF8
foreach ($required in @(
    'AppId={#AppIdValue}', 'PrivilegesRequired=lowest', 'OutputBaseFilename={#OutputPrefix}-Setup-{#AppVersion}',
    'Root: HKCU; Subkey: "Software\Classes\openwhisper"; ValueType: string; ValueName: "URL Protocol"',
    'Subkey: "Software\Classes\openwhisper\shell\open\command"',
    'ValueData: """{app}\{#AppExeName}"" ""%1"""; Check: CanRegisterScheme',
    'CompareText(Existing, OurInviteCommand()) = 0', 'RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, SchemeKey)',
    'RemoveOwnedAssociations();'
)) {
    if (-not $installer.Contains($required)) { throw "Missing installer contract: $required" }
}

$out = [IO.Path]::GetFullPath((Join-Path $repo 'out'))
$dir = Join-Path $out ('edition-check-' + [guid]::NewGuid().ToString('N'))
try {
    $target = Join-Path $dir 'bin'
    New-Item -ItemType Directory -Path $target -Force | Out-Null
    foreach ($file in @('openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe', 'WebView2Loader.dll', 'example.gguf')) {
        [IO.File]::WriteAllText((Join-Path $target $file), "Fixture $file")
    }
    foreach ($edition in @('full','client')) {
        $stage = Join-Path $dir "$edition\stage"
        $archive = Join-Path $dir "$edition\release"
        $arguments = @{
            TargetDir = $target
            Version = '1.0.0'
            StageDir = $stage
            ArchiveOutDir = $archive
            SkipNotices = $true
        }
        # Leave full implicit to guard the default.
        if ($edition -eq 'client') { $arguments.Edition = $edition }
        & $stageScript @arguments
        & $stageScript @arguments -CreateArchive -RefreshManifest
        $prefix = if ($edition -eq 'client') { 'RustyWhisper-Client' } else { 'RustyWhisper' }
        if (-not (Test-Path -LiteralPath (Join-Path $archive "$prefix-1.0.0-win64.zip"))) {
            throw 'The expected edition archive is absent'
        }
        if (Test-Path -LiteralPath (Join-Path $stage 'WebView2Loader.dll')) { throw "Legacy WebView loader in $stage" }
        if (Test-Path -LiteralPath (Join-Path $stage 'example.gguf')) { throw "Unexpected model in $stage" }
        & $qualifyScript -OutputDir $archive -StageDir $stage -Version '1.0.0' -Edition $edition -SourceQualification passed
        if ($edition -eq 'client') {
            $rejected = $false
            try {
                & $stageScript -StageDir $stage -Version '1.0.0' -RefreshManifest -Edition full
            } catch {
                if ($_.Exception.Message -notmatch 'Staged edition') { throw }
                $rejected = $true
            }
            if (-not $rejected) { throw 'Wrong-edition refresh was accepted' }
            Copy-Item -LiteralPath (Join-Path $target 'example.gguf') -Destination $stage
            $rejected = $false
            try {
                & $stageScript @arguments -RefreshManifest
            } catch {
                if ($_.Exception.Message -notmatch 'Unexpected client payload') { throw }
                $rejected = $true
            }
            if (-not $rejected) { throw 'Client stage allowed a local model' }
        }
    }
    Write-Host 'Windows edition and invitation checks passed.'
} finally {
    if (Test-Path -LiteralPath $dir -PathType Container) {
        $resolved = (Resolve-Path -LiteralPath $dir).Path
        if ((Split-Path -Parent $resolved) -ne $out -or (Split-Path -Leaf $resolved) -notmatch '^edition-check-[0-9a-f]{32}$') {
            throw 'Refusing to clean an unexpected test directory.'
        }
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
