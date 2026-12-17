// Reports how the CSS cascade resolved the first <a> in a page: underline is
// the interesting bit, because "a { text-decoration: none }" from an external
// stylesheet seemed to be ignored by the render path while a fresh load applied
// it. Both paths are measured here.
//
//   harness_decoration <page.html> [disk-root]
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern unsigned long long kimi_test_decoration(const char *html, unsigned long len,
                                               const char *base, unsigned long baselen);
extern unsigned long long kimi_test_render_page(const char *html, unsigned long len,
                                                const char *base, unsigned char *out,
                                                unsigned long cap);
extern unsigned long long kimi_test_anchor_bits(void);
void kimi_fs_root(const char *root);

static unsigned char g_fb[1080 * 1920 * 4];

static void show(const char *what, unsigned long long r) {
    printf("[deco] %-8s return=0x%llx underline=%llu bold=%llu italic=%llu rules=%llu found=%llu\n",
           what, r, r & 1ull, (r >> 1) & 1ull, (r >> 2) & 1ull, (r >> 8) & 0xffffull,
           (r >> 24) & 0xffull);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s page.html [disk-root]\n", argv[0]);
        return 2;
    }
    kimi_fs_root(argc > 2 ? argv[2] : "/tmp/kimiroot");
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        fprintf(stderr, "[deco] cannot open %s\n", argv[1]);
        return 2;
    }
    static char buf[1 << 18];
    size_t n = fread(buf, 1, sizeof buf, f);
    fclose(f);

    unsigned long long loaded = kimi_test_decoration(buf, (unsigned long)n, "/disk/page.html", 14);
    show("load", loaded);

    unsigned long long got =
        kimi_test_render_page(buf, (unsigned long)n, "file:///disk/preview.html", g_fb, sizeof g_fb);
    printf("[deco] bytes=%llu\n", got);
    show("render", kimi_test_anchor_bits());
    return 0;
}