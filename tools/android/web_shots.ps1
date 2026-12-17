<#
.SYNOPSIS
Render a batch of local HTML pages in the KimiOS browser on a running emulator and
collect one screenshot plus the engine's own counters per page.

.DESCRIPTION
For every page this script:
  1. pushes tools/host/pages/<page> to the guest /disk/site/<page>,
  2. points /disk/web_last.txt at file:///disk/site/<page>,
  3. force-stops and restarts KimiOS straight into the Browser app (--es openapp 10),
  4. taps GO (physical 1080x1920 coordinates),
  5. waits for the page to settle, then pulls a PNG and the text of /disk/tmp/web_dbg.txt.

Output: <Out>\<page>.png and <Out>\log.txt (one line per page: name, frags, decoded,
with_px, bytes, elapsed ms, screen bytes). The PNGs are binary-safe (adb exec-out is
redirected with Start-Process, never through PowerShell's text redirection).

.EXAMPLE
pwsh tools/android/web_shots.ps1
pwsh tools/android/web_shots.ps1 -Pages debian.htm,kernel_docs.htm -Settle 12
pwsh tools/android/web_shots.ps1 -Pages wiki_minerva.htm -Dark
#>
[CmdletBinding()]
param(
    [string[]] $Pages = @(
        'man7.htm', 'debian.htm', 'kernel_docs.htm', 'sqlite.htm',
        'arch_wiki.htm', 'wiki_vr.htm', 'wiki_minerva.htm', 'mdn_display.htm',
        'hn.html', 'customtabs.htm', 'grid.html', 'bspacing.html'
    ),
    [string] $Out = "$env:TEMP\web_shots",
    [int]    $Settle = 9,
    [string] $Device = 'emulator-5554',
    [string] $Adb = 'C:\Users\Siu\AppData\Local\Android\Sdk\platform-tools\adb.exe',
    [string] $PagesDir = ''
)

$ErrorActionPreference = 'Stop'
$pkg = 'com.kimios.libos'

if ([string]::IsNullOrEmpty($PagesDir)) {
    $here = Split-Path -Parent $MyInvocation.MyCommand.Path
    $PagesDir = Join-Path $here '..\host\pages'
}

# `powershell -File script.ps1 -Pages a,b` binds the whole comma list as one
# string, so split it here and accept both the array and the single-token form.
if ($Pages.Count -eq 1 -and $Pages[0] -like '*,*') {
    $Pages = $Pages[0] -split ','
}
$Pages = @($Pages | ForEach-Object { $_.Trim() } | Where-Object { $_ })

if (-not (Test-Path $Adb)) { throw "adb not found at $Adb" }
if (-not (Test-Path $Out)) { New-Item -ItemType Directory -Path $Out | Out-Null }
$log = Join-Path $Out 'log.txt'
if (Test-Path $log) { Remove-Item $log }

function Invoke-Adb {
    param([Parameter(ValueFromRemainingArguments = $true)] [string[]] $Args)
    & $Adb -s $Device @Args
}

function Shot {
    param([string] $Path)
    Start-Process -FilePath $Adb `
        -ArgumentList @('-s', $Device, 'exec-out', 'screencap', '-p') `
        -RedirectStandardOutput $Path -Wait -NoNewWindow
}

function Guest-Read {
    param([string] $Path)
    (& $Adb -s $Device shell "run-as $pkg cat $Path" 2>$null) -join "`n"
}

# One-time setup: the guest site directory and the debug switch the engine checks.
Invoke-Adb shell "run-as $pkg mkdir -p files/disk/site files/disk/tmp" | Out-Null
Invoke-Adb shell "run-as $pkg touch files/disk/tmp/web_dbg_on" | Out-Null

Add-Content -Path $log -Value "# web_shots $(Get-Date -Format o) device=$Device settle=${Settle}s"

foreach ($page in $Pages) {
    $src = Join-Path $PagesDir $page
    if (-not (Test-Path $src)) {
        Add-Content -Path $log -Value "$page`tMISSING"
        Write-Host "skip $page (not in $PagesDir)"
        continue
    }

    $remote = "/data/local/tmp/web_shot_page"
    & $Adb -s $Device push $src $remote | Out-Null
    Invoke-Adb shell "run-as $pkg cp $remote files/disk/site/$page" | Out-Null
    Invoke-Adb shell "run-as $pkg sh -c 'printf file:///disk/site/$page > files/disk/web_last.txt'" | Out-Null

    $t0 = [DateTime]::UtcNow
    Invoke-Adb shell "am force-stop $pkg" | Out-Null
    Start-Sleep -Milliseconds 500
    Invoke-Adb shell "am start -n $pkg/.MainActivity --es openapp 10" | Out-Null
    Start-Sleep -Milliseconds 2600
    Invoke-Adb shell 'input tap 933 272' | Out-Null
    Start-Sleep -Seconds $Settle
    Invoke-Adb shell 'input tap 540 640' | Out-Null   # dismiss any toast/menu, no scroll
    Start-Sleep -Milliseconds 400

    $png = Join-Path $Out ($page + '.png')
    Shot -Path $png
    $elapsed = [int]([DateTime]::UtcNow - $t0).TotalMilliseconds

    $dbg = (Guest-Read 'files/disk/tmp/web_dbg.txt') -replace "`r?`n", ' '
    $pb = (Guest-Read 'files/disk/tmp/web_page.bin').Length
    $screen = if (Test-Path $png) { (Get-Item $png).Length } else { 0 }

    $line = "{0}`tfrags_unknown`t{1}`tpage_bytes={2}`tshot_bytes={3}`t{4}ms" -f $page, $dbg.Trim(), $pb, $screen, $elapsed
    Add-Content -Path $log -Value $line
    Write-Host $line
}

# Leave the debug switch as we found it: remove it so the engine stays quiet.
Invoke-Adb shell "run-as $pkg rm -f files/disk/tmp/web_dbg_on" | Out-Null
Write-Host "web_shots: log -> $log"

