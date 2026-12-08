/* srcset / sizes candidate selection, checked through the same entry point
 * the engine will call (image::pick_srcset).
 *
 * Pure logic: no filesystem or network, so this harness links only the Rust
 * library. Returns 0 when every case matches and 1 otherwise.
 */

#include <stdint.h>
#include <stdio.h>
#include <string.h>

int32_t kimi_test_srcset(const char *srcset, uint64_t srcset_len,
                         const char *sizes, uint64_t sizes_len,
                         uint32_t box_w, uint32_t viewport_w,
                         char *out, uint64_t out_len);

static int failures;

/* The Rust library calls a few host bridges unconditionally; a pure-logic
 * harness only has to satisfy the linker. */
uint64_t kimi_host_cntpct(void) { return 0; }

uint64_t kimi_host_syscall(uint64_t n, uint64_t a0, uint64_t a1, uint64_t a2,
                           uint64_t a3, uint64_t a4) {
    (void)n; (void)a0; (void)a1; (void)a2; (void)a3; (void)a4;
    return (uint64_t)-1;
}

static void case_expect(const char *what, const char *srcset,
                        const char *sizes, uint32_t box_w, uint32_t vp_w,
                        int32_t want, const char *want_url) {
    char url[256];
    memset(url, 0, sizeof url);
    int32_t got = kimi_test_srcset(srcset, (uint64_t)strlen(srcset), sizes,
                                   (uint64_t)strlen(sizes), box_w, vp_w, url,
                                   sizeof url);
    int ok = got == want;
    if (ok && want_url != 0) {
        ok = strcmp(url, want_url) == 0;
    }
    if (ok) {
        printf("PASS  %-42s picked %d %s\n", what, (int)got,
               want_url ? want_url : "");
    } else {
        printf("FAIL  %-42s wanted %d %s, got %d %s\n", what, (int)want,
               want_url ? want_url : "", (int)got, url);
        failures++;
    }
}

int main(void) {
    case_expect("320w for a 300px box", "small.jpg 320w, big.jpg 640w", "", 300,
                480, 320, "small.jpg");
    case_expect("largest when nothing covers", "a.jpg 100w, b.jpg 200w", "",
                400, 480, 200, "b.jpg");
    case_expect("sizes 50vw of 800", "a.jpg 320w, b.jpg 480w, c.jpg 800w",
                "(max-width: 600px) 100vw, 50vw", 200, 800, 480, "b.jpg");
    case_expect("sizes max-width branch",
                "a.jpg 320w, b.jpg 640w",
                "(max-width: 600px) 200px, 50vw", 200, 480, 320, "a.jpg");
    case_expect("1x descriptor uses the box width", "a.jpg 1x, b.jpg 2x", "",
                150, 480, 150, "a.jpg");
    case_expect("comma inside a URL",
                "https://cdn/x,a.jpg 200w, https://cdn/y.jpg 400w", "", 300,
                480, 400, "https://cdn/y.jpg");
    case_expect("empty srcset", "   ", "", 100, 480, -1, 0);
    case_expect("100vw equals the viewport", "a.jpg 480w, b.jpg 960w", "100vw",
                200, 480, 480, "a.jpg");

    if (failures != 0) {
        printf("FAILED: %d srcset case(s)\n", failures);
        return 1;
    }
    printf("srcset: 8 cases, 0 failed\n");
    return 0;
}