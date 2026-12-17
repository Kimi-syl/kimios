$adb = "C:\Users\Siu\AppData\Local\Android\Sdk\platform-tools\adb.exe"
$pkg = "com.kimios.libos"
$disk = "/data/user/0/$pkg/files/disk"
$bb = "$disk/apps/busybox.exe"
$fruit = "banana`napple`ncherry`napple`n"
$local = Join-Path $env:TEMP "fruit.txt"
Set-Content -Path $local -Value $fruit -NoNewline -Encoding ascii

& $adb -s emulator-5554 push $local /data/local/tmp/fruit.txt 2>$null | Out-Null
& $adb -s emulator-5554 shell "run-as $pkg cp /data/local/tmp/fruit.txt files/disk/fruit.txt" | Out-Null

function Run-Applet([string]$wargs, [string]$out) {
    $dest = "$disk/tmp/$out"
    & $adb -s emulator-5554 shell am force-stop $pkg | Out-Null
    & $adb -s emulator-5554 logcat -c | Out-Null
    $cmd = "am start -n $pkg/.MainActivity --es w32 '$bb' --es wargs '$wargs' --es dest '$dest'"
    & $adb -s emulator-5554 shell $cmd | Out-Null
    Start-Sleep -Seconds 6
    $lines = & $adb -s emulator-5554 logcat -d -s KimiOS-guest:V 2>&1 | Select-String "exit=" | Select-Object -Last 1
    Write-Output ("--- busybox " + $wargs + "   [" + ($lines -replace '.*exit=', 'exit=') + "]")
    & $adb -s emulator-5554 shell "run-as $pkg cat $dest" 2>&1
}

Run-Applet "md5sum Z:/data/user/0/$pkg/files/disk/fruit.txt" "bb_md5.txt"
Run-Applet "wc -l Z:/data/user/0/$pkg/files/disk/fruit.txt" "bb_wc.txt"
Run-Applet "sort Z:/data/user/0/$pkg/files/disk/fruit.txt" "bb_sort.txt"
Run-Applet "cat Z:/data/user/0/$pkg/files/disk/fruit.txt" "bb_cat.txt"
Run-Applet "ls -l Z:/data/user/0/$pkg/files/disk" "bb_ls.txt"
Run-Applet "printf X:%s Y" "bb_printf.txt"
Run-Applet "wc -c" "bb_pipe.txt"