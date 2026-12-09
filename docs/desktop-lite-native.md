# Desktop Lite, natively — running Linux binaries on the libOS

**Status: working on Android (aarch64 device) and on x86_64 Linux hosts.**
CPython 3.14 and Node.js 24 (Alpine, dynamically linked against musl) execute at
native speed inside the KimiOS Android app on the real device kernel. The same
loader now also runs **x86_64** guest binaries, with either **musl** (static and
dynamic) or **glibc** (static, dynamic, non-PIE, TLS, threads, `dlopen`), and the
program interpreter is taken from `PT_INTERP` instead of being hard-coded. This
is the Desktop Lite goal — run standard Linux binaries on a phone — achieved the
efficient way: no QEMU, no syscall emulation.

Guest architecture must equal host architecture: an `aarch64` build runs only
`aarch64` ELFs, an `x86_64` build only `x86_64` ELFs (§4.3). The APK's
`libkimios.so` contains one loader per ABI; Android installs the matching one.

This document explains the design, the three platform mitigations that make it
work, the subtle bionic signal-delivery bug that blocked Node, the arch-generic
loader and the sysroot/interpreter rules, and how to build, deploy and verify it.

---

## 1. The key insight: Android already is a Linux kernel

The bare-metal/QEMU path (`src/linux.rs`, `src/elf.rs`) had to *emulate* the
Linux ABI: translate every `svc #0` into kernel services, and reimplement
threads, futex, epoll, sockets, `mprotect`, `dlopen`, `/proc` from scratch. That
is a large surface and the reason Node was far from running under QEMU.

On the **library-OS** the host is different. An Android app runs on a real
**Linux kernel of its own architecture** — `aarch64` on a phone, `x86_64` in the
x86_64 emulator build. A guest ELF issues ordinary Linux syscalls (`svc #0` on
aarch64, `syscall` on x86_64) — and the Android kernel services them **natively**.
So instead of emulating the ABI we only need to *load* the binary and *jump* to
it; the kernel provides everything else:

| Need | QEMU path | Android libOS path |
|---|---|---|
| threads / `clone` / `futex` | implement in kernel | native |
| `epoll` / `eventfd` / `pipe2` | implement | native |
| sockets | implement | native (app `INTERNET`) |
| `mmap` / `mprotect` (JIT) | partial | native |
| `dlopen` (C extensions) | musl ldso + file mmap | native |
| `/proc/self/exe`, `/proc/self/maps` | absent | native |
| filesystem inode limit | KimiFS 64 inodes | host sandbox FS (no limit) |

The remaining work is **plumbing, not OS subsystems**: an ELF loader, a startup
stack/auxv, and three Android-specific mitigations (§3).

## 2. Architecture

```
Java Activity (MainActivity)
  └─ KimiGuest.run(which, arg)            builds argv/envp for python/node/hello
      └─ KimiBridge.nativeRunElf(...)     JNI
          └─ kimi_guest_spawn()           C, android/jni/kimi_elf.c
              ├─ pipe2 x2 (stdin, stdout+stderr)
              ├─ fork()
              │   └─ CHILD (raw syscalls only — fork-safe, no malloc/stdio):
              │       ├─ dup2 pipes onto 0/1/2; close inherited fds 3..1024
              │       ├─ install_sigsys_shim()      (§3.1, raw rt_sigaction)
              │       ├─ chdir(sysroot)
              │       ├─ kimi_elf_load()            exe + PT_INTERP (§4)
              │       └─ kimi_elf_enter()           sp <- guest stack; jump to interp
              │           └─ guest runs: real syscalls → Android kernel
              │               exit_group → kills ONLY the child
              └─ PARENT:
                  ├─ stdout reader pthread → logcat (tag KimiOS-guest)
                  └─ wait4(child) → exit code
```

### Why a forked child (not an in-process thread)

Running the guest on a sacrificial pthread inside the app process would also
work for loading, but three problems disappear with `fork()`:

1. **`exit_group`.** musl `exit()` ends in `SYS_exit_group`, which kills the
   *whole process*. In a child it kills only the guest; the app survives and
   reaps with `wait4`. In-process would need a seccomp `ERRNO` shim for
   `exit_group` plus sibling-thread teardown.
2. **TLS / `TPIDR_EL0`.** musl hijacks the thread pointer early
   (`__set_thread_area` → `msr tpidr_el0`). In a child there is no live bionic
   TLS to corrupt. (This same register is at the heart of the Node bug in §5.)
3. **V8 signal handlers.** Node/V8 installs a `SIGSEGV` handler for wasm traps
   via `rt_sigaction`, which would clobber ART's fault handler in a shared
   process. A child has no live ART to break.

`fork()` is allowed for Android apps: bionic implements it as
`clone(CLONE_CHILD_SETTID|CLONE_CHILD_CLEARTID|SIGCHLD)`, and `clone` is in the
app seccomp allowlist. Between `fork()` and guest entry the child uses **raw
syscalls only** (no bionic `malloc`/`stdio`), which is the multithreaded-fork
safety rule.

## 3. The three mandatory platform mitigations

### 3.1 SIGSYS → ENOSYS shim (Node dies without it)

Android's app zygote installs a seccomp-bpf **allowlist**. Blocked syscalls are
answered with `SECCOMP_RET_TRAP` → **SIGSYS → process death**, *not* `-ENOSYS`.

musl and libuv *probe* newer syscalls expecting `-ENOSYS` so they can fall back:

- `faccessat2` (439), `fchmodat2` (452) — musl, when flags ≠ 0
- `io_uring_setup` (425) — **libuv at loop init**. Alpine Node is musl-built, so
  libuv's `#if defined(__ANDROID_API__)` io_uring-disable guard is *off*; on a
  ≥ 6.1 kernel it calls `io_uring_setup` and would be killed instantly.
- `clone3` (435), `openat2` (437), `epoll_pwait2` (441)

Fix: a `SIGSYS` handler that, for `si_code == SYS_SECCOMP` and a blocked number,
sets `uc_mcontext.regs[0] = -ENOSYS` (aarch64) or
`uc_mcontext.gregs[REG_RAX] = -ENOSYS` (x86_64) and returns. The syscall then
"returns" ENOSYS and musl/libuv/glibc take their fallbacks. (An extra seccomp
filter cannot fix this: filters chain and the highest-precedence action wins —
the zygote's TRAP outranks an added ERRNO.) **How the handler is installed
matters critically — see §5.**

**Kernel rule you must know: a `SECCOMP_RET_TRAP` for a syscall made while
`SIGSYS` is *blocked* kills the process; the handler is never entered.** This is
kernel behaviour, not a loader bug: a 40-line standalone program that installs a
`SA_SIGINFO` handler, a TRAP filter on `clone3`, and then calls
`pthread_sigmask(SIG_BLOCK, all)` + `syscall(435, …)` dies with SIGSYS
(`wait4` status 159), while the same call with `SIGSYS` unblocked returns
`-ENOSYS`. All our guests trip this only around `clone3`, because **glibc's
NPTL blocks all signals around its `clone3` attempt** in `pthread_create` before
falling back to `clone`. Consequences:

- musl guests: unaffected. musl uses `clone` (56), which the app filter allows.
- glibc guests: `pthread_create` dies **only if the app's filter traps `clone3`
  and glibc's `clone3` call is reached**. If the filter lets `clone3` through
  (it succeeds on kernels ≥ 5.7) or answers it with `ERRNO(ENOSYS)` instead of
  `TRAP`, threads work. Verified on a Linux host: `SECCOMP_RET_TRAP` on 435 →
  `pthread_create` SIGSYS-killed; `SECCOMP_RET_ERRNO|ENOSYS` on 435 →
  `pthread_create` succeeds. Recommendation for the app filter: do not TRAP
  `clone3`; answer `clone3`/`clone3`-family probes with `ERRNO(ENOSYS)` if a
  policy entry is needed. This loader cannot work around it.

### 3.2 targetSdkVersion 28 (`untrusted_app_27`)

Android 10 (targetSdk ≥ 29) removed two permissions from apps:

- `execve()` of files in the app home directory (`execute_no_trans`)
- executing modified file pages / text relocations (`execmod`)

Setting **targetSdk 28** places the app in the `untrusted_app_27` SELinux domain,
which retains both (this is exactly why Termux targets SDK 28). Verified on
device: `ps -Z` shows `u:r:untrusted_app_27:s0:c133,c256,c512,c768`.

Note: anonymous `execmem` (RW→RX JIT, needed by V8) is allowed for **all**
targetSdk on AOSP (`allow appdomain self:process execmem` — WebView/Chrome JIT
prove it). targetSdk 28 is the Termux-proven configuration and buffers against
OEM policy deviations; it means sideload-only distribution (already our model).

### 3.3 4 KiB pages

musl's ldso file-mmaps Alpine libraries at 4 KiB alignment. On a 16 KiB-page
kernel (an Android 15/16 option) those mappings fail `EINVAL`; Android's
`pageSizeCompat` backcompat covers the app's own linker, not musl. The loader
reads the real page size (`sysconf(_SC_PAGESIZE)`) and uses it for its own
mapping arithmetic (`g_pagesz`), but *warns* rather than asserts when it is not
4096, because the loader itself would still work — it is the guest distro's
libraries that would not. A 16 KiB device needs a sysroot built for 16 KiB
pages. The x86_64 emulator, like the test device, is a 4096-byte-page machine.

## 4. The ELF loader (`kimi_elf.c`)

One file, two architectures. Everything arch-specific sits behind
`#if defined(__aarch64__)` / `#elif defined(__x86_64__)`, so the same
`android/jni/kimi_elf.c` compiles into `libkimios.so` for both APK ABIs. The
public C API is unchanged (`kimi_guest_spawn`, `kimi_guest_spawn_pty`,
`kimi_guest_wait`, `kimi_guest_capture`, JNI `nativeRunElf`).

### 4.1 Architecture selection — a guest must match its host

| Symbol | aarch64 build | x86_64 build |
|---|---|---|
| `KIMI_EM_MACHINE` | `EM_AARCH64` (183) | `EM_X86_64` (62) |
| `KIMI_ARCH_NAME` | `aarch64` | `x86_64` |
| syscall ABI | `x8`, args `x0..x5`, `svc #0` | `rax`, args `rdi,rsi,rdx,r10,r8,r9`, `syscall` (clobbers `rcx`,`r11`) |
| register holding a syscall's return | `x0` (`uc_mcontext.regs[0]`) | `rax` (`uc_mcontext.gregs[REG_RAX]`) |
| instruction pointer for diagnostics | `uc_mcontext.pc` | `uc_mcontext.gregs[REG_RIP]` |

`e_machine` is checked right after the header is validated. A mismatch never
touches the address space; the child prints one line and exits 127:

```
kimi-elf: cannot run /disk/hello_aarch64: guest ELF is aarch64, but this build can only run x86_64 Linux binaries
```

(`KE_ARCH = -4`; the same text with the two names swapped appears on an aarch64
build). This is the only "unsupported binary" case that is cheap to diagnose, so
it is the one users see first. Cross-architecture *emulation* is explicitly out
of scope — there is no interpreter here, only the kernel.

### 4.2 Mapping

- **`ET_DYN` (PIE / shared object; static-PIE too).** `mmap(NULL, span,
  PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS)` reserves the whole `PT_LOAD` span; the
  kernel picks a hole no ART/bionic mapping can collide with, and
  `base = reservation - min_vaddr_page`. Per segment: file-backed `MAP_FIXED`
  inside our own reservation (`RX` for text — no COW, so no `execmod` needed; `RW`
  private for data), pure-bss pages anonymous, the bss tail of a file segment
  zeroed (temporarily `mprotect`ing a read-only segment to `RW` when needed).
- **`ET_EXEC` (non-PIE).** It must be mapped at its linked address because
  absolute addresses are baked into the code. The loader uses
  `MAP_FIXED_NOREPLACE` only — **never** a blind `MAP_FIXED` fallback. If the
  range is occupied it returns `KE_MAP` with
  `cannot map non-PIE ET_EXEC at its linked address ... (range already in use;
  rebuild the guest as PIE)` instead of silently unmapping our own `.so`/ART.
  (This was a real bug: a blind fallback deleted the *test harness's* text at
  `0x400000`. In the app, a non-PIE guest at a low address can collide with
  `libkimios.so`'s own mappings, so PIE guests are always the safer target.)
- **Non-congruent `p_offset`/`p_vaddr`.** When `p_offset % page != p_vaddr % page`
  (some hand-linked static binaries), the fast file-backed path is refused and
  the segment is mapped anonymous `RW`, filled with `pread`, then re-protected —
  slower but correct.
- **Validation before any mapping** (malformed input must not crash): magic,
  `ELFCLASS64`, `ELFDATA2LSB`, `EV_CURRENT`, `e_version`, `e_machine`, `e_type ∈
  {ET_EXEC, ET_DYN}`, `e_phentsize ≥ 56`, `1 ≤ e_phnum ≤ 512`,
  `e_phoff + phnum*phentsize ≤ filesize`, per-`PT_LOAD`
  `p_filesz ≤ p_memsz`, `p_offset ≤ filesize`, `p_filesz ≤ filesize - p_offset`,
  no `p_vaddr + p_memsz` overflow, `e_entry ∈ [lo, hi)`, and a 1 TiB cap on the
  image span. Distinct codes: `KE_OPEN -1`, `KE_IO -2`, `KE_FORMAT -3`,
  `KE_ARCH -4`, `KE_INTERP -5`, `KE_MAP -6`, `KE_TOOBIG -7`, `KE_STACK -8`,
  `KE_ARG -9`. All file access is `pread` (no `mmap` of untrusted offsets).

### 4.3 Startup stack and auxv

A fresh anonymous RW stack (`KIMI_STACK_SZ` 16 MiB) with a `PROT_NONE` guard page
below it — never the bionic pthread stack, never `brk` (`execstack`/`execheap`
are neverallow'd for apps). The frame is built in a 64 KiB buffer and copied to
the top of the stack. Low→high: `argc | argv[] | NULL | envp[] | NULL | auxv |
AT_NULL | strings | 16 random bytes | AT_PLATFORM string`. `argv[0]` must be the
lowest string: libuv's `uv_set_process_title` computes the argv block size as
`argv[last]+len - argv[0]` and underflows on a different order.

auxv: `AT_PHDR/PHENT/PHNUM` (executable), `AT_PAGESZ`, `AT_BASE` (interpreter
base, `0` when static — what both musl and glibc expect for the main image),
`AT_ENTRY`, `AT_UID/EUID/GID/EGID`, `AT_HWCAP/HWCAP2`, `AT_CLKTCK=100`,
`AT_SECURE=0` (so `ld.so` honours `LD_LIBRARY_PATH` and does not drop privileges
semantics), `AT_RANDOM` (16 bytes from the host `getrandom`), `AT_EXECFN`,
`AT_PLATFORM` (`"aarch64"` / `"x86_64"`, used by glibc's `getauxval`-based CPU
dispatch), and the host's `AT_SYSINFO_EHDR` (vDSO) plus `AT_MINSIGSTKSZ` when
present. The vDSO is passed through because glibc's `ld.so` consults it for
`clock_gettime`/`getcpu`; it is the same architecture by construction.

Entry (`kimi_elf_enter`) fixes the register state the kernel would leave after
`execve` — this matters:

- x86_64: `rdx = 0` (glibc's `_start` treats `%rdx` as `rtld_fini` and registers
  it with `__cxa_atexit`; a stale non-zero value crashes at exit), `rbp = 0`,
  `cld`, then `rsp = stack; jmp *entry`.
- aarch64: `x29 = x30 = x0 = 0`, then `sp = stack; br entry`.

### 4.4 `PT_INTERP`: musl *and* glibc, resolved inside the sysroot

The interpreter path is now read from the executable's `PT_INTERP` instead of
being hard-coded, and resolved **inside the guest root** (`/disk/sysroot`,
`/disk/alpine/root`, or `/disk` — whatever `kimios_jni.c` passes as `sysroot`).
Candidates are tried in this order (first regular file wins):

| Order | Path |
|---|---|
| 1 | `<sysroot>/<PT_INTERP>` (e.g. `<sysroot>/lib/ld-musl-x86_64.so.1`) |
| 2 | `<sysroot>/usr/<PT_INTERP>` (Debian-style `usr/lib/...` layout) |
| 3 | `<sysroot>/usr/lib/<basename>` |
| 4 | `<sysroot>/lib/<basename>` |
| 5 | `<sysroot>/lib64/<basename>` |
| 6 | `<sysroot>/usr/lib64/<basename>` |
| 7 | the raw absolute `PT_INTERP` (host-root harness only) |

so `ld-musl-x86_64.so.1`, `ld-musl-aarch64.so.1`,
`ld-linux-x86-64.so.2` and `ld-linux-aarch64.so.1` all work without
configuration. A path that does not resolve yields
`cannot resolve the program interpreter <path> inside the sysroot` (`KE_INTERP =
-5`); the interpreter itself is mapped with the same validated `map_elf`, so a
truncated or wrong-arch `ld.so` fails cleanly.

**Library discovery (`LD_LIBRARY_PATH` injection).** We never `chroot()`, so a
distro `ld.so` would search the *host's* `/lib`, and glibc's compiled-in search
list does not point into the sysroot. glibc only synthesizes
`/etc/ld.so.cache`-less behaviour gracefully when the cache is absent — which is
our case — and it honours `LD_LIBRARY_PATH` unconditionally because `AT_SECURE=0`.
So the loader replaces/extends `LD_LIBRARY_PATH` with the sysroot's library
directories, prepended to any value the caller already set:

| x86_64 | aarch64 |
|---|---|
| `/lib`, `/lib64`, `/usr/lib`, `/usr/lib64`, `/lib/x86_64-linux-gnu`, `/usr/lib/x86_64-linux-gnu` | `/lib`, `/usr/lib`, `/lib/aarch64-linux-gnu`, `/usr/lib/aarch64-linux-gnu` |

No `/etc/ld.so.cache` is synthesized and no symlink farm is created: the injected
search path is enough for musl and glibc, stays correct when apkg installs a new
version, and costs one `strlen` per run. musl reads `LD_LIBRARY_PATH` too, so the
same mechanism keeps Alpine working unchanged.

**glibc startup specifics** (x86_64): `ld.so` sets `%fs` itself via
`arch_prctl(ARCH_SET_FS)` — an ordinary syscall the Android kernel services, so
the loader needs no TLS emulation for it; the executed guest is `AT_SECURE=0`
with `AT_PHDR`/`AT_SYSINFO_EHDR` describing *our* image, which is what `ld.so`
validates. `rseq` (334) returns `ENOSYS` to the guest when the app filter traps
it (§3.1) and glibc treats that as "no rseq", which is fine.
`set_tid_address`, `set_robust_list`, `prlimit64`, `getrandom`, `mprotect`,
`mmap`, `futex` are all normal syscalls served by the host kernel. Static
glibc needs only the `rdx = 0` fix above.

`LD_LIBRARY_PATH` is the *only* search-path machinery, which is why
`/proc/self/exe` pointing at `app_process64` does not break `$ORIGIN`-anchored
glibc libraries (there are none in a sysroot install), and why
`PYTHONHOME`/`PYTHONPATH` still need to be set explicitly for CPython.

## 5. The Node bug: bionic sigchain vs musl TLS (deep dive)

**Symptom.** Python ran on device immediately. Node segfaulted ~90 ms after
spawn, exit 139 (SIGSEGV). It ran fine on the host (aarch64 Linux/proot).

**Diagnosis.** A guest fatal-signal handler installed via bionic `sigaction()`
never logged — musl/V8 replaced it. So we used **ptrace from the parent**
(`PTRACE_TRACEME` in the child; parent `PTRACE_GETREGSET`/`GETSIGINFO` on the
signal stop), which a guest cannot clobber. It showed:

```
GUEST-PTRACE sig=31 … syscall=425          ← io_uring_setup probe (expected)
GUEST-PTRACE sig=11 pc=0x7fbaa210fe94 faultaddr=0x308
GUEST-MAP  7fbaa20d3000-… r-xp … /apex/com.android.runtime/lib64/bionic/libc.so
```

The fault was a **null dereference at offset `0x308` inside bionic `libc.so`** —
not musl, not Node.

**Root cause.** bionic `sigaction()` does not install the kernel handler
directly; it wraps it in bionic's **sigchain** dispatcher (so ART/debuggerd can
chain). That dispatcher reads bionic thread-local state via `TPIDR_EL0`. But the
guest thread's `TPIDR_EL0` belongs to **musl** (hijacked at ldso startup). The
moment the `io_uring_setup` SIGSYS probe was delivered, the sigchain dispatcher
dereferenced a bionic TLS structure that wasn't there → fault `0x308`. On the
host, glibc has no such sigchain, which is why it worked there.

**Fix.** Install guest signal handlers with **raw `rt_sigaction` +
`SA_RESTORER`**, bypassing bionic sigchain entirely:

- a naked `rt_sigreturn` trampoline as `sa_restorer` — aarch64
  `mov x8, #139; svc #0`, x86_64 `movl $15, %eax; syscall`;
- a kernel-layout `struct k_sigaction { handler; flags; restorer; mask; }`
  passed to `SYS_rt_sigaction` directly (`sigsetsize` 8);
- handlers compiled `__attribute__((no_stack_protector))` so they never read the
  TPIDR/FS-relative stack canary, and touch no bionic TLS.

bionic's sigchain exists on all Android ABIs, so this applies to the x86_64
emulator build as well; only the "which register holds the syscall result"
detail differs (`gregs[REG_RAX]` vs `regs[0]`).

The `SIGSYS` handler now runs as a plain kernel handler with musl's TPIDR,
writes `-ENOSYS` to `regs[0]`, and returns through our trampoline. Node started
immediately after this change. (The fatal-signal diagnostic handlers are
installed the same way.)

## 6. Alpine sysroot + symlinks (`apkg`, `SYS_SYMLINK`)

`apkg` (`user/libkimi/src/alpine.rs`) tracks Alpine **latest-stable** (LTS):
`apkg update|list|info|install <pkg>`. It parses the multi-member gzip
`APKINDEX.tar.gz`, resolves `so:`/dependency providers, downloads `.apk` files
(3 gzip members: `.SIGN` tar, control tar, data tar) and streams the data tar
into `/disk/alpine/root`. On the libOS host that maps to the app sandbox
(`getFilesDir()/disk/alpine/root`) — a real filesystem with no inode cap.

**Repository architecture.** The `ARCH` token in the repo URL is chosen from the
Rust build target, so an APK installs the package set its own loader can run:

```rust
#[cfg(target_arch = "aarch64")] const ARCH: &str = "aarch64";
#[cfg(target_arch = "x86_64")]  const ARCH: &str = "x86_64";   // Alpine's name for 64-bit x86
```

Both package sets use the same flat layout (`/lib/ld-musl-<arch>.so.1`,
`/usr/lib/*.so*`), so extraction, symlink creation and the sysroot rules above are
unchanged. Anything else is rejected at compile time. A full
`python3 + nodejs` sysroot for aarch64 is **899 files + 107 dirs (~99 MB)**; the
x86_64 set is comparable.

**Debian/glibc sysroots** are not installed by apkg (no `.deb` support), but
nothing in the loader is Alpine-specific: drop a Debian rootfs at
`/disk/sysroot` (its `lib64/ld-linux-x86-64.so.2` plus
`lib/x86_64-linux-gnu/libc.so.6` are found through `PT_INTERP` + the injected
search path, §4.4) and it runs. Installing `.deb` archives would be a separate
extractor (ar + zstd/xz members), not a loader change.

**Symlinks.** Node's `DT_NEEDED` libraries use soname symlinks (`libz.so.1`,
`libicuuc.so.78`, …) and Python needs `usr/bin/python3`, `/bin/sh`. The original
extractor skipped all symlinks because bare-metal KimiFS has no symlink inode
type. Added **`SYS_SYMLINK` (40)** to the KimiOS ABI, implemented over host
`symlink()` in the Android dispatcher (`fs_symlink`) and host harness; bare metal
falls through to `ERROR` (unchanged). `TarSink` now creates typeflag-`'2'` links
on the host. After the fix a fresh install reports **0 symlinks skipped** and
both runtimes execute with no manual steps.

## 6.1 Guest networking (the musl resolv.conf shim)

The guest issues real socket syscalls to the Android kernel, so TCP/UDP work —
but **musl's `getaddrinfo` reads `/etc/resolv.conf`**, which Android does not
provide (it resolves via `netd`/bionic instead). The OS browser works because it
uses the host's bionic resolver; a musl guest would fail DNS with no
`/etc/resolv.conf`.

Fix (`tools/prepare_sysroot.py` + loader `chdir`):

1. Patch `lib/ld-musl-aarch64.so.1`, replacing the absolute strings
   `/etc/resolv.conf` and `/etc/hosts` with relative `etc/resolv.conf` /
   `etc/hosts` (same byte length, NUL-padded → ELF offsets preserved).
   **This script is still aarch64-only**: for an x86_64 sysroot the patched file
   is `lib/ld-musl-x86_64.so.1`. It must take the arch name (or try
   `ld-musl-*.so.1`) before the x86_64 image is usable for DNS.
2. Write `<sysroot>/etc/resolv.conf` (public nameservers 1.1.1.1 / 8.8.8.8) and
   `etc/hosts`.
3. The loader `chdir(sysroot)`s the child before entry, so musl resolves
   `etc/resolv.conf` relative to the sysroot.

glibc uses its own NSS, not `/etc/resolv.conf` relative paths, so this shim is
musl-only; a glibc sysroot needs a real `/etc/resolv.conf` path it can open,
which only a bind-mount or chroot could give it. That is the main
networking difference between the two libc families here.

The guest's own **OpenSSL** then provides HTTPS (the host browser/kpkg has no
TLS). Verified on host: `python urllib` HTTP **200** and HTTPS **200**, and
`node fetch("https://example.com")` **200**. Run `prepare_sysroot.py` on the
sysroot before deploying (it is idempotent).

**HTTPS / CA certificates.** OpenSSL's default trust store is the absolute
`/etc/ssl/certs` (absent on Android), and apkg skips Alpine's
`update-ca-certificates` post-install script, so the bundle is initially empty.
`prepare_sysroot.py` concatenates `usr/share/ca-certificates/mozilla/*.crt` into
`etc/ssl/certs/ca-certificates.crt`, and the loader sets `SSL_CERT_FILE` /
`SSL_CERT_DIR` to those sysroot paths. **Verified on the Andarium device:
`python urllib` HTTPS 200 and `node fetch` HTTPS 200** (DNS, HTTP, HTTPS all
working natively).

## 7. Build, deploy, verify

### Build the APK
```bash
export PATH=$HOME/.cargo/bin:/opt/jdk17/bin:$PATH
bash android/build-apk.sh        # → android/build/KimiOS-libos.apk
```
Compiles the Rust userland staticlib (`aarch64-linux-android`), links
`jni/kimios_jni.c` + `jni/kimi_elf.c` into `libkimios.so`, dexes the Java shell,
packages, zipaligns, signs (debug key). Manifest: `targetSdkVersion 28`,
`debuggable true` (for `run-as` deployment), `extractNativeLibs true`.

**x86_64 build.** There is nothing arch-specific to add or remove: the same
`jni/kimi_elf.c` compiles for `x86_64-linux-android26-clang`. The x86_64 APK
build **must not link the placeholder `kimi_elf_stub.c`** any more — replace that
source entry with `jni/kimi_elf.c` (the aarch64 link already does this, so both
ABIs end up with the real loader). No new source files, no header changes, no JNI
signature changes. Cross-compile check (both must stay warning-free):

```bash
NDKBIN="$ANDROID_NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"   # windows-x86_64 on Windows
for t in aarch64-linux-android26 x86_64-linux-android26; do
  "$NDKBIN/$t-clang" -c -std=c11 -O2 -Wall -Wextra \
      -o /tmp/kimi_elf_$t.o android/jni/kimi_elf.c
done
```

### Deploy the sysroot to the device
```bash
ADB=/opt/aapt2arm/platform-tools/adb
$ADB install -r -t android/build/KimiOS-libos.apk
$ADB shell settings put global settings_enable_monitor_phantom_procs false  # §8
$ADB shell am start -n com.kimios.libos/.MainActivity                        # creates files/disk
# build a sysroot tar on the host (apkg), then:
$ADB push sysroot.tar.gz /data/local/tmp/
$ADB shell "cat /data/local/tmp/sysroot.tar.gz | run-as com.kimios.libos sh -c 'cat > files/sysroot.tar.gz'"
$ADB shell "run-as com.kimios.libos sh -c 'mkdir -p files/disk/alpine/root && tar -xzf files/sysroot.tar.gz -C files/disk/alpine/root'"
```
The sysroot must live in the **app sandbox** (`app_data_file`) — that is the
context SELinux grants `execute` to. `/data/local/tmp` (`shell_data_file`) is
readable but not executable by apps.

### Run a guest
```bash
$ADB shell "am start -n com.kimios.libos/.MainActivity --es guest python --es arg 'print(12345)'"
$ADB shell "am start -n com.kimios.libos/.MainActivity --es guest node   --es arg 'console.log(6*7)'"
$ADB logcat -d -s KimiOS-elf:* KimiOS-guest:*
```
`MainActivity` is `singleTop`; the intent extra `guest` (`hello`/`python`/`node`)
+ `arg` triggers `KimiGuest.run` on a background thread via `onNewIntent`.

### Verified results

Host (aarch64 Linux, `gcc -DKIMI_ELF_NO_JNI` harness against the same C loader):
```
hello_dyn                 → hello from dynamic musl! argc=1     exit 0
python3.14 -c print(…)    → hello from python / 3.14.10         exit 0
node -e console.log(…)    → hello from node / v24.22.3          exit 0
```

Device (Andarium Virtual Device, SDK 37, 4096-byte pages, `untrusted_app_27`):
```
KimiOS-elf: guest spawn pid=3819 exe=…/usr/bin/python3.14
KimiOS-guest: PY-OK  3.14.10 5050          ← import sys; print(sys.version, sum(range(101)))
KimiOS-elf: guest pid=3819 exited code=0
KimiOS-elf: guest spawn pid=3838 exe=…/usr/bin/node
KimiOS-guest: NODE-OK v24.22.3 42          ← console.log(process.version, 6*7)
KimiOS-elf: guest pid=3838 exited code=0
```

x86_64 runtime verification (Linux 6.18 x86_64 kernel, same `kimi_elf.c`,
`gcc -DKIMI_ELF_NO_JNI` harness, real guest binaries — no emulator):

| Guest | Kind | Result |
|---|---|---|
| `gcc hello.c` | glibc, dynamic, PIE | `hello argc=1`, malloc/getuid, exit 7 propagated |
| `gcc -static` | glibc, static | same |
| `gcc -no-pie` | glibc, dynamic, non-PIE (`ET_EXEC`) | same |
| `musl-gcc hello.c` | musl, dynamic (`PT_INTERP` `ld-musl-x86_64.so.1`) | resolves interp in sysroot, prints |
| `musl-gcc -static` | musl, static PIE and static non-PIE | prints |
| Debian-multiarch sysroot (`lib/x86_64-linux-gnu/`) | glibc | `ld-linux-x86-64.so.2` + `libc.so.6`/`libm.so.6` found via injected search path |
| `hello2` (glibc + musl) | `__thread` TLS, `pthread_create/join`, `getrandom`, `dlopen("libm.so.6")`+`dlsym` | all pass, dynamic and static |
| busybox 1.35.0 (static musl, non-PIE) | busybox applets | `echo`, `uname -m` → `x86_64`, `sh -c 'echo …; ls / \| head -3'`, `--help` (3858-byte pipe) |
| malformed inputs (wrong `e_machine`, truncated header/phdrs, missing file, `PT_INTERP` → absent path / a directory) | — | distinct diagnostics, no crash (§4.2) |
| `KIMI_TRAP=334,425,435` seccomp emulation | musl + glibc `syscall()` probes | `rseq`/`io_uring_setup`/`clone3` all return `ENOSYS` and the guest survives (§3.1) |

aarch64 regression check (the `aarch64` code paths, run on the same x86_64
Linux host through `qemu-aarch64-static`, cross-built with
`aarch64-linux-gnu-gcc -static`; real aarch64 guests from the Alpine
`latest-stable` `aarch64` repo):

| Guest | Kind | Result |
|---|---|---|
| Alpine `busybox.static` 1.38.0 | aarch64, static musl, `ET_DYN` | `echo`, `uname -m` -> `aarch64`, `false` -> exit code 1 propagated |
| Alpine `busybox` 1.38.0 | aarch64, dynamic musl (`/lib/ld-musl-aarch64.so.1` resolved inside the sysroot) | `echo`, `sh -c 'echo from-sh; uname -m'` |
| x86_64 guest handed to the aarch64 build | wrong `e_machine` | `kimi-elf: cannot run <path>: guest ELF is x86_64, but this build can only run aarch64 Linux binaries`, no crash |

The SIGSYS shim itself is not exercised there (host GCC ignores the `naked`
attribute the trampoline needs; the device build uses Clang), so §3.1 keeps its
device evidence above. A 16 KiB-page host was not available either; the loader
reads the real page size and only warns (§3.3).

### Validating the loader without a device

`ios/host-harness/elftest` (or any small driver linking `kimi_elf.c` with
`-DKIMI_ELF_NO_JNI` and a `android/log.h` stub) loads one guest binary from a
directory tree given as the sysroot and pipes its output back. On an x86_64
Linux host this exercises the *same* code the x86_64 emulator build will run —
the only untested part is the Android seccomp filter and the app sandbox. Keep a
harness that is **PIE** (`-fPIE -pie`): a non-PIE harness links at `0x400000` and
a non-PIE guest tries to map exactly there, which the loader correctly refuses
(§4.2).

## 8. Limitations & future work

**Architecture**

- **No cross-architecture execution.** An `aarch64` device cannot run `x86_64`
  ELFs and vice versa; the loader detects `e_machine` and refuses with a clean
  message (§4.1). Consequence: the x86_64 emulator needs the **x86_64** sysroot
  and the x86_64 Alpine repo (`apkg` now picks it from the build target), and an
  ARM APK pushes an aarch64 sysroot.
- **Non-PIE guests need their linked address free.** A static `ET_EXEC` linked at
  `0x400000` cannot load if anything already sits there (in the app,
  `libkimios.so`/ART; in a test harness, the harness itself). The loader refuses
  atomically instead of clobbering memory; build guests as PIE when possible.
- **16 KiB-page devices** need a 16 KiB-aligned sysroot (§3.3). The x86_64
  emulator uses 4 KiB pages.

**glibc**

- **Works today on an x86_64 Linux kernel:** dynamic (`ld-linux-x86-64.so.2`
  from the sysroot) and static glibc, non-PIE, `__thread` TLS,
  `pthread_create/join`, `getrandom`, `dlopen`/`dlsym`, argv/envp/auxv, exit
  codes, and Debian-multiarch library layouts.
- **`/etc/ld.so.cache` is not synthesized** (by design, §4.4). `LD_LIBRARY_PATH`
  covers library lookup, but two things still read absolute paths:
  `/etc/ld.so.preload` (ignored → a hostile/custom preload is silently absent)
  and NSS modules via `/etc/nsswitch.conf` (so `getpwuid`, `getaddrinfo` may fall
  back to defaults or fail). A glibc sysroot with databases really wants a
  chroot/bind-mount, which this loader deliberately does not do.
- **DNS** for glibc guests is unresolved for the same reason (musl has the
  relative-path `resolv.conf` shim, §6.1; glibc opens `/etc/resolv.conf`
  absolutely).
- **`clone3` + SIGSYS trap**: a glibc guest's `pthread_create` dies iff the app's
  seccomp filter *traps* `clone3`, because NPTL blocks all signals around the
  clone and the kernel kills instead of calling our handler (§3.1). Answer
  `clone3` with `ERRNO(ENOSYS)` in the policy instead of `TRAP`.
- **Not tested on the Android/emulator kernel yet.** Everything above was
  verified on a desktop x86_64 Linux kernel. The remaining unknowns are the
  app's seccomp allowlist (which syscalls a glibc guest probes at startup) and
  SELinux exec rules — same class of issues the musl path already solved.

**Environment / product**

- **Phantom process killer (Android 12+).** Forked children of apps are tracked
  and culled (>32 system-wide, or "excessive CPU" when backgrounded) — Termux's
  notorious `signal 9`. Disabled on the test device via the `settings` command
  above (Developer Options → "Disable child process restrictions"). Production
  hardening: run the guest in a dedicated registered app process
  (`android:process=":guest"` Service) — not a phantom process, and `exit_group`
  killing that one process is acceptable.
- **iOS.** The same loader design ports to Swift/Darwin, but iOS forbids `fork`
  for apps and has stricter JIT/W^X (StikDebug-style enablement needed). The
  iOS libOS currently runs the GUI/shell; native guest execution is future work.
- **`/proc/self/exe` = `app_process64`.** Cosmetic for running scripts
  (`process.execPath` reports the wrong path); `PYTHONHOME`/`LD_LIBRARY_PATH`
  compensate. npm resolution may need absolute `--prefix`.
- **stdin / REPL.** `kimi_guest_capture` captures stdout/stderr only;
  `kimi_guest_spawn_pty` provides a real PTY for interactive use.
- **GUI integration.** Guests are triggered by intent extra today; wiring
  `run /disk/<binary>` in the KimiOS shell / a Terminal app to `nativeRunElf`
  is the next UX step.
- **QEMU path unchanged.** `src/linux.rs` still has the `set_robust_list`/
  `sysinfo` aliasing bug and stub `prlimit64`/`readlinkat`; Python hello there is
  close, Node far off. The native libOS path supersedes it for the product.
- **`tools/prepare_sysroot.py` is aarch64-only** (`lib/ld-musl-aarch64.so.1`).
  It must learn the arch name before an x86_64 musl sysroot gets working DNS.

## 9. File map

| File | Role |
|---|---|
| `android/jni/kimi_elf.c` | Arch-generic (`#if __aarch64__` / `__x86_64__`) ELF loader: validated mapping, `PT_INTERP` resolution, sysroot `LD_LIBRARY_PATH`, startup stack/auxv, SIGSYS shim, raw-signal install, forked-child spawn, JNI `nativeRunElf` |
| `android/jni/kimios_jni.c` | GUI host dispatcher; builds the guest env (`LD_LIBRARY_PATH`, `PYTHONHOME`, `SSL_CERT_*`, …); `fs_symlink` (`SYS_SYMLINK`) |
| `android/java/…/KimiGuest.java` | argv/envp builders for python/node/hello |
| `android/java/…/KimiBridge.java` | `nativeRunElf` declaration |
| `android/java/…/MainActivity.java` | intent-extra guest trigger (`singleTop`/`onNewIntent`) |
| `android/AndroidManifest.xml` | targetSdk 28, debuggable, extractNativeLibs |
| `android/build-apk.sh` | links `jni/kimi_elf.c` (aarch64); the x86_64 build must do the same instead of `kimi_elf_stub.c` |
| `user/libkimi/src/alpine.rs` | `apkg`; `ARCH` from the build target (`aarch64`/`x86_64`); 3-member `.apk` extraction; symlink creation |
| `user/libkimi/src/shell.rs` | shell `uname` banner follows the build target |
| `user/libkimi/src/lib.rs` | `SYS_SYMLINK` (40) + `symlink()` wrapper |
| `tools/prepare_sysroot.py` | musl `resolv.conf` shim + CA bundle (still aarch64-only, see §8) |
| `ios/host-harness/harness_apkg.c` | host `apkg` harness; `SYS_SYMLINK`; `build_sysroot.sh` |
| `src/elf.rs`, `src/linux.rs` | QEMU-path loader/ABI (the port source; unchanged here) |

## Running a Linux binary

| How | What to type |
| --- | --- |
| KimiOS shell | `alpine usr/bin/hello [args]` or just `hello` when it is on the sysroot PATH |
| Shell, resolved | `node`, `npm`, `python3` are looked up in the Alpine sysroot like any other command |
| Android intent (automation) | `adb shell am start -n com.kimios.libos/.MainActivity --es linux usr/bin/hello --es arg "one two"` |

The intent path runs the request on a background thread and logs
`linux_run <path> exit=<code>`; the shell path streams the guest's stdout back
into the Terminal.

Two device-level caveats are worth knowing. The x86_64 loader refuses an aarch64
image with `kimi-elf: cannot run <path>: guest ELF is aarch64, but this build can
only run x86_64 Linux binaries`. And on Android, glibc's `pthread_create` dies
because the seccomp policy traps `clone3` — a program that needs threads should
be an Alpine/musl build, which uses `clone`.
