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
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#include "win32.h"

/* Preferred base of the default MinGW link; occupying it forces a rebase. */
#define FIXTURE_BASE 0x140000000ull
#define BLOCK_SIZE (16u * 1024u * 1024u)

int main(int argc, char **argv)
{
    char err[4096];
    int rc;
    void *blocker = NULL;

    if (argc < 2) {
        fprintf(stderr, "usage: %s <guest.exe> [args...]\n", argv[0]);
        return 2;
    }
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