#!/usr/bin/env bash
# Host self test for the KimiOS win32 compatibility layer.
#
#   ./run_host_tests.sh
#
# Builds the host driver from the portable C core, cross builds the Windows
# fixtures, runs every fixture and asserts its output and exit code.  Exits
# non-zero if any check fails.
set -u

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
core="$repo/android/jni/win32"
bin="$here/bin"
hostcc=${HOST_CC:-gcc}
work=$(mktemp -d)

fail=0
pass=0

check() {
    local desc=$1 expected=$2 actual=$3

    if [ "$expected" = "$actual" ]; then
        pass=$((pass + 1))
        echo "PASS  $desc"
    else
        fail=$((fail + 1))
        echo "FAIL  $desc"
        echo "----- expected"
        printf '%s\n' "$expected"
        echo "----- actual"
        printf '%s\n' "$actual"
    fi
}

check_rc() {
    local desc=$1 expected=$2 actual=$3

    if [ "$expected" = "$actual" ]; then
        pass=$((pass + 1))
        echo "PASS  $desc (exit $actual)"
    else
        fail=$((fail + 1))
        echo "FAIL  $desc (exit $actual, wanted $expected)"
    fi
}

check_contains() {
    local desc=$1 needle=$2 haystack=$3

    case "$haystack" in
    *"$needle"*)
        pass=$((pass + 1))
        echo "PASS  $desc"
        ;;
    *)
        fail=$((fail + 1))
        echo "FAIL  $desc (missing: $needle)"
        echo "----- actual"
        printf '%s\n' "$haystack"
        ;;
    esac
}

echo "== building host driver"
mkdir -p "$bin" || exit 1
"$hostcc" -O1 -g -std=c11 -Wall -Wextra -Wno-unused-parameter -pthread -I"$core" \
    -o "$bin/host" "$here/host_main.c" "$core"/*.c || exit 1

echo "== building fixtures"
"$here/build_fixtures.sh" "$bin" || exit 1

run() {
    ( cd "$work" && "$bin/host" "$@" 2>"$work/stderr" )
}

echo "== running fixtures"

# 1. hello
out=$(run "$bin/hello.exe")
check_rc "hello exit code" 0 $?
check "hello output" "hello from windows" "$out"

# 2. args: two switches, one with spaces
out=$(run "$bin/args.exe" alpha "beta gamma")
check_rc "args exit code" 0 $?
check "args argc/argv" "argc=3
argv[1]=alpha
argv[2]=beta gamma" "$(printf '%s\n' "$out" | grep -v '^argv\[0\]=')"
# argv[0] is the image path in Windows form, as on a real console.
win_args="Z:$(printf '%s' "$bin/args.exe" | sed 's|/|\\|g')"
check_contains "args argv0" "argv[0]=$win_args" "$out"

# 3. calls: explicit exit code
out=$(run "$bin/calls.exe" one two)
rc=$?
check_rc "calls exit code" 42 $rc
check_contains "calls output" "calls: argc=3" "$out"
check_contains "calls argv" "calls: arg 2 is two" "$out"

# 4. fileio: stdio round trip through CreateFile/fopen emulation
out=$(run "$bin/fileio.exe")
check_rc "fileio exit code" 0 $?
check "fileio output" "length=17
contents=written by guest
remove=0" "$out"

# 5. raw: GetCommandLineA + GetStdHandle + WriteFile
out=$(run "$bin/raw.exe" rr)
rc=$?
check_rc "raw exit code" 7 $rc
win_raw="Z:$(printf '%s' "$bin/raw.exe" | sed 's|/|\\|g')"
check "raw command line" "cmdline=$win_raw rr
raw writefile ok" "$out"

# 6. fmt: the printf formatter
out=$(run "$bin/fmt.exe")
check_rc "fmt exit code" 0 $?
check "fmt output" "d=-42
u=42
x=beef X=00001234
s=[str] [   ab] [cd   ] [abc]
c=A z
f=3.14    2.500 1.234500e+03
ld=123456 zu=987654321
lld=-1234567890123
pct=100%" "$out"

# 7. k32file: CreateFileA/WriteFile/ReadFile/GetFileSize/DeleteFileA
out=$(run "$bin/k32file.exe")
check_rc "k32file exit code" 0 $?
check "k32file output" "size=14 read=14 data=kernel32 file
deleted" "$out"

# 8. relocs at the preferred base
out=$(run "$bin/relocs.exe")
check_rc "relocs exit code" 0 $?
check "relocs output" "one
two
three
triple=42" "$out"

# 9. relocs after a forced rebase: proves DIR64 processing
out=$(KIMI_WIN32_BLOCK_BASE=1 run "$bin/relocs.exe")
check_rc "relocs rebased exit code" 0 $?
check "relocs rebased output" "one
two
three
triple=42" "$out"

# 10. dynamic-base hello variant
out=$(run "$bin/hello_dyn.exe")
check_rc "hello_dyn exit code" 0 $?
check "hello_dyn output" "hello from windows" "$out"

# 11. unsupported import module must fail cleanly with a list
out=$(run "$bin/missing_module.exe")
rc=$?
check_rc "missing_module exit code" 1 $rc
check_contains "missing_module diagnostic" "d3d11" "$(cat "$work/stderr")"

# 12. unknown kernel32 export must be listed by name
out=$(run "$bin/missing_name.exe")
rc=$?
check_rc "missing_name exit code" 1 $rc
check_contains "missing_name diagnostic" "CreateProcessA" "$(cat "$work/stderr")"

# 13. CRT surface: snprintf, atexit, environment, exit code
out=$(run "$bin/crt.exe")
check_rc "crt exit code" 3 $?
check "crt output" "snprintf works 7 x
ret=ok
argv0=set argc=1
env=unset
atexit handler ran" "$out"

# 14. environment variables reach the guest
out=$(KIMI_GUEST_ENV=from_host run "$bin/crt.exe")
check_rc "crt env exit code" 3 $?
check_contains "crt env value" "env=from_host" "$out"

# 15. a faulting guest must not take the host down
out=$(run "$bin/crash.exe")
rc=$?
check_rc "crash exit code" 1 $rc
check_contains "crash partial output" "about to crash" "$out"
check_contains "crash diagnostic" "guest crashed" "$(cat "$work/stderr")"

# 16. kernel32 memory, time and directory surface
out=$(run "$bin/mem.exe")
check_rc "mem exit code" 0 $?
check_contains "mem virtual alloc" "va=virtual memory heap=heap memory" "$out"
check_contains "mem directory" "dir=ok
rmdir=1" "$out"
check_contains "mem free" "free=1
heapfree=1" "$out"
check_contains "mem time" "tick=ok time=ok" "$out"
check_contains "mem qpc" "qpc=ok" "$out"

# 17. winsock loopback echo: socket/bind/listen/accept/connect, send/recv,
#     select, ioctlsocket(FIONBIO/FIONREAD)
out=$(run "$bin/ws2_echo.exe")
check_rc "ws2_echo exit code" 0 $?
check "ws2_echo output" "ws2 echo ok 65536" "$out"

# 18. getaddrinfo returns a Windows ADDRINFOA
out=$(run "$bin/ws2_gai.exe")
check_rc "ws2_gai exit code" 0 $?
check_contains "ws2_gai output" "gai ok family=2 port=80" "$out"

# 19. FindFirstFileW/FindNextFileW/FindClose/GetFileTime/SearchPathW/
#     GetFullPathNameW over the host filesystem
out=$(run "$bin/find_files.exe")
check_rc "find_files exit code" 0 $?
check "find_files output" "find ok exe=2" "$out"

# 20. SetStdHandle/GetStdHandle round trip
out=$(run "$bin/std_handle.exe")
check_rc "std_handle exit code" 0 $?
check "std_handle output" "stdhandle ok" "$out"

# 21. ws2_32 imports resolved by ordinal (#2 bind, #3 closesocket, #23 socket)
out=$(run "$bin/ws2_ordinal.exe")
check_rc "ws2_ordinal exit code" 0 $?
check "ws2_ordinal output" "ordinal ok #2 #3 #23" "$out"

# 22. real guest threads: CreateThread, contended InterlockedIncrement,
#     WaitForSingleObject and GetExitCodeThread
out=$(run "$bin/threads.exe")
check_rc "threads exit code" 0 $?
check_contains "threads create" "threads=ok tids=ok" "$out"
check_contains "threads wait" "wait=0,0" "$out"
check_contains "threads exit codes" "exit=ok,ok" "$out"
check "threads contended counter" "counter=40000" "$(printf '%s\n' "$out" | grep '^counter=')"

# 23. WaitForMultipleObjects: WAIT_OBJECT_0+n ordering, WAIT_ALL, timeout,
#     manual and auto reset events
out=$(run "$bin/waits.exe")
check_rc "waits exit code" 0 $?
check "waits output" "none=258
index=1
all_partial=258
all=0
reset=1
auto_first=0
auto_second=258" "$out"

# 24. SRW locks, condition variable and recursive critical sections
out=$(run "$bin/locks.exe")
check_rc "locks exit code" 0 $?
check "locks output" "srw=ok,ok,ok
cs_try=ok
cv=ok" "$out"

# 25. atexit handlers run in reverse registration order
out=$(run "$bin/atexit_order.exe")
check_rc "atexit exit code" 0 $?
check "atexit order" "main=done
handler=third
handler=second
handler=first" "$out"

# 26. _s string functions: ERANGE, errno, empty destination, handler call
out=$(run "$bin/ucrt_s.exe")
check_rc "ucrt_s exit code" 0 $?
check "ucrt_s output" "wcsncpy_s=34 errno=34 dst_empty=1
strncpy_s=34 errno=34 dst_empty=1
wcscpy_s=0 value=1 handler=2" "$out"

# 27. FormatMessageA allocate-buffer plus LocalAlloc/LocalSize/LocalFree
out=$(run "$bin/fmtmsg.exe")
check_rc "fmtmsg exit code" 0 $?
check "fmtmsg output" "fmt=ok len=ok
fmt_text=ok
local=ok zero=1
localsize=1
localfree=1,1" "$out"

# 28. BCryptGenRandom: distinct 32-byte outputs from the host CSPRNG
out=$(run "$bin/rng.exe")
check_rc "rng exit code" 0 $?
check "rng output" "rng=ok distinct=ok nonzero=ok" "$out"

# 29. MoveFileExW replace and ERROR_ALREADY_EXISTS semantics
out=$(run "$bin/movefile.exe")
check_rc "movefile exit code" 0 $?
check "movefile output" "replace=1
content=ok
no_replace=0 err=183" "$out"

# 30. LoadLibraryExW: shimmed modules resolve, unknown modules fail 126;
#     GetModuleHandleExW name lookup
out=$(run "$bin/loadlib.exe")
check_rc "loadlib exit code" 0 $?
check "loadlib output" "known=1,1,1
unknown=ok err=126
ex=ok" "$out"

# 31. toolhelp: module snapshot of the current process lists the exe and
#     kernel32, then reports ERROR_NO_MORE_FILES
out=$(run "$bin/toolhelp.exe")
check_rc "toolhelp exit code" 0 $?
check_contains "toolhelp modules" "exe=1 kernel32=1 err=18" "$out"

# 32. versioninfo: VERSIONINFO resource parsing through version.dll
out=$(run "$bin/versioninfo.exe")
check_rc "versioninfo exit code" 0 $?
check "versioninfo output" "size=1
info=ok
root-signature=feef04bd
root-file-version=1.2.3.4
translation=0409/1200
description=KimiOS version fixture
fileversion=1.2.3.4
missing=cleared-1-0
nokey=rejected" "$out"

# 33. crt_ext: the extended CRT surface (wide strings, numbers, _s helpers,
#     locale, FormatMessage, registry, IsTextUnicode, shlwapi, resources,
#     file times)
out=$(run "$bin/crt_ext.exe")
check_rc "crt_ext exit code" 0 $?
check_contains "crt_ext verdicts" "failures=0" "$out"
check_contains "crt_ext numbers" "wcstol=-42 wcstol_end=ok wcstoul=4294967295" "$out"
check_contains "crt_ext registry" "registry=ok" "$out"
check_contains "crt_ext resources" "load_string=ok" "$out"

# 34. shadowspace: the guest starts with the Windows x64 caller shadow space
#     inside its stack mapping, and a guest that *returns* from its entry point
#     does not take the layer down with it (Windows sort.exe stores 0x18(%rsp)
#     from its CRT prologue before main runs).
out=$(run "$bin/shadowspace.exe")
check_rc "shadowspace exit code" 0 $?
check_contains "shadowspace headroom" "entry headroom ok" "$out"
check_contains "shadowspace gap" "entry rsp gap=0x1" "$out"

# 35. gai_query: getaddrinfo through the ws2_32 shim, ADDRINFOA translation
out=$(run "$bin/gai_query.exe")
check_rc "gai_query exit code" 0 $?
check_contains "gai_query localhost" "gai localhost family=2 127.0.0.1" "$out"

# 36. curl: a large, console-aware guest.  It asks for stdout through
#     __acrt_iob_func(1), queries GetStdHandle(STD_OUTPUT_HANDLE)/GetFileType
#     and may format for a console, so this is the regression that catches a
#     stdout path which silently swallows writes for such a program.
out=$(run "$bin/curl.exe" --version)
check_rc "curl --version exit code" 0 $?
check_contains "curl --version capture" "libcurl/" "$out"
check_contains "curl --version protocols" "Protocols:" "$out"

# 37. curl: diagnostics go to stderr, which shares the one capture file with
#     stdout; nothing in the guest may depend on the host being a tty.
out=$(run "$bin/curl.exe" --badoption)
check_rc "curl bad option exit code" 2 $?
check_contains "curl stderr capture" "curl: option --badoption: is unknown" "$out"

# 38. two guests at the same time: the loader context and the guest address
#     space are process globals, so runs are serialized.  Both captures must be
#     complete (an un-serialized run truncates the other one's file) and this
#     driver must survive long enough to check them.
out=$(run --concurrent "$bin/hello.exe" "$work/c1.txt" "$bin/fmt.exe" "$work/c2.txt")
check_rc "concurrent runs exit code" 0 $?
check "concurrent hello capture" "hello from windows" "$(cat "$work/c1.txt" 2>/dev/null)"
check_contains "concurrent fmt capture" "d=-42" "$(cat "$work/c2.txt" 2>/dev/null)"

echo
echo "== $pass passed, $fail failed"
rm -rf "$work"
[ "$fail" -eq 0 ]