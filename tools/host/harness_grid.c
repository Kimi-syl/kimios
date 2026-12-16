/*
 * Host harness: CSS Grid.
 *
 * Renders the grid fixtures through the real Browser app and checks the
 * geometry the layout pass hands to paint: exact track positions, row
 * heights, row-major auto placement, separate row/column gaps, nested grid
 * offsets and the flow position of the next block after the container. Each
 * cell background is also sampled so a frag that is in the right place but
 * painted nowhere is still a failure.
 *
 * Fixtures (all use `<meta viewport content="width=480">`, so at this content
 * width one CSS px is one framebuffer px):
 *   grid_two.html      fixed tracks, explicit px row tracks, 10 px gap
 *   grid_fr.html       1fr 2fr tracks, 12 px gap
 *   grid_autoflow.html repeat(3, 1fr), column-gap 10, row-gap 20, 7 items
 *   grid_nested.html   outer 200px/1fr grid with an inner 1fr/1fr grid
 *   grid_mdn.html      sidebar+content shell with a spanning header and a
 *                      repeat(3, 1fr) card grid inside the content cell
 *
 * argv[1] pages directory (host filesystem)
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

static int CX = 0;
static int CY = 148;

static uint32_t fb[W * H];
static uint64_t frags[4096];

static int passes;
static int fails;

#define FRAG_FIELD 6
#define FRAG_NODE 0
#define FRAG_KIND 1
#define FRAG_X 2
#define FRAG_Y 3
#define FRAG_W 4
#define FRAG_H 5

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

/* First background frag of a node id (grid cells have no border / padding, so
 * its border box is the cell rect the layout pass placed). */
static int box_of(const char *id, int *x, int *y, int *w, int *h)
{
    int32_t node = kimi_test_node_by_id(id, (unsigned long)strlen(id));
    if (node < 0) {
        return 0;
    }
    uint64_t n = kimi_test_frag_boxes(frags, sizeof(frags) / sizeof(frags[0]));
    for (uint64_t i = 0; i < n; i++) {
        const uint64_t *f = frags + i * FRAG_FIELD;
        if ((int32_t)f[FRAG_NODE] != node || f[FRAG_KIND] != 0) {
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

static void check_box(const char *page, const char *id, int ex, int ey, int ew, int eh)
{
    char name[96];
    char detail[128];
    int x = 0, y = 0, w = 0, h = 0;
    snprintf(name, sizeof name, "%s %s rect", page, id);
    if (!box_of(id, &x, &y, &w, &h)) {
        snprintf(detail, sizeof detail, "no background frag for #%s", id);
        check(name, 0, detail);
        return;
    }
    snprintf(detail, sizeof detail, "got %d,%d %dx%d want %d,%d %dx%d", x, y, w, h, ex, ey, ew, eh);
    check(name, x == ex && y == ey && w == ew && h == eh, detail);
}

static void check_px(const char *page, const char *id, int lx, int ly, uint32_t want, int tol)
{
    char name[96];
    char detail[112];
    uint32_t got = at(lx, ly);
    snprintf(name, sizeof name, "%s %s px", page, id);
    snprintf(detail, sizeof detail, "at %d,%d got #%06x want #%06x", lx, ly, got, want);
    check(name, near(got, want, tol), detail);
}

/* Sample the middle of a cell from its own frag rect. */
static void check_cell_px(const char *page, const char *id, uint32_t want)
{
    int x = 0, y = 0, w = 0, h = 0;
    char name[96];
    char detail[112];
    snprintf(name, sizeof name, "%s %s fill", page, id);
    if (!box_of(id, &x, &y, &w, &h)) {
        check(name, 0, "no box");
        return;
    }
    uint32_t got = at(x + w / 2, y + h / 2);
    snprintf(detail, sizeof detail, "at %d,%d got #%06x want #%06x", x + w / 2, y + h / 2, got, want);
    check(name, near(got, want, 8), detail);
}

static long read_file(const char *path, char **out)
{
    FILE *f = fopen(path, "rb");
    char *buf;
    long size;
    if (!f) {
        return -1;
    }
    fseek(f, 0, SEEK_END);
    size = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (size <= 0) {
        fclose(f);
        return -1;
    }
    buf = (char *)malloc((size_t)size);
    if (!buf || fread(buf, 1, (size_t)size, f) != (size_t)size) {
        free(buf);
        fclose(f);
        return -1;
    }
    fclose(f);
    *out = buf;
    return size;
}

static int render(const char *dir, const char *file)
{
    char path[512];
    char *page = NULL;
    long size;
    static const char base[] = "file:///disk/preview.html";
    snprintf(path, sizeof path, "%s/%s", dir, file);
    size = read_file(path, &page);
    if (size <= 0) {
        printf("FAIL cannot read %s\n", path);
        fails++;
        return 0;
    }
    memset(fb, 0, sizeof fb);
    uint64_t wrote = kimi_test_render_page((uint64_t)(uintptr_t)page, (uint64_t)size,
                                           (uint64_t)(uintptr_t)base, (uint64_t)(uintptr_t)fb,
                                           sizeof(fb));
    free(page);
    if (wrote != sizeof(fb)) {
        printf("FAIL render %s (%llu)\n", file, (unsigned long long)wrote);
        fails++;
        return 0;
    }
    return 1;
}

static void page_two(const char *dir)
{
    if (!render(dir, "grid_two.html")) {
        return;
    }
    check_box("two", "a", 0, 0, 140, 30);
    check_box("two", "b", 150, 0, 200, 30);
    check_box("two", "c", 0, 50, 140, 30);
    check_box("two", "d", 150, 50, 200, 30);
    check_box("two", "after", 0, 120, 480, 10);
    check_cell_px("two", "a", 0xcc2222);
    check_cell_px("two", "b", 0x2255cc);
    check_cell_px("two", "c", 0x229933);
    check_cell_px("two", "d", 0xdd9922);
}

static void page_fr(const char *dir)
{
    if (!render(dir, "grid_fr.html")) {
        return;
    }
    check_box("fr", "a", 0, 0, 156, 50);
    check_box("fr", "b", 168, 0, 312, 50);
    check_box("fr", "c", 0, 62, 156, 50);
    check_box("fr", "d", 168, 62, 312, 50);
    check_cell_px("fr", "a", 0xcc2222);
    check_cell_px("fr", "b", 0x2255cc);
    check_cell_px("fr", "c", 0x229933);
    check_cell_px("fr", "d", 0xdd9922);
}

static void page_autoflow(const char *dir)
{
    if (!render(dir, "grid_autoflow.html")) {
        return;
    }
    check_box("auto", "a", 0, 0, 153, 30);
    check_box("auto", "b", 163, 0, 153, 50);
    check_box("auto", "c", 326, 0, 154, 30);
    check_box("auto", "d", 0, 70, 153, 40);
    check_box("auto", "e", 163, 70, 153, 20);
    check_box("auto", "f", 326, 70, 154, 30);
    check_box("auto", "g", 0, 130, 153, 25);
    check_box("auto", "after", 0, 155, 480, 10);
    check_cell_px("auto", "a", 0xcc2222);
    check_cell_px("auto", "b", 0x2255cc);
    check_cell_px("auto", "d", 0xdd9922);
    check_cell_px("auto", "g", 0x888888);
}

static void page_nested(const char *dir)
{
    if (!render(dir, "grid_nested.html")) {
        return;
    }
    check_box("nested", "p", 0, 0, 200, 60);
    check_box("nested", "i1", 208, 0, 132, 40);
    check_box("nested", "i2", 348, 0, 132, 40);
    check_box("nested", "after", 0, 60, 480, 10);
    check_cell_px("nested", "p", 0xcc2222);
    check_cell_px("nested", "i1", 0x2255cc);
    check_cell_px("nested", "i2", 0x229933);
}

static void page_mdn(const char *dir)
{
    if (!render(dir, "grid_mdn.html")) {
        return;
    }
    check_box("mdn", "hdr", 0, 0, 480, 40);
    check_box("mdn", "main", 162, 52, 318, 60);
    check_box("mdn", "c1", 162, 52, 100, 60);
    check_box("mdn", "c2", 270, 52, 100, 60);
    check_box("mdn", "c3", 378, 52, 102, 60);
    check_cell_px("mdn", "hdr", 0x202124);
    check_cell_px("mdn", "c1", 0xcccccc);
    check_cell_px("mdn", "c3", 0xcccccc);
}

int main(int argc, char **argv)
{
    if (argc < 2) {
        printf("[grid] usage: %s <pages-dir>\n", argv[0]);
        return 2;
    }
    {
        uint64_t rect[4] = {0, 0, 0, 0};
        if (kimi_test_content_rect(rect, sizeof rect) == 32) {
            CX = (int)rect[0];
            CY = (int)rect[1];
            printf("[grid] viewport origin %d,%d\n", CX, CY);
        } else {
            printf("FAIL viewport probe returned no rect\n");
            fails++;
        }
    }
    page_two(argv[1]);
    page_fr(argv[1]);
    page_autoflow(argv[1]);
    page_nested(argv[1]);
    page_mdn(argv[1]);
    printf("[grid] %d check(s), %d failure(s)\n", passes, fails);
    return fails ? 1 : 0;
}