# Windows (PE32+) compatibility layer

KimiOS can run real Windows console programs. A PE32+ x86_64 image is mapped
into the KimiOS process, its imports are resolved against a kernel32/msvcrt/UCRT
and ws2_32 shim, a TEB/PEB and a Windows command line are synthesized, and the
image entry point (the MinGW or MSVC CRT startup) is called directly on the host
CPU. On an x86_64 Android build this is the same "map and jump" trick already
used for musl ELF binaries; no emulation is involved.

Status: the loader and shims run every fixture in `tools/win32/fixtures`
correctly on an x86_64 Linux host (89/89 checks), including relocatable images
loaded away from their preferred base, CRT startup with real `argc`/`argv`,
environment inheritance, file I/O, directory enumeration, loopback TCP through
winsock, `getaddrinfo`, guest crashes contained by the loader, and clear
failures for images that import unsupported DLLs or exports.

Not a security boundary. Guest code executes in-process with the app's
privileges. The pointer validation described below catches accidental bad
pointers and malformed images; it does not stop hostile code.

## Running a Windows program

Three ways in, all of which end in the same `kimi_win32_run` call:

| How | What to type |
| --- | --- |
| KimiOS shell (Terminal app, `kimi>`) | `win32 app.exe [args]` or `wine app.exe` |
| Shell, by name | `hello.exe two words` — any command ending in `.exe` is routed to the Win32 loader |
| Android intent (automation) | `adb shell am start -n com.kimios.libos/.MainActivity --es w32 /data/user/0/com.kimios.libos/files/disk/apps/hello.exe --es wargs "one two" --es dest files/disk/tmp/win32_out.txt` |

The shell resolves a bare name against `/disk/apps/`, `/disk/`, and the Alpine
sysroot's `/usr/bin`; an absolute `/disk/...` path is used as it stands. Program
output arrives in `/disk/tmp/win32_out.txt` (the `dest` extra or `WIN32_OUT`
constant), which the shell then prints; a negative exit code is a
`KIMI_W32_ERR_*` loader error, so `[win32 error 8]` means "the guest crashed"
rather than "the program returned 8".

Staging a binary: `adb push app.exe /data/local/tmp/` then
`adb shell "run-as com.kimios.libos cp /data/local/tmp/app.exe files/disk/apps/"`
— the app's own `files/` directory is the only place it may read from.

The capture file is opened when the guest starts and flushed when it exits, so
an automation script that reads it the instant after `am start` sees an empty
file (or no file at all) even though the program is still running; wait for the
`KimiOS-guest: win32_run <exe> exit=<code>` log line, or a few seconds, before
reading it. Guest *arguments* are Windows paths: the layer maps `Z:` to the host
root and passes POSIX paths through unchanged, so on the device an argument like
`/disk/tmp/t_a.txt` means the device's own `/disk` (which does not exist), while
the app's disk directory is reachable as
`Z:\data\user\0\com.kimios.libos\files\disk\tmp\t_a.txt`.

Only one guest runs at a time: `kimi_win32_run` takes a process-wide lock,
because the loader context, the guest address space, the TEB and the CRT
stream table are all process globals. Android starts a thread per intent and
an intent is routinely delivered while an earlier guest is still running, so
without the lock the second run resets the first one's context and truncates
its capture file: the first program's writes land in the second program's
output and its own file stays empty even though it exited 0 (the host suite
reproduces this in `--concurrent` mode: 10 of 10 pairs fail un-serialized).

## Layout

| File | Role |
| --- | --- |
| `android/jni/win32/win32.h` | Public API: `kimi_win32_run()`, `kimi_win32_strerror()`, error codes. |
| `android/jni/win32/win32_internal.h` | Shared internal types: `kimi_w32_ctx`, `kimi_pe_image`, `kimi_file`, helper prototypes, `KIMI_WINAPI`. |
| `android/jni/win32/win32_util.c` | Context, error buffer, debug tracing, host/Windows path mapping, memory region registry and pointer validation, command line quoting/parsing, UTF-8/UTF-16, environment table, clocks. |
| `android/jni/win32/win32_pe.c` | PE32+ parser, mapper, relocation, per-section protection. |
| `android/jni/win32/win32_imports.c` | Import directory walk, name/ordinal resolution, module folding, missing-import diagnostics. |
| `android/jni/win32/win32_process.c` | Guest stack, TEB, PEB, LDR, process parameters, TLS block, signal containment, the jump into guest code. |
| `android/jni/win32/win32_kernel32.c` | kernel32 shims plus the guest heap (`kimi_heap_*`). |
| `android/jni/win32/win32_ws2.c` | ws2_32 (winsock) shims: sockets over host BSD sockets, select, WSA event objects, `getaddrinfo`, byte order. |
| `android/jni/win32/win32_msvcrt.c` | FILE\* emulation, stdio, CRT startup (`__getmainargs`, `_initterm`, `exit`), malloc, string helpers, `_beginthreadex`. |
| `android/jni/win32/win32_sync.c` | Guest threads (TEB/GS per thread), waits, events, SRW locks, condition variables, critical sections, `DuplicateHandle`, toolhelp snapshots. |
| `android/jni/win32/win32_kernel32_ext.c` | kernel32 breadth: `FormatMessageA`, `LocalAlloc` family, file times, `MoveFileExW`, `LoadLibraryEx`, module handles, `IdnTo*`, `VerSetConditionMask`/`VerifyVersionInfoW`, `PeekNamedPipe`, x64 unwind helpers. |
| `android/jni/win32/win32_ucrt.c` | UCRT-only surface: `_s` strings with the invalid-parameter handler, `onexit` tables, wide argv/environment, low-level `_read`/`_write`/`_wsopen_s`/`_stat64`, `fgets`, locale, `strftime`, `qsort`/`bsearch`. |
| `android/jni/win32/win32_bcrypt.c` | `BCryptGenRandom` over a real host CSPRNG. |
| `android/jni/win32/win32_unsupported.c` | Honest failure entries for `crypt32`, the security crypto API set, `iphlpapi` and `sspicli`. |
| `android/jni/win32/win32_printf.c` | Variadic ABI stubs and the `printf` family formatter. |
| `android/jni/win32/win32_shims.h` | The shim table (`KIMI_W32_SHIMS(X)`) and every `shim_*` prototype. |
| `android/jni/win32/win32_run.c` | The shared `kimi_win32_run()` pipeline. |
| `android/jni/kimi_win32.c` | JNI wrapper (Java strings, output file). |
| `android/java/com/kimios/libos/KimiWin32.java` | `public static native int run(String exe, String args, String outFile);` |
| `tools/win32/` | Host harness, fixtures, build and test scripts. |

Everything except the JNI wrapper is portable C11 with POSIX-only dependencies
(`mmap`, `mprotect`, `sigaction`, `sigsetjmp`, `clock_gettime`). There is no JNI
or Android header in `android/jni/win32/`.

## Pipeline

`kimi_win32_run(exe, argc, argv, out, err, errlen)`:

1. reset the context, initialize the environment snapshot from the host;
2. `kimi_pe_load` - validate and map the image;
3. `kimi_pe_relocate` - apply `IMAGE_REL_BASED_DIR64` fixups if the image is
   not at its preferred base;
4. `kimi_import_resolve` - resolve every imported symbol or fail with a list;
5. `kimi_pe_protect` - apply per-section page protections;
6. `kimi_process_setup` - guest stack, TEB/PEB/LDR/process parameters, TLS;
7. `kimi_import_attach` - the `DLL_PROCESS_ATTACH` step for each imported
   module (our attach hooks create the process heap, std handles and CRT
   streams, because the CRT startup calls into them immediately);
8. `kimi_crt_init` - allocate the guest `FILE` objects for stdin/stdout/stderr;
9. `kimi_process_enter` - install signal handlers, set `%gs` to the TEB, switch
   to the guest stack and call the entry point;
10. on return (or after a contained fault) tear everything down and return the
    guest exit code or a negative error code.

## PE loading

Validation before any mapping: `MZ`, `e_lfanew`, `PE\0\0`, machine
`IMAGE_FILE_MACHINE_AMD64` (0x8664), optional header magic `0x20B` (PE32+),
1..96 sections, sane `SizeOfHeaders` and section raw ranges inside the file.
Images that are DLLs or whose subsystem is not console (`IMAGE_SUBSYSTEM_WINDOWS_CUI`)
are rejected with `KIMI_W32_ERR_UNSUP`, since this layer provides no loader for
guest DLLs and no window machinery.

Mapping:

* the whole image is reserved with `MAP_PRIVATE|MAP_ANONYMOUS` at
  `ImageBase` (`MAP_FIXED_NOREPLACE` so a busy address range is an error, not
  silent corruption); when that fails the image is mapped anywhere and rebased;
* headers and section raw data are copied in, the virtual tail of every section
  stays zero-filled as required by `SizeOfImage`;
* the base is kept page aligned (`img->base`), so `img->delta` is exact;
* relocations: type 0 (padding) skipped, type 10 (`IMAGE_REL_BASED_DIR64`) adds
  the delta, type 3 (`IMAGE_REL_BASED_HIGHLOW`) also handled for robustness,
  anything else fails with `KIMI_W32_ERR_RELOC`. If the image has no relocations
  and cannot be mapped at its preferred base, the load fails with a clear
  message instead of running corrupt code;
* section protections are applied from `Characteristics` (execute -> `r-x`,
  write -> `rw`, both -> `rwx`), headers stay read-only;
* the static TLS directory is copied into a guest-allocated block (raw data plus
  zero fill), its index slot is set to 0, the callback array is run through the
  same attach hook, and `TEB+0x58` points at `TlsSlots[0]`.

Memory the guest allocates (`VirtualAlloc`, the heap, the stack, argv/env/TLS
blocks) is tracked in a fixed region registry so shims can validate guest
pointers cheaply and so `VirtualFree(MEM_RELEASE)` can find the mapping again.

## Imports

The import directory is walked descriptor by descriptor. Module names are folded
case-insensitively: `kernel32.dll` and `kernelbase.dll` -> `kernel32`,
`msvcrt.dll` -> `msvcrt`, `ucrtbase.dll` and every `api-ms-win-crt-*` -> `ucrt`,
`ws2_32.dll`/`wsock32.dll` and every `api-ms-win-core-winsock-*` -> `ws2`,
`bcrypt.dll` -> `bcrypt`, every `api-ms-win-security-cryptoapi-*` -> `cryptoapi`.
`crypt32`, `iphlpapi` and `sspicli` keep their own keys as well. Unrelated DLLs
are deliberately *not* folded: a program that imports `user32` is reported as
needing that DLL instead of being handed a kernel32 stand-in that cannot honour
the call. The crypto/network-interface modules *are* registered, because their
symbols must resolve for a real binary to load at all, but every entry point
fails with a documented status (see below) - they never return success.

Resolution is one pass: a missing module does not stop the walk. Every module
and every symbol the image needs is collected first, then the loader fails once
with `KIMI_W32_ERR_IMPORT` and a diagnostic that names all of them (up to 48
entries, plus a count of the rest), so a single run reveals the whole gap
instead of only the first missing import.

Each thunk is resolved by name (case-sensitive, like Windows) or by ordinal
(`IMAGE_ORDINAL_FLAG64`, looked up in the shim's ordinal table). The IAT slot is
patched with the shim address. If anything is missing, the message looks like:

```
3 unresolved imports (kernel32.dll!CreateProcessA, msvcrt.dll!__p__environ, ...):
  kernel32.dll!CreateProcessA
  ...
```

so a missing shim is always a diagnostic, never a crash at call time.

Data imports work too: the table entry for `_fmode`/`_commode`/`__initenv`
points at the address of a shim variable, which is exactly what a data import
expects.

## Guest process setup

* Stack: 1 MiB + one guard page; the guard page is `PROT_NONE` so a runaway
  guest gets a clean fault instead of corrupting host memory. The initial stack
  pointer is 16-byte aligned, has a zero return address at the entry `%rsp` and
  keeps 0x100 bytes of headroom below `StackBase`. The headroom is not optional:
  a Windows x64 callee owns the 32-byte shadow space above its caller's return
  address, so the first instructions of a guest (Windows 10 `sort.exe` does it
  in its CRT startup at `+0x114a`) store into `8/10h/18h/20h(%rsp)` of the
  frame they were called with. Starting the guest flush against the top of the
  mapping makes those stores fault where the page above the stack is unmapped
  (bionic: `Segmentation fault at 0x<stack top>`, `pc` inside the guest's CRT
  prologue) and silently corrupt the neighbouring mapping where something
  happens to be mapped there (glibc).
* TEB at `%gs:0` with the x64 layout the CRT reads: `ExceptionList` (0),
  `StackBase` 0x08, `StackLimit` 0x10, `Self` 0x30, `ClientId` pid/tid at
  0x40/0x48, `ThreadLocalStoragePointer` 0x58, `PEB` 0x60, `LastErrorValue` 0x68,
  `TlsSlots` at 0x1480.
* PEB: `ImageBaseAddress` 0x10, `Ldr` 0x18, `ProcessParameters` 0x20,
  `ProcessHeap` 0x30, `FastPebLock` 0x38, `NumberOfProcessors` 0xB8,
  `NumberOfHeaps`/`ProcessHeaps` 0xE8/0xF0, OS version fields (reported as
  Windows 10.0.19045) and `ImageSubsystem` 3.
* `RTL_USER_PROCESS_PARAMETERS` with Windows-form paths, a `UNICODE_STRING`
  command line, the image path, the current directory and a double-NUL
  environment block.
* A one-entry loader data table describing the executable, in all three LDR
  lists, with name, base, entry point and size.
* Command line: `GetCommandLineA()` returns the full Windows command line
  (`"C:\path\prog.exe" arg1 "arg 2"`), built by `kimi_build_cmdline` with
  Windows quoting; `kimi_split_cmdline` implements the inverse rules (backslash
  runs before a quote, doubled quotes, empty quoted arguments).
* `argv` for `main`: the CRT startup (`__getmainargs`/`_wgetmainargs`) fetches
  the same vector the host passed, with `argv[0]` set to the image path in Windows
  form (`Z:\home\...\prog.exe`), plus a
  guest-side copy in the loader arena. Guest `getenv` reads the host environment.

## ABI

Guest images are Windows x86_64 code, so every function the guest can call is
compiled with GCC's `ms_abi` attribute (`rcx/rdx/r8/r9`, 32-byte shadow space,
xmm6-xmm15 preserved). Everything internal stays SysV, so guest ABI problems
cannot leak into the rest of KimiOS.

Variadic Windows entry points cannot be written with C varargs: GCC's `ms_abi`
implementation does not build a usable `va_list` for them (it emits SysV
`va_start` machinery that is never initialized for the Windows register file).
They are therefore small assembly stubs in `win32_printf.c`:

```
movq %rcx, 8(%rsp)      ; spill integer/pointer arguments
movq %rdx, 16(%rsp)
movq %r8,  24(%rsp)
movq %r9,  32(%rsp)
leaq 8(%rsp), %rcx      ; flat argument window = Windows va_list
jmp  kimi_do_printf     ; fixed-arity C implementation
```

Because the spill lands in the caller's shadow space, the window is exactly the
layout the Windows x64 variadic ABI promises: slots 0..3 hold rcx..r9 and later
slots hold the stack arguments. The formatter (`win32_printf.c`) walks that
window slot by slot instead of using a host `va_list`, and doubles stored in a
slot are reinterpreted from their bits, which is also how Windows passes
floating point varargs (they are duplicated in the integer slot).

The same window is what a guest's own `va_list` points at, so
`vprintf`/`vsnprintf` shims can forward it directly.

Guest code is entered by an inline asm `call` in `call_guest`
(`win32_process.c`), so the asm names every register the Windows ABI treats as
volatile as clobbered: `rax` (the result), `rcx`, `rdx`, `rsi`, `rdi`,
`r8`-`r11`, `xmm0`-`xmm15` and the flags. Leaving them out is not a style
issue: the compiler kept the `kimi_w32_ctx *` live in `rcx` across the call,
so the first guest that returned from its entry point instead of calling
`ExitProcess` made the layer write through whatever the guest had left in
`rcx` (`Segmentation fault at 0xee5`, `pc` in `kimi_process_enter`). Guests
that `exit()` are invisible to this because they longjmp out of `call_guest`.

## kernel32 shims

Handles: `GetStdHandle` returns the handles recorded in the process context
(initially `-10/-11/-12`); `SetStdHandle` replaces one of them and
`GetStdHandle` reflects the change, so a guest can redirect its own stdout.
Real file, find and heap handles are guest-mapped descriptors validated by magic
and pointer check.

* Console: `WriteFile`, `WriteConsoleA/W`, `ReadFile`, `ReadConsoleA`,
  `GetConsoleMode`, `SetConsoleMode`, `GetConsoleOutputCP`, `SetConsoleOutputCP`,
  `GetFileType`, `FlushFileBuffers`, `SetConsoleCtrlHandler` (no-op),
  `GetConsoleScreenBufferInfo` (always fails with
  `ERROR_INVALID_HANDLE` - stdout is a redirected file, not a console, and
  callers such as `curl` correctly fall back to plain writes),
  `OutputDebugStringA`, `GetStartupInfoA/W`.
* Files: `CreateFileA/W`, `CloseHandle`, `SetFilePointer(Ex)`, `GetFileSize(Ex)`,
  `SetEndOfFile`, `DeleteFileA/W`, `MoveFileA`, `MoveFileExW` (`REPLACE_EXISTING`
  through `rename`, `COPY_ALLOWED` for cross-device moves, `ERROR_NOT_SAME_DEVICE`
  when a copy is not allowed, `DELAY_UNTIL_REBOOT` -> `ERROR_CALL_NOT_IMPLEMENTED`),
  `CopyFileA`, `CreateDirectoryA`, `RemoveDirectoryA`, `GetCurrentDirectoryA`,
  `SetCurrentDirectoryA`, `GetFileAttributesA`, `GetFullPathNameA/W`,
  `SetFileTime` (host `futimens`; creation time is ignored), `SystemTimeToFileTime`.
  `FindFirstFileW`/`FindNextFileW`/`FindClose` (real host directory enumeration
  filling `WIN32_FIND_DATAW`, case-insensitive `*`/`?` matching, `"."`/`".."`
  skipped, `ERROR_FILE_NOT_FOUND` when nothing matches),
  `GetFileTime` (host `st_ctime`/`st_atime`/`st_mtime` as FILETIMEs),
  `SearchPathW` (guest cwd first, then the explicit path argument or host
  `PATH`, appending the extension only when the name has none).
  `CONOUT$`/`CON` map to the console, `NUL` to `/dev/null`, everything else
  through the drive-letter/path mapper.
* Process: `ExitProcess`, `TerminateProcess`,
  `GetCurrentProcess`, `GetCurrentThread`, `GetCurrentProcessId`,
  `GetCurrentThreadId`, `GetLastError`/`SetLastError`, `IsDebuggerPresent`,
  `GetCommandLineA/W`, `GetEnvironmentVariableA`, `GetEnvironmentStrings(A/W)`,
  `FreeEnvironmentStrings*`, `GetACP`/`GetOEMCP`/`GetCPInfo`,
  `GetSystemInfo`, `GetSystemTimeAsFileTime`, `GetSystemTime`, `GetLocalTime`,
  `GetTickCount(64)`, `QueryPerformanceCounter/Frequency`, `Sleep`,
  `GetVersion`, `GetVersionExA`, `VerSetConditionMask`, `VerifyVersionInfoW`
  (Windows 10 build 19045 x64 identity, consistent with `GetVersionExA`),
  `GetModuleFileNameA/W`, `GetModuleHandleA/W`, `GetModuleHandleExA/W`,
  `GetProcAddress`, `LoadLibraryA`, `LoadLibraryExA/W`, `FreeLibrary`,
  `MultiByteToWideChar`, `WideCharToMultiByte`, `IdnToAscii`, `IdnToUnicode`
  (ASCII-only identity, `ERROR_INVALID_PARAMETER` otherwise),
  `IsProcessorFeaturePresent`, `IsDBCSLeadByteEx`,
  `lstrlenA/W`, `lstrcpyA`, `lstrcmp(i)A`.
* Diagnostics: `FormatMessageA` (system table for the common Win32 codes,
  `FORMAT_MESSAGE_ALLOCATE_BUFFER`, `%1`..`%9` insertion, `FROM_STRING`;
  `FROM_HMODULE` is `ERROR_CALL_NOT_IMPLEMENTED`), `LocalAlloc`/`LocalFree`/
  `LocalReAlloc`/`LocalSize`/`LocalCompact`.
* Threads and waits: `CreateThread`, `ExitThread`, `GetExitCodeThread`,
  `WaitForSingleObject(Ex)`, `WaitForMultipleObjects` (WAIT_ALL, index
  `WAIT_OBJECT_0+n`, `WAIT_TIMEOUT`), `SleepEx` (the alertable flag is accepted
  but nothing is ever delivered), `CreateEventA/W`, `SetEvent`, `ResetEvent`,
  `DuplicateHandle` (refcounted, `DUPLICATE_CLOSE_SOURCE` honoured).
* Locks: `InitializeCriticalSection(Ex|AndSpinCount)`, `Enter`/`Leave`/
  `TryEnter`/`Delete`, `InitializeSRWLock`, `Acquire`/`ReleaseSRWLockExclusive`,
  `Acquire`/`ReleaseSRWLockShared`, `TryAcquireSRWLock*`,
  `InitializeConditionVariable`, `SleepConditionVariableCS/SRW`,
  `WakeConditionVariable`, `WakeAllConditionVariable`.
* Toolhelp: `CreateToolhelp32Snapshot` (`TH32CS_SNAPMODULE` of the current
  process), `Module32FirstW`/`Module32NextW` (the exe plus the shimmed modules),
  `Process32FirstW`/`Process32NextW` (one entry: the current process).
* TLS: `TlsAlloc`/`TlsFree`/`TlsGetValue`/`TlsSetValue` (64 slots in the current
  thread's TEB), `InitializeSListHead`.
* Exception plumbing: `SetUnhandledExceptionFilter`, `UnhandledExceptionFilter`,
  `RaiseException`, `RtlCaptureContext`, `RtlLookupFunctionEntry`,
  `RtlVirtualUnwind`, `RtlUnwindEx` (leaf-frame unwinding only).
* Memory: `VirtualAlloc`/`VirtualFree`/`VirtualProtect`/`VirtualQuery`,
  `HeapCreate`/`HeapDestroy`/`HeapAlloc`/`HeapFree`/`HeapReAlloc`/`HeapSize`/
  `GetProcessHeap`.
`TryEnter`/`Delete` are in the threads and locks group below, and the
  `Interlocked*` family (`Increment`/`Decrement`/`Exchange`/`CompareExchange`/
  `ExchangeAdd`) plus `EncodePointer`/`DecodePointer` stay here.

`GetProcAddress` only knows the shim table and the synthetic module handles that
`GetModuleHandle`/`LoadLibraryEx` can return (kernel32, msvcrt, ucrt, ws2,
bcrypt); `LoadLibraryExW` does not load guest DLLs, it only maps module names to
those handles and fails unknown names with `ERROR_MOD_NOT_FOUND`.

## msvcrt / UCRT shims

`FILE*` is not a host `FILE*`. Every guest stream is a `kimi_file` allocated in
the loader arena, with a magic number, an underlying host `FILE*`, error/EOF
flags and an ungetc byte; `__acrt_iob_func(1)` and `__iob_func()` return the
guest-visible stdin/stdout/stderr wrappers. Writes to the standard streams are
routed to the host `FILE *out` the caller supplied, so guest stdout and stderr
both end up in one captured file, in order.

* stdio: `fopen`, `fclose`, `fread`, `fwrite`, `fputc`, `putchar`, `fgetc`,
  `getchar`, `ungetc`, `puts`, `fputs`, `fflush`, `fseek`, `_fseeki64`, `ftell`,
  `_ftelli64`, `rewind`, `feof`, `ferror`, `clearerr`, `setvbuf`, `setbuf`,
  `_fileno`, `_setmode`, `_isatty`, `_get_osfhandle`, `_commit`, `remove`,
  `rename`, `tmpnam`, `perror`.
* formatted output: `printf`, `fprintf`, `sprintf`, `snprintf`, `_snprintf`,
  `vprintf`, `vfprintf`, `vsprintf`, `vsnprintf`, `_vsnprintf`,
  `__stdio_common_vfprintf`, `__stdio_common_vsprintf`. Conversions: `%d %i %u
  %o %x %X %c %C %s %S %p %f %F %e %E %g %G %a %A %n %%`, flags `- + 0 # space`,
  width, `*`, precision, and the length modifiers `h hh l ll L z j t w I32 I64`.
  `%p` follows MSVC (16 uppercase hex digits, no `0x`); `%ls`/`%s` accept wide
  and narrow strings respectively.
* CRT startup: `__getmainargs`, `__wgetmainargs`, `_initterm`, `_initterm_e`,
  `__set_app_type`, `_set_app_type`, `__setusermatherr`, `_configthreadlocale`,
  `_set_fmode`, `_get_fmode`, `__p__fmode`, `__p__commode`, `_controlfp`,
  `_controlfp_s`, `__control87_2`, `_errno`, `__p___argc`, `__p___argv`,
  `__p___wargv`, `_get_initial_narrow_environment`,
  `_get_initial_wide_environment`, `_configure_narrow_argv`,
  `_initialize_narrow_environment`, `_amsg_exit`, `_cexit`, `exit`, `_exit`, `atexit`, `_onexit`,
  `_crt_atexit`, `_crt_at_quick_exit`, `_register_onexit_function`,
  `abort`.
* runtime support: `malloc`/`calloc`/`realloc`/`free`/`_aligned_malloc`/
  `_aligned_free` (all on the guest heap), `memcpy`/`memmove`/`memset`/`memcmp`/
  `strcmp`/`strncmp`/`strcpy`/`strncpy`/`strcat`/`strchr`/`strrchr`/`strstr`/
  `strlen`/`strerror`/`strdup`/`atoi`/`atol`/`_atoi64`/`atof`/`toupper`/
  `tolower`/`wcslen`, `getenv`/`_putenv`, `time`/`_time64`/`clock`, `_getpid`,
  `_sleep`, `localeconv`, `signal`/`raise`, `_lock`/`_unlock`,
  `___lc_codepage_func`, `___mb_cur_max_func`, `__C_specific_handler`,
  `__CxxFrameHandler3`, data symbols `_fmode`, `_commode`, `__initenv`.

Semantics are Windows's, not the host's: `long` is 32-bit, `wchar_t` is 16-bit,
`%s` in the wide `wprintf` family is wide, text files are opened in binary
translation-free mode, and the CRT's `errno` lives in a guest-visible int.

`win32_ucrt.c` fills the UCRT-only surface that MSVC-linked console software
imports directly:

* `_s` strings (`strcpy_s`, `strncpy_s`, `wcscpy_s`, `wcsncpy_s`, `strerror_s`)
  validate their arguments, call the handler installed with
  `_set_invalid_parameter_handler` (the default terminates, as documented), clear
  the destination and return `EINVAL`/`ERANGE` with `errno` set;
* `__initialize_onexit_table`/`_register_onexit_function`/`_execute_onexit_table`
  keep real tables in guest memory and run them in reverse order at exit;
  `_register_thread_local_exe_atexit_callback` callbacks run when their thread
  exits;
* `_configure_wide_argv`, `_initialize_wide_environment`,
  `_get_initial_wide_environment`, `_c_exit`, `_seh_filter_exe` (returns
  `EXCEPTION_CONTINUE_SEARCH`), `terminate`, `_set_new_mode`;
* `_read`/`_write`/`_close`/`_lseeki64`/`_fstat64`/`_wstat64`/`_wsopen_s`/
  `_wfsopen`/`_wfreopen_s`/`_fdopen`/`_unlink`/`_mkdir`/`_fullpath` over the same
  `kimi_file` objects and host filesystem;
* `fgets`, `getc`, `_getch`, `setlocale`, `strftime`, `_time64`,
  `_localtime64_s`/`_gmtime64_s`, `qsort` (in-place heapsort) and `bsearch`.

The `onexit` table runs when `exit`/`_cexit` is reached, and the loader's
teardown runs it again for tables registered but never executed, so handlers are
not silently lost when a guest returns from `main`.

## ws2_32 shims

Winsock lives in its own module, `win32_ws2.c`, and is registered in the shim
table under the key `ws2`. `ws2_32.dll`, `wsock32.dll` and every
`api-ms-win-core-winsock-*` API set fold onto it in `kimi_module_key`; winsock
symbols are never added to the kernel32 table. Both name and ordinal lookups
work.

Ordinal table (the real export ordinals of Microsoft's `ws2_32.dll`; the API-set
names are aliases for the same functions):

| Ordinal | Function | Ordinal | Function |
| --- | --- | --- | --- |
| 1 | `accept` | 13 | `listen` |
| 2 | `bind` | 14 | `ntohl` |
| 3 | `closesocket` | 15 | `ntohs` |
| 4 | `connect` | 16 | `recv` |
| 5 | `getpeername` | 17 | `recvfrom` |
| 6 | `getsockname` | 18 | `select` |
| 7 | `getsockopt` | 19 | `send` |
| 8 | `htonl` | 20 | `sendto` |
| 9 | `htons` | 21 | `setsockopt` |
| 10 | `ioctlsocket` | 22 | `shutdown` |
| 11 | `inet_addr` | 23 | `socket` |
| 12 | `inet_ntoa` | 57 | `gethostname` |

plus 111 `WSAGetLastError`, 112 `WSASetLastError`, 115 `WSAStartup`,
116 `WSACleanup`, 151 `__WSAFDIsSet`. `WSAIoctl`, `WSAEnumNetworkEvents`,
`WSAWaitForMultipleEvents`, `WSAResetEvent`, `WSAEventSelect`, `WSACreateEvent`,
`WSACloseEvent`, `getaddrinfo` and `freeaddrinfo` are name-only imports (they do
not have ordinals in the real DLL's low range).

Sockets are opaque 64-bit handles (`WS2_SOCK_BASE + slot`) mapped to host BSD
file descriptors; guest code never sees a host fd, and `kimi_ptr_ok` never has to
accept one. `WSAStartup` refcounts and fills a genuine 408-byte `WSADATA`
(`wVersion`, `wHighVersion`, description, status, `iMaxSockets`, `iMaxUdpDg`,
`lpVendorInfo`); socket calls before startup fail with
`WSANOTINITIALISED`. `AF_INET`/`AF_INET6`, `SOCK_STREAM`/`SOCK_DGRAM`, bind,
listen, accept, connect, send/recv/sendto/recvfrom, shutdown, closesocket,
getsockname/getpeername, `htons`/`htonl`/`ntohs`/`ntohl`, `inet_addr`/
`inet_ntoa` and `gethostname` are real host calls; `connect` that would block
returns `WSAEWOULDBLOCK` and later reports writability through
`select`/`WSAEventSelect`.

`select` copies the Windows `fd_set` layout (`u_int fd_count`, padding, then
`SOCKET fd_array[]`) and polls `POLLIN`/`POLLOUT`, reporting `POLLERR`/`POLLHUP`
in the read set. `ioctlsocket` answers `FIONBIO` and `FIONREAD`; anything else
returns `WSAENOTSUP`. `getsockopt`/`setsockopt` handle `SO_ERROR`,
`SO_REUSEADDR`, `SO_KEEPALIVE`, `SO_BROADCAST`, `SO_SNDBUF`, `SO_RCVBUF`,
`SO_TYPE` and `TCP_NODELAY`; unsupported *gets* fail with `WSAENOPROTOOPT` and
unsupported *sets* are accepted as no-ops, which is what callers expect from a
tuning option the host ignores.

`WSAEventSelect`/`WSACreateEvent`/`WSAResetEvent`/`WSAEnumNetworkEvents`/
`WSAWaitForMultipleEvents` use real event objects backed by non-blocking pipes,
not staged success: `WSAEnumNetworkEvents` polls the socket without blocking,
fills `NETWORK_EVENTS` (`lNetworkEvents`, `iErrorCode[FD_*_BIT]`), records
connect completion once, and drains the event; `WSAWaitForMultipleEvents` polls
the pipes and returns `WAIT_OBJECT_0 + index`, `WAIT_TIMEOUT` (258) or
`WSA_INVALID_HANDLE`. `WSAIoctl` answers only `FIONREAD`/`FIONBIO` and returns
`WSAENOTSUP` for every other control code, so a caller sees an honest failure
instead of a fake success that makes it spin.

`getaddrinfo`/`freeaddrinfo` return the Windows `ADDRINFOA` layout (`ai_flags`,
`ai_family`, `ai_socktype`, `ai_protocol`, 8-byte `ai_addrlen`, `ai_canonname`,
`ai_addr`, `ai_next`) with `AF_INET`/`AF_INET6` sockaddrs, using the host
resolver. Errors are mapped from `errno` to WSA codes (`WSAEWOULDBLOCK`,
`WSAEINPROGRESS`, `WSAEALREADY`, `WSAENOTSOCK`, `WSAEADDRINUSE`,
`WSAECONNRESET`, `WSAENOTCONN`, `WSAETIMEDOUT`, ...), stored per process in
`kimi_w32_ctx.wsa_last_error`. `kimi_ws2_attach`/`kimi_ws2_term` bracket a guest
run: sockets and event pipes are host resources, not guest memory, so they are
closed even when the image fails to load.

## Threads, waits and locks

`CreateThread` starts a real host thread with its own TEB and installs it as the
thread's `%gs` base, so `fs:[0]`, `TlsGetValue` and `GetLastError` are per
thread. Guest handles for threads, events and toolhelp snapshots live in a fixed
table at `0x20000000`, are reference counted, and `DuplicateHandle` duplicates
them by bumping the count (`DUPLICATE_CLOSE_SOURCE` closes the source).
`GetExitCodeThread` reports the guest function's return value, and
`WaitForSingleObject(Ex)`/`WaitForMultipleObjects` wait on the same objects,
reporting `WAIT_OBJECT_0+n`, `WAIT_TIMEOUT` and `WAIT_ALL` correctly.

Waits use one global mutex and one condition variable: any state change
broadcasts, so a waiter cannot miss a wakeup at the cost of waking all waiters.
`SRWLOCK` and `CONDITION_VARIABLE` are 8 guest bytes with no documented layout,
so they are used purely as keys into an out-of-line table; recursive exclusive
acquisition, shared acquisition and `TryAcquire*` are tracked there.
`CRITICAL_SECTION` is 40 guest bytes but the recursive mutex lives out of line
too, with the documented debug fields (`LockCount`, `RecursionCount`,
`OwningThread`, `SpinCount`) maintained. The alertable flag of `SleepEx` and
`WaitForSingleObjectEx` is accepted but nothing is ever delivered, and named
kernel objects are not supported (`CreateEventW` with a name returns
`ERROR_CALL_NOT_IMPLEMENTED` rather than inventing a namespace). `ExitProcess`
from a worker thread records the exit code and unwinds the main thread, but
still-running worker threads are detached after a bounded grace period rather
than forcefully killed.

## bcrypt and honest-failure modules

`BCryptGenRandom` is real: it reads host kernel entropy (`getrandom`, falling
back to `/dev/urandom`), accepts a NULL algorithm handle with
`BCRYPT_USE_SYSTEM_PREFERRED_RNG`, and returns `STATUS_INVALID_PARAMETER` for bad
buffers, bad flags or entropy failure. It lives under the `bcrypt` module key,
never folded into kernel32.

`crypt32`, the `api-ms-win-security-cryptoapi-*` API set, `iphlpapi` and
`sspicli` exist as modules so that binaries importing them load, but every entry
point fails honestly: pointer-returning functions return NULL (including
`InitSecurityInterfaceW`, so there is no SSPI package table to call), and
BOOL/DWORD functions return 0 with `ERROR_CALL_NOT_IMPLEMENTED` as the last
error. Nothing in this group can report success.

Concretely, the Windows 11 `curl.exe` (196 named imports) loads completely and
starts; its Schannel backend then refuses to initialise because
`InitSecurityInterfaceW` returned NULL, and curl prints `curl: error
initializing curl library` instead of the layer pretending a TLS stack exists.
Certificate stores, certificate chains, LDAP and adapter enumeration are absent
for the same reason.

## Error contract

`kimi_win32_run` returns the guest exit code (`>= 0`) or one of

| Code | Value | Meaning |
| --- | --- | --- |
| `KIMI_W32_ERR_ARG` | -1 | bad caller arguments |
| `KIMI_W32_ERR_IO` | -2 | image could not be read |
| `KIMI_W32_ERR_FORMAT` | -3 | not a valid PE32+ x86_64 image |
| `KIMI_W32_ERR_MAP` | -4 | mapping the image or process memory failed |
| `KIMI_W32_ERR_RELOC` | -5 | relocations missing or unsupported |
| `KIMI_W32_ERR_IMPORT` | -6 | unresolved imports (message lists them) |
| `KIMI_W32_ERR_SETUP` | -7 | TEB/PEB/stack setup failed |
| `KIMI_W32_ERR_CRASH` | -8 | guest took a CPU fault (message has signal, address, pc) |
| `KIMI_W32_ERR_UNSUP` | -9 | unsupported image feature (DLL, GUI, other arch) |

Every failure also fills the caller's `err` buffer with a human readable,
single-purpose message. `KIMI_W32_ERR_CRASH` messages look like

```
guest crashed on Segmentation fault (11) at address 0x0 (pc 0x140001234)
```

Crash containment: around the guest call the layer installs `SIGSEGV`, `SIGBUS`,
`SIGILL`, `SIGFPE` and `SIGABRT` handlers on an alternate signal stack, with a
`sigsetjmp` landing pad. A fault inside guest code records the signal, faulting
address and `RIP`, restores `%gs`, and returns `KIMI_W32_ERR_CRASH`; faults
outside the guest call are passed to the previous handler. `ExitProcess`,
`exit` and `abort` unwind through the same landing pad, so a guest can never
return into the host's call stack.

Pointer validation: guest-provided pointers are checked for non-NULL,
non-overflowing, below the user/kernel split and inside a registered region
before they are written through (shims validate before they write output
buffers); strings are bounded. This is deliberately minimal - document any new
shim's assumptions - and it is not a security boundary.

## JNI integration

Native symbol (already implemented in `android/jni/kimi_win32.c`):

```c
JNIEXPORT jint JNICALL
Java_com_kimios_libos_KimiWin32_run(JNIEnv *env, jclass cls, jstring jexe,
                                    jstring jargs, jstring joutFile);
```

Java declaration (`android/java/com/kimios/libos/KimiWin32.java`):

```java
public static native int run(String exe, String args, String outFile);
```

Method descriptor: `(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I`.

The one-line registration to add to the Lead's JNI registration table:

```c
{"run", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I",
 (void *)Java_com_kimios_libos_KimiWin32_run},
```

i.e. in an existing `JNINativeMethod[]` for `com/kimios/libos/KimiWin32`,
followed by the usual `(*env)->RegisterNatives(env, cls, methods, count)`. The
symbol is not `static` and is exported, so the registration table can also be
omitted entirely when the class is loaded against the same shared object.

Build wiring (Lead's files): compile `android/jni/win32/*.c` and
`android/jni/kimi_win32.c` into the existing `libkimi.so`, with C11 and the
usual Android `-fPIC`; add `KimiWin32.java` to the Java sources. No new
dependency, no Android-specific header appears in the portable core.

Calling convention: `args` is a Windows command line fragment (quoted arguments
are parsed with Windows rules), `outFile` receives guest stdout and stderr, and
the return value is the guest exit code or a negative error code.

## Testing

See `tools/win32/README.md`. In short, on an x86_64 Linux box with
`mingw64-gcc`:

```
tools/win32/run_host_tests.sh
```

builds `bin/host` from the same core, cross builds the fixtures with
`x86_64-w64-mingw32-gcc`, and asserts output plus exit codes for 31 test groups
(72 checks) covering hello, hello with relocations, arguments, exit codes, guest
files, kernel32 file/console APIs, directory enumeration, raw
`GetCommandLineA`/`WriteFile`, the printf formatter, CRT startup with `atexit`
and `getenv`, heap/VirtualAlloc/time, a loopback TCP echo of 64 KiB across
`send`/`recv`/`select`/`ioctlsocket`, `getaddrinfo`, a winsock import resolved
purely by ordinal, `SetStdHandle`/`GetStdHandle`, a guest `SIGSEGV`, both
missing-import diagnostics, two threads incrementing one interlocked counter,
`WaitForMultipleObjects` ordering/`WAIT_ALL`/timeout and auto-reset events, SRW
locks with a condition variable, reverse-order `atexit`, `_s` overrun rejection
with handler and `errno`, `FormatMessageA` on a system error plus `LocalFree`,
`BCryptGenRandom` distinct outputs, `MoveFileExW` replace/`ERROR_ALREADY_EXISTS`,
`LoadLibraryExW` known/unknown modules, and toolhelp module enumeration.
`KIMI_WIN32_BLOCK_BASE=1` forces the rebase path; `KIMI_WIN32_DEBUG=1` traces the
loader.

## Limitations

* **AArch64 hosts are not supported.** The loader jumps straight into x86_64
  code, which only works when KimiOS itself runs as an x86_64 process (the
  current emulator builds). On ARM devices this needs an x86_64 interpreter or
  JIT; the loader returns `KIMI_W32_ERR_UNSUP` there instead of crashing.
* One guest at a time: the loader keeps its state in a single process-wide
  context, so `kimi_win32_run` is not reentrant. Serialize calls from Java.
* No guest DLL loading: imports must come from kernel32/msvcrt/UCRT/ws2/bcrypt,
  and `LoadLibraryExA/W` only resolves those synthetic handles.
* Winsock covers the blocking BSD-usable surface. There is no `WSAAsyncSelect`,
  no overlapped I/O or completion ports, no `WSARecv`/`WSASend` scatter-gather,
  no raw sockets and no IPv6 socket-option tuning beyond what the host passes
  through; `WSAIoctl` returns `WSAENOTSUP` for anything except `FIONBIO` and
  `FIONREAD`. `select` is limited to 64 sockets per set, like the Windows one.
* No threads are created on behalf of guest DLLs and there is no thread
  suspension (`CREATE_SUSPENDED` fails with `ERROR_CALL_NOT_IMPLEMENTED`), no
  `SetThreadContext`, no fibers and no thread pooling. `ExitProcess` from a
  worker thread cannot forcibly terminate other workers; they are detached
  after a bounded grace period. Named kernel objects (events, mutexes,
  semaphores) are not implemented.
* No SEH or C++ exceptions: `__C_specific_handler` reports "continue search",
  `RtlLookupFunctionEntry` returns NULL (no `.pdata` parsing), `RtlVirtualUnwind`
  unwinds a leaf frame only and `RtlUnwindEx` performs just the terminal restore.
  A MinGW program that relies on `__try/__except` will not recover; a C++
  program that throws is unsupported.
* No GUI subsystem, no window APIs, no `user32`/`gdi32`; the loader rejects
  non-console subsystems up front.
* No `CreateProcess`/`ShellExecute`, no pipes or console redirection objects
  (`PeekNamedPipe` reports `ERROR_INVALID_HANDLE` for every handle this layer
  creates), no handle inheritance.
* No TLS, no certificate store and no certificate-chain validation: `crypt32`,
  the security crypto API set, `iphlpapi` and `sspicli` resolve their names but
  fail with `ERROR_CALL_NOT_IMPLEMENTED` (or NULL). A TLS client such as
  `curl.exe` can load and reach its own error path, not a fake session.
* Toolhelp module enumeration is synthetic: it lists the exe and only the shimmed
  modules, with fabricated base addresses and a fixed `System32` path, because
  there is no real module list. Snapshot process enumeration returns just the
  current process.
* Static TLS index 0 only (no `TlsAlloc` for the image's own TLS via PE TLS
  directory indices beyond the first slot); `TlsAlloc` slots work for
  `TlsGetValue`/`TlsSetValue`.
* Only x86_64 PE32+; 32-bit PE (WOW64) and ARM64 images are rejected.
* Malformed-but-mappable images can still corrupt the process once guest code
  runs: this layer is a compatibility shim, not a sandbox.
* Debugging aids are minimal: `KIMI_WIN32_DEBUG=1` traces loader steps; there
  is no guest debugger, no symbolization of guest addresses.