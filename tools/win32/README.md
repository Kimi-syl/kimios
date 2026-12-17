# Windows (PE32+) host harness for KimiOS

This directory runs the KimiOS Windows compatibility layer **on a normal Linux
x86_64 host**, without Android, so the loader and the kernel32/msvcrt shims can
be tested quickly. The code under test is exactly the same C11 core that ships
in `android/jni/win32/`; `host_main.c` is the host-side equivalent of the JNI
wrapper `android/jni/kimi_win32.c`.

Target: Fedora/Ubuntu x86_64 with `gcc`, `bash`, `binutils` and the MinGW
cross compiler:

```
sudo dnf install -y mingw64-gcc      # Fedora
sudo apt install -y gcc-mingw-w64-x86-64   # Debian/Ubuntu
```

Keep the working tree on the Linux filesystem. Building a Windows fixture or
the host driver on a `/mnt/c` checkout works but is very slow, so copy the repo
(or just `android/jni/win32` and `tools/win32`) into `$HOME` first.

## Run everything

```
tools/win32/run_host_tests.sh
```

The script:

1. builds `bin/host` from `host_main.c` plus every `android/jni/win32/*.c`,
2. cross builds each fixture in `fixtures/` with
   `x86_64-w64-mingw32-gcc -O1 -Wall` (see `build_fixtures.sh`),
3. runs each fixture through `bin/host` and asserts the exact guest output and
   exit code, including the expected failures,
4. prints `PASS`/`FAIL` per check and `== N passed, M failed` at the end,
   exiting non-zero when anything failed.

All temporary guest output goes into a `mktemp -d` directory that is removed on
exit, so the checkout stays clean.

## Run one fixture by hand

```
tools/win32/build_fixtures.sh
tools/win32/bin/host tools/win32/bin/hello.exe
tools/win32/bin/host tools/win32/bin/args.exe alpha "beta gamma"
echo "exit code: $?"
```

`host` prints the guest's combined stdout/stderr to its own stdout and exits
with the guest's exit code. Loader failures print a diagnostic to stderr and
exit with status 1.

## Environment variables

| Variable | Effect |
| --- | --- |
| `KIMI_WIN32_BLOCK_BASE=1` | Before loading, `host` maps 16 MiB of `PROT_NONE` at the fixture's preferred base (`0x140000000`), which forces the loader to relocate the image. Exercised by the "relocs rebased" test. |
| `KIMI_WIN32_DEBUG=1` | Enables the core's debug tracing on stderr (`[win32] ...`), including every unresolved import. |
| `KIMI_WIN32_TRACE=1` | Patches each resolved import through a logging trampoline that prints `[trace] module!name`. Debug only: the trampoline is slower and a crash inside it is harder to read. |
| `KIMI_WIN32_IOTRACE=1` | Logs the CRT/stdout details (`[fmt]`, `[fill]`, `[write]`). Development aid, off by default. |
| `KIMI_GUEST_ENV` | Read by the `crt` fixture through `getenv`, proving the guest environment is inherited from the host. |
| `HOST_CC`, `MINGW_CC` | Override `gcc` / `x86_64-w64-mingw32-gcc`. |

## Fixtures

| Fixture | What it proves |
| --- | --- |
| `hello.exe` | Minimal CRT startup plus `printf`. |
| `hello_dyn.exe` | Same, linked with `--dynamicbase` (default relocations, DYNAMICBASE image). |
| `args.exe` | `main(argc, argv)` receives real arguments, with quoting preserved. |
| `calls.exe` | Exit code propagation (`return 42`). |
| `fileio.exe` | `fopen`/`fputs`/`fread`/`remove` for guest-visible files. |
| `k32file.exe` | Raw `CreateFileA`/`WriteFile`/`GetFileSize`/`ReadFile`/`DeleteFileA`. |
| `raw.exe` | `GetCommandLineA` plus `GetStdHandle`/`WriteFile` without the CRT. |
| `fmt.exe` | The formatted-output shim: `%d %u %x %X %5s %-5s %.3s %c %f %8.3f %e %ld %zu %lld %%`. |
| `relocs.exe` | `IMAGE_REL_BASED_DIR64` fixups (pointer tables and function pointers). |
| `crt.exe` | CRT startup details: `_initterm`, `snprintf`, `argv[0]`, environment, `atexit`, exit code 3. |
| `mem.exe` | `VirtualAlloc`/`VirtualFree`, heap API, directories, clock/`QueryPerformanceCounter`. |
| `crash.exe` | A guest `SIGSEGV` is contained: the diagnostic reaches stderr and the host survives. |
| `missing_module.c` | An import from an unsupported DLL (`user32`) fails with a clear diagnostic. |
| `missing_name.c` | An unknown kernel32 export (`WaitForDebugEvent`) fails with a clear diagnostic. |
| `heap_reuse.c` | Free/malloc/realloc at the same address keeps the payload (the freed-block registry used to leave a stale entry behind, which emptied every second `sort` line). |
| `stdio_paths.c` | Captured stdout for mingw: the 48-byte guest `_iobuf` stride, `"%s%c"` vararg slots, `fputs`/`fwrite`, temp-file round trip. |
| `ctime64.c` | `_ctime64()` returns the 26-byte "Www Mmm dd hh:mm:ss yyyy\n" form (the shim used to take a second argument and return NULL). |
| `dir_enum.c` | `FindFirstFileA`/`FindNextFileA`/`GetFileAttributesExA` with forward-slash paths (`ls` used to fail with ERROR_INVALID_PARAMETER on `Z:/...`). |
| `sock_fd.c` | Sockets as CRT descriptors: `_open_osfhandle`/`write`/`read`/`fdopen` on a connected socket. |
| `pipe_fd.c` | `CreatePipe` + `WriteFile`/`ReadFile`/`PeekNamedPipe` and the same pipe through `_open_osfhandle`. |
| `sortqsort.c` | `qsort` over `char*`, 16-byte structs and ints, printed with `%s%c`/`%.*s` (busybox `sort`). |
| `redir.c` | CRT redirection primitives busybox's prelude uses: `_fcntl(F_DUPFD,10)`, `_dup`, `_dup2`, `freopen`-style append (`>>`), `2>`, `2>&1`, and restoring stdout/stderr afterwards. |
| `tty.c` | `_isatty()` answers 0 for capture files, sockets and pipes, and 1 only for a real console ??captured `ls` must not carry ANSI escapes. |
| `env_clear.c` | `_putenv("NAME=")` deletes the variable and the `_environ` data export follows the change (the shell's unsetenv loop). |
| `shared_map.c` | A named `CreateFileMappingA` object is genuinely shared: the main thread writes, a second thread reads through its own handle, and `OpenFileMappingA` by name attaches to the same bytes. |
| `dll_add` + `dllapp.c` | A companion DLL: `add.dll` exports two functions plus two variables (by name and by ordinal), `dllapp.exe` imports them implicitly, then uses `LoadLibraryA`/`GetProcAddress` (`#2`, ordinal 1), `GetModuleHandleExA(FROM_ADDRESS)`, `FreeLibrary` refcounting and a stale call after unload. Without `add.dll` beside it the app must exit 1 with `add.dll` in the message. |

## Round-3 notes (shell redirection, tty, processes)

* `_fcntl` is registered for both `fcntl` and `_fcntl` and understands
  `F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`, `F_SETFD`, `F_GETFL`, `F_SETFL`.
  busybox imports only `_dup`/`_dup2`, so those had to learn the standard
  descriptors instead: `_dup(1)` derives its fdopen mode from `F_GETFL`
  (a write-only capture file made the old fixed `"r+b"` fail with EINVAL),
  and `_dup2(fd,0..2)` retargets the guest std stream and `_write(1,...)`
  follows it.
* `_isatty` resolves the descriptor through the same tables as `_write`, so a
  redirected stdout, a pipe or a socket is "not a tty".
* Shell redirection in busybox (`sh -c "echo hi > file"`, `>>`, `2>`, `2>&1`)
  and applets without a fork (`sh -c "cat file"`, `sh -c "echo a; echo b"`)
  work on the host.
* `_putenv("NAME=")` deletes the name (msvcrt semantics). The guest `_environ`
  data export is rebuilt after every change (`kimi_env_refresh()`), because
  busybox's shell removes variables by walking `_environ`: with a stale array
  it kept finding the name it had just removed and spun forever in
  `putenv/malloc/free` ??that was the `sh -c "cmd"` hang.
* `wc -l < file` now works (round 5): the replaced `std_files[0]` record keeps
  its buffer across calls, so `_filbuf` continues past the first byte.
  Previously `stream_lookup()` reset `cnt`/`ptr` on every lookup, which made a
  redirected stdin return one byte and then EOF (`wc -l < f` printed 0).
  Verified for `cat`, `od`, `wc -c`, `wc -l`, `sort`, `grep`, `head`, `tr`.
* Named file mappings (`CreateFileMappingA` / `OpenFileMappingA` /
  `MapViewOfFile` / `UnmapViewOfFile` / `FlushViewOfFile`) are real shared
  objects (round 5): the name is turned into a POSIX-style key
  (`Local\foo` -> `/kimi_Local_foo`, every non-alphanumeric byte becomes `_`)
  and backed by an `mmap(MAP_SHARED)` file in `$KIMI_SHM_DIR`, `$TMPDIR`,
  `$HOME`, `/dev/shm`, `/tmp` or the current directory, whichever is writable
  first.  A name is **process-global** state: two handles (in one process or
  after a future `fork()`) see the same bytes, which a private heap copy cannot
  provide.  The fixture `shared_map.exe` proves it by writing in the main
  thread and reading through a second thread's own handle.
* `cmd1 | cmd2` used to crash because guest process creation was missing.
  `CreateProcessA`/`CreateProcessW`/`_spawnve` are now implemented (below), so
  busybox's fork emulation has the primitives it needs; the applet pipeline is
  still being verified on the device.

## Guest process creation (implemented, v1)

`CreateProcessA`/`CreateProcessW` and `_spawnve` now start a real guest process
instead of returning `ERROR_CALL_NOT_IMPLEMENTED`:

* The layer `fork()`s and the child re-enters `kimi_win32_run()` with its own
  guest context, so the child boots the same PE, has its own arena/stack/PEB
  and exits with the guest's exit code.  The parent returns immediately (the
  child runs concurrently); `WaitForSingleObject`/`GetExitCodeProcess` reap it
  with `waitpid(WNOHANG)`, `TerminateProcess` sends `SIGKILL`, and
  `CloseHandle` reaps a finished child.
* `lpApplicationName`/`lpCommandLine` follow the MS command-line quoting
  rules (backslash runs before a quote, `\"` escapes), `lpEnvironment` is an
  inherited UTF-16 `K=V` block when given, and `lpCurrentDirectory` is honoured.
  Missing executables report `ERROR_FILE_NOT_FOUND`, non-PE32+ images
  `ERROR_BAD_EXE_FORMAT`.
* `STARTUPINFO` `STARTF_USESTDHANDLES` maps `hStdInput`/`hStdOutput`/
  `hStdError` to the child's descriptors; `CreatePipe` + `CreateProcess` with
  a pipe for stdin works (fixture `pstdin.exe` + `sqlite3.exe`).
* `bInheritHandles` is accepted but v1 does not copy the handle table: the
  child gets the three standard streams only, and closes every other inherited
  host descriptor (otherwise a parent's pipe write end would keep the child's
  stdin from ever seeing EOF).  `CREATE_SUSPENDED` is refused with
  `ERROR_CALL_NOT_IMPLEMENTED` (and `ResumeThread` answers 0 with a one-time
  debug note instead of pretending to resume).  The process "thread handle" is
  a completed synthetic thread object, and `_spawnve` only supports `P_WAIT`.

Named pipes (`android/jni/win32/win32_compat_kernel.c`) are implemented over a
`socketpair` registry keyed by pipe name: `CreateNamedPipeA/W`,
`ConnectNamedPipe`, `DisconnectNamedPipe`, `WaitNamedPipeA/W`, and
`CreateFileA/W` on a `\\.\pipe\...` name connect a client; the streams are
byte-stream (no stdio buffering) so `ReadFile` returns what is available rather
than waiting for the full count.  v1 keeps up to 8 endpoints alive for the life
of the guest and ignores `OVERLAPPED` (completion is synchronous), so
`PeekNamedPipe` works but true overlapped/IOCP semantics do not.

Acceptance covered by fixtures: `spawner.exe` runs `hello.exe` and reports its
exit code; `pipe1.exe` does a full server/client named-pipe round trip;
`pstdin.exe` feeds SQL to `sqlite3.exe` over a `CreatePipe` stdin.
## Round-5 notes (companion DLLs)

`android/jni/win32/win32_dll.c` loads a PE that is *not* the main image:

* **Search order** for a bare name (`add.dll`, or the module key of an import
  whose name is not one of the shimmed modules): the directory of the running
  executable, then `dlls/`, `bin/`, `lib/` under it, then
  `/Windows/System32`, `/Windows/SysWOW64`, `/usr/lib/windows` and `.`.
  Comparison is case-insensitive, like Windows.  Relative paths are resolved
  against the current working directory.  The exe's directory is remembered by
  `kimi_dll_set_exe()` from the guest path passed to `kimi_win32_run()`.
* **Imports of imports** are real: a DLL's own import table is resolved by
  `kimi_import_resolve()` during load, and a symbol that maps to another
  companion DLL recurses.  `libssl-3-x64.dll` ??`libcrypto-3-x64.dll` is the
  test case in the corpus.
* **`GetProcAddress`** takes a name, `#N`, or the raw ordinal (the low 16 bits
  of the pointer, which is how the linker spells it).  Names are case
  sensitive.  Forwarded exports (`rva` inside the export directory) return
  `NULL` with `ERROR_PROC_NOT_FOUND`; following them is not implemented.
* **`DllMain`** is honoured: `DLL_PROCESS_ATTACH` runs inside the guest stack
  frame from `kimi_process_enter()`, so a `FALSE` return aborts the run with
  `KIMI_W32_ERR_SETUP`; `DLL_PROCESS_DETACH` runs when the refcount in
  `FreeLibrary` reaches zero.  `DLL_THREAD_ATTACH`/`DETACH` are not delivered ??  the layer has one guest thread, and a thread object that is not running guest
  code has nothing to attach to.
* **`FreeLibrary` never unmaps.**  At refcount 0 the module's `DllMain` runs
  `DETACH`, the module is marked unloaded, and the address space is leaked.
  Keeping the pages mapped means a guest that calls through a stale function
  pointer still executes the old code instead of taking an unmapped-page fault,
  which is the difference between a wrong result and a crash.  Documented as: a
  leak is acceptable, an unmapped function pointer is not.
* **Static TLS** (`IMAGE_DIRECTORY_ENTRY_TLS`) is only partly there: the
  module's `TlsIndex` is allocated through `kimi_tls_alloc()` and its callbacks
  run for `DLL_PROCESS_ATTACH`, but the thread-local template is not copied per
  thread and `DLL_THREAD_ATTACH` is not sent.  `TlsAlloc`/`TlsGetValue`/
  `TlsSetValue`/`TlsFree` are the dynamic API and are implemented.

## Real-tool corpus

`download_corpus.py` fetches a handful of real Windows console tools into
`%TEMP%\w32corpus` (about 70 MiB unpacked): `jq`, `rg`, `sqlite3`, `vim` (plus
its `vim64.dll` and ICU/sodium companions) and `openssl` (plus
`libcrypto-3-x64.dll`/`libssl-3-x64.dll`).  Every item carries a recorded
SHA-256: a downloaded file is verified, a mismatch is deleted and refetched,
and a network failure prints `SKIP <name>` and continues.  Nothing is committed
to the repository:

```
python tools\win32\download_corpus.py            # fetch + verify (idempotent)
python tools\win32\download_corpus.py --check    # verify what is present, no network
```

`corpus_smoke.sh` stages each tool with its companion DLLs into
`tools/win32/bin/corpus/` (git-ignored) and runs a small command through the
shim, printing per tool: exit code, stdout bytes, the number of unresolved
imports, the first stdout line and the first loader error, then a ranking of the
missing APIs by how many tools want them.  This is a roadmap, not a pass/fail
gate: a tool that fails to load only lists what it needs.

Nothing here is Android specific. `host_main.c` and `android/jni/kimi_win32.c`
are the two thin entry points over the same `kimi_win32_run()` API declared in
`android/jni/win32/win32.h`; the JNI wrapper only adds Java string and file
handling around it.

## Known issue: curl name resolution on Android

`curl.exe` 8.22 loads and works for `--version`, `-I` to a literal IP, and
`--resolve`; on the emulator an ordinary name lookup fails:

```
adb shell am start -n com.kimios.libos/.MainActivity \
  --es w32 /data/.../files/disk/apps/curl.exe \
  --es wargs '-sS http://example.com/' \
  --es dest /data/.../files/disk/tmp/out.txt

out.txt: curl: (6) Could not resolve host: example.com
```

The same binary resolves and fetches on the host harness
(`tools/win32/bin/host curl.exe -sS http://example.com/` prints the page), so
the guest code and the ws2 shim are fine; the failure is device-only.

What is proven (2026-12-08 probe rounds):

* Clean HEAD build: 5 consecutive launches, force-stop between them, 5/5
  `curl: (6)`; the whole run lasts about 40 ms.
* curl's WS2_32 import of `getaddrinfo` is bound correctly
  (`bind key=ws2 slot=18 shim=getaddrinfo ... stub=0`), yet our
  `shim_ws2_getaddrinfo` is never entered.
* curl does create its resolver thread pool (`CreateThread start=0x140091300`
  twice) and the queue items are created and appended before the workers start.
* Instrumenting the pool take path shows the worker *does* see the queued item
  (`thrdq_item` head non-NULL, `fn_process` = 0x14004b540, not expired,
  `aborted` clear), and the worker sits between `thrdq_tpool_take` and the
  callback.
* Adding per-CS logging (probe 3) made the same run succeed and log the full
  chain `take -> release -> getaddrinfo(node=example.com, svc=80)`, i.e. the
  pass/fail is a timing window, not an argument or binding bug.  No crash
  buffer entry exists on the failing runs, so nothing faults.
* A cold start (first launch right after `adb install -r`) is a separate bug:
  it failed with `CURLE_FAILED_INIT` (2) until the Activity waited for the
  native side before dispatching intent work (commits `264663c`, `d5bc2b3`).
  Warm launches return `(6)`, not `(2)`.

Hypothesis: the main thread leaves its poll/teardown path before the worker has
finished the post-take processing, so curl's multi/shutdown destroys the
resolver pool under the worker; the worker then returns without ever calling
`getaddrinfo` and curl reports "could not resolve" instead of a crash.

Next experiment (no fix attempted yet): instrument our wait/close shims, not
curl's queue - log `WaitForSingleObject`/`WaitForMultipleObjects` return code
and actual elapsed time against the requested timeout, `CloseHandle` on the
synthetic handle table (does main close the worker's thread handle while the
worker is alive?), and `Curl_cond_signal`-style wakeups that find no waiter.
The probe build used for the last round is kept as
`%TEMP%\x86vrm\probe4c.apk` (not committed).  Everything else in this shim -
sqlite3 sessions, busybox/7zr/tar/sort/curl basics, real CRT/POSIX behaviour -
works on the emulator.