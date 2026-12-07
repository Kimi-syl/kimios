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
"$hostcc" -O1 -g -std=c11 -Wall -Wextra -Wno-unused-parameter -I"$core" \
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
check_contains "missing_module diagnostic" "USER32" "$(cat "$work/stderr")"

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

echo
echo "== $pass passed, $fail failed"
rm -rf "$work"
[ "$fail" -eq 0 ]