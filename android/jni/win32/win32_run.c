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

#include "win32.h"
#include "win32_internal.h"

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

int kimi_win32_run(const char *exe, int argc, char **argv, FILE *out, char *err,
                   size_t errlen)
{
    kimi_w32_ctx *c = kimi_ctx();
    char **full = NULL;
    int i, rc = 0;
    long r;

    if (err && errlen)
        err[0] = '\0';
    if (!exe || !*exe)
        return KIMI_W32_ERR_ARG;

    memset(c, 0, sizeof(*c));
    c->out = out ? out : stdout;
    c->err = err;
    c->errlen = errlen;
    kimi_debug_init();
    kimi_env_init();

    /* argv[0] for the guest is always the image path. */
    full = (char **)calloc((size_t)argc + 2, sizeof(char *));
    if (!full) {
        kimi_env_free();
        return KIMI_W32_ERR_SETUP;
    }
    full[0] = (char *)exe;
    for (i = 0; i < argc; i++)
        full[i + 1] = argv ? argv[i] : NULL;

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