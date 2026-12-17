/*
 * Host harness: CSS gradients.
 *
 * Renders tools/host/pages/grad_linear.html, grad_radial.html and
 * grad_bad.html through the real Browser app and samples the 480x800
 * framebuffer, so the painter's linear/radial gradients, their colour ramps,
 * stop resolution, ellipse/circle sizing and fallback-to-background behaviour
 * are all checked against real pixels.
 *
 * argv[1] disk root containing pages/grad_*.html (host filesystem)
 * Exit code 0 = all checks pass.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_render_page(uint64_t html, uint64_t len, uint64_t base,
                                      uint64_t out, uint64_t cap);
extern uint64_t kimi_test_content_rect(uint64_t *out, uint64_t cap);
extern uint64_t kimi_test_frag_boxes(uint64_t *out, unsigned long cap);
extern int32_t kimi_test_node_by_id(const char *id, unsigned long idlen);

/* The library references these even when a harness never touches the fs. */
long kimi_host_cntpct(void) { return 0; }
long kimi_host_syscall(long n, long a, long b, long c) {
    (void)n;
    (void)a;
    (void)b;
    (void)c;
    return -1;
}
void kimi_fs_root(const char *root) { (void)root; }

#define W 480
#define H 800
#define FRAG_FIELD 6
#define FRAG_NODE 0
#define FRAG_X 2
#define FRAG_Y 3
#define FRAG_W 4
#define FRAG_H 5

static uint32_t fb[W * H];
static uint64_t frags[4096];
static int CX = 20;
static int CY = 156;

static int fails;
static int passes;

#define CHECK(cond, what)                                                      \
    do {                                                                       \
        if (cond) {                                                            \
            passes++;                                                          \
        } else {                                                               \
            fails++;                                                           \
            printf("[grad] FAIL %s:%d %s\n", __func__, __LINE__, what);        \
        }                                                                      \
    } while (0)

static int load_page(const char *root, const char *name)
{
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s", root, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[grad] cannot open %s\n", path);
        return -1;
    }
    static char html[65536];
    size_t n = fread(html, 1, sizeof(html) - 1, f);
    fclose(f);
    html[n] = 0;
    memset(fb, 0, sizeof(fb));
    uint64_t r = kimi_test_render_page((uint64_t)(uintptr_t)html, n, (uint64_t)(uintptr_t)root,
                                       (uint64_t)(uintptr_t)fb, sizeof(fb));
    if (r == 0) {
        printf("[grad] render failed: %s\n", name);
        return -1;
    }
    uint64_t rect[4] = {0, 0, 0, 0};
    // kimi_test_content_rect reports the number of bytes written (32), not the
    // number of fields.
    if (kimi_test_content_rect(rect, sizeof(rect)) != 0) {
        CX = (int)rect[0];
        CY = (int)rect[1];
    }
    return 0;
}

static uint32_t px(int x, int y)
{
    int dx = CX + x;
    int dy = CY + y;
    if (dx < 0 || dx >= W || dy < 0 || dy >= H) {
        return 0;
    }
    return fb[dy * W + dx];
}

static int r_of(uint32_t p) { return (int)((p >> 16) & 0xFF); }
static int g_of(uint32_t p) { return (int)((p >> 8) & 0xFF); }
static int b_of(uint32_t p) { return (int)(p & 0xFF); }

static int near(uint32_t p, int r, int g, int b, int tol)
{
    return r_of(p) >= r - tol && r_of(p) <= r + tol &&
           g_of(p) >= g - tol && g_of(p) <= g + tol &&
           b_of(p) >= b - tol && b_of(p) <= b + tol;
}

/* Like near() but also matches when the pixel is darker than the stop, which
 * is what a correctly interpolated ramp point looks like. */
static int at_least(uint32_t p, int r, int g, int b, int tol)
{
    return r_of(p) >= r - tol && g_of(p) >= g - tol && b_of(p) >= b - tol;
}

static int find_box(const char *id, int *x, int *y, int *w, int *h)
{
    int32_t node = kimi_test_node_by_id(id, strlen(id));
    if (node < 0) {
        return 0;
    }
    uint64_t n = kimi_test_frag_boxes(frags, sizeof(frags) / sizeof(frags[0]));
    for (uint64_t i = 0; i < n; i++) {
        const uint64_t *f = frags + i * FRAG_FIELD;
        if ((int32_t)f[FRAG_NODE] != node) {
            continue;
        }
        *x = (int)f[FRAG_X];
        *y = (int)f[FRAG_Y];
        *w = (int)f[FRAG_W];
        *h = (int)f[FRAG_H];
        if (*w > 0 && *h > 0) {
            return 1;
        }
    }
    return 0;
}

/* ---------------------------------------------------------------- linear */

static void check_linear(const char *root)
{
    if (load_page(root, "grad_linear.html") < 0) {
        fails++;
        return;
    }
    int ax, ay, aw, ah;
    int bx, by, bw, bh;
    int cx, cy, cw, ch;
    int dx, dy, dw, dh;
    CHECK(find_box("a", &ax, &ay, &aw, &ah), "box a laid out");
    CHECK(find_box("b", &bx, &by, &bw, &bh), "box b laid out");
    CHECK(find_box("c", &cx, &cy, &cw, &ch), "box c laid out");
    CHECK(find_box("d", &dx, &dy, &dw, &dh), "box d laid out");
    if (!(aw > 0 && ah > 0 && bw > 0 && bh > 0 && cw > 0 && ch > 0 && dw > 0 && dh > 0)) {
        return;
    }
    /* A 220x50 CSS box at the page zoom; only the aspect ratio is fixed. */
    CHECK(aw >= 100 && ah >= 20 && (aw * 50 - ah * 220) <= 250 && (ah * 220 - aw * 50) <= 250,
          "box a keeps the 220x50 aspect");

    /* to bottom: red at the top, blue at the bottom, a smooth ramp between. */
    CHECK(near(px(ax + 10, ay + 0), 255, 0, 0, 30), "a top is red");
    /* The device rect rounds to a fraction of a pixel; the very last row can
     * already belong to the next box, so sample one row inside. */
    CHECK(near(px(ax + 10, ay + ah - 2), 0, 0, 255, 30), "a bottom is blue");
    CHECK(near(px(ax + 10, ay + ah / 2), 128, 0, 128, 45), "a middle is half way");
    int mono = 1;
    int distinct = 0;
    int prev_r = 256, prev_b = -1;
    for (int y = ay + 1; y < ay + ah - 1; y++) {
        uint32_t p = px(ax + 10, y);
        int r = r_of(p), b = b_of(p);
        if (r > prev_r || b < prev_b) {
            mono = 0;
        }
        if (r != prev_r || b != prev_b) {
            distinct++;
        }
        prev_r = r;
        prev_b = b;
    }
    CHECK(mono, "a ramps red->blue without reversing");
    CHECK(distinct >= (ah - 2) * 3 / 4, "a has one colour step per row (no banding)");

    /* to right: green on the left, black on the right. */
    CHECK(near(px(bx + 0, by + 10), 0, 255, 0, 30), "b left is green");
    CHECK(near(px(bx + bw - 2, by + 10), 0, 0, 0, 25), "b right is black");
    CHECK(near(px(bx + bw / 2, by + 10), 0, 128, 0, 45), "b middle is half way");

    /* 45deg points up-right: yellow starts at the bottom-left corner and
     * magenta ends at the top-right; colours are constant along the
     * perpendicular (down-right) diagonals. */
    CHECK(near(px(cx + 2, cy + ch - 2), 255, 255, 0, 45), "c bottom-left is yellow");
    CHECK(near(px(cx + cw - 3, cy + 2), 255, 0, 255, 45), "c top-right is magenta");
    uint32_t p1 = px(cx + 20, cy + 20);
    uint32_t p2 = px(cx + 25, cy + 25);
    CHECK(near(p1, (int)r_of(p2), (int)g_of(p2), (int)b_of(p2), 3),
          "c 45deg is constant on a diagonal");

    /* 3 stops: red, green at 50%, blue. */
    CHECK(near(px(dx + 10, dy + 0), 255, 0, 0, 30), "d top is red");
    CHECK(near(px(dx + 10, dy + dh / 2), 0, 255, 0, 45), "d half way is green");
    CHECK(near(px(dx + 10, dy + dh - 2), 0, 0, 255, 30), "d bottom is blue");
    uint32_t q = px(dx + 10, dy + dh / 4);
    CHECK(r_of(q) > 90 && g_of(q) > 90 && b_of(q) < 60, "d first segment red->green");
}

/* ---------------------------------------------------------------- radial */

static void check_radial(const char *root)
{
    if (load_page(root, "grad_radial.html") < 0) {
        fails++;
        return;
    }
    int x, y, w, h;
    CHECK(find_box("circle", &x, &y, &w, &h), "circle laid out");
    if (w > 0 && h > 0) {
        CHECK(near(px(x + w / 2, y + h / 2), 255, 0, 0, 40), "circle centre is red");
        CHECK(near(px(x + 2, y + 2), 0, 0, 255, 45), "circle corner is blue");
        CHECK(near(px(x + w / 2, y + 1), 20, 20, 235, 60), "circle edge is mostly blue");
    }
    CHECK(find_box("ellipse", &x, &y, &w, &h), "ellipse laid out");
    if (w > 0 && h > 0) {
        CHECK(near(px(x + w / 2, y + h / 2), 0, 255, 0, 45), "ellipse centre is green");
        CHECK(near(px(x + 1, y + h / 2), 0, 0, 0, 35), "ellipse left edge is black");
        CHECK(near(px(x + w / 2, y + 1), 0, 0, 0, 35), "ellipse top edge is black");
        /* Half-extents: an ellipse is not a circle of radius min(w,h)/2, so a
         * point h/4 past the centre on the horizontal axis is still green. */
        uint32_t wide = px(x + w / 2 - h / 4, y + h / 2);
        CHECK(g_of(wide) > 80 && r_of(wide) < 60 && b_of(wide) < 60,
              "ellipse is wide, not a circle");
    }
    CHECK(find_box("atpos", &x, &y, &w, &h), "at-position box laid out");
    if (w > 0 && h > 0) {
        CHECK(near(px(x + w / 5, y + h * 4 / 5), 255, 255, 0, 45), "circle at 20% 80% is yellow");
        CHECK(near(px(x + w - 3, y + 2), 255, 0, 255, 45), "far corner is magenta");
    }
}

/* -------------------------------------------------------------- fallback */

static void check_fallback(const char *root)
{
    if (load_page(root, "grad_bad.html") < 0) {
        fails++;
        return;
    }
    int x, y, w, h;
    CHECK(find_box("bad", &x, &y, &w, &h), "bad box laid out");
    if (w > 0 && h > 0) {
        CHECK(near(px(x + 10, y + 10), 0x33, 0x66, 0x99, 2),
              "invalid linear-gradient falls back to background-color");
    }
    CHECK(find_box("bad2", &x, &y, &w, &h), "bad2 box laid out");
    if (w > 0 && h > 0) {
        CHECK(near(px(x + 10, y + 10), 0x99, 0x33, 0x33, 2),
              "invalid radial-gradient falls back to background-color");
    }
    CHECK(find_box("none", &x, &y, &w, &h), "none box laid out");
    if (w > 0 && h > 0) {
        uint32_t p = px(x + 10, y + 10);
        uint32_t page = px(W - 30, 10);
        CHECK(near(p, r_of(page), g_of(page), b_of(page), 6),
              "unparseable gradient paints no fill (page shows through)");
    }
}

int main(int argc, char **argv)
{
    const char *root = argc > 1 ? argv[1] : ".";
    check_linear(root);
    check_radial(root);
    check_fallback(root);
    printf("[grad] %d check(s), %d failure(s)\n", passes + fails, fails);
    return fails ? 1 : 0;
}