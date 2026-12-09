# Run the Linux guest compatibility matrix on the emulator with one command.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/host/guest_compat_matrix.ps1
#   ... -Install            rebuild+install nothing; just install the existing APK
#   ... -Apk <path>         install a specific APK first
#
# The guest side is tools/host/guest_compat_matrix.sh, pushed into
# files/disk/alpine/root/tmp/ and run through the app's guest launcher
# (`am start ... --es linux bin/sh --es arg /tmp/guest_compat_matrix.sh`).
# Results are written to the guest's /tmp/guest_compat_matrix.txt and read back
# with run-as, so no logcat parsing is involved.
#
# Rows (PASS/FAIL) exercise the kimi_elf.c seccomp trap table:
#   vfork/clone emulation  -> timeout, timeout 'yes|head', xargs, find -exec,
#                             tar -czf/-tzf, gzip roundtrip, time
#   legacy path syscalls   -> mkdir, ln -s (target stays guest text), lstat,
#                             chmod, cp, mv (renameat), rm (unlinkat/rmdir)
#   readlink               -> readlink /bin/sh == /bin/busybox
#   synthesized /proc      -> /proc/uptime, /proc/loadavg
#   /disk mount            -> ls /disk/pet, stat + cat /disk/pet/active.txt
#
# Package-install rows have their own fixtures: these stage a network-less
# Alpine repository at /disk/alpine/repo/x86_64 (real patch + bzip2 packages
# plus an APKINDEX built from tools/host/guestapp/) and local wheels at
# /disk/alpine/pkgs (six), so "apk-offline" and "pip-wheel" run without any
# network on the device. The packages and wheel are downloaded once into
# %TEMP%\kimios_pkgcache and sha256-verified; staging is skipped (rows become
# ENV) when the download fails.
#
# ENV rows are expected to "fail" on Android and must not fail the run:
#   hardlink  - SELinux refuses linkat on app data even for owned files
#   chown     - set-id is blocked by the app sandbox
#   ps        - other processes' /proc entries are unreadable, header only
#
# Exit code: 0 when every must-pass row is PASS, 1 otherwise (or when the
# device/APK is missing).
param(
    [string]$Apk = "",
    [string]$Serial = "emulator-5554"
)
$ErrorActionPreference = "Continue"
$adb  = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe"
$pkg  = "com.kimios.libos"
$disk = "/data/user/0/$pkg/files/disk"
$here = $PSScriptRoot

if (-not (Test-Path $adb)) { Write-Error "adb not found at $adb"; exit 1 }
$devices = (& $adb devices 2>&1) -join "`n"
if ($devices -notmatch [regex]::Escape($Serial)) { Write-Error "device $Serial not attached"; exit 1 }

if ($Apk) {
    Write-Output "== install $Apk"
    & $adb -s $Serial install -r $Apk 2>&1 | Select-Object -Last 2
}
if (-not (Test-Path "$here\guest_compat_matrix.sh")) { Write-Error "missing guest_compat_matrix.sh"; exit 1 }

Write-Output "== stage guest script"
& $adb -s $Serial push "$here\guest_compat_matrix.sh" /data/local/tmp/guest_compat_matrix.sh 2>&1 | Out-Null
& $adb -s $Serial shell "run-as $pkg cp /data/local/tmp/guest_compat_matrix.sh files/disk/alpine/root/tmp/guest_compat_matrix.sh" 2>&1 | Out-Null
& $adb -s $Serial shell "run-as $pkg chmod 755 files/disk/alpine/root/tmp/guest_compat_matrix.sh" 2>&1 | Out-Null
& $adb -s $Serial shell "run-as $pkg rm -f files/disk/alpine/root/tmp/guest_compat_matrix.txt" 2>&1 | Out-Null

# ---- package-install fixtures: local apk repo + pip wheels -----------------
# Rows "apk-offline" and "pip-wheel" need a few real files inside the guest:
#   /disk/alpine/repo/x86_64/{APKINDEX.tar.gz,patch-*.apk,bzip2-*.apk}
#   /disk/alpine/pkgs/six-*.whl
# The two packages and the wheel are fetched once into %TEMP%\kimios_pkgcache
# (sha256-verified) and the index is built from tools/host/guestapp/.
$cache = "$env:TEMP\kimios_pkgcache"
New-Item -ItemType Directory -Force -Path $cache | Out-Null

function Get-Fixture([string]$url, [string]$file, [string]$sha) {
    $path = Join-Path $cache $file
    if (-not (Test-Path $path)) {
        Write-Host "  fetch $file"
        try { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $path -TimeoutSec 60 }
        catch { Write-Host "  !! download failed: $($_.Exception.Message)"; return $null }
    }
    $got = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLower()
    if ($got -ne $sha) { Write-Host "  !! sha256 mismatch for $file ($got)"; return $null }
    return $path
}

$apkBase = "https://dl-cdn.alpinelinux.org/alpine/v3.20/main/x86_64"
$patchApk = Get-Fixture "$apkBase/patch-2.7.6-r10.apk" "patch-2.7.6-r10.apk" "66f6bbd839cd3b9b1911d7111da1b21a7958d9ffcf1667519b18df432f8de18b"
$bzip2Apk = Get-Fixture "$apkBase/bzip2-1.0.8-r6.apk" "bzip2-1.0.8-r6.apk" "ae484b43cfee97b924f31b5a8111af1621f56644f7fa701499cea3d577df1a20"
$sixWhl  = Get-Fixture "https://files.pythonhosted.org/packages/b7/ce/149a00dd41f10bc29e5921b496af8b574d8413afcd5e30dfa0ed46c2cc5e/six-1.17.0-py2.py3-none-any.whl" "six-1.17.0-py2.py3-none-any.whl" "4721f391ed90541fddacab5acf947aa0d3dc7d27b2e1e8eda2be8970586c3274"

if ($patchApk -and $bzip2Apk -and $sixWhl) {
    Write-Output "== stage guest package fixtures"
    $idxSrc = Join-Path $here "guestapp"
    $idxTar = Join-Path $cache "APKINDEX.tar.gz"
    if (-not (Test-Path "$idxSrc\APKINDEX")) { Write-Error "missing $idxSrc\APKINDEX"; exit 1 }
    Push-Location $idxSrc
    try { & tar.exe -czf $idxTar DESCRIPTION APKINDEX 2>&1 | Out-Null } finally { Pop-Location }

    $repoLocal = "$env:TEMP\kimios_repo"
    Remove-Item -Recurse -Force $repoLocal -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $repoLocal | Out-Null
    Copy-Item $idxTar, $patchApk, $bzip2Apk $repoLocal
    $pkgLocal = "$env:TEMP\kimios_pkgs"
    Remove-Item -Recurse -Force $pkgLocal -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $pkgLocal | Out-Null
    Copy-Item $sixWhl $pkgLocal

    & $adb -s $Serial shell "rm -rf /data/local/tmp/kimi_repo /data/local/tmp/kimi_pkgs" 2>&1 | Out-Null
    & $adb -s $Serial push $repoLocal /data/local/tmp/kimi_repo 2>&1 | Out-Null
    & $adb -s $Serial push $pkgLocal /data/local/tmp/kimi_pkgs 2>&1 | Out-Null
    & $adb -s $Serial shell "run-as $pkg sh -c 'mkdir -p files/disk/alpine/repo/x86_64 files/disk/alpine/pkgs'" 2>&1 | Out-Null
    & $adb -s $Serial shell "run-as $pkg sh -c 'cp /data/local/tmp/kimi_repo/x86_64/* files/disk/alpine/repo/x86_64/; cp /data/local/tmp/kimi_pkgs/* files/disk/alpine/pkgs/'" 2>&1 | Out-Null
    $n = & $adb -s $Serial shell "run-as $pkg sh -c 'ls files/disk/alpine/repo/x86_64 | wc -l; ls files/disk/alpine/pkgs | wc -l'" 2>&1
    Write-Output ("  repo files={0} wheel files={1}" -f ($n[0], $n[1]))
} else {
    Write-Output "== package fixtures unavailable - apk-offline/pip-wheel rows will be ENV"
}

Write-Output "== run guest matrix"
& $adb -s $Serial shell am force-stop $pkg 2>&1 | Out-Null
& $adb -s $Serial shell am start -n "$pkg/.MainActivity" --es linux "bin/sh" --es arg "/tmp/guest_compat_matrix.sh" 2>&1 | Select-Object -Last 2 | Out-Null

$txt = "$disk/alpine/root/tmp/guest_compat_matrix.txt"
$rows = $null
for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Seconds 2
    $out = & $adb -s $Serial shell "run-as $pkg cat files/disk/alpine/root/tmp/guest_compat_matrix.txt" 2>&1
    if ($out -match 'DONE') { $rows = @($out); break }
}
if (-not $rows) {
    Write-Output "!! guest produced no answer (crash or timeout) - last logcat:"
    & $adb -s $Serial logcat -d -s KimiOS-guest:V 2>&1 | Select-Object -Last 15
    exit 1
}

Write-Output ""
Write-Output ("{0,-24} {1}" -f "ROW", "RESULT")
$failed = 0
foreach ($line in $rows) {
    if ($line -match '^(PASS|FAIL|ENV)\s+(\S+)\s*(.*)$') {
        $kind = $Matches[1]; $name = $Matches[2]; $detail = $Matches[3]
        if ($kind -eq 'FAIL') { $failed++; $tag = "FAIL" }
        elseif ($kind -eq 'ENV') { $tag = "env" }
        else { $tag = "ok" }
        Write-Output ("{0,-24} {1,-4} {2}" -f $name, $tag, $detail)
    }
}
$done = ($rows | Select-String 'DONE').Line
Write-Output ""
Write-Output "== $done"
if ($failed -gt 0) { Write-Output "RESULT: $failed must-pass row(s) FAILED"; exit 1 }
Write-Output "RESULT: all must-pass rows PASS"
exit 0