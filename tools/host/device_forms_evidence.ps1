# Device evidence for the forms round: radio group (Free -> Pro) and the
# address-bar focus bug, on the installed APK of com.kimios.libos.
#
# Prints the pixel counts of FIELD_MARK (20,59,143) per radio box and saves
# screenshots under %TEMP%.  Run only after the Lead has installed a green
# build; it force-stops the app.
$ErrorActionPreference = 'Stop'
$adb = "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe"
$d = 'emulator-5554'
$tmp = $env:TEMP
$repo = 'C:\Users\Siu\Documents\kimios'
$site = 'files/disk/site'

function Sh($name) {
    $p = Join-Path $tmp $name
    Start-Process -FilePath $adb -ArgumentList @('-s', $d, 'exec-out', 'screencap', '-p') `
        -RedirectStandardOutput $p -Wait -NoNewWindow
    return $p
}
function Tap($x, $y) { & $adb -s $d shell input tap $x $y | Out-Null; Start-Sleep -Milliseconds 700 }
# Mark pixels of the three radio boxes in the fixture's radio row.
function Crops($png, $tag) {
    $py = @"
from PIL import Image
im = Image.open(r'$png').convert('RGB')
im.crop((0, 240, 1080, 320)).save(r'$tmp\crop_${tag}_url.png')
im.crop((40, 560, 1040, 700)).save(r'$tmp\crop_${tag}_field.png')
"@
    Set-Content -Path (Join-Path $tmp 'crops.py') -Value $py -Encoding ascii
    & python (Join-Path $tmp 'crops.py')
}
function RadioMarks($png) {
    $py = @"
from PIL import Image
im = Image.open(r'$png').convert('RGB')
mark = (20, 59, 143)
boxes = {'free': (96, 135), 'pro': (197, 236), 'max': (286, 326)}
row = range(1092, 1146)
out = []
for name, (x0, x1) in boxes.items():
    n = sum(1 for y in row for x in range(x0, x1) if im.getpixel((x, y)) == mark)
    out.append('%s=%d' % (name, n))
print(' '.join(out))
"@
    Set-Content -Path (Join-Path $tmp 'radio_count.py') -Value $py -Encoding ascii
    & python (Join-Path $tmp 'radio_count.py')
}

# --- fresh fixture ---
& $adb -s $d push "$repo\tools\host\pages\forms_basic.html" /data/local/tmp/forms_basic.html | Out-Null
& $adb -s $d push "$repo\tools\host\pages\links.html" /data/local/tmp/links.html | Out-Null
& $adb -s $d shell "run-as com.kimios.libos cp /data/local/tmp/forms_basic.html $site/forms_basic.html; run-as com.kimios.libos cp /data/local/tmp/links.html $site/links.html; run-as com.kimios.libos sh -c 'printf file:///disk/site/forms_basic.html > files/disk/web_last.txt'" | Out-Null
& $adb -s $d shell am force-stop com.kimios.libos
& $adb -s $d shell am start -n com.kimios.libos/.MainActivity --es openapp 10 | Out-Null
Start-Sleep -Seconds 7
& $adb -s $d shell input tap 933 272 | Out-Null   # GO
Start-Sleep -Seconds 4

Sh 'dev_ev_0_loaded.png' | Out-Null
Crops (Join-Path $tmp 'dev_ev_0_loaded.png') 'ev0'
"loaded   " + (RadioMarks (Join-Path $tmp 'dev_ev_0_loaded.png'))

Tap 115 1113                                     # Free (already checked)
Sh 'dev_ev_1_free.png' | Out-Null
"tap-free " + (RadioMarks (Join-Path $tmp 'dev_ev_1_free.png'))

Tap 216 1113                                     # Pro
Sh 'dev_ev_2_pro.png' | Out-Null
"tap-pro  " + (RadioMarks (Join-Path $tmp 'dev_ev_2_pro.png'))

# --- address bar: page field focused, then pill, then a key ---
Tap 259 641                                      # search field -> OSK opens
Start-Sleep -Seconds 2
Sh 'dev_ev_3_search.png' | Out-Null
Tap 208 1526                                     # OSK 'z' into the page field
Start-Sleep -Milliseconds 900
Sh 'dev_ev_4_pagetyped.png' | Out-Null
Crops (Join-Path $tmp 'dev_ev_4_pagetyped.png') 'ev4'
Tap 400 268                                      # address pill
Start-Sleep -Milliseconds 900
Tap 208 1526                                     # OSK 'z' -> must edit the URL now
Start-Sleep -Milliseconds 1200
Sh 'dev_ev_5_addrtyped.png' | Out-Null
Crops (Join-Path $tmp 'dev_ev_5_addrtyped.png') 'ev5'
"shots: dev_ev_0_loaded.png .. dev_ev_5_addrtyped.png in $tmp"