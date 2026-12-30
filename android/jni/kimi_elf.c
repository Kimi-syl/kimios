// KimiOS libOS - native Linux ELF execution on the Android host kernel.
//
// Strategy: Android IS a Linux kernel. We fork a child, map the guest program
// and its PT_INTERP (musl ld-musl-<arch>.so.1 or glibc ld-linux-<arch>.so.2)
// into the child address space with mmap reservations, build a SysV startup
// stack + auxv, and jump to the interpreter entry. The guest then issues REAL
// syscalls (svc #0 on AArch64, syscall on x86_64) serviced by the Android
// kernel itself, so threads/futex/epoll/sockets/mmap/mprotect/dlopen and /proc
// all work natively.
//
// The loader is architecture-generic: the host must match the guest ELF
// machine (aarch64 build runs aarch64 binaries, x86_64 build runs x86_64
// binaries); anything else is rejected with a clear message before any code
// from the guest runs.
//
// Three mandatory Android mitigations (unchanged):
//   1. SIGSYS->ENOSYS shim: Android's app seccomp filter answers blocked probed
//      syscalls (io_uring_setup, rseq, clone3, faccessat2, fchmodat2, ...) with
//      SECCOMP_RET_TRAP (SIGSYS = process death), NOT ENOSYS. musl/libuv/glibc
//      probe these expecting ENOSYS fallback; without the shim the guest dies.
//   2. targetSdk 28 (untrusted_app_27): grants execmod + sandbox execve, and
//      anonymous PROT_EXEC (needed for JIT).
//   3. 4 KiB pages: musl/glibc ldso file-mmap 4 KiB-aligned libs.
//
// Forked child (not an in-process thread): exit_group kills only the child, no
// bionic TLS conflict, no ART sigchain clobbering by V8. After fork the child
// uses RAW syscalls only (multithreaded-fork safety: no malloc/stdio). All
// diagnostics written from the child go through raw write(2).
//
// AArch64/x86_64 differences isolated here:
//   - raw syscall ABI (x8/svc vs rax/syscall) and syscall numbers
//   - signal frame register locations (uc_mcontext.regs[0]/pc vs gregs[REG_*])
//   - rt_sigreturn trampoline instruction sequence
//   - entry trampoline (sp/x1 vs rsp/rsi) and registers zeroed for the guest
//   - AT_PLATFORM string
// Everything else (ELF mapping, PT_INTERP, auxv/stack layout, PT_TLS via the
// guest ldso) is identical SysV ELF64.

#define _GNU_SOURCE
#ifndef KIMI_ELF_NO_JNI
#include <jni.h>
#endif
#include <android/log.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <signal.h>
#include <ucontext.h>
#include <sys/auxv.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <sys/random.h>
#include <pthread.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <elf.h>

#define LOG_TAG "KimiOS-elf"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)

#ifndef SYS_SECCOMP
#define SYS_SECCOMP 1
#endif
#ifndef MAP_FIXED_NOREPLACE
#define MAP_FIXED_NOREPLACE 0x100000
#endif
#ifndef AT_FDCWD
#define AT_FDCWD (-100)
#endif
#ifndef AT_SYSINFO_EHDR
#define AT_SYSINFO_EHDR 33
#endif
#ifndef AT_MINSIGSTKSZ
#define AT_MINSIGSTKSZ 51
#endif
#ifndef AT_SYMLINK_NOFOLLOW
#define AT_SYMLINK_NOFOLLOW 0x100
#endif
#ifndef AT_EMPTY_PATH
#define AT_EMPTY_PATH 0x1000
#endif
#ifndef EM_AARCH64
#define EM_AARCH64 183
#endif
#ifndef EM_X86_64
#define EM_X86_64 62
#endif

// ===========================================================================
// Architecture selection
// ===========================================================================

#if defined(__aarch64__)
#define KIMI_ARCH_NAME "aarch64"
#define KIMI_EM_MACHINE EM_AARCH64
#elif defined(__x86_64__)
#define KIMI_ARCH_NAME "x86_64"
#define KIMI_EM_MACHINE EM_X86_64
#else
#error "kimi_elf.c: unsupported host architecture; needs aarch64 or x86_64"
#endif

// File-descriptor flags and open(2) flags do not vary between the two AL
// arches: keep them in one shared block so aarch64 and x86_64 cannot drift.
#ifndef O_CLOEXEC
#define O_CLOEXEC 0x80000
#endif
#ifndef O_DIRECTORY
#define O_DIRECTORY 0x10000
#endif
#ifndef F_DUPFD
#define F_DUPFD 0
#endif
#ifndef F_GETFD
#define F_GETFD 1
#endif
#ifndef F_DUPFD_CLOEXEC
#define F_DUPFD_CLOEXEC 1030
#endif
#ifndef F_SETFD
#define F_SETFD 2
#endif
#ifndef FD_CLOEXEC
#define FD_CLOEXEC 1
#endif
#ifndef F_SETFL
#define F_SETFL 4
#endif
#ifndef O_NONBLOCK
#define O_NONBLOCK 0x800
#endif

// Guest ABI error codes (distinct, so the caller can tell failures apart).
enum {
    KE_OK = 0,
    KE_OPEN = -1,    // could not open the ELF file
    KE_IO = -2,      // short read / lseek failure
    KE_FORMAT = -3,  // malformed ELF (header, program headers, offsets)
    KE_ARCH = -4,    // guest ELF machine != host machine
    KE_INTERP = -5,  // PT_INTERP could not be resolved inside the sysroot
    KE_MAP = -6,     // mmap reservation / segment mapping failed
    KE_TOOBIG = -7,  // implausible image size (overflow / allocation cap)
    KE_STACK = -8,   // startup stack allocation / layout failure
    KE_ARG = -9,     // NULL/empty argument
};

// ===========================================================================
// Raw syscalls (fork-safe: no bionic, no malloc, no TLS)
// ===========================================================================

#if defined(__aarch64__)
#define K_SYS_OPENAT 56
#define K_SYS_GETDENTS64 61
#define K_SYS_READLINKAT 78
#define K_SYS_NEWFSTATAT 79
#define K_SYS_FACCESSAT 48
#define K_NR_OPENAT2 437
#define K_NR_RSEQ 293
#define K_NR_ROBUST_LIST 99
#define K_NR_FACCESSAT2 439 // asm-generic value; 452 was a transcription slip
#define K_SYS_CLOSE 57
#define K_SYS_READ 63
#define K_SYS_WRITE 64
#define K_SYS_PREAD64 67
#define K_SYS_LSEEK 62
#define K_SYS_EXIT 93
#define K_SYS_EXIT_GROUP 94
#define K_SYS_RT_SIGACTION 134
#define K_SYS_RT_SIGPROCMASK 135
#define K_SYS_RT_SIGRETURN 139
#define K_SYS_DUP3 24
#define K_SYS_PIPE 59
#define K_SYS_PIPE2 59
#define K_SYS_SOCKETPAIR 199
#define K_SYS_FCNTL 25
#define K_SYS_CHDIR 49
#define K_SYS_MMAP 222
#define K_SYS_MPROTECT 226
#define K_SYS_GETRANDOM 278
#define K_SYS_SETSID 157
#define K_SYS_IOCTL 29
#define K_SYS_PRCTL 167
#define K_SYS_MUNMAP 215
// aarch64 has no select/poll/epoll_wait entry points at all: the legacy forms
// do not exist in its table, and the only forms present (pselect6, ppoll,
// epoll_pwait) are the ones the policy already allows. Nothing to trap.
#define K_SYS_PSELECT6 72
#define K_SYS_PPOLL 73
#define K_SYS_EPOLL_PWAIT 22
// Path call numbers shared by the emulation layer on both arches. On aarch64
// the legacy (dirfd-less) entry points do not exist at all and the *at forms
// carry the asm-generic numbers, so these are the guest's only path syscalls.
#define K_SYS_FCHDIR 50
#define K_SYS_MKDIRAT 34
#define K_SYS_UNLINKAT 35
#define K_SYS_SYMLINKAT 36
#define K_SYS_LINKAT 37
#define K_SYS_RENAMEAT 38
#define K_SYS_TRUNCATE 45
#define K_SYS_FTRUNCATE 46
#define K_SYS_UTIMENSAT 88
#define K_SYS_FCHMODAT 53
#define K_SYS_FCHOWNAT 54
#define K_SYS_FSTAT 80
#define K_SYS_GETPID 172
#define K_SYS_CLOCK_GETTIME 113
#define K_SYS_CLONE 220
#define K_SYS_VFORK 58
// Trapped by the compat filter below: exec cannot reach the kernel on Android
// (SELinux refuses execute_no_trans for the app data dir), so it is emulated
// in process. execve=221 / execveat=281 on aarch64.
#define K_NR_EXECVE 221
#define K_NR_EXECVEAT 281

static inline long k_sys(long n, long a, long b, long c, long d, long e, long f) {
    register long x8 __asm__("x8") = n;
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x4 __asm__("x4") = e;
    register long x5 __asm__("x5") = f;
    __asm__ volatile("svc #0"
                     : "+r"(x0)
                     : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
                     : "memory", "cc");
    return x0;
}

#else // __x86_64__

#define K_SYS_OPENAT 257
#define K_SYS_GETDENTS64 217
#define K_SYS_READLINKAT 267
#define K_SYS_NEWFSTATAT 262
#define K_SYS_FACCESSAT 269
#define K_NR_OPENAT2 437
#define K_NR_RSEQ 334
#define K_NR_ROBUST_LIST 273
#define K_NR_FACCESSAT2 439
#define K_SYS_CLOSE 3
#define K_SYS_READ 0
#define K_SYS_WRITE 1
#define K_SYS_PREAD64 17
#define K_SYS_LSEEK 8
#define K_SYS_EXIT 60
#define K_SYS_EXIT_GROUP 231
#define K_SYS_RT_SIGACTION 13
#define K_SYS_RT_SIGPROCMASK 14
#define K_SYS_RT_SIGRETURN 15
#define K_SYS_DUP3 292
#define K_SYS_PIPE 22
#define K_SYS_PIPE2 293
#define K_SYS_SOCKETPAIR 53
#define K_SYS_DUP 32
#define K_SYS_DUP2 33
#define K_SYS_FCNTL 72
#define K_SYS_CHDIR 80
#define K_SYS_MMAP 9
#define K_SYS_MPROTECT 10
#define K_SYS_GETRANDOM 318
#define K_SYS_SETSID 112
#define K_SYS_IOCTL 16
#define K_SYS_PRCTL 157
#define K_SYS_MUNMAP 11
// Trapped by the compat filter below (execve=59 / execveat=322 on x86_64).
#define K_NR_EXECVE 59
#define K_NR_EXECVEAT 322
#define K_SYS_FORK 57
#define K_SYS_CLONE 56
// vfork and clone(CLONE_VM|CLONE_VFORK) are emulated as a plain fork: see the
// filter block below (the in-process exec corrupts a suspended vfork parent).
#define K_SYS_VFORK 58
// Legacy path entry points Android's app policy answers with ENOSYS; the
// handler re-issues them as their (untrapped) *at variants.
#define K_NR_RENAME 82
#define K_NR_MKDIR 83
#define K_NR_RMDIR 84
#define K_NR_LINK 86
#define K_NR_UNLINK 87
#define K_NR_SYMLINK 88
#define K_NR_READLINK 89
#define K_NR_CHMOD 90
#define K_NR_CHOWN 92
#define K_NR_TRUNCATE 76
#define K_SYS_MKDIRAT 258
#define K_SYS_FCHOWNAT 260
#define K_SYS_UNLINKAT 263
#define K_SYS_RENAMEAT 264
#define K_SYS_LINKAT 265
#define K_SYS_SYMLINKAT 266
#define K_SYS_FCHMODAT 268
#define K_SYS_TRUNCATE 76
#define K_SYS_FTRUNCATE 77
#define K_SYS_UTIME 132
#define K_SYS_UTIMES 235
#define K_SYS_UTIMENSAT 280
#ifndef AT_REMOVEDIR
#define AT_REMOVEDIR 0x200
#endif
#define K_SYS_GETPID 39
#define K_SYS_CLOCK_GETTIME 228
// Legacy x86_64 entry points. They are deliberately NOT trapped; the SIGSYS
// handler forwards to them (or to open(2)) for the path syscalls it does trap,
// because a syscall that traps while SIGSYS is blocked kills the process.
#define K_SYS_OPEN 2    // open(2), forwards openat(AT_FDCWD)
#define K_SYS_STAT 4    // stat(2), forwards newfstatat without NOFOLLOW
#define K_SYS_LSTAT 6   // lstat(2), forwards newfstatat with NOFOLLOW
#define K_SYS_FSTAT 5   // fstat(2), used for AT_EMPTY_PATH
#define K_SYS_GETCWD 79
#define K_SYS_FCHDIR 81
#define K_SYS_ACCESS 21        // access(2), forwards faccessat
#define K_SYS_FACCESSAT2 439    // faccessat2(2), untrapped: the handler's forward
// Legacy poll entry points the Android app policy refuses with ENOSYS. They
// are rewritten in k_seccomp_emulate onto the entry points the policy allows:
// poll -> ppoll, select -> pselect6, epoll_wait -> epoll_pwait.
#define K_SYS_SELECT 23
#define K_SYS_POLL 7
#define K_SYS_EPOLL_WAIT 232
#define K_SYS_PSELECT6 270
#define K_SYS_PPOLL 271
#define K_SYS_EPOLL_PWAIT 281

static inline long k_sys(long n, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    __asm__ volatile("syscall"
                     : "+a"(n)
                     : "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory", "cc");
    return n;
}

#endif

// ===========================================================================
// Tiny freestanding helpers (safe after fork; no locale, no stdio)
// ===========================================================================

static long k_strlen(const char *s) {
    long n = 0;
    if (!s) return 0;
    while (s[n]) n++;
    return n;
}

static char *k_stpcpy(char *d, const char *s) {
    while ((*d = *s) != 0) { d++; s++; }
    return d;
}

static const char *k_basename(const char *p) {
    const char *b = p;
    if (!p) return "";
    for (; *p; p++)
        if (*p == '/') b = p + 1;
    return b;
}

// Concatenate up to three strings; returns -1 when the result does not fit.
static int k_join(char *out, size_t cap, const char *a, const char *b, const char *c) {
    size_t la = (size_t)k_strlen(a);
    size_t lb = b ? (size_t)k_strlen(b) : 0;
    size_t lc = c ? (size_t)k_strlen(c) : 0;
    if (la + lb + lc + 1 > cap) return -1;
    memcpy(out, a, la);
    if (b) memcpy(out + la, b, lb);
    if (c) memcpy(out + la + lb, c, lc);
    out[la + lb + lc] = 0;
    return 0;
}

// Normalisers for guest paths (defined below, once g_sysroot exists).
static int k_path_normalize(char *out, size_t cap, const char *path);
static int k_norm_below_root(char *out, size_t cap, const char *in);
static const char *k_norm_guest_path(const char *path, char *nb, size_t cap);

// Root-filesystem symlinks inside the image carry absolute targets that were
// written for a chroot ("/bin/busybox", "/lib/ld-musl-x86_64.so.1"). The kernel
// would resolve those against the *Android* root, where they either do not
// exist or mean something else, so nothing exec'd through such a link would
// ever run (/bin/sh -> /bin/busybox was the first casualty). Walk the link
// chain by hand and re-root absolute targets under the sysroot. Returns 0 and
// writes `out` (always a usable path, the input unchanged when it is not a
// link); -1 only when `out` cannot hold the result.
static int k_root_resolve(const char *sysroot, const char *path, char *out,
                          size_t cap) {
    char cur[1024];
    if (k_join(cur, sizeof cur, path, NULL, NULL) != 0) return -1;
    for (int hop = 0; hop < 8; hop++) {
        char link[768];
        long n = k_sys(K_SYS_READLINKAT, AT_FDCWD, (long)(uintptr_t)cur,
                       (long)(uintptr_t)link, (long)sizeof link - 1, 0, 0);
        if (n <= 0 || n >= (long)sizeof link) break; // not a link: open as is
        link[n] = 0;
        char nxt[1024];
        if (link[0] == '/') {
            if (k_join(nxt, sizeof nxt, sysroot, link, NULL) != 0) break;
        } else {
            // Relative link: resolve against the directory holding `cur`.
            const char *base = k_basename(cur);
            size_t dlen = (size_t)(base - cur);
            size_t need = dlen + ((dlen && cur[dlen - 1] != '/') ? 1 : 0) +
                          (size_t)n + 1;
            if (need > sizeof nxt) break;
            size_t w = 0;
            memcpy(nxt, cur, dlen);
            w = dlen;
            if (dlen && cur[dlen - 1] != '/') nxt[w++] = '/';
            memcpy(nxt + w, link, (size_t)n);
            w += (size_t)n;
            nxt[w] = 0;
        }
        if (k_join(cur, sizeof cur, nxt, NULL, NULL) != 0) break;
        if (strstr(cur, "..")) {
            char clean[1024];
            if (k_norm_below_root(clean, sizeof clean, cur) != 0) break;
            if (k_join(cur, sizeof cur, clean, NULL, NULL) != 0) break;
        }
    }
    return k_join(out, cap, cur, NULL, NULL);
}

// Open without ever calling a syscall the compat filter traps, and without
// nesting: a trapped syscall issued from inside the SIGSYS handler traps again
// with SIGSYS blocked, and the kernel kills the process without a message.
//
// Measured on the device: openat2(437) is answered by Android's policy with
// SIGSYS-kill (no errno ever comes back), so the forward primitive must be a
// plain open. The safe-path channel keeps even that honest: the compat filter
// lets a trapped path syscall through only when its path argument points at a
// reserved page (K_SAFE_PATH_ADDR), and k_safe_open() is the only code that
// passes that pointer. Any other path call still traps, so the guest path
// fallback keeps working, and the handler can never nest a trap.
#define K_SAFE_PATH_ADDR 0x4b1d2000UL
#define K_SAFE_PATH_CAP 4096

static void k_diag(const char *a, const char *b, const char *c);
static int g_elf_trace; // child-side loader diagnostics; /disk/pet/kimi_elf_trace
#if defined(__x86_64__)
static volatile int g_safe_path_ready;
static uint32_t g_safe_path_lo;
static uint32_t g_safe_path_hi;
#endif

// Reserve the safe-path page. Failure is reported to the caller so the filter
// install can fail loudly instead of degrading into nested traps.
static int k_safe_path_setup(void) {
#if defined(__x86_64__)
    long m = k_sys(K_SYS_MMAP, (long)K_SAFE_PATH_ADDR, K_SAFE_PATH_CAP,
                   PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (m != (long)K_SAFE_PATH_ADDR) return -1;
    g_safe_path_ready = 1;
    g_safe_path_lo = (uint32_t)K_SAFE_PATH_ADDR;
    g_safe_path_hi = (uint32_t)((uint64_t)K_SAFE_PATH_ADDR >> 32);
#endif
    return 0;
}

// The only file-open used by the loader and by the SIGSYS emulation. The path
// is copied into the magic page and opened with the pointer the filter exempts.
static long k_safe_open(const char *path, long flags, long mode) {
    long rc;
#if defined(__aarch64__)
    rc = k_sys(K_SYS_OPENAT, AT_FDCWD, (long)(uintptr_t)path, flags, mode, 0, 0);
#else
    if (g_safe_path_ready) {
        long n = k_strlen(path);
        if (n < K_SAFE_PATH_CAP) {
            char *q = (char *)(uintptr_t)K_SAFE_PATH_ADDR;
            memcpy(q, path, (size_t)n + 1);
            rc = k_sys(K_SYS_OPENAT, AT_FDCWD, (long)K_SAFE_PATH_ADDR, flags, mode,
                       0, 0);
        } else {
            rc = -36; // -ENAMETOOLONG
        }
    } else {
        rc = k_sys(K_SYS_OPEN, (long)(uintptr_t)path, flags, mode, 0, 0, 0);
    }
#endif
    if (g_elf_trace) k_diag(rc < 0 ? "safe=neg " : "safe=pos ", 0, 0);
    return rc;
}

// Copy a resolved host path into the magic page so a re-issued syscall can
// pass the filter's safe-pointer exemption. Returns 0 or -ENAMETOOLONG.
static int k_safe_path_copy(const char *path) {
#if defined(__x86_64__)
    if (g_safe_path_ready) {
        long n = k_strlen(path);
        if (n >= K_SAFE_PATH_CAP) return -36;
        memcpy((char *)(uintptr_t)K_SAFE_PATH_ADDR, path, (size_t)n + 1);
    }
#else
    (void)path;
#endif
    return 0;
}

static long k_open_untrapped(const char *path, long flags, long mode) {
    return k_safe_open(path, flags, mode);
}

// "/proc/self/fd/<fd>" into out. Returns 0 or -1 when it does not fit.
static int k_fdpath(char *out, size_t cap, long fd) {
    static const char pre[] = "/proc/self/fd/";
    const size_t n = sizeof pre - 1;
    char digits[24];
    int nd = 0;
    if (fd < 0) return -1;
    unsigned long v = (unsigned long)fd;
    do {
        digits[nd++] = (char)('0' + (v % 10));
        v /= 10;
    } while (v && nd < (int)sizeof digits);
    if (n + (size_t)nd + 1 > cap) return -1;
    memcpy(out, pre, n);
    for (int i = 0; i < nd; i++) out[n + (size_t)i] = digits[nd - 1 - i];
    out[n + (size_t)nd] = 0;
    return 0;
}

// Join a dirfd and a relative path into "/proc/self/fd/<fd>/<path>".
static int k_fd_join(char *out, size_t cap, long fd, const char *path) {
    char dir[64];
    if (k_fdpath(dir, sizeof dir, fd) != 0) return -1;
    return k_join(out, cap, dir, "/", path);
}

static long k_pread(int fd, void *buf, long n, uint64_t off) {
    long got = 0;
    while (got < n) {
        long r = k_sys(K_SYS_PREAD64, fd, (long)((uint8_t *)buf + got), n - got,
                       (long)(off + (uint64_t)got), 0, 0);
        if (r <= 0) break;
        got += r;
    }
    return got;
}

static void k_write_all(int fd, const char *s) {
    long n = k_strlen(s);
    while (n > 0) {
        long r = k_sys(K_SYS_WRITE, fd, (long)s, n, 0, 0, 0);
        if (r <= 0) return;
        s += r;
        n -= r;
    }
}

// Child-side diagnostics: raw write(2) only; never enters bionic.
static void k_diag(const char *a, const char *b, const char *c) {
    k_write_all(2, "kimi-elf: ");
    if (a) k_write_all(2, a);
    if (b) k_write_all(2, b);
    if (c) k_write_all(2, c);
    k_write_all(2, "\n");
}
// ---------------------------------------------------------------------------
// Bulletproof child-side trace (opt-in via <sysroot>/tmp/kimi_elf_trace).
//
// Markers use raw write(2) only (the compat filter never traps write) and go to
// an appendable file under the guest root when it can be opened, plus fd 2, the
// caller's capture pipe. A marker survives a crash in whatever follows it, so
// the first missing stage is exactly where the process died. Integers are
// appended so syscall return codes and signal masks are visible.
static int g_trace_fd = -1;

static void k_write_n(int fd, const char *s, long n) {
    while (n > 0) {
        long r = k_sys(K_SYS_WRITE, fd, (long)(uintptr_t)s, n, 0, 0, 0);
        if (r <= 0) return;
        s += r;
        n -= r;
    }
}

static void k_trace(const char *msg, long v) {
    char line[192];
    int n = 0;
    while (msg[n] && n < 150) {
        line[n] = msg[n];
        n++;
    }
    line[n++] = '=';
    if (v < 0) {
        line[n++] = '-';
        v = -v;
    }
    {
        char d[24];
        int i = 0;
        unsigned long u = (unsigned long)v;
        do {
            d[i++] = (char)('0' + (int)(u % 10));
            u /= 10;
        } while (u);
        while (i) line[n++] = d[--i];
    }
    line[n++] = '\n';
    if (g_trace_fd >= 0) k_write_n(g_trace_fd, line, n);
    k_write_n(2, line, n);
}

static const char *k_machine_name(unsigned m) {
    switch (m) {
    case EM_X86_64: return "x86_64";
    case EM_AARCH64: return "aarch64";
    case 3: return "i386";
    case 40: return "arm";
    case 243: return "riscv64";
    default: return "unknown";
    }
}

// "this build can only run <host> Linux binaries" - the clean mismatch error.
static void k_arch_diag(const char *path, unsigned machine) {
    static char b[1024];
    char *p = b;
    p = k_stpcpy(p, "cannot run ");
    p = k_stpcpy(p, path ? path : "(null)");
    p = k_stpcpy(p, ": guest ELF is ");
    p = k_stpcpy(p, k_machine_name(machine));
    p = k_stpcpy(p, ", but this build can only run " KIMI_ARCH_NAME " Linux binaries");
    *p++ = '\n';
    *p = 0;
    k_write_all(2, "kimi-elf: ");
    k_write_all(2, b);
}

// ===========================================================================
// ELF64 loading
// ===========================================================================

// Captured in the parent before fork; read-only in the child.
static uint64_t g_hwcap, g_hwcap2, g_pagesz = 4096;
static uint64_t g_uid, g_gid;
static uint64_t g_vdso, g_minsigstksz;
static uint8_t g_random[16];

// ---------------------------------------------------------------------------
// Bookkeeping for in-process execve (k_exec_emulate, further down).
//
// A guest exec must replace the process image without fork, so we have to know
// exactly which mappings the loader owns: the current executable span, its
// interpreter span and the guest stack region. Everything here lives in
// libkimios.so's .bss, which is mapped outside the guest arena, so it survives
// the unmapping that an exec performs on the guest's own mappings.
// ---------------------------------------------------------------------------
typedef struct {
    int used;
    uint64_t base; // load bias (0 for ET_EXEC)
    uint64_t lo, hi; // page-aligned PT_LOAD span, in file/vaddr space
} k_img_span;

static k_img_span g_cur_exe, g_cur_itp; // image currently occupying the arena
static uint64_t g_stack_top, g_stack_lo; // guest stack region (top, first byte)
static char g_sysroot[512];              // sysroot of the current guest

// Lexically normalise an absolute guest path with the GUEST root as the floor:
// "/a/../b" -> "/b", "/../etc" -> "/etc", "//x//y" -> "/x/y", a trailing "/"
// dropped (the root keeps its one slash). Nothing above "/" survives, which is
// what a chroot does and what stops "/../../etc/passwd" from naming the host.
static int k_path_normalize(char *out, size_t cap, const char *path) {
    size_t o = 0;
    const char *p = path;
    if (!path || path[0] != '/' || cap < 2) return -1;
    out[o++] = '/';
    while (*p) {
        while (*p == '/') p++;
        if (!*p) break;
        const char *seg = p;
        size_t sl = 0;
        while (p[sl] && p[sl] != '/') sl++;
        p = seg + sl;
        if (sl == 1 && seg[0] == '.') continue;
        if (sl == 2 && seg[0] == '.' && seg[1] == '.') {
            if (o > 1) {
                o--;
                while (o > 1 && out[o - 1] != '/') o--;
            }
            continue;
        }
        if (o + sl + 1 >= cap) return -1;
        if (o > 1) out[o++] = '/';
        __builtin_memcpy(out + o, seg, sl);
        o += sl;
    }
    out[o] = 0;
    return 0;
}

// Normalise a path that lies under the sysroot with the SYSROOT as the floor,
// so a host path below it cannot climb above the guest root either.
static int k_norm_below_root(char *out, size_t cap, const char *in) {
    char tailbuf[1024], joined[1024];
    size_t slen = strlen(g_sysroot);
    const char *tail;
    if (!in || in[0] != '/' || !slen) return -1;
    tail = in;
    if (strncmp(in, g_sysroot, slen) == 0 && (in[slen] == 0 || in[slen] == '/'))
        tail = in + slen;
    if (!tail[0]) tail = "/";
    if (k_path_normalize(tailbuf, sizeof tailbuf, tail) != 0) return -1;
    if (k_join(joined, sizeof joined, g_sysroot, tailbuf, 0) != 0) return -1;
    return k_join(out, cap, joined, 0, 0);
}

// Normalise a guest path when it can climb (".."): returns a pointer to either
// the caller's path or nb. Paths without ".." cost one strstr.
static const char *k_norm_guest_path(const char *path, char *nb, size_t cap) {
    if (!path || path[0] != '/' || !strstr(path, "..")) return path;
    if (k_path_normalize(nb, cap, path) != 0) return 0; // -ENAMETOOLONG
    return nb;
}


typedef struct {
    uint64_t base;    // load bias (0 for ET_EXEC)
    uint64_t entry;   // absolute entry address
    uint64_t phdr;    // absolute address of the program header table
    uint64_t phent;   // e_phentsize
    uint64_t phnum;   // e_phnum
    uint64_t lo, hi;  // page-aligned span of all PT_LOAD segments (vaddrs)
    int type;         // ET_EXEC or ET_DYN
    char interp[256]; // PT_INTERP payload ("" when static)
} kimi_elf_info;

#define KIMI_MAX_PH 512
#define KIMI_PH_BUF (KIMI_MAX_PH * 64)
#define KIMI_MAX_IMAGE (1ull << 40) // 1 TiB sanity cap for one reservation

static Elf64_Phdr g_ph[KIMI_MAX_PH];

// Validate and map one ELF image (the executable or its interpreter).
static int map_elf(const char *path, kimi_elf_info *out) {
    memset(out, 0, sizeof *out);
    if (!path || !path[0]) return KE_ARG;

    long fd = k_open_untrapped(path, O_RDONLY, 0);
    if (fd < 0) {
        k_diag("cannot open ", path, "");
        return KE_OPEN;
    }
    long fsz = k_sys(K_SYS_LSEEK, fd, 0, 2 /*SEEK_END*/, 0, 0, 0);
    if (fsz < (long)sizeof(Elf64_Ehdr)) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("not an ELF file: ", path, "");
        return KE_FORMAT;
    }
    uint64_t fsize = (uint64_t)fsz;

    Elf64_Ehdr eh;
    if (k_pread((int)fd, &eh, (long)sizeof eh, 0) != (long)sizeof eh) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        return KE_IO;
    }
    if (eh.e_ident[EI_MAG0] != 0x7f || eh.e_ident[EI_MAG1] != 'E' ||
        eh.e_ident[EI_MAG2] != 'L' || eh.e_ident[EI_MAG3] != 'F' ||
        eh.e_ident[EI_CLASS] != ELFCLASS64 || eh.e_ident[EI_DATA] != ELFDATA2LSB ||
        eh.e_ident[EI_VERSION] != EV_CURRENT || eh.e_version != EV_CURRENT) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("malformed ELF header: ", path, "");
        return KE_FORMAT;
    }
    if (eh.e_machine != KIMI_EM_MACHINE) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_arch_diag(path, eh.e_machine);
        return KE_ARCH;
    }
    if (eh.e_type != ET_EXEC && eh.e_type != ET_DYN) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("not an executable/shared object: ", path, "");
        return KE_FORMAT;
    }
    if (eh.e_phentsize < sizeof(Elf64_Phdr) || eh.e_phnum == 0 ||
        eh.e_phnum > KIMI_MAX_PH) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("bad program header count/size: ", path, "");
        return KE_FORMAT;
    }
    uint64_t phtotal = (uint64_t)eh.e_phnum * (uint64_t)eh.e_phentsize;
    if (phtotal > KIMI_PH_BUF || eh.e_phoff > fsize || phtotal > fsize - eh.e_phoff) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("program headers outside file: ", path, "");
        return KE_FORMAT;
    }

    static uint8_t phbuf[KIMI_PH_BUF];
    if (k_pread((int)fd, phbuf, (long)phtotal, eh.e_phoff) != (long)phtotal) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        return KE_IO;
    }
    int nph = (int)eh.e_phnum;
    for (int i = 0; i < nph; i++)
        memcpy(&g_ph[i], phbuf + (uint64_t)i * eh.e_phentsize, sizeof(Elf64_Phdr));

    // First pass: locate PT_INTERP, validate loadable segments, compute span.
    uint64_t lo = ~0ull, hi = 0;
    int nload = 0;
    int have_interp = 0;
    for (int i = 0; i < nph; i++) {
        const Elf64_Phdr *p = &g_ph[i];
        if (p->p_type == PT_INTERP && !have_interp) {
            uint64_t n = p->p_filesz;
            if (p->p_offset > fsize || n > fsize - p->p_offset || n == 0) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                k_diag("bad PT_INTERP: ", path, "");
                return KE_FORMAT;
            }
            if (n >= sizeof out->interp) n = sizeof out->interp - 1;
            if (k_pread((int)fd, out->interp, (long)n, p->p_offset) != (long)n) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                return KE_IO;
            }
            out->interp[n] = 0;
            // Reject a missing NUL terminator inside the segment.
            if (k_strlen(out->interp) > (long)n) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                k_diag("unterminated PT_INTERP: ", path, "");
                return KE_FORMAT;
            }
            have_interp = 1;
            continue;
        }
        if (p->p_type != PT_LOAD || p->p_memsz == 0) continue;
        if (p->p_filesz > p->p_memsz || p->p_offset > fsize ||
            p->p_filesz > fsize - p->p_offset) {
            k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
            k_diag("segment outside file: ", path, "");
            return KE_FORMAT;
        }
        if (p->p_vaddr + p->p_memsz < p->p_vaddr) {
            k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
            k_diag("segment address overflow: ", path, "");
            return KE_FORMAT;
        }
        uint64_t s = p->p_vaddr & ~(g_pagesz - 1);
        uint64_t e = (p->p_vaddr + p->p_memsz + g_pagesz - 1) & ~(g_pagesz - 1);
        if (s < lo) lo = s;
        if (e > hi) hi = e;
        nload++;
    }
    if (nload == 0 || lo >= hi || (hi - lo) > KIMI_MAX_IMAGE) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("no loadable segments: ", path, "");
        return KE_TOOBIG;
    }
    if (eh.e_entry < lo || eh.e_entry >= hi) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("entry point outside image: ", path, "");
        return KE_FORMAT;
    }

    uint64_t span = hi - lo;
    uint64_t base;
    if (eh.e_type == ET_EXEC) {
        // Fixed-address image: it must be mapped exactly where it was linked,
        // because a non-PIE ET_EXEC bakes absolute addresses into its code.
        // NEVER fall back to a blind MAP_FIXED here: that would silently
        // unmap the loader's own .so or the ART runtime if the range is taken.
        // MAP_FIXED_NOREPLACE fails atomically when anything is mapped there;
        // report a clean, actionable error instead (requires kernel >= 4.17,
        // which every Android 10+ device and the x86_64 emulator satisfy).
        void *res = (void *)k_sys(K_SYS_MMAP, (long)lo, (long)span, PROT_NONE,
                                  MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                                  -1, 0);
        if ((long)res < 0) {
            k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
            k_diag("cannot map non-PIE ET_EXEC at its linked address for ", path,
                   " (range already in use; rebuild the guest as PIE)");
            return KE_MAP;
        }
        base = 0;
    } else {
        // PIE: reserve anywhere, then bias vaddrs by the reservation address.
        void *res = (void *)k_sys(K_SYS_MMAP, 0, (long)span, PROT_NONE,
                                  MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if ((long)res < 0) {
            k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
            k_diag("cannot reserve address space for ", path, "");
            return KE_MAP;
        }
        base = (uint64_t)res - lo;
    }

    // Program header address for AT_PHDR (prefer the explicit PT_PHDR).
    uint64_t phdr_va = 0;
    int found_phdr = 0;
    for (int i = 0; i < nph; i++) {
        if (g_ph[i].p_type == PT_PHDR && g_ph[i].p_vaddr != 0) {
            phdr_va = base + g_ph[i].p_vaddr;
            found_phdr = 1;
            break;
        }
    }
    if (!found_phdr) {
        for (int i = 0; i < nph; i++) {
            const Elf64_Phdr *p = &g_ph[i];
            if (p->p_type != PT_LOAD || p->p_filesz == 0) continue;
            if (eh.e_phoff >= p->p_offset && eh.e_phoff < p->p_offset + p->p_filesz) {
                phdr_va = base + p->p_vaddr + (eh.e_phoff - p->p_offset);
                found_phdr = 1;
                break;
            }
        }
    }
    if (!found_phdr) {
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        k_diag("cannot locate phdr table in ", path, "");
        return KE_FORMAT;
    }

    // Map each PT_LOAD inside the reservation.
    for (int i = 0; i < nph; i++) {
        const Elf64_Phdr *p = &g_ph[i];
        if (p->p_type != PT_LOAD || p->p_memsz == 0) continue;
        uint64_t va = base + p->p_vaddr;
        uint64_t seg_end = va + p->p_memsz;
        uint64_t map_start = va & ~(g_pagesz - 1);
        uint64_t map_end = (seg_end + g_pagesz - 1) & ~(g_pagesz - 1);
        int prot = (p->p_flags & PF_R ? PROT_READ : 0) |
                   (p->p_flags & PF_W ? PROT_WRITE : 0) |
                   (p->p_flags & PF_X ? PROT_EXEC : 0);

        int congruent = ((p->p_offset ^ p->p_vaddr) & (g_pagesz - 1)) == 0;
        if (p->p_filesz != 0 && congruent) {
            // Fast path: file-backed private mapping (page cache shared, text
            // executable without execmod because the file is unmodified).
            uint64_t file_end = (va + p->p_filesz + g_pagesz - 1) & ~(g_pagesz - 1);
            uint64_t off_page = p->p_offset & ~(g_pagesz - 1);
            void *m = (void *)k_sys(K_SYS_MMAP, (long)map_start,
                                    (long)(file_end - map_start), prot,
                                    MAP_PRIVATE | MAP_FIXED, fd, (long)off_page);
            if ((long)m < 0) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                k_diag("file mapping failed for ", path, "");
                return KE_MAP;
            }
            if (map_end > file_end) {
                void *z = (void *)k_sys(K_SYS_MMAP, (long)file_end,
                                        (long)(map_end - file_end), prot,
                                        MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
                if ((long)z < 0) {
                    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                    k_diag("bss mapping failed for ", path, "");
                    return KE_MAP;
                }
            }
            // Zero the partial page between p_filesz and p_memsz. Anonymous
            // pages are already zero; only the shared file page needs work.
            uint64_t bss_start = va + p->p_filesz;
            uint64_t bss_end = seg_end < file_end ? seg_end : file_end;
            if (bss_end > bss_start) {
                if (prot & PROT_WRITE) {
                    memset((void *)bss_start, 0, (size_t)(bss_end - bss_start));
                } else {
                    // Read-only segment with a bss tail (rare): temporarily add
                    // write permission, zero, then restore the original prot.
                    if (k_sys(K_SYS_MPROTECT, (long)map_start,
                              (long)(map_end - map_start),
                              PROT_READ | PROT_WRITE, 0, 0, 0) == 0) {
                        memset((void *)bss_start, 0, (size_t)(bss_end - bss_start));
                        k_sys(K_SYS_MPROTECT, (long)map_start,
                              (long)(map_end - map_start), prot, 0, 0, 0);
                    }
                }
            }
        } else {
            // Slow path: p_offset/p_vaddr are not page-congruent (or pure bss).
            // Map anonymous RW, copy the file bytes, zero the tail, then apply
            // the final protection.
            void *m = (void *)k_sys(K_SYS_MMAP, (long)map_start,
                                    (long)(map_end - map_start),
                                    PROT_READ | PROT_WRITE,
                                    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
            if ((long)m < 0) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                k_diag("anonymous mapping failed for ", path, "");
                return KE_MAP;
            }
            if (p->p_filesz != 0 &&
                k_pread((int)fd, (void *)va, (long)p->p_filesz, p->p_offset) !=
                    (long)p->p_filesz) {
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                k_diag("segment read failed for ", path, "");
                return KE_IO;
            }
            if (p->p_memsz > p->p_filesz)
                memset((void *)(va + p->p_filesz), 0,
                       (size_t)(p->p_memsz - p->p_filesz));
            if (prot != (PROT_READ | PROT_WRITE))
                k_sys(K_SYS_MPROTECT, (long)map_start, (long)(map_end - map_start),
                      prot, 0, 0, 0);
        }
    }
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);

    out->base = base;
    out->entry = base + eh.e_entry;
    out->phdr = phdr_va;
    out->phent = eh.e_phentsize;
    out->phnum = eh.e_phnum;
    out->lo = lo;
    out->hi = hi;
    out->type = eh.e_type;
    return KE_OK;
}

static int k_is_file(const char *path) {
    long fd = k_open_untrapped(path, O_RDONLY, 0);
    if (fd < 0) return 0;
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    return 1;
}

// Resolve PT_INTERP inside the guest root. Accepts absolute sysroot layouts
// (Alpine /lib/ld-musl-<arch>.so.1, Debian /lib64/ld-linux-<arch>.so.2) and
// distro variants that keep the loader under /usr/lib.
static int resolve_interp(const char *sysroot, const char *interp, char *out,
                          size_t cap) {
    const char *base = k_basename(interp);
    static char cand[1024];

    if (interp[0] == '/') {
        if (k_join(cand, sizeof cand, sysroot, interp, NULL) == 0 && k_is_file(cand)) goto found;
        if (k_join(cand, sizeof cand, sysroot, "/usr", interp) == 0 && k_is_file(cand)) goto found;
    } else {
        if (k_join(cand, sizeof cand, sysroot, "/", interp) == 0 && k_is_file(cand)) goto found;
    }
    if (k_join(cand, sizeof cand, sysroot, "/usr/lib/", base) == 0 && k_is_file(cand)) goto found;
    if (k_join(cand, sizeof cand, sysroot, "/lib/", base) == 0 && k_is_file(cand)) goto found;
    if (k_join(cand, sizeof cand, sysroot, "/lib64/", base) == 0 && k_is_file(cand)) goto found;
    if (k_join(cand, sizeof cand, sysroot, "/usr/lib64/", base) == 0 && k_is_file(cand)) goto found;
    // Last resort: an unmodified absolute path (host root == guest root, useful
    // for the host validation harness when sysroot is the real root).
    if (interp[0] == '/' && k_is_file(interp)) {
        if (k_strlen(interp) + 1 > (long)cap) return KE_INTERP;
        k_stpcpy(out, interp);
        return KE_OK;
    }
    return KE_INTERP;

found:
    if (k_strlen(cand) + 1 > (long)cap) return KE_INTERP;
    k_stpcpy(out, cand);
    return KE_OK;
}

// ===========================================================================
// Guest environment: make a distro ldso find its libraries inside the sysroot
// ===========================================================================
//
// glibc's ld.so has compiled-in absolute defaults (/lib, /lib64, /usr/lib,
// /usr/lib64, plus multiarch dirs) that do NOT point at the sysroot, and we
// never chroot() (the guest must still see /proc etc.). It does honour
// LD_LIBRARY_PATH unconditionally (we are not AT_SECURE), so the loader
// prepends the sysroot's library directories. musl only reads LD_LIBRARY_PATH
// too, so the same mechanism covers both ABIs. A /etc/ld.so.cache is not
// synthesized: glibc treats a missing cache as "no cached entries" and falls
// back to the default + LD_LIBRARY_PATH search, which is exactly what we want.

#if defined(__x86_64__)
static const char *const k_lib_subdirs[] = {
    "/lib", "/lib64", "/usr/lib", "/usr/lib64",
    "/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu", NULL,
};
#else
static const char *const k_lib_subdirs[] = {
    "/lib", "/usr/lib", "/lib/aarch64-linux-gnu", "/usr/lib/aarch64-linux-gnu", NULL,
};
#endif

#define KIMI_ENV_MAX 140
#define KIMI_ENV_STORE 8192

// Copy envp, replacing LD_LIBRARY_PATH with one that also covers the sysroot.
static int env_prepare(const char *sysroot, char *const envp[], char *out[],
                       int outcap, char *store, size_t storecap) {
    static char value[4096];
    size_t v = 0;
    const char *old = NULL;
    int n = 0, i = 0;

    while (envp && envp[i] && i < KIMI_ENV_MAX) {
        const char *e = envp[i];
        if (e && strncmp(e, "LD_LIBRARY_PATH=", 16) == 0) {
            old = e + 16;
        } else if (e && n < outcap - 1) {
            out[n++] = (char *)e;
        }
        i++;
    }

    if (old && old[0]) {
        size_t l = (size_t)k_strlen(old);
        if (l >= sizeof value) l = sizeof value - 1;
        memcpy(value, old, l);
        v = l;
    }
    for (const char *const *d = k_lib_subdirs; *d; d++) {
        size_t ls = sysroot[0] ? (size_t)k_strlen(sysroot) : 0;
        size_t ld = (size_t)k_strlen(*d);
        size_t need = ls + ld + (v ? 1 : 0);
        if (v + need + 1 > sizeof value) continue;
        if (v) value[v++] = ':';
        if (ls) { memcpy(value + v, sysroot, ls); v += ls; }
        memcpy(value + v, *d, ld);
        v += ld;
    }
    value[v] = 0;

    size_t need = 16 + v + 1;
    if (need <= storecap) {
        memcpy(store, "LD_LIBRARY_PATH=", 16);
        memcpy(store + 16, value, v + 1);
        out[n++] = store;
    }
    if (n < outcap) out[n] = NULL;
    return n;
}

// ===========================================================================
// SysV startup stack + auxv
// ===========================================================================

#define KIMI_STACK_SZ (16u * 1024u * 1024u)
#define KIMI_FRAME_BUF 65536
#define KIMI_MAX_ARGV 64
#define KIMI_MAX_ENVP 128

// Layout (low -> high): argc, argv[], NULL, envp[], NULL, auxv pairs, AT_NULL,
// strings (argv..., envp..., platform), 16 random bytes. The kernel convention
// is preserved so musl's ldso, glibc's rtld and libuv's process-title code all
// see what they expect (argv[0] must be the lowest string; libuv computes the
// argv block size as argv[last]+len - argv[0] and underflows otherwise).
static uint64_t build_stack(uint64_t stack_top, const kimi_elf_info *exe,
                            const kimi_elf_info *interp, char *const argv[],
                            char *const envp[]) {
    static uint8_t buf[KIMI_FRAME_BUF];
    memset(buf, 0, sizeof buf);
    long cur = KIMI_FRAME_BUF;
    int argc = 0, envc = 0;

    while (argv && argv[argc] && argc < KIMI_MAX_ARGV) argc++;
    while (envp && envp[envc] && envc < KIMI_MAX_ENVP) envc++;
    if (argc < 1) argc = 1;

    cur -= 16; // AT_RANDOM payload
    long random_off = cur;
    memcpy(buf + cur, g_random, 16);

    long plat_len = (long)k_strlen(KIMI_ARCH_NAME) + 1;
    cur -= plat_len;
    long plat_off = cur;
    memcpy(buf + cur, KIMI_ARCH_NAME, (size_t)plat_len);

    long arg_off[KIMI_MAX_ARGV];
    long env_off[KIMI_MAX_ENVP];
    long strbytes = 0;
    for (int i = 0; i < argc; i++)
        strbytes += (long)k_strlen(argv ? (argv[i] ? argv[i] : "") : "") + 1;
    for (int i = 0; i < envc; i++) strbytes += (long)k_strlen(envp[i]) + 1;
    if (strbytes > cur) return 0;

    long pos = cur - strbytes;
    for (int i = 0; i < argc; i++) {
        const char *s = argv ? (argv[i] ? argv[i] : "") : "";
        long l = (long)k_strlen(s) + 1;
        arg_off[i] = pos;
        memcpy(buf + pos, s, (size_t)l);
        pos += l;
    }
    for (int i = 0; i < envc; i++) {
        long l = (long)k_strlen(envp[i]) + 1;
        env_off[i] = pos;
        memcpy(buf + pos, envp[i], (size_t)l);
        pos += l;
    }
    cur -= strbytes;

    // Auxiliary vector. AT_BASE is the interpreter base (0 for static, which is
    // what both musl and glibc expect); AT_ENTRY/AT_PHDR always describe the
    // executable.
    uint64_t av[24][2];
    int nauxv = 0;
#define K_AV(t, v) do { av[nauxv][0] = (uint64_t)(t); av[nauxv][1] = (uint64_t)(v); nauxv++; } while (0)
    K_AV(AT_PHDR, exe->phdr);
    K_AV(AT_PHENT, exe->phent);
    K_AV(AT_PHNUM, exe->phnum);
    K_AV(AT_PAGESZ, g_pagesz);
    K_AV(AT_BASE, interp ? interp->base : 0);
    K_AV(AT_FLAGS, 0);
    K_AV(AT_ENTRY, exe->entry);
    K_AV(AT_UID, g_uid);
    K_AV(AT_EUID, g_uid);
    K_AV(AT_GID, g_gid);
    K_AV(AT_EGID, g_gid);
    K_AV(AT_HWCAP, g_hwcap);
    K_AV(AT_HWCAP2, g_hwcap2);
    K_AV(AT_CLKTCK, 100);
    K_AV(AT_SECURE, 0);
    K_AV(AT_RANDOM, 0);   // patched below
    K_AV(AT_EXECFN, 0);   // patched below
    K_AV(AT_PLATFORM, 0); // patched below
    if (g_vdso) K_AV(AT_SYSINFO_EHDR, g_vdso);
    if (g_minsigstksz) K_AV(AT_MINSIGSTKSZ, g_minsigstksz);
    K_AV(AT_NULL, 0);
#undef K_AV

    cur &= ~15l;
    long structured = 8 + 8 * (argc + 1) + 8 * (envc + 1) + 16 * nauxv;
    if (structured & 15) structured += 8; // keep the initial SP 16-byte aligned
    if (cur - structured < 0) return 0;

    long sp_off = cur - structured;
    long argc_off = sp_off;
    long argv_off = argc_off + 8;
    long envp_off = argv_off + 8 * argc + 8;
    long auxv_off = envp_off + 8 * envc + 8;

    uint64_t base = stack_top - KIMI_FRAME_BUF;
    uint64_t random_va = base + (uint64_t)random_off;
    uint64_t plat_va = base + (uint64_t)plat_off;
    uint64_t argv0_va = base + (uint64_t)arg_off[0];
    for (int i = 0; i < nauxv; i++) {
        if (av[i][0] == AT_RANDOM) av[i][1] = random_va;
        else if (av[i][0] == AT_EXECFN) av[i][1] = argv0_va;
        else if (av[i][0] == AT_PLATFORM) av[i][1] = plat_va;
    }

    uint64_t ac = (uint64_t)argc;
    memcpy(buf + argc_off, &ac, 8);
    for (int i = 0; i < argc; i++) {
        uint64_t va = base + (uint64_t)arg_off[i];
        memcpy(buf + argv_off + 8 * i, &va, 8);
    }
    for (int i = 0; i < envc; i++) {
        uint64_t va = base + (uint64_t)env_off[i];
        memcpy(buf + envp_off + 8 * i, &va, 8);
    }
    for (int i = 0; i < nauxv; i++) {
        memcpy(buf + auxv_off + 16 * i, &av[i][0], 8);
        memcpy(buf + auxv_off + 16 * i + 8, &av[i][1], 8);
    }

    uint64_t sp = stack_top - (uint64_t)(KIMI_FRAME_BUF - sp_off);
    memcpy((void *)sp, buf + sp_off, (size_t)(KIMI_FRAME_BUF - sp_off));
    return sp;
}

// ===========================================================================
// Signal trampolines / handlers
// ===========================================================================
//
// Guest handlers are installed with raw rt_sigaction + SA_RESTORER, never
// bionic sigaction(): bionic wraps handlers in its sigchain dispatcher, which
// reads bionic TLS. The guest thread's TLS register belongs to the guest libc,
// so the dispatcher null-derefs the first time a signal arrives. Our handlers
// are no_stack_protector so they never touch TLS-relative state either.

#ifndef SA_RESTORER
#define SA_RESTORER 0x04000000UL
#endif
#define K_SA_SIGINFO 4UL

struct k_sigaction {
    void *handler;
    unsigned long flags;
    void *restorer;
    uint64_t mask;
};

#if defined(__aarch64__)

__attribute__((naked)) static void k_sigreturn(void) {
    __asm__ volatile("mov x8, #139\n\tsvc #0\n\t"); // rt_sigreturn
}

static inline void k_sig_set_result(void *ucv, long v) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uc->uc_mcontext.regs[0] = (uint64_t)v;
}

// Only step over the syscall when the trap pc really points at one: on some
// kernels the seccomp trap is delivered just past the instruction, and an
// unconditional +4 then lands mid-instruction (guest dies SIGILL).
static inline void k_sig_advance(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uint64_t pc = (uint64_t)uc->uc_mcontext.pc;
    uint32_t insn;
    __builtin_memcpy(&insn, (const void *)(uintptr_t)pc, sizeof insn);
    if (insn == 0xd4000001u) // `svc #0`
        uc->uc_mcontext.pc = pc + 4;
}

static inline long k_sig_arg(void *ucv, int i) {
    ucontext_t *uc = (ucontext_t *)ucv;
    if (i < 0 || i > 5) return 0;
    return (long)uc->uc_mcontext.regs[i];
}

static inline uint64_t k_sig_pc(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    return (uint64_t)uc->uc_mcontext.pc;
}

static inline uint64_t k_sig_sp(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    return (uint64_t)uc->uc_mcontext.sp;
}

// The kernel starts a clone(2) child with %sp == child_stack; the signal
// context restore would hand it the parent's %sp instead (see the x86_64 twin).
static inline void k_sig_set_sp(void *ucv, uint64_t sp) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uc->uc_mcontext.sp = sp;
}

// Rewrite the pending signal context into a fresh process start, exactly like
// the kernel's exec path: every general register zero, SP pointing at argc,
// PC at the entry point, and an empty signal mask (exec clears the mask).
// x0 is the rtld_fini argument the dynamic linker expects to be 0.
__attribute__((no_stack_protector))
static void k_exec_redirect(void *ucv, uint64_t entry, uint64_t sp) {
    ucontext_t *uc = (ucontext_t *)ucv;
    for (int i = 0; i < 31; i++) uc->uc_mcontext.regs[i] = 0;
    uc->uc_mcontext.sp = sp;
    uc->uc_mcontext.pc = entry;
    uint64_t empty = 0;
    __builtin_memcpy(&uc->uc_sigmask, &empty, sizeof empty);
}

#else // __x86_64__

__attribute__((naked)) static void k_sigreturn(void) {
    __asm__ volatile("movq $15, %rax\n\tsyscall\n\t"); // rt_sigreturn
}

static inline void k_sig_set_result(void *ucv, long v) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uc->uc_mcontext.gregs[REG_RAX] = (uint64_t)v;
}

// Step over the 2-byte `syscall` only when the trap pc points at one; a blind
// +2 on a kernel that already advanced pc skips a real instruction and the
// guest dies with SIGILL.
static inline void k_sig_advance(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uint64_t pc = (uint64_t)uc->uc_mcontext.gregs[REG_RIP];
    const unsigned char *p = (const unsigned char *)(uintptr_t)pc;
    if (p[0] == 0x0f && p[1] == 0x05)
        uc->uc_mcontext.gregs[REG_RIP] = pc + 2;
}

// Syscall argument order is rdi, rsi, rdx, r10, r8, r9.
static inline long k_sig_arg(void *ucv, int i) {
    ucontext_t *uc = (ucontext_t *)ucv;
    static const int regs[6] = { REG_RDI, REG_RSI, REG_RDX, REG_R10, REG_R8,
                                 REG_R9 };
    if (i < 0 || i > 5) return 0;
    return (long)uc->uc_mcontext.gregs[regs[i]];
}

static inline uint64_t k_sig_pc(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    return (uint64_t)uc->uc_mcontext.gregs[REG_RIP];
}

static inline uint64_t k_sig_sp(void *ucv) {
    ucontext_t *uc = (ucontext_t *)ucv;
    return (uint64_t)uc->uc_mcontext.gregs[REG_RSP];
}

// The kernel starts a clone(2) child with %rsp == child_stack. Our fork-based
// emulation returns through the signal context, which would restore the
// parent's %rsp instead, so the child has to be given the stack explicitly.
static inline void k_sig_set_sp(void *ucv, uint64_t sp) {
    ucontext_t *uc = (ucontext_t *)ucv;
    uc->uc_mcontext.gregs[REG_RSP] = (greg_t)sp;
}

// Rewrite the pending signal context into a fresh process start, exactly like
// the kernel's exec path: every general register zero (rdx = rtld_fini and
// rbp = frame pointer included, which is what the static _start expects), SP
// pointing at argc, RIP at the entry point, empty signal mask.
__attribute__((no_stack_protector))
static void k_exec_redirect(void *ucv, uint64_t entry, uint64_t sp) {
    ucontext_t *uc = (ucontext_t *)ucv;
    static const int zero_regs[] = {
        REG_RAX, REG_RBX, REG_RCX, REG_RDX, REG_RSI, REG_RDI, REG_RBP,
        REG_R8,  REG_R9,  REG_R10, REG_R11, REG_R12, REG_R13, REG_R14, REG_R15,
    };
    for (unsigned i = 0; i < sizeof zero_regs / sizeof zero_regs[0]; i++)
        uc->uc_mcontext.gregs[zero_regs[i]] = 0;
    uc->uc_mcontext.gregs[REG_RIP] = (greg_t)entry;
    uc->uc_mcontext.gregs[REG_RSP] = (greg_t)sp;
    uint64_t empty = 0;
    __builtin_memcpy(&uc->uc_sigmask, &empty, sizeof empty);
}

#endif

static void k_install_sig(int sig, void *handler) {
    struct k_sigaction ksa;
    ksa.handler = handler;
    ksa.flags = K_SA_SIGINFO | SA_RESTORER;
    ksa.restorer = (void *)k_sigreturn;
    ksa.mask = 0;
    k_sys(K_SYS_RT_SIGACTION, sig, (long)&ksa, 0, 8, 0, 0);
}

static void k_sig_default(int sig) {
    struct k_sigaction dfl;
    dfl.handler = (void *)0; // SIG_DFL
    dfl.flags = 0;
    dfl.restorer = 0;
    dfl.mask = 0;
    k_sys(K_SYS_RT_SIGACTION, sig, (long)&dfl, 0, 8, 0, 0);
}

static char *hex64(char *p, uint64_t v);
static long k_seccomp_emulate(long nr, void *ucv);
static long k_exec_emulate(long nr, void *ucv);
static void k_pipe2_probe(void);
static int k_fmt_udec(char *out, uint64_t v);
// Trap logging costs a write and lands in the guest's capture when liblog
// cannot reach logd (it falls back to stderr), so it is opt-in: create
// /disk/pet/seccomp_trace to turn it on.
static int g_seccomp_trace;

__attribute__((no_stack_protector))
static void sigsys_handler(int sig, siginfo_t *si, void *ucv) {
    if (si->si_code == SYS_SECCOMP) {
        if (g_elf_trace) k_trace("TRAP nr", (long)*(int *)((char *)si + 24));
        // Android's seccomp filter answers blocked syscalls with a SIGSYS
        // trap; musl/libuv/glibc probe them expecting ENOSYS fallback.
        // NOTE: a trap only helps when the policy is SECCOMP_RET_TRAP. Some
        // filters use SECCOMP_RET_KILL_PROCESS, which cannot be caught here
        // (observed: busybox applets on an API 35 x86_64 AVD exit 159 with no
        // handler entry, while `busybox` and `busybox --help` succeed).
        // Log the trapped syscall number: Android's filter reports it in
        // `si_syscall` (offset 24 on every 64-bit kernel layout) and the
        // exact `syscall` instruction address in `si_call_addr` (offset 16).
        // Without this line a SIGSYS death is undiagnosable on device.
        // It must NOT go through liblog: __android_log_write opens
        // /dev/pmsg0, and our own filter traps openat, so logging from this
        // handler died with a nested SIGSYS (SIGSYS is blocked while we run,
        // so the nested trap is fatal). Only write(2) and the already-open
        // trace fd are safe here.
        if (g_seccomp_trace) {
            char buf[160];
            char *p = buf;
            const char *m = "GUEST-SECCOMP nr=";
            while (*m) *p++ = *m++;
            long nr = (long)*(int *)((char *)si + 24);
            uint64_t ca = *(uint64_t *)((char *)si + 16);
            if (nr < 0) {
                *p++ = '-';
                nr = -nr;
            }
            char d[24];
            int i = 0;
            if (!nr) d[i++] = '0';
            while (nr) {
                d[i++] = (char)('0' + (int)(nr % 10));
                nr /= 10;
            }
            while (i) *p++ = d[--i];
            m = " pc=";
            while (*m) *p++ = *m++;
            p = hex64(p, k_sig_pc(ucv));
            m = " call=";
            while (*m) *p++ = *m++;
            p = hex64(p, ca);
            *p++ = '\n';
            {
                long n = (long)(p - buf);
                if (g_trace_fd >= 0) k_write_n(g_trace_fd, buf, n);
                k_write_n(2, buf, n);
            }
        }
        {
            long nr = (long)*(int *)((char *)si + 24);
            if (nr == K_NR_EXECVE || nr == K_NR_EXECVEAT) {
                // exec is emulated here because the kernel will not run the
                // image (SELinux execute_no_trans on the app data dir). On
                // success the ucontext already points at the new image, so
                // return *without* stepping over the syscall: the pending
                // rt_sigreturn installs the new RIP/RSP instead.
                long er = k_exec_emulate(nr, ucv);
                if (er == 0) return;
                if (g_seccomp_trace) {
                    k_trace("EXECFAIL nr", nr);
                    k_trace("EXECFAIL rc", er);
                }
                k_sig_set_result(ucv, er); // exec failure: -errno, like the kernel
                k_sig_advance(ucv);
                return;
            }
            k_sig_set_result(ucv, k_seccomp_emulate(nr, ucv));
            k_sig_advance(ucv);
        }
        return;
    }
    {
        char buf[96];
        char *p = buf;
        const char *m = "GUEST-SIGSYS code=";
        while (*m) *p++ = *m++;
        long code = (long)si->si_code;
        if (code < 0) {
            *p++ = '-';
            code = -code;
        }
        if (code > 99) code = 99;
        *p++ = (char)('0' + (int)(code / 10));
        *p++ = (char)('0' + (int)(code % 10));
        m = " pc=";
        while (*m) *p++ = *m++;
        p = hex64(p, k_sig_pc(ucv));
        *p++ = '\n';
        {
            long n = (long)(p - buf);
            if (g_trace_fd >= 0) k_write_n(g_trace_fd, buf, n);
            k_write_n(2, buf, n);
        }
    }
    k_sig_default(sig); // not a seccomp trap: real SIGSYS -> fatal
}

// ---------------- guest fatal-signal diagnostics ----------------
static char *hex64(char *p, uint64_t v) {
    static const char d[] = "0123456789abcdef";
    *p++ = '0';
    *p++ = 'x';
    for (int i = 60; i >= 0; i -= 4) *p++ = d[(v >> i) & 15];
    return p;
}

__attribute__((no_stack_protector))
static void fatal_handler(int sig, siginfo_t *si, void *ucv) {
    char buf[192];
    char *p = buf;
    const char *m = "GUEST-FATAL sig=";
    while (*m) *p++ = *m++;
    *p++ = (char)('0' + (sig / 10 % 10));
    *p++ = (char)('0' + (sig % 10));
    m = " addr=";
    while (*m) *p++ = *m++;
    p = hex64(p, (uint64_t)(uintptr_t)si->si_addr);
    m = " pc=";
    while (*m) *p++ = *m++;
    p = hex64(p, k_sig_pc(ucv));
    *p++ = '\n';
    k_sys(K_SYS_WRITE, 2, (long)buf, (long)(p - buf), 0, 0, 0);
    k_sig_default(sig);
}

static void kimi_fatal_diagnose_install(void) {
    int sigs[] = { SIGSEGV, SIGBUS, SIGILL, SIGABRT, SIGFPE };
    for (unsigned i = 0; i < sizeof sigs / sizeof sigs[0]; i++)
        k_install_sig(sigs[i], (void *)fatal_handler);
}

static void install_sigsys_shim(void) {
    k_install_sig(SIGSYS, (void *)sigsys_handler);
    kimi_fatal_diagnose_install();
}

// A real execve resets every caught disposition to SIG_DFL and empties the
// signal mask. The emulated exec must do the same: the old image's handlers
// point into memory that is unmapped at commit time, so the first signal
// delivered to the new image (busybox ash's SIGCHLD after a posix_spawn)
// jumps to a dead address and dies with SEGV at a garbage RIP.
// A real execve closes every descriptor marked FD_CLOEXEC before the new image
// starts. This emulation keeps the process alive, so the close has to happen
// by hand: walk /proc/self/fd, ask each descriptor for FD_CLOEXEC and close it.
// Skipping this made `git clone` hang forever - the exec'd child kept a copy of
// the parent's CLOEXEC pipe end, so the parent blocked in read() waiting for an
// EOF that could never arrive (measured: clone's upload-pack child wrote its
// advertisement and waited for a request while the parent sat in read()).
struct k_dent64 {
    uint64_t d_ino;
    int64_t d_off;
    uint16_t d_reclen;
    uint8_t d_type;
    char d_name[1];
} __attribute__((packed));

static void k_exec_close_cloexec(void) {
    long dfd = k_safe_open("/proc/self/fd", O_DIRECTORY, 0);
    if (dfd < 0) return;
    char buf[2048];
    for (;;) {
        long n = k_sys(K_SYS_GETDENTS64, dfd, (long)(uintptr_t)buf,
                       (long)sizeof buf, 0, 0, 0);
        if (n <= 0) break;
        long off = 0;
        while (off + 19 <= n) {
            struct k_dent64 *d = (struct k_dent64 *)(void *)(buf + off);
            long fd = 0;
            const char *nm = d->d_name;
            while (*nm >= '0' && *nm <= '9') fd = fd * 10 + (*nm++ - '0');
            if (nm != d->d_name && fd > 2 && fd != dfd &&
                (k_sys(K_SYS_FCNTL, fd, F_GETFD, 0, 0, 0, 0) & FD_CLOEXEC))
                k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
            if (d->d_reclen < 19) break;
            off += d->d_reclen;
        }
    }
    k_sys(K_SYS_CLOSE, dfd, 0, 0, 0, 0, 0);
}

static void k_exec_reset_signals(void) {
    // SIGSYS stays ours: it is the compat trap handler, and the filter refuses
    // every guest attempt to change that disposition (EPERM), so a reinstall
    // here would only fail. The fatal-diagnose handlers are reinstalled below
    // because the new image will clobber them at its own startup anyway.
    for (int sig = 1; sig < 65; sig++)
        if (sig != SIGSYS) k_sig_default(sig);
    kimi_fatal_diagnose_install();
}

// ---------------- seccomp compatibility filter ----------------
// Android's seccomp policy answers the set-id family with SECCOMP_RET_TRAP.
// That *is* catchable (proven with tools/dev/probe_seccomp.c: setgid(own)
// returns -38 through sigsys_handler), but real binaries die anyway:
// glibc's setxid path runs `rt_sigprocmask(SIG_BLOCK, ~[RTMIN RT_1 RT_2])`
// right before the setgid call, and a trap whose SIGSYS is blocked kills the
// process outright (`busybox <applet>` exits 159, only the bare multiplexer
// survives). Two filters cannot "loosen" each other either: the kernel keeps
// the most restrictive action, so a filter installed after Android's can only
// repeat what Android already does.
//
// So this filter (installed after Android's, hence evaluated first) does two
// things for the guest, both of which only *trap* - the handler does the real
// work through the sigsys_handler below:
//   1. rt_sigprocmask(SIG_BLOCK, ...) traps so the handler can strip SIGSYS
//      out of the new mask and install it with SIG_SETMASK. Without this the
//      very next trapped syscall is fatal.
//   2. the set-id family (setuid/setgid/setre*, setres*, setgroups,
//      setfs*id, personality) traps so the handler can answer it: dropping to
//      the uid/gid the process already has is a no-op, so "success" is the
//      honest answer, and anything else becomes EPERM.
// The handler only ever issues SIG_SETMASK-style syscalls itself, which this
// filter deliberately does not trap, so there is no recursion.
struct k_sock_filter {
    uint16_t code;
    uint8_t jt;
    uint8_t jf;
    uint32_t k;
};
struct k_sock_fprog {
    uint16_t len;
    struct k_sock_filter *filter;
};

#define K_BPF_LD_W_ABS 0x20u
#define K_BPF_JMP_JEQ_K 0x15u
#define K_BPF_RET_K 0x06u
#define K_BPF_JMP_AND_K 0x54u
#define K_SECCOMP_RET_TRAP 0x00030000u
#define K_SECCOMP_RET_ALLOW 0x7fff0000u
#define K_SECCOMP_RET_ERRNO 0x00050000u
#define K_PR_SET_NO_NEW_PRIVS 38
#define K_PR_SET_SECCOMP 22
#define K_SECCOMP_MODE_FILTER 2
#define K_SIGSET_KERNEL_SIZE 8
#define K_SIGCHLD 17

#if defined(__aarch64__)
#define K_SYS_RT_SIGPROCMASK_FILTER 135
#define K_NR_SETUID 146
#define K_NR_SETGID 144
#define K_NR_SETREUID 145
#define K_NR_SETREGID 143
#define K_NR_SETRESUID 147
#define K_NR_SETRESGID 149
#define K_NR_SETGROUPS 159
#define K_NR_SETFSUID 151
#define K_NR_SETFSGID 152
#define K_NR_PERSONALITY 92
static const int k_fake_syscalls[] = {
    92,  // personality
    143, // setregid
    144, // setgid
    145, // setreuid
    146, // setuid
    147, // setresuid
    149, // setresgid
    151, // setfsuid
    152, // setfsgid
    159, // setgroups
};
#else
#define K_SYS_RT_SIGPROCMASK_FILTER 14
#define K_NR_SETUID 105
#define K_NR_SETGID 106
#define K_NR_SETREUID 113
#define K_NR_SETREGID 114
#define K_NR_SETRESUID 117
#define K_NR_SETRESGID 119
#define K_NR_SETGROUPS 116
#define K_NR_SETFSUID 122
#define K_NR_SETFSGID 123
#define K_NR_PERSONALITY 135
static const int k_fake_syscalls[] = {
    105, // setuid
    106, // setgid
    113, // setreuid
    114, // setregid
    116, // setgroups
    117, // setresuid
    119, // setresgid
    122, // setfsuid
    123, // setfsgid
    135, // personality
};
#endif

#define K_FAKE_COUNT \
    ((int)(sizeof k_fake_syscalls / sizeof k_fake_syscalls[0]))

// ---------------------------------------------------------------------------
// Compat filter trap tables and instruction budget.
//
// Every trap entry costs a fixed number of BPF instructions in
// install_seccomp_compat(). These tables are the single source of truth: the
// program array's size and its overflow check are derived from them through
// K_SECCOMP_PROG_MAX, so adding a trap cannot silently overflow a hand-written
// literal capacity and fail the install closed (which leaves every guest
// binary unemulated).
#if defined(__x86_64__)
// One 7-instruction block per trapped path syscall: JEQ nr, LD args low,
// JEQ safe-path low, LD args high, JEQ safe-path high, RET TRAP, RET ALLOW.
static const uint32_t k_path_trap_nrs[] = {
    K_SYS_STAT,      K_SYS_LSTAT,     K_SYS_OPENAT,   K_SYS_NEWFSTATAT,
    K_SYS_ACCESS,    K_SYS_FACCESSAT, K_SYS_FACCESSAT2, K_SYS_OPEN,
    // The time calls take a path too. Git's local clone copies each loose
    // object and then calls utime() to restore its times; an untrapped
    // utime() resolves the guest path in the host namespace and answers
    // ENOENT, which is exactly what made `git clone` fail while
    // init/add/commit worked. They belong here rather than in the legacy block
    // because the handler re-issues utimensat with the magic-path pointer and
    // needs the safe-pointer exemption to get it through the filter.
    K_SYS_UTIME, K_SYS_UTIMES, K_SYS_UTIMENSAT,
};
// Byte offset of the path pointer inside struct seccomp_data: args[n] lives at
// 16 + 8*n, so stat/lstat/access (path in args[0]) use 16 and the *at variants
// (dirfd first, path in args[1]) use 24.
static const uint32_t k_path_trap_args[] = {
    16, 16, 24, 24, 16, 24, 24, 16, 16, 16, 24,
};
_Static_assert(sizeof k_path_trap_nrs / sizeof k_path_trap_nrs[0] ==
                   sizeof k_path_trap_args / sizeof k_path_trap_args[0],
               "one path-argument offset per trapped path syscall");
#define K_PATH_TRAP_COUNT \
    ((int)(sizeof k_path_trap_nrs / sizeof k_path_trap_nrs[0]))
#define K_PATH_TRAP_INSTR 7
#define K_PATH_PROG_BUDGET (K_PATH_TRAP_COUNT * K_PATH_TRAP_INSTR)
#else
#define K_PATH_PROG_BUDGET 0
#endif

// Legacy path entry points Android's app policy traps: two instructions each
// (JEQ nr, RET TRAP) after one LD nr. They are safe to trap unconditionally:
// the handler re-issues an untrapped *at variant, so no magic-path exemption
// is involved.
#if defined(__x86_64__)
static const uint32_t k_legacy_path_nrs[] = {
    K_NR_RENAME,  K_NR_MKDIR,   K_NR_RMDIR,   K_NR_LINK, K_NR_UNLINK,
    K_NR_SYMLINK, K_NR_READLINK, K_NR_CHMOD,  K_NR_CHOWN, K_NR_TRUNCATE,
};
#define K_LEGACY_TRAP_COUNT \
    ((int)(sizeof k_legacy_path_nrs / sizeof k_legacy_path_nrs[0]))
#define K_LEGACY_TRAP_INSTR 2
#define K_LEGACY_PROG_BUDGET (K_LEGACY_TRAP_COUNT * K_LEGACY_TRAP_INSTR)
#else
// aarch64 has no dirfd-less path syscalls: nothing to trap or forward.
#define K_LEGACY_TRAP_COUNT 0
#define K_LEGACY_TRAP_INSTR 2
#define K_LEGACY_PROG_BUDGET 0
#endif

// Absolute-path state calls that the loader has to remap itself. Android's app
// policy does not trap these (verified on the device: no SIGSYS for 79/80/81),
// but the kernel resolves them in Android's namespace, so a guest `cd /tmp`
// failed with ENOENT and getcwd() handed the guest host paths. Two instructions
// each after one LD nr, same shape as the legacy path pairs.
// chdir(2) is remapped (see k_guest_chdir). getcwd(2) is deliberately NOT
// trapped: trapping it made CPython 3.12 crash deterministically in musl's
// interpreter shutdown (SIGSEGV in ld-musl's exit path, a heap pointer
// truncated to 32 bits) while an identical hardcoded answer did not, so the
// trigger is not understood - and a working python matters far more than a
// pretty `pwd` (busybox keeps PWD itself; the guest simply sees the host
// sysroot path from getcwd(), which path emulation still resolves).
#if defined(__x86_64__)
static const uint32_t k_fixup_nrs[] = {K_SYS_CHDIR};
#define K_FIXUP_TRAP_COUNT \
    ((int)(sizeof k_fixup_nrs / sizeof k_fixup_nrs[0]))
#define K_FIXUP_TRAP_INSTR 2
#define K_FIXUP_PROG_BUDGET (K_FIXUP_TRAP_COUNT * K_FIXUP_TRAP_INSTR)
#else
// The chdir remap is x86_64-only for now: k_seccomp_emulate's path switch is
// compiled for x86_64 alone, so trapping chdir on aarch64 would only turn a
// working call into ENOSYS. Porting that switch is the follow-up for a real
// arm64 device (the compile gate keeps the file buildable in the meantime).
#define K_FIXUP_TRAP_COUNT 0
#define K_FIXUP_TRAP_INSTR 2
#define K_FIXUP_PROG_BUDGET 0
#endif

// Legacy poll entry points the Android app policy answers with ENOSYS:
// select(2), poll(2) and epoll_wait(2) are all refused, which is what killed
// `python3 -m http.server` in selectors.py ("OSError: [Errno 38]") and what
// breaks every user-space event loop. Only those three numbers are trapped;
// the handler rewrites them onto ppoll/pselect6/epoll_pwait, which the policy
// allows. The allowed forms must never be trapped, or the handler's own
// re-issue would trap from inside the SIGSYS handler and kill the process.
// aarch64 has no legacy numbers at all, so the table is x86_64-only.
#if defined(__x86_64__)
static const uint32_t k_denied_nrs[] = {K_SYS_SELECT, K_SYS_POLL,
                                        K_SYS_EPOLL_WAIT};
#define K_DENIED_TRAP_COUNT \
    ((int)(sizeof k_denied_nrs / sizeof k_denied_nrs[0]))
#define K_DENIED_TRAP_INSTR 2
#define K_DENIED_PROG_BUDGET (K_DENIED_TRAP_COUNT * K_DENIED_TRAP_INSTR)
#else
#define K_DENIED_TRAP_COUNT 0
#define K_DENIED_TRAP_INSTR 2
#define K_DENIED_PROG_BUDGET 0
#endif

// Exactly the number of instructions install_seccomp_compat() emits.
#define K_SECCOMP_PROG_MAX                                                   \
    (8                          /* rt_sigprocmask magic-pointer block */     \
     + 5                        /* execve + execveat pair */                 \
     + 9                        /* vfork + clone(VM|VFORK) block */          \
     + K_PATH_PROG_BUDGET       /* 7 instructions per trapped path call */   \
     + 1 + K_LEGACY_PROG_BUDGET /* LD nr + the legacy path pairs */          \
     + 1 + K_FIXUP_PROG_BUDGET  /* LD nr + the chdir/getcwd pairs */       \
     + 1 + K_DENIED_PROG_BUDGET /* LD nr + select/poll/epoll_wait pairs */  \
     + 6                        /* rt_sigaction(SIGSYS) -> guest handler */   \
     + 1 + 2 * K_FAKE_COUNT     /* LD nr + the set-id pairs */               \
     + 1)                       /* final RET ALLOW */

// A few spare slots so a one-entry table edit still installs while the assert
// below points at the budget instead of the guest failing at run time.
#define K_SECCOMP_PROG_CAP (K_SECCOMP_PROG_MAX + 16)
_Static_assert(K_SECCOMP_PROG_MAX <= K_SECCOMP_PROG_CAP,
               "seccomp compat filter outgrew its capacity; raise "
               "K_SECCOMP_PROG_CAP");

// ---------------------------------------------------------------------------
// The rt_sigprocmask magic-pointer channel.
//
// A trapped syscall must not be re-issued from the SIGSYS handler: the second
// trap is delivered with SIGSYS blocked, which the kernel turns into an
// immediate SIGSYS death. The compat filter therefore lets rt_sigprocmask
// through for real only when its oldset argument (seccomp_data args[2]) equals
// the magic pointer below; every guest call traps and is emulated. Performing
// the call for real is what makes the mask change stick - rewriting the
// pending ucontext mask alone did not reach the kernel on the test device.
#define K_SIGMASK_MAGIC_ADDR 0x4b1d0000UL
static uint64_t g_sigmask_scratch;
static uint64_t *g_sigmask_ptr = &g_sigmask_scratch;
static uint32_t g_sigmask_magic_lo;
static uint32_t g_sigmask_magic_hi;

// Reserve a writable page for the magic oldset so the kernel has somewhere to
// store the previous mask. The static word is the fallback when the fixed low
// address is not available; either way the guest never uses that pointer.
static void k_sigmask_pointer_setup(void) {
#if defined(__x86_64__)
    long m = k_sys(K_SYS_MMAP, (long)K_SIGMASK_MAGIC_ADDR, 4096,
                   PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (m == (long)K_SIGMASK_MAGIC_ADDR)
        g_sigmask_ptr = (uint64_t *)(uintptr_t)K_SIGMASK_MAGIC_ADDR;
#endif
    uint64_t a = (uint64_t)(uintptr_t)g_sigmask_ptr;
    g_sigmask_magic_lo = (uint32_t)a;
    g_sigmask_magic_hi = (uint32_t)(a >> 32);
}

static long install_seccomp_compat(void) {
    k_pipe2_probe(); // probe pipe2 while the SIGSYS shim can still answer it
    k_sigmask_pointer_setup();
    if (k_safe_path_setup() != 0) {
        LOGE("safe-path page unavailable; refusing to install the compat filter");
        return -1;
    }
    // Program (linear build; jump offsets are relative to the next
    // instruction, keep them in sync). The instruction count per section is
    // mirrored in K_SECCOMP_PROG_MAX above, which sizes prog[]:
    //   0 LD nr                       A = seccomp_data.nr
    //   1 JEQ rt_sigprocmask jf=+6    -> 8 when it is not rt_sigprocmask
    //   2 LD args[2] low              oldset pointer, low dword
    //   3 JEQ magic_lo jf=+3          -> 7 RET TRAP when it differs
    //   4 LD args[2] high
    //   5 JEQ magic_hi jt=0 jf=+1     -> 6 RET ALLOW / 7 RET TRAP
    //   6 RET ALLOW                   our own sanitized mask call (see
    //                                 k_seccomp_emulate); the filter is what
    //                                 stops that re-issue from trapping again
    //   7 RET TRAP                    every guest mask change is emulated
    //   8 LD nr                       A = nr again
    //   9 JEQ execve jf=+1            -> 11 when it is not execve
    //  10 RET TRAP                    image replacement is emulated in
    //                                 k_exec_emulate; the kernel would answer
    //                                 EACCES because SELinux refuses
    //                                 execute_no_trans under the data dir
    //  11 JEQ execveat jf=+1          -> 13 when it is not execveat
    //  12 RET TRAP
    //  13.. one 7-instruction block per trapped path syscall (x86_64 only):
    //         JEQ nr jf=+6            -> next block when it is not this nr
    //         LD args[<path arg>] low
    //         JEQ safe_lo jf=+2       -> RET TRAP when it differs
    //         LD args[<path arg>] high
    //         JEQ safe_hi jt=+1 jf=0  -> RET ALLOW / RET TRAP
    //         RET TRAP                guest path call: emulated
    //         RET ALLOW               k_safe_open's magic path pointer
    //  .. LD nr                       A = nr again for the set-id list
    //  .. set-id pairs
    //  last RET ALLOW
    static struct k_sock_filter prog[K_SECCOMP_PROG_CAP];
    unsigned n = 0;

    // rt_sigprocmask: our own sanitized call carries the magic oldset pointer
    // and is allowed through so k_seccomp_emulate can set the real kernel
    // mask; every guest call traps. Both halves of the pointer are compared,
    // so the magic address cannot be forged through the low dword alone.
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0; // offsetof(seccomp_data, nr)
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 6; // not rt_sigprocmask: skip the magic-pointer check
    prog[n].k = (uint32_t)K_SYS_RT_SIGPROCMASK_FILTER;
    n++;
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 32; // offsetof(seccomp_data, args[2]) == oldset, low half
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 3; // low half differs -> the RET TRAP below
    prog[n].k = g_sigmask_magic_lo;
    n++;
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 36; // high half of args[2]
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0; // both halves match -> the RET ALLOW below
    prog[n].jf = 1; // high half differs -> the RET TRAP below
    prog[n].k = g_sigmask_magic_hi;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_ALLOW;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    // SIGSYS belongs to the loader. Report the normal post-exec SIG_DFL
    // disposition to guest queries (Node checks every signal during startup),
    // but never expose the host handler or allow a guest to replace it.
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0; // A = nr
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 4; // not rt_sigaction: skip the guard, resume with execve
    prog[n].k = (uint32_t)K_SYS_RT_SIGACTION;
    n++;
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 16; // offsetof(seccomp_data, args[0]) == the signal number
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0; // SIGSYS -> virtual guest disposition
    prog[n].jf = 1; // any other signal -> RET ALLOW below
    prog[n].k = (uint32_t)SIGSYS;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_ALLOW;
    n++;
    // execve/execveat: trapped so sigsys_handler can replace the image in
    // process. A LD reload is needed because the magic check reused A.
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0;
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 1;
    prog[n].k = (uint32_t)K_NR_EXECVE;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 1;
    prog[n].k = (uint32_t)K_NR_EXECVEAT;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    // vfork(2) and clone(CLONE_VM|CLONE_VFORK) are trapped and answered with a
    // real fork: the exec emulation replaces the image in-process, which
    // corrupts a suspended vfork parent (musl's posix_spawn uses vfork, so
    // xargs/timeout/tar -z/gzip/`time` SIGSEGV their parent). A clone with
    // CLONE_THREAD must stay a real clone, so the flag test masks args[0].
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0; // A = nr
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 1; // not vfork: try clone
    prog[n].k = (uint32_t)K_SYS_VFORK;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 5; // not clone: skip the flag test
    prog[n].k = (uint32_t)K_SYS_CLONE;
    n++;
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 16; // low dword of args[0] (clone flags)
    n++;
    prog[n].code = K_BPF_JMP_AND_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0x4100u; // CLONE_VM|CLONE_VFORK|CLONE_THREAD
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 1; // a thread: let the kernel create it
    prog[n].k = 0x4100u; // VM|VFORK without THREAD: emulate as fork
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_ALLOW;
    n++;
#if defined(__x86_64__)
    // Path lookups keep the Android namespace when the path resolves there;
    // on ENOENT the handler retries the guest path under the sysroot. This is
    // what makes the applet symlinks in the Alpine root work: they carry
    // absolute targets ("/bin/busybox") that the kernel would resolve against
    // Android's root, so their stat/access/open would fail with ENOENT.
    {
        for (int i = 0; i < K_PATH_TRAP_COUNT; i++) {
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 0;
            prog[n].jf = 6; // not this syscall: next block
            prog[n].k = k_path_trap_nrs[i];
            n++;
            prog[n].code = K_BPF_LD_W_ABS;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = k_path_trap_args[i]; // low dword of the path pointer
            n++;
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 0;
            prog[n].jf = 2; // low half differs -> RET TRAP below
            prog[n].k = g_safe_path_lo;
            n++;
            prog[n].code = K_BPF_LD_W_ABS;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = k_path_trap_args[i] + 4; // high dword
            n++;
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 1; // both halves match -> RET ALLOW below
            prog[n].jf = 0; // high half differs -> RET TRAP below
            prog[n].k = g_safe_path_hi;
            n++;
            prog[n].code = K_BPF_RET_K;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = K_SECCOMP_RET_TRAP;
            n++;
            prog[n].code = K_BPF_RET_K;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = K_SECCOMP_RET_ALLOW;
            n++;
        }
    }
#endif
    // Legacy path entry points Android's app policy traps (k_legacy_path_nrs,
    // two instructions each after one LD nr). aarch64 has none of these
    // syscalls, so the block disappears entirely (K_LEGACY_TRAP_COUNT == 0).
#if defined(__x86_64__)
    {
        prog[n].code = K_BPF_LD_W_ABS;
        prog[n].jt = 0;
        prog[n].jf = 0;
        prog[n].k = 0;
        n++;
        for (int i = 0; i < K_LEGACY_TRAP_COUNT; i++) {
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 0;
            prog[n].jf = 1;
            prog[n].k = k_legacy_path_nrs[i];
            n++;
            prog[n].code = K_BPF_RET_K;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = K_SECCOMP_RET_TRAP;
            n++;
        }
    }
#endif
    // chdir/getcwd remaps (k_fixup_nrs, two instructions each after one LD nr).
#if defined(__x86_64__)
    {
        prog[n].code = K_BPF_LD_W_ABS;
        prog[n].jt = 0;
        prog[n].jf = 0;
        prog[n].k = 0;
        n++;
        for (int i = 0; i < K_FIXUP_TRAP_COUNT; i++) {
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 0;
            prog[n].jf = 1;
            prog[n].k = k_fixup_nrs[i];
            n++;
            prog[n].code = K_BPF_RET_K;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = K_SECCOMP_RET_TRAP;
            n++;
        }
    }
#endif
    // Legacy poll entry points (k_denied_nrs, two instructions each after one
    // LD nr). aarch64 has none of these syscalls, so only the LD is emitted.
    {
        prog[n].code = K_BPF_LD_W_ABS;
        prog[n].jt = 0;
        prog[n].jf = 0;
        prog[n].k = 0;
        n++;
#if defined(__x86_64__)
        for (int i = 0; i < K_DENIED_TRAP_COUNT; i++) {
            prog[n].code = K_BPF_JMP_JEQ_K;
            prog[n].jt = 0;
            prog[n].jf = 1;
            prog[n].k = k_denied_nrs[i];
            n++;
            prog[n].code = K_BPF_RET_K;
            prog[n].jt = 0;
            prog[n].jf = 0;
            prog[n].k = K_SECCOMP_RET_TRAP;
            n++;
        }
#endif
    }
    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0;
    n++;
    for (int i = 0; i < K_FAKE_COUNT; i++) {
        prog[n].code = K_BPF_JMP_JEQ_K;
        prog[n].jt = 0; // match: fall through to the RET below
        prog[n].jf = 1; // no match: skip it
        prog[n].k = (uint32_t)k_fake_syscalls[i];
        n++;
        prog[n].code = K_BPF_RET_K;
        prog[n].jt = 0;
        prog[n].jf = 0;
        prog[n].k = K_SECCOMP_RET_TRAP;
        n++;
    }
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_ALLOW;
    n++;
    struct k_sock_fprog fp;
    // A silent overflow would make install return -1 and leave the guest
    // completely unemulated, so fail loudly here instead.
    if (n > (unsigned)(sizeof prog / sizeof prog[0])) {
        LOGE("seccomp compat filter program overflow (%u > %zu)", n,
             sizeof prog / sizeof prog[0]);
        return -1;
    }
    // The budget above must track the emission exactly; drift here means a
    // trap entry was added without updating K_SECCOMP_PROG_MAX, and the next
    // addition may run out of slots.
    if (n != (unsigned)K_SECCOMP_PROG_MAX)
        LOGE("seccomp compat filter budget drift (emitted %u, budget %u); "
             "update K_SECCOMP_PROG_MAX",
             n, (unsigned)K_SECCOMP_PROG_MAX);
    fp.len = (uint16_t)n;
    fp.filter = prog;
    long r1 = k_sys(K_SYS_PRCTL, K_PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0, 0);
    long r2 = k_sys(K_SYS_PRCTL, K_PR_SET_SECCOMP, K_SECCOMP_MODE_FILTER,
                    (long)(uintptr_t)&fp, 0, 0, 0);
    if (r1 != 0 || r2 != 0)
        LOGE("seccomp compat filter install failed (nnp=%ld filt=%ld, n=%u)", r1,
             r2, n);
    else if (g_elf_trace) {
        char nb[16];
        k_fmt_udec(nb, n);
        k_diag("seccomp-install-ok n=", nb, 0); // marker for the harness
    }
    return r1 != 0 ? r1 : r2;
}

// Guest-path fallback for the path syscalls the compat filter traps (x86_64).
//
// The guest root is not a chroot, and its applet symlinks have absolute
// targets ("/bin/busybox"), so the kernel resolves them against Android's
// root and answers ENOENT for perfectly good guest files. fallback only runs
// after the real lookup returned ENOENT: a path that exists exactly as given
// keeps exactly the kernel's answer, so this is a fallback for paths that are
// missing from the host namespace, not a virtual root. The guest cwd is a real
// cwd, so relative paths never get here.
static char g_virt_path[1024];
// Host directory behind the guest's /disk mount (the app's files/disk). Derived
// from the sysroot (<disk>/alpine/root) when the guest is loaded, because a
// program that writes to a redirection target must land on the user's disk and
// not on a path Android does not have. Empty when the layout does not match,
// and then /disk simply falls through to the normal fallback.
static char g_disk_root[512];

static void k_disk_from_sysroot(void) {
    g_disk_root[0] = 0;
    static const char tail[] = "/alpine/root";
    size_t sl = strlen(g_sysroot), tl = sizeof tail - 1;
    while (sl > 0 && g_sysroot[sl - 1] == '/') sl--; // tolerate a trailing slash
    if (sl <= tl || strcmp(g_sysroot + sl - tl, tail) != 0) return;
    size_t n = sl - tl;
    if (n + 1 > sizeof g_disk_root) return;
    __builtin_memcpy(g_disk_root, g_sysroot, n);
    g_disk_root[n] = 0;
}

// Map a guest "/disk..." path onto the host disk. Returns 0 when the path is not
// under /disk (or the mount point is unknown), so callers can keep their normal
// fallback. The result lives in a static buffer of its own: k_virt_resolve owns
// g_virt_path and the two must be able to coexist.
static const char *k_disk_resolve(const char *path) {
    static char out[1024];
    // Derive lazily: an exec'd applet may reach this before the loader ran in
    // the process that serves the trap, and the derive is only a strcmp.
    if (!g_disk_root[0] && g_sysroot[0]) k_disk_from_sysroot();
    const char *mapped = 0;
    char logical[1024];
    if (g_disk_root[0] && path && path[0] == '/') {
        // getcwd() and HOME expose the physical project path. Normalize it
        // through the same /disk mount when a shell or git calls chdir.
        size_t root_len = strlen(g_disk_root);
        if (!strncmp(path, g_disk_root, root_len) &&
            !strncmp(path + root_len, "/home", 5) &&
            (!path[root_len + 5] || path[root_len + 5] == '/')) {
            if (k_join(logical, sizeof logical, "/disk", path + root_len, 0) != 0) return 0;
            path = logical;
        }
        if (strncmp(path, "/disk", 5) == 0 &&
            (path[5] == 0 || path[5] == '/')) {
            // The mount point itself has an EMPTY tail: "/disk", "/disk/" and
            // "/disk/." all name the directory the mount stands for, so they map
            // to <disk> with no trailing separator (an empty tail used to build
            // a path ending in "/", which some entry points rejected) . Segments
            // are normalised on the way through: "." and repeated slashes are
            // dropped, and ".." is REFUSED rather than resolved, so no guest
            // path can climb out of the mount with k_join-free concatenation.
            const char *rest = path + 5;
            size_t ro = strlen(g_disk_root);
            size_t o = 0;
            int ok = ro + 1 <= sizeof out;
            if (ok) {
                __builtin_memcpy(out, g_disk_root, ro);
                o = ro;
                while (*rest == '/') rest++;
                while (ok && *rest) {
                    const char *seg = rest;
                    size_t sl = 0;
                    while (seg[sl] && seg[sl] != '/') sl++;
                    rest = seg + sl;
                    while (*rest == '/') rest++;
                    if (sl == 0 || (sl == 1 && seg[0] == '.')) continue;
                    if (sl == 2 && seg[0] == '.' && seg[1] == '.') {
                        // The mount behaves like a root: ".." pops one segment
                        // but never climbs above <disk> (chroot semantics), so
                        // "/disk/.." is the mount itself and nothing can escape.
                        while (o > ro && out[o - 1] != '/') o--;
                        if (o > ro) o--;
                        continue;
                    }
                    if (o + 1 + sl + 1 > sizeof out) {
                        ok = 0;
                        break;
                    }
                    out[o++] = '/';
                    __builtin_memcpy(out + o, seg, sl);
                    o += sl;
                }
                out[o] = 0;
            }
            if (ok) mapped = out;
        }
    }
    if (path && path[0] == '/' && strncmp(path, "/disk", 5) == 0) {
        static int nlogged;
        if (g_elf_trace && nlogged < 8) {
            nlogged++;
            char b[384];
            char *q = b;
            const char *m = "disk-resolve root=[";
            while (*m) *q++ = *m++;
            for (const char *r = g_disk_root; *r && q < b + 150; ) *q++ = *r++;
            m = "] in=";
            while (*m) *q++ = *m++;
            for (const char *r = path; *r && q < b + 220; ) *q++ = *r++;
            m = " out=";
            while (*m) *q++ = *m++;
            for (const char *r = mapped ? mapped : "(none)"; *r && q < b + 360; )
                *q++ = *r++;
            *q++ = '\n';
            k_write_n(2, b, (long)(q - b));
            char lp[1200];
            if (g_sysroot[0] &&
                k_join(lp, sizeof lp, g_sysroot, "/tmp/", "disk_probe.log") == 0) {
                long fd = k_open_untrapped(lp, 0x241 /* O_WRONLY|O_CREAT|O_APPEND */,
                                           0644);
                if (fd >= 0) {
                    k_write_n(fd, b, (long)(q - b));
                    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
                }
            }
        }
    }
    return mapped;
}

// The compat filter traps getcwd() so it can be rewritten into the guest
// namespace, so the loader itself must never issue it: a trap raised from
// inside the SIGSYS handler runs with SIGSYS blocked and is fatal. Ask the
// kernel through readlinkat("/proc/self/cwd") instead - a syscall the filter
// does not trap. Returns the getcwd convention: length including the NUL.
static long k_host_cwd(char *buf, long bufsz) {
    if (!buf || bufsz < 2) return -14; // -EFAULT
    long rc = k_sys(K_SYS_READLINKAT, AT_FDCWD,
                    (long)(uintptr_t)"/proc/self/cwd", (long)(uintptr_t)buf,
                    bufsz - 1, 0, 0);
    if (rc < 0) return rc;
    if (rc > bufsz - 1) rc = bufsz - 1;
    buf[rc] = '\0';
    return rc + 1;
}

// Map a guest path into the sysroot for the retry. Returns 0 when the path
// cannot be mapped (no sysroot or too long). Relative paths are made absolute
// against the real cwd first, so a relative lookup that crosses an absolute
// symlink target (the Alpine applet links are exactly that) is retried too.
static const char *k_virt_resolve(const char *path) {
    if (!path || !g_sysroot[0]) return 0;
    static char abs[1024];
    const char *p = path;
    if (path[0] != '/') {
        long n = k_host_cwd(abs, (long)sizeof abs);
        if (n <= 0 || n >= (long)sizeof abs) return 0;
        size_t l = (size_t)n - 1; // getcwd returns the length including the NUL
        size_t r = strlen(path);
        if (l + 1 + r + 1 > sizeof abs) return 0;
        abs[l] = '/';
        __builtin_memcpy(abs + l + 1, path, r + 1);
        p = abs;
    }
    size_t plen = strlen(p);
    size_t slen = strlen(g_sysroot);
    if (plen >= slen && strncmp(p, g_sysroot, slen) == 0 &&
        (plen == slen || p[slen] == '/')) {
        // Already inside the sysroot: follow the links there instead of
        // letting the kernel leave the sysroot through an absolute target.
        if (k_root_resolve(g_sysroot, p, g_virt_path, sizeof g_virt_path) != 0)
            return 0;
        return g_virt_path;
    }
    if (k_join(g_virt_path, sizeof g_virt_path, g_sysroot, p, 0) != 0) return 0;
    if (strstr(g_virt_path, "..")) {
        static char clean[1024];
        if (k_norm_below_root(clean, sizeof clean, g_virt_path) != 0) return 0;
        __builtin_memcpy(g_virt_path, clean, strlen(clean) + 1);
    }
    return g_virt_path;
}

static long k_stat_via_open(long dirfd, const char *path, long buf, int nofollow);
static long k_access_via_stat(long dirfd, const char *path, long mode, long flags);
// Guest path policy: an absolute path that exists in the rootfs is served
// from the rootfs (what a Linux guest expects: /etc, /bin, /usr are the
// distro's); only a path the rootfs genuinely lacks falls through to the
// Android host, and that escape is reported once per process. Raw writes
// only: liblog opens /dev/pmsg0 and would nest a fatal trap in the handler.
static int g_path_escape_logged;
static int k_path_abs_outside_sysroot(const char *p) {
    if (!p || p[0] != '/' || !g_sysroot[0]) return 0;
    size_t slen = strlen(g_sysroot), pl = strlen(p);
    if (pl >= slen && strncmp(p, g_sysroot, slen) == 0 &&
        (pl == slen || p[slen] == '/'))
        return 0;
    return 1;
}
static void k_path_escape_log(const char *p) {
    if (g_path_escape_logged) return;
    g_path_escape_logged = 1;
    char buf[256];
    char *q = buf;
    const char *m = "kimi-elf: path escaped sysroot: ";
    while (*m) *q++ = *m++;
    while (*p && q < buf + (long)sizeof buf - 2) *q++ = *p++;
    *q++ = '\n';
    long n = (long)(q - buf);
    if (g_trace_fd >= 0) k_write_n(g_trace_fd, buf, n);
    k_write_n(2, buf, n);
}
// Log a real escape (an absolute host path handed in by the guest) and stay
// quiet for the far more common case of a guest path that simply does not
// exist: the raw path existing on the host is what makes it an escape.
static void k_path_escape_note(const char *p) {
    if (!k_path_abs_outside_sysroot(p)) return;
    long f = k_safe_open(p, 0, 0);
    if (f < 0) return;
    k_sys(K_SYS_CLOSE, f, 0, 0, 0, 0, 0);
    k_path_escape_log(p);
}

// True when the path names the /disk mount (or something below it). Used to
// stop a refused /disk path from falling through to the sysroot lookup: the
// mount must answer for its whole namespace, including the paths it refuses.
static int k_under_disk(const char *path) {
    return path && path[0] == '/' && strncmp(path, "/disk", 5) == 0 &&
           (path[5] == 0 || path[5] == '/');
}

static long k_proc_fake_open(const char *path);
static long k_guest_open(const char *path, long flags, long mode) {
    long rc;
    char nb[1024];
    if (!path) return k_open_untrapped(path, flags, mode);
    path = k_norm_guest_path(path, nb, sizeof nb);
    if (!path) return -36; // -ENAMETOOLONG

    // /proc files the sandbox denies but the guest expects to read.
    if ((flags & 3) == 0 && (flags & 0x200000) == 0) { // plain read, not O_PATH
        long f = k_proc_fake_open(path);
        if (f >= 0) return f;
    }
    const char *d = k_disk_resolve(path);
    if (d) return k_open_untrapped(d, flags, mode);
    if (g_disk_root[0] && k_under_disk(path)) return -2; // not a mount path
    if (k_path_abs_outside_sysroot(path)) {
        const char *g = k_virt_resolve(path);
        if (g) {
            rc = k_open_untrapped(g, flags, mode);
            if (rc != -2) return rc;
        }
    }
    rc = k_open_untrapped(path, flags, mode);
    if (rc == -2) { // rootfs symlinks may target guest-absolute paths
        const char *g = k_virt_resolve(path);
        if (g) {
            long r2 = k_open_untrapped(g, flags, mode);
            if (r2 != -2) return r2;
        }
        k_path_escape_note(path);
    }
    return rc;
}
static long k_guest_stat(long dirfd, const char *path, long buf, int nofollow) {
    long rc;
    char nb[1024];
    if (!path) return -14;
    path = k_norm_guest_path(path, nb, sizeof nb);
    if (!path) return -36; // -ENAMETOOLONG
    if (dirfd == AT_FDCWD) {
        const char *d = k_disk_resolve(path);
        if (d) return k_stat_via_open(AT_FDCWD, d, buf, nofollow);
        if (g_disk_root[0] && k_under_disk(path)) return -2; // not a mount path
    }
    if (dirfd == AT_FDCWD && k_path_abs_outside_sysroot(path)) {
        const char *g = k_virt_resolve(path);
        if (g) {
            rc = k_stat_via_open(AT_FDCWD, g, buf, nofollow);
            if (rc != -2) return rc;
        }
    }
    rc = k_stat_via_open(dirfd, path, buf, nofollow);
    if (rc == -2 && dirfd == AT_FDCWD) {
        const char *g = k_virt_resolve(path);
        if (g) {
            long r2 = k_stat_via_open(AT_FDCWD, g, buf, nofollow);
            if (r2 != -2) return r2;
        }
        k_path_escape_note(path);
    }
    return rc;
}
static long k_guest_access(long dirfd, const char *path, long mode, long flags) {
    long rc;
    char nb[1024];
    if (!path) return -14;
    path = k_norm_guest_path(path, nb, sizeof nb);
    if (!path) return -36; // -ENAMETOOLONG
    if (dirfd == AT_FDCWD) {
        const char *d = k_disk_resolve(path);
        if (d) return k_access_via_stat(AT_FDCWD, d, mode, flags);
        if (g_disk_root[0] && k_under_disk(path)) return -2; // not a mount path
    }
    if (dirfd == AT_FDCWD && k_path_abs_outside_sysroot(path)) {
        const char *g = k_virt_resolve(path);
        if (g) {
            rc = k_access_via_stat(AT_FDCWD, g, mode, flags);
            if (rc != -2) return rc;
        }
    }
    rc = k_access_via_stat(dirfd, path, mode, flags);
    if (rc == -2 && dirfd == AT_FDCWD) {
        const char *g = k_virt_resolve(path);
        if (g) {
            long r2 = k_access_via_stat(AT_FDCWD, g, mode, flags);
            if (r2 != -2) return r2;
        }
        k_path_escape_note(path);
    }
    return rc;
}
// stat/lstat by opening the path with O_PATH and fstat-ing the fd: the only
// untrapped way to answer a stat from inside the handler (openat, newfstatat
// and the legacy stat/lstat entry points are all trapped or policy-blocked).
static long k_stat_via_open(long dirfd, const char *path, long buf, int nofollow) {
    if (!path) return -14; // -EFAULT
    long oflags = 0x200000; // O_PATH
    if (nofollow) oflags |= 0x20000; // O_NOFOLLOW
    long fd;
    if (dirfd == AT_FDCWD) {
        fd = k_open_untrapped(path, oflags, 0);
    } else {
        static char fp[1152];
        if (k_fd_join(fp, sizeof fp, dirfd, path) != 0) return -36;
        fd = k_open_untrapped(fp, oflags, 0);
    }
    if (fd < 0) return fd;
    long rc = k_sys(K_SYS_FSTAT, fd, buf, 0, 0, 0, 0);
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    return rc;
}

// access(2)/faccessat(2) from a stat: both entry points are trapped by the
// filter, so the handler cannot forward them. The check mirrors the kernel's
// class rule (root, then owner, then group, then other); supplemental groups
// are not consulted (the guest runs as the app's single uid/gid).
static long k_access_via_stat(long dirfd, const char *path, long mode,
                              long flags) {
    if (!path) return -14; // -EFAULT
    if (mode < 0 || mode > 7) return -22; // -EINVAL
    static uint8_t sb[256];
    if (k_stat_via_open(dirfd, path, (long)(uintptr_t)sb,
                        (flags & AT_SYMLINK_NOFOLLOW) != 0) != 0)
        return -2; // any stat error reads as "cannot access" for access(2)
    uint32_t m, uid, gid;
    __builtin_memcpy(&m, sb + 24, sizeof m);   // struct stat.st_mode
    __builtin_memcpy(&uid, sb + 28, sizeof uid); // st_uid
    __builtin_memcpy(&gid, sb + 32, sizeof gid); // st_gid
    if (mode == 0) return 0; // F_OK
    long euid = (long)g_uid;
    if (euid == 0) {
        // root: read/write always, execute only when any execute bit is set
        if (mode & 1 && !(m & 0111)) return -13;
        return 0;
    }
    uint32_t perm;
    if (uid == (uint32_t)euid) perm = (m >> 6) & 7;
    else if (gid == (uint32_t)g_gid) perm = (m >> 3) & 7;
    else perm = m & 7;
    if ((mode & 4 && !(perm & 4)) || (mode & 2 && !(perm & 2)) ||
        (mode & 1 && !(perm & 1)))
        return -13;
    return 0;
}

// Answer a trapped syscall. Runs with SIGSYS masked (the kernel does that for
// the duration of the handler), so nothing in here may issue a syscall that
// the filter above traps - the only one it calls is rt_sigprocmask with
// SIG_SETMASK, which the filter deliberately lets through.
static long k_ids_ok(void *ucv, int n, long own) {
    for (int i = 0; i < n; i++) {
        long v = k_sig_arg(ucv, i);
        if (v != -1 && v != own) return -1; // -EPERM
    }
    return 0;
}

// pipe/pipe2 emulation support. Android's app policy traps pipe(2) (busybox
// ash builds its pipelines with it and reported "can't create pipe: Bad file
// descriptor"). pipe2 is normally allowed, so the handler answers pipe() with
// a raw pipe2(); if this build's policy traps pipe2 as well, a socketpair
// stands in (read/write/close/EOF behave the same; only S_ISFIFO checks
// diverge). The probe runs after the SIGSYS shim is installed but before the
// compat filter, so a trapped pipe2 there is answered with -ENOSYS instead of
// killing the process.
static int g_pipe2_ok;
static void k_pipe2_probe(void) {
    int fds[2] = { -1, -1 };
    long rc = k_sys(K_SYS_PIPE2, (long)(uintptr_t)fds, 0, 0, 0, 0, 0);
    if (rc == 0) {
        g_pipe2_ok = 1;
        k_sys(K_SYS_CLOSE, fds[0], 0, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, fds[1], 0, 0, 0, 0, 0);
    } else {
        g_pipe2_ok = 0;
    }
}

// ---------------------------------------------------------------------------
// Legacy path syscalls (x86_64).
//
// Android's app policy traps rename/mkdir/rmdir/link/unlink/symlink/readlink/
// chmod/chown/truncate and the guest needs the Linux behaviour ("mkdir: can't
// create directory: Function not implemented"). Each entry point is re-issued
// through its *at variant, which the same policy allows, using the
// /disk-then-sysroot fallback chain of k_guest_open.
enum {
    K_PATHOP_MKDIR = 1,
    K_PATHOP_RMDIR,
    K_PATHOP_UNLINK,
    K_PATHOP_SYMLINK,
    K_PATHOP_READLINK,
    K_PATHOP_RENAME,
    K_PATHOP_LINK,
    K_PATHOP_CHMOD,
    K_PATHOP_CHOWN,
    K_PATHOP_TRUNCATE,
    K_PATHOP_UTIME,
    K_PATHOP_UTIMES,
    K_PATHOP_UTIMENSAT
};

// Set atime/mtime on an already resolved host path. utime/utimes do not exist
// on aarch64, and even on x86_64 the loader can only re-issue utimensat, so all
// three guest calls funnel through here. On x86_64 the path is handed over in
// the magic page, which the filter allows through for the trapped utimensat.
static long k_settimes(const char *p, long tsarg, long flags) {
#if defined(__x86_64__)
    if (k_safe_path_copy(p) != 0) return -36; // -ENAMETOOLONG
    return k_sys(K_SYS_UTIMENSAT, AT_FDCWD, (long)K_SAFE_PATH_ADDR, tsarg, flags,
                 0, 0);
#else
    return k_sys(K_SYS_UTIMENSAT, AT_FDCWD, (long)(uintptr_t)p, tsarg, flags, 0,
                 0);
#endif
}

static long k_path_call(int op, const char *p, const char *second, long a2,
                        long a3, char *buf, long bufsz) {
    switch (op) {
    case K_PATHOP_MKDIR:
        return k_sys(K_SYS_MKDIRAT, AT_FDCWD, (long)(uintptr_t)p, a2, 0, 0, 0);
    case K_PATHOP_RMDIR:
        return k_sys(K_SYS_UNLINKAT, AT_FDCWD, (long)(uintptr_t)p, AT_REMOVEDIR,
                     0, 0, 0);
    case K_PATHOP_UNLINK:
        return k_sys(K_SYS_UNLINKAT, AT_FDCWD, (long)(uintptr_t)p, 0, 0, 0, 0);
    case K_PATHOP_SYMLINK:
        return k_sys(K_SYS_SYMLINKAT, (long)(uintptr_t)second, AT_FDCWD,
                     (long)(uintptr_t)p, 0, 0, 0);
    case K_PATHOP_READLINK:
        return k_sys(K_SYS_READLINKAT, AT_FDCWD, (long)(uintptr_t)p,
                     (long)(uintptr_t)buf, bufsz, 0, 0);
    case K_PATHOP_RENAME:
        return k_sys(K_SYS_RENAMEAT, AT_FDCWD, (long)(uintptr_t)p, AT_FDCWD,
                     (long)(uintptr_t)second, 0, 0);
    case K_PATHOP_LINK:
        return k_sys(K_SYS_LINKAT, AT_FDCWD, (long)(uintptr_t)p, AT_FDCWD,
                     (long)(uintptr_t)second, a2, 0);
    case K_PATHOP_CHMOD:
        return k_sys(K_SYS_FCHMODAT, AT_FDCWD, (long)(uintptr_t)p, a2, 0, 0, 0);
    case K_PATHOP_CHOWN:
        return k_sys(K_SYS_FCHOWNAT, AT_FDCWD, (long)(uintptr_t)p, a2, a3, 0, 0);
    case K_PATHOP_TRUNCATE: {
        // truncate(2) is a LEGACY trap (two instructions, no safe-path
        // exemption), so re-issuing it from the handler traps again with SIGSYS
        // blocked and the kernel kills the process. Emulate it as open +
        // ftruncate, which are not trapped when the safe path is used.
        long fd = k_safe_open(p, O_WRONLY, 0);
        long r;
        if (fd < 0) return fd;
        r = k_sys(K_SYS_FTRUNCATE, fd, a2, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        return r;
    }
    case K_PATHOP_UTIME: {
        // utime(2): struct utimbuf { time_t actime, modtime; } -> timespec[2].
        long ts[4];
        const long *ub = (const long *)(uintptr_t)a2;
        long tsarg = 0;
        ts[0] = ts[1] = ts[2] = ts[3] = 0;
        if (a2) {
            ts[0] = ub[0]; // actime seconds
            ts[2] = ub[1]; // modtime seconds
            tsarg = (long)(uintptr_t)ts;
        }
        return k_settimes(p, tsarg, 0);
    }
    case K_PATHOP_UTIMES: {
        // utimes(2): struct timeval[2] { sec, usec } -> timespec[2].
        long ts[4];
        const long *tv = (const long *)(uintptr_t)a2;
        long tsarg = 0;
        ts[0] = ts[1] = ts[2] = ts[3] = 0;
        if (a2) {
            ts[0] = tv[0];         // atime seconds
            ts[1] = tv[1] * 1000L; // atime usec -> nsec
            ts[2] = tv[2];         // mtime seconds
            ts[3] = tv[3] * 1000L; // mtime usec -> nsec
            tsarg = (long)(uintptr_t)ts;
        }
        return k_settimes(p, tsarg, 0);
    }
    case K_PATHOP_UTIMENSAT:
        // utimensat(dirfd, path, const struct timespec[2], flags)
        return k_settimes(p, a2, a3);
    }
    return -95; // -EOPNOTSUPP
}

// Map a guest path into the sysroot WITHOUT resolving its final component.
// k_virt_resolve() follows the whole symlink chain, which is right for
// open/stat but destroys the meaning of readlink (it answered with the link
// target, so `tar -cf` reported "bin/sh: cannot read link: not a symlink")
// and is outright dangerous for unlink/rename (rm would delete the target).
static const char *k_virt_map(const char *path) {
    static char out[1024];
    static char abs[1024];
    const char *p = path;
    if (!path || !g_sysroot[0]) return 0;
    if (path[0] != '/') {
        long n = k_host_cwd(abs, (long)sizeof abs);
        if (n <= 0 || n >= (long)sizeof abs) return 0;
        size_t l = (size_t)n - 1; // getcwd returns the length including the NUL
        size_t r = strlen(path);
        if (l + 1 + r + 1 > sizeof abs) return 0;
        abs[l] = '/';
        __builtin_memcpy(abs + l + 1, path, r + 1);
        p = abs;
    }
    size_t plen = strlen(p);
    size_t slen = strlen(g_sysroot);
    if (plen >= slen && strncmp(p, g_sysroot, slen) == 0 &&
        (plen == slen || p[slen] == '/')) {
        if (k_join(out, sizeof out, p, 0, 0) != 0) return 0;
        return out;
    }
    if (k_join(out, sizeof out, g_sysroot, p, 0) != 0) return 0;
    return out;
}

static long k_readlink_to_guest(char *out, long bufsz, long rc);

// chdir(2) is not trapped by Android's policy, so the kernel would resolve an
// absolute guest path in Android's namespace (and land in a real /bin, /tmp or
// /data directory when one exists). chdir has no *at variant and, because the
// compat filter traps it, it cannot be re-issued from the handler either, so it
// is emulated as openat(dir, O_DIRECTORY) + fchdir(fd) + close(fd) - a path the
// handler is allowed to walk.
static long k_guest_chdir(const char *path) {
    static char cand[3][1024];
    int nc = 0;
    long rc = -2; // -ENOENT
    char nb[1024];
    if (!path) return -14; // -EFAULT
    path = k_norm_guest_path(path, nb, sizeof nb);
    if (!path) return -36; // -ENAMETOOLONG
    if (path[0] != '/') {
        // Relative to the (already correct) cwd: no remap needed.
        if (k_join(cand[nc], sizeof cand[0], path, 0, 0) == 0) nc++;
    } else {
        const char *c = k_disk_resolve(path);
        if (c && k_join(cand[nc], sizeof cand[0], c, 0, 0) == 0) nc++;
        c = k_virt_map(path);
        if (c && k_join(cand[nc], sizeof cand[0], c, 0, 0) == 0) nc++;
    }
    for (int i = 0; i < nc; i++) {
        long fd = k_safe_open(cand[i], O_DIRECTORY, 0);
        if (fd < 0) {
            rc = fd;
            continue;
        }
        rc = k_sys(K_SYS_FCHDIR, fd, 0, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        if (rc == 0) return 0;
    }
    return rc;
}

// readlink(2) answers with the path the filesystem stores, which for a guest
// is the "/bin/busybox" spelling - not our host path. Translate the answer back
// into the guest namespace (readlink returns a byte count, no terminator).
static long k_readlink_to_guest(char *out, long bufsz, long rc) {
    if (rc <= 0 || !out || bufsz <= 0) return rc;
    size_t sl = (size_t)k_strlen(g_sysroot);
    size_t dl = (size_t)k_strlen(g_disk_root);
    size_t rl = (size_t)rc;
    if (dl && rl >= dl && __builtin_memcmp(out, g_disk_root, dl) == 0 &&
        (rl == dl || out[dl] == '/')) {
        size_t tail = rl - dl;
        if (5 + tail <= (size_t)bufsz) {
            __builtin_memmove(out + 5, out + dl, tail);
            __builtin_memcpy(out, "/disk", 5);
            return (long)(5 + tail);
        }
    }
    if (sl && rl >= sl && __builtin_memcmp(out, g_sysroot, sl) == 0 &&
        (rl == sl || out[sl] == '/')) {
        size_t tail = rl - sl;
        __builtin_memmove(out, out + sl, tail);
        return (long)tail;
    }
    return rc;
}

static long k_guest_pathop(int op, const char *path, const char *second, long a2,
                           long a3, char *buf, long bufsz) {
    static char pform[3][1024];
    static char sform[3][1024];
    int np = 0, ns = 0;
    long rc = -2;
    char nb1[1024], nb2[1024];
    if (!path) return -14; // -EFAULT
    path = k_norm_guest_path(path, nb1, sizeof nb1);
    if (!path) return -36; // -ENAMETOOLONG
    if (second && op != K_PATHOP_SYMLINK) {
        second = k_norm_guest_path(second, nb2, sizeof nb2);
        if (!second) return -36;
    }
    // Same candidate order as k_guest_open: the /disk mount wins, then the
    // sysroot copy of a guest-absolute path, then the path exactly as given.
    // Both sides of a rename/link have to be resolved: the second path is a
    // host path just as much as the first (rename("/tmp/a","/tmp/b") under the
    // sysroot failed with ENOENT until the target was mapped too).
    {
        const char *d = k_disk_resolve(path);
        if (d && k_join(pform[np], sizeof pform[0], d, 0, 0) == 0) np++;
    }
    {
        const char *v = k_virt_map(path);
        if (v && k_join(pform[np], sizeof pform[0], v, 0, 0) == 0) np++;
    }
    if (k_join(pform[np], sizeof pform[0], path, 0, 0) == 0) np++;
    if (second && op == K_PATHOP_SYMLINK) {
        // A symlink target is guest text, stored verbatim: mapping it would
        // burn the host location into the link (ln -s /tmp/a /tmp/l produced
        // "/data/user/0/.../files/disk/alpine/root/tmp/a").
        if (k_join(sform[0], sizeof sform[0], second, 0, 0) == 0) ns = 1;
    } else if (second) {
        const char *d = k_disk_resolve(second);
        if (d && k_join(sform[ns], sizeof sform[0], d, 0, 0) == 0) ns++;
        const char *v = k_virt_map(second);
        if (v && k_join(sform[ns], sizeof sform[0], v, 0, 0) == 0) ns++;
        if (k_join(sform[ns], sizeof sform[0], second, 0, 0) == 0) ns++;
    } else {
        sform[0][0] = 0;
        ns = 1;
    }
    for (int i = 0; i < np; i++) {
        for (int j = 0; j < ns; j++) {
            rc = k_path_call(op, pform[i], second ? sform[j] : 0, a2, a3, buf,
                             bufsz);
            if (rc != -2) {
                if (op == K_PATHOP_READLINK) rc = k_readlink_to_guest(buf, bufsz, rc);
                return rc;
            }
        }
    }
    if (np == 1) {
        // Only the raw path was a candidate: no disk or sysroot mapping exists
        // for it at all. Log it only if that raw path actually exists on the
        // host, which is what an escape is; a missing guest path is just
        // ENOENT (this used to complain about /etc/gitconfig).
        k_path_escape_note(path);
    }
    return rc;
}

// ---------------------------------------------------------------------------
// /proc files the sandbox denies but a Linux guest expects. Synthesized from
// CLOCK_BOOTTIME into a tiny file under <sysroot>/tmp and handed back as the
// open fd; both are read-once pseudo files, so a fresh file per open is fine.
static int k_fmt_udec(char *out, uint64_t v) {
    char d[24];
    int nd = 0;
    do {
        d[nd++] = (char)('0' + (int)(v % 10));
        v /= 10;
    } while (v != 0 && nd < (int)sizeof d);
    for (int i = 0; i < nd; i++) out[i] = d[nd - 1 - i];
    return nd;
}

static long k_proc_fake_open(const char *path) {
    char body[96];
    char *q = body;
    const int is_up = strcmp(path, "/proc/uptime") == 0;
    if (!is_up && strcmp(path, "/proc/loadavg") != 0) return -1;
    if (!g_sysroot[0]) return -1;
    long ts[2];
    ts[0] = 0;
    ts[1] = 0;
    // CLOCK_BOOTTIME counts suspend time, like the kernel's uptime.
    long r = k_sys(K_SYS_CLOCK_GETTIME, 7 /*CLOCK_BOOTTIME*/,
                   (long)(uintptr_t)ts, 0, 0, 0, 0);
    uint64_t sec = r == 0 ? (uint64_t)ts[0] : 0;
    uint64_t ns = r == 0 ? (uint64_t)ts[1] : 0;
    if (is_up) {
        q += k_fmt_udec(q, sec);
        *q++ = '.';
        unsigned frac = (unsigned)(ns / 10000000ull); // hundredths of a second
        *q++ = (char)('0' + (int)(frac / 10u));
        *q++ = (char)('0' + (int)(frac % 10u));
        *q++ = ' ';
        q += k_fmt_udec(q, sec - sec / 20u); // idle time, slightly below uptime
        *q++ = '.';
        *q++ = '0';
        *q++ = '0';
        *q++ = '\n';
    } else {
        static const char pre[] = "0.00 0.00 0.00 1/64 ";
        int i = 0;
        while (pre[i]) *q++ = pre[i++];
        q += k_fmt_udec(q, (uint64_t)k_sys(K_SYS_GETPID, 0, 0, 0, 0, 0, 0));
        *q++ = '\n';
    }
    char tmp[1200];
    if (k_join(tmp, sizeof tmp, g_sysroot, "/tmp/", ".kimi_proc") != 0) return -1;
    long fd = k_open_untrapped(tmp, 0x242 /* O_RDWR|O_CREAT|O_TRUNC */, 0644);
    if (fd < 0) return -1;
    k_write_n(fd, body, (long)(q - body));
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    return k_open_untrapped(tmp, 0 /* O_RDONLY */, 0);
}

static long k_pipe_make(long fds, long flags) {
    long rc;
    if (!fds) return -14; // -EFAULT
    if (flags & ~(long)(O_CLOEXEC | O_NONBLOCK)) return -22; // -EINVAL
    rc = g_pipe2_ok ? k_sys(K_SYS_PIPE2, fds, flags, 0, 0, 0, 0) : -38;
    if (rc != -38) return rc;
    rc = k_sys(K_SYS_SOCKETPAIR, 1 /*AF_UNIX*/, 1 /*SOCK_STREAM*/, 0, fds, 0, 0);
    if (rc != 0) return rc;
    if (flags & O_CLOEXEC) {
        k_sys(K_SYS_FCNTL, ((int *)(uintptr_t)fds)[0], F_SETFD, FD_CLOEXEC, 0, 0, 0);
        k_sys(K_SYS_FCNTL, ((int *)(uintptr_t)fds)[1], F_SETFD, FD_CLOEXEC, 0, 0, 0);
    }
    if (flags & O_NONBLOCK) {
        k_sys(K_SYS_FCNTL, ((int *)(uintptr_t)fds)[0], F_SETFL, O_NONBLOCK, 0, 0, 0);
        k_sys(K_SYS_FCNTL, ((int *)(uintptr_t)fds)[1], F_SETFL, O_NONBLOCK, 0, 0, 0);
    }
    return 0;
}

__attribute__((no_stack_protector))
static long k_seccomp_emulate(long nr, void *ucv) {
    long own_uid = (long)g_uid;
    long own_gid = (long)g_gid;

    switch (nr) {
    case K_SYS_RT_SIGACTION: {
        if (k_sig_arg(ucv, 0) != SIGSYS || k_sig_arg(ucv, 1) != 0) return -1; // EPERM
        if (k_sig_arg(ucv, 3) != K_SIGSET_KERNEL_SIZE) return -22;
        struct k_sigaction *old = (struct k_sigaction *)(uintptr_t)k_sig_arg(ucv, 2);
        if (old) __builtin_memset(old, 0, sizeof *old);
        return 0;
    }
    case K_SYS_RT_SIGPROCMASK_FILTER: {
        // Re-issue the call for real through the magic-oldset channel (see the
        // filter): the kernel applies the sanitized mask immediately, which the
        // ucontext rewrite alone never achieved. The guest's oldset still
        // receives the mask it had before the call, so a read-back works.
        ucontext_t *uc = (ucontext_t *)ucv;
        long how = k_sig_arg(ucv, 0);
        long setp = k_sig_arg(ucv, 1);
        long oldp = k_sig_arg(ucv, 2);
        long sz = k_sig_arg(ucv, 3);
        if (sz != K_SIGSET_KERNEL_SIZE) return -22;
        if (how != 0 && how != 1 && how != 2) return -22; // BLOCK/UNBLOCK/SET
        uint64_t cur;
        __builtin_memcpy(&cur, &uc->uc_sigmask, sizeof cur);
        if (oldp) __builtin_memcpy((void *)(uintptr_t)oldp, &cur, sizeof cur);
        uint64_t in = 0;
        if (setp) __builtin_memcpy(&in, (const void *)(uintptr_t)setp, sizeof in);
        uint64_t next = how == 0 ? (cur | in) : how == 1 ? (cur & ~in) : in;
        next &= ~(1ULL << (SIGSYS - 1));
        long r = k_sys(K_SYS_RT_SIGPROCMASK, 2 /*SIG_SETMASK*/,
                       (long)(uintptr_t)&next,
                       (long)(uintptr_t)g_sigmask_ptr, K_SIGSET_KERNEL_SIZE, 0, 0);
        __builtin_memcpy(&uc->uc_sigmask, &next, sizeof next);
        return r;
    }
    case K_NR_SETUID:
        return k_sig_arg(ucv, 0) == own_uid ? 0 : -1;
    case K_NR_SETGID:
        return k_sig_arg(ucv, 0) == own_gid ? 0 : -1;
    case K_NR_SETREUID:
        return k_ids_ok(ucv, 2, own_uid);
    case K_NR_SETREGID:
        return k_ids_ok(ucv, 2, own_gid);
    case K_NR_SETRESUID:
        return k_ids_ok(ucv, 3, own_uid);
    case K_NR_SETRESGID:
        return k_ids_ok(ucv, 3, own_gid);
    case K_NR_SETGROUPS:
        return k_sig_arg(ucv, 0) == 0 ? 0 : -1;
    case K_NR_SETFSUID:
        return own_uid; // returns the previous fsuid, which we never change
    case K_NR_SETFSGID:
        return own_gid;
    case K_NR_PERSONALITY:
        return 0;
#if !defined(__aarch64__)
    // Legacy x86_64 entry points Android's policy answers with ENOSYS. Each
    // one has an exact modern equivalent that the sandbox does allow, so the
    // fix is a forward, not an approximation: same arguments, same struct
    // layout, same return convention.

    case 4: // stat
        return k_guest_stat(AT_FDCWD, (const char *)(uintptr_t)k_sig_arg(ucv, 0),
                            k_sig_arg(ucv, 1), 0);
    case 6: // lstat
        return k_guest_stat(AT_FDCWD, (const char *)(uintptr_t)k_sig_arg(ucv, 0),
                            k_sig_arg(ucv, 1), 1);
    case 21: { // access
        long p = k_sig_arg(ucv, 0);
        return k_guest_access(AT_FDCWD, (const char *)(uintptr_t)p,
                              k_sig_arg(ucv, 1), 0);
    }
    // faccessat/faccessat2 are trapped as well: the handler answers them from
    // a stat, because both entry points would otherwise be re-trapped.
    case K_SYS_FACCESSAT:
    case K_SYS_FACCESSAT2:
        return k_guest_access(k_sig_arg(ucv, 0),
                              (const char *)(uintptr_t)k_sig_arg(ucv, 1),
                              k_sig_arg(ucv, 2),
                              nr == K_SYS_FACCESSAT2 ? k_sig_arg(ucv, 3) : 0);
    // Path syscalls trapped by the compat filter. Forwards go through open(2)
    // (k_open_untrapped), never openat/newfstatat/lstat themselves: those are
    // trapped, and a trapped syscall issued from this handler kills the
    // process (SIGSYS is blocked for the duration of the handler).
    // Android's app policy traps fork(57) (the sandbox already forks for the
    // guest in kimi_guest_spawn, so it must be a plain clone(SIGCHLD)). The
    // child continues from the same ucontext and gets 0 as the fork result.
    case K_SYS_FORK:
        return k_sys(K_SYS_CLONE, K_SIGCHLD, 0, 0, 0, 0, 0);
    // vfork(2) and clone(CLONE_VM|CLONE_VFORK) are trapped by the compat filter
    // (see install_seccomp_compat): the exec emulation replaces the image
    // in-process, which corrupts a suspended vfork parent, and musl's
    // posix_spawn uses vfork (xargs/timeout/tar -z/gzip/`time` crashed). A real
    // fork gives the child a private address space; its execve then traps
    // normally. A clone with CLONE_THREAD never reaches this case, but forward
    // it unchanged if it does.
    case K_SYS_VFORK:
        return k_sys(K_SYS_CLONE, K_SIGCHLD, 0, 0, 0, 0, 0);
    case K_SYS_CLONE: {
        long fl = k_sig_arg(ucv, 0);
        if ((fl & 0x4100L) != 0x4100L)
            return k_sys(K_SYS_CLONE, fl, k_sig_arg(ucv, 1), k_sig_arg(ucv, 2),
                         k_sig_arg(ucv, 3), k_sig_arg(ucv, 4), 0);
        // Keep CLONE_VM cleared (a private address space, which is what fixed
        // the suspended-vfork-parent corruption) and do NOT hand the caller's
        // child stack to clone(2): this handler still has to run in the child
        // before it returns, and the caller's stack is only a small thread
        // reservation (musl's clone() carves it out of the caller's buffer), so
        // the handler's frames overran its mapping. Let the child share the
        // parent's stack for the duration of the handler, then hand it the real
        // child stack through rt_sigreturn: musl's __clone trampoline expects
        // %rsp == the clone child_stack argument and reads its closure from
        // there. Doing only one of the two never worked: stack in clone(2) but
        // the parent's %rsp restored -> popped garbage and jumped to 0; stack in
        // the context but not in clone(2) -> handler overflowed the guest stack.
        long stack = k_sig_arg(ucv, 1);
        long cr = k_sys(K_SYS_CLONE, K_SIGCHLD, 0, 0, 0, 0, 0);
        if (cr == 0 && stack != 0) k_sig_set_sp(ucv, (uint64_t)stack);
        return cr;
    }
    // Legacy path entry points trapped by Android's app policy: answer them
    // with the *at variants (see k_guest_pathop for the fallback chain).
    case K_NR_MKDIR:
        return k_guest_pathop(K_PATHOP_MKDIR,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), 0, 0, 0);
    case K_NR_RMDIR:
        return k_guest_pathop(K_PATHOP_RMDIR,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0, 0,
                              0, 0, 0);
    case K_NR_UNLINK:
        return k_guest_pathop(K_PATHOP_UNLINK,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0, 0,
                              0, 0, 0);
    case K_NR_SYMLINK: // symlink(target, linkpath)
        return k_guest_pathop(K_PATHOP_SYMLINK,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 1),
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0, 0,
                              0, 0);
    case K_NR_READLINK: { // readlink(path, buf, bufsz)
        char *b = (char *)(uintptr_t)k_sig_arg(ucv, 1);
        if (!b) return -14;
        return k_guest_pathop(K_PATHOP_READLINK,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0, 0,
                              0, b, k_sig_arg(ucv, 2));
    }
    case K_NR_RENAME: // rename(old, new)
        return k_guest_pathop(K_PATHOP_RENAME,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0),
                              (const char *)(uintptr_t)k_sig_arg(ucv, 1), 0, 0,
                              0, 0);
    case K_NR_LINK: // link(old, new) - no flags argument
        return k_guest_pathop(K_PATHOP_LINK,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0),
                              (const char *)(uintptr_t)k_sig_arg(ucv, 1), 0, 0,
                              0, 0);
    case K_NR_CHMOD: // chmod(path, mode)
        return k_guest_pathop(K_PATHOP_CHMOD,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), 0, 0, 0);
    case K_NR_CHOWN: // chown(path, uid, gid)
        return k_guest_pathop(K_PATHOP_CHOWN,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), k_sig_arg(ucv, 2), 0, 0);
    case K_NR_TRUNCATE: // truncate(path, length)
        return k_guest_pathop(K_PATHOP_TRUNCATE,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), 0, 0, 0);
    // utime(path, times) / utimes(path, times) / utimensat(AT_FDCWD,
    // path, times, flags): same guest-path mapping as chmod, with the
    // times pointer passed through unchanged.
    case K_SYS_UTIME: // utime(path, const struct utimbuf *)
        return k_guest_pathop(K_PATHOP_UTIME,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), 0, 0, 0);
    case K_SYS_UTIMES: // utimes(path, const struct timeval *)
        return k_guest_pathop(K_PATHOP_UTIMES,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 0), 0,
                              k_sig_arg(ucv, 1), 0, 0, 0);
    case K_SYS_UTIMENSAT: { // utimensat(dirfd, path, times, flags)
        long dfd = (int)k_sig_arg(ucv, 0); // sign-extend AT_FDCWD (-100)
        if (dfd != AT_FDCWD) {
            // utimensat is trapped, so re-issuing it with the raw pointer would
            // trap again inside the handler. Hand the path over in the magic
            // page, which the filter exempts.
            const char *sp = (const char *)(uintptr_t)k_sig_arg(ucv, 1);
            if (sp && k_safe_path_copy(sp) != 0) return -36;
            return k_sys(K_SYS_UTIMENSAT, dfd,
                         sp ? (long)K_SAFE_PATH_ADDR : 0, k_sig_arg(ucv, 2),
                         k_sig_arg(ucv, 3), 0, 0);
        }
        return k_guest_pathop(K_PATHOP_UTIMENSAT,
                              (const char *)(uintptr_t)k_sig_arg(ucv, 1), 0,
                              k_sig_arg(ucv, 2), k_sig_arg(ucv, 3), 0, 0);
    }
    // dup/dup2/dup3 are trapped by Android's app policy as well, and busybox
    // ash's redirect path retries them forever when they answer -ENOSYS (one
    // "echo x > file" burned a whole CPU on a raw trap loop). Re-implement
    // them over fcntl(F_DUPFD): close the wanted number, then ask for exactly
    // that number. fcntl is not trapped, so this never nests.
    case K_SYS_DUP: // dup(oldfd)
        return k_sys(K_SYS_FCNTL, k_sig_arg(ucv, 0), F_DUPFD, 0, 0, 0, 0);
    case K_SYS_DUP2: { // dup2(oldfd,newfd)
        long ofd = k_sig_arg(ucv, 0);
        long nfd = k_sig_arg(ucv, 1);
        long v;
        if (nfd < 0 || nfd > 65535) return -9; // EBADF
        v = k_sys(K_SYS_FCNTL, ofd, F_GETFD, 0, 0, 0, 0);
        if (v < 0) return -9; // EBADF, and dup2 leaves newfd untouched
        if (ofd == nfd) return nfd;
        k_sys(K_SYS_CLOSE, nfd, 0, 0, 0, 0, 0);
        v = k_sys(K_SYS_FCNTL, ofd, F_DUPFD, nfd, 0, 0, 0);
        if (v < 0) return v;
        if (v != nfd) { // could not pin the exact number: report EMFILE
            k_sys(K_SYS_CLOSE, v, 0, 0, 0, 0, 0);
            return -24;
        }
        return nfd;
    }
    case K_SYS_DUP3: { // dup3(oldfd,newfd,flags)
        long ofd = k_sig_arg(ucv, 0);
        long nfd = k_sig_arg(ucv, 1);
        long fl = k_sig_arg(ucv, 2);
        long v;
        if (fl & ~O_CLOEXEC) return -22; // -EINVAL
        if (ofd == nfd) return -22;      // dup3 rejects equal fds
        if (nfd < 0 || nfd > 65535) return -9;
        v = k_sys(K_SYS_FCNTL, ofd, F_GETFD, 0, 0, 0, 0);
        if (v < 0) return -9;
        k_sys(K_SYS_CLOSE, nfd, 0, 0, 0, 0, 0);
        v = k_sys(K_SYS_FCNTL, ofd,
                  (fl & O_CLOEXEC) ? F_DUPFD_CLOEXEC : F_DUPFD, nfd, 0, 0, 0);
        if (v < 0) return v;
        if (v != nfd) {
            k_sys(K_SYS_CLOSE, v, 0, 0, 0, 0, 0);
            return -24;
        }
        return nfd;
    }
    // pipe(2) is trapped by Android's policy; pipe2 is usually allowed, so
    // answer with pipe2 (or a socketpair if this policy traps that too).
    case K_SYS_PIPE: // pipe(fds[2])
        return k_pipe_make(k_sig_arg(ucv, 0), 0);
    case K_SYS_PIPE2: // pipe2(fds[2], flags)
        return k_pipe_make(k_sig_arg(ucv, 0), k_sig_arg(ucv, 1));
    case K_SYS_OPEN: { // open(path, flags, mode): same sysroot fallback as openat
        long p = k_sig_arg(ucv, 0);
        long f = k_sig_arg(ucv, 1);
        long m = k_sig_arg(ucv, 2);
        return k_guest_open((const char *)(uintptr_t)p, f, m);
    }
    case K_SYS_OPENAT: {
        long dirfd = k_sig_arg(ucv, 0);
        long p = k_sig_arg(ucv, 1);
        long f = k_sig_arg(ucv, 2);
        long m = k_sig_arg(ucv, 3);
        long rc;
        if (dirfd == AT_FDCWD) {
            rc = k_guest_open((const char *)(uintptr_t)p, f, m);
        } else {
            static char fp[1152];
            if (k_fd_join(fp, sizeof fp, dirfd, (const char *)(uintptr_t)p) != 0)
                return -36;
            rc = k_open_untrapped(fp, f, m);
        }
        return rc;
    }
    // Android's policy lets chdir/getcwd through, but the kernel resolves them
    // in Android's namespace: remap them so `cd /tmp` works and getcwd never
    // leaks the host sysroot path.
    case K_SYS_CHDIR:
        return k_guest_chdir((const char *)(uintptr_t)k_sig_arg(ucv, 0));

    // Legacy poll entry points Android refuses with ENOSYS (see k_denied_nrs).
    // The guest fds are host fds, so the allowed equivalent entry points keep
    // the full kernel semantics (timeout including infinity, EINTR, POLLHUP/
    // POLLERR), unlike a loader-owned pollfd table:
    //   poll(fds, n, ms)             -> ppoll(fds, n, {ms}, NULL, 0)
    //   select(n, r, w, e, timeval)  -> pselect6(n, r, w, e, {tv->ts}, NULL)
    //   epoll_wait(ep, ev, max, ms)  -> epoll_pwait(ep, ev, max, ms, NULL, 0)
    case K_SYS_POLL:
    case K_SYS_SELECT:
    case K_SYS_EPOLL_WAIT: {
        if (nr == K_SYS_EPOLL_WAIT)
            return k_sys(K_SYS_EPOLL_PWAIT, k_sig_arg(ucv, 0),
                         k_sig_arg(ucv, 1), k_sig_arg(ucv, 2),
                         k_sig_arg(ucv, 3), 0, 0);
        if (nr == K_SYS_POLL) {
            long ms = k_sig_arg(ucv, 2);
            struct k_ts {
                long sec;
                long nsec;
            } ts;
            struct k_ts *tsp = 0;
            if (ms >= 0) {
                ts.sec = ms / 1000;
                ts.nsec = (ms % 1000) * 1000000L;
                tsp = &ts;
            }
            return k_sys(K_SYS_PPOLL, k_sig_arg(ucv, 0), k_sig_arg(ucv, 1),
                         (long)(uintptr_t)tsp, 0, 0, 0);
        }
        { // select: struct timeval {sec, usec} -> struct timespec, NULL = wait
            const long *tv = (const long *)(uintptr_t)k_sig_arg(ucv, 4);
            struct k_ts {
                long sec;
                long nsec;
            } ts;
            struct k_ts *tsp = 0;
            if (tv != 0) {
                ts.sec = tv[0];
                ts.nsec = tv[1] * 1000L;
                tsp = &ts;
            }
            return k_sys(K_SYS_PSELECT6, k_sig_arg(ucv, 0), k_sig_arg(ucv, 1),
                         k_sig_arg(ucv, 2), k_sig_arg(ucv, 3),
                         (long)(uintptr_t)tsp, 0);
        }
    }

    case K_SYS_NEWFSTATAT: {
        long dirfd = k_sig_arg(ucv, 0);
        long p = k_sig_arg(ucv, 1);
        long buf = k_sig_arg(ucv, 2);
        long fl = k_sig_arg(ucv, 3);
        if (!p) return -14; // -EFAULT
        if (*(const char *)(uintptr_t)p == 0 && (fl & AT_EMPTY_PATH))
            return k_sys(K_SYS_FSTAT, dirfd, buf, 0, 0, 0, 0);
        return k_guest_stat(dirfd, (const char *)(uintptr_t)p, buf,
                            (fl & AT_SYMLINK_NOFOLLOW) != 0);
    }
#endif
    #if defined(__aarch64__)
    case K_NR_FACCESSAT2: // faccessat2 -> faccessat(48); neither is trapped here
        return k_sys(K_SYS_FACCESSAT, k_sig_arg(ucv, 0), k_sig_arg(ucv, 1),
                     k_sig_arg(ucv, 2), 0, 0, 0);
#endif
    case K_NR_OPENAT2: { // openat2 -> untrapped open of the same arguments
        long dirfd = k_sig_arg(ucv, 0);
        long p = k_sig_arg(ucv, 1);
        long howp = k_sig_arg(ucv, 2);
        long sz = k_sig_arg(ucv, 3);
        if (!howp || (sz != 24 && sz != 32)) return -22; // -EINVAL
        const uint64_t *how = (const uint64_t *)(uintptr_t)howp;
        if (dirfd == AT_FDCWD)
            return k_open_untrapped((const char *)(uintptr_t)p, (long)how[0],
                                    (long)how[1]);
        {
            static char fp[1152];
            if (k_fd_join(fp, sizeof fp, dirfd, (const char *)(uintptr_t)p) != 0)
                return -36;
            return k_open_untrapped(fp, (long)how[0], (long)how[1]);
        }
    }
    case K_NR_RSEQ:      // registration is optional bookkeeping
    case K_NR_ROBUST_LIST: // futex robustness is process-local, never armed
        return 0;
    default:
        return -38; // -ENOSYS
    }
}
// ===========================================================================
// In-process execve / execveat
// ===========================================================================
//
// Known divergences from a real execve (documented, not fixed):
//   - Threads: Linux kills every other thread on exec. This emulation cannot
//     enumerate them without ptrace/pidfd tricks, so threads of a multi-
//     threaded guest keep running against the old address space; a guest that
//     execs from a thread pool leaves stale threads alive until they exit.
//   - The old image's heap, TLS block and signal stack are not unmapped (their
//     exact ranges are not tracked); each exec leaks them until the guest
//     process ends.
//   - Signal handlers and alternate stacks stay installed (a real exec resets
//     the dispositions to default); our SIGSYS shim must stay installed.
//   - argv/envp/path pointers are validated against /proc/self/maps and come
//     back as EFAULT when unreadable, matching the kernel's fault behaviour.
//
// Android's SELinux policy refuses execute_no_trans for files under the app's
// data dir, so a guest exec can never reach the kernel (measured: EACCES for
// every path in the sysroot - which is why `sh -c` only worked for builtins).
// A successful exec replaces the *whole* process image, and the images we run
// are PIE, so it can be honoured without fork:
//   1. resolve the path inside the sysroot (following links and #! chains),
//   2. map the new executable + its PT_INTERP next to the old image,
//   3. build a fresh SysV startup stack (argc/argv/envp/auxv) at the guest
//      stack top,
//   4. unmap the old image and rewrite the pending SIGSYS ucontext so that the
//      handler's rt_sigreturn delivers control at the new entry.
//
// This code, its statics and the seccomp filter live in libkimios.so, mapped
// outside the guest arena, and the filter is a process attribute: neither is
// affected by unmapping the guest image, so the SIGSYS shim keeps working for
// the new image.
//
// Documented divergences from a real exec (all deliberate):
//   * the old TLS block and heap are not released (we cannot know their
//     addresses), so each exec leaks them;
//   * argv/envp entries are followed in place: a wild pointer kills the
//     process instead of returning EFAULT;
//   * other threads are not killed (the guest images we run are single
//     threaded);
//   * a #! interpreter receives the *resolved* script path, not the original
//     pathname, because it has to open the file through our host namespace;
//   * FS/GS (x86_64) and TPIDR_EL0 (aarch64) are left at the old image's
//     thread pointer even though the kernel clears it on exec: every real libc
//     installs its own during startup, and this shim is bionic code whose
//     optional log path can use TLS, where a null base would crash.
//   * the SIGSYS/fatal handlers stay installed and the old image's signal
//     dispositions persist (a real exec resets them to SIG_DFL/empty).

#define K_EXEC_PATH 1024
#define K_EXEC_DEPTH 4          // #! nesting cap (same as the kernel's)
#define K_EXEC_STACK_GAP (16 * 1024) // space kept below the trapped RSP
#define K_EXEC_STACK_MIN (256 * 1024) // refuse to start with less than this

static char g_exec_path[K_EXEC_DEPTH + 1][K_EXEC_PATH]; // resolved per level
static char g_exec_interp[K_EXEC_DEPTH][K_EXEC_PATH];   // #! interpreter paths
static char g_exec_sharg[K_EXEC_DEPTH][K_EXEC_PATH];    // optional #! argument
static char g_exec_dir[K_EXEC_PATH];                    // /proc/self/fd/<n>
static uint8_t g_exec_head[K_EXEC_PATH];                // header probe

// Exec argument validation. The kernel answers unreadable argv/envp/path
// pointers with EFAULT; without this check a wild pointer would take a
// SIGSEGV inside the SIGSYS handler and kill the whole guest (the handler runs
// with SIGSYS blocked, so it must never fault). Readable ranges come from
// /proc/self/maps via untrapped syscalls, reloaded per exec attempt.
#define K_EXEC_MAPS_MAX 262144
static char g_exec_maps[K_EXEC_MAPS_MAX];
static int g_exec_maps_ok;

static int k_exec_maps_load(void) {
    long fd = k_open_untrapped("/proc/self/maps", O_RDONLY, 0);
    if (fd < 0) return -1;
    size_t off = 0;
    int complete = 0;
    for (;;) {
        if (off + 1 >= sizeof g_exec_maps) break; // full: truncated below
        long n = k_sys(K_SYS_READ, fd, (long)(uintptr_t)(g_exec_maps + off),
                       (long)(sizeof g_exec_maps - 1 - off), 0, 0, 0);
        if (n < 0) break;
        if (n == 0) { complete = 1; break; }
        off += (size_t)n;
    }
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    g_exec_maps[off] = 0;
    // Only a COMPLETE read is authoritative. /proc/self/maps is ordered by
    // address, so a truncated read loses the highest mappings - and the guest
    // stack (where argv and envp always live) is the last thing in the file.
    // Validating against a truncated map rejects every valid argument pointer,
    // which surfaces as execve returning EFAULT and the shell exiting 126.
    // When the map is incomplete, fall back to best effort (no validation),
    // which is what this code did before the check existed.
    g_exec_maps_ok = complete && off > 0;
    return g_exec_maps_ok ? 0 : -1;
}

static int k_exec_hexval(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

// End (exclusive) of the readable mapping containing , or 0.
static uintptr_t k_exec_vma_end(uintptr_t a) {
    const char *s = g_exec_maps;
    while (*s) {
        uintptr_t lo = 0, hi = 0;
        int d, any = 0;
        while (*s == ' ') s++;
        while ((d = k_exec_hexval(*s)) >= 0) {
            lo = (lo << 4) | (uintptr_t)d;
            any = 1;
            s++;
        }
        if (!any || *s != '-') {
            while (*s && *s != '\n') s++;
            if (*s) s++;
            continue;
        }
        s++;
        any = 0;
        while ((d = k_exec_hexval(*s)) >= 0) {
            hi = (hi << 4) | (uintptr_t)d;
            any = 1;
            s++;
        }
        if (!any || *s != ' ') {
            while (*s && *s != '\n') s++;
            if (*s) s++;
            continue;
        }
        s++;
        if (s[0] == 'r' && a >= lo && a < hi) return hi;
        while (*s && *s != '\n') s++;
        if (*s) s++;
    }
    return 0;
}

// 1 when the 8-byte slot at p is readable (1 also when maps are unavailable,
// i.e. best effort), 0 when provably unreadable.
static int k_exec_ok_slot(long p) {
    if (!g_exec_maps_ok) return 1;
    if (!p) return 0;
    uintptr_t e = k_exec_vma_end((uintptr_t)p);
    return e != 0 && e - (uintptr_t)p >= 8;
}

// 1 when the C string at p is readable and NUL-terminated within a mapping.
static int k_exec_ok_str(long p) {
    if (!g_exec_maps_ok) return 1;
    if (!p) return 0;
    uintptr_t va = (uintptr_t)p;
    int guard = 0;
    while (guard++ < 64) {
        uintptr_t e = k_exec_vma_end(va);
        if (!e) return 0;
        const char *s = (const char *)va;
        for (uintptr_t i = 0; i < e - va; i++)
            if (!s[i]) return 1;
        va = e;
    }
    return 0;
}

// Copy a NUL-terminated guest string. Returns 0, or -1 when unreadable/too long.
static int k_exec_str(long p, char *out, size_t cap) {
    if (!p || cap == 0) return -1;
    const char *s = (const char *)(uintptr_t)p;
    size_t i;
    for (i = 0; i + 1 < cap; i++) {
        out[i] = s[i];
        if (!s[i]) return 0;
    }
    out[i] = 0;
    return s[i] ? -1 : 0;
}

static int k_exec_starts_with(const char *s, const char *prefix) {
    while (*prefix) {
        if (*s++ != *prefix++) return 0;
    }
    return 1;
}

// Resolve a guest exec path to the path we can open. Absolute paths are
// re-rooted under the sysroot (unless they already are), relative ones keep
// the real cwd (the guest's chdir is a real chdir). Absolute symlink targets
// are re-rooted by k_root_resolve. Returns 0 or a negative errno.
static int k_exec_resolve(const char *path, long dirfd, char *out, size_t cap) {
    char joined[K_EXEC_PATH];
    if (path[0] == '/') {
        long sl = k_strlen(g_sysroot);
        if (sl > 0 && k_exec_starts_with(path, g_sysroot) &&
            (path[sl] == '/' || path[sl] == 0)) {
            if (k_join(joined, sizeof joined, path, NULL, NULL) != 0) return -36;
        } else if (k_join(joined, sizeof joined, g_sysroot, path, NULL) != 0) {
            return -36; // -ENAMETOOLONG
        }
    } else {
        if (dirfd != AT_FDCWD) {
            char fdl[48];
            char *p = fdl;
            p = k_stpcpy(p, "/proc/self/fd/");
            long v = dirfd;
            char d[16];
            int i = 0;
            if (v < 0) return -9; // -EBADF
            do { d[i++] = (char)('0' + (int)(v % 10)); v /= 10; } while (v);
            while (i) *p++ = d[--i];
            *p = 0;
            long n = k_sys(K_SYS_READLINKAT, AT_FDCWD, (long)(uintptr_t)fdl,
                           (long)(uintptr_t)g_exec_dir,
                           (long)sizeof g_exec_dir - 1, 0, 0);
            if (n <= 0) return -9;
            g_exec_dir[n] = 0;
            if (k_join(joined, sizeof joined, g_exec_dir, "/", path) != 0) return -36;
        } else if (k_join(joined, sizeof joined, path, NULL, NULL) != 0) {
            return -36;
        }
    }
    if (k_root_resolve(g_sysroot, joined, out, cap) != 0) return -36;
    return 0;
}

// First bytes of the target; returns the byte count or a negative errno.
static long k_exec_head(const char *path) {
    long fd = k_open_untrapped(path, O_RDONLY, 0);
    if (fd < 0) return fd;
    long got = k_pread((int)fd, g_exec_head, (long)sizeof g_exec_head, 0);
    k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    return got;
}

static int k_exec_is_script(const uint8_t *h, long n) {
    return n >= 2 && h[0] == '#' && h[1] == '!';
}

static int k_exec_is_elf(const uint8_t *h, long n) {
    return n >= 4 && h[0] == 0x7f && h[1] == 'E' && h[2] == 'L' && h[3] == 'F';
}

// Parse `#!interp [arg]\n` into g_exec_interp[level]/g_exec_sharg[level].
// Returns 0 or -8 (-ENOEXEC) when the line carries no interpreter.
static int k_exec_shebang(long n, int level) {
    char *interp = g_exec_interp[level];
    char *arg = g_exec_sharg[level];
    long i = 2;
    size_t k = 0;
    while (i < n && (g_exec_head[i] == ' ' || g_exec_head[i] == '\t')) i++;
    while (i < n && g_exec_head[i] != ' ' && g_exec_head[i] != '\t' &&
           g_exec_head[i] != '\n' && g_exec_head[i] != '\r') {
        if (k + 1 >= K_EXEC_PATH) return -8;
        interp[k++] = (char)g_exec_head[i++];
    }
    interp[k] = 0;
    if (!k) return -8;
    while (i < n && (g_exec_head[i] == ' ' || g_exec_head[i] == '\t')) i++;
    k = 0;
    if (i < n && g_exec_head[i] != '\n' && g_exec_head[i] != '\r') {
        while (i < n && g_exec_head[i] != '\n' && g_exec_head[i] != '\r') {
            if (k + 1 >= K_EXEC_PATH) return -8;
            arg[k++] = (char)g_exec_head[i++];
        }
    }
    while (k && (arg[k - 1] == ' ' || arg[k - 1] == '\t')) k--;
    arg[k] = 0;
    return 0;
}

static long k_exec_map_errno(int rc) {
    switch (rc) {
    case KE_OPEN: return -2;    // -ENOENT
    case KE_INTERP: return -2;  // -ENOENT (missing PT_INTERP)
    case KE_IO: return -5;      // -EIO
    case KE_FORMAT: return -8;  // -ENOEXEC
    case KE_ARCH: return -8;    // -ENOEXEC (wrong guest architecture)
    case KE_TOOBIG:
    case KE_MAP: return -12;    // -ENOMEM
    case KE_ARG: return -22;    // -EINVAL
    default: return -5;
    }
}

static void k_exec_keep(k_img_span *s, const kimi_elf_info *i) {
    s->used = 1;
    s->base = i->base;
    s->lo = i->lo;
    s->hi = i->hi;
}

static void k_exec_drop(k_img_span *s) {
    if (!s->used) return;
    s->used = 0;
    if (s->hi <= s->lo) return;
    k_sys(K_SYS_MUNMAP, (long)(uintptr_t)(s->base + s->lo), (long)(s->hi - s->lo),
          0, 0, 0, 0);
}

// Unmap a freshly mapped image (used when a later step of the exec fails).
static void k_exec_drop_span(const kimi_elf_info *i) {
    if (!i || i->hi <= i->lo) return;
    k_sys(K_SYS_MUNMAP, (long)(uintptr_t)(i->base + i->lo), (long)(i->hi - i->lo),
          0, 0, 0, 0);
}

// Map the new executable and, when it is dynamically linked, its interpreter.
// `fixed` is true for ET_EXEC, whose address is pinned: the old image has to
// leave the arena before the reservation can succeed (nothing in the Alpine
// sysroot is ET_EXEC today, but be correct for glibc distro sysroots). On
// failure the new mappings are released and the old image is left as it was
// (except for the already-dropped ET_EXEC case). Returns 0 or a negative errno.
static long k_exec_map_image(const char *target, int fixed, kimi_elf_info *nex,
                             kimi_elf_info *nitp, kimi_elf_info **ipp) {
    *ipp = NULL;
    if (fixed) {
        k_exec_drop(&g_cur_exe);
        k_exec_drop(&g_cur_itp);
    }
    int rc = map_elf(target, nex);
    if (rc != KE_OK) return k_exec_map_errno(rc);
    if (nex->interp[0]) {
        static char ipath[K_EXEC_PATH];
        static char ireal[K_EXEC_PATH];
        rc = resolve_interp(g_sysroot, nex->interp, ipath, sizeof ipath);
        if (rc != KE_OK) {
            k_exec_drop_span(nex);
            return -2; // -ENOENT
        }
        if (k_root_resolve(g_sysroot, ipath, ireal, sizeof ireal) != 0) {
            k_exec_drop_span(nex);
            return -36;
        }
        rc = map_elf(ireal, nitp);
        if (rc != KE_OK) {
            k_exec_drop_span(nex);
            return k_exec_map_errno(rc);
        }
        *ipp = nitp;
    }
    return 0;
}

// Opt-in trace line for k_exec_emulate (enable with the seccomp_trace file).
// This runs INSIDE the SIGSYS handler, so it must never enter liblog:
// __android_log_write opens /dev/pmsg0 with openat, our compat filter traps
// openat, and a trap taken while SIGSYS is blocked kills the process (measured:
// the exec emulation died exactly here on the device). Raw write(2) only.
static char *k_emit_long(char *p, long v) {
    char d[24];
    int i = 0;
    unsigned long u = v < 0 ? (unsigned long)(-v) : (unsigned long)v;
    if (v < 0) *p++ = '-';
    do {
        d[i++] = (char)('0' + (int)(u % 10));
        u /= 10;
    } while (u && i < 23);
    while (i) *p++ = d[--i];
    return p;
}

static void k_exec_trace(const char *msg, const char *path, long a, long b) {
    if (!g_seccomp_trace) return;
    char buf[320];
    char *p = buf;
    const char *m = "exec ";
    while (*m) *p++ = *m++;
    for (int i = 0; msg[i] && i < 24; i++) *p++ = msg[i];
    m = " path=";
    while (*m) *p++ = *m++;
    if (path) {
        for (int i = 0; path[i] && i < 128; i++) *p++ = path[i];
    } else {
        *p++ = '-';
    }
    m = " a=";
    while (*m) *p++ = *m++;
    p = k_emit_long(p, a);
    m = " b=";
    while (*m) *p++ = *m++;
    p = k_emit_long(p, b);
    *p++ = '\n';
    long n = (long)(p - buf);
    if (g_trace_fd >= 0) k_write_n(g_trace_fd, buf, n);
    k_write_n(2, buf, n);
}

// Storage for the argv/envp copies an ET_EXEC exec needs (see k_exec_emulate):
// the fixed-address map drops the old image first, so a string that lived in
// it would be gone before the new startup stack is built. `which` selects the
// argv and envp halves of the arena.
static char g_exec_str_store[KIMI_ENV_STORE * 2];
static int k_exec_copy_vec(char *vec[], int n, size_t *used, int which) {
    size_t cap = sizeof g_exec_str_store;
    size_t lo = which ? cap / 2 : 0;      // envp half above the argv half
    size_t hi = which ? cap : cap / 2;
    if (which) *used = lo;
    for (int i = 0; i < n; i++) {
        size_t l = (size_t)k_strlen(vec[i]) + 1;
        if (*used + l > hi) return -7; // -E2BIG
        __builtin_memcpy(g_exec_str_store + *used, vec[i], l);
        vec[i] = g_exec_str_store + *used;
        *used += l;
    }
    return 0;
}

__attribute__((no_stack_protector))
static long k_exec_emulate(long nr, void *ucv) {
    const int is_at = (nr == K_NR_EXECVEAT);
    long dirfd = is_at ? k_sig_arg(ucv, 0) : AT_FDCWD;
    long pathp = k_sig_arg(ucv, is_at ? 1 : 0);
    long argp = k_sig_arg(ucv, is_at ? 2 : 1);
    long envp = is_at ? k_sig_arg(ucv, 3) : k_sig_arg(ucv, 2);
    long flags = is_at ? k_sig_arg(ucv, 4) : 0;

    // Bad guest pointers must come back as EFAULT, not a fatal SIGSEGV inside
    // the handler: load the readable ranges, then validate every pointer.
    g_exec_maps_ok = 0;
    k_exec_maps_load();
    if (!k_exec_ok_str(pathp)) return -14; // -EFAULT
    // Only AT_SYMLINK_NOFOLLOW / AT_EMPTY_PATH exist for execveat.
    if (flags & ~(long)(0x100 | 0x1000)) return -22;
    // Defensive: only an entered guest can exec (kimi_elf_load records these).
    if (!g_stack_top || !g_cur_exe.used) return -38;

    char path[K_EXEC_PATH];
    if (k_exec_str(pathp, path, sizeof path) != 0) return -36;
    if (!path[0]) return (flags & 0x1000) ? -22 : -2; // glibc fexecve fallback
    k_exec_trace("start", path, nr, flags);

    // Guest argv/envp: followed in place, bounded like the kernel (E2BIG).
    char *av[KIMI_MAX_ARGV + 1];
    int ac = 0;
    if (argp) {
        const uint64_t *ap = (const uint64_t *)(uintptr_t)argp;
        while (ac < KIMI_MAX_ARGV) {
            if (!k_exec_ok_slot(argp + 8L * ac)) return -14; // -EFAULT
            uint64_t v = ap[ac];
            if (!v) break;
            if (!k_exec_ok_str((long)v)) return -14;
            av[ac] = (char *)(uintptr_t)v;
            ac++;
        }
        if (ap[ac]) return -7; // -E2BIG
    }
    av[ac] = NULL;
    char *ev[KIMI_ENV_MAX + 1];
    int ec = 0;
    if (envp) {
        const uint64_t *ep = (const uint64_t *)(uintptr_t)envp;
        while (ec < KIMI_MAX_ENVP) {
            if (!k_exec_ok_slot(envp + 8L * ec)) return -14; // -EFAULT
            uint64_t v = ep[ec];
            if (!v) break;
            if (!k_exec_ok_str((long)v)) return -14;
            ev[ec] = (char *)(uintptr_t)v;
            ec++;
        }
        if (ep[ec]) return -7;
    }
    ev[ec] = NULL;

    // Walk #! chains: level `levels` holds the resolved script path, the next
    // resolution uses the interpreter path from that same level.
    char *cur = path;
    int levels = 0;
    long erc;
    for (;;) {
        erc = k_exec_resolve(cur, levels == 0 ? dirfd : AT_FDCWD,
                             g_exec_path[levels], K_EXEC_PATH);
        if (erc) return erc;
        k_exec_trace("resolve", g_exec_path[levels], levels, erc);
        long n = k_exec_head(g_exec_path[levels]);
        if (n < 0) return n;
        k_exec_trace("head", g_exec_path[levels], n, 0);
        if (k_exec_is_elf(g_exec_head, n)) {
            // A file that is only the ELF magic is malformed, not ET_EXEC:
            // reject it before anything is unmapped.
            if (n < (long)sizeof(Elf64_Ehdr)) return -8; // -ENOEXEC
            k_exec_trace("elf", g_exec_path[levels], n, 0);
            break;
        }
        if (!k_exec_is_script(g_exec_head, n)) return -8; // -ENOEXEC
        if (levels >= K_EXEC_DEPTH) return -40;           // -ELOOP
        if (k_exec_shebang(n, levels) != 0) return -8;
        k_exec_trace("shebang", g_exec_interp[levels], levels, 0);
        cur = g_exec_interp[levels];
        levels++;
    }

    // argv[0].. argv[n] for the new image. With no #! level this is the
    // guest's argv unchanged (argv[0] keeps the applet name busybox needs);
    // otherwise each level prepends [interp, (shebang arg), script] and the
    // guest's argv[0] is dropped, exactly like the kernel's load_script().
    // Fixed-address (ET_EXEC) images can only be mapped once the old image
    // leaves the arena, and the startup stack is built after that point: any
    // argv/envp string that lived in the old image would be unmapped by then.
    // Copy those strings into loader storage up front (this is what makes exec
    // of a non-PIE guest - Alpine's cc1, collect2, gcc - work).
    uint16_t etype;
    __builtin_memcpy(&etype, g_exec_head + 16, sizeof etype);
    const int fixed = (etype != ET_DYN);
    if (fixed) {
        size_t used = 0;
        if (k_exec_copy_vec(av, ac, &used, 0) != 0) return -7; // -E2BIG
        if (k_exec_copy_vec(ev, ec, &used, 1) != 0) return -7;
    }

    char *fin[KIMI_MAX_ARGV + 1];
    int nf = 0;
    if (levels == 0) {
        // No #! level: the guest's argv goes through untouched (argv[0] keeps
        // the applet name busybox dispatches on). The kernel forces argv[0]
        // to "" when the caller passed argc == 0.
        fin[nf++] = ac > 0 ? av[0] : (char *)"";
    }
    for (int k = levels - 1; k >= 0; k--) {
        fin[nf++] = g_exec_interp[k];
        if (g_exec_sharg[k][0]) fin[nf++] = g_exec_sharg[k];
        fin[nf++] = g_exec_path[k];
        if (nf > KIMI_MAX_ARGV) return -7;
    }
    for (int i = 1; i < ac; i++) {
        fin[nf++] = av[i];
        if (nf > KIMI_MAX_ARGV) return -7;
    }
    fin[nf] = NULL;

    static kimi_elf_info nex, nitp;
    const char *target = g_exec_path[levels];
    kimi_elf_info *ip = NULL;
    erc = k_exec_map_image(target, fixed, &nex, &nitp, &ip);
    if (erc) return erc;
    k_exec_trace("map", target, erc, ip != NULL);

    // The new image is mapped; the old one is still mapping the argv/envp
    // strings we are about to copy (they can live in the old image), so build
    // the stack first and only then drop the old image.
    static char env_store[KIMI_ENV_STORE];
    char *env2[KIMI_ENV_MAX + 2];
    int ec2 = env_prepare(g_sysroot, ev, env2, KIMI_ENV_MAX + 1, env_store,
                          sizeof env_store);

    // Size the startup block before writing it: build_stack stores from the
    // supplied top downwards, and the kernel's pending signal frame sits just
    // below the trapped RSP. build_stack cannot be "tried and corrected" - it
    // writes - so pick the top that provably clears the frame.
    long need = 16 + (long)k_strlen(KIMI_ARCH_NAME) + 1;
    if (ac == 0) need += 1;
    for (int i = 0; i < ac; i++) need += (long)k_strlen(av[i]) + 1;
    for (int i = 0; i < ec2; i++) need += (long)k_strlen(env2[i]) + 1;
    need += 8 + 8 * (long)(ac + 1) + 8 * (long)(ec2 + 1) + 16 * 25 + 32;

    uint64_t R = k_sig_sp(ucv);
    uint64_t top = g_stack_top;
    if (top < (uint64_t)need || top - (uint64_t)need < R)
        top = (R - K_EXEC_STACK_GAP) & ~(g_pagesz - 1);
    k_exec_trace("stack", target, (long)top, (long)R);
    if (top < g_stack_lo + K_EXEC_STACK_MIN) {
        k_exec_drop_span(&nex);
        if (ip) k_exec_drop_span(&nitp);
        return -12; // -ENOMEM: the guest stack region is exhausted
    }
    uint64_t sp = build_stack(top, &nex, ip, fin, env2);
    if (!sp) {
        k_exec_drop_span(&nex);
        if (ip) k_exec_drop_span(&nitp);
        return -7; // -E2BIG: argv+envp cannot fit the startup frame
    }
    k_exec_trace("built", target, (long)sp, need);

    // Commit: the new image replaces the old one.
    k_exec_drop(&g_cur_exe);
    k_exec_drop(&g_cur_itp);
    k_exec_keep(&g_cur_exe, &nex);
    if (ip) k_exec_keep(&g_cur_itp, &nitp);
    k_exec_reset_signals();
    k_exec_close_cloexec();
    k_exec_redirect(ucv, ip ? ip->entry : nex.entry, sp);
    return 0;
}

// ===========================================================================
// Load + enter
// ===========================================================================

typedef struct {
    uint64_t entry; // absolute interpreter (or exe) entry
    uint64_t sp;    // initial stack pointer (points at argc)
} kimi_image;

static int kimi_elf_load(const char *exe, const char *sysroot,
                         char *const argv[], char *const envp[], kimi_image *img) {
    if (!exe || !exe[0] || !sysroot || !sysroot[0]) return KE_ARG;

    // Remember where the guest's files live: the exec emulation re-roots the
    // absolute path arguments of execve/execveat under this prefix.
    if (k_join(g_sysroot, sizeof g_sysroot, sysroot, NULL, NULL) != 0)
        g_sysroot[0] = 0;
    k_disk_from_sysroot();

    static kimi_elf_info exe_i;
    static kimi_elf_info itp_i;
    // An absolute symlink inside the image ("/bin/sh" -> "/bin/busybox") has to
    // be re-rooted under the sysroot before the kernel is asked to open it.
    static char exe_real[1024];
    if (k_root_resolve(sysroot, exe, exe_real, sizeof exe_real) != 0)
        return KE_ARG;
    int rc = map_elf(exe_real, &exe_i);
    if (rc != KE_OK) return rc;

    kimi_elf_info *ip = NULL;
    if (exe_i.interp[0]) {
        static char ipath[1024];
        rc = resolve_interp(sysroot, exe_i.interp, ipath, sizeof ipath);
        if (rc != KE_OK) {
            k_diag("cannot resolve the program interpreter ", exe_i.interp,
                   " inside the sysroot");
            return KE_INTERP;
        }
        static char ireal[1024];
        if (k_root_resolve(sysroot, ipath, ireal, sizeof ireal) != 0)
            return KE_ARG;
        rc = map_elf(ireal, &itp_i);
        if (rc != KE_OK) return rc;
        ip = &itp_i;
    }

    // Inject sysroot library dirs into LD_LIBRARY_PATH (glibc + musl).
    static char env_store[KIMI_ENV_STORE];
    char *env2[KIMI_ENV_MAX + 2];
    env_prepare(sysroot, envp, env2, KIMI_ENV_MAX + 1, env_store, sizeof env_store);

    void *st = (void *)k_sys(K_SYS_MMAP, 0, KIMI_STACK_SZ + g_pagesz, PROT_NONE,
                             MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if ((long)st < 0) {
        k_diag("cannot reserve the guest stack", NULL, NULL);
        return KE_STACK;
    }
    k_sys(K_SYS_MPROTECT, (long)((uint8_t *)st + g_pagesz), KIMI_STACK_SZ,
          PROT_READ | PROT_WRITE, 0, 0, 0);
    uint64_t stack_top = (uint64_t)st + g_pagesz + KIMI_STACK_SZ;
    uint64_t sp = build_stack(stack_top, &exe_i, ip, argv, env2);
    if (!sp) {
        k_diag("cannot build the guest startup stack", NULL, NULL);
        return KE_STACK;
    }

    // Record what this load owns so a later exec can replace exactly these
    // mappings. The loader, the seccomp filter and all of this file's static
    // buffers live in libkimios.so, outside the guest arena, so unmapping the
    // guest image cannot take them with it.
    k_exec_keep(&g_cur_exe, &exe_i);
    if (ip) k_exec_keep(&g_cur_itp, &itp_i);
    g_stack_lo = (uint64_t)st + g_pagesz;
    g_stack_top = stack_top;

    img->entry = ip ? ip->entry : exe_i.entry;
    img->sp = sp;
    return KE_OK;
}

#if defined(__aarch64__)
__attribute__((noreturn))
static void kimi_elf_enter(uint64_t sp, uint64_t entry) {
    // Fixed scratch registers (x16/x17) so the register zeroing below can never
    // alias the values being passed. x0 = rtld_fini (0: what exec gives us).
    register uint64_t r_sp __asm__("x16") = sp;
    register uint64_t r_entry __asm__("x17") = entry;
    __asm__ volatile("mov x29, xzr\n\t"
                     "mov x30, xzr\n\t"
                     "mov x0, xzr\n\t"
                     "mov sp, %0\n\t"
                     "br %1\n\t" ::"r"(r_sp),
                     "r"(r_entry)
                     : "memory", "cc");
    __builtin_unreachable();
}
#else
__attribute__((noreturn))
static void kimi_elf_enter(uint64_t sp, uint64_t entry) {
    // rdx = rtld_fini (glibc's static _start forwards it to __libc_start_main
    // as atexit(rtld_fini); garbage there crashes at exit). The kernel exec
    // path zeroes it, so do the same. rbp is zeroed for clean backtraces.
    // Fixed scratch registers (r11/rax) keep the zeroing from clobbering the
    // values being passed.
    register uint64_t r_sp __asm__("r11") = sp;
    register uint64_t r_entry __asm__("rax") = entry;
    __asm__ volatile("cld\n\t"
                     "xorl %%edx, %%edx\n\t"
                     "xorl %%ebp, %%ebp\n\t"
                     "movq %0, %%rsp\n\t"
                     "jmp *%1\n\t" ::"r"(r_sp),
                     "r"(r_entry)
                     : "memory", "cc");
    __builtin_unreachable();
}
#endif

// ===========================================================================
// Parent orchestration
// ===========================================================================

static void capture_host_aux(void) {
    g_hwcap = getauxval(AT_HWCAP);
    g_hwcap2 = getauxval(AT_HWCAP2);
    g_vdso = getauxval(AT_SYSINFO_EHDR);
    g_minsigstksz = getauxval(AT_MINSIGSTKSZ);
    long ps = sysconf(_SC_PAGESIZE);
    if (ps > 0) g_pagesz = (uint64_t)ps;
    g_uid = getuid();
    g_gid = getgid();
    if (k_sys(K_SYS_GETRANDOM, (long)g_random, sizeof g_random, 0, 0, 0, 0) !=
        (long)sizeof g_random)
        for (int i = 0; i < 16; i++) g_random[i] = (uint8_t)(i * 7 + 13);
    if (g_pagesz != 4096)
        LOGE("WARNING: page size %lu != 4096; 4 KiB-aligned guest libs may fail",
             (unsigned long)g_pagesz);
}

// Child side: raw syscalls only from the fork point on.
static void child_run(const char *exe, const char *sysroot, char *const argv[],
                      char *const envp[]) {
    // Trace switches are read before the chdir and against the absolute guest
    // root, so a failure in the prologue below still leaves a trail:
    //   <sysroot>/tmp/kimi_elf_trace   stages (read before the chdir)
    //   <sysroot>/tmp/seccomp_trace    trapped syscall numbers
    // Markers go to <sysroot>/tmp/kimi_elf_trace.log (created if possible) and
    // always to fd 2, the caller's capture pipe.
    static char tpath[1024];
    g_elf_trace = 0;
    g_seccomp_trace = 0;
    g_trace_fd = -1;
    if (k_join(tpath, sizeof tpath, sysroot, "/tmp/", "kimi_elf_trace") == 0 &&
        k_is_file(tpath))
        g_elf_trace = 1;
    if (k_join(tpath, sizeof tpath, sysroot, "/tmp/", "seccomp_trace") == 0 &&
        k_is_file(tpath))
        g_seccomp_trace = 1;
    if (g_elf_trace &&
        k_join(tpath, sizeof tpath, sysroot, "/tmp/", "kimi_elf_trace.log") == 0)
        g_trace_fd = (int)k_open_untrapped(
            tpath, 1 /*O_WRONLY*/ | 64 /*O_CREAT*/ | 1024 /*O_APPEND*/, 0600);
    if (g_elf_trace) k_trace("S0-enter", 0);

    // 1. Clear the inherited signal mask. POSIX: the forking thread's mask is
    //    inherited, bionic/ART can leave SIGSYS blocked, and a seccomp trap with
    //    SIGSYS blocked kills the process with no handler entry (128+SIGSYS:
    //    exactly the "dies right after the load" symptom). This has to happen
    //    before the compat filter is installed, while rt_sigprocmask is still
    //    the real syscall. The mask is read back afterwards (real syscall too)
    //    and traced, so a wrong mask is visible in the log.
    uint64_t empty = 0;
    long rm = k_sys(K_SYS_RT_SIGPROCMASK, 2 /*SIG_SETMASK*/, (long)&empty, 0, 8, 0, 0);
    uint64_t curmask = 0;
    k_sys(K_SYS_RT_SIGPROCMASK, 0 /*SIG_BLOCK with a NULL set = read the mask*/, 0,
          (long)&curmask, 8, 0, 0);
    if (g_elf_trace) {
        k_trace("S1-unmask", rm);
        k_trace("S1-mask", (long)curmask);
    }

    // 2. Handler first, so any trap is deliverable from here on.
    install_sigsys_shim();
    if (g_elf_trace) k_trace("S2-shim", 0);

    // Shell and coding commands start in their shared project directory.
    // Other guest entry points retain their original sysroot working directory.
    const char *cwd = sysroot;
    for (int i = 0; envp && envp[i]; ++i) {
        if (strncmp(envp[i], "KIMI_WORKDIR=", 13) == 0) {
            cwd = envp[i] + 13;
            break;
        }
    }
    long cr = k_sys(K_SYS_CHDIR, (long)(uintptr_t)cwd, 0, 0, 0, 0, 0);
    if (g_elf_trace) k_trace("S3-chdir", cr);

    // 4. Compat filter last: nothing above it may trap. The value is the failing
    //    prctl (0 = both succeeded), so a rejected install is visible.
    long fr = install_seccomp_compat();
    if (g_elf_trace) k_trace("S4-filter", fr);

    kimi_image img;
    int rc = kimi_elf_load(exe, sysroot, argv, envp, &img);
    if (g_elf_trace) k_trace("S5-load", rc);
    if (rc != KE_OK) {
        // kimi_elf_load already wrote the specific reason to stderr.
        LOGE("guest load failed (%d) for %s", rc, exe);
        k_sys(K_SYS_EXIT, 127, 0, 0, 0, 0, 0);
    }
    // The mask was emptied in step 1 and nothing in between re-blocks it, so the
    // guest enters with the fresh mask execve semantics require. There is no
    // post-load rt_sigprocmask on purpose: that call is trapped now, and the
    // guest's own first trap is the honest test of the shim.
    if (g_elf_trace) k_trace("S6-enter", 0);
    kimi_elf_enter(img.sp, img.entry);
}


pid_t kimi_guest_spawn(const char *exe, const char *sysroot,
                       char *const argv[], char *const envp[],
                       int *out_stdin, int *out_stdout) {
    capture_host_aux();

    int inpipe[2], outpipe[2];
    if (pipe2(inpipe, O_CLOEXEC) != 0 || pipe2(outpipe, O_CLOEXEC) != 0) return -1;
    pid_t pid = fork();
    if (pid == 0) {
        k_sys(K_SYS_CLOSE, inpipe[1], 0, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, outpipe[0], 0, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, inpipe[0], 0, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, outpipe[1], 1, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, outpipe[1], 2, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, inpipe[0], 0, 0, 0, 0, 0);
        k_sys(K_SYS_CLOSE, outpipe[1], 0, 0, 0, 0, 0);
        for (int fd = 3; fd < 1024; fd++) k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        child_run(exe, sysroot, argv, envp);
        k_sys(K_SYS_EXIT, 127, 0, 0, 0, 0, 0);
    }
    k_sys(K_SYS_CLOSE, inpipe[0], 0, 0, 0, 0, 0);
    k_sys(K_SYS_CLOSE, outpipe[1], 0, 0, 0, 0, 0);
    if (out_stdin) *out_stdin = inpipe[1];
    if (out_stdout) *out_stdout = outpipe[0];
    return pid;
}

// Interactive variant: give the guest a real PTY (controlling terminal) so
// isatty()/TIOCGWINSZ/line-discipline/job-control work (sh -i, top, vi, htop).
// Returns the child pid; *out_master is the parent's non-blocking master fd
// (write = child stdin, read = child stdout+stderr).
pid_t kimi_guest_spawn_pty(const char *exe, const char *sysroot,
                           char *const argv[], char *const envp[], int rows,
                           int cols, int *out_master) {
    capture_host_aux();

    int master = posix_openpt(O_RDWR | O_NOCTTY);
    if (master < 0) return -1;
    if (grantpt(master) != 0 || unlockpt(master) != 0) {
        close(master);
        return -1;
    }
    const char *slave_name = ptsname(master);
    if (!slave_name) {
        close(master);
        return -1;
    }
    int slave = open(slave_name, O_RDWR);
    if (slave < 0) {
        close(master);
        return -1;
    }
    struct winsize ws;
    memset(&ws, 0, sizeof ws);
    ws.ws_row = (unsigned short)rows;
    ws.ws_col = (unsigned short)cols;
    ioctl(master, TIOCSWINSZ, &ws);

    pid_t pid = fork();
    if (pid == 0) {
        // New session + controlling tty. Raw syscalls only after fork.
        k_sys(K_SYS_CLOSE, master, 0, 0, 0, 0, 0);
        k_sys(K_SYS_SETSID, 0, 0, 0, 0, 0, 0);
        k_sys(K_SYS_IOCTL, slave, 0x540E /*TIOCSCTTY*/, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, slave, 0, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, slave, 1, 0, 0, 0, 0);
        k_sys(K_SYS_DUP3, slave, 2, 0, 0, 0, 0);
        if (slave > 2) k_sys(K_SYS_CLOSE, slave, 0, 0, 0, 0, 0);
        for (int fd = 3; fd < 1024; fd++) k_sys(K_SYS_CLOSE, fd, 0, 0, 0, 0, 0);
        child_run(exe, sysroot, argv, envp);
        k_sys(K_SYS_EXIT, 127, 0, 0, 0, 0, 0);
    }
    close(slave);
    int fl = fcntl(master, F_GETFL, 0);
    if (fl >= 0) fcntl(master, F_SETFL, fl | O_NONBLOCK);
    if (out_master) *out_master = master;
    return pid;
}

int kimi_guest_wait(pid_t pid, int *status) {
    int st = 0;
    long r = wait4(pid, &st, 0, NULL);
    if (status) *status = st;
    return (int)r;
}

// Synchronous run: capture guest stdout/stderr into `out` (cap bytes), wait for
// exit, report length + code. Used by the shell's SYS_LINUX_RUN path.
int kimi_guest_capture(const char *exe, const char *sysroot, char *const argv[],
                       char *const envp[], char *out, size_t cap, size_t *out_len,
                       int *code) {
    int in = -1, of = -1;
    pid_t pid = kimi_guest_spawn(exe, sysroot, argv, envp, &in, &of);
    if (pid < 0) return -1;
    if (in >= 0) close(in);
    size_t total = 0;
    ssize_t r;
    if (cap > 0) {
        while (total < cap - 1 && (r = read(of, out + total, cap - 1 - total)) > 0)
            total += (size_t)r;
    }
    char scratch[4096];
    while ((r = read(of, scratch, sizeof scratch)) > 0) {} // drain so guest never blocks
    close(of);
    int st = 0;
    kimi_guest_wait(pid, &st);
    if (cap > 0) out[total] = 0;
    if (out_len) *out_len = total;
    int c = WIFEXITED(st) ? WEXITSTATUS(st) : (128 + WTERMSIG(st));
    if (code) *code = c;
    return c;
}

// ===========================================================================
// JNI
// ===========================================================================
#ifndef KIMI_ELF_NO_JNI
typedef struct { int fd; } reader_arg;

static void *stdout_reader(void *arg) {
    reader_arg *ra = (reader_arg *)arg;
    char buf[4096];
    for (;;) {
        ssize_t n = read(ra->fd, buf, sizeof buf - 1);
        if (n <= 0) break;
        buf[n] = 0;
        __android_log_write(ANDROID_LOG_INFO, "KimiOS-guest", buf);
    }
    close(ra->fd);
    free(ra);
    return NULL;
}

JNIEXPORT jint JNICALL
Java_com_kimios_libos_KimiBridge_nativeRunElf(JNIEnv *env, jclass cls, jstring jexe,
                                              jstring jsysroot, jobjectArray jargv,
                                              jobjectArray jenvp) {
    (void)cls;
    const char *exe = (*env)->GetStringUTFChars(env, jexe, NULL);
    const char *sysroot = (*env)->GetStringUTFChars(env, jsysroot, NULL);
    int argc = jargv ? (*env)->GetArrayLength(env, jargv) : 0;
    int envc = jenvp ? (*env)->GetArrayLength(env, jenvp) : 0;
    char **argv = calloc(argc + 1, sizeof(char *));
    char **envp = calloc(envc + 1, sizeof(char *));
    for (int i = 0; i < argc; i++) {
        jstring s = (*env)->GetObjectArrayElement(env, jargv, i);
        argv[i] = (char *)(*env)->GetStringUTFChars(env, s, NULL);
    }
    for (int i = 0; i < envc; i++) {
        jstring s = (*env)->GetObjectArrayElement(env, jenvp, i);
        envp[i] = (char *)(*env)->GetStringUTFChars(env, s, NULL);
    }
    int in_fd = -1, out_fd = -1;
    pid_t pid = kimi_guest_spawn(exe, sysroot, argv, envp, &in_fd, &out_fd);
    LOGI("guest spawn pid=%d exe=%s", (int)pid, exe);
    int code = -1;
    if (pid > 0) {
        if (in_fd >= 0) close(in_fd); // no stdin for v1
        reader_arg *ra = malloc(sizeof(reader_arg));
        ra->fd = out_fd;
        pthread_t th;
        pthread_create(&th, NULL, stdout_reader, ra);
        int st = 0;
        kimi_guest_wait(pid, &st);
        pthread_join(th, NULL);
        code = WIFEXITED(st) ? WEXITSTATUS(st) : (128 + WTERMSIG(st));
        LOGI("guest pid=%d exited code=%d (raw status=%#x)", (int)pid, code, st);
    }
    (*env)->ReleaseStringUTFChars(env, jexe, exe);
    (*env)->ReleaseStringUTFChars(env, jsysroot, sysroot);
    free(argv);
    free(envp);
    return code;
}

#endif // KIMI_ELF_NO_JNI