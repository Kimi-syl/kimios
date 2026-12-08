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
#define K_SYS_READLINKAT 78
#define K_SYS_NEWFSTATAT 79
#define K_SYS_FACCESSAT 48
#define K_NR_OPENAT2 437
#define K_NR_RSEQ 293
#define K_NR_ROBUST_LIST 99
#define K_NR_FACCESSAT2 452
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
#define K_SYS_CHDIR 49
#define K_SYS_MMAP 222
#define K_SYS_MPROTECT 226
#define K_SYS_GETRANDOM 278
#define K_SYS_SETSID 157
#define K_SYS_IOCTL 29
#define K_SYS_PRCTL 167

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
#define K_SYS_CHDIR 80
#define K_SYS_MMAP 9
#define K_SYS_MPROTECT 10
#define K_SYS_GETRANDOM 318
#define K_SYS_SETSID 112
#define K_SYS_IOCTL 16
#define K_SYS_PRCTL 157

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
    }
    return k_join(out, cap, cur, NULL, NULL);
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

    long fd = k_sys(K_SYS_OPENAT, AT_FDCWD, (long)(uintptr_t)path, O_RDONLY, 0, 0, 0);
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
    long fd = k_sys(K_SYS_OPENAT, AT_FDCWD, (long)(uintptr_t)path, O_RDONLY, 0, 0, 0);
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

static inline void k_sig_set_retval(void *ucv) {
    k_sig_set_result(ucv, -38); // -ENOSYS
    k_sig_advance(ucv);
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

static inline void k_sig_set_retval(void *ucv) {
    k_sig_set_result(ucv, -38); // -ENOSYS
    k_sig_advance(ucv);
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
// Trap logging costs a write and lands in the guest's capture when liblog
// cannot reach logd (it falls back to stderr), so it is opt-in: create
// /disk/pet/seccomp_trace to turn it on.
static int g_seccomp_trace;

__attribute__((no_stack_protector))
static void sigsys_handler(int sig, siginfo_t *si, void *ucv) {
    if (si->si_code == SYS_SECCOMP) {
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
        {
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
            *p = 0;
            if (g_seccomp_trace)
                __android_log_write(ANDROID_LOG_INFO, "KimiOS-seccomp", buf);
        }
        {
            long nr = (long)*(int *)((char *)si + 24);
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
        *p = 0;
        if (g_seccomp_trace)
            __android_log_write(ANDROID_LOG_INFO, "KimiOS-seccomp", buf);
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
#define K_SECCOMP_RET_TRAP 0x00030000u
#define K_SECCOMP_RET_ALLOW 0x7fff0000u
#define K_PR_SET_NO_NEW_PRIVS 38
#define K_PR_SET_SECCOMP 22
#define K_SECCOMP_MODE_FILTER 2
#define K_SIGSET_KERNEL_SIZE 8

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

static void install_seccomp_compat(void) {
    // Layout (the jump offsets below are hand-computed, keep them in sync):
    //   0 LD nr                       A = seccomp_data.nr
    //   1 JEQ rt_sigprocmask jf=+1    -> 3 when it is not rt_sigprocmask
    //   2 RET TRAP                    every mask change goes through
    //                                 sigsys_handler, which rewrites the
    //                                 ucontext mask so SIGSYS can never be
    //                                 blocked (a blocked trap is fatal)
    //   3 LD nr                       A = nr again for the set-id list
    //   4.. set-id pairs
    //   last RET ALLOW
    static struct k_sock_filter prog[5 + 2 * K_FAKE_COUNT];
    unsigned n = 0;

    prog[n].code = K_BPF_LD_W_ABS;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = 0; // offsetof(seccomp_data, nr)
    n++;
    prog[n].code = K_BPF_JMP_JEQ_K;
    prog[n].jt = 0;
    prog[n].jf = 1;
    prog[n].k = (uint32_t)K_SYS_RT_SIGPROCMASK_FILTER;
    n++;
    prog[n].code = K_BPF_RET_K;
    prog[n].jt = 0;
    prog[n].jf = 0;
    prog[n].k = K_SECCOMP_RET_TRAP;
    n++;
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
    fp.len = (uint16_t)n;
    fp.filter = prog;
    long r1 = k_sys(K_SYS_PRCTL, K_PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0, 0);
    long r2 = k_sys(K_SYS_PRCTL, K_PR_SET_SECCOMP, K_SECCOMP_MODE_FILTER,
                    (long)(uintptr_t)&fp, 0, 0, 0);
    if (r1 != 0 || r2 != 0)
        LOGE("seccomp compat filter install failed (nnp=%ld filt=%ld)", r1, r2);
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

__attribute__((no_stack_protector))
static long k_seccomp_emulate(long nr, void *ucv) {
    long own_uid = (long)g_uid;
    long own_gid = (long)g_gid;

    switch (nr) {
    case K_SYS_RT_SIGPROCMASK_FILTER: {
        // Never call rt_sigprocmask here: it is trapped too (see the filter),
        // so the only way out is to rewrite the mask the pending rt_sigreturn
        // is about to install. That also keeps SIGSYS out of the blocked set,
        // which glibc's setxid path would otherwise put back.
        ucontext_t *uc = (ucontext_t *)ucv;
        long how = k_sig_arg(ucv, 0);
        long setp = k_sig_arg(ucv, 1);
        long oldp = k_sig_arg(ucv, 2);
        long sz = k_sig_arg(ucv, 3);
        if (sz != K_SIGSET_KERNEL_SIZE) return -38;
        if (how != 0 && how != 1 && how != 2) return -38; // BLOCK/UNBLOCK/SET
        uint64_t cur;
        __builtin_memcpy(&cur, &uc->uc_sigmask, sizeof cur);
        if (oldp) __builtin_memcpy((void *)(uintptr_t)oldp, &cur, sizeof cur);
        uint64_t in = 0;
        if (setp) __builtin_memcpy(&in, (const void *)(uintptr_t)setp, sizeof in);
        uint64_t next = how == 0 ? (cur | in) : how == 1 ? (cur & ~in) : in;
        next &= ~(1ULL << (SIGSYS - 1));
        __builtin_memcpy(&uc->uc_sigmask, &next, sizeof next);
        return 0;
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
        return k_sys(K_SYS_NEWFSTATAT, AT_FDCWD, k_sig_arg(ucv, 0),
                     k_sig_arg(ucv, 1), 0, 0, 0);
    case 6: // lstat
        return k_sys(K_SYS_NEWFSTATAT, AT_FDCWD, k_sig_arg(ucv, 0),
                     k_sig_arg(ucv, 1), 0x100 /*AT_SYMLINK_NOFOLLOW*/, 0, 0);
    case 21: // access
        return k_sys(K_SYS_FACCESSAT, AT_FDCWD, k_sig_arg(ucv, 0),
                     k_sig_arg(ucv, 1), 0, 0, 0);
#endif
    case K_NR_FACCESSAT2: // faccessat2 -> faccessat (flags dropped)
        return k_sys(K_SYS_FACCESSAT, k_sig_arg(ucv, 0), k_sig_arg(ucv, 1),
                     k_sig_arg(ucv, 2), 0, 0, 0);
    case K_NR_OPENAT2: { // openat2 -> openat (the resolve field is advisory)
        long howp = k_sig_arg(ucv, 2);
        long sz = k_sig_arg(ucv, 3);
        if (!howp || (sz != 24 && sz != 32)) return -22; // -EINVAL
        const uint64_t *how = (const uint64_t *)(uintptr_t)howp;
        return k_sys(K_SYS_OPENAT, k_sig_arg(ucv, 0), k_sig_arg(ucv, 1),
                     (long)how[0], (long)how[1], 0, 0);
    }
    case K_NR_RSEQ:      // registration is optional bookkeeping
    case K_NR_ROBUST_LIST: // futex robustness is process-local, never armed
        return 0;
    default:
        return -38; // -ENOSYS
    }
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
    install_sigsys_shim();
    install_seccomp_compat();
    // cwd = sysroot so relative data paths (etc/resolv.conf, etc/ssl) resolve.
    k_sys(K_SYS_CHDIR, (long)(uintptr_t)sysroot, 0, 0, 0, 0, 0);
    g_seccomp_trace = k_is_file("/disk/pet/seccomp_trace") ? 1 : 0;
    kimi_image img;
    int rc = kimi_elf_load(exe, sysroot, argv, envp, &img);
    if (rc != KE_OK) {
        // kimi_elf_load already wrote the specific reason to stderr.
        LOGE("guest load failed (%d) for %s", rc, exe);
        k_sys(K_SYS_EXIT, 127, 0, 0, 0, 0, 0);
    }
    // Unblock all signals (bionic may have left SIGSYS masked) and enter.
    // SIG_SETMASK, not SIG_BLOCK: the compat filter traps SIG_BLOCK calls so it
    // can keep SIGSYS out of the blocked set, and the loader has no handler
    // budget to spare for trapping itself here.
    uint64_t empty = 0;
    k_sys(K_SYS_RT_SIGPROCMASK, 2 /*SIG_SETMASK*/, (long)&empty, 0, 8, 0, 0);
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