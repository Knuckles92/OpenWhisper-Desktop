<#
.SYNOPSIS
    Install, launch, reinstall and uninstall an unpublished release candidate. CI runners only.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CandidateDir,
    [Parameter(Mandatory)][string]$Version,
    [string]$PreviousTag = 'v0.1.0-alpha.1',
    [ValidateSet('clean', 'beside-python', 'upgrade')][string]$Scenario = 'clean',
    [string]$OutDir = 'out/installer-test'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This test changes the user profile and registry. Run it only on a disposable GitHub-hosted runner.'
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$App = Join-Path $env:LOCALAPPDATA 'Programs\OpenWhisper-Rust'
$Data = Join-Path $env:LOCALAPPDATA 'OpenWhisper-Rust'
$Key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}_is1'
$Scheme = 'HKCU:\Software\Classes\openwhisper\shell\open\command'
$Invite = 'HKCU:\Software\Classes\OpenWhisperRust.Invite'
$StartLink = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\RustyWhisper\RustyWhisper.lnk'
$DesktopLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'RustyWhisper.lnk'
$StartupLink = Join-Path ([Environment]::GetFolderPath('Startup')) 'RustyWhisper.lnk'
# Names used by 0.1.0-alpha.1.
$OldStartDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\OpenWhisper Rust'
$OldStartLink = Join-Path $OldStartDir 'OpenWhisper Rust.lnk'
$OldDesktopLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'OpenWhisper Rust.lnk'
$OldStartupLink = Join-Path ([Environment]::GetFolderPath('Startup')) 'OpenWhisper Rust.lnk'
$PyKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{CA36AD0A-13B9-4737-87AD-ADB54A28EFC9}_is1'
$PyData = Join-Path $env:LOCALAPPDATA 'OpenWhisper'
$PyApp = Join-Path $env:LOCALAPPDATA 'Programs\openwhisper'
$PyCommand = '"' + (Join-Path $PyApp 'OpenWhisper.exe') + '" "%1"'
$script:Failed = 0
$Report = [Collections.Generic.List[string]]::new()

function Check([string]$Name, [scriptblock]$Test) {
    try { $ok = [bool](& $Test); $detail = '' } catch { $ok = $false; $detail = " ($($_.Exception.Message))" }
    if (-not $ok) { $script:Failed++ }
    $line = "$(if ($ok) { 'PASS' } else { 'FAIL' })  $Name$detail"
    $Report.Add($line); Write-Host $line
}
function Get-DefaultValue([string]$Path) { (Get-Item -LiteralPath $Path).GetValue('') }
function Save-Screen([string]$Name) {
    try {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = [Drawing.Bitmap]::new($b.Width, $b.Height)
        [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $bmp.Save((Join-Path $OutDir "$Name.png"))
    } catch { Write-Host "No screenshot: $_" }
}
# One small sheet of the startup frames, printed so it can be read from the job log.
function Write-StartupSheet([string]$Label) {
    try {
        $w = 320; $h = 240; $cols = 6
        $frames = @(Get-ChildItem $OutDir -Filter "$Label-startup-*.png" | Sort-Object Name) + (Get-Item (Join-Path $OutDir "$Label.png"))
        $sheet = [Drawing.Bitmap]::new($w * $cols, $h * [int][Math]::Ceiling($frames.Count / $cols))
        $g = [Drawing.Graphics]::FromImage($sheet)
        $g.InterpolationMode = 'HighQualityBicubic'
        for ($n = 0; $n -lt $frames.Count; $n++) {
            $image = [Drawing.Image]::FromFile($frames[$n].FullName)
            $g.DrawImage($image, ($n % $cols) * $w, [int][Math]::Floor($n / $cols) * $h, $w, $h)
            $image.Dispose()
        }
        $stream = [IO.MemoryStream]::new()
        $sheet.Save($stream, [Drawing.Imaging.ImageFormat]::Jpeg)
        Write-Host "SHEET-BEGIN $Label"
        [Convert]::ToBase64String($stream.ToArray()) -split '(.{4000})' | Where-Object { $_ } | ForEach-Object { Write-Host "SHEET $_" }
        Write-Host "SHEET-END $Label"
    } catch { Write-Host "No startup sheet: $_" }
}
function Invoke-Wait([string]$File, [string[]]$Arguments, [int]$Seconds = 120) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -PassThru
    $null = $p.Handle
    if (-not $p.WaitForExit($Seconds * 1000)) { $p.Kill($true); throw "$File timed out" }
    return $p.ExitCode
}
function Test-Launch([string]$Label, [string]$Link = $StartLink, [string]$Title = 'RustyWhisper') {
    Save-Screen "$Label-startup-00"
    Start-Process -FilePath $Link
    # Startup frames: a white flash or a window that never appears would show here.
    foreach ($frame in 1..16) {
        Save-Screen ('{0}-startup-{1:d2}' -f $Label, $frame)
        Start-Sleep -Milliseconds 200
    }
    $proc = $null
    $deadline = (Get-Date).AddSeconds(45)
    do {
        Start-Sleep 1
        $proc = Get-Process openwhisper -ErrorAction SilentlyContinue | Select-Object -First 1
    } until (($proc -and $proc.MainWindowTitle) -or (Get-Date) -gt $deadline)
    Start-Sleep 10
    if ($proc) { Get-Process -Id $proc.Id | Format-List Path, MainWindowTitle, Responding | Out-String | Write-Host }
    Save-Screen $Label
    Write-StartupSheet $Label
    Check "$Label`: app from Start menu is running from the install folder" { $proc -and -not $proc.HasExited -and $proc.Path -eq (Join-Path $App 'openwhisper.exe') }
    Check "$Label`: window is open and responding" { $proc.Refresh(); $proc.MainWindowTitle -eq $Title -and $proc.Responding }
    Check "$Label`: data folder and database exist" { Test-Path (Join-Path $Data 'openwhisper.db') }
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force; $proc.WaitForExit(10000) | Out-Null }
    Start-Sleep 2
}

$CandidateDir = (Resolve-Path $CandidateDir).Path
$setup = Join-Path $CandidateDir "RustyWhisper-Setup-$Version.exe"
foreach ($asset in "RustyWhisper-Setup-$Version.exe", "RustyWhisper-$Version-win64.zip") {
    Check "$asset matches its checksum" {
        $hash = (Get-FileHash (Join-Path $CandidateDir $asset) -Algorithm SHA256).Hash.ToLowerInvariant()
        @(Get-Content (Join-Path $CandidateDir 'SHA256SUMS')) -ccontains "$hash  $asset"
    }
}

if ($Scenario -eq 'beside-python') {
    # Stand-in for an existing Python installation.
    New-Item -ItemType Directory -Force $PyData, $PyApp | Out-Null
    'python settings' | Set-Content (Join-Path $PyData 'openwhisper_settings.json')
    'python app' | Set-Content (Join-Path $PyApp 'OpenWhisper.exe')
    New-Item -Force $PyKey | Out-Null
    Set-ItemProperty $PyKey DisplayName 'OpenWhisper'
    New-Item -Force $Scheme | Out-Null
    Set-Item $Scheme $PyCommand
}

$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-'
if ($Scenario -eq 'upgrade') {
    # The path for everyone on the previous alpha: install by hand over it, keeping its data.
    $base = "https://github.com/$env:GITHUB_REPOSITORY/releases/download/$PreviousTag"
    $line = @((Invoke-RestMethod "$base/SHA256SUMS") -split "`n" | Where-Object { $_ -match 'OpenWhisper-Setup-' })[0].Trim()
    $oldHash, $oldName = $line -split '  ', 2
    $old = Join-Path $env:RUNNER_TEMP "previous-$oldName"
    Invoke-WebRequest "$base/$oldName" -OutFile $old
    Check 'previous alpha download matches its checksum' { (Get-FileHash $old -Algorithm SHA256).Hash -eq $oldHash }
    Check 'previous alpha installs' { (Invoke-Wait $old ($silent + '/TASKS=desktopicon,startupicon')) -eq 0 }
    Check 'previous alpha made its three shortcuts' { (Test-Path $OldStartLink) -and (Test-Path $OldDesktopLink) -and (Test-Path $OldStartupLink) }
    Test-Launch 'previous-alpha' $OldStartLink 'OpenWhisper'
    'keep me' | Set-Content (Join-Path $Data 'previous-alpha-marker.txt')
}
Check 'installer exits successfully' { (Invoke-Wait $setup ($silent + "/LOG=`"$OutDir\install.log`"")) -eq 0 }
foreach ($f in 'openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe', 'THIRD-PARTY-NOTICES.txt', 'unins000.exe') {
    Check "installed $f" { Test-Path (Join-Path $App $f) }
}
Check 'Windows lists the app as RustyWhisper' { (Get-ItemProperty $Key).DisplayName -eq 'RustyWhisper' }
Check 'Windows lists this app once' {
    @(Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' | Where-Object {
        $_.GetValue('DisplayName') -in 'RustyWhisper', 'OpenWhisper Rust' }).Count -eq 1
}
Check 'Windows lists the new version' { (Get-ItemProperty $Key).DisplayVersion -eq $Version }
Check 'installed files are the ones in the update zip' {
    $zipDir = Join-Path $env:RUNNER_TEMP 'candidate-zip'
    Expand-Archive (Join-Path $CandidateDir "RustyWhisper-$Version-win64.zip") $zipDir -Force
    $bad = @(Get-ChildItem $zipDir -Recurse -File -Force | Where-Object {
        (Get-FileHash $_.FullName).Hash -ne (Get-FileHash -LiteralPath (Join-Path $App $_.Name)).Hash })
    $bad.Count -eq 0
}
Check 'Start menu shortcut exists' { Test-Path $StartLink }
Check 'desktop shortcut exists' { Test-Path $DesktopLink }
if ($Scenario -eq 'upgrade') {
    Check 'old Start menu folder is gone' { -not (Test-Path $OldStartDir) }
    Check 'old desktop shortcut is gone' { -not (Test-Path $OldDesktopLink) }
    Check 'old startup shortcut is gone' { -not (Test-Path $OldStartupLink) }
    Check 'start at sign-in carries over' { Test-Path $StartupLink }
    Check 'previous alpha data is kept' { Test-Path (Join-Path $Data 'previous-alpha-marker.txt') }
}
Check 'installed self-test passes' { (Invoke-Wait (Join-Path $App 'openwhisper-cli.exe') @('--self-test', '--installed')) -eq 0 }
if ($Scenario -ne 'beside-python') {
    Check 'openwhisper links open this app' { (Get-DefaultValue $Scheme) -eq ('"' + (Join-Path $App 'openwhisper.exe') + '" "%1"') }
}
Test-Launch 'first-launch'

# A later alpha is installed the same way, over the existing copy.
$marker = Join-Path $Data 'installer-test-marker.txt'
'keep me' | Set-Content $marker
Check 'installing again exits successfully' { (Invoke-Wait $setup ($silent + "/LOG=`"$OutDir\reinstall.log`"")) -eq 0 }
Test-Launch 'launch-after-reinstall'

Check 'uninstaller exits successfully' { (Invoke-Wait (Join-Path $App 'unins000.exe') ('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$OutDir\uninstall.log`"")) -eq 0 }
$deadline = (Get-Date).AddSeconds(30)
while ((Test-Path $App) -and (Get-Date) -lt $deadline) { Start-Sleep 1 }
Check 'program folder is gone' { -not (Test-Path $App) }
Check 'Windows no longer lists the app' { -not (Test-Path $Key) }
Check 'shortcuts are gone' { -not (Test-Path $StartLink) -and -not (Test-Path $DesktopLink) -and -not (Test-Path $StartupLink) }
Check 'invitation file type is gone' { -not (Test-Path $Invite) }
Check 'settings and history are kept' { (Test-Path $marker) -and (Test-Path (Join-Path $Data 'openwhisper.db')) }
if ($Scenario -ne 'beside-python') {
    Check 'openwhisper link handler is gone' { -not (Test-Path 'HKCU:\Software\Classes\openwhisper') }
} else {
    Check 'Python app, data, uninstall entry and links are untouched' {
        (Get-Content (Join-Path $PyData 'openwhisper_settings.json')) -eq 'python settings' -and
        (Get-Content (Join-Path $PyApp 'OpenWhisper.exe')) -eq 'python app' -and
        @(Get-ChildItem $PyData).Count -eq 1 -and
        (Get-ItemProperty $PyKey).DisplayName -eq 'OpenWhisper' -and
        (Get-DefaultValue $Scheme) -eq $PyCommand
    }
}
if (Test-Path (Join-Path $Data 'logs')) { Copy-Item (Join-Path $Data 'logs') (Join-Path $OutDir 'app-logs') -Recurse }
$Report | Set-Content (Join-Path $OutDir 'report.txt')
if ($env:GITHUB_STEP_SUMMARY) { @('```') + $Report + @('```') | Add-Content $env:GITHUB_STEP_SUMMARY }
if ($script:Failed) { throw "$script:Failed check(s) failed" }
