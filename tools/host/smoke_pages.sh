#!/bin/bash
# Render the form fixture pages through the forms harness as a smoke test.
set -u
export HOME=${HOME:-/home/kimi}
P=/mnt/c/Users/Siu/Documents/kimios/tools/host/pages
H=$HOME/harness-out/forms_shot5
for p in fields.html forms.html dropdown.html dropdown2.html select.html gridspan.html; do
    if [ -f "$P/$p" ]; then
        if qemu-aarch64-static "$H" "$P/$p" /tmp/o.ppm 0 >/dev/null 2>&1; then
            echo "$p ok"
        else
            echo "$p FAILED"
        fi
    fi
done