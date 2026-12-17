// Host harness for the paint-zoom contract (see kimi_test_zoom in
// user/kimi-gui/src/web/engine.rs).
//
// Usage: harness_zoom <zoom_probe.html>
// Prints the report and exits non-zero unless all checks pass:
//   1 loaded, 2 fragment width scaled, 4 page height scaled,
//   8 both taps hit the same link, 16 tap at x=200 hits at 449,
//   32 field hit test resolves at 449, 64 max_scroll scales.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern unsigned long kimi_test_zoom(const unsigned char *html, unsigned long len,
                                    unsigned char *out, unsigned long cap);

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <page.html>\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        fprintf(stderr, "cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    unsigned char *buf = malloc((size_t)n + 1);
    if (!buf || fread(buf, 1, (size_t)n, f) != (size_t)n) {
        fprintf(stderr, "read failed\n");
        return 2;
    }
    fclose(f);
    unsigned char rep[768];
    memset(rep, 0, sizeof rep);
    unsigned long rc = kimi_test_zoom(buf, (unsigned long)n, rep, sizeof rep);
    free(buf);
    printf("[zoom] %s\n", rep);
    unsigned long bits = 0;
    char *p = strstr((char *)rep, "bit=");
    if (p) bits = strtoul(p + 4, NULL, 10);
    unsigned long want = 127;
    if (rc == 0 || (bits & want) != want) {
        printf("[zoom] FAIL bits=0x%lx want=0x%lx\n", bits, want);
        return 1;
    }
    printf("[zoom] ok bits=0x%lx\n", bits);
    return 0;
}