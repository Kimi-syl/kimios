#!/bin/bash
# Smoke-render real pages plus form fixtures through the generic page renderer.
export HOME=/home/kimi
H=/mnt/c/Users/Siu/Documents/kimios/tools/host
pass=0
fail=0
for p in bbc_news.htm cnn_lite.htm debian.htm arch_wiki.htm daringfireball.htm \
         forms.html dropdown.html fields.html forms_basic.html; do
  [ -f "$H/pages/$p" ] || continue
  if qemu-aarch64-static "$HOME/harness-out/page_render" "$H/pages/$p" /tmp/o.ppm >/dev/null 2>&1; then
    echo "$p ok"
    pass=$((pass+1))
  else
    echo "$p FAILED"
    fail=$((fail+1))
  fi
done
echo "smoke pass=$pass fail=$fail"