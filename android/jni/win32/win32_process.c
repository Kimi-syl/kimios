/* KimiOS Windows compatibility layer - guest process setup.
 *
 * Builds the pieces a Windows CRT expects before it can run:
 *   - a 1 MiB guest stack with a guard page at the bottom
 *   - a TEB at the GS base with NtTib, Self, ClientId, PEB pointer, TLS slots
 *   - a minimal PEB and LDR with a single module entry for the executable
 *   - RTL_USER_PROCESS_PARAMETERS with a real command line, image path and
 *     environment block
 *   - guest argv/envp tables in both ANSI and wide flavours
 *   - the executable's own TLS block when it has a TLS directory
 *
 * Entry is made with a `call` onto the guest stack so the crt sees the stack
 * layout it would see on Windows (%rsp == 8 mod 16 inside the entry point).
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <errno.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <ucontext.h>
#include <unistd.h>

#if defined(__x86_64__)
#include <asm/prctl.h>
#include <sys/prctl.h>
#endif

#if defined(__ANDROID__)
#include <android/log.h>
#endif

/* One line per termination-order event: sequence number, event, guest return
 * address and thread id.  Host builds print to stderr, device builds to logcat
 * (tag KimiOSW32Exit).  Compiled out when KIMI_W32_EXIT_TRACE is 0. */
static unsigned long g_exit_seq;

void kimi_exit_log(const char *event, unsigned long arg)
{
    unsigned long seq = ++g_exit_seq;
    unsigned long ra = (unsigned long)(uintptr_t)__builtin_return_address(0);
    unsigned long tid = (unsigned long)kimi_tls_tid;

#if defined(__ANDROID__)
    __android_log_print(ANDROID_LOG_INFO, "KimiOSW32Exit", "%lu %s ra=%lx tid=%lu arg=%lu",
                        seq, event, ra, tid, arg);
#else
    fprintf(stderr, "[exit] %lu %s ra=%lx tid=%lu arg=%lu\n", seq, event, ra, tid, arg);
#endif
}

#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif

/* TEB (x64) field offsets. */
#define TEB_STACK_BASE 0x08
#define TEB_STACK_LIMIT 0x10
#define TEB_SELF 0x30
#define TEB_CLIENT_ID 0x40
#define TEB_TLS_POINTER 0x58
#define TEB_PEB 0x60
#define TEB_LAST_ERROR 0x68
#define TEB_TLS_SLOTS 0x1480
#define TEB_SIZE 0x2000

/* PEB (x64) field offsets. */
#define PEB_IMAGE_BASE 0x10
#define PEB_LDR 0x18
#define PEB_PARAMS 0x20
#define PEB_PROCESS_HEAP 0x30
#define PEB_FAST_PEB_LOCK 0x38
#define PEB_NUM_PROCESSORS 0xB8
#define PEB_NUM_HEAPS 0xE8
#define PEB_PROCESS_HEAPS 0xF0
#define PEB_OS_MAJOR 0x118
#define PEB_OS_MINOR 0x11C
#define PEB_OS_BUILD 0x120
#define PEB_OS_PLATFORM 0x124
#define PEB_IMAGE_SUBSYSTEM 0x128
#define PEB_IMAGE_SUBSYSTEM_MAJOR 0x12C
#define PEB_IMAGE_SUBSYSTEM_MINOR 0x130

/* RTL_USER_PROCESS_PARAMETERS (x64) field offsets. */
#define PP_FLAGS 0x08
#define PP_CONSOLE_HANDLE 0x10
#define PP_CONSOLE_FLAGS 0x18
#define PP_STDIN 0x20
#define PP_STDOUT 0x28
#define PP_STDERR 0x30
#define PP_CURDIR 0x38
#define PP_DLLPATH 0x50
#define PP_IMAGEPATH 0x60
#define PP_CMDLINE 0x70
#define PP_ENVIRONMENT 0x80

/* LDR_DATA_TABLE_ENTRY (x64) field offsets. */
#define LDR_IN_LOAD 0x10
#define LDR_IN_MEMORY 0x20
#define LDR_IN_INIT 0x30
#define MOD_IN_LOAD 0x00
#define MOD_IN_MEMORY 0x10
#define MOD_IN_INIT 0x20
#define MOD_DLL_BASE 0x30
#define MOD_ENTRY_POINT 0x38
#define MOD_SIZE_IMAGE 0x40
#define MOD_FULL_NAME 0x48
#define MOD_BASE_NAME 0x58

#define ARENA_SIZE (256u * 1024u)
#define PARAMS_SIZE 0x4000u

static void wr16(uint8_t *p, size_t off, uint16_t v)
{
    memcpy(p + off, &v, 2);
}

static void wr32(uint8_t *p, size_t off, uint32_t v)
{
    memcpy(p + off, &v, 4);
}

static void wr64(uint8_t *p, size_t off, uint64_t v)
{
    memcpy(p + off, &v, 8);
}

static void wr_unicode_string(uint8_t *p, size_t off, uint16_t *buf, size_t units)
{
    wr16(p, off, (uint16_t)(units * 2));
    wr16(p, off + 2, (uint16_t)(units * 2 + 2));
    wr32(p, off + 4, 0);
    wr64(p, off + 8, (uint64_t)(uintptr_t)buf);
}

/* -------------------------------------------------------------- guest heap */

void *kimi_guest_alloc(kimi_w32_ctx *c, size_t size, size_t align)
{
    size_t off;

    if (!c->arena)
        return NULL;
    if (align < 8)
        align = 8;
    if (align & (align - 1))
        align = 16;
    off = (c->arena_used + align - 1) & ~(align - 1);
    if (off + size + 16 > c->arena_len) {
        kimi_dbg("guest arena exhausted (%zu used of %zu)\n", c->arena_used,
                 c->arena_len);
        return NULL;
    }
    memset((uint8_t *)c->arena + off, 0, size);
    c->arena_used = off + size;
    return (uint8_t *)c->arena + off;
}

static char *guest_strdup(kimi_w32_ctx *c, const char *s)
{
    size_t n = s ? strlen(s) : 0;
    char *p = (char *)kimi_guest_alloc(c, n + 1, 1);

    if (!p)
        return NULL;
    if (n)
        memcpy(p, s, n);
    p[n] = '\0';
    return p;
}

int kimi_guest_args(kimi_w32_ctx *c, int *argc, char ***argv, char ***envp)
{
    int i, envc = 0;
    char **table;

    if (c->g_argv) {
        if (argc)
            *argc = c->g_argc;
        if (argv)
            *argv = c->g_argv;
        if (envp)
            *envp = c->g_envp;
        return 0;
    }
    table = kimi_env_table(&envc);
    c->g_argc = c->argc;
    c->g_envc = envc;
    c->g_argv = (char **)kimi_guest_alloc(c, sizeof(char *) * (size_t)(c->argc + 1), 8);
    c->g_envp = (char **)kimi_guest_alloc(c, sizeof(char *) * (size_t)(envc + 1), 8);
    if (!c->g_argv || !c->g_envp)
        return -1;
    for (i = 0; i < c->argc; i++) {
        const char *s = (i == 0 && c->exe_path[0]) ? c->exe_path : c->argv[i];

        c->g_argv[i] = guest_strdup(c, s);
        if (!c->g_argv[i])
            return -1;
    }
    c->g_argv[c->argc] = NULL;
    for (i = 0; i < envc; i++) {
        c->g_envp[i] = guest_strdup(c, table[i]);
        if (!c->g_envp[i])
            return -1;
    }
    c->g_envp[envc] = NULL;
    if (argc)
        *argc = c->g_argc;
    if (argv)
        *argv = c->g_argv;
    if (envp)
        *envp = c->g_envp;
    return 0;
}

int kimi_guest_wargs(kimi_w32_ctx *c, int *argc, uint16_t ***argv, uint16_t ***envp)
{
    int i, envc = 0;
    char **table;

    if (c->gw_argv) {
        if (argc)
            *argc = c->gw_argc;
        if (argv)
            *argv = c->gw_argv;
        if (envp)
            *envp = c->gw_envp;
        return 0;
    }
    table = kimi_env_table(&envc);
    c->gw_argc = c->argc;
    c->gw_argv = (uint16_t **)kimi_guest_alloc(c,
                                               sizeof(uint16_t *) * (size_t)(c->argc + 1), 8);
    c->gw_envp = (uint16_t **)kimi_guest_alloc(c, sizeof(uint16_t *) * (size_t)(envc + 1), 8);
    if (!c->gw_argv || !c->gw_envp)
        return -1;
    for (i = 0; i < c->argc; i++) {
        const char *s = (i == 0 && c->exe_path[0]) ? c->exe_path : c->argv[i];
        size_t units = kimi_utf8_to_utf16(s, NULL, 0);

        c->gw_argv[i] = (uint16_t *)kimi_guest_alloc(c, (units + 1) * 2, 2);
        if (!c->gw_argv[i])
            return -1;
        kimi_utf8_to_utf16(s, c->gw_argv[i], units + 1);
    }
    c->gw_argv[c->argc] = NULL;
    for (i = 0; i < envc; i++) {
        const char *s = table[i];
        size_t units = kimi_utf8_to_utf16(s, NULL, 0);

        c->gw_envp[i] = (uint16_t *)kimi_guest_alloc(c, (units + 1) * 2, 2);
        if (!c->gw_envp[i])
            return -1;
        kimi_utf8_to_utf16(s, c->gw_envp[i], units + 1);
    }
    c->gw_envp[envc] = NULL;
    if (argc)
        *argc = c->gw_argc;
    if (argv)
        *argv = c->gw_argv;
    if (envp)
        *envp = c->gw_envp;
    return 0;
}

char *kimi_guest_cmdline(kimi_w32_ctx *c)
{
    if (!c->cmdline_a)
        c->cmdline_a = guest_strdup(c, c->cmdline ? c->cmdline : "");
    return c->cmdline_a;
}

uint16_t *kimi_guest_cmdline_w(kimi_w32_ctx *c)
{
    size_t units;

    if (c->cmdline_w)
        return c->cmdline_w;
    units = kimi_utf8_to_utf16(c->cmdline ? c->cmdline : "", NULL, 0);
    c->cmdline_w = (uint16_t *)kimi_guest_alloc(c, (units + 1) * 2, 2);
    if (c->cmdline_w)
        kimi_utf8_to_utf16(c->cmdline ? c->cmdline : "", c->cmdline_w, units + 1);
    return c->cmdline_w;
}

/* ------------------------------------------------------- CommandLineToArgvW
 *
 * shell32's CommandLineToArgvW rebuilds a wide argv from a command line
 * string.  It used to be a silent NULL stub here, which is not a legal
 * result for a non-empty command line: vim calls it while initialising its
 * console state and keeps the returned array, so the NULL propagated into
 * vim64.dll's option struct and crashed later at RVA 0x1d6054
 * (`mov (%rdx),%rdx` with rdx = NULL).  This is the real parser, not a
 * NULL guard: Windows guarantees a non-NULL array for non-empty input, and
 * programs are entitled to that.  The layout matches Windows - one block
 * holding the pointer array followed by the NUL terminated strings - so a
 * guest LocalFree() releases it. */

static void cltaw_put(uint16_t *out, size_t *at, uint16_t ch)
{
    if (out)
        out[*at] = ch;
    (*at)++;
}

#define CLTAW_SPACE(ch) ((ch) == 0x20 || (ch) == 0x09)

/* Parse one argument starting at *pp.  Returns 1 when an argument was
 * consumed (possibly empty), 0 at end of line.  `out` may be NULL for the
 * counting pass.  First-argument rules follow the documented Windows
 * behaviour: no backslash escaping, quotes may open and close. */
static int cltaw_arg(const uint16_t **pp, int first, uint16_t *out, size_t *at)
{
    const uint16_t *p = *pp;
    int in_quotes = 0;

    while (CLTAW_SPACE(*p))
        p++;
    if (!*p) {
        *pp = p;
        return 0;
    }

    if (first) {
        if (*p == '"') {
            in_quotes = 1;
            p++;
        }
        while (*p) {
            uint16_t ch = *p;

            if (ch == '"') {
                in_quotes = !in_quotes;
                p++;
                continue;
            }
            if (!in_quotes && CLTAW_SPACE(ch))
                break;
            cltaw_put(out, at, ch);
            p++;
        }
    } else {
        while (*p) {
            uint16_t ch = *p;

            if (!in_quotes && CLTAW_SPACE(ch))
                break;
            if (ch == '"') {
                if (in_quotes && p[1] == '"') {
                    cltaw_put(out, at, '"');
                    p += 2;
                    continue;
                }
                in_quotes = !in_quotes;
                p++;
                continue;
            }
            if (ch == '\\') {
                size_t n = 0, i;

                while (p[n] == '\\')
                    n++;
                if (p[n] == '"') {
                    for (i = 0; i < n / 2; i++)
                        cltaw_put(out, at, '\\');
                    if (n & 1) {
                        cltaw_put(out, at, '"');
                        p += n + 1;
                    } else {
                        in_quotes = !in_quotes;
                        p += n + 1;
                    }
                    continue;
                }
                for (i = 0; i < n; i++)
                    cltaw_put(out, at, '\\');
                p += n;
                continue;
            }
            cltaw_put(out, at, ch);
            p++;
        }
    }
    while (CLTAW_SPACE(*p))
        p++;
    *pp = p;
    return 1;
}

KIMI_WINAPI void *shim_shell32_CommandLineToArgvW(const uint16_t *cmd, w32_long *argc)
{
    const uint16_t *p;
    uint16_t *block, **vec;
    size_t nargs = 0, chars = 0, i;

    if (argc)
        *argc = 0;
    if (!cmd || !*cmd)
        return NULL;

    p = cmd;
    while (cltaw_arg(&p, nargs == 0, NULL, &chars))
        nargs++;

    block = (uint16_t *)kimi_heap_alloc((nargs + 1) * sizeof(uint16_t *) +
                                            (chars + nargs + 1) * sizeof(uint16_t),
                                        8);
    if (!block)
        return NULL;
    vec = (uint16_t **)block;

    {
        uint16_t *str = (uint16_t *)((char *)block +
                                     (nargs + 1) * sizeof(uint16_t *));
        size_t at = 0;

        p = cmd;
        for (i = 0; i < nargs; i++) {
            vec[i] = str + at;
            (void)cltaw_arg(&p, i == 0, str, &at);
            str[at++] = 0;
        }
        vec[nargs] = NULL;
    }

    if (argc)
        *argc = (w32_long)nargs;
    return vec;
}

/* --------------------------------------------------------- construction */

static uint64_t selftid(void)
{
#ifdef SYS_gettid
    return (uint64_t)syscall(SYS_gettid);
#else
    return (uint64_t)getpid();
#endif
}

int kimi_process_setup(kimi_w32_ctx *c, int argc, char **argv)
{
    size_t ps = (size_t)sysconf(_SC_PAGESIZE);
    size_t stack_len = 1024 * 1024 + ps;
    uint8_t *stack, *teb, *peb, *ldr, *pp;
    size_t pp_used = 0;
    uint16_t *wcmd, *wimage, *wcwd, *wenv, *wname, *wfull;
    char cwd[1024], win_path[1200], exe_win[1200], exe_dir[1200];
    const char *exe;
    int envc = 0, i;
    char **envs;
    size_t units;
    uint64_t entry;

    if (argc < 1 || !argv || !argv[0])
        return kimi_err(c, KIMI_W32_ERR_ARG, "no executable image given\n");
    exe = argv[0];
    c->argc = argc;
    c->argv = argv;

    /* The guest sees the image path in Windows form: as its argv[0] and as the
     * first token of the command line.  Windows hands a process an absolute
     * image path, so resolve a relative one against the current directory. */
    exe_win[0] = '\0';
    if (!getcwd(cwd, sizeof(cwd)))
        strcpy(cwd, ".");
    {
        char abs_exe[1600];

        if (realpath(exe, abs_exe)) {
            kimi_win_path(abs_exe, exe_win, sizeof(exe_win));
        } else if (exe[0] == '/') {
            kimi_win_path(exe, exe_win, sizeof(exe_win));
        } else {
            char joined[1600];

            snprintf(joined, sizeof(joined), "%s/%s", cwd, exe);
            kimi_win_path(joined, exe_win, sizeof(exe_win));
        }
    }
    strncpy(c->exe_path, exe_win, sizeof(c->exe_path) - 1);
    c->exe_path[sizeof(c->exe_path) - 1] = '\0';

    if (!c->cmdline) {
        char **win_argv = (char **)malloc(sizeof(char *) * (size_t)argc);

        if (!win_argv)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot build the guest command line\n");
        win_argv[0] = c->exe_path;
        for (i = 1; i < argc; i++)
            win_argv[i] = argv[i];
        c->cmdline = kimi_build_cmdline(argc, win_argv);
        free(win_argv);
        if (!c->cmdline)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot build the guest command line\n");
    }

    /* Guest data arena. */
    c->arena = mmap(NULL, ARENA_SIZE, PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (c->arena == MAP_FAILED) {
        c->arena = NULL;
        return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot map guest data arena: %s\n",
                        strerror(errno));
    }
    c->arena_len = ARENA_SIZE;
    kimi_region_add((uint64_t)(uintptr_t)c->arena, ARENA_SIZE);

    /* GetCommandLineA() must always have a valid string to hand out. */
    if (!kimi_guest_cmdline(c))
        return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the command line\n");

    /* Guest stack: 1 MiB + one guard page. */
    stack = (uint8_t *)mmap(NULL, stack_len, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (stack == MAP_FAILED) {
        c->arena = NULL;
        return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot map guest stack: %s\n",
                        strerror(errno));
    }
    if (mprotect(stack, ps, PROT_NONE) != 0)
        kimi_dbg("cannot protect the stack guard page: %s\n", strerror(errno));
    c->stack_map = stack;
    c->stack_map_len = stack_len;
    c->stack_limit = (uint64_t)(uintptr_t)stack + ps;
    c->stack_top = (uint64_t)(uintptr_t)stack + stack_len;
    kimi_region_add(c->stack_limit, stack_len - ps);

    /* TEB, PEB, LDR and process parameters share one mapping. */
    {
        size_t blk_len = TEB_SIZE + 0x1000 + 0x1000 + PARAMS_SIZE;
        uint8_t *blk = (uint8_t *)mmap(NULL, blk_len, PROT_READ | PROT_WRITE,
                                       MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);

        if (blk == MAP_FAILED)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot map TEB/PEB: %s\n",
                            strerror(errno));
        kimi_region_add((uint64_t)(uintptr_t)blk, blk_len);
        c->teb = blk;
        c->peb = blk + TEB_SIZE;
        c->ldr = blk + TEB_SIZE + 0x1000;
        c->params = blk + TEB_SIZE + 0x2000;
        c->params_len = PARAMS_SIZE;
        teb = c->teb;
        peb = c->peb;
        ldr = c->ldr;
        pp = c->params;
        pp_used = 0;
        memset(pp, 0, PARAMS_SIZE);
    }

    /* The TLS pointer area lives in the TEB itself. */
    (void)pp_used;

    /* Console handles use the real Windows pseudohandle values. */
    c->std_in = (w32_handle)(intptr_t)-10;
    c->std_out = (w32_handle)(intptr_t)-11;
    c->std_err = (w32_handle)(intptr_t)-12;
    c->hinstance = (w32_handle)(uintptr_t)c->img.base;
    c->pid = (uint32_t)getpid();
    c->tid = (uint32_t)selftid();

    /* TEB. */
    memset(teb, 0, TEB_SIZE);
    wr64(teb, 0x00, 0xFFFFFFFFFFFFFFFFull); /* NtTib.ExceptionList */
    wr64(teb, TEB_STACK_BASE, c->stack_top);
    wr64(teb, TEB_STACK_LIMIT, c->stack_limit);
    wr64(teb, TEB_SELF, (uint64_t)(uintptr_t)teb);
    wr32(teb, TEB_CLIENT_ID, c->pid);
    wr32(teb, TEB_CLIENT_ID + 4, c->tid);
    wr64(teb, TEB_PEB, (uint64_t)(uintptr_t)peb);
    wr32(teb, TEB_LAST_ERROR, 0);

    /* PEB. */
    memset(peb, 0, 0x1000);
    wr64(peb, PEB_IMAGE_BASE, (uint64_t)(uintptr_t)c->img.base);
    wr64(peb, PEB_LDR, (uint64_t)(uintptr_t)ldr);
    wr64(peb, PEB_PARAMS, (uint64_t)(uintptr_t)pp);
    wr64(peb, PEB_PROCESS_HEAP, c->process_heap);
    wr32(peb, PEB_NUM_PROCESSORS, 1);
    wr32(peb, PEB_OS_MAJOR, 10);
    wr32(peb, PEB_OS_MINOR, 0);
    wr32(peb, PEB_OS_BUILD, 19045);
    wr32(peb, PEB_OS_PLATFORM, 2);
    wr32(peb, PEB_IMAGE_SUBSYSTEM, 3); /* IMAGE_SUBSYSTEM_WINDOWS_CUI */
    wr32(peb, PEB_IMAGE_SUBSYSTEM_MAJOR, 10);
    wr32(peb, PEB_IMAGE_SUBSYSTEM_MINOR, 0);

    /* Process parameters strings. */
    strncpy(exe_dir, exe_win, sizeof(exe_dir) - 1);
    exe_dir[sizeof(exe_dir) - 1] = '\0';
    {
        char *slash = strrchr(exe_dir, '\\');

        if (slash)
            *slash = '\0';
    }
    if (!getcwd(cwd, sizeof(cwd)))
        strcpy(cwd, ".");
    kimi_win_path(cwd, win_path, sizeof(win_path));
    (void)exe_dir;

    {
        size_t cu = kimi_utf8_to_utf16(c->cmdline, NULL, 0);
        uint16_t *p = (uint16_t *)kimi_guest_alloc(c, (cu + 1) * 2, 2);

        wcmd = p;
        if (!wcmd)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the command line\n");
        kimi_utf8_to_utf16(c->cmdline, wcmd, cu + 1);

        cu = kimi_utf8_to_utf16(exe_win, NULL, 0);
        wimage = (uint16_t *)kimi_guest_alloc(c, (cu + 1) * 2, 2);
        if (!wimage)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the image path\n");
        kimi_utf8_to_utf16(exe_win, wimage, cu + 1);

        cu = kimi_utf8_to_utf16(win_path, NULL, 0);
        wcwd = (uint16_t *)kimi_guest_alloc(c, (cu + 1) * 2, 2);
        if (!wcwd)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the current directory\n");
        kimi_utf8_to_utf16(win_path, wcwd, cu + 1);

        /* Wide environment block, double NUL terminated. */
        envs = kimi_env_table(&envc);
        units = 1;
        for (i = 0; i < envc; i++)
            units += kimi_utf8_to_utf16(envs[i], NULL, 0) + 1;
        wenv = (uint16_t *)kimi_guest_alloc(c, units * 2, 2);
        if (!wenv)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the environment block\n");
        {
            size_t at = 0;

            for (i = 0; i < envc; i++) {
                size_t n = kimi_utf8_to_utf16(envs[i], wenv + at, units - at);

                at += n;
                wenv[at++] = 0;
            }
            wenv[at] = 0;
        }

        /* Module entry for the LDR, and its names. */
        cu = kimi_utf8_to_utf16(exe_win, NULL, 0);
        wfull = (uint16_t *)kimi_guest_alloc(c, (cu + 1) * 2, 2);
        if (!wfull)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the module name\n");
        kimi_utf8_to_utf16(exe_win, wfull, cu + 1);
        {
            const char *base = exe_win;
            const char *p;

            for (p = exe_win; *p; p++) {
                if (*p == '\\' || *p == '/')
                    base = p + 1;
            }
            cu = kimi_utf8_to_utf16(base, NULL, 0);
            wname = (uint16_t *)kimi_guest_alloc(c, (cu + 1) * 2, 2);
            if (!wname)
                return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the module name\n");
            kimi_utf8_to_utf16(base, wname, cu + 1);
        }
    }

    /* Process parameters structure. */
    wr32(pp, 0x00, (uint32_t)PARAMS_SIZE);
    wr32(pp, 0x04, 0);
    wr32(pp, PP_FLAGS, 0x4000 | 0x1); /* NORMALIZED | ... */
    wr64(pp, PP_CONSOLE_HANDLE, c->std_out);
    wr64(pp, PP_STDIN, c->std_in);
    wr64(pp, PP_STDOUT, c->std_out);
    wr64(pp, PP_STDERR, c->std_err);
    wr_unicode_string(pp, PP_CURDIR, wcwd, kimi_utf8_to_utf16(win_path, NULL, 0));
    wr_unicode_string(pp, PP_IMAGEPATH, wimage, kimi_utf8_to_utf16(exe_win, NULL, 0));
    wr_unicode_string(pp, PP_CMDLINE, wcmd, kimi_utf8_to_utf16(c->cmdline, NULL, 0));
    wr64(pp, PP_ENVIRONMENT, (uint64_t)(uintptr_t)wenv);

    /* LDR: one module entry (this executable) on three circular lists. */
    memset(ldr, 0, 0x1000);
    {
        uint8_t *mod = ldr + 0x100;
        uint64_t ldr_load = (uint64_t)(uintptr_t)(ldr + LDR_IN_LOAD);
        uint64_t ldr_mem = (uint64_t)(uintptr_t)(ldr + LDR_IN_MEMORY);
        uint64_t ldr_init = (uint64_t)(uintptr_t)(ldr + LDR_IN_INIT);
        uint64_t mod_load = (uint64_t)(uintptr_t)(mod + MOD_IN_LOAD);
        uint64_t mod_mem = (uint64_t)(uintptr_t)(mod + MOD_IN_MEMORY);
        uint64_t mod_init = (uint64_t)(uintptr_t)(mod + MOD_IN_INIT);

        wr64(ldr, LDR_IN_LOAD, mod_load);
        wr64(ldr, LDR_IN_LOAD + 8, mod_load);
        wr64(ldr, LDR_IN_MEMORY, mod_mem);
        wr64(ldr, LDR_IN_MEMORY + 8, mod_mem);
        wr64(ldr, LDR_IN_INIT, mod_init);
        wr64(ldr, LDR_IN_INIT + 8, mod_init);
        wr64(mod, MOD_IN_LOAD, ldr_load);
        wr64(mod, MOD_IN_LOAD + 8, ldr_load);
        wr64(mod, MOD_IN_MEMORY, ldr_mem);
        wr64(mod, MOD_IN_MEMORY + 8, ldr_mem);
        wr64(mod, MOD_IN_INIT, ldr_init);
        wr64(mod, MOD_IN_INIT + 8, ldr_init);
        wr64(mod, MOD_DLL_BASE, (uint64_t)(uintptr_t)c->img.base);
        wr64(mod, MOD_ENTRY_POINT, (uint64_t)(uintptr_t)(c->img.base + c->img.entry_rva));
        wr32(mod, MOD_SIZE_IMAGE, c->img.size_image);
        wr_unicode_string(mod, MOD_FULL_NAME, wfull, kimi_utf8_to_utf16(exe_win, NULL, 0));
        {
            const char *base = exe_win;
            const char *p;

            for (p = exe_win; *p; p++) {
                if (*p == '\\' || *p == '/')
                    base = p + 1;
            }
            wr_unicode_string(mod, MOD_BASE_NAME, wname, kimi_utf8_to_utf16(base, NULL, 0));
        }
        wr32(ldr, 0x00, 0x48); /* Length of the LDR data table */
        wr32(ldr, 0x04, 1);    /* Initialized */
    }

    /* PEB heap list and fast lock. */
    {
        uint64_t *heaps = (uint64_t *)kimi_guest_alloc(c, sizeof(uint64_t) * 2, 8);
        uint8_t *fast_lock = (uint8_t *)kimi_guest_alloc(c, 0x30, 8);

        if (heaps && fast_lock) {
            heaps[0] = c->process_heap;
            heaps[1] = 0;
            wr64(peb, PEB_PROCESS_HEAPS, (uint64_t)(uintptr_t)heaps);
            wr32(peb, PEB_NUM_HEAPS, 1);
            wr64(peb, PEB_FAST_PEB_LOCK, (uint64_t)(uintptr_t)fast_lock);
        }
    }

    /* TLS: the executable's block, addressed through the TEB TLS array. */
    if (c->img.has_tls) {
        uint64_t raw_len = c->img.tls_raw_end - c->img.tls_raw_start;
        size_t total = (size_t)raw_len + c->img.tls_zero_fill;
        uint16_t *tls = (uint16_t *)kimi_guest_alloc(c, total ? total : 8, 16);
        uint64_t *tls_array = (uint64_t *)kimi_guest_alloc(c, sizeof(uint64_t) * 64, 8);
        uint32_t *tls_index = (uint32_t *)kimi_guest_alloc(c, 4, 4);

        if (!tls || !tls_array || !tls_index)
            return kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the TLS block\n");
        (void)tls;
        if (raw_len)
            memcpy(tls, c->img.base + c->img.tls_raw_start, (size_t)raw_len);
        c->tls_block = tls;
        c->tls_block_len = total;
        tls_array[0] = (uint64_t)(uintptr_t)tls;
        c->tls_index = 0;
        *tls_index = 0;
        if (c->img.tls_index_addr)
            *(uint32_t *)(c->img.base + c->img.tls_index_addr) = 0;
        wr64(teb, TEB_TLS_POINTER, (uint64_t)(uintptr_t)tls_array);
        kimi_dbg("TLS block %zu bytes at %p, index 0\n", total, (void *)tls);
    }

    /* Turn the executable's DllMain-equivalents on first: the process heap and
     * the console handles must exist before the PEB refers to them. */
    kimi_kernel32_attach(c);
    kimi_msvcrt_attach(c);

    /* The PEB pointer must be visible to shims that ask. */
    entry = (uint64_t)(uintptr_t)(c->img.base + c->img.entry_rva);
    kimi_dbg("entry %p, stack %llx..%llx, teb %p, peb %p, args %d\n", (void *)entry,
             (unsigned long long)c->stack_limit, (unsigned long long)c->stack_top,
             c->teb, c->peb, argc);
    return 0;
}

void kimi_process_teardown(kimi_w32_ctx *c)
{
    KIMI_EXIT_LOG("teardown");
    KIMI_EXIT_LOG("sync-term");
    kimi_sync_term(c);
    KIMI_EXIT_LOG("crt-term-enter");
    kimi_crt_term(c);
    if (c->stack_map) {
        kimi_region_del(c->stack_limit);
        munmap(c->stack_map, c->stack_map_len);
        c->stack_map = NULL;
    }
    if (c->teb) {
        kimi_region_del((uint64_t)(uintptr_t)c->teb);
        munmap(c->teb, TEB_SIZE + 0x1000 + 0x1000 + PARAMS_SIZE);
        c->teb = NULL;
        c->peb = NULL;
        c->ldr = NULL;
        c->params = NULL;
    }
    if (c->arena) {
        kimi_region_del((uint64_t)(uintptr_t)c->arena);
        munmap(c->arena, c->arena_len);
        c->arena = NULL;
    }
    c->g_argv = NULL;
    c->g_envp = NULL;
    c->gw_argv = NULL;
    c->gw_envp = NULL;
    c->cmdline_a = NULL;
    c->cmdline_w = NULL;
    kimi_pe_unload(&c->img);
}

/* -------------------------------------------------------------- entry */

static int g_sig_installed;
static struct sigaction g_old_segv, g_old_bus, g_old_ill, g_old_fpe, g_old_abrt;

/* The context that owns the sigsetjmp in kimi_process_enter.  Shims reach the
 * layer through kimi_ctx(), which is a *copy* of that context living in
 * win32_util.c, so its sigjmp_buf is stale; longjmping through it lands in
 * whatever code happened to reuse the copy's registers (seen with jq: the
 * handler returned "into" kimi_process_enter with a NULL context).  Every
 * unwind path therefore targets the live context. */
static kimi_w32_ctx *g_live_ctx;

static kimi_w32_ctx *kimi_live_ctx(void)
{
    return g_live_ctx ? g_live_ctx : kimi_ctx();
}
static void *g_altstack;
static size_t g_altstack_len;

static void crash_handler(int sig, siginfo_t *si, void *uc)
{
    kimi_w32_ctx *c = kimi_live_ctx();

    if (!g_live_ctx || !c->in_guest) {
        /* A fault outside guest execution is a host bug: let it kill us rather
         * than hiding it, so the host harness reports a real stack trace. */
        signal(sig, SIG_DFL);
        raise(sig);
        return;
    }
    c->fatal_pc = 0;
#if defined(__x86_64__) && defined(REG_RIP)
    if (uc) {
        ucontext_t *u = (ucontext_t *)uc;

        c->fatal_pc = (uint64_t)u->uc_mcontext.gregs[REG_RIP];
    }
#endif
    /* MSVC `__fastfail`: `mov ecx,code; int 0x29`.  On Windows the intent is a
     * deliberate process termination (STATUS_STACK_BUFFER_OVERRUN 0xC0000409),
     * not a recoverable crash, so honor it as a defined guest exit instead of
     * unwinding as a fatal fault.  The check is instruction-based and fails
     * closed: anything else still takes the crash path below. */
    if (c->fatal_pc && (sig == SIGSEGV || sig == SIGILL)) {
        const uint8_t *ip = (const uint8_t *)(uintptr_t)c->fatal_pc;

        if (ip[0] == 0xcd && ip[1] == 0x29) {
            uint32_t code = 0;

#if defined(__x86_64__) && defined(REG_RCX)
            if (uc)
                code = (uint32_t)((ucontext_t *)uc)->uc_mcontext.gregs[REG_RCX];
#endif
            kimi_dbg("guest fastfail code=%u at pc %#llx (process terminated)\n",
                     (unsigned)code, (unsigned long long)c->fatal_pc);
            c->in_guest = 0;
            c->jump_reason = 1;
            c->fatal_sig = 0;
            c->fatal_addr = 0;
            c->exit_code = 0xC0000409u;
            siglongjmp(c->jb, 1);
        }
    }
    c->in_guest = 0;
    c->jump_reason = 2;
    c->fatal_sig = sig;
    c->fatal_addr = (uint64_t)(uintptr_t)(si ? si->si_addr : NULL);
    siglongjmp(c->jb, 1);
}

static void install_handlers(void)
{
    struct sigaction sa;

    if (g_sig_installed)
        return;
    memset(&sa, 0, sizeof(sa));
    sa.sa_sigaction = crash_handler;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK | SA_NODEFER;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGSEGV, &sa, &g_old_segv);
    sigaction(SIGBUS, &sa, &g_old_bus);
    sigaction(SIGILL, &sa, &g_old_ill);
    sigaction(SIGFPE, &sa, &g_old_fpe);
    sigaction(SIGABRT, &sa, &g_old_abrt);
    g_sig_installed = 1;
}

static void altstack_push(void)
{
    stack_t ss, old;

    g_altstack_len = 128 * 1024;
    g_altstack = mmap(NULL, g_altstack_len, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (g_altstack == MAP_FAILED) {
        g_altstack = NULL;
        return;
    }
    memset(&ss, 0, sizeof(ss));
    ss.ss_sp = g_altstack;
    ss.ss_size = g_altstack_len;
    ss.ss_flags = 0;
    if (sigaltstack(&ss, &old) != 0) {
        munmap(g_altstack, g_altstack_len);
        g_altstack = NULL;
    }
}

static void altstack_pop(void)
{
    stack_t ss;

    if (!g_altstack)
        return;
    memset(&ss, 0, sizeof(ss));
    ss.ss_flags = SS_DISABLE;
    sigaltstack(&ss, NULL);
    munmap(g_altstack, g_altstack_len);
    g_altstack = NULL;
}

int kimi_gs_install(kimi_w32_ctx *c)
{
#if defined(__x86_64__)
    unsigned long gs = 0;

    if (!c->teb)
        return -1;
    if (syscall(SYS_arch_prctl, ARCH_GET_GS, &gs) == 0)
        c->gs_saved = gs;
    if (syscall(SYS_arch_prctl, ARCH_SET_GS, (unsigned long)(uintptr_t)c->teb) == 0) {
        c->gs_installed = 1;
        return 0;
    }
    return -1;
#else
    (void)c;
    return -1;
#endif
}

void kimi_gs_restore(kimi_w32_ctx *c)
{
#if defined(__x86_64__)
    if (c->gs_installed) {
        syscall(SYS_arch_prctl, ARCH_SET_GS, (unsigned long)c->gs_saved);
        c->gs_installed = 0;
    }
#else
    (void)c;
#endif
}

#if defined(__x86_64__)
/* Call Windows x64 code on the guest stack.  The Windows ABI requires the
 * callee to preserve rbx, rbp, rdi, rsi, r12-r15, so the host frame only has
 * to give itself a fresh stack and put rbx back.  When the guest faults, the
 * signal handler longjmps out and never returns here.
 *
 * Every register the Windows ABI treats as volatile has to be named as
 * clobbered: the asm "calls into" guest code, and the compiler cannot know
 * that the guest overwrites rax, rcx, rdx, rsi, rdi, r8-r11 and xmm0-xmm15.
 * Leaving them out let the compiler keep a live pointer (the kimi_w32_ctx) in
 * rcx across the call, so a guest that returned normally instead of exiting
 * made the layer write through whatever the guest had left in rcx. */
static long call_guest(uint64_t entry, uint64_t sp)
{
    long ret;

    __asm__ __volatile__("pushq %%rbx\n\t"
                         "movq %%rsp, %%rbx\n\t"
                         "movq %[sp], %%rsp\n\t"
                         "call *%[ep]\n\t"
                         "movq %%rbx, %%rsp\n\t"
                         "popq %%rbx\n\t"
                         : "=a"(ret)
                         : [sp] "r"(sp), [ep] "r"(entry)
                         : "memory", "cc", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9",
                           "r10", "r11", "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5",
                           "xmm6", "xmm7", "xmm8", "xmm9", "xmm10", "xmm11", "xmm12",
                           "xmm13", "xmm14", "xmm15");
    return ret;
}
#endif

long kimi_process_enter(kimi_w32_ctx *c)
{
    uint64_t sp;
    volatile long ret = 0;
    volatile int jumped;

    install_handlers();
    altstack_push();
    g_live_ctx = c;

    c->jump_reason = 0;
    c->exit_code = 0;

    jumped = sigsetjmp(c->jb, 1);
    if (jumped == 0) {
#if defined(__x86_64__)
        if (kimi_gs_install(c) != 0) {
            altstack_pop();
            g_live_ctx = NULL;
            return kimi_err(c, KIMI_W32_ERR_SETUP,
                            "cannot install the guest TEB at %%gs:0 (arch_prctl failed)\n");
        }
        /* call pushes the return address, so entry sees %rsp == 8 (mod 16).
         *
         * Leave a frame of headroom above the entry %rsp.  A Windows x64
         * prologue is entitled to store the shadow space at 0x08/0x10/0x18
         * above its own %rsp (the area the caller passes to it), so the
         * first instructions of a normal CRT `main` touch addresses above the
         * value the guest starts with.  When that value is the top of the
         * mapping, those stores land on the page after the stack: bionic maps
         * it PROT_NONE or not at all, so the guest dies with SIGSEGV before
         * `main` runs, while glibc usually has unrelated heap there and the
         * store silently corrupts it.  Keep a red zone of 0x100 bytes (shadow
         * space plus the entry frame) inside the mapping instead. */
        sp = (c->stack_top - 0x100) & ~(uint64_t)15;
        *(uint64_t *)(uintptr_t)sp = 0;
        c->in_guest = 1;
        /* DllMain(PROCESS_ATTACH) runs inside the guest's signal guard: a DLL
         * that crashes in its initialiser must unwind here like any other
         * guest fault instead of taking the host down. */
        if (kimi_dll_init_all(c) != 0) {
            c->in_guest = 0;
            kimi_gs_restore(c);
            altstack_pop();
            g_live_ctx = NULL;
            return kimi_err(c, KIMI_W32_ERR_SETUP,
                            "a companion DLL refused DLL_PROCESS_ATTACH\n");
        }
        ret = call_guest((uint64_t)(uintptr_t)(c->img.base + c->img.entry_rva), sp);
        /* The guest's own exit path may have returned through the entry point
         * (CRT startup epilogue).  Guest atexit handlers and DllMain detaches
         * are guest code and must run before the guest GS/TEB are dropped. */
        KIMI_EXIT_LOG("entry-returned");
        kimi_crt_run_atexit_guest(c);
        KIMI_EXIT_LOG("dll-detach-all");
        kimi_dll_detach_all(c);
        c->in_guest = 0;
        kimi_gs_restore(c);
#else
        altstack_pop();
        g_live_ctx = NULL;
        return kimi_err(c, KIMI_W32_ERR_UNSUP,
                        "running Windows x86_64 images requires an x86_64 host; "
                        "this build is %s\n",
#ifdef __aarch64__
                        "AArch64"
#else
                        "not x86_64"
#endif
        );
#endif
    } else {
        /* A longjmp restores callee-saved registers to their values at
         * sigsetjmp(), so a local kept only in a register is not reliable
         * here (seen with jq: p the parameter came back NULL).  Reload the
         * context from the global the enter path pinned. */
        c = g_live_ctx;
        /* Normal exit through ExitProcess()/_exit(): the guest unwound out of
         * main, so its atexit handlers and the DLL detaches still have to run,
         * and they must run with the guest GS/TEB installed (guest code). */
        if (c->jump_reason != 2) {
            KIMI_EXIT_LOG1("unwound", c->exit_code);
            kimi_crt_run_atexit_guest(c);
            kimi_dll_detach_all(c);
        }
        c->in_guest = 0;
        kimi_gs_restore(c);
        if (c->jump_reason == 2) {
            ret = -1;
        } else {
            ret = (long)c->exit_code;
        }
    }

    altstack_pop();
    g_live_ctx = NULL;
    return ret;
}

/* ExitProcess / TerminateProcess / exit() from the guest: unwind to the
 * sigsetjmp in kimi_process_enter and report the code as the guest exit
 * status.  Never returns. */
void kimi_exit_guest(kimi_w32_ctx *c, uint32_t code)
{
    KIMI_EXIT_LOG1("exit-guest", code);
    if (!kimi_thread_is_main())
        kimi_exit_worker_thread(c, code);
    if (!g_live_ctx) {
        /* The guest called exit() after the run already unwound (CRT
         * teardown/atexit running guest code): there is no live frame to
         * longjmp to, and using the stale copy's sigjmp_buf crashes.  End
         * the process the way exit() would. */
        _exit((int)(code & 0xFFu));
    }
    c = g_live_ctx;
    c->exit_code = code;
    c->jump_reason = 1;
    c->in_guest = 0;
    siglongjmp(c->jb, 1);
}