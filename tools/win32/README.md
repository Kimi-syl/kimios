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
| `missing_name.c` | An unknown kernel32 export (`CreateProcessA`) fails with a clear diagnostic. |

## Relationship to the Android build

Nothing here is Android specific. `host_main.c` and `android/jni/kimi_win32.c`
are the two thin entry points over the same `kimi_win32_run()` API declared in
`android/jni/win32/win32.h`; the JNI wrapper only adds Java string and file
handling around it.