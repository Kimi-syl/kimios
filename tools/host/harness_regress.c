// Regression checks for three pages that used to fail: an unimplemented
// `:defined` selector hiding a whole page, unbounded recursion in the
// `@supports` evaluator on a bare declaration, and grid cells stacked as
// blocks instead of laid out in columns.
//
//   harness_regress defined  <page.html> [disk-root]
//   harness_regress supports <page.html> [disk-root]
//   harness_regress grid     <page.html> [disk-root]
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

extern uint64_t kimi_test_render_page(uint64_t html, uint64_t len, uint64_t base,
                                      uint64_t out, uint64_t cap);
extern uint64_t kimi_test_body_text(unsigned char *out, uint64_t cap);
extern uint64_t kimi_test_frag_boxes(uint64_t *out, uint64_t cap);
extern uint64_t kimi_test_frag_text(uint64_t idx, unsigned char *out, uint64_t cap);
void kimi_fs_root(const char *root);

static unsigned char g_fb[480 * 800 * 4];
static int fails;
static char g_text[8192];

static long long abs64(long long v) { return v < 0 ? -v : v; }

static void check(int ok, const char *what) {
    if (!ok) {
        fails++;
    }
    printf("[regress] %-44s %s\n", what, ok ? "ok" : "FAIL");
}

static void body_text(void) {
    uint64_t n = kimi_test_body_text((unsigned char *)g_text, sizeof g_text - 1);
    g_text[n < sizeof g_text ? n : sizeof g_text - 1] = 0;
}

// Finds the text fragment whose text contains `needle` and reports its left edge
// and top. Returns 0 when missing.
static int find_text(const char *needle, long long *x, long long *y) {
    static uint64_t frags[4096 * 6];
    uint64_t n = kimi_test_frag_boxes(frags, 4096 * 6);
    for (uint64_t i = 0; i < n; i++) {
        if ((frags[i * 6 + 1] & 0xffffffffull) != 2) {
            continue;
        }
        unsigned char buf[256];
        uint64_t len = kimi_test_frag_text(i, buf, sizeof buf - 1);
        if (len == 0 || len >= sizeof buf) {
            continue;
        }
        buf[len] = 0;
        if (strstr((char *)buf, needle)) {
            *x = (long long)frags[i * 6 + 2];
            *y = (long long)frags[i * 6 + 3];
            return 1;
        }
    }
    return 0;
}

static uint64_t count_kind(uint64_t kind) {
    static uint64_t frags[4096 * 6];
    uint64_t n = kimi_test_frag_boxes(frags, 4096 * 6);
    uint64_t c = 0;
    for (uint64_t i = 0; i < n; i++) {
        if ((frags[i * 6 + 1] & 0xffffffffull) == kind) {
            c++;
        }
    }
    return c;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s defined|supports|grid page.html [disk-root]\n", argv[0]);
        return 2;
    }
    const char *mode = argv[1];
    kimi_fs_root(argc > 3 ? argv[3] : "/tmp/kimiroot");
    FILE *f = fopen(argv[2], "rb");
    if (!f) {
        fprintf(stderr, "[regress] cannot open %s\n", argv[2]);
        return 2;
    }
    static char page[1 << 16];
    size_t n = fread(page, 1, sizeof page, f);
    fclose(f);
    kimi_test_render_page((uint64_t)(uintptr_t)page, (uint64_t)n,
                          (uint64_t)(uintptr_t)"file:///disk/preview.html",
                          (uint64_t)(uintptr_t)g_fb, sizeof g_fb);
    body_text();
    printf("[regress] mode=%s text=\"%s\"\n", mode, g_text);

    if (strcmp(mode, "defined") == 0) {
        check(strstr(g_text, "defined content visible") != NULL,
              ":defined page text is visible");
        check(count_kind(2) >= 2, "at least two text fragments");
        check(count_kind(0) >= 1, "card background fragment");
    } else if (strcmp(mode, "supports") == 0) {
        check(strstr(g_text, "supports bare declaration") != NULL,
              "@supports page text is visible");
        check(count_kind(2) >= 1, "text fragment rendered");
    } else if (strcmp(mode, "grid") == 0) {
        long long lx = -1, ly = -1, rx = -1, ry = -1;
        check(find_text("Left cell", &lx, &ly) != 0, "left grid cell text");
        check(find_text("Right cell", &rx, &ry) != 0, "right grid cell text");
        if (lx >= 0 && rx >= 0) {
            check(rx > lx + 100, "grid cells sit side by side");
            check(abs64(ry - ly) <= 8, "grid cells share a row");
        }
        check(count_kind(0) >= 2, "two cell backgrounds");
    } else {
        fprintf(stderr, "[regress] unknown mode %s\n", mode);
        return 2;
    }
    printf("[regress] %s\n", fails ? "FAILED" : "PASS");
    return fails ? 1 : 0;
}