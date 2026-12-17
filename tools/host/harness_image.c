/* SPDX-License-Identifier: Unlicense */
/* Decode image files through the KimiOS browser engine's decoders.
 * usage: h <disk-root> <file...>
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

uint64_t kimi_test_image(uint64_t path);
void kimi_fs_root(const char *root);

int main(int argc, char **argv)
{
    if (argc < 3) {
        fprintf(stderr, "usage: %s <disk-root> <file...>\n", argv[0]);
        return 2;
    }
    kimi_fs_root(argv[1]);
    int fails = 0;
    for (int i = 2; i < argc; i++) {
        char path[256];
        snprintf(path, sizeof(path), "/disk/%s", argv[i]);
        uint64_t r = kimi_test_image((uint64_t)path);
        unsigned w = (unsigned)(r >> 32);
        unsigned h = (unsigned)((r >> 16) & 0xffff);
        unsigned lit = (unsigned)(r & 0xffff);
        printf("%-12s %ux%u lit=%u %s\n", argv[i], w, h, lit, r == 0 ? "FAIL" : "ok");
        if (r == 0) fails++;
    }
    return fails == 0 ? 0 : 1;
}