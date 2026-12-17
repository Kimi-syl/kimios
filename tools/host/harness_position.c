/* Offline check that `position: fixed` / `sticky` boxes do not scroll.
 *
 * Renders the page twice through kimi_test_render_scrolled (scroll 0 and
 * scroll 200) and compares two screen bands:
 *   - the fixed-header band at the top of the content rect must be identical
 *   - a band further down the page must differ
 *
 * argv: <page.html> <disk-root>
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define W 480
#define H 800
#define FB_BYTES (W * H * 4)

extern void kimi_fs_root(const char *root);
extern uint64_t kimi_test_render_scrolled(uint64_t html, uint64_t len, uint64_t base,
                                          uint64_t out, uint64_t cap, uint64_t scroll);

static unsigned char g_a[FB_BYTES];
static unsigned char g_b[FB_BYTES];

static unsigned char *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        return NULL;
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (n <= 0) {
        fclose(f);
        return NULL;
    }
    unsigned char *buf = malloc((size_t)n);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    if (fread(buf, 1, (size_t)n, f) != (size_t)n) {
        free(buf);
        fclose(f);
        return NULL;
    }
    fclose(f);
    *len = (size_t)n;
    return buf;
}

static long band_diff(const unsigned char *a, const unsigned char *b, int y0, int y1) {
    long diff = 0;
    for (int y = y0; y < y1; y++) {
        size_t off = (size_t)y * W * 4;
        for (size_t i = 0; i < (size_t)W * 4; i++) {
            if (a[off + i] != b[off + i]) {
                diff++;
            }
        }
    }
    return diff;
}

/* Rows in [y0,y1) that differ at all: a scrolled page changes many rows even
 * when the zoom makes each row mostly background. */
static long rows_changed(const unsigned char *a, const unsigned char *b, int y0, int y1) {
    long rows = 0;
    for (int y = y0; y < y1; y++) {
        size_t off = (size_t)y * W * 4;
        for (size_t i = 0; i < (size_t)W * 4; i++) {
            if (a[off + i] != b[off + i]) {
                rows++;
                break;
            }
        }
    }
    return rows;
}

/* True while row `y` is covered by the fixture's fixed header (#3366cc). The
 * framebuffer is 0xAARRGGBB little endian, so the bytes read B, G, R, A. */
static int row_is_header(const unsigned char *fb, int y) {
    size_t off = (size_t)y * (size_t)W * 4 + (size_t)448 * 4;
    unsigned char b = fb[off];
    unsigned char g = fb[off + 1];
    unsigned char r = fb[off + 2];
    return b > 0xB0 && b < 0xE8 && g > 0x50 && g < 0x84 && r > 0x20 && r < 0x50;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <page.html> <disk-root>\n", argv[0]);
        return 2;
    }
    size_t len = 0;
    unsigned char *page = read_file(argv[1], &len);
    if (!page) {
        fprintf(stderr, "[pos] cannot read %s\n", argv[1]);
        return 2;
    }
    kimi_fs_root(argv[2]);
    const char *base = "file:///disk/page.html";
    memset(g_a, 0, sizeof g_a);
    memset(g_b, 0, sizeof g_b);
    if (kimi_test_render_scrolled((uint64_t)(uintptr_t)page, len, (uint64_t)(uintptr_t)base,
                                 (uint64_t)(uintptr_t)g_a, FB_BYTES, 0) == 0) {
        fprintf(stderr, "[pos] render scroll=0 failed\n");
        return 2;
    }
    if (kimi_test_render_scrolled((uint64_t)(uintptr_t)page, len, (uint64_t)(uintptr_t)base,
                                 (uint64_t)(uintptr_t)g_b, FB_BYTES, 200) == 0) {
        fprintf(stderr, "[pos] render scroll=200 failed\n");
        return 2;
    }
    /* The header is not necessarily 40 rows tall on screen: a page without a
     * meta viewport lays out at 980 CSS px and is painted scaled down, so 40
     * CSS px becomes ~18 screen rows. Measure the band instead of assuming it,
     * otherwise the rows below the shrunken header are page content and the
     * comparison reports a moved header when the header never moved. */
    int rows = 0;
    while (rows < 80 && row_is_header(g_a, 196 + rows)) {
        rows++;
    }
    if (rows < 8) {
        printf("[pos] FAIL: no fixed header band at the top of the content (rows=%d)\n", rows);
        free(page);
        return 1;
    }
    long header = band_diff(g_a, g_b, 196 + 2, 196 + rows - 2);
    long header_bytes = (long)(rows - 4) * W * 4;
    long body = band_diff(g_a, g_b, 320, 700);
    long body_rows = rows_changed(g_a, g_b, 320, 700);
    printf("[pos] header rows=%d band diff=%ld/%ld  body diff=%ld, rows changed=%ld\n", rows,
           header, header_bytes, body, body_rows);
    /* Pinned means pixel-identical inside the band; a page that did not scroll
     * leaves the body band untouched. Row counting is scale independent, so the
     * body thresholds do not depend on the zoom. */
    int ok = header == 0 && body_rows >= 20;
    printf("[pos] %s\n", ok ? "fixed header pinned ok" : "FAIL: fixed header moved or page did not scroll");
    free(page);
    return ok ? 0 : 1;
}

