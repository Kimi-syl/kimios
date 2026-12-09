<#
.SYNOPSIS
    Host-side smoke test for the Maps app on emulator-5554.

.DESCRIPTION
    Launches KimiOS, optionally taps the Maps icon on the desktop, waits for
    tiles, pans with a swipe and captures screenshots plus the interesting
    logcat lines. Everything lands in -OutDir (screenshots as PNG, logcat as
    text) so the result can be attached to a report.

    The script only reads/writes %TEMP% and talks to adb; it never installs,
    uninstalls or clears app data.

.PARAMETER Open
    Tap the desktop icon at -IconX/-IconY first (the shell's Maps icon; the
    Lead reported it around (186, 1000) on a 1080x1920 panel).

.PARAMETER Pan
    Also swipe to pan after the first screenshot (default on).

.EXAMPLE
    powershell -File tools\host\device_maps_test.ps1 -Open
#>
param(
    [string]$Adb = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe",
    [string]$Serial = "emulator-5554",
    [string]$OutDir = "$env:TEMP\maps_dev",
    [switch]$Open,
    [int]$IconX = 186,
    [int]$IconY = 1000,
    [int]$TileWaitSeconds = 6,
    [switch]$SkipPan
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Shot([string]$name) {
    $path = Join-Path $OutDir "$name.png"
    # Binary-safe: `adb exec-out screencap -p > file` would append CRLF on Windows.
    Start-Process -FilePath $Adb `
        -ArgumentList @('-s', $Serial, 'exec-out', 'screencap', '-p') `
        -RedirectStandardOutput $path -Wait -NoNewWindow
    $len = (Get-Item $path).Length
    Write-Host ("[shot] {0} ({1} bytes)" -f $path, $len)
    return $path
}

function Shell([string]$cmd) {
    & $Adb -s $Serial shell $cmd 2>$null | Out-Null
}

Write-Host "[maps] restarting app"
Shell "am force-stop com.kimios.libos"
Shell "logcat -c"
Shell "am start -n com.kimios.libos/.MainActivity"
Start-Sleep -Seconds 4

if ($Open) {
    Write-Host "[maps] tapping Maps icon at ($IconX, $IconY)"
    Shell "input tap $IconX $IconY"
    Start-Sleep -Seconds 2
}

Shot "maps_1_open" | Out-Null
Write-Host "[maps] waiting $TileWaitSeconds s for tiles"
Start-Sleep -Seconds $TileWaitSeconds
Shot "maps_2_tiles" | Out-Null

if (-not $SkipPan) {
    # Pan the map down/right: finger moves up-left, so the map slides down.
    Write-Host "[maps] swiping to pan"
    Shell "input swipe 540 1200 540 900 400"
    Start-Sleep -Seconds 3
    Shot "maps_3_pan" | Out-Null
}

# What the engine logged: tile fetches (with bytes in the new APK), map
# milestones, and anything fatal.
$logPath = Join-Path $OutDir "logcat.txt"
& $Adb -s $Serial logcat -d 2>$null | Out-File -FilePath $logPath -Encoding utf8
Write-Host "[maps] logcat -> $logPath"
Select-String -Path $logPath -Pattern 'fetchAsyncEx|maps|tile|FATAL EXCEPTION|AndroidRuntime|Compatible' |
    Select-Object -First 60 |
    ForEach-Object { $_.Line } |
    Out-String -Width 220

Write-Host "[maps] bring the launcher back"
Shell "input keyevent 3"
Write-Host "[maps] done"