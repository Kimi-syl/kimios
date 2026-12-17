/* Host harness: virtual layout viewport derivation.
 *
 * The engine lays a page out at `layout_w` CSS px and paints it scaled by
 * `zoom` per mille. Pages without a viewport meta use the mobile-browser
 * default of 980 CSS px scaled to the screen. `width=device-width` pages are
 * laid out at the mobile viewport width (340 CSS px on a 440-480 px screen,
 * matching the 320-350 CSS px a real phone reports), so their default zoom is
 * above 100%. An explicit pixel width pins the layout width, and
 * `initial-scale` pins the zoom.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

unsigned long long kimi_test_viewport(const unsigned char *html, unsigned long len,
                                      int content_w, unsigned long long *out,
                                      unsigned long cap);

static int failures = 0;

static unsigned char *slurp(const char *path, size_t *n) {
    FILE *f = fopen(path, "rb");
    if (!f) { *n = 0; return NULL; }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz < 0) { fclose(f); *n = 0; return NULL; }
    unsigned char *b = (unsigned char *)malloc((size_t)sz + 1);
    if (!b) { fclose(f); *n = 0; return NULL; }
    size_t got = fread(b, 1, (size_t)sz, f);
    fclose(f);
    b[got] = 0;
    *n = got;
    return b;
}

static void check(const char *label, const unsigned char *src, size_t n,
                  unsigned long long want_w, unsigned long long want_zoom) {
    unsigned long long out[2] = {0, 0};
    unsigned long long ok = kimi_test_viewport(src, n, 440, out, 2);
    int good = ok == 1 && out[0] == want_w && out[1] == want_zoom;
    if (!good) failures++;
    printf("[viewport] %-26s layout_w=%llu zoom=%llu (want %llu/%llu) %s\n",
           label, out[0], out[1], want_w, want_zoom, good ? "ok" : "FAIL");
}

int main(int argc, char **argv) {
    int i;
    for (i = 1; i < argc; i++) {
        size_t n = 0;
        unsigned char *b = slurp(argv[i], &n);
        if (!b) { printf("[viewport] %s: read failed\n", argv[i]); failures++; continue; }
        if (strstr(argv[i], "viewport_none")) check("no meta (fixture)", b, n, 980, 449);
        else if (strstr(argv[i], "viewport_device")) check("width=device-width", b, n, 340, 1294);
        else if (strstr(argv[i], "viewport_fixed")) check("width=1280", b, n, 1280, 343);
        else check(argv[i], b, n, 0, 0);
        free(b);
    }
    /* Synthetic declarations straight from the contract. */
    check("no meta (inline)", (const unsigned char *)"<html><body>x</body></html>", 30, 980, 449);
    check("width=device-width (inline)",
          (const unsigned char *)"<meta name=viewport content=\"width=device-width, initial-scale=1\">",
          65, 340, 1294);
    check("width=1280 (inline)",
          (const unsigned char *)"<meta name=\"viewport\" content=\"width=1280\">", 46, 1280, 343);
    check("initial-scale=0.5 (inline)",
          (const unsigned char *)"<meta name=viewport content=\"initial-scale=0.5\">", 52, 980, 500);
    printf("[viewport] %s (%d failure(s))\n", failures ? "FAIL" : "PASS", failures);
    return failures ? 1 : 0;
}
