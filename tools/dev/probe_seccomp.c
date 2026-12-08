/* Probe which Linux syscalls Android's seccomp filter kills, on x86_64.
 * Freestanding: no libc. Prints the test name, runs the syscall, prints the
 * raw return value; the last name printed before SIGSYS names the culprit.
 *
 * build (WSL x86_64): gcc -O2 -static -nostdlib -ffreestanding -Wl,-e,_start
 */
typedef unsigned long u64;
typedef long i64;

static long sc(long n, long a, long b, long c, long d, long e, long f)
{
    long r;
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    __asm__ volatile("syscall"
                     : "=a"(r)
                     : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return r;
}

/* Guest stdout reaches logcat through a PTY, which chunk-truncates long or
 * rapid output; mirror every line into a file (fd stays valid after a trap)
 * so the real last line is always readable from the host. */
static long g_fd = -1;

static void out(const char *s)
{
    long n = 0;
    while (s[n]) n++;
    sc(1, 1, (long)s, n, 0, 0, 0);
    if (g_fd >= 0) sc(1, g_fd, (long)s, n, 0, 0, 0);
}

static void outnum(i64 v)
{
    char b[24];
    int i = 23;
    b[i--] = 0;
    int neg = v < 0;
    u64 u = neg ? (u64)(-v) : (u64)v;
    if (!u) b[i--] = '0';
    while (u) {
        b[i--] = (char)('0' + (int)(u % 10));
        u /= 10;
    }
    if (neg) b[i--] = '-';
    out(&b[i + 1]);
}

static void t(const char *name, long n, long a, long b, long c, long d, long e, long f)
{
    out(name);
    out(" = ");
    outnum(sc(n, a, b, c, d, e, f));
    out("\n");
}

static int winsz[4];

void _start(void)
{
    /* O_WRONLY|O_CREAT|O_TRUNC = 0x241; relative to the sysroot cwd. */
    g_fd = sc(2, (long)"probe_out.txt", 0x241, 0644, 0, 0, 0);
    out("probe-start\n");
    /* File metadata: which of these does the sandbox answer with ENOSYS?
     * `etc` exists in the sysroot cwd (hostname is a plain file there). */
    t("stat", 4, (long)"etc/hostname", (long)winsz, 0, 0, 0, 0);
    t("fstat", 5, 1, (long)winsz, 0, 0, 0, 0);
    t("lstat", 6, (long)"etc/hostname", (long)winsz, 0, 0, 0, 0);
    t("stat-newfstatat", 262, -100, (long)"etc/hostname", (long)winsz, 0, 0, 0);
    t("statx", 332, -100, (long)"etc/hostname", 0, (long)winsz, 0, 0);
    t("access", 21, (long)"etc/hostname", 4, 0, 0, 0, 0);
    t("faccessat", 269, -100, (long)"etc/hostname", 4, 0, 0, 0);
    t("readlink", 89, (long)"bin/sh", (long)winsz, 64, 0, 0, 0);
    t("getcwd", 79, (long)winsz, 64, 0, 0, 0, 0);
    t("statfs", 137, (long)"etc", (long)winsz, 0, 0, 0, 0);
    t("openat-dir", 257, -100, (long)"etc", 0x10000, 0, 0, 0);
    t("getdents64", 217, 3, (long)winsz, 128, 0, 0, 0);
    t("uname", 63, (long)winsz, 0, 0, 0, 0, 0);
    t("brk0", 12, 0, 0, 0, 0, 0, 0);
    t("mmap", 9, 0, 4096, 3, 0x22, -1, 0);
    t("getrandom", 318, (long)winsz, 8, 0, 0, 0, 0);
    t("ioctl-tiocgwinsz", 16, 1, 0x5413, (long)winsz, 0, 0, 0);
    t("prctl-name", 157, 15, (long)"probe", 0, 0, 0, 0);
    t("sched_getaffinity", 204, 0, 8, (long)winsz, 0, 0, 0);
    t("statx", 332, -100, (long)"/etc/hostname", 0, 0x7ff, (long)winsz, 0);
    t("faccessat2", 439, -100, (long)"/etc/hostname", 0, 0, 0, 0);
    t("openat2", 437, -100, (long)"/etc/hostname", (long)winsz, 0, 0, 0);
    t("rseq", 334, (long)winsz, 32, 0, 0x1a4, 0, 0);
    t("set_robust_list", 273, (long)winsz, 24, 0, 0, 0, 0);
    t("prlimit64", 302, 0, 3, 0, (long)winsz, 0, 0);
    t("pidfd_open", 434, 0, 0, 0, 0, 0, 0);
    t("getcpu", 309, (long)winsz, (long)(winsz + 1), 0, 0, 0, 0);
    t("sysinfo", 99, (long)winsz, 0, 0, 0, 0, 0);
    t("clock_gettime", 228, 0, (long)winsz, 0, 0, 0, 0);
    t("sched_yield", 24, 0, 0, 0, 0, 0, 0);
    /* busybox's applet dispatch calls getuid/getgid then setgid/setuid with
     * those values (libbb's check_suid path); probe the whole family. */
    long uid = sc(102, 0, 0, 0, 0, 0, 0);
    long gid = sc(104, 0, 0, 0, 0, 0, 0);
    out("uid/gid = ");
    outnum(uid);
    out("/");
    outnum(gid);
    out("\n");
    t("setgid", 106, gid, 0, 0, 0, 0, 0);
    t("setuid", 105, uid, 0, 0, 0, 0, 0);
    t("setresgid", 119, gid, gid, gid, 0, 0, 0);
    t("setresuid", 117, uid, uid, uid, 0, 0, 0);
    t("setreuid", 113, uid, uid, 0, 0, 0, 0);
    t("setgroups", 116, 0, 0, 0, 0, 0, 0);
    t("personality", 135, 0xffffffff, 0, 0, 0, 0, 0);
    t("setpriority", 141, 0, 0, 0, 0, 0, 0);
    t("ioprio_set", 251, 1, 0, 0, 0, 0, 0);
    t("rt_sigprocmask0", 14, 0, 0, 0, 8, 0, 0);
    t("rt_sigprocmask1", 14, 1, (long)winsz, 0, 8, 0, 0);
    /* Child-process surface a real shell needs. execve on a non-executable file
     * distinguishes "allowed" (returns ENOEXEC -8) from "trapped" (-38). clone3
     * is probed with a NULL argument block so it cannot create anything (allowed
     * gives EFAULT -14). wait4 with WNOHANG is harmless. */
    t("execve-nonexec", 59, (long)"etc/hostname", 0, 0, 0, 0, 0);
    {
        int st = 0;
        t("wait4-nowait", 61, -1, (long)&st, 1, 0, 0, 0);
    }
    t("clone3-null", 435, 0, 0, 0, 0, 0, 0);
    t("gettid", 186, 0, 0, 0, 0, 0, 0);
    /* musl's startup blocks every signal (~[RTMIN RT_1 RT_2]) before busybox's
     * applet dispatch runs; seccomp traps fired under that mask are the
     * suspected difference between the probe and busybox. */
    {
        unsigned long full[2] = { ~0UL, ~0UL };
        full[0] &= ~((1UL << 34) | (1UL << 33) | (1UL << 32)); /* RTMIN..RT_2 */
        out("mark-pre-block\n");
        t("block-all", 14, 0, (long)full, 0, 8, 0, 0);
        out("mark-post-block\n");
        t("setgid-blocked", 106, gid, 0, 0, 0, 0, 0);
        out("survived blocked setgid\n");
    }
    out("probe-end\n");
    sc(60, 0, 0, 0, 0, 0, 0);
    for (;;) {
    }
}