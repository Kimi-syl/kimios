#!/bin/sh
# Stage a local HTML file into KimiOS and screenshot what the browser made of it.
#
#   sh tools/android/web_check.sh <local-file> [guest-name] [out.png]
#
# The page is copied to /disk/site/<guest-name> (default: basename of the input),
# web_last.txt is pointed at file:///disk/site/<guest-name>, the Browser app is
# started, the GO button is tapped at its physical position for the 1080x1920
# framebuffer, and a screenshot is pulled to <out.png>.
#
# Requires: adb (Android SDK platform-tools), a booted emulator, and the
# com.kimios.libos package installed.

set -e

ADB="${ADB:-adb}"
DEV="${DEV:-emulator-5554}"
PKG=com.kimios.libos
SRC=$1
NAME=${2:-$(basename "$SRC")}
OUT=${3:-C:/Users/Siu/AppData/Local/Temp/web_check.png}

if [ -z "$SRC" ]; then
    echo "usage: sh tools/android/web_check.sh <local-file> [guest-name] [out.png]"
    exit 2
fi
if [ ! -f "$SRC" ]; then
    echo "web_check: no such file: $SRC"
    exit 2
fi

# 1. get the bytes onto the device, then into the app's private disk
"$ADB" -s "$DEV" push "$SRC" /data/local/tmp/web_check.htm >/dev/null
"$ADB" -s "$DEV" shell "run-as $PKG mkdir -p files/disk/site"
"$ADB" -s "$DEV" shell "run-as $PKG cp /data/local/tmp/web_check.htm files/disk/site/$NAME"

# 2. point the address bar at it and start the browser
"$ADB" -s "$DEV" shell "run-as $PKG sh -c 'printf file:///disk/site/$NAME > files/disk/web_last.txt'"
"$ADB" -s "$DEV" shell am force-stop $PKG
"$ADB" -s "$DEV" shell am start -n $PKG/.MainActivity --es openapp 10 >/dev/null
sleep 3

# 3. GO lives in the address bar; physical coords for a 1080x1920 screen
"$ADB" -s "$DEV" shell input tap 933 272
sleep 8

# 4. screenshot (binary safe: no CRLF translation)
"$ADB" -s "$DEV" exec-out screencap -p > "$OUT"

# 5. a few numbers worth keeping in the log
echo "web_check: $SRC -> /disk/site/$NAME -> $OUT"
echo -n "web_last.txt: "
"$ADB" -s "$DEV" shell "run-as $PKG cat files/disk/web_last.txt" || true
echo -n "page bytes  : "
"$ADB" -s "$DEV" shell "run-as $PKG sh -c 'wc -c < files/disk/tmp/web_page.bin'" || true