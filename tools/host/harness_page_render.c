/* SPDX-License-Identifier: Unlicense */
/* Render an HTML file with the KimiOS browser engine into a PPM (host test).
 * usage: h <page.html> <out.ppm> [disk-root]
 */
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>

uint64_t kimi_test_render_page(uint64_t html, uint64_t len, uint64_t base,
                               uint64_t out, uint64_t cap);
uint64_t kimi_test_image(uint64_t path);
uint64_t kimi_test_page_info(void);
uint64_t kimi_test_page_dbg(void);

/* The disk-root hook was never exported by the Rust side, so it is optional:
 * pages that only need layout/CSS/text render fine without it. */
void kimi_fs_root(const char *root) __attribute__((weak));

/* libkimi routes hosted syscalls through these. When tools/host/kimi_host_fs.c is
 * linked in as well it provides the real bridge (file I/O under kimiroot); these
 * definitions are the fallback for harnesses that link only this file. Both are
 * weak so the bridge wins without a duplicate-symbol link failure. */
__attribute__((weak)) uint64_t kimi_host_cntpct(void) { return 0; }
__attribute__((weak)) uint64_t kimi_host_syscall(uint64_t number, uint64_t a0, uint64_t a1,
                           uint64_t a2, uint64_t a3) {
    (void)number; (void)a0; (void)a1; (void)a2; (void)a3;
    return (uint64_t)-1;
}

#define W 480
#define H 800

/* 2 MB: the largest fixture (wiki_minerva.htm, ~1.05 MB) used to be silently
 * truncated by a 1 MB buffer, which quietly changed its baseline. */
#define HTML_CAP (2u << 20)

static uint8_t g_html[HTML_CAP];
static uint32_t g_fb[W * H];

int main(int argc, char **argv)
{
    if (argc < 3) {
        fprintf(stderr, "usage: %s <page.html> <out.ppm> [disk-root]\n", argv[0]);
        return 2;
    }
    if (kimi_fs_root) {
        kimi_fs_root(argc > 3 ? argv[3] : "/tmp/kimiroot");
    }

    int fd = open(argv[1], O_RDONLY);
    if (fd < 0) {
        fprintf(stderr, "cannot open %s\n", argv[1]);
        return 2;
    }
    ssize_t n = read(fd, g_html, sizeof(g_html));
    close(fd);
    if (n <= 0) {
        fprintf(stderr, "empty page\n");
        return 2;
    }
    if ((size_t)n >= sizeof(g_html)) {
        fprintf(stderr, "[render] warning: %s truncated to %u bytes\n", argv[1],
                (unsigned)sizeof(g_html));
    }

    uint64_t got = kimi_test_render_page((uint64_t)g_html, (uint64_t)n,
                                         (uint64_t)"file:///disk/preview.html",
                                         (uint64_t)g_fb, sizeof(g_fb));
    printf("[render] bytes=%llu\n", (unsigned long long)got);
    {
        uint64_t im = kimi_test_image((uint64_t)"/disk/img1.png");
        printf("[render] direct image w=%llu h=%llu lit=%llu\n",
               (unsigned long long)(im >> 32),
               (unsigned long long)((im >> 16) & 0xffff),
               (unsigned long long)(im & 0xffff));
    }
    uint64_t info = kimi_test_page_info();
    printf("[render] images=%llu frags=%llu with_px=%llu\n",
           (unsigned long long)(info >> 32),
           (unsigned long long)((info >> 16) & 0xffff),
           (unsigned long long)(info & 0xffff));
    uint64_t dbg = kimi_test_page_dbg();
    printf("[render] dbg nkeys=%llu walk=%llu imgtags=%llu src=%llu resolved=%llu local=%llu stat=%#llx bytes=%llu\n",
           (unsigned long long)(dbg & 0xff),
           (unsigned long long)((dbg >> 8) & 0xff),
           (unsigned long long)((dbg >> 16) & 0xff),
           (unsigned long long)((dbg >> 24) & 0xff),
           (unsigned long long)((dbg >> 32) & 0xff),
           (unsigned long long)((dbg >> 40) & 0xff),
           (unsigned long long)((dbg >> 48) & 0xff),
           (unsigned long long)((dbg >> 56) & 0xff));

    fd = open(argv[2], O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) {
        fprintf(stderr, "cannot write %s\n", argv[2]);
        return 2;
    }
    char hdr[64];
    int hn = snprintf(hdr, sizeof(hdr), "P6\n%d %d\n255\n", W, H);
    write(fd, hdr, (size_t)hn);
    static uint8_t rgb[W * H * 3];
    for (int i = 0; i < W * H; i++) {
        uint32_t p = g_fb[i];
        rgb[i * 3 + 0] = (uint8_t)((p >> 16) & 0xff);
        rgb[i * 3 + 1] = (uint8_t)((p >> 8) & 0xff);
        rgb[i * 3 + 2] = (uint8_t)(p & 0xff);
    }
    write(fd, rgb, sizeof(rgb));
    close(fd);
    printf("[render] wrote %s\n", argv[2]);
    return got == 0 ? 1 : 0;
}