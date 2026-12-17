$ErrorActionPreference = "Continue"
$adb = "C:\Users\Siu\AppData\Local\Android\Sdk\platform-tools\adb.exe"
$apk = "C:\Users\Siu\AppData\Local\Temp\x86test\KimiOS-x86_64.apk"
$pkg = "com.kimios.libos"
$disk = "/data/user/0/$pkg/files/disk"

Write-Output "== install"
& $adb -s emulator-5554 install -r $apk 2>&1 | Select-Object -Last 3

Write-Output "== stage busybox"
& $adb -s emulator-5554 push "C:\Users\Siu\AppData\Local\Temp\busybox64.exe" /data/local/tmp/busybox.exe 2>&1 | Select-Object -Last 1
& $adb -s emulator-5554 shell "run-as $pkg mkdir -p files/disk/apps files/disk/tmp" 2>&1
& $adb -s emulator-5554 shell "run-as $pkg cp /data/local/tmp/busybox.exe files/disk/apps/busybox.exe" 2>&1
& $adb -s emulator-5554 shell "run-as $pkg chmod 755 files/disk/apps/busybox.exe" 2>&1

Write-Output "== run uname -a"
& $adb -s emulator-5554 shell am force-stop $pkg 2>&1
& $adb -s emulator-5554 logcat -c 2>&1
& $adb -s emulator-5554 shell am start -n "$pkg/.MainActivity" --es w32 "$disk/apps/busybox.exe" --es wargs "uname -a" --es dest "$disk/tmp/bb_uname.txt" 2>&1 | Select-Object -Last 2
Start-Sleep -Seconds 12
Write-Output "== capture"
& $adb -s emulator-5554 shell "run-as $pkg cat files/disk/tmp/bb_uname.txt" 2>&1
Write-Output "== logcat"
& $adb -s emulator-5554 logcat -d -s KimiOS-guest:V 2>&1 | Select-Object -Last 12