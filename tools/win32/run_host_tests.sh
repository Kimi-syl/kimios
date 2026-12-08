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
check_contains "missing_name diagnostic" "WaitForDebugEvent" "$(cat "$work/stderr")"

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

# 39. heap reuse: free() followed by an allocation on the same address used to
#     leave a stale block in the heap registry, so realloc() copied zero bytes
#     and emptied the payload.  busybox sort showed it as blank lines.
out=$(run "$bin/heap_reuse.exe")
check_rc "heap_reuse exit code" 0 $?
check "heap_reuse payloads" "shrink=banana
grow=xxxxxxx
again=kept" "$out"

# 40. stdio streams: guests address stdout through __acrt_iob_func(1) and
#     __iob_func()+1, i.e. through a 48-byte _iobuf whose stride the layer must
#     match exactly, and each %s/%c pair needs its own vararg slot.
out=$(run "$bin/stdio_paths.exe")
check_rc "stdio_paths exit code" 0 $?
check "stdio_paths output" "banana
fputs-line
fwrite-line
4x|y|z|tmp=round
fileno(stdout)=1" "$out"

# 41. _ctime64 takes only the time pointer and returns a CRT-owned buffer; the
#     old (time, buf) signature returned NULL and busybox ls -l crashed on it.
out=$(run "$bin/ctime64.exe")
check_rc "ctime64 exit code" 0 $?
check "ctime64 line" "len=25 newline=1 year=1" "$out"

# 42. socket descriptors: _open_osfhandle(SOCKET) must produce a descriptor that
#     write()/read()/fdopen() can use; busybox wget goes through this path.
out=$(run "$bin/sock_fd.exe")
check_rc "sock_fd exit code" 0 $?
check "sock_fd round trip" "fd>=3=1 handle-kept=1
recv=4 ping
read=4 pong
fdopen=line" "$out"

# 43. qsort over string pointers and 16-byte records, plus the "%s%c" print
#     shape busybox sort uses (a slot-counting bug used to print "banana0").
out=$(run "$bin/sortqsort.exe")
check_rc "sortqsort exit code" 0 $?
check_contains "sortqsort words" "w0=apple
w1=apple
w2=banana
w3=cherry" "$out"
check_contains "sortqsort records" "l0=apple(5)" "$out"
check_contains "sortqsort records tail" "l3=cherry(6)" "$out"
check_contains "sortqsort ints" "n0=-7" "$out"
check_contains "sortqsort ints tail" "n5=9" "$out"
check_contains "sortqsort string+char" "sc1=[banana
]" "$out"

# 44. directory enumeration through forward-slash paths, the spelling busybox
#     ls actually uses; splitting the pattern on '\\' only made it EINVAL.
mkdir -p "$work/dirsub"
printf 'one\n' >"$work/dirsub/alpha.txt"
printf 'two two\n' >"$work/dirsub/beta.txt"
out=$(run "$bin/dir_enum.exe" "Z:$work/dirsub")
check_rc "dir_enum exit code" 0 $?
check "dir_enum listing" "found=2 names=alpha+beta err=18
attrs=file size=4
dir-only=dir" "$out"

# 45. a 32-bit PE must be refused with an explicit message, not a generic
#     machine error: the loader is x86-64 only.
python3 "$here/make_pe32.py" "$bin/hello.exe" "$work/pe32.exe" >/dev/null
out=$(run "$work/pe32.exe")
rc=$?
check_rc "pe32 exit code" 1 $rc
check_contains "pe32 diagnostic" "32-bit PE unsupported" "$(cat "$work/stderr")"

# 46. the import tracer must not disturb the guest: it saves the Win64
#     non-volatile registers across its logger, so a traced run is identical.
out=$(KIMI_WIN32_TRACE=1 run "$bin/hello.exe")
check_rc "traced hello exit code" 0 $?
check "traced hello output" "hello from windows" "$out"

# 47. busybox-w32 smoke tests: the real-world guest this work targeted.  The
#     binary is not part of the repo, so the section is skipped cleanly when it
#     is missing.
if [ -x "$bin/busybox.exe" ] || [ -f "$bin/busybox.exe" ]; then
    mkdir -p "$work/bb"
    printf 'banana\napple\ncherry\napple\n' >"$work/bb/fruit.txt"
    out=$(run "$bin/busybox.exe" uname -a)
    check_rc "busybox uname exit code" 0 $?
    check_contains "busybox uname" "Windows_NT" "$out"
    out=$(run "$bin/busybox.exe" md5sum "Z:$work/bb/fruit.txt")
    check_rc "busybox md5sum exit code" 0 $?
    check_contains "busybox md5sum" "763c338aa6f038f8ef266c493c28b213" "$out"
    out=$(run "$bin/busybox.exe" sort "Z:$work/bb/fruit.txt")
    check_rc "busybox sort exit code" 0 $?
    check "busybox sort output" "apple
apple
banana
cherry" "$out"
    out=$(run "$bin/busybox.exe" wc -l "Z:$work/bb/fruit.txt")
    check_rc "busybox wc exit code" 0 $?
    check_contains "busybox wc count" "4 Z:" "$out"
    out=$(run "$bin/busybox.exe" cat "Z:$work/bb/fruit.txt")
    check_rc "busybox cat exit code" 0 $?
    check_contains "busybox cat" "cherry" "$out"
    out=$(run "$bin/busybox.exe" ls -l "Z:$work/bb")
    check_rc "busybox ls exit code" 0 $?
    check_contains "busybox ls long" "fruit.txt" "$out"
    out=$(printf 'hi\n' | ( cd "$work" && KIMI_WIN32_BLOCK_BASE=1 "$bin/host" "$bin/busybox.exe" wc -c 2>/dev/null ))
    check "busybox stdin pipe" "3" "$out"
else
    echo "SKIP  busybox smoke (tools/win32/bin/busybox.exe not present)"
fi

# 48. pipes: CreatePipe handles must work through WriteFile/ReadFile and through
#     CRT descriptors (_open_osfhandle + write/read), and PeekNamedPipe must
#     report the queued byte count.  This is the primitive `a | b` is built
#     from, even though spawning the second guest is still unsupported.
out=$(run "$bin/pipe_fd.exe")
check_rc "pipe_fd exit code" 0 $?
check "pipe_fd round trips" "handle=hello
descriptor=12345
peek=3
drain=abc" "$out"

# 49. redirection primitives: fcntl(F_DUPFD), _dup/_dup2 onto a standard
#     descriptor, append mode, 2>&1 and reading the file back.  This is the
#     sequence busybox's shell performs before it starts a command, and it
#     used to fail because the descriptor table had no std entries.
out=$(run "$bin/redir.exe" "Z:$work/redir-out.txt")
check_rc "redir exit code" 0 $?
check_contains "redir ran its checks" "redir all ok" "$out"
check_contains "redir wrote the file" "redirected-line" \
    "$(cat "$work/redir-out.txt" 2>/dev/null)"

# 50. _isatty must report the truth: captured output is not a terminal (that
#     is what stops `ls` from emitting ANSI colour), but a tty must stay a tty.
out=$(run "$bin/tty.exe" "Z:$work/tty-probe.txt")
check_rc "tty exit code" 0 $?
check_contains "tty ran its checks" "tty all ok" "$out"

# 51. captured busybox output must not contain escape bytes now that _isatty
#     is honest; guarded because the real binary is optional in the tree.
if [ -x "$bin/busybox.exe" ]; then
    out=$(run "$bin/busybox.exe" ls "Z:$work")
    check "busybox ls has no ANSI escapes" "0" \
        "$(printf '%s' "$out" | tr -cd '\033' | wc -c | tr -d ' ')"
else
    echo "SKIP  busybox ANSI check (tools/win32/bin/busybox.exe not present)"
fi

# 52. _putenv("NAME=") must delete the name (msvcrt semantics), and the guest
#     `_environ` data export must follow the change.  busybox's shell removes
#     names by walking _environ; treating "NAME=" as "empty value" made its
#     unsetenv loop forever, which hung every `busybox sh -c "cmd"`.
out=$(run "$bin/env_clear.exe")
check_rc "env_clear exit code" 0 $?
check_contains "env_clear ran its checks" "env_clear ok" "$out"

# 54. a named file mapping must be a real shared object: bytes written through
#     one CreateFileMappingA handle are visible through another thread's own
#     handle, and through OpenFileMappingA by name.  (busybox's fork protocol
#     passes its image to the child this way.)
out=$(run "$bin/shared_map.exe")
check_rc "shared_map exit code" 0 $?
check_contains "shared_map cross-thread view" "reader_ok=1" "$out"
check_contains "shared_map thread write back" "shared_map ok" "$out"

# 55. busybox `sh -c` can run a builtin with a redirection, and an applet,
#     without a guest process (its nofork path) — guarded like #51.
if [ -x "$bin/busybox.exe" ]; then
    out=$(run "$bin/busybox.exe" sh -c "echo plain")
    check_rc "busybox sh -c echo exit code" 0 $?
    check_contains "busybox sh -c echo output" "plain" "$out"

    out=$(run "$bin/busybox.exe" sh -c "echo hi > Z:$work/sh-redir.txt")
    check_rc "busybox sh redirection exit code" 0 $?
    check "busybox sh redirection wrote the file" "hi" \
        "$(cat "$work/sh-redir.txt" 2>/dev/null)"

    out=$(run "$bin/busybox.exe" sh -c "cat Z:$work/sh-redir.txt")
    check_rc "busybox sh -c cat exit code" 0 $?
    check_contains "busybox sh -c cat output" "hi" "$out"
else
    echo "SKIP  busybox shell checks (tools/win32/bin/busybox.exe not present)"
fi

# 56. `< file` redirection: after _dup2(fd, 0) the replaced stdin record must
#     keep reading the host file.  It used to return the first byte and then
#     EOF, because the layer reset the stream's buffer counters on every
#     lookup, so `wc -l < f` printed 0 and `sort < f` printed one line.
if [ -x "$bin/busybox.exe" ]; then
    printf 'hi\nsecond\n' >"$work/stdin-in.txt"
    out=$(run "$bin/busybox.exe" sh -c "wc -l < Z:$work/stdin-in.txt")
    check "busybox stdin redirection line count" "2" "$out"
    out=$(run "$bin/busybox.exe" sh -c "wc -c < Z:$work/stdin-in.txt")
    check "busybox stdin redirection byte count" "10" "$out"
    out=$(run "$bin/busybox.exe" sh -c "sort < Z:$work/stdin-in.txt")
    check "busybox stdin redirection sort" "hi" "$(printf '%s' "$out" | head -1)"
else
    echo "SKIP  busybox stdin redirection checks (busybox.exe not present)"
fi

# 57. companion DLL: add.dll sits beside dllapp.exe and is bound at load time
#     (import table patched with the DLL's export), then exercised through
#     GetProcAddress by name, "#2" and bare ordinal, a refcounted FreeLibrary,
#     GetModuleHandleEx(FROM_ADDRESS) and the missing-DLL path.
if [ -x "$bin/dllapp.exe" ] && [ -f "$bin/add.dll" ]; then
    out=$(run "$bin/dllapp.exe")
    check_rc "dllapp exit code" 0 $?
    check_contains "dllapp load-time import" "dll-add=5" "$out"
    check_contains "dllapp DllMain PROCESS_ATTACH" "dll-attach=1" "$out"
    check_contains "dllapp GetProcAddress by name" "dll-varargs=6:abcdef" "$out"
    check_contains "dllapp GetProcAddress by ordinal" "dll-ordinal=10" "$out"
    check_contains "dllapp refcount keeps the module" "dll-refcount-kept=1" "$out"
    check_contains "dllapp GetModuleHandleEx from address" "dll-moduleex=1" "$out"
    check_contains "dllapp missing DLL reports 126" "dll-missing=1 err=126" "$out"
    check_contains "dllapp ran to the end" "dll import ok" "$out"

    # The same exe without its companion DLL must fail with a loader diagnostic,
    # not a crash: that is what a user sees when a tool ships its DLLs elsewhere.
    mkdir -p "$work/nodll"
    cp "$bin/dllapp.exe" "$work/nodll/dllapp.exe"
    err=$( cd "$work/nodll" && "$bin/host" dllapp.exe 2>&1 >/dev/null )
    check_rc "dllapp without add.dll exits 1" 1 $?
    check_contains "dllapp without add.dll names the DLL" "add.dll" "$err"
else
    echo "SKIP  companion DLL checks (add.dll/dllapp.exe not built)"
fi

# 58. the rest of the stdin/stdout shape a shell user expects: `wc` over two
#     files (the total line) and `cat -` reading a host pipe into guest stdin.
#     Both are the exact forms used in the device acceptance list.
if [ -x "$bin/busybox.exe" ]; then
    printf 'a\nb\n' >"$work/wc1.txt"
    printf 'c\n' >"$work/wc2.txt"
    out=$(run "$bin/busybox.exe" wc "Z:$work/wc1.txt" "Z:$work/wc2.txt")
    check_rc "busybox wc two files exit code" 0 $?
    # busybox pads its columns, so compare the whitespace-normalised total line.
    check "busybox wc two files total" "3 3 6 total" \
        "$(printf '%s' "$out" | tail -1 | awk '{print $1, $2, $3, $4}')"
    check_contains "busybox wc two files names both files" "wc1.txt" "$out"
    out=$(printf 'stdin-line\n' | "$bin/host" "$bin/busybox.exe" cat -)
    check_rc "busybox cat - exit code" 0 $?
    check_contains "busybox cat - reads stdin" "stdin-line" "$out"
else
    echo "SKIP  busybox two-file / cat - checks (busybox.exe not present)"
fi

echo
echo "== $pass passed, $fail failed"
rm -rf "$work"
[ "$fail" -eq 0 ]