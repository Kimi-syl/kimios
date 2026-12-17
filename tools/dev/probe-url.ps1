param([string]$Url, [int]$Wait = 12, [string]$Out = "C:\Users\Siu\AppData\Local\Temp\probe.png", [int]$App = 10)
$adb = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe"
$pkg = "com.kimios.libos"
& $adb shell "run-as $pkg sh -c 'printf %s $Url > files/disk/web_boot.txt'"
& $adb shell am force-stop $pkg | Out-Null
& $adb logcat -c
& $adb shell am start -n "$pkg/.MainActivity" --es openapp $App | Out-Null
Start-Sleep -Seconds $Wait
Start-Process -FilePath $adb -ArgumentList @('exec-out','screencap','-p') -RedirectStandardOutput $Out -Wait
& $adb logcat -d -s KimiOS:* | Select-String -Pattern 'fetch|panic|trap|render|FATAL' | Select-Object -Last 8 | ForEach-Object { $_.Line }
Write-Output "SHOT=$Out"