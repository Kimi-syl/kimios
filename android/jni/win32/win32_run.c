/* win32_run.c - the single entry point shared by the JNI wrapper and the host
 * test harness.  Everything the guest image needs is set up in order, the
 * guest runs on its own stack with its own TEB, and the process image is torn
 * down again even when the guest crashes.
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <pthread.h>
#include <unistd.h>

#include "win32.h"
#include "win32_internal.h"

/* One guest at a time.  The loader context, the guest address space, the CRT
 * stream table and the TEB are process globals, so two overlapping runs would
 * reset each other's kimi_w32_ctx and tear down the other guest's arena while
 * it is still executing.  Android starts a fresh thread per intent, and a
 * second intent (or a retried automation command) often arrives while the
 * first guest is still running, so overlapping runs are the normal case, not
 * an exotic one: the second run truncates the capture file the first one is
 * writing to and the first program's output is lost.  Serializing here makes
 * each run's capture complete and deterministic. */
static pthread_mutex_t g_run_lock = PTHREAD_MUTEX_INITIALIZER;

/* Working directory saved while the guest runs (see kimi_win32_run). */
static char g_saved_cwd[1024];
static int g_cwd_changed;

const char *kimi_win32_strerror(int code)
{
    switch (code) {
    case KIMI_W32_OK:
        return "ok";
    case KIMI_W32_ERR_ARG:
        return "invalid argument";
    case KIMI_W32_ERR_IO:
        return "cannot read the executable";
    case KIMI_W32_ERR_FORMAT:
        return "not a PE32+ x86_64 image";
    case KIMI_W32_ERR_MAP:
        return "cannot map the image";
    case KIMI_W32_ERR_RELOC:
        return "cannot apply base relocations";
    case KIMI_W32_ERR_IMPORT:
        return "unresolved imports";
    case KIMI_W32_ERR_SETUP:
        return "cannot set up the guest process";
    case KIMI_W32_ERR_CRASH:
        return "the guest crashed";
    case KIMI_W32_ERR_UNSUP:
        return "unsupported by this platform";
    default:
        return "guest exit code";
    }
}

static int run_body(const char *exe, int argc, char **argv, FILE *out, char *err,
                    size_t errlen)
{
    kimi_w32_ctx *c;
    char cwd_host[1024];
    char **full = NULL;
    int i, rc = 0;
    long r;

    if (err && errlen)
        err[0] = '\0';
    if (!exe || !*exe)
        return KIMI_W32_ERR_ARG;

    c = kimi_ctx();
    memset(c, 0, sizeof(*c));
    c->out = out ? out : stdout;
    c->err = err;
    c->errlen = errlen;
    kimi_debug_init();
    kimi_env_init();

    /* Windows starts a process with the executable's directory as the initial
     * working directory; the guest CRT and ordinary console tools open
     * relative paths there.  The host cwd is the app's own directory, so a
     * guest that creates a file next to itself would otherwise fail with
     * "open for write failed" (fileio.exe).  Mirror the Windows launcher and
     * restore the host cwd when the run finishes. */
    g_cwd_changed = 0;
    if (kimi_host_path(exe, cwd_host, sizeof(cwd_host)) == 0) {
        char *slash = strrchr(cwd_host, '/');

        if (slash && slash != cwd_host) {
            *slash = '\0';
            if (getcwd(g_saved_cwd, sizeof(g_saved_cwd)) && chdir(cwd_host) == 0)
                g_cwd_changed = 1;
        }
    }

    /* argv[0] for the guest is always the image path. */
    full = (char **)calloc((size_t)argc + 2, sizeof(char *));
    if (!full) {
        kimi_env_free();
        return KIMI_W32_ERR_SETUP;
    }
    full[0] = (char *)exe;
    for (i = 0; i < argc; i++)
        full[i + 1] = argv ? argv[i] : NULL;

    /* Companion DLLs are looked up relative to the executable, so the loader
     * needs the path before the first import is resolved. */
    kimi_dll_set_exe(exe);
    rc = kimi_pe_load(c, exe, &c->img);
    if (rc)
        goto done;
    rc = kimi_pe_relocate(c, &c->img);
    if (rc)
        goto done;
    rc = kimi_import_resolve(c, &c->img);
    if (rc)
        goto done;
    rc = kimi_pe_protect(c, &c->img);
    if (rc)
        goto done;
    rc = kimi_process_setup(c, argc + 1, full);
    if (rc)
        goto done;
    kimi_thread_init(c);
    rc = kimi_import_attach(c, &c->img);
    if (rc)
        goto done;
    kimi_crt_init(c);
    if (!c->iob) {
        rc = kimi_err(c, KIMI_W32_ERR_SETUP, "cannot allocate the CRT streams\n");
        goto done;
    }

    r = kimi_process_enter(c);
    if (c->jump_reason == 2) {
        const char *signame = "signal";

        if (c->fatal_sig > 0)
            signame = strsignal(c->fatal_sig);
        rc = kimi_err(c, KIMI_W32_ERR_CRASH,
                      "guest crashed on %s (%d) at address 0x%llx (pc 0x%llx)\n",
                      signame, c->fatal_sig, (unsigned long long)c->fatal_addr,
                      (unsigned long long)c->fatal_pc);
    } else {
        /* Windows process exit codes are stored as a DWORD but a shell can
         * only observe the low 8 bits (a POSIX wait status).  Tools such as
         * fc.exe deliberately exit with -1 to mean "invalid argument"; taking
         * the value verbatim would turn that into a negative code that looks
         * like one of the loader error values below. */
        rc = (int)((w32_dword)r & 0xFFu);
    }

done:
    if (g_cwd_changed) {
        chdir(g_saved_cwd);
        g_cwd_changed = 0;
    }
    if (c->out)
        fflush(c->out);
    if (rc < 0 && err && errlen && !err[0])
        snprintf(err, errlen, "%s\n", kimi_win32_strerror(rc));
    /* Winsock fds/events live in the host, not the guest address space, so
     * they are not covered by process teardown; close them here even when
     * the load failed before the guest ever ran. */
    kimi_ws2_term(c);
    kimi_process_teardown(c);
    kimi_env_free();
    free(full);
    return rc;
}

/* ------------------------------------------------------- child processes */

int kimi_win32_run(const char *exe, int argc, char **argv, FILE *out, char *err,
                   size_t errlen)
{
    int rc;

    pthread_mutex_lock(&g_run_lock);
    rc = run_body(exe, argc, argv, out, err, errlen);
    pthread_mutex_unlock(&g_run_lock);
    return rc;
}

int kimi_win32_run_child(const char *exe, int argc, char **argv, FILE *out,
                         char *err, size_t errlen)
{
    return run_body(exe, argc, argv, out, err, errlen);
}

/* Serialize an argv into the Windows command-line syntax (MS quoting rules:
 * backslashes are doubled before a quote, a backslash before a non-quote is
 * literal, quotes are escaped with a backslash).  Used by CreateProcessW's
 * caller paths and by _spawnve. */
int kimi_w32_build_cmdline(char *const *argv, char *out, size_t cap)
{
    size_t o = 0;
    int i;

    if (!out || cap == 0)
        return -1;
    for (i = 0; argv && argv[i]; i++) {
        const char *a = argv[i];
        const char *q;
        int quote = 0;

        if (i) {
            if (o + 1 >= cap)
                return -1;
            out[o++] = ' ';
        }
        for (q = a; *q; q++)
            if (*q == ' ' || *q == '\t' || *q == '"')
                quote = 1;
        if (quote) {
            if (o + 1 >= cap)
                return -1;
            out[o++] = '"';
        }
        q = a;
        while (*q) {
            if (*q == '\\') {
                size_t n = 0;

                while (*q == '\\') {
                    n++;
                    q++;
                }
                if (*q == '"' || *q == '\0') {
                    /* 2n backslashes, then the quote (or the closing one). */
                    while (n--) {
                        if (o + 2 >= cap)
                            return -1;
                        out[o++] = '\\';
                        out[o++] = '\\';
                    }
                    if (*q == '"') {
                        if (o + 2 >= cap)
                            return -1;
                        out[o++] = '\\';
                        out[o++] = '"';
                        q++;
                    }
                } else {
                    while (n--) {
                        if (o + 1 >= cap)
                            return -1;
                        out[o++] = '\\';
                    }
                    if (o + 1 >= cap)
                        return -1;
                    out[o++] = *q++;
                }
            } else if (*q == '"') {
                if (o + 2 >= cap)
                    return -1;
                out[o++] = '\\';
                out[o++] = '"';
                q++;
            } else {
                if (o + 1 >= cap)
                    return -1;
                out[o++] = *q++;
            }
        }
        if (quote) {
            if (o + 1 >= cap)
                return -1;
            out[o++] = '"';
        }
    }
    out[o] = '\0';
    return 0;
}

int kimi_win32_spawn_child(const char *exe, int argc, char **argv,
                           const uint16_t *env_block, const char *cwd_host,
                           int in_fd, int out_fd, int err_fd, int32_t *pid_out)
{
    pid_t pid = fork();

    if (pid < 0)
        return -1;
    if (pid == 0) {
        int rc;

        /* The child is a fresh host process: it must never touch the parent's
         * g_run_lock (copied while locked), so it calls run_body directly. */
        if (in_fd >= 0 && in_fd != 0)
            dup2(in_fd, 0);
        if (out_fd >= 0 && out_fd != 1)
            dup2(out_fd, 1);
        if (err_fd >= 0 && err_fd != 2)
            dup2(err_fd, 2);
        /* Handles the parent held open must not leak into the child: an open
         * write end of a pipe would keep the child's stdin from ever seeing
         * EOF (the classic pipe deadlock).  v1 does not model handle
         * inheritance beyond the three standard ones. */
        {
            int fd;

            for (fd = 3; fd < 256; fd++)
                if (fd != in_fd && fd != out_fd && fd != err_fd)
                    close(fd);
        }
        if (cwd_host && *cwd_host)
            chdir(cwd_host);
        if (env_block) {
            const uint16_t *p = env_block;

            while (*p) {
                char entry[4096];
                size_t n = kimi_utf16_to_utf8(p, 0, entry, sizeof(entry) - 1);
                char *eq;

                entry[n] = '\0';
                eq = strchr(entry, '=');
                if (eq && eq != entry) {
                    *eq = '\0';
                    setenv(entry, eq + 1, 1);
                }
                while (*p)
                    p++;
                p++;
            }
        }
        rc = run_body(exe, argc, argv, stdout, NULL, 0);
        fflush(NULL);
        _exit(rc & 0xFF);
    }
    if (pid_out)
        *pid_out = (int32_t)pid;
    return 0;
}