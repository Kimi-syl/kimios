// Render the zoom probe page at two paint scales to PPM:
//   harness_zoom_shot <page.html> <out1000.ppm> <out449.ppm>
// so the host can diff the 1:1 text against the 0.45 text.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern unsigned long kimi_test_zoom_shot(const unsigned char *html, unsigned long len,
                                         unsigned int *out, unsigned long cap,
                                         unsigned int zoom);

static int write_ppm(const char *path, const unsigned int *px, int w, int h) {
    FILE *f = fopen(path, "wb");
    if (!f) return 0;
    fprintf(f, "P6\n%d %d\n255\n", w, h);
    for (int i = 0; i < w * h; i++) {
        unsigned int v = px[i];
        unsigned char rgb[3] = {(unsigned char)((v >> 16) & 0xff),
                                (unsigned char)((v >> 8) & 0xff),
                                (unsigned char)(v & 0xff)};
        fwrite(rgb, 1, 3, f);
    }
    fclose(f);
    return 1;
}

int main(int argc, char **argv) {
    if (argc < 4) {
        fprintf(stderr, "usage: %s <page.html> <out1000.ppm> <out449.ppm>\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 2;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    unsigned char *html = malloc((size_t)n + 1);
    if (!html || fread(html, 1, (size_t)n, f) != (size_t)n) return 2;
    fclose(f);
    const int W = 480, H = 800;
    unsigned int *px = malloc((size_t)W * H * 4);
    if (!px) return 2;
    unsigned int zooms[2] = {1000, 449};
    const char *paths[2] = {argv[2], argv[3]};
    for (int i = 0; i < 2; i++) {
        memset(px, 0, (size_t)W * H * 4);
        unsigned long rc = kimi_test_zoom_shot(html, (unsigned long)n, px,
                                               (unsigned long)W * H * 4, zooms[i]);
        if (rc == 0) {
            fprintf(stderr, "render failed at zoom %u\n", zooms[i]);
            return 1;
        }
        if (!write_ppm(paths[i], px, W, H)) return 1;
        printf("[zoom-shot] zoom=%u -> %s\n", zooms[i], paths[i]);
    }
    free(px);
    free(html);
    return 0;
}