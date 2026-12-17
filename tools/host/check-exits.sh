#!/bin/bash
export HOME=/home/kimi
H=/mnt/c/Users/Siu/Documents/kimios/tools/host
run() { local name=$1; shift; qemu-aarch64-static "$HOME/harness-out/$name" "$@" >/tmp/out.$name 2>&1; echo "$name exit=$?"; }
run oauth_checks
run ui_scroll
run image "$H/kimiroot" img1.png img2.jpg img3.png img4.gif nope.png
run render "$H/pages/page_test.html" /tmp/x.ppm "$H/kimiroot"
tail -3 /tmp/out.render