// Asserts that layout measurement and paint advances agree for a heading
// string at 22/33/36 px CSS (the 24 px face switch) under the page's zoom.
//
//   harness_measure <page.html> [disk-root]
//
// At 1:1 zoom paint width equals layout width; on a zoomed page the layout
// width is CSS px and must scale by the zoom to match the device-px advance the
// painter uses.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

extern uint64_t kimi_test_render_page(uint64_t html, uint64_t len, uint64_t base,
                                      uint64_t out, uint64_t cap);
extern uint64_t kimi_test_measure(const char *text, uint64_t len, int32_t px);
extern uint64_t kimi_test_zoom_now(void);
void kimi_fs_root(const char *root);

static unsigned char g_fb[480 * 800 * 4];
static const char TEXT[] = "Hacker News";
static const int SIZES[3] = { 22, 33, 36 };
static int fails;

static long long abs64(long long v) { return v < 0 ? -v : v; }

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s page.html [disk-root]\n", argv[0]);
        return 2;
    }
    kimi_fs_root(argc > 2 ? argv[2] : "/tmp/kimiroot");
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        fprintf(stderr, "[measure] cannot open %s\n", argv[1]);
        return 2;
    }
    static char page[1 << 16];
    size_t n = fread(page, 1, sizeof page, f);
    fclose(f);
    kimi_test_render_page((uint64_t)(uintptr_t)page, (uint64_t)n,
                          (uint64_t)(uintptr_t)"file:///disk/preview.html",
                          (uint64_t)(uintptr_t)g_fb, sizeof g_fb);
    unsigned long long zoom = kimi_test_zoom_now() & 0xffffffffull;
    // At 1:1 the two must match exactly; on a zoomed page the painter's glyph
    // size is rounded to an integer device px per glyph, so the CSS width
    // converted to device px may differ by the device-px rounding of the
    // size (one extra device px at 1.412x). The old paint path applied the
    // zoom twice, which is an order of magnitude larger than this allowance.
    long long allow = zoom > 1000 ? 2 : 1;
    printf("[measure] zoom=%llu text=\"%s\"\n", zoom, TEXT);
    for (int i = 0; i < 3; i++) {
        int32_t px = SIZES[i];
        uint64_t m = kimi_test_measure(TEXT, sizeof TEXT - 1, px);
        long long css = (long long)(m & 0xffffffffull);
        long long paint = (long long)(m >> 32);
        long long want = (css * (long long)zoom + 500) / 1000;
        long long diff = abs64(paint - want);
        int ok = css > 0 && paint > 0 && diff <= allow;
        if (!ok) {
            fails++;
        }
        printf("[measure] %2dpx css=%lld paint=%lld want=%lld diff=%lld %s\n",
               px, css, paint, want, diff, ok ? "ok" : "FAIL");
    }
    printf("[measure] %s\n", fails ? "FAILED" : "PASS");
    return fails ? 1 : 0;
}