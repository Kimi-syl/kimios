// Host harness for the Maps app (`user/kimi-gui/src/maps.rs`).
//
// Verifies the three things the Lead asked for without a device:
//   (a) the Web-Mercator projection at known points and its inverse,
//   (b) a synthetic 256x256 PNG decodes and blits at the requested offset,
//   (c) a pan with inertia settles to zero velocity and then stops moving.
// It also checks the tile URL and a tap -> pin coordinate round-trip, and
// dumps one rendering of the app UI to a PPM for eyeballing.
//
// Build (from the repo root, after the scratch lib is built — see
// tools/host/run_maps_probe.sh):
//   aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 \
//     -fno-link-libatomic -O2 -o $HOME/harness-out/maps_probe \
//     tools/host/harness_maps.c tools/host/rust_eh_stub.c $HOME/lib_maps.a \
//     -lpthread -lm -static
//   qemu-aarch64-static $HOME/harness-out/maps_probe
//
// Optional first argument: a section mask for bisecting a hang
// (1 = pure maths + URL + tap + inertia, 16 = PNG decode + blit).
// Optional PPM_DIR: where to write maps_probe.ppm.
//
// Expected: `[maps] bits=0xff`, `HARNESS_EXIT=0`.

#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_maps(void);
extern void kimi_test_maps_stage(uint64_t mask);
extern uint64_t kimi_test_maps_render(uint32_t *out, uint64_t cap);

// The host stubs the static library normally gets from the guest kernel.
uint32_t kimi_host_cntpct(void) { return 0; }
uint64_t kimi_host_syscall(uint64_t n, uint64_t a, uint64_t b, uint64_t c,
                           uint64_t d, uint64_t e, uint64_t f) {
    (void)n; (void)a; (void)b; (void)c; (void)d; (void)e; (void)f;
    return (uint64_t)-1;
}
uint32_t kimi_fs_root(const char *p) { (void)p; return 1; }
void kimiimg_on(unsigned id, int on) { (void)id; (void)on; }
void kimi_blob_free(unsigned id) { (void)id; }

#define W 480
#define H 800
static uint32_t fb[W * H];

static void dump_ppm(const char *dir) {
    static char path[512];
    snprintf(path, sizeof path, "%s/maps_probe.ppm", dir);
    FILE *f = fopen(path, "wb");
    if (!f) {
        printf("[maps] could not write %s\n", path);
        return;
    }
    fprintf(f, "P6\n%d %d\n255\n", W, H);
    for (int i = 0; i < W * H; i++) {
        unsigned char px[3] = {(unsigned char)((fb[i] >> 16) & 0xff),
                               (unsigned char)((fb[i] >> 8) & 0xff),
                               (unsigned char)(fb[i] & 0xff)};
        fwrite(px, 1, 3, f);
    }
    fclose(f);
    printf("[maps] wrote %s\n", path);
}

int main(int argc, char **argv) {
    uint64_t mask = argc > 1 ? (uint64_t)strtoull(argv[1], 0, 0) : 0xffu;
    kimi_test_maps_stage(mask);
    uint64_t bits = kimi_test_maps();
    printf("[maps] bits=0x%llx (want 0x%llx)\n", (unsigned long long)bits,
           (unsigned long long)mask);
    uint64_t n = kimi_test_maps_render(fb, W * H);
    printf("[maps] render bytes=%llu\n", (unsigned long long)n);
    const char *dir = getenv("PPM_DIR");
    if (dir && n) {
        dump_ppm(dir);
    }
    int ok = (bits & mask) == mask && n == W * H * 4;
    printf("HARNESS_EXIT=%d\n", ok ? 0 : 1);
    return ok ? 0 : 1;
}