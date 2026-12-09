/* host_main.c - host side driver for the KimiOS win32 compatibility layer.
 *
 * This is how the loader is exercised without Android:
 *
 *     ./host <guest.exe> [guest args...]
 *
 * Guest stdout and stderr are written to this process' stdout; the guest's
 * exit code becomes host_main's exit code, and loader failures return 1 with
 * a diagnostic on stderr.
 *
 * Set KIMI_WIN32_BLOCK_BASE=1 to occupy the fixture's preferred ImageBase
 * before loading, which forces the loader down the rebasing path and proves
 * that base relocations are applied correctly.
 *
 * `./host --concurrent a.exe outA.txt b.exe outB.txt` runs two guests at the
 * same time, each with its own capture file; the layer serializes them, so
 * both files must end up complete and the driver must survive.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include <sys/mman.h>

#include "win32.h"

/* Preferred base of the default MinGW link; occupying it forces a rebase. */
#define FIXTURE_BASE 0x140000000ull
#define BLOCK_SIZE (16u * 1024u * 1024u)

struct guest_run {
    const char *exe;
    const char *outpath;
    char err[512];
    int rc;
};

static void *run_guest(void *p)
{
    struct guest_run *g = (struct guest_run *)p;
    FILE *out = fopen(g->outpath, "wb");

    if (!out) {
        g->rc = 1;
        snprintf(g->err, sizeof(g->err), "cannot open %s\n", g->outpath);
        return NULL;
    }
    g->err[0] = '\0';
    g->rc = kimi_win32_run(g->exe, 0, NULL, out, g->err, sizeof(g->err));
    fclose(out);
    return NULL;
}

/* ./host --concurrent a.exe outA.txt b.exe outB.txt
 *
 * Starts both guests at the same time; the layer shares one context, so it has
 * to serialize them.  Each capture file must contain that guest's complete
 * output and this process must still be alive afterwards. */
static int run_concurrently(int argc, char **argv)
{
    struct guest_run a, b;
    pthread_t ta, tb;

    if (argc != 6) {
        fprintf(stderr, "usage: %s --concurrent a.exe outA b.exe outB\n", argv[0]);
        return 2;
    }
    a.exe = argv[2];
    a.outpath = argv[3];
    b.exe = argv[4];
    b.outpath = argv[5];
    a.rc = b.rc = -999;
    if (pthread_create(&ta, NULL, run_guest, &a) != 0 ||
        pthread_create(&tb, NULL, run_guest, &b) != 0) {
        fprintf(stderr, "host: cannot start the guest threads\n");
        return 2;
    }
    pthread_join(ta, NULL);
    pthread_join(tb, NULL);
    if (a.err[0])
        fprintf(stderr, "%s", a.err);
    if (b.err[0])
        fprintf(stderr, "%s", b.err);
    return (a.rc == 0 && b.rc == 0) ? 0 : 1;
}

int main(int argc, char **argv)
{
    char err[4096];
    int rc;
    void *blocker = NULL;

    if (argc < 2) {
        fprintf(stderr, "usage: %s <guest.exe> [args...]\n", argv[0]);
        return 2;
    }
    if (strcmp(argv[1], "--concurrent") == 0)
        return run_concurrently(argc, argv);
    if (getenv("KIMI_WIN32_BLOCK_BASE") && strcmp(getenv("KIMI_WIN32_BLOCK_BASE"), "0") != 0) {
        blocker = mmap((void *)(uintptr_t)FIXTURE_BASE, BLOCK_SIZE,
                       PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
        if (blocker == MAP_FAILED) {
            fprintf(stderr, "host: cannot reserve 0x%llx for the rebase test\n",
                    (unsigned long long)FIXTURE_BASE);
            blocker = NULL;
        } else {
            fprintf(stderr, "host: image base occupied, guest must rebase\n");
        }
    }

    err[0] = '\0';
    rc = kimi_win32_run(argv[1], argc - 2, argv + 2, stdout, err, sizeof(err));
    fflush(stdout);
    if (blocker)
        munmap(blocker, BLOCK_SIZE);
    if (rc < 0) {
        if (err[0])
            fprintf(stderr, "%s", err);
        fprintf(stderr, "host: loader error %d (%s)\n", rc, kimi_win32_strerror(rc));
        return 1;
    }
    return rc;
}