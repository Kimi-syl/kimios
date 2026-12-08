#!/bin/sh
# Guest-side rows for the Linux compatibility matrix. Run inside the guest as
#   sh /tmp/guest_compat_matrix.sh
# (tools/host/guest_compat_matrix.ps1 pushes it and collects the answer.)
#
# Every row is one line: "PASS <name>", "FAIL <name> <detail>" or
# "ENV <name> <why-expected>" for things Android's app sandbox forbids even
# with a perfect loader. The host side fails the run when any FAIL appears.
#
# Must-pass rows exercise the kimi_elf.c seccomp trap table:
#   vfork/clone emulation (posix_spawn: timeout, xargs, find -exec, tar -z,
#   gzip, time), the legacy path syscalls (mkdir, ln -s, readlink, chmod,
#   rename/mv, unlink/rm), the /disk mount and the synthesized /proc entries.
#
out=/tmp/guest_compat_matrix.txt
: > "$out"
fail=0

row() {
    if [ "$1" = 0 ]; then
        echo "PASS $2 $3" >> "$out"
    else
        echo "FAIL $2 $3" >> "$out"
        fail=1
    fi
}

# Strip the loader's opt-in diagnostics ("TRAP nr=N", "GUEST-SECCOMP ...",
# "EXECFAIL ...", "kimi-elf: ..."), which share the capture pipe and would
# otherwise glue themselves to the first line of a captured command output
# (or inflate a line count) whenever a debug marker file is left behind.
clean() {
    sed -e '/^TRAP nr=/d' -e '/^GUEST-/d' -e '/^EXECFAIL /d' -e '/^kimi-elf: /d' -e '/^safe=/d'
}

# ---- synthesized /proc (device returns EACCES without the loader's shim) ----
u=$(cat /proc/uptime 2>/dev/null)
case "$u" in
    *.*" "*.*) row 0 proc-uptime "$u" ;;
    *) row 1 proc-uptime "got '$u'" ;;
esac
l=$(cat /proc/loadavg 2>/dev/null)
case "$l" in
    */*) row 0 proc-loadavg "$l" ;;
    *) row 1 proc-loadavg "got '$l'" ;;
esac

# ---- posix_spawn / vfork family ----
timeout 5 true >/dev/null 2>&1
row $? timeout-true ""
timeout 5 sh -c 'yes | head -2' > /tmp/cm_m1 2>&1
rc=$?
n=$(clean < /tmp/cm_m1 | wc -l)
[ "$rc" = 0 ] && [ "$n" = 2 ]
row $? timeout-pipe "rc=$rc lines=$n"

n=$(seq 1 3 | xargs -n1 echo item 2>/dev/null | clean | wc -l)
[ "$n" = 3 ]
row $? xargs "lines=$n"

find etc -maxdepth 1 -exec echo F {} \; > /tmp/cm_m2 2>&1
[ $? = 0 ] && clean < /tmp/cm_m2 | grep -q '^F '
row $? find-exec ""

tar -czf /tmp/cm.tgz bin/sh > /tmp/cm_m3 2>&1
row $? tar-cz ""
tar -tzf /tmp/cm.tgz > /tmp/cm_m4 2>&1
[ $? = 0 ] && clean < /tmp/cm_m4 | grep -q '^bin/sh$'
row $? tar-list "$(clean < /tmp/cm_m4 | head -1)"

want=$(wc -c < bin/sh 2>/dev/null)
gzip -c bin/sh > /tmp/cm.gz 2>/dev/null && gunzip -c /tmp/cm.gz > /tmp/cm_m5 2>/dev/null
got=$(wc -c < /tmp/cm_m5 2>/dev/null)
[ "$want" = "$got" ]
row $? gzip-roundtrip "want=$want got=$got"

time sleep 0.05 > /tmp/cm_m6 2>&1
row $? time ""

# ---- path syscalls ----
mkdir -p /tmp/cm/a > /tmp/cm_m7 2>&1
row $? mkdir "$(clean < /tmp/cm_m7 | head -1)"

ln -s /tmp/cm/a /tmp/cm/l > /tmp/cm_m8 2>&1
[ -L /tmp/cm/l ] || row 1 symlink "not a link: $(clean < /tmp/cm_m8 | head -1)"
[ -L /tmp/cm/l ] && {
    tgt=$(readlink /tmp/cm/l)
    # The stored target must stay guest text ("/tmp/cm/a"), never the host
    # location of the sysroot or of the /disk mount.
    [ "$tgt" = "/tmp/cm/a" ]
    row $? symlink-target "$tgt"
}

ls -l /tmp/cm/l > /tmp/cm_m9 2>&1
clean < /tmp/cm_m9 | grep -q -- '-> /tmp/cm/a$'
row $? ls-l-symlink "$(clean < /tmp/cm_m9 | head -1)"

echo hello > /tmp/cm/f && chmod 600 /tmp/cm/f
row $? chmod ""
ls -l /tmp/cm/f > /tmp/cm_m10 2>&1
clean < /tmp/cm_m10 | grep -q '^-rw-------'
row $? chmod-mode "$(clean < /tmp/cm_m10 | head -1)"

cp /tmp/cm/f /tmp/cm/g && cmp /tmp/cm/f /tmp/cm/g >/dev/null 2>&1
row $? cp ""

mv /tmp/cm/g /tmp/cm/h > /tmp/cm_m11 2>&1
[ -f /tmp/cm/h ] && [ ! -e /tmp/cm/g ]
row $? mv "$(clean < /tmp/cm_m11 | head -1)"

rm -rf /tmp/cm > /tmp/cm_m12 2>&1
[ ! -e /tmp/cm ]
row $? rm "$(clean < /tmp/cm_m12 | head -1)"

tgt=$(readlink /bin/sh 2>/dev/null)
[ "$tgt" = "/bin/busybox" ]
row $? readlink-bin "got '$tgt'"
ls -l /bin/sh > /tmp/cm_m13 2>&1
clean < /tmp/cm_m13 | grep -q -- '-> /bin/busybox$'
row $? ls-l-bin "$(clean < /tmp/cm_m13 | head -1)"

# ---- /disk mount (Lead's 848f63a) ----
ls /disk/pet > /tmp/cm_m14 2>&1
[ $? = 0 ] && clean < /tmp/cm_m14 | grep -q 'active.txt'
row $? disk-ls "$(clean < /tmp/cm_m14 | head -1)"
sz=$(stat -c %s /disk/pet/active.txt 2>/dev/null)
[ -n "$sz" ] && [ "$sz" -gt 0 ]
row $? disk-stat "size=$sz"
a=$(cat /disk/pet/active.txt 2>/dev/null)
[ -n "$a" ]
row $? disk-cat "$a"

# ---- rows Android's sandbox makes impossible: report, never fail ----
echo x > /tmp/cm_h1 2>/dev/null
ln /tmp/cm_h1 /tmp/cm_h2 2>/tmp/cm_e2
if [ $? = 0 ]; then echo "ENV hardlink allowed" >> "$out"; else echo "ENV hardlink $(clean < /tmp/cm_e2 | head -1)" >> "$out"; fi
rm -f /tmp/cm_h1 /tmp/cm_h2
touch /tmp/cm_o 2>/dev/null; chown 0 /tmp/cm_o 2>/tmp/cm_e3
if [ $? = 0 ]; then echo "ENV chown allowed" >> "$out"; else echo "ENV chown $(clean < /tmp/cm_e3 | head -1)" >> "$out"; fi
rm -f /tmp/cm_o
ps > /tmp/cm_e4 2>&1
n=$(clean < /tmp/cm_e4 | wc -l)
if [ "$n" -gt 1 ]; then echo "ENV ps $n lines" >> "$out"; else echo "ENV ps header-only ($n line)" >> "$out"; fi

rm -f /tmp/cm_m* /tmp/cm_e* /tmp/cm.tgz /tmp/cm.gz
echo "DONE fail=$fail" >> "$out"
exit $fail