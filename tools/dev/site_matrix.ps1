# Load a list of real sites in the guest browser and report, per site, what the
# engine actually did: render time, page size, image count, decode failures and
# panics. Run it while you own the device — it clears logcat between sites.
#
#   powershell -File tools\dev\site_matrix.ps1
#   powershell -File tools\dev\site_matrix.ps1 -Urls https://example.com/
#
# Each site gets `-SettleSeconds` (default 22) after the intent; the engine logs
# `web render`, `images N in M ms`, `web img: decode failed` and `PANIC`.
param(
    [string[]]$Urls = @(
        "https://news.ycombinator.com/",
        "https://www.debian.org/",
        "https://en.m.wikipedia.org/wiki/Virtual_reality",
        "https://www.bbc.com/news",
        "https://developer.mozilla.org/en-US/",
        "https://example.com/"
    ),
    [int]$SettleSeconds = 22,
    [string]$Adb = "C:\Users\Siu\AppData\Local\Android\Sdk\platform-tools\adb.exe"
)

if (-not (Test-Path $Adb)) { Write-Host "adb not found at $Adb"; exit 1 }

function Get-Log {
    & $Adb logcat -d -s KimiOS:V 2>&1
}

$rows = @()
foreach ($url in $Urls) {
    & $Adb logcat -c 2>&1 | Out-Null
    & $Adb shell am force-stop com.kimios.libos 2>&1 | Out-Null
    & $Adb shell am start -n com.kimios.libos/.MainActivity --es url $url 2>&1 | Out-Null
    Start-Sleep -Seconds $SettleSeconds
    $log = (Get-Log) -join "`n"

    $render = [regex]::Match($log, 'web render (\d+) ms, total (\d+) ms, (\d+) bytes, layout (\d+) zoom (\d+)')
    $images = [regex]::Match($log, 'images (\d+) in (\d+) ms')
    $failed = [regex]::Matches($log, 'web img: decode failed kind=([a-z]+)')
    $panic  = $log -match 'PANIC'

    $rows += [pscustomobject]@{
        site    = ([uri]$url).Host
        render  = if ($render.Success) { "$($render.Groups[1].Value)ms" } else { "-" }
        total   = if ($render.Success) { "$($render.Groups[2].Value)ms" } else { "NO RENDER" }
        bytes   = if ($render.Success) { $render.Groups[3].Value } else { "-" }
        layout  = if ($render.Success) { $render.Groups[4].Value } else { "-" }
        images  = if ($images.Success) { $images.Groups[1].Value } else { "0" }
        img_ms  = if ($images.Success) { $images.Groups[2].Value } else { "-" }
        bad     = $failed.Count
        panic   = $panic
    }
    Write-Host ("done: {0}" -f $url)
}

$rows | Format-Table -AutoSize