// Host check for `position: fixed` / `position: sticky` and for painting
// `overflow: hidden/auto` children clipped to their box.
//
// The fixture is laid out at 440 CSS px and the harness renders the page at
// 1:1 (content rect 440x800), so every expected coordinate below is a layout
// coordinate. Fragment boxes from `kimi_test_frag_boxes` are layout px too:
// they are used to prove that fixed boxes leave the flow and that sticky
// boxes keep it, without depending on the pixel probes alone.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_scene_render(uint64_t html, uint64_t len, uint64_t out,
                                       uint64_t cap, int32_t scroll_y);
extern uint64_t kimi_test_frag_boxes(uint64_t *out, uint64_t max);
extern int32_t kimi_test_node_by_id(const char *id, unsigned long idlen);
extern uint64_t kimi_test_zoom_now(void);
extern uint64_t kimi_test_scene_info(uint64_t out, uint64_t cap);
extern uint64_t kimi_test_viewport(uint64_t html, uint64_t len, int32_t content_w,
                                   uint64_t *out, uint64_t cap);

extern int32_t kimi_host_cntpct(void);
extern uint64_t kimi_host_syscall(uint64_t n, uint64_t a, uint64_t b, uint64_t c,
                                  uint64_t d, uint64_t e, uint64_t f);
extern const char *kimi_fs_root(void);

// Link stubs for the host build.
int32_t kimi_host_cntpct(void) { return 100; }
uint64_t kimi_host_syscall(uint64_t n, uint64_t a, uint64_t b, uint64_t c,
                           uint64_t d, uint64_t e, uint64_t f) {
    (void)n; (void)a; (void)b; (void)c; (void)d; (void)e; (void)f;
    return (uint64_t)-1;
}
const char *kimi_fs_root(void) { return "/data/local/tmp/kimios"; }
void kimiimg_on(const char *line) { (void)line; }
void kimi_blob_free(uint64_t gen, int32_t blob) { (void)gen; (void)blob; }

#define W 480
#define H 800
// Content rect starts at 0,0 in this harness; page CSS px map 1:1.
static uint32_t fb[W * H];

#define CX 0
#define CY 0

static int fails;
static int checks;

static void check(int cond, const char *what) {
    checks++;
    if (!cond) {
        fails++;
        printf("FAIL %s\n", what);
    } else {
        printf("ok   %s\n", what);
    }
}

static uint32_t at(int x, int y) {
    if (x < 0 || y < 0 || x >= W || y >= H) {
        return 0xFFFFFFFFu;
    }
    return fb[y * W + x] & 0xFFFFFFu;
}

static char dumpdir[512];

static void ppm(const char *name) {
    char path[600];
    snprintf(path, sizeof(path), "%s/%s.ppm", dumpdir, name);
    FILE *f = fopen(path, "wb");
    if (!f) {
        return;
    }
    fprintf(f, "P6\n%d %d\n255\n", W, H);
    for (int i = 0; i < W * H; i++) {
        unsigned char rgb[3] = {(unsigned char)(fb[i] >> 16),
                                (unsigned char)(fb[i] >> 8),
                                (unsigned char)fb[i]};
        fwrite(rgb, 1, 3, f);
    }
    fclose(f);
}

// Render the fixture with the page scrolled to `scroll`; the framebuffer is
// cleared to a colour no part of the fixture uses.
static int scene(const char *page, uint64_t len, int scroll, int dump) {
    for (int i = 0; i < W * H; i++) {
        fb[i] = 0x00FFFFFFu;
    }
    if (!kimi_test_scene_render((uint64_t)(uintptr_t)page, len,
                                (uint64_t)(uintptr_t)fb, sizeof(fb), scroll)) {
        return 0;
    }
    if (dump) {
        char name[64];
        snprintf(name, sizeof(name), "fixed_sticky_s%d", scroll);
        ppm(name);
    }
    return 1;
}

// Layout box of the first background fragment of `id` (layout px).
static int frag_box(const char *id, int *bx, int *by, int *bw, int *bh) {
    int32_t node = kimi_test_node_by_id(id, (unsigned long)strlen(id));
    if (node < 0) {
        return 0;
    }
    static uint64_t boxes[8192];
    uint64_t n = kimi_test_frag_boxes(boxes, 8192);
    if (n == 0) {
        return 0;
    }
    for (uint64_t i = 0; i < n; i++) {
        uint64_t *q = boxes + i * 6;
        if ((int32_t)q[0] != node || (uint32_t)q[1] != 0) {
            continue;  // another node, or not a Bg fragment
        }
        if (bx) *bx = (int)(int32_t)q[2];
        if (by) *by = (int)(int32_t)q[3];
        if (bw) *bw = (int)(int32_t)q[4];
        if (bh) *bh = (int)(int32_t)q[5];
        return 1;
    }
    return 0;
}

static void dump_all(void) {
    static uint64_t boxes[8192];
    uint64_t n = kimi_test_frag_boxes(boxes, 8192);
    uint64_t cnt = n;
    if (cnt > 40) cnt = 40;
    printf("frags=%llu\n", (unsigned long long)n);
    for (uint64_t i = 0; i < cnt; i++) {
        uint64_t *q = boxes + i * 6;
        printf("  f%llu node=%lld kind=%llu %d,%d %dx%d\n",
               (unsigned long long)i, (long long)(int64_t)q[0],
               (unsigned long long)q[1], (int)(int32_t)q[2], (int)(int32_t)q[3],
               (int)(int32_t)q[4], (int)(int32_t)q[5]);
    }
}

static void dump_boxes(void) {
    static const char *ids[] = {"fixedhdr", "flowtop", "stickyhdr", "section",
                                "marker", "clipbox", "clipchild", "hiddenbox",
                                "hiddenchild", "afterclip"};
    for (unsigned i = 0; i < sizeof(ids) / sizeof(ids[0]); i++) {
        int bx = 0, by = 0, bw = 0, bh = 0;
        if (frag_box(ids[i], &bx, &by, &bw, &bh)) {
            printf("box %-12s %d,%d %dx%d\n", ids[i], bx, by, bw, bh);
        } else {
            printf("box %-12s MISSING\n", ids[i]);
        }
    }
}

int main(int argc, char **argv) {
    if (argc < 2) {
        printf("usage: %s page.html\n", argv[0]);
        return 2;
    }
    if (argc > 2 && strcmp(argv[2], "dump") == 0) {
        FILE *df = fopen(argv[1], "rb");
        char *dbuf = (char*)malloc(1 << 20);
        size_t dn = fread(dbuf, 1, 1 << 20, df);
        fclose(df);
        int sc = (argc > 3) ? atoi(argv[3]) : 0;
        if (scene(dbuf, dn, sc, 1)) {
            dump_all();
            for (int yy = 170; yy <= 230; yy++) printf("col1 y=%d %06x\n", yy, at(200, yy));
            printf("ok dump\n");
        }
        return 0;
    }
    const char *dir = getenv("PPM_DIR");
    if (dir && *dir) {
        snprintf(dumpdir, sizeof(dumpdir), "%s", dir);
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        printf("FAIL cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *page = malloc((size_t)n + 1);
    if (!page || fread(page, 1, (size_t)n, f) != (size_t)n) {
        fclose(f);
        printf("FAIL cannot read %s\n", argv[1]);
        return 2;
    }
    fclose(f);
    page[n] = 0;
    uint64_t len = (uint64_t)n;

    {
        uint64_t vp[2] = {0, 0};
        kimi_test_viewport((uint64_t)(uintptr_t)page, len, 440, vp, 2);
        printf("layout_w=%llu zoom=%llu\n", (unsigned long long)vp[0],
               (unsigned long long)vp[1]);
    }
    { uint64_t zn = kimi_test_zoom_now(); printf("engine layout_w=%llu zoom=%llu\n", (unsigned long long)(zn >> 32), (unsigned long long)(zn & 0xFFFFFFFFu)); }
    if (!scene(page, len, 0, 0)) {
        return 1;
    }

    if (0) {
        printf("FAIL scene render\n");
        return 2;
    }
    printf("frags_total=%llu\n", (unsigned long long)kimi_test_frag_boxes((uint64_t*)(void*)0, 0));
    dump_all();
    dump_boxes();

    int x, y, w, h;
    // 1. Layout: fixed leaves the flow, sticky keeps it.
    check(frag_box("fixedhdr", &x, &y, &w, &h), "fixed box exists");
    check(x == 0 && y == 0, "fixed box sits at the viewport origin");
    check(w == 440 && h == 30, "fixed box is 440x30");
    check(frag_box("flowtop", &x, &y, &w, &h), "flowtop box exists");
    check(y == 0, "fixed does not advance the flow (flowtop starts at 0)");
    check(frag_box("stickyhdr", &x, &y, &w, &h), "sticky box exists");
    check(y == 200 && h == 20, "sticky stays in the flow at y=200, h=20");
    check(frag_box("section", &x, &y, &w, &h), "section box exists");
    check(y == 200 && h == 600, "section starts at the flow position (y=200)");
    check(frag_box("marker", &x, &y, &w, &h), "marker box exists");
    check(y == 800, "marker follows the section (y=800)");

    // 2. Scroll 0: the fixed header paints over the top of the flow.
    check(scene(page, len, 0, 1), "scene at scroll 0");

    check(at(200, 10) == 0xC00000, "scroll 0: fixed header paints at y=10");
    check(at(200, 100) == 0x0000CC, "scroll 0: flow content below it is blue");
    check(at(200, 205) == 0x00A000, "scroll 0: sticky paints at its flow spot (y=205)");

    // 3. Scroll 400: fixed stays, the flow moves, sticky pins at top:40.
    check(scene(page, len, 400, 1), "scene at scroll 400");
    check(at(200, 10) == 0xC00000, "scroll 400: fixed header still at y=10");
    check(at(200, 25) == 0xC00000, "scroll 400: fixed header is 30 px tall");
    check(at(200, 35) != 0xC00000, "scroll 400: nothing below the fixed header");
    check(at(200, 45) == 0x00A000, "scroll 400: sticky header pinned at y=40..60");
    check(at(200, 70) != 0x00A000, "scroll 400: sticky header is only 20 px tall");
    check(at(200, 205) != 0x00A000, "scroll 400: sticky did not stay at its flow spot");
    check(at(200, 420) == 0x00AAFF, "scroll 400: the in-flow marker moved up with the page");

    // 4. Scroll 900: the sticky header leaves with its section.
    check(scene(page, len, 700, 1), "scene at scroll 700");

    check(at(200, 10) == 0xC00000, "scroll 700: fixed header still pinned");
    check(at(200, 45) == 0x00A000, "scroll 700: sticky still pinned at top:40");
    // 5. Scroll 760: the containing block has run out. The sticky's bottom
    //    edge must sit on the section's bottom (screen y 40) instead of the
    //    inset: it lands at y=20..40, i.e. it is no longer stuck at 40.
    check(scene(page, len, 760, 0), "scene at scroll 760");
    check(at(200, 30) == 0x00A000, "scroll 760: sticky rests on the section bottom");
    check(at(200, 30 + 20) != 0x00A000, "scroll 760: sticky stops at the section bottom");
    check(at(200, 10) == 0xC00000, "scroll 760: fixed header still pinned");

    // 5. Clipping: overflow:auto and overflow:hidden scissor their children.
    //    Page boxes: clipbox 840..900, hiddenbox 900..960, afterclip 960..1080.
    //    At scroll 760 they land at screen 80..140, 140..200 and 200..320.
    check(scene(page, len, 760, 0), "scene at scroll 760 (clipping)");
    check(at(50, 100) == 0xFF0000, "overflow:auto paints its child inside the box");
    check(at(200, 100) == 0xFFFFFF, "overflow:auto clips the child at the right edge");
    check(at(50, 139) == 0xFF0000, "overflow:auto paints the child down to its bottom edge");
    check(at(50, 160) == 0x009900, "overflow:hidden paints its child inside the box");
    check(at(200, 160) == 0xFFFFFF, "overflow:hidden clips the child at the right edge");
    check(at(50, 199) == 0x009900, "overflow:hidden paints the child down to its bottom edge");
    check(at(50, 210) == 0xFFFF00, "afterclip follows the boxes, not beside them");
    // The clip box's own background stays visible inside its padding box.
    check(at(2, 100) == 0xFFDDDD || at(2, 100) == 0xFF0000,
          "clipbox background or child at its left edge");

    printf("[fixed_sticky] %d passed, %d failed\n", checks - fails, fails);
    printf("HARNESS_EXIT=%d\n", fails == 0 ? 0 : 1);
    return fails == 0 ? 0 : 1;
}
















