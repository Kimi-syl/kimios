#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern unsigned long kimi_test_page_tap(const unsigned char *html, unsigned long len,
                                        int page_w, int page_h, int x, int y,
                                        unsigned long *out, unsigned long cap);
extern unsigned long kimi_test_viewport_zoom(const unsigned char *html, unsigned long len,
                                             int page_w, int page_h, unsigned ops,
                                             unsigned long *out, unsigned long cap);

static unsigned char *load(const char *path, unsigned long *n) {
    FILE *f = fopen(path, "rb");
    if (!f) { fprintf(stderr, "cannot open %s\n", path); exit(2); }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    unsigned char *b = malloc((size_t)sz + 1);
    if (!b || fread(b, 1, (size_t)sz, f) != (size_t)sz) { fprintf(stderr, "read\n"); exit(2); }
    fclose(f);
    *n = (unsigned long)sz;
    return b;
}

int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: %s page.html\n", argv[0]); return 2; }
    unsigned long n = 0;
    unsigned char *page = load(argv[1], &n);
    unsigned long out[8];

    /* Full-screen layout of the page at 480x800. */
    memset(out, 0, sizeof out);
    if (!kimi_test_viewport_zoom(page, n, 480, 800, 0, out, 8)) {
        printf("[zoommodel] FAIL probe\n");
        return 1;
    }
    printf("[zoommodel] load layout_w=%lu layout_h=%lu zoom=%lu full=%lu fit=%lu\n",
           out[0], out[1], out[2], out[3], out[4]);
    unsigned long base_zoom = out[2];
    unsigned long base_full = out[3];

    /* Tap an inert point near the bottom: should toggle the zoom, not scroll. */
    memset(out, 0, sizeof out);
    if (!kimi_test_page_tap(page, n, 480, 800, 240, 780, out, 8)) {
        printf("[zoommodel] FAIL tap probe\n");
        return 1;
    }
    printf("[zoommodel] tap@240,780 zoom_before=%lu zoom_after=%lu node=%lu scroll=%lu full=%lu\n",
           out[0], out[1], out[2], out[3], out[4]);
    int ok_toggle = (out[1] != out[0]);

    /* Tap again: two toggles must return to the starting presentation. */
    memset(out, 0, sizeof out);
    kimi_test_viewport_zoom(page, n, 480, 800, 16, out, 8);
    printf("[zoommodel] tap2 (double toggle) zoom=%lu full=%lu\n", out[2], out[3]);
    int ok_back = (out[2] == base_zoom && out[3] == base_full);

    printf("[zoommodel] %s\n", (ok_toggle && ok_back) ? "PASS" : "FAIL");
    return (ok_toggle && ok_back) ? 0 : 1;
}