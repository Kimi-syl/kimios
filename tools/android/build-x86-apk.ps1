# Build the x86_64 debug APK used for emulator testing.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/android/build-x86-apk.ps1
#
# The repo's JNI is compiled directly (its NEON paths are __aarch64__-guarded)
# together with the arch-generic guest ELF loader (android/jni/kimi_elf.c) and
# the Win32 compatibility shim (android/jni/kimi_win32.c + android/jni/win32/).
$ErrorActionPreference = "Continue"
$sdk  = "$env:LOCALAPPDATA\Android\Sdk"
$BT   = "$sdk\build-tools\34.0.0"
$ndk  = "$sdk\ndk\26.1.10909125\toolchains\llvm\prebuilt\windows-x86_64"
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$AD   = "$repo\android"
$t    = "$env:TEMP\x86test"
# An alternate scratch directory lets two people build without contending for
# the shared one (the lock below would otherwise serialise them completely).
if ($env:KIMIOS_APK_DIR) { $t = $env:KIMIOS_APK_DIR }
$out  = "$t\build"
$env:JAVA_HOME = "$env:LOCALAPPDATA\Programs\jdk17"
$env:PATH = "$env:JAVA_HOME\bin;$env:USERPROFILE\.cargo\bin;$env:PATH"
$jar = "$sdk\platforms\android-34\android.jar"

# VRoid Hub OAuth credentials are compiled in via option_env!, so they must be
# present in the environment before cargo runs.
$cred = Join-Path $repo ".oauth-credentials.json"
if (Test-Path $cred) {
    $c = Get-Content $cred -Raw | ConvertFrom-Json
    $env:KIMIOS_VROID_CLIENT_ID = $c.application_id
    $env:KIMIOS_VROID_CLIENT_SECRET = $c.secret
    Write-Host "  oauth credentials: injected"
} else {
    Write-Host "  oauth credentials: ABSENT - Hub downloads will be disabled"
}

New-Item -ItemType Directory -Force -Path $out,"$out\classes","$out\dex" | Out-Null

# One build at a time. The scratch directory is shared by everybody who builds
# this APK, and two concurrent runs overwrite each other's libkimios.so and
# artifact mid-flight (a ZIP landing in place of the .so makes Android refuse
# to dlopen it). A lock file in the scratch dir serialises them.
$lock = "$t\build.lock"
for ($i = 0; $i -lt 60; $i++) {
    try {
        $fd = [IO.File]::Open($lock, 'CreateNew', 'Write', 'None')
        $fd.Close()
        break
    } catch {
        # A crashed build leaves the lock behind; expire it after 15 minutes.
        $stale = Get-Item $lock -ErrorAction SilentlyContinue
        if ($stale -and ((Get-Date) - $stale.LastWriteTime).TotalMinutes -gt 15) {
            Remove-Item $lock -Force -ErrorAction SilentlyContinue
            continue
        }
        if ($i -eq 59) { Write-Host "BUILD_LOCKED: another build holds $lock"; exit 1 }
        Start-Sleep -Seconds 2
    }
}

try {
# The guest ELF loader is the only way Alpine binaries run at all, and it must
# keep building for BOTH arches: an x86_64-only loader makes the whole
# compatibility layer emulator-only. Cheap fail-fast gate before the slow rust
# build (two -c compiles, no link).
Write-Host "[0/6] native arch gate (aarch64 + x86_64)"
& (Join-Path $PSScriptRoot "check-native-arches.ps1") -Ndk "$sdk\ndk\26.1.10909125"
if ($LASTEXITCODE -ne 0) { Write-Host "  native arch gate failed"; exit 1 }

Write-Host "[1/6] rust staticlib (x86_64-linux-android)"
$env:CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER = "$ndk\bin\x86_64-linux-android26-clang.cmd"
Push-Location "$repo\user"
cargo build --release -p kimi-gui --lib --target x86_64-linux-android 2>&1 | Select-String '^error|Finished' | Select-Object -Last 2 | ForEach-Object { "  " + $_.Line.Trim() }
$rustRc = $LASTEXITCODE
Pop-Location
if ($rustRc -ne 0) { Write-Host "RUST BUILD FAILED - aborting (refusing to link a stale staticlib)"; exit 1 }

Write-Host "[2/6] link libkimios.so (JNI + ELF loader + Win32 shim)"
$lib = "$repo\user\target\x86_64-linux-android\release\libkimi_gui.a"
$win32dir = $env:KIMIOS_WIN32_DIR
if (-not $win32dir) { $win32dir = "$AD\jni\win32" }
$win32 = Get-ChildItem $win32dir -Filter *.c -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName }
# Remove the previous .so first: otherwise a failed link silently repackages the
# old native library and the APK looks "built" while running stale code.
if (Test-Path "$t\libkimios.so") { Remove-Item "$t\libkimios.so" -Force }
# `-Wl,--no-undefined`: a shared library links happily with undefined symbols and
# then dies at `dlopen` time on the device (`cannot locate symbol ...`), which is
# how a half-edited Win32 shim once shipped an APK that crashed on launch. Make
# the link itself the gate.
& "$ndk\bin\x86_64-linux-android26-clang.cmd" -shared -fPIC -O2 '-Wl,--no-undefined' -o "$t\libkimios.so" `
  "$AD\jni\kimios_jni.c" "$AD\jni\kimi_elf.c" "$AD\jni\kimi_win32.c" @win32 $lib `
  -L "$ndk\sysroot\usr\lib\x86_64-linux-android\26" -landroid -llog -lm 2>&1 | Select-String 'error' | Select-Object -First 8
$linkRc = $LASTEXITCODE
if ($linkRc -ne 0 -or -not (Test-Path "$t\libkimios.so")) { Write-Host "NATIVE LINK FAILED (clang exit $linkRc)"; exit 1 }
# The linked library carries the Rust staticlib's debug info (the APK was 34 MB,
# 33 MB of it this .so). Strip it: JNI entry points live in .dynsym and survive.
$strip = "$ndk\bin\llvm-strip.exe"
if (Test-Path $strip) {
    $before = (Get-Item "$t\libkimios.so").Length
    & $strip --strip-all "$t\libkimios.so" 2>&1 | Out-Null
    $after = (Get-Item "$t\libkimios.so").Length
    Write-Host ("  stripped libkimios.so: {0:N0} -> {1:N0} bytes" -f $before, $after)
}

# Judge the linked object by its magic, not by its existence: a ZIP (50 4b 03
# 04) or a truncated file also "exists" and gets packaged happily, then the
# device dies with 'has bad ELF magic: 504b0304' on the first dlopen.
$magic = New-Object byte[] 4
$fs = [IO.File]::OpenRead("$t\libkimios.so"); [void]$fs.Read($magic, 0, 4); $fs.Close()
if ($magic[0] -ne 0x7f -or $magic[1] -ne 0x45 -or $magic[2] -ne 0x4c -or $magic[3] -ne 0x46) {
    Write-Host ("NOT_AN_ELF: {0}\libkimios.so starts {1:x2} {2:x2} {3:x2} {4:x2}" -f $t, $magic[0], $magic[1], $magic[2], $magic[3])
    exit 1
}
$soLen = (Get-Item "$t\libkimios.so").Length
if ($soLen -lt 5000000) { Write-Host "NOT_AN_ELF: libkimios.so is only $soLen bytes"; exit 1 }

Write-Host "[3/6] javac + d8"
if (Test-Path "$out\classes") { Remove-Item "$out\classes" -Recurse -Force }
if (Test-Path "$out\dex")     { Remove-Item "$out\dex" -Recurse -Force }
New-Item -ItemType Directory -Force -Path "$out\classes","$out\dex" | Out-Null
$jf = Get-ChildItem "$AD\java" -Recurse -Filter *.java | ForEach-Object { $_.FullName }
& "$env:JAVA_HOME\bin\javac.exe" -nowarn -encoding UTF-8 -source 8 -target 8 -bootclasspath $jar -d "$out\classes" @jf 2>&1 | Select-String 'error' | Select-Object -First 8
if ($LASTEXITCODE -ne 0) { Write-Host "JAVA BUILD FAILED"; exit 1 }
$cf = Get-ChildItem "$out\classes" -Recurse -Filter *.class | ForEach-Object { $_.FullName }
& "$BT\d8.bat" --release --lib $jar --output "$out\dex" @cf 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0 -or -not (Test-Path "$out\dex\classes.dex")) { Write-Host "DEX BUILD FAILED"; exit 1 }

Write-Host "[4/6] aapt2"
& "$BT\aapt2.exe" compile --dir "$AD\res" -o "$out\res.zip" 2>&1 | Out-Null
& "$BT\aapt2.exe" link -o "$out\base.apk" -I $jar --manifest "$AD\AndroidManifest.xml" "$out\res.zip" --auto-add-overlay -A "$AD\assets" 2>&1 | Out-Null

Write-Host "[5/6] package (lib/x86_64)"
Copy-Item "$out\base.apk" "$out\unsigned.apk" -Force
& python "$PSScriptRoot\zip_add.py" "$out\unsigned.apk" "$out\dex\classes.dex" "$t\libkimios.so"
if ($LASTEXITCODE -ne 0) { Write-Host "PACKAGE_FAILED (zip_add exit $LASTEXITCODE)"; exit 1 }
$zsz = (Get-Item "$out\unsigned.apk").Length
if ($zsz -lt 1000000) { Write-Host "PACKAGE_FAILED (apk only $zsz bytes, dex/so missing?)"; exit 1 }

Write-Host "[6/6] zipalign + sign"
& "$BT\zipalign.exe" -f 4 "$out\unsigned.apk" "$out\aligned.apk" 2>&1 | Out-Null
if (Test-Path "$t\KimiOS-x86_64.apk") { Remove-Item "$t\KimiOS-x86_64.apk" -Force }
& "$BT\apksigner.bat" sign --ks "$env:USERPROFILE\Downloads\debug.keystore" --ks-pass pass:android --key-pass pass:android --ks-key-alias androiddebugkey --out "$t\KimiOS-x86_64.apk" "$out\aligned.apk" 2>&1 | Select-String 'error|Exception|ERROR' | Select-Object -First 5
$signed = Get-Item "$t\KimiOS-x86_64.apk" -ErrorAction SilentlyContinue
# apksigner can exit 0 without writing anything (for example when the output
# path still holds a stale zero-length file), so judge the artifact by size.
if (-not $signed -or $signed.Length -lt 1000000) {
    Write-Host ("SIGN_FAILED (apksigner exit {0}, output {1} bytes)" -f $LASTEXITCODE, $(if ($signed) { $signed.Length } else { 0 }))
    exit 1
}
Remove-Item $lock -Force -ErrorAction SilentlyContinue
"OK: $t\KimiOS-x86_64.apk ($([math]::Round($signed.Length/1KB,1)) KB)"
} finally {
    # Every exit path (arch gate, rust, link, sign) must drop the lock, or the
    # next build waits fifteen minutes for it to expire.
    Remove-Item $lock -Force -ErrorAction SilentlyContinue
}
