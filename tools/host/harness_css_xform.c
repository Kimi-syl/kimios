/*
 * Host harness: static CSS transforms (`transform` / `transform-origin`).
 *
 * Renders the tools/host/pages/xform_*.html fixtures through the real Browser
 * app and samples the 480x800 framebuffer. Every expectation is derived from
 * the element's own layout fragment rect (via kimi_test_frag_boxes), so the
 * checks do not hard-code page or chrome geometry:
 *
 *   translate: painted box = layout rect shifted by exactly translate() px
 *   scale:     painted box = twice the layout rect, same centre
 *   rotate:    a 40x20 box paints as 20x40 at the same centre (axis aligned)
 *   origin:    rotate(45deg) about 0 0 vs 50% 50% paint different corners
 *   bad:       unparsable transforms paint exactly at the layout rect
 *   siblings:  a transformed box never shifts the next sibling
 *
 * argv[1] pages directory (holding the xform_*.html fixtures)
 * Exit code 0 = all checks pass. Prints `[css_xform] N check(s), 0 failure(s)`.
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
extern uint64_t kimi_test_tf_text(uint16_t node, char *out, unsigned long cap);
extern uint64_t kimi_test_tf_counts(uint64_t *out, unsigned long cap);
/* Zoom of the fixture pages: they declare <meta name="viewport" content=
 * "width=440">, so the engine lays the page out at 440 CSS px and scales it
 * to the page content width. Expected device-pixel deltas are derived from
 * this instead of the viewport probe (which would drag in unrelated
 * kimi_test hooks from a codegen unit WIP agents are editing right now). */
#define FIXTURE_CSS_W 440

static long lround_div(long v, long d);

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
static int CX = 0;
static int CY = 0;
static int CXR = 480;
static int CYB = 700;

static uint32_t fb[W * H];
static uint64_t frags[4096];
static uint64_t frag_n;

static int fails;
static int total;

#define FRAG_FIELD 6
#define FRAG_NODE 0
#define FRAG_KIND 1
#define FRAG_X 2
#define FRAG_Y 3
#define FRAG_W 4
#define FRAG_H 5

static void check(const char *what, int ok, long got, long want)
{
    total++;
    if (!ok) {
        fails++;
        printf("[css_xform] FAIL %-34s got %ld want %ld\n", what, got, want);
    }
}

static unsigned char *slurp(const char *path, size_t *n)
{
    FILE *f = fopen(path, "rb");
    if (!f) {
        *n = 0;
        return NULL;
    }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz <= 0) {
        fclose(f);
        *n = 0;
        return NULL;
    }
    unsigned char *b = (unsigned char *)malloc((size_t)sz + 1);
    if (!b) {
        fclose(f);
        *n = 0;
        return NULL;
    }
    size_t got = fread(b, 1, (size_t)sz, f);
    fclose(f);
    b[got] = 0;
    *n = got;
    return b;
}

static int render(const char *path, unsigned long long *zoom)
{
    size_t n = 0;
    unsigned char *page = slurp(path, &n);
    if (!page) {
        printf("[css_xform] cannot read %s\n", path);
        fails++;
        return 0;
    }
    memset(fb, 0, sizeof fb);
    static const char base[] = "file:///disk/preview.html";
    uint64_t wrote = kimi_test_render_page((uint64_t)(uintptr_t)page, (uint64_t)n,
                                           (uint64_t)(uintptr_t)base,
                                           (uint64_t)(uintptr_t)fb, sizeof(fb));
    if (wrote != sizeof(fb)) {
        printf("[css_xform] render failed for %s (%llu)\n", path,
               (unsigned long long)wrote);
        free(page);
        fails++;
        return 0;
    }
    if (zoom) {
        int cw = CXR - CX;
        *zoom = 1000;
        if (cw > 0) {
            *zoom = (unsigned long long)lround_div(cw * 1000L, FIXTURE_CSS_W);
        }
    }
    free(page);
    frag_n = kimi_test_frag_boxes(frags, sizeof(frags) / sizeof(frags[0]));
    if (getenv("XFORM_DBG")) {
        uint64_t cnt[2] = {0, 0};
        if (kimi_test_tf_counts(cnt, 2) == 2) {
            printf("[css_xform] tf_offers=%llu tf_applied=%llu\n",
                   (unsigned long long)cnt[0], (unsigned long long)cnt[1]);
        }
        for (uint64_t i = 0; i < frag_n; i++) {
            const uint64_t *f = frags + i * FRAG_FIELD;
            if ((int)f[FRAG_KIND] != 0) {
                continue;
            }
            char t[256];
            unsigned long n2 = (unsigned long)kimi_test_tf_text((uint16_t)f[0], t, sizeof t);
            if (n2 == 0) {
                continue;
            }
            t[n2 < 255 ? n2 : 255] = 0;
            printf("[css_xform] tf node=%u text='%s'\n", (unsigned)f[0], t);
        }
    }
    return 1;
}

static int find_bg(const char *id, int *x, int *y, int *w, int *h)
{
    int32_t node = kimi_test_node_by_id(id, strlen(id));
    if (node < 0) {
        printf("[css_xform] no node #%s\n", id);
        return 0;
    }
    for (uint64_t i = 0; i < frag_n; i++) {
        const uint64_t *f = frags + i * FRAG_FIELD;
        if ((int32_t)f[FRAG_NODE] != node || (int)f[FRAG_KIND] != 0) {
            continue;
        }
        if ((int)f[FRAG_W] <= 0 || (int)f[FRAG_H] <= 0) {
            continue;
        }
        *x = (int)f[FRAG_X];
        *y = (int)f[FRAG_Y];
        *w = (int)f[FRAG_W];
        *h = (int)f[FRAG_H];
        return 1;
    }
    printf("[css_xform] no Bg frag for #%s\n", id);
    return 0;
}

static uint32_t pixel(int x, int y)
{
    if (x < 0 || y < 0 || x >= W || y >= H) {
        return 0;
    }
    return fb[y * W + x];
}

/* Bounding box of the pixels that are exactly `color` inside the content area. */
static int color_bbox(uint32_t color, int *x0, int *y0, int *x1, int *y1)
{
    int minx = 1 << 30, miny = 1 << 30, maxx = -1, maxy = -1;
    int ya = CY < 0 ? 0 : CY;
    int yb = CYB > H ? H : CYB;
    int xa = CX < 0 ? 0 : CX;
    int xb = CXR > W ? W : CXR;
    for (int y = ya; y < yb; y++) {
        for (int x = xa; x < xb; x++) {
            if ((pixel(x, y) & 0xffffffu) != (color & 0xffffffu)) {
                continue;
            }
            if (x < minx) minx = x;
            if (y < miny) miny = y;
            if (x > maxx) maxx = x;
            if (y > maxy) maxy = y;
        }
    }
    if (maxx < 0) {
        return 0;
    }
    *x0 = minx;
    *y0 = miny;
    *x1 = maxx + 1;
    *y1 = maxy + 1;
    return 1;
}

static long lround_div(long v, long d)
{
    return (v + d / 2) / d;
}

static int near(long a, long b)
{
    long d = a - b;
    return d >= -2 && d <= 2;
}

/* Frag rects are page-space device pixels; sampled pixels are framebuffer
 * pixels. These two helpers map the former to the latter through the page
 * content origin resolved from the app constants. */
#define PX2FBX(x) ((x) + CX)
#define PX2FBY(y) ((y) + CY)

static const uint32_t RED = 0xcc2222;
static const uint32_t BLUE = 0x2244cc;
static const uint32_t GREEN = 0x229933;

static void test_translate(const char *dir)
{
    char path[512];
    unsigned long long zoom = 1000;
    snprintf(path, sizeof path, "%s/xform_translate.html", dir);
    if (!render(path, &zoom)) {
        return;
    }
    int rx, ry, rw, rh, mx, my, mw, mh, nx, ny, nw, nh;
    if (!find_bg("ref", &rx, &ry, &rw, &rh) || !find_bg("mov", &mx, &my, &mw, &mh) ||
        !find_bg("next", &nx, &ny, &nw, &nh)) {
        fails++;
        return;
    }
    long dx = lround_div(20 * (long)zoom, 1000);
    long dy = lround_div(10 * (long)zoom, 1000);
    if (getenv("XFORM_DBG")) {
        printf("[css_xform] dbg origin=%d,%d zoom=%llu ref=%d,%d %dx%d mov=%d,%d %dx%d "
               "next=%d,%d %dx%d dx=%ld dy=%ld\n", CX, CY, zoom, rx, ry, rw, rh, mx, my, mw, mh,
               nx, ny, nw, nh, dx, dy);
    }

    /* Layout is untouched: same rect for the transformed and the reference box. */
    check("translate layout w", mw == rw, mw, rw);
    check("translate layout h", mh == rh, mh, rh);
    check("translate layout x", mx == rx, mx, rx);

    int px, py, px1, py1;
    int ok = color_bbox(BLUE, &px, &py, &px1, &py1);
    check("translate paints", ok, ok, 1);
    if (getenv("XFORM_DBG")) {
        printf("[css_xform] dbg blue bbox=%d,%d..%d,%d\n", px, py, px1, py1);
    }
    if (ok) {
        check("painted left = layout + dx", near(px, PX2FBX(mx + dx)), px, PX2FBX(mx + dx));
        check("painted top = layout + dy", near(py, PX2FBY(my + dy)), py, PX2FBY(my + dy));
        check("painted width unchanged", near(px1 - px, mw), px1 - px, mw);
        check("painted height unchanged", near(py1 - py, mh), py1 - py, mh);
    }

    int gx, gy, gx1, gy1;
    ok = color_bbox(GREEN, &gx, &gy, &gx1, &gy1);
    check("sibling paints", ok, ok, 1);
    if (ok) {
        check("sibling top unshifted", near(gy, PX2FBY(ny)), gy, PX2FBY(ny));
        check("sibling left unshifted", near(gx, PX2FBX(nx)), gx, PX2FBX(nx));
    }
}

static void test_scale(const char *dir)
{
    char path[512];
    snprintf(path, sizeof path, "%s/xform_scale.html", dir);
    if (!render(path, NULL)) {
        return;
    }
    int rx, ry, rw, rh, sx, sy, sw, sh, nx, ny, nw, nh;
    if (!find_bg("ref", &rx, &ry, &rw, &rh) || !find_bg("sc", &sx, &sy, &sw, &sh) ||
        !find_bg("next", &nx, &ny, &nw, &nh)) {
        fails++;
        return;
    }
    check("scale layout w", sw == rw, sw, rw);

    int px, py, px1, py1;
    int ok = color_bbox(BLUE, &px, &py, &px1, &py1);
    check("scale paints", ok, ok, 1);
    if (getenv("XFORM_DBG")) {
        printf("[css_xform] dbg scale ref=%d,%d %dx%d sc=%d,%d %dx%d bbox=%d,%d..%d,%d\n",
               rx, ry, rw, rh, sx, sy, sw, sh, px, py, px1, py1);
    }
    if (ok) {
        check("painted width = 2x layout", near(px1 - px, sw * 2), px1 - px, sw * 2);
        check("painted height = 2x layout", near(py1 - py, sh * 2), py1 - py, sh * 2);
        /* Default origin 50% 50%: the centre stays put. */
        long lcx = 2L * PX2FBX(sx) + sw;
        long lcy = 2L * PX2FBY(sy) + sh;
        check("painted centre x", near(px + px1, lcx), px + px1, lcx);
        check("painted centre y", near(py + py1, lcy), py + py1, lcy);
    }

    int gx, gy, gx1, gy1;
    ok = color_bbox(GREEN, &gx, &gy, &gx1, &gy1);
    check("sibling paints after scale", ok, ok, 1);
    if (ok) {
        check("sibling top unshifted by scale", near(gy, PX2FBY(ny)), gy, PX2FBY(ny));
    }
}

static void test_rotate(const char *dir)
{
    char path[512];
    snprintf(path, sizeof path, "%s/xform_rotate.html", dir);
    if (!render(path, NULL)) {
        return;
    }
    int rx, ry, rw, rh, qx, qy, qw, qh, nx, ny, nw, nh;
    if (!find_bg("ref", &rx, &ry, &rw, &rh) || !find_bg("rot", &qx, &qy, &qw, &qh) ||
        !find_bg("next", &nx, &ny, &nw, &nh)) {
        fails++;
        return;
    }
    check("rotate layout box unchanged", qw == rw && qh == rh, qw, rw);
    if (getenv("XFORM_DBG")) {
        printf("[css_xform] dbg rotate ref=%d,%d %dx%d rot=%d,%d %dx%d next=%d,%d\n",
               rx, ry, rw, rh, qx, qy, qw, qh, nx, ny);
    }

    int px, py, px1, py1;
    int ok = color_bbox(BLUE, &px, &py, &px1, &py1);
    check("rotate paints", ok, ok, 1);
    if (getenv("XFORM_DBG")) {
        printf("[css_xform] dbg rotate bbox ok=%d %d,%d..%d,%d pix(c)=%08x pix(l)=%08x\n",
               ok, px, py, px1, py1,
               pixel(PX2FBX(qx) + qw / 2, PX2FBY(qy) + qh / 2),
               pixel(PX2FBX(qx) + 2, PX2FBY(qy) + 2));
    }
    if (ok) {
        check("rotated 40x20 paints 20 wide", near(px1 - px, qh), px1 - px, qh);
        check("rotated 40x20 paints 40 high", near(py1 - py, qw), py1 - py, qw);
        /* Same centre as the layout box. */
        long lcx = 2L * PX2FBX(qx) + qw;
        long lcy = 2L * PX2FBY(qy) + qh;
        check("rotate centre x", near(px + px1, lcx), px + px1, lcx);
        check("rotate centre y", near(py + py1, lcy), py + py1, lcy);
    }

    int gx, gy, gx1, gy1;
    ok = color_bbox(GREEN, &gx, &gy, &gx1, &gy1);
    check("sibling paints after rotate", ok, ok, 1);
    if (ok) {
        check("sibling top unshifted by rotate", near(gy, PX2FBY(ny)), gy, PX2FBY(ny));
    }
}

static void test_origin(const char *dir)
{
    char path[512];
    snprintf(path, sizeof path, "%s/xform_origin.html", dir);
    if (!render(path, NULL)) {
        return;
    }
    int ax, ay, aw, ah, bx, by, bw, bh;
    if (!find_bg("o0", &ax, &ay, &aw, &ah) || !find_bg("o50", &bx, &by, &bw, &bh)) {
        fails++;
        return;
    }
    /* rotate(45deg) about 0 0 keeps the near corner of the box covered: the
     * diamond there satisfies |x| + |y| <= side/sqrt(2), so (5,5) is inside. */
    uint32_t org = pixel(PX2FBX(ax) + 5, PX2FBY(ay) + 5) & 0xffffffu;
    check("origin 0 0 covers near corner", org == RED, org, RED);
    /* About 50% 50% that point is outside the diamond (|5-32|+|5-32| > 46). */
    uint32_t cen = pixel(PX2FBX(bx) + 5, PX2FBY(by) + 5) & 0xffffffu;
    check("origin 50% 50% leaves near corner", cen != BLUE, cen, 0);
    /* About 50% 50% (60,40) is inside (27+8 < 46); about 0 0 it is not. */
    uint32_t far = pixel(PX2FBX(bx) + 60, PX2FBY(by) + 40) & 0xffffffu;
    check("origin 50% 50% covers far side", far == BLUE, far, BLUE);

    int px, py, px1, py1;
    int ok = color_bbox(RED, &px, &py, &px1, &py1);
    check("origin 0 0 paints", ok, ok, 1);
    if (ok) {
        /* A corner origin clips the diamond against the content edge: the
         * visible width is one half-diagonal (side * sqrt(2) / 2). */
        check("45deg bbox is a half diagonal", near(px1 - px, (aw * 7071L) / 10000L),
              px1 - px, (aw * 7071L) / 10000L);
        check("45deg keeps top-left", near(px, PX2FBX(ax)), px, PX2FBX(ax));
    }
}

static void test_bad(const char *dir)
{
    char path[512];
    snprintf(path, sizeof path, "%s/xform_bad.html", dir);
    if (!render(path, NULL)) {
        return;
    }
    int bx, by, bw, bh, cx, cy, cw, ch, nx, ny, nw, nh;
    if (!find_bg("bad", &bx, &by, &bw, &bh) || !find_bg("bad2", &cx, &cy, &cw, &ch) ||
        !find_bg("next", &nx, &ny, &nw, &nh)) {
        fails++;
        return;
    }
    int px, py, px1, py1;
    int ok = color_bbox(BLUE, &px, &py, &px1, &py1);
    check("bad transform paints", ok, ok, 1);
    if (ok) {
        check("bad transform left", near(px, PX2FBX(bx)), px, PX2FBX(bx));
        check("bad transform top", near(py, PX2FBY(by)), py, PX2FBY(by));
        check("bad transform width", near(px1 - px, bw), px1 - px, bw);
        check("bad transform height", near(py1 - py, bh), py1 - py, bh);
    }
    ok = color_bbox(RED, &px, &py, &px1, &py1);
    check("unknown unit paints", ok, ok, 1);
    if (ok) {
        check("unknown unit left", near(px, PX2FBX(cx)), px, PX2FBX(cx));
        check("unknown unit top", near(py, PX2FBY(cy)), py, PX2FBY(cy));
    }
    int gx, gy, gx1, gy1;
    ok = color_bbox(GREEN, &gx, &gy, &gx1, &gy1);
    check("sibling paints after bad", ok, ok, 1);
    if (ok) {
        check("sibling top unshifted by bad", near(gy, PX2FBY(ny)), gy, PX2FBY(ny));
    }
}

int main(int argc, char **argv)
{
    if (argc < 2) {
        printf("[css_xform] usage: %s <pages-dir>\n", argv[0]);
        return 2;
    }
    {
        uint64_t rect[4] = {0, 0, 0, 0};
        if (kimi_test_content_rect(rect, sizeof rect) == 32) {
            CX = (int)rect[0];
            CY = (int)rect[1];
            CXR = (int)rect[2];
            CYB = (int)rect[3];
        }
    }

    test_translate(argv[1]);
    test_scale(argv[1]);
    test_rotate(argv[1]);
    test_origin(argv[1]);
    test_bad(argv[1]);

    printf("[css_xform] %d check(s), %d failure(s)\n", total, fails);
    printf("[css_xform] %s\n", fails == 0 ? "PASS" : "FAIL");
    return fails == 0 ? 0 : 1;
}