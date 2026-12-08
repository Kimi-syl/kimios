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
| `KIMI_WIN32_DEBUG=1` | Enables the core's debug tracing on stderr (`[win32] ...`). |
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
| `tty.c` | `_isatty()` answers 0 for capture files, sockets and pipes, and 1 only for a real console — captured `ls` must not carry ANSI escapes. |
| `env_clear.c` | `_putenv("NAME=")` deletes the variable and the `_environ` data export follows the change (the shell's unsetenv loop). |
| `shared_map.c` | A named `CreateFileMappingA` object is genuinely shared: the main thread writes, a second thread reads through its own handle, and `OpenFileMappingA` by name attaches to the same bytes. |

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
  `putenv/malloc/free` — that was the `sh -c "cmd"` hang.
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
* `cmd1 | cmd2` still crashes: busybox forks even for two applets, and before
  any `CreateProcessA` call it reads its own image
  (`GetModuleFileNameA`/`CreateFileA`/`GetCompressedFileSizeA`) to hand to the
  child, then dies at address 0 — guest process creation is still missing
  (step 2 below is designed but not started).

## Plan: guest process creation (not started)

`cmd1 | cmd2` needs a real guest process, not just the mapping layer.  The
design, in the order it has to be built:

1. Make the context per-thread instead of global: `kimi_ctx()` currently
   returns one `kimi_w32_ctx`, so a child must run with a thread-local pointer
   and its own guest arena/stack/image base.
2. Replace the single `g_run_lock` with a per-context lock, and install
   `pthread_atfork` handlers (child path re-initialises the lock) so a fork
   that happens while the parent holds it cannot deadlock.
3. `CreateProcessA(file, cmdline, ..., si)` forks: the child (a) `dup2`s the
   inherited standard handles into 0/1/2, (b) calls `kimi_win32_run()` on the
   loaded image rather than `_exit`, (c) `_exit(rc)` with the guest exit code.
   The parent returns a handle wrapping the pid; `WaitForSingleObject`,
   `GetExitCodeProcess` and `CloseHandle` understand that kind (a `kimi_object`
   with a new "process" kind, or a plain `waitpid` in the wait path).
4. `_spawnve` and busybox's `CreateFileMapping` handshake ride on the same
   path, which is why the shared mapping had to come first.

Acceptance: `busybox sh -c "busybox echo hi"` produces captured output and
`busybox sh -c "echo hi | wc -c"` prints `3`.  Until this exists the only
supported pipeline shape is host `<`/`>` redirection and
`host_stdout | busybox wc -c` (guest stdin from the parent host process).

## Relationship to the Android build

Nothing here is Android specific. `host_main.c` and `android/jni/kimi_win32.c`
are the two thin entry points over the same `kimi_win32_run()` API declared in
`android/jni/win32/win32.h`; the JNI wrapper only adds Java string and file
handling around it.