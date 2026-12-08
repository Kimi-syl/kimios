#!/system/bin/sh
# strace -ff: one file per thread/process, so the guest child's dying syscall
# is isolated from the 20+ Dalvik threads.
pkg=com.kimios.libos
rm -f /data/local/tmp/tr.* /data/local/tmp/strace.pid
am force-stop $pkg
sleep 1
(
  i=0
  while [ $i -lt 200 ]; do
    p=$(pidof $pkg)
    if [ -n "$p" ]; then
      strace -f -ff -tt -o /data/local/tmp/tr -p $p &
      echo $! > /data/local/tmp/strace.pid
      exit 0
    fi
    i=$((i+1))
    sleep 0.05
  done
) &
sleep 0.2
am start -n $pkg/.MainActivity --es linux "/bin/busybox" --es arg "true" >/dev/null 2>&1
sleep 8
kill $(cat /data/local/tmp/strace.pid 2>/dev/null) 2>/dev/null
echo "=== files: $(ls /data/local/tmp/tr.* 2>/dev/null | wc -l)"
echo "=== SIGSYS files:"
grep -l "SIGSYS" /data/local/tmp/tr.* 2>/dev/null
echo "=== last 12 lines of each file that mentions busybox or setuid:"
grep -l "setuid\|setgid\|busybox" /data/local/tmp/tr.* 2>/dev/null | while read f; do
  echo "--- $f"
  tail -12 "$f"
done