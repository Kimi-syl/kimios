/* Host probe for the recents thumbnail cache: prints the bitmask and BSS. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

uint64_t kimi_test_recents_thumb(uint32_t *fb, int64_t w, int64_t h);
uint64_t kimi_recents_thumb_bytes(void);

/* The library's oauth path references the platform syscall bridge; this
 * harness is pure logic, so answer "not available" the way the other pure
 * harnesses do. kimi_host_fs.c is deliberately not linked here. */
long kimi_host_syscall(long nr, long a, long b, long c, long d, long e, long f) {
    (void)nr; (void)a; (void)b; (void)c; (void)d; (void)e; (void)f;
    return -38; /* -ENOSYS */
}

uint64_t kimi_host_cntpct(void) { return 0; }

int main(void) {
    const int64_t w = 480, h = 800;
    uint32_t *fb = calloc((size_t)(w * h), sizeof *fb);
    if (!fb) {
        puts("[recents_thumb] no framebuffer");
        return 2;
    }
    uint64_t bad = kimi_test_recents_thumb(fb, w, h);
    printf("[recents_thumb] bits=0x%llx %s bss=%llu bytes\n",
           (unsigned long long)bad, bad ? "FAIL" : "PASS",
           (unsigned long long)kimi_recents_thumb_bytes());
    free(fb);
    return bad ? 1 : 0;
}