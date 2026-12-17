/*
 * Host harness: CSS transitions.
 *
 * Drives the real Browser engine through a deterministic clock (the harness
 * answers SYS_UPTIME itself) and samples the 480x800 framebuffer at points
 * inside a running transition. Checks: background-colour interpolation goes
 * start -> mid -> end monotonically, the control box flips instantly, opacity
 * ramps over the page, delay holds the start value, an unsupported property
 * (width) never starts a timeline, cubic-bezier timing differs from linear,
 * retargeting mid-flight continues from the colour on screen, transform
 * timelines move the box without moving its laid-out sibling, and the
 * animations-off switch collapses everything to the end value.
 *
 * argv[1] disk root containing pages/transition_*.html (host filesystem)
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
extern uint64_t kimi_test_paint_shot(uint64_t out, uint64_t cap, int32_t cx, int32_t cy,
                                     int32_t cw, int32_t ch);
extern uint64_t kimi_test_set_class(uint64_t node, uint64_t class, uint64_t len);
extern uint64_t kimi_test_transition_active(void);
extern uint64_t kimi_test_transition_state(uint64_t node);
extern uint64_t kimi_test_transition_reset(void);
extern uint64_t kimi_test_set_animations(uint64_t on);
extern uint64_t kimi_test_tf_matrix(uint64_t node, uint64_t out);

/* Deterministic clock: SYS_UPTIME (20) returns the harness-controlled ms. All
 * other dispatches are refused, which is what a harness without a filesystem
 * bridge wants. */
static uint64_t g_now_ms = 1000;

uint64_t kimi_host_syscall(uint64_t n, uint64_t a, uint64_t b, uint64_t c, uint64_t d,
                           uint64_t e) {
    (void)a; (void)b; (void)c; (void)d; (void)e;
    if (n == 20) {
        return g_now_ms;
    }
    return (uint64_t)-1;
}

uint64_t kimi_host_cntpct(void) { return 0; }
void kimi_fs_root(const char *root) { (void)root; }

#define W 480
#define H 800
#define FRAG_FIELD 6
#define FRAG_NODE 0
#define FRAG_KIND 1
#define FRAG_X 2
#define FRAG_Y 3
#define FRAG_W 4
#define FRAG_H 5

static uint32_t fb[W * H];
static uint64_t frags[4096];
static int CX = 20;
static int CY = 156;
static int CW = 440;
static int CH = 504;

static int fails;
static int passes;

#define CHECK(cond, what)                                                          \
    do {                                                                           \
        if (cond) {                                                                \
            passes++;                                                              \
        } else {                                                                   \
            fails++;                                                               \
            printf("[transition] FAIL %s:%d %s\n", __func__, __LINE__, what);      \
        }                                                                          \
    } while (0)

static int load_page(const char *root, const char *name)
{
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s", root, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[transition] cannot open %s\n", path);
        return -1;
    }
    static char html[65536];
    size_t n = fread(html, 1, sizeof(html) - 1, f);
    fclose(f);
    html[n] = 0;
    memset(fb, 0, sizeof(fb));
    kimi_test_set_animations(1);
    uint64_t r = kimi_test_render_page((uint64_t)(uintptr_t)html, n, (uint64_t)(uintptr_t)root,
                                       (uint64_t)(uintptr_t)fb, sizeof(fb));
    if (r == 0) {
        printf("[transition] render failed: %s\n", name);
        return -1;
    }
    uint64_t rect[4] = {0, 0, 0, 0};
    /* Reports the byte count (32), not the field count. */
    if (kimi_test_content_rect(rect, sizeof(rect)) != 0) {
        CX = (int)rect[0];
        CY = (int)rect[1];
        CW = (int)rect[2] - CX;
        CH = (int)rect[3] - CY;
    }
    return 0;
}

/* Advance the timeline and paint the page with the real viewport clip.
 * Returns the packed (animations << 8 | repaint) word. */
static uint64_t shot(void)
{
    return kimi_test_paint_shot((uint64_t)(uintptr_t)fb, sizeof(fb), CX, CY, CW, CH);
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

static void set_class(const char *id, const char *cls)
{
    int32_t node = kimi_test_node_by_id(id, strlen(id));
    if (node >= 0) {
        kimi_test_set_class((uint64_t)node, (uint64_t)(uintptr_t)cls, strlen(cls));
    }
}

/* Advances the fake clock to `ms` (absolute) and paints. */
static uint64_t at(uint64_t ms)
{
    g_now_ms = ms;
    return shot();
}

/* ----------------------------------------------------- colour + opacity */

static void check_color(const char *root)
{
    if (load_page(root, "transition_color.html") < 0) {
        fails++;
        return;
    }
    kimi_test_transition_reset();
    g_now_ms = 5000;
    shot(); /* register the starting values, no transition yet */
    int ax, ay, aw, ah, bx, by, bw, bh, cx, cy, cw, ch, dx, dy, dw, dh;
    int nx, ny, nw, nh;
    CHECK(find_box("a", &ax, &ay, &aw, &ah), "box a laid out");
    CHECK(find_box("b", &bx, &by, &bw, &bh), "box b laid out");
    CHECK(find_box("c", &cx, &cy, &cw, &ch), "box c laid out");
    CHECK(find_box("d", &dx, &dy, &dw, &dh), "box d laid out");
    CHECK(find_box("next", &nx, &ny, &nw, &nh), "sibling next laid out");
    if (!(aw > 0 && ah > 0 && bw > 0 && bh > 0 && cw > 0 && ch > 0 && dw > 0 && dh > 0)) {
        return;
    }
    CHECK(near(px(ax + aw / 2, ay + ah / 2), 255, 0, 0, 8), "a starts red");
    CHECK(near(px(bx + bw / 2, by + bh / 2), 255, 0, 0, 8), "b starts red");

    const uint64_t t0 = 5000;
    /* `class` is replaced, not extended: keep the geometry class too. */
    set_class("a", "box on");
    set_class("b", "box on");
    set_class("c", "box on");
    set_class("d", "on");
    uint64_t s = at(t0);
    CHECK((s >> 8) >= 3, "three timelines started (colour, opacity, transform)");
    CHECK(near(px(ax + aw / 2, ay + ah / 2), 255, 0, 0, 8),
          "a still red on the frame the flip starts");
    CHECK(near(px(bx + bw / 2, by + bh / 2), 0, 0, 255, 8),
          "control b flips instantly");
    CHECK(near(px(dx + 3, dy + 3), 0, 192, 0, 10),
          "transform starts at the layout position");
    CHECK(near(px(dx + dw + 10, dy + 3), 255, 255, 255, 6),
          "transform has not slid on the first frame");

    s = at(t0 + 1000);
    CHECK((s >> 8) >= 3, "timelines still running at half time");
    CHECK(near(px(ax + aw / 2, ay + ah / 2), 128, 0, 128, 22), "a is half way at 50%");
    CHECK(r_of(px(cx + cw / 2, cy + ch / 2)) >= 120 &&
              r_of(px(cx + cw / 2, cy + ch / 2)) <= 146,
          "c opacity is ~0.6 at 50%");

    s = at(t0 + 2100);
    CHECK(near(px(ax + aw / 2, ay + ah / 2), 0, 0, 255, 10), "a ends blue");
    CHECK(near(px(bx + bw / 2, by + bh / 2), 0, 0, 255, 8), "control b still blue");
    CHECK(r_of(px(cx + cw / 2, cy + ch / 2)) >= 202 &&
              r_of(px(cx + cw / 2, cy + ch / 2)) <= 226,
          "c ends at opacity 0.2 over white");

    /* The laid-out sibling must not move: transforms are paint-only. */
    int nx2, ny2, nw2, nh2;
    CHECK(find_box("next", &nx2, &ny2, &nw2, &nh2) && nx2 == nx && ny2 == ny,
          "transformed box does not move its sibling");
    CHECK(near(px(dx + 2, dy + 2), 255, 255, 255, 6),
          "the transform's old spot is page background after the slide");
    int32_t mat[6] = {0, 0, 0, 0, 0, 0};
    uint64_t has = kimi_test_tf_matrix((uint64_t)kimi_test_node_by_id("d", 1),
                                       (uint64_t)(uintptr_t)mat);
    int e_dev = (int)(mat[4] / 1000);
    int want = dw * 100 / 60;
    CHECK(has == 1 && (e_dev - want) * (e_dev - want) <= 4 * 4,
          "translate(100px) lands at 100 CSS px * zoom");
    int tx = dx + e_dev + 2;
    CHECK(tx + 2 < CW && near(px(tx, dy + 2), 0, 192, 0, 10),
          "transformed box paints at the slid position");
}

/* ---------------------------------------------------------------- delay */

static void check_delay(const char *root)
{
    if (load_page(root, "transition_delay.html") < 0) {
        fails++;
        return;
    }
    kimi_test_transition_reset();
    g_now_ms = 8000;
    shot();
    int x, y, w, h;
    CHECK(find_box("a", &x, &y, &w, &h), "delay box laid out");
    if (!(w > 0 && h > 0)) {
        return;
    }
    const uint64_t t0 = 8000;
    set_class("a", "on");
    uint64_t s = at(t0);
    CHECK((s >> 8) == 1, "delay transition is counted as running");
    CHECK(near(px(x + w / 2, y + h / 2), 255, 0, 0, 8), "starts red");
    at(t0 + 500);
    CHECK(near(px(x + w / 2, y + h / 2), 255, 0, 0, 8), "delay holds red at 0.5s");
    at(t0 + 1500); /* 0.5s into the 2s ramp */
    CHECK(near(px(x + w / 2, y + h / 2), 191, 0, 64, 24), "25% into the ramp after 1s delay");
    at(t0 + 3200);
    CHECK(near(px(x + w / 2, y + h / 2), 0, 0, 255, 10), "ends blue after the delay");
}

/* ------------------------------------------------------------ fallbacks */

static void check_bad(const char *root)
{
    if (load_page(root, "transition_bad.html") < 0) {
        fails++;
        return;
    }
    kimi_test_transition_reset();
    g_now_ms = 11000;
    shot();
    int x, y, w, h;
    CHECK(find_box("a", &x, &y, &w, &h), "width box laid out");
    if (!(w > 0 && h > 0)) {
        return;
    }
    const uint64_t t0 = 11000;
    set_class("a", "on");
    uint64_t s = at(t0);
    CHECK((s >> 8) == 0, "transitioning width starts no timeline");
    int x2, y2, w2, h2;
    CHECK(find_box("a", &x2, &y2, &w2, &h2) && w2 > w, "width jumps instantly");
    (void)h2;

    int bx, by, bw, bh;
    CHECK(find_box("b", &bx, &by, &bw, &bh), "bezier box laid out");
    if (!(bw > 0 && bh > 0)) {
        return;
    }
    set_class("b", "on");
    s = at(t0);
    CHECK((s >> 8) == 1, "cubic-bezier transition runs");
    at(t0 + 400); /* 20% of the clock */
    uint32_t p = px(bx + bw / 2, by + bh / 2);
    CHECK(r_of(p) < 165, "cubic-bezier starts fast, unlike linear's 204 red");
    CHECK(r_of(p) > 0 && b_of(p) > 90, "cubic-bezier stays inside the ramp");
    at(t0 + 2100);
    CHECK(near(px(bx + bw / 2, by + bh / 2), 0, 0, 255, 10), "cubic-bezier ends blue");
}

/* -------------------------------------------------------- retargeting */

static void check_retarget(const char *root)
{
    if (load_page(root, "transition_retarget.html") < 0) {
        fails++;
        return;
    }
    kimi_test_transition_reset();
    g_now_ms = 14000;
    shot();
    int x, y, w, h;
    CHECK(find_box("a", &x, &y, &w, &h), "retarget box laid out");
    if (!(w > 0 && h > 0)) {
        return;
    }
    const uint64_t t0 = 14000;
    set_class("a", "one");
    at(t0);
    at(t0 + 1000);
    uint32_t mid = px(x + w / 2, y + h / 2);
    CHECK(near(mid, 128, 0, 128, 24), "half way to blue before the retarget");
    /* Flip to green mid-flight: the frame must continue from the colour on
     * screen rather than jumping back to red. */
    set_class("a", "two");
    uint32_t s0 = 0;
    at(t0 + 1000);
    s0 = px(x + w / 2, y + h / 2);
    CHECK(near(s0, 128, 0, 128, 26), "retarget frame keeps the on-screen colour");
    at(t0 + 1100); /* 100ms into the 2s ramp toward green */
    uint32_t p = px(x + w / 2, y + h / 2);
    CHECK(r_of(p) > 90 && g_of(p) < 80 && b_of(p) > 90,
          "retargeted ramp still moves from the purple mid-point");
    at(t0 + 3300);
    CHECK(near(px(x + w / 2, y + h / 2), 0, 255, 0, 10), "retarget ends green");
}

/* ------------------------------------------------------- animations off */

static void check_off(const char *root)
{
    if (load_page(root, "transition_color.html") < 0) {
        fails++;
        return;
    }
    kimi_test_transition_reset();
    kimi_test_set_animations(0);
    g_now_ms = 20000;
    shot();
    int ax, ay, aw, ah;
    CHECK(find_box("a", &ax, &ay, &aw, &ah), "box a laid out (animations off)");
    if (!(aw > 0 && ah > 0)) {
        return;
    }
    const uint64_t t0 = 20000;
    set_class("a", "box on");
    uint64_t s = at(t0);
    CHECK((s >> 8) == 0, "animations off starts no timeline");
    CHECK(near(px(ax + aw / 2, ay + ah / 2), 0, 0, 255, 8),
          "animations off lands on the target immediately");
    kimi_test_set_animations(1);
}

int main(int argc, char **argv)
{
    const char *root = argc > 1 ? argv[1] : ".";
    check_color(root);
    check_delay(root);
    check_bad(root);
    check_retarget(root);
    check_off(root);
    printf("[transition] %d check(s), %d failure(s)\n", passes + fails, fails);
    return fails ? 1 : 0;
}