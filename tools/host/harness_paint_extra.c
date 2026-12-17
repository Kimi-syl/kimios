/*
 * Host harness: paint extras.
 *
 * Renders tools/host/pages/paint_extras.html through the real Browser app and
 * samples the 480x800 framebuffer relative to each element's own layout box
 * (found through kimi_test_frag_boxes), so the checks do not depend on
 * hand-computed page coordinates.
 *
 * Covers: object-fit/object-position, background-size/repeat/position (incl.
 * `space` falling back to no-repeat), box-shadow (offset, blur, spread,
 * inset), opacity and text-decoration line-through/overline.
 *
 * argv[1] page html path (host filesystem)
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
extern unsigned long kimi_test_shadow_text(const char *id, unsigned long idlen,
                                           char *out, unsigned long cap);
extern unsigned long kimi_test_deco_bits(const char *id, unsigned long idlen);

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
/* Browser page viewport origin in the 480x800 logical framebuffer. Resolved at
 * run time from the app's own constants through kimi_test_content_rect, so a
 * chrome edit cannot leave these checks sampling the old geometry. */
static int CX = 20;
static int CY = 156;

static uint32_t fb[W * H];
static uint64_t frags[4096];

static int fails;
static int passes;

#define FRAG_FIELD 6
#define FRAG_NODE 0
#define FRAG_KIND 1
#define FRAG_X 2
#define FRAG_Y 3
#define FRAG_W 4
#define FRAG_H 5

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

static uint32_t at(int lx, int ly)
{
    int x = CX + lx;
    int y = CY + ly;
    if (x < 0 || y < 0 || x >= W || y >= H) {
        return 0;
    }
    return fb[y * W + x] & 0x00ffffff;
}

static int near(uint32_t got, uint32_t want, int tol)
{
    int dr = (int)((got >> 16) & 0xff) - (int)((want >> 16) & 0xff);
    int dg = (int)((got >> 8) & 0xff) - (int)((want >> 8) & 0xff);
    int db = (int)(got & 0xff) - (int)(want & 0xff);
    if (dr < 0) dr = -dr;
    if (dg < 0) dg = -dg;
    if (db < 0) db = -db;
    return dr <= tol && dg <= tol && db <= tol;
}

static void check(const char *name, int ok, const char *detail)
{
    if (ok) {
        passes++;
        printf("ok   %s\n", name);
    } else {
        fails++;
        printf("FAIL %s (%s)\n", name, detail);
    }
}

static void check_px(const char *name, int lx, int ly, uint32_t want, int tol)
{
    uint32_t got = at(lx, ly);
    char detail[96];
    snprintf(detail, sizeof detail, "at %d,%d got #%06x want #%06x+-%d", lx, ly, got, want, tol);
    check(name, near(got, want, tol), detail);
}

static void check_not_near(const char *name, int lx, int ly, uint32_t want, int tol)
{
    uint32_t got = at(lx, ly);
    char detail[96];
    snprintf(detail, sizeof detail, "at %d,%d got #%06x must differ from #%06x", lx, ly, got, want);
    check(name, !near(got, want, tol), detail);
}

/* Longest contiguous dark run in rows [row0,row1]; returns the row index
 * (relative to the box top) or -1 when no row reaches `need` dark pixels. */
static int best_dark_row(int x, int y, int w, int row0, int row1, int need) {
    int best_row = -1;
    int best = 0;
    for (int row = row0; row <= row1; row++) {
        int run = 0;
        int longest = 0;
        for (int i = 0; i < w; i++) {
            uint32_t c = at(x + i, y + row);
            if (((c >> 16) & 0xff) < 110 && ((c >> 8) & 0xff) < 110 && (c & 0xff) < 110) {
                run++;
                if (run > longest) {
                    longest = run;
                }
            } else {
                run = 0;
            }
        }
        if (longest > best) {
            best = longest;
            best_row = row;
        }
    }
    return best >= need ? best_row : -1;
}

static void check_dark_run(const char *name, int x0, int y0, int w, int y_from, int y_to,
                           int minimum)
{
    int best = 0;
    int best_y = -1;
    for (int y = y_from; y <= y_to; y++) {
        int n = 0;
        for (int x = 0; x < w; x++) {
            uint32_t c = at(x0 + x, y0 + y);
            int r = (int)((c >> 16) & 0xff);
            int g = (int)((c >> 8) & 0xff);
            int b = (int)(c & 0xff);
            if (r < 110 && g < 110 && b < 110) {
                n++;
            }
        }
        if (n > best) {
            best = n;
            best_y = y;
        }
    }
    char detail[96];
    snprintf(detail, sizeof detail, "best dark run %d px at row %d (need >= %d)", best, best_y,
             minimum);
    check(name, best >= minimum, detail);
}

int main(int argc, char **argv)
{
    if (argc < 2) {
        printf("[paint] usage: %s <page.html>\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        printf("[paint] cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *page = (char *)malloc((size_t)size + 1);
    if (!page || size <= 0) {
        printf("[paint] cannot read page\n");
        return 2;
    }
    if (fread(page, 1, (size_t)size, f) != (size_t)size) {
        printf("[paint] short read\n");
        return 2;
    }
    fclose(f);
    page[size] = 0;

    {
        uint64_t rect[4] = {0, 0, 0, 0};
        if (kimi_test_content_rect(rect, sizeof rect) == 32) {
            CX = (int)rect[0];
            CY = (int)rect[1];
            printf("[paint] viewport origin %d,%d\n", CX, CY);
        } else {
            printf("FAIL viewport probe returned no rect\n");
            fails++;
        }
    }

    static const char base[] = "file:///disk/preview.html";
    memset(fb, 0, sizeof fb);
    uint64_t wrote = kimi_test_render_page((uint64_t)(uintptr_t)page, (uint64_t)size,
                                           (uint64_t)(uintptr_t)base, (uint64_t)(uintptr_t)fb,
                                           sizeof(fb));
    free(page);
    if (wrote != sizeof(fb)) {
        printf("[paint] render failed (%llu)\n", (unsigned long long)wrote);
        return 2;
    }

    int x, y, w, h;

    const char *ppm = getenv("PAINT_PPM");
    if (ppm) {
        FILE *f = fopen(ppm, "wb");
        if (f) {
            fprintf(f, "P6\n%d %d\n255\n", W, H);
            for (int y = 0; y < H; y++) {
                for (int x = 0; x < W; x++) {
                    uint32_t c = fb[y * W + x];
                    unsigned char rgb[3];
                    rgb[0] = (unsigned char)((c >> 16) & 0xff);
                    rgb[1] = (unsigned char)((c >> 8) & 0xff);
                    rgb[2] = (unsigned char)(c & 0xff);
                    fwrite(rgb, 1, 3, f);
                }
            }
            fclose(f);
            printf("wrote %s\n", ppm);
        }
    }

    if (getenv("PAINT_DUMP")) {
        char text[256];
        static const char *shadow_ids[] = {"sh-plain", "sh-sheet", "sh-hex", "sh-named"};
        for (unsigned si = 0; si < 4; si++) {
            unsigned long n = kimi_test_shadow_text(shadow_ids[si], strlen(shadow_ids[si]),
                                                    text, sizeof text - 1);
            text[n] = 0;
            printf("shadow %-10s = \"%s\"\n", shadow_ids[si], text);
        }
        {
            int dx, dy, dw, dh;
            static const char *prof_ids[] = {"deco-control", "deco-over", "deco-line"};
            for (unsigned pi = 0; pi < 3; pi++) {
                if (!find_box(prof_ids[pi], &dx, &dy, &dw, &dh)) {
                    printf("profile %s MISSING\n", prof_ids[pi]);
                    continue;
                }
                printf("profile %s y=%d h=%d\n", prof_ids[pi], dy, dh);
                for (int row = 0; row < dh; row++) {
                    int n = 0;
                    for (int i = 0; i < dw; i++) {
                        uint32_t c = at(dx + i, dy + row);
                        if (((c >> 16) & 0xff) < 110 && ((c >> 8) & 0xff) < 110 &&
                            (c & 0xff) < 110) {
                            n++;
                        }
                    }
                    if (n > 0) {
                        printf("  row %2d %3d\n", row, n);
                    }
                    int light = 0;
                    for (int i = 0; i < dw; i++) {
                        uint32_t c = at(dx + i, dy + row);
                        if (c != 0xffffff) {
                            light++;
                        }
                    }
                    if (light > 0 && n == 0) {
                        printf("  row %2d nonwhite %3d\n", row, light);
                    }
                }
            }
        }
        {
            static const char *deco_ids[] = {"deco-line", "deco-over", "deco-control"};
            for (unsigned di = 0; di < 3; di++) {
                printf("deco %-12s deco=0x%lx underline=%lu deco_color=0x%lx\n", deco_ids[di],
                       kimi_test_deco_bits(deco_ids[di], strlen(deco_ids[di])) & 0x0f,
                       (kimi_test_deco_bits(deco_ids[di], strlen(deco_ids[di])) >> 4) & 1,
                       (kimi_test_deco_bits(deco_ids[di], strlen(deco_ids[di])) >> 8) & 0xffffffff);
            }
        }

        static const char *ids[] = {
            "fit-fill", "fit-contain", "fit-cover", "fit-none", "fit-pos", "fit-scaledown",
            "bg-cover", "bg-contain", "bg-repeat", "bg-repeatx", "bg-space", "bg-pos",
            "sh-plain", "sh-blur", "sh-spread", "sh-inset", "sh-hex", "sh-sheet", "sh-named",
            "op-box", "deco-line", "deco-over", "deco-control",
        };
        for (unsigned i = 0; i < sizeof(ids) / sizeof(ids[0]); i++) {
            if (find_box(ids[i], &x, &y, &w, &h)) {
                printf("box %-14s id=%-4d %d,%d %dx%d\n", ids[i],
                       kimi_test_node_by_id(ids[i], strlen(ids[i])), x, y, w, h);
            } else {
                printf("box %-14s MISSING\n", ids[i]);
            }
        }
    }

    /* object-fit ---------------------------------------------------------- */
    if (find_box("fit-fill", &x, &y, &w, &h)) {
        check_px("fit-fill stretches horizontally (left red)", x + 3, y + 50, 0xff0000, 40);
        check_px("fit-fill stretches horizontally (right blue)", x + w - 3, y + 50, 0x0000ff, 40);
        check_px("fit-fill stretches vertically (bottom red)", x + 3, y + h - 3, 0xff0000, 40);
    } else {
        check("fit-fill box found", 0, "no fragments");
    }
    if (find_box("fit-contain", &x, &y, &w, &h)) {
        check_px("fit-contain letterboxes top", x + w / 2, y + 5, 0xffffff, 12);
        check_px("fit-contain letterboxes bottom", x + w / 2, y + h - 5, 0xffffff, 12);
        check_px("fit-contain paints left half", x + 10, y + h / 2, 0xff0000, 40);
        check_px("fit-contain paints right half", x + w - 10, y + h / 2, 0x0000ff, 40);
    } else {
        check("fit-contain box found", 0, "no fragments");
    }
    if (find_box("fit-cover", &x, &y, &w, &h)) {
        check_px("fit-cover fills top-left", x + 2, y + 2, 0xff0000, 40);
        check_px("fit-cover fills top-right", x + w - 2, y + 2, 0x0000ff, 40);
    } else {
        check("fit-cover box found", 0, "no fragments");
    }
    if (find_box("fit-none", &x, &y, &w, &h)) {
        check_px("fit-none keeps intrinsic size (corner white)", x + 2, y + 2, 0xffffff, 12);
        check_px("fit-none paints centre-left", x + w / 2 - 10, y + h / 2, 0xff0000, 40);
    } else {
        check("fit-none box found", 0, "no fragments");
    }
    if (find_box("fit-pos", &x, &y, &w, &h)) {
        check_px("object-position 0 0 puts image top-left", x + 2, y + 2, 0xff0000, 40);
        check_px("object-position 0 0 leaves corner white", x + w - 2, y + h - 2, 0xffffff, 12);
    } else {
        check("fit-pos box found", 0, "no fragments");
    }
    if (find_box("fit-scaledown", &x, &y, &w, &h)) {
        check_px("scale-down shrinks 200x100 into 100x100 (top white)", x + w / 2, y + 5,
                 0xffffff, 12);
        check_px("scale-down paints letterboxed image", x + 10, y + h / 2, 0xff0000, 40);
    } else {
        check("fit-scaledown box found", 0, "no fragments");
    }

    /* background size / repeat / position --------------------------------- */
    if (find_box("bg-cover", &x, &y, &w, &h)) {
        check_px("bg cover fills the whole box", x + 5, y + h / 2, 0xff0000, 40);
        check_not_near("bg cover has no gap", x + w / 2, y + h - 2, 0xffffff, 12);
    } else {
        check("bg-cover box found", 0, "no fragments");
    }
    if (find_box("bg-contain", &x, &y, &w, &h)) {
        check_px("bg contain paints from top-left", x + 5, y + 2, 0xff0000, 40);
        check_px("bg contain leaves bottom empty", x + w / 2, y + h - 2, 0xffffff, 12);
    } else {
        check("bg-contain box found", 0, "no fragments");
    }
    if (find_box("bg-repeat", &x, &y, &w, &h)) {
        check_px("bg repeat tiles first tile", x + 5, y + 5, 0x00cc00, 40);
        check_px("bg repeat tiles across", x + w - 5, y + h - 5, 0x00cc00, 40);
    } else {
        check("bg-repeat box found", 0, "no fragments");
    }
    if (find_box("bg-repeatx", &x, &y, &w, &h)) {
        check_px("bg repeat-x tiles horizontally", x + w - 5, y + 5, 0x00cc00, 40);
        check_px("bg repeat-x leaves the second row empty", x + w / 2, y + h - 2, 0xffffff, 12);
    } else {
        check("bg-repeatx box found", 0, "no fragments");
    }
    if (find_box("bg-space", &x, &y, &w, &h)) {
        check_px("bg space paints one tile at the origin", x + 5, y + 5, 0x00cc00, 40);
        check_px("bg space does not tile (fallback no-repeat)", x + w - 5, y + h - 5, 0xffffff,
                 12);
    } else {
        check("bg-space box found", 0, "no fragments");
    }
    if (find_box("bg-pos", &x, &y, &w, &h)) {
        check_px("bg position right bottom puts red at the corner", x + w - 5, y + h - 5, 0xff0000,
                 40);
        check_px("bg position right bottom leaves top-left white", x + 5, y + 5, 0xffffff, 12);
    } else {
        check("bg-pos box found", 0, "no fragments");
    }

    /* box-shadow --------------------------------------------------------- */
    if (find_box("sh-plain", &x, &y, &w, &h)) {
        check_px("box-shadow offset paints right of the box", x + w + 4, y + h + 4, 0x0000ff, 60);
        check_px("box-shadow offset leaves top-left white", x - 4, y - 4, 0xffffff, 12);
    } else {
        check("sh-plain box found", 0, "no fragments");
    }
    if (find_box("sh-blur", &x, &y, &w, &h)) {
        uint32_t below = at(x + w / 2, y + h + 3);
        check("box-shadow blur darkens below the box",
              ((below >> 16) & 0xff) < 200 && ((below >> 8) & 0xff) < 200, "pixel too light");
    } else {
        check("sh-blur box found", 0, "no fragments");
    }
    if (find_box("sh-spread", &x, &y, &w, &h)) {
        check_px("box-shadow spread paints a green ring", x - 4, y + h / 2, 0x00ff00, 60);
        check_px("box-shadow does not paint inside the box", x + w / 2, y + h / 2, 0xf0f0f0, 20);
    } else {
        check("sh-spread box found", 0, "no fragments");
    }
    if (find_box("sh-inset", &x, &y, &w, &h)) {
        uint32_t edge = at(x + 2, y + h / 2);
        uint32_t centre = at(x + w / 2, y + h / 2);
        check("box-shadow inset darkens the edge",
              ((edge >> 16) & 0xff) < ((centre >> 16) & 0xff) - 10, "edge not darker");
    } else {
        check("sh-inset box found", 0, "no fragments");
    }

    if (find_box("sh-hex", &x, &y, &w, &h)) {
        check_px("box-shadow hex colour", x + w + 3, y + h + 3, 0x0000ff, 60);
    } else {
        check("sh-hex box found", 0, "no fragments");
    }
    if (find_box("sh-named", &x, &y, &w, &h)) {
        check_px("box-shadow named colour", x + w + 3, y + h + 3, 0xff0000, 60);
    } else {
        check("sh-named box found", 0, "no fragments");
    }
    if (find_box("sh-sheet", &x, &y, &w, &h)) {
        check_px("box-shadow rgb() from a stylesheet", x + w + 3, y + h + 3, 0x0000ff, 60);
    } else {
        check("sh-sheet box found", 0, "no fragments");
    }

    /* opacity ------------------------------------------------------------ */
    if (find_box("op-box", &x, &y, &w, &h)) {
        check_px("opacity 0.5 blends black over white to grey", x + w / 2, y + h / 2, 0x7f7f7f,
                 30);
    } else {
        check("op-box box found", 0, "no fragments");
    }

    /* text-decoration ---------------------------------------------------- */
    int over_row = -1;
    int line_row = -1;
    if (find_box("deco-line", &x, &y, &w, &h)) {
        line_row = best_dark_row(x, y, w, 8, 18, 10);
        check("line-through draws a mid row run", line_row >= 0, "no dark run");
    } else {
        check("deco-line box found", 0, "no fragments");
    }
    if (find_box("deco-over", &x, &y, &w, &h)) {
        over_row = best_dark_row(x, y, w, 0, 6, 10);
        check("overline draws a top row run", over_row >= 0, "no dark run");
    } else {
        check("deco-over box found", 0, "no fragments");
    }
    check("overline sits above line-through",
          over_row >= 0 && line_row >= 0 && over_row < line_row, "row order");
    if (find_box("deco-control", &x, &y, &w, &h)) {
        int best_mid = 0;
        int best_top = 0;
        int stems = 0;
        for (int row = 0; row <= 19; row++) {
            int n = 0;
            int run = 0;
            int longest = 0;
            for (int i = 0; i < w; i++) {
                uint32_t c = at(x + i, y + row);
                if (((c >> 16) & 0xff) < 110 && ((c >> 8) & 0xff) < 110 && (c & 0xff) < 110) {
                    n++;
                    run++;
                    if (run > longest) {
                        longest = run;
                    }
                } else {
                    run = 0;
                }
            }
            if (row <= 13 && n > best_top) {
                best_top = n;
            }
            if (row >= 12 && row <= 20 && n > best_mid) {
                best_mid = n;
            }
            if (row >= 11 && row <= 19 && n > stems) {
                stems = n;
            }
            (void)longest;
        }
        check("control text has no overline run", best_top < 10, "unexpected top row");
        check("control text has no line-through run", best_mid < 10, "unexpected mid row");
        int ink = 0;
        for (int row = 11; row <= 19; row++) {
            for (int i = 0; i < w; i++) {
                uint32_t c = at(x + i, y + row);
                if (((c >> 16) & 0xff) < 200 || ((c >> 8) & 0xff) < 200 || (c & 0xff) < 200) {
                    ink++;
                }
            }
        }
        check("control text is painted", stems >= 4 || ink >= 8, "no glyph stems");
    } else {
        check("deco-control box found", 0, "no fragments");
    }

    printf("[paint] %d passed, %d failed\n", passes, fails);
    return fails ? 1 : 0;
}