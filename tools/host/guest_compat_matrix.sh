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
#   rename/mv, unlink/rm), the /disk mount and the synthesized /proc entries,
#   and real software: python3 -c json/imports, python3 -m http.server +
#   wget loopback, tar roundtrip + sha256sum, git --version and
#   init/add/commit/clone, make + cc (rows are ENV when not installed).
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

# ---- real software: interpreter, network, git, make (round 3) ----
# Packages come from the host: the guest itself has no network (apk update
# fails with "temporary error", wget to 10.0.2.2 times out). A row whose tool
# is not installed is ENV, so this block stays green on a bare image.
have() { [ -x "$1" ]; }

if have /usr/bin/python3; then
    timeout 120 /usr/bin/python3 -c 'import json,os,sys; print(json.dumps({"a":[1,2,3]})); print("cwd="+os.getcwd()); print(sys.version.split()[0])' > /tmp/cm_py1 2>&1
    rc=$?
    clean < /tmp/cm_py1 | grep -q '\[1, 2, 3\]'
    row $? python3-json "rc=$rc $(clean < /tmp/cm_py1 | sed -n 3p)"
    timeout 120 /usr/bin/python3 -c 'import re,os,mmap,stat; print("imports-ok")' > /tmp/cm_py2 2>&1
    clean < /tmp/cm_py2 | grep -q 'imports-ok'
    row $? python3-imports "$(clean < /tmp/cm_py2 | head -1)"
else
    echo "ENV python3 not installed" >> "$out"
fi

wget_bin=$(command -v wget 2>/dev/null)
if have /usr/bin/python3 && [ -n "$wget_bin" ]; then
    rm -rf /tmp/www; mkdir -p /tmp/www
    printf 'hello-http-server\n' > /tmp/www/index.html
    (cd /tmp/www && timeout 25 /usr/bin/python3 -m http.server 8124 > /tmp/cm_http.log 2>&1 &)
    sleep 3
    timeout 20 "$wget_bin" -q -O- http://127.0.0.1:8124/ > /tmp/cm_wget 2>&1
    rc=$?
    grep -q hello-http-server /tmp/cm_wget
    row $? python3-httpd "rc=$rc $(clean < /tmp/cm_http.log | grep 'GET /' | tail -1)"
    rm -rf /tmp/www
else
    echo "ENV python3-httpd no python3 or wget" >> "$out"
fi

# tar + sha256sum: busybox-only, and they exercise mkdir/rename/stat/read.
rm -rf /tmp/cm_t /tmp/cm_t2; mkdir -p /tmp/cm_t/d
echo payload > /tmp/cm_t/d/f.txt
(cd /tmp/cm_t && tar czf t.tgz d) > /tmp/cm_t1 2>&1
mkdir -p /tmp/cm_t2
tar xzf /tmp/cm_t/t.tgz -C /tmp/cm_t2 > /tmp/cm_t2.log 2>&1
[ -f /tmp/cm_t2/d/f.txt ] && cmp -s /tmp/cm_t/d/f.txt /tmp/cm_t2/d/f.txt
row $? tar-roundtrip "$(clean < /tmp/cm_t2.log | head -1)"
h=$(sha256sum /tmp/cm_t/t.tgz 2>/dev/null | cut -d' ' -f1)
[ "${#h}" = 64 ]
row $? sha256sum "$(echo "$h" | cut -c1-16)"

# utime: the loader maps utime/utimes/utimensat through its magic-path page.
# An untrapped time call resolved the guest path in the host namespace and
# answered ENOENT, which is what made `git clone` fail after a successful copy.
if have /usr/bin/python3; then
    rm -rf /tmp/cm_ut; mkdir -p /tmp/cm_ut; echo t > /tmp/cm_ut/f
    timeout 30 /usr/bin/python3 -c 'import os; os.utime("/tmp/cm_ut/f", (1000000000, 1000000100)); print(int(os.stat("/tmp/cm_ut/f").st_mtime))' > /tmp/cm_ut1 2>&1
    rc=$?
    grep -q 1000000100 /tmp/cm_ut1
    row $? utime "rc=$rc $(clean < /tmp/cm_ut1 | head -1)"
else
    echo "ENV utime no python3" >> "$out"
fi

if have /usr/bin/git; then
    timeout 60 /usr/bin/git --version > /tmp/cm_g0 2>&1
    rc=$?
    clean < /tmp/cm_g0 | grep -q 'git version'
    row $? git-version "rc=$rc $(clean < /tmp/cm_g0 | head -1)"
    rm -rf /tmp/cm_gw /tmp/cm_gc; mkdir -p /tmp/cm_gw
    (cd /tmp/cm_gw && timeout 120 git init -q . && echo one > a.txt \
        && timeout 60 git add a.txt \
        && timeout 60 git -c user.email=a@b -c user.name=t commit -qm one \
        && timeout 120 git clone /tmp/cm_gw /tmp/cm_gc) > /tmp/cm_g1 2>&1
    rc=$?
    [ -d /tmp/cm_gc/.git ] && (cd /tmp/cm_gc && git log --oneline 2>/dev/null | grep -q one)
    row $? git-clone "rc=$rc $(clean < /tmp/cm_g1 | tail -1)"
else
    echo "ENV git not installed" >> "$out"
fi

if have /usr/bin/make && have /usr/bin/cc; then
    rm -rf /tmp/cm_mw; mkdir -p /tmp/cm_mw
    printf 'h: h.c\n\tcc -o h h.c\n' > /tmp/cm_mw/Makefile
    printf '#include <stdio.h>\nint main(void){puts("hello-from-cc");return 0;}\n' > /tmp/cm_mw/h.c
    (cd /tmp/cm_mw && timeout 180 make) > /tmp/cm_mk 2>&1
    rc=$?
    (cd /tmp/cm_mw && ./h) > /tmp/cm_mk2 2>&1
    grep -q hello-from-cc /tmp/cm_mk2
    row $? make-cc "rc=$rc $(clean < /tmp/cm_mk | tail -1)"
else
    echo "ENV make-cc no make or cc" >> "$out"
fi

# ---- real applications (host-qualified, then device-verified) ----
# Known environmental (never loader bugs, kept out of the FAIL count):
#   * hardlink/chown -> SELinux refuses them for an app sandbox
#   * ps             -> /proc is filtered by the sandbox (header only)
#   * ssh -V         -> getpwuid(getuid()) before printing; the app uid has no
#                       /etc/passwd entry and the uid differs per install
#   * TLS/certs      -> needs a CA bundle at /etc/ssl/certs plus /etc/resolv.conf
#                       in the image, not a syscall
envrow() { echo "ENV $1 $2" >> "$out"; }

head -c 32 /dev/urandom > /tmp/cm_ur 2>/dev/null
sz=$(wc -c < /tmp/cm_ur 2>/dev/null)
[ "$sz" = 32 ]
row $? dev-urandom "bytes=$sz"

if have /usr/bin/python3; then
    rm -rf /tmp/cm_ap; mkdir -p /tmp/cm_ap
    cat > /tmp/cm_ap/imp.py <<'PYEOF'
import os, sys, json, re, urllib.request, ssl
print("imports-ok", json.dumps({"a": [1, 2, 3]}), re.sub(r"\d+", "N", "x12y"))
print("ssl", ssl.OPENSSL_VERSION.split()[0], "urandom", len(os.urandom(8)))
PYEOF
    timeout 120 /usr/bin/python3 /tmp/cm_ap/imp.py > /tmp/cm_ap/imp.out 2>&1
    rc=$?
    grep -q imports-ok /tmp/cm_ap/imp.out && [ "$rc" = 0 ]
    row $? python3-imports "rc=$rc $(clean < /tmp/cm_ap/imp.out | head -1)"
    echo '{"b":2,"a":[1,2,3]}' > /tmp/cm_ap/j.json
    timeout 60 /usr/bin/python3 -m json.tool /tmp/cm_ap/j.json > /tmp/cm_ap/j.out 2>&1
    rc=$?
    grep -q '"a": \[' /tmp/cm_ap/j.out && [ "$rc" = 0 ]
    row $? python3-jsontool "rc=$rc"
else
    echo "ENV python3-imports no python3" >> "$out"
    echo "ENV python3-jsontool no python3" >> "$out"
fi

if have /usr/bin/openssl; then
    timeout 60 /usr/bin/openssl version > /tmp/cm_ap/ov.out 2>&1
    rc=$?
    grep -q '^OpenSSL' /tmp/cm_ap/ov.out && [ "$rc" = 0 ]
    row $? openssl-version "rc=$rc $(clean < /tmp/cm_ap/ov.out | head -1)"
    printf abc > /tmp/cm_ap/d.txt
    timeout 60 /usr/bin/openssl dgst -sha256 /tmp/cm_ap/d.txt > /tmp/cm_ap/od.out 2>&1
    rc=$?
    grep -q ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad /tmp/cm_ap/od.out
    row $? openssl-dgst "rc=$rc"
else
    echo "ENV openssl-version no openssl" >> "$out"
    echo "ENV openssl-dgst no openssl" >> "$out"
fi

if have /usr/bin/curl; then
    timeout 90 /usr/bin/curl -sS -o /tmp/cm_ap/ex.html -w '%{http_code}' https://example.com > /tmp/cm_ap/cu.out 2>/tmp/cm_ap/cu.err
    rc=$?; code=$(cat /tmp/cm_ap/cu.out 2>/dev/null)
    [ "$rc" = 0 ] && [ "$code" = 200 ] && grep -qi 'Example Domain' /tmp/cm_ap/ex.html
    if [ $? = 0 ]; then
        row 0 curl-https "code=$code"
    elif [ ! -f /etc/ssl/certs/ca-certificates.crt ] && [ ! -d /etc/ssl/certs ] && [ "$(ls /etc/ssl/certs 2>/dev/null | wc -l)" -lt 2 ]; then
        envrow curl-https "no CA bundle in the image ($(clean < /tmp/cm_ap/cu.err | head -1))"
    elif [ ! -f /etc/resolv.conf ]; then
        envrow curl-https "no /etc/resolv.conf in the image ($(clean < /tmp/cm_ap/cu.err | head -1))"
    else
        row 1 curl-https "rc=$rc code=$code $(clean < /tmp/cm_ap/cu.err | head -1)"
    fi
else
    echo "ENV curl-https no curl" >> "$out"
fi

# Composite: guest python http.server in the background + guest curl of it.
# One PASS only if listen/accept/poll/select AND the HTTP response all work.
if have /usr/bin/python3 && have /usr/bin/curl; then
    pkill -f 'http.server' 2>/dev/null
    sleep 1
    port=$((8100 + ($$ % 300)))
    ( cd /tmp/cm_ap && /usr/bin/python3 -m http.server $port > /tmp/cm_ap/srv.log 2>&1 & echo $! > /tmp/cm_ap/srv.pid )
    i=0
    rc=7
    while [ $i -lt 20 ]; do
        sleep 1
        /usr/bin/curl -s -o /tmp/cm_ap/cl.out http://127.0.0.1:$port/j.json 2>/tmp/cm_ap/cl.err
        rc=$?
        [ "$rc" = 0 ] && break
        i=$((i+1))
    done
    kill -9 "$(cat /tmp/cm_ap/srv.pid 2>/dev/null)" 2>/dev/null
    grep -q '"a":' /tmp/cm_ap/cl.out && [ "$rc" = 0 ]
    row $? http-curl-loopback "rc=$rc port=$port $(clean < /tmp/cm_ap/cl.err | tail -1)"
    grep -q 'GET /j.json' /tmp/cm_ap/srv.log
    row $? http-curl-served "$(clean < /tmp/cm_ap/srv.log | tail -1)"
else
    echo "ENV http-curl-loopback no python3/curl" >> "$out"
    echo "ENV http-curl-served no python3/curl" >> "$out"
fi

if have /usr/bin/git; then
    rm -rf /tmp/cm_ap/bare.git /tmp/cm_ap/w /tmp/cm_ap/wc
    git init -q --bare /tmp/cm_ap/bare.git > /tmp/cm_ap/g.log 2>&1
    mkdir -p /tmp/cm_ap/w && cd /tmp/cm_ap/w
    git init -q >> /tmp/cm_ap/g.log 2>&1
    echo one > a.txt
    git add a.txt >> /tmp/cm_ap/g.log 2>&1
    git -c user.email=a@b -c user.name=t commit -qm first >> /tmp/cm_ap/g.log 2>&1
    git remote add origin /tmp/cm_ap/bare.git >> /tmp/cm_ap/g.log 2>&1
    git push -q origin HEAD >> /tmp/cm_ap/g.log 2>&1
    rt=$?
    cd /tmp
    timeout 120 git clone -q /tmp/cm_ap/bare.git /tmp/cm_ap/wc >> /tmp/cm_ap/g.log 2>&1
    rc=$?
    [ "$rc" = 0 ] && [ -f /tmp/cm_ap/wc/a.txt ]
    row $? git-bare-clone "push=$rt clone=$rc $(clean < /tmp/cm_ap/g.log | tail -1)"
else
    echo "ENV git-bare-clone no git" >> "$out"
fi

if have /usr/bin/make && have /usr/bin/cc; then
    rm -rf /tmp/cm_ap/mk; mkdir -p /tmp/cm_ap/mk; cd /tmp/cm_ap/mk
    printf '#include <stdio.h>\n#include "util.h"\nint main(void) { printf("%%d\\n", add(20, 22)); return 0; }\n' > main.c
    printf '#include "util.h"\nint add(int a, int b) { return a + b; }\n' > util.c
    printf 'int add(int a, int b);\n' > util.h
    printf 'all: app\napp: main.o util.o\n\t$(CC) -o app main.o util.o\nmain.o: main.c util.h\n\t$(CC) -c main.c\nutil.o: util.c util.h\n\t$(CC) -c util.c\n' > Makefile
    timeout 180 make -f Makefile > /tmp/cm_ap/mk.log 2>&1
    rc=$?
    res=$(./app 2>&1)
    cd /tmp
    [ "$rc" = 0 ] && [ "$res" = 42 ]
    row $? make-two-file "rc=$rc out=$res"
    CC1=$(cc -print-prog-name=cc1 2>/dev/null)
    { i=0; echo 'int f200(void){'; while [ $i -lt 200 ]; do echo "  int v$i = $i + 1;"; i=$((i+1)); done; echo '  return v199;'; echo '}'; } > /tmp/cm_ap/big200.c
    if [ -n "$CC1" ] && [ -x "$CC1" ]; then
        timeout 120 "$CC1" -quiet /tmp/cm_ap/big200.c -o /tmp/cm_ap/big200.s > /tmp/cm_ap/cc1.log 2>&1
        rc=$?
        sz=$(wc -c < /tmp/cm_ap/big200.s 2>/dev/null)
        [ "$rc" = 0 ] && [ "${sz:-0}" -gt 1000 ]
        row $? cc1-200-lines "rc=$rc asm-bytes=$sz"
    else
        echo "ENV cc1-200-lines no cc1" >> "$out"
    fi
else
    echo "ENV make-two-file no make/cc" >> "$out"
    echo "ENV cc1-200-lines no make/cc" >> "$out"
fi

if have /usr/bin/git; then
    rm -rf /tmp/cm_ap/https
    timeout 240 git clone -q --depth 1 https://github.com/octocat/Hello-World.git /tmp/cm_ap/https > /tmp/cm_ap/gh.log 2>&1
    rc=$?
    [ "$rc" = 0 ] && [ -f /tmp/cm_ap/https/README ]
    row $? git-https-clone "rc=$rc $(clean < /tmp/cm_ap/gh.log | tail -1)"
else
    echo "ENV git-https-clone no git" >> "$out"
fi

# ---- package installation: offline apk from a local repo -------------------
# The host driver stages /disk/alpine/repo/x86_64/{APKINDEX.tar.gz,*.apk}
# (real Alpine v3.20 packages, no network involved).  A FAIL here means the
# loader refuses something apk needs: database locking (flock), unpack
# (rename/utimensat/chmod/symlink), or the index tar stream.
if have /sbin/apk; then
    if [ -f /disk/alpine/repo/x86_64/APKINDEX.tar.gz ]; then
        /sbin/apk --no-network --repositories-file /dev/null --allow-untrusted \
            del --no-scripts patch >/dev/null 2>&1
        rm -f /usr/bin/patch 2>/dev/null
        timeout 180 /sbin/apk --no-network --repositories-file /dev/null \
            --allow-untrusted add --no-scripts --arch x86_64 \
            --repository /disk/alpine/repo patch > /tmp/cm_ap/apk.log 2>&1
        rc=$?
        pv=$(/usr/bin/patch --version 2>/dev/null | head -1)
        dbrow=$(grep -c '^P:patch' /lib/apk/db/installed 2>/dev/null)
        [ -n "$pv" ] && [ "${dbrow:-0}" -ge 1 ]
        row $? apk-offline "rc=$rc db=$dbrow bin='$pv'"
    else
        envrow apk-offline "no local repo staged at /disk/alpine/repo"
    fi
else
    echo "ENV apk-offline no /sbin/apk" >> "$out"
fi

# ---- package installation: pip from local wheels ---------------------------
# Exercises ensurepip (zip import of a wheel), the PEP 668 gate, wheel
# unpacking (zipfile + rename), record bookkeeping and the installed import.
if have /usr/bin/python3; then
    if [ -f /disk/alpine/pkgs/six-1.17.0-py2.py3-none-any.whl ]; then
        rm -rf /tmp/cm_ap/pw; mkdir -p /tmp/cm_ap/pw
        if ! /usr/bin/python3 -c 'import pip' >/dev/null 2>&1; then
            whl=$(ls /usr/lib/python3.*/ensurepip/_bundled/pip-*.whl 2>/dev/null | head -1)
            if [ -n "$whl" ]; then
                wn=$(basename "$whl")
                cp "$whl" /tmp/cm_ap/pw/
                timeout 180 /usr/bin/python3 -W ignore -c \
                    "import runpy,sys; sys.path=['/tmp/cm_ap/pw/$wn']+sys.path; sys.argv[1:]=['install','--no-cache-dir','--no-index','--find-links','/tmp/cm_ap/pw','--break-system-packages','pip']; runpy.run_module('pip', run_name='__main__', alter_sys=True)" \
                    > /tmp/cm_ap/pw/boot.log 2>&1
            fi
        fi
        rm -rf /usr/lib/python3.*/site-packages/six.py \
               /usr/lib/python3.*/site-packages/six-*.dist-info 2>/dev/null
        timeout 180 /usr/bin/python3 -m pip install --no-index --find-links /disk/alpine/pkgs \
            --no-cache-dir --break-system-packages six > /tmp/cm_ap/pw/pip.log 2>&1
        rc=$?
        res=$(/usr/bin/python3 -c 'import six; print("six", six.__version__)' 2>&1)
        case "$res" in
            "six 1.17"*) row 0 pip-wheel "rc=$rc $res" ;;
            *) row 1 pip-wheel "rc=$rc $(clean < /tmp/cm_ap/pw/pip.log | tail -1 | cut -c1-60) got='$res'" ;;
        esac
    else
        envrow pip-wheel "no wheels staged at /disk/alpine/pkgs"
    fi
else
    echo "ENV pip-wheel no python3" >> "$out"
fi

# ---- text tools (busybox applets; patch needs its own package) ----
rm -rf /tmp/cm_ap/txt; mkdir -p /tmp/cm_ap/txt; cd /tmp/cm_ap/txt
printf 'alpha 1\nbeta 2\ngamma 3\n' > t.txt
timeout 30 grep -r beta . > /tmp/cm_ap/gr.out 2>&1; rc=$?
grep -q beta /tmp/cm_ap/gr.out && [ "$rc" = 0 ]
row $? grep-r "rc=$rc"
timeout 30 sed 's/beta/BETA/' t.txt > /tmp/cm_ap/sd.out 2>&1; rc=$?
grep -q BETA /tmp/cm_ap/sd.out && [ "$rc" = 0 ]
row $? sed "rc=$rc"
timeout 30 awk '{ s += $2 } END { print s }' t.txt > /tmp/cm_ap/aw.out 2>&1; rc=$?
grep -q '^6$' /tmp/cm_ap/aw.out && [ "$rc" = 0 ]
row $? awk "rc=$rc out=$(cat /tmp/cm_ap/aw.out 2>/dev/null)"
printf 'x\ny\n' > d1.txt; printf 'x\nz\n' > d2.txt
timeout 30 diff -u d1.txt d2.txt > /tmp/cm_ap/df.out 2>&1; rc=$?
grep -q '^+z' /tmp/cm_ap/df.out
row $? diff "rc=$rc"
if have /usr/bin/patch; then
    printf 'one\ntwo\n' > p1.txt
    sed 's/two/TWO/' p1.txt > p2.txt
    diff -u p1.txt p2.txt > p.diff 2>/dev/null
    cp p1.txt p3.txt
    timeout 30 patch p3.txt < p.diff > /tmp/cm_ap/pt.log 2>&1; rc=$?
    grep -q '^TWO' p3.txt && [ "$rc" = 0 ]
    row $? patch "rc=$rc $(clean < /tmp/cm_ap/pt.log | head -1)"
else
    echo "ENV patch no patch" >> "$out"
fi
cd /tmp
if have /usr/bin/ssh; then
    timeout 30 ssh -V > /tmp/cm_ap/ssh.out 2>&1
    if clean < /tmp/cm_ap/ssh.out | grep -q '^OpenSSH'; then
        row 0 ssh-version "$(clean < /tmp/cm_ap/ssh.out | head -1)"
    elif clean < /tmp/cm_ap/ssh.out | grep -q 'No user exists for uid'; then
        envrow ssh-version "no /etc/passwd entry for the caller uid"
    else
        row 1 ssh-version "$(clean < /tmp/cm_ap/ssh.out | head -1)"
    fi
else
    echo "ENV ssh-version no ssh" >> "$out"
fi
cp /tmp/cm_ap/srv.log /tmp/cm_srv.log 2>/dev/null
rm -rf /tmp/cm_ap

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