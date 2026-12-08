param(
    [string]$Wargs = "uname -a",
    [string]$Out = "bb_out.txt"
)
$adb = "C:\Users\Siu\AppData\Local\Android\Sdk\platform-tools\adb.exe"
$pkg = "com.kimios.libos"
$disk = "/data/user/0/$pkg/files/disk"
$dest = "$disk/tmp/$Out"

& $adb -s emulator-5554 shell am force-stop $pkg | Out-Null
& $adb -s emulator-5554 logcat -c | Out-Null
$cmd = "am start -n $pkg/.MainActivity --es w32 '$disk/apps/busybox.exe' --es wargs '$Wargs' --es dest '$dest'"
& $adb -s emulator-5554 shell $cmd | Select-Object -Last 2
Start-Sleep -Seconds 10
Write-Output "== capture ($Wargs)"
& $adb -s emulator-5554 shell "run-as $pkg cat $dest" 2>&1
Write-Output "== logcat"
& $adb -s emulator-5554 logcat -d -s KimiOS-guest:V 2>&1 | Select-Object -Last 6