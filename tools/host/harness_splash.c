// Splash art reviewer: drives the host-only `kimi_test_splash` hook so the
// launch screen can be inspected without building an APK. It paints one frame
// at the requested clock position and writes the 480x800 0xRRGGBBAA words to
// the path given as the second argument (tools/host/splash2png.py turns that
// into a PNG).
//
// usage: harness_splash <ms> <out.rgba>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

extern uint64_t kimi_test_splash(uint64_t ms);
extern uint64_t kimi_test_splash_pixels(void);

int main(int argc, char **argv) {
    uint64_t ms = argc > 1 ? (uint64_t)strtoull(argv[1], 0, 10) : 0;
    const char *out = argc > 2 ? argv[2] : "/tmp/splash.rgba";
    if (kimi_test_splash(ms) != 1) {
        printf("FAIL splash at %llu ms\n", (unsigned long long)ms);
        return 1;
    }
    const void *px = (const void *)(uintptr_t)kimi_test_splash_pixels();
    FILE *f = fopen(out, "wb");
    if (!f) {
        printf("FAIL open %s\n", out);
        return 1;
    }
    size_t n = fwrite(px, 4, 480 * 800, f);
    fclose(f);
    if (n != 480u * 800u) {
        printf("FAIL short write %zu\n", n);
        return 1;
    }
    printf("PASS splash at %llu ms -> %s\n", (unsigned long long)ms, out);
    return 0;
}