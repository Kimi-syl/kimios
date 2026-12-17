# Compile-gates android/jni/kimi_elf.c for BOTH guest-loading architectures.
#
# The guest loader is the only way Alpine binaries run at all; a file that only
# builds for x86_64 makes the whole compatibility layer emulator-only. This gate
# is cheap (two -c compiles, no link, no rust build) and must stay green for
# every change under android/jni.
#
# Usage:
#   pwsh tools/android/check-native-arches.ps1
#   pwsh tools/android/check-native-arches.ps1 -Ndk C:\path\to\ndk        # pin an NDK
#   pwsh tools/android/check-native-arches.ps1 -Source some/other.c         # gate a scratch copy
#   pwsh tools/android/check-native-arches.ps1 -Arches aarch64              # one arch only
#
# Exit code 0 = every requested arch compiled; 1 = at least one error.
param(
    [string[]] $Arches = @("aarch64", "x86_64"),
    [string]   $Source = "android/jni/kimi_elf.c",
    [string]   $Ndk = "",
    [string]   $OutDir = ""
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$src = if ([System.IO.Path]::IsPathRooted($Source)) { $Source } else { Join-Path $repo $Source }
if (-not (Test-Path $src)) { Write-Host "check-native-arches: missing source $src"; exit 1 }
if (-not $OutDir) { $OutDir = Join-Path $env:TEMP "kimi-arch-check" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# NDK discovery: explicit -Ndk, then $env:ANDROID_NDK_HOME, then the newest
# directory under the SDK's ndk/ folder.
function Find-Ndk {
    param([string] $Explicit)
    if ($Explicit) {
        if (Test-Path $Explicit) { return $Explicit }
        throw "check-native-arches: -Ndk '$Explicit' does not exist"
    }
    if ($env:ANDROID_NDK_HOME -and (Test-Path $env:ANDROID_NDK_HOME)) { return $env:ANDROID_NDK_HOME }
    $sdkNdk = Join-Path $env:LOCALAPPDATA "Android\Sdk\ndk"
    if (Test-Path $sdkNdk) {
        $best = Get-ChildItem $sdkNdk -Directory |
                Sort-Object { try { [version]($_.Name -replace '^(\d+)\.(\d+)\.(\d+).*$', '$1.$2.$3') } catch { [version]"0.0.0" } } -Descending |
                Select-Object -First 1
        if ($best) { return $best.FullName }
    }
    throw "check-native-arches: no NDK found (set ANDROID_NDK_HOME or pass -Ndk)"
}

$ndk = Find-Ndk $Ndk
$tool = Join-Path $ndk "toolchains\llvm\prebuilt\windows-x86_64\bin"
$failed = 0
Write-Host ("check-native-arches: ndk " + (Split-Path -Leaf $ndk))

foreach ($arch in $Arches) {
    $clang = Join-Path $tool "$arch-linux-android26-clang.cmd"
    if (-not (Test-Path $clang)) {
        Write-Host ("  {0,-8} SKIP  no clang at {1}" -f $arch, $clang)
        $failed = 1
        continue
    }
    $obj = Join-Path $OutDir ("kimi_elf_" + $arch + ".o")
    # Windows PowerShell 5.1 turns a native command's stderr into a terminating
    # error under -ErrorAction Stop, so relax it just for the compile and read
    # the diagnostics out of the merged stream instead.
    $ErrorActionPreference = "Continue"
    $log = & $clang -c -fPIC -O2 -Wall -Wextra -ferror-limit=0 -o $obj $src `
                    -I (Join-Path $repo "android\jni") -I (Join-Path $repo "android\jni\win32") 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    $errors = @($log | Select-String -Pattern "error:")
    $warns  = @($log | Select-String -Pattern "warning:")
    if ($code -ne 0 -or $errors.Count -gt 0) {
        $failed = 1
        Write-Host ("  {0,-8} FAIL  {1} error(s)" -f $arch, $errors.Count)
        $errors | ForEach-Object { Write-Host ("      " + $_) }
    } else {
        $size = if (Test-Path $obj) { (Get-Item $obj).Length } else { 0 }
        Write-Host ("  {0,-8} ok    {1} warnings, object {2} bytes" -f $arch, $warns.Count, $size)
        # aarch64 still has 4 emulation helpers that only x86_64 calls; that is
        # a known follow-up port, not a build error, so warnings never fail.
    }
}

if ($failed -ne 0) { Write-Host "check-native-arches: FAILED"; exit 1 }
Write-Host "check-native-arches: OK ($($Arches -join ', '))"
exit 0