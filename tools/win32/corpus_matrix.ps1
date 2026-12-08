# Corpus compatibility matrix for the Win32 guest layer.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/win32/corpus_matrix.ps1
#   ... -Device                 also run the device column (needs the emulator)
#   ... -Apk <path>             install this APK on the device first
#   ... -Serial emulator-5554   adb serial
#   ... -Timeout 25             seconds to wait for one device row
#
# The host column is tools/win32/corpus_rows.sh (the same binaries through
# tools/win32/bin/host, so results are comparable with the device).  The device
# column stages each binary into files/disk/alpine/root/tmp/w32/, launches it
# with `am start ... --es w32 <path> --es wargs <args> --es dest <file>` and
# reads the captured stdout back with run-as, plus the exit code from logcat
# tag KimiOS-guest (`win32_run <exe> exit=N`).
#
# Rows: sqlite3, rg, jq, jq_eval, openssl, openssl_rand, openssl_dgst, vim, busybox, curl, 7zr.
# Exit code: 0 when every staged row PASSes and nothing LOADFAILs/FAILs.
param(
    [switch]$Device,
    [string]$Apk = "",
    [string]$Serial = "emulator-5554",
    [int]$Timeout = 25
)
$ErrorActionPreference = "Continue"
$adb  = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe"
$wsl  = "wsl.exe"
$pkg  = "com.kimios.libos"
$disk = "/data/user/0/$pkg/files/disk"
$here = $PSScriptRoot
$repo = Split-Path (Split-Path $here -Parent) -Parent

# name = row id; bin = path under tools/win32/bin; args = command line (split
# by the device's tokenizer, so keep them simple and quote-free where possible);
# ok = required substring in captured stdout for PASS.
$rows = @(
    @{ name = "sqlite";  bin = "corpus/sqlite/sqlite3.exe"; args = ":memory: select 1+1;"; ok = "2" },
    @{ name = "rg";      bin = "corpus/rg/rg.exe";         args = "--version";            ok = "ripgrep" },
    @{ name = "jq";      bin = "corpus/jq/jq.exe";         args = "-n 1+1";               ok = "2" },
    @{ name = "jq_eval"; bin = "corpus/jq/jq.exe";         args = "-n .[0]";              ok = "null" },
    @{ name = "openssl"; bin = "corpus/openssl/openssl.exe"; args = "version";            ok = "OpenSSL" },
    @{ name = "openssl_rand"; bin = "corpus/openssl/openssl.exe"; args = "rand -hex 8"; ok = "" },
    @{ name = "openssl_dgst"; bin = "corpus/openssl/openssl.exe"; args = "dgst -sha256"; ok = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" },
    @{ name = "vim";     bin = "corpus/vim/vim.exe";       args = "--version";            ok = "VIM" },
    @{ name = "busybox"; bin = "busybox.exe";              args = "echo hi";              ok = "hi" },
    @{ name = "curl";    bin = "curl.exe";                 args = "--version";            ok = "curl" },
    @{ name = "7zr";     bin = "7zr.exe";                  args = "--help";               ok = "7-Zip" }
)

function Get-HostRows {
    $script = Join-Path $here "corpus_rows.sh"
    if (-not (Test-Path $script)) { return @{} }
    $winPath = $script -replace '\\', '/'
    $wslPath = ((& $wsl wslpath -a $winPath) -join '').Trim()
    if (-not $wslPath) { return @{} }
    $lines = & $wsl bash $wslPath 2>&1
    $map = @{}
    foreach ($line in $lines) {
        if ("$line" -match '^HOST\s+(\S+)\s+(PASS|FAIL|LOADFAIL|SKIP)\s*(.*)$') {
            $map[$Matches[1]] = @{ kind = $Matches[2]; detail = $Matches[3] }
        }
    }
    return $map
}

function Invoke-DeviceRow($row, $name, $exe, $args) {
    $w32 = "$disk/alpine/root/tmp/w32"
    & $adb -s $Serial shell "run-as $pkg mkdir -p files/disk/alpine/root/tmp/w32" 2>&1 | Out-Null
    & $adb -s $Serial shell "run-as $pkg rm -f files/disk/alpine/root/tmp/w32/$name.out" 2>&1 | Out-Null
    & $adb -s $Serial shell "run-as $pkg chmod 755 $($exe)" 2>&1 | Out-Null
    & $adb -s $Serial shell am force-stop $pkg 2>&1 | Out-Null
    $startArgs = @("shell", "am", "start", "-n", "$pkg/.MainActivity",
        "--es", "w32", "$w32/$exe", "--es", "wargs", $args,
        "--es", "dest", "$w32/$name.out")
    & $adb -s $Serial @startArgs 2>&1 | Select-Object -Last 1 | Out-Null

    $out = ""
    $deadline = (Get-Date).AddSeconds($Timeout)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 700
        $out = (& $adb -s $Serial shell "run-as $pkg cat files/disk/alpine/root/tmp/w32/$name.out" 2>&1) -join "`n"
        if ($out -and $out -notmatch 'No such file') { break }
    }
    $log = (& $adb -s $Serial logcat -d -s KimiOS-guest:V 2>&1 | Select-Object -Last 40) -join "`n"
    $exit = $null
    if ($log -match "win32_run .*$([regex]::Escape($exe)) exit=(-?\d+)") { $exit = [int]$Matches[1] }

    if ($exit -eq $null -and -not $out) { return @{ kind = "FAIL"; detail = "no exit code, no output" } }
    if ($out -match 'unresolved imports') { return @{ kind = "LOADFAIL"; detail = (($out -split "`n")[0]) } }
    if ($exit -eq -1) { return @{ kind = "FAIL"; detail = (($out -split "`n")[0]) } }
    if ($out -match [regex]::Escape($row.ok)) { return @{ kind = "PASS"; detail = "rc=$exit" } }
    return @{ kind = "FAIL"; detail = "rc=$exit $(($out -split "`n")[0])" }
}

$hostRows = Get-HostRows
$devRows  = @{}

if ($Device) {
    if (-not (Test-Path $adb)) { Write-Error "adb not found at $adb"; exit 1 }
    $devices = (& $adb devices 2>&1) -join "`n"
    if ($devices -notmatch [regex]::Escape($Serial)) { Write-Error "device $Serial not attached"; exit 1 }
    if ($Apk) {
        Write-Output "== install $Apk"
        & $adb -s $Serial install -r $Apk 2>&1 | Select-Object -Last 2
    }
    Write-Output "== stage corpus into the guest rootfs"
    foreach ($row in $rows) {
        $src = Join-Path (Join-Path (Join-Path $repo "tools\win32\bin") "") $row.bin
        if (-not (Test-Path $src)) { Write-Output " -- skip $($row.name): $src missing"; continue }
        $dir = Split-Path $src -Parent
        & $adb -s $Serial push $dir/. /data/local/tmp/w32_$($row.name)/ 2>&1 | Select-Object -Last 1 | Out-Null
        & $adb -s $Serial shell "run-as $pkg mkdir -p files/disk/alpine/root/tmp/w32" 2>&1 | Out-Null
        & $adb -s $Serial shell "run-as $pkg cp -R /data/local/tmp/w32_$($row.name)/. files/disk/alpine/root/tmp/w32/" 2>&1 | Out-Null
    }
}

Write-Output ""
Write-Output ("{0,-10} {1,-22} {2,-22} {3}" -f "ROW", "HOST", "DEVICE", "DETAIL")
$must = 0; $bad = 0
foreach ($row in $rows) {
    $name = $row.name
    $h = $hostRows[$name]
    $hk = if ($h) { $h.kind } else { "n/a" }
    $hd = if ($h) { $h.detail } else { "" }
    $dk = "n/a"; $dd = ""
    if ($Device) {
        $src = Join-Path $repo "tools\win32\bin\$($row.bin)"
        if (Test-Path $src) {
            $exeName = Split-Path $row.bin -Leaf
            $devRows[$name] = Invoke-DeviceRow $row $name $exeName $row.args
            $dk = $devRows[$name].kind; $dd = $devRows[$name].detail
            $must++
            if ($dk -ne "PASS") { $bad++ }
        }
    }
    Write-Output ("{0,-10} {1,-22} {2,-22} {3}" -f $name, ("$hk $hd".Substring(0, [Math]::Min(20, "$hk $hd".Length))), ("$dk $dd".Substring(0, [Math]::Min(20, "$dk $dd".Length))), $hd)
}
Write-Output ""
if ($Device) {
    Write-Output "RESULT: $($must - $bad)/$must device rows PASS"
    if ($bad -gt 0) { exit 1 }
} else {
    Write-Output "RESULT: host column only (add -Device for the emulator column)"
}
exit 0