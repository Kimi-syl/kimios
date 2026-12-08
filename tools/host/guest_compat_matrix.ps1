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