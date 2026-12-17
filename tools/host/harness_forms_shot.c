/*
 * Host screenshot: render the form fixture through the engine after driving it.
 *
 * argv[1] page html, argv[2] out.ppm, argv[3] stage (0 loaded, 1 typed, 2 select open)
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>

extern uint64_t kimi_test_forms_render(const char *html, unsigned long len, uint32_t *out,
                                       unsigned long cap, unsigned long stage);

#define W 480
#define H 800
static uint32_t g_fb[W * H];

int main(int argc, char **argv)
{
    if (argc < 4) {
        printf("[shot] usage: %s <page.html> <out.ppm> <stage>\n", argv[0]);
        return 2;
    }
    int fd = open(argv[1], O_RDONLY);
    if (fd < 0) {
        printf("[shot] cannot open %s\n", argv[1]);
        return 2;
    }
    static char page[1 << 20];
    ssize_t n = read(fd, page, sizeof(page));
    close(fd);
    if (n <= 0) {
        printf("[shot] empty page\n");
        return 2;
    }
    unsigned long stage = strtoul(argv[3], NULL, 10);
    uint64_t got = kimi_test_forms_render(page, (unsigned long)n, g_fb, sizeof(g_fb), stage);
    if (got == 0) {
        printf("[shot] render failed\n");
        return 1;
    }
    fd = open(argv[2], O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) {
        printf("[shot] cannot write %s\n", argv[2]);
        return 2;
    }
    char hdr[64];
    int hn = snprintf(hdr, sizeof(hdr), "P6\n%d %d\n255\n", W, H);
    write(fd, hdr, (size_t)hn);
    static uint8_t rgb[W * H * 3];
    for (int i = 0; i < W * H; i++) {
        uint32_t p = g_fb[i];
        rgb[i * 3 + 0] = (uint8_t)((p >> 16) & 0xff);
        rgb[i * 3 + 1] = (uint8_t)((p >> 8) & 0xff);
        rgb[i * 3 + 2] = (uint8_t)(p & 0xff);
    }
    write(fd, rgb, sizeof(rgb));
    close(fd);
    printf("[shot] stage=%lu wrote %s\n", stage, argv[2]);
    return 0;
}