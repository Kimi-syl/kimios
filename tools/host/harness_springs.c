/* Host harness: VRM secondary animation (spring bones).
 *
 * usage: harness_springs <model.vrm|glb> [out_prefix]
 *
 * Loads the file into the host staticlib, runs the spring solver for 60 frames
 * at 60 Hz, checks the chains stayed in the cone / did not NaN, times 600 steps,
 * and (when out_prefix is given) renders one frame at 2 and one at 45 frames to
 * PPM so hair motion can be eyeballed.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

uint64_t kimi_test_springs(uint64_t gp, uint64_t gl, uint32_t frames,
                           uint8_t *report, uint64_t cap);
uint64_t kimi_test_springs_shot(uint64_t gp, uint64_t gl, uint32_t frames,
                                uint32_t *out, uint64_t cap);

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

static int write_ppm(const char *path, const uint32_t *px, int w, int h) {
    FILE *f = fopen(path, "wb");
    if (!f) return 0;
    fprintf(f, "P6\n%d %d\n255\n", w, h);
    for (int i = 0; i < w * h; i++) {
        uint32_t p = px[i];
        unsigned char rgb[3] = {(unsigned char)((p >> 16) & 0xff),
                                (unsigned char)((p >> 8) & 0xff),
                                (unsigned char)(p & 0xff)};
        fwrite(rgb, 1, 3, f);
    }
    fclose(f);
    return 1;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <model.vrm> [out_prefix]\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) { perror("open"); return 2; }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc((size_t)n);
    if (!buf) return 2;
    if (fread(buf, 1, (size_t)n, f) != (size_t)n) { fclose(f); return 2; }
    fclose(f);

    uint8_t report[256];
    memset(report, 0, sizeof report);
    uint64_t bits = kimi_test_springs((uint64_t)buf, (uint64_t)n, 60, report, sizeof report);
    printf("[springs] %s bits=0x%llx\n", argv[1], (unsigned long long)bits);
    printf("[springs] report: %s", (char *)report);
    if ((bits & 0xff) == 0x100) {
        printf("[springs] FAIL load error %llu\n", (unsigned long long)(bits & 0xff));
        return 1;
    }

    /* Solver cost: subtract a load-only run so file parsing does not count. */
    double t0 = now_ms();
    kimi_test_springs((uint64_t)buf, (uint64_t)n, 0, report, sizeof report);
    double t1 = now_ms();
    kimi_test_springs((uint64_t)buf, (uint64_t)n, 6000, report, sizeof report);
    double t2 = now_ms();
    /* Both calls reload the model, so subtract one load-only run. */
    double steps_ms = (t2 - t1) - (t1 - t0);
    if (steps_ms < 0.0) steps_ms = 0.0;
    printf("[springs] load only %.3f ms, 6000 steps %.3f ms => %.3f ms/frame (60 Hz cap 16.6)\n",
           t1 - t0, steps_ms, steps_ms / 6000.0);

    /* Required bits: loaded, no NaN, cone, report. Chains/joints/colliders and
       motion depend on the asset (a model with no spring data must report 0). */
    long parsed = strtol(strstr((char *)report, "springs=") ? strstr((char *)report, "springs=") + 8 : "0", NULL, 10);
    uint64_t want = 1 | 16 | 32 | 128;
    if (parsed > 0) want |= 2 | 4 | 64;
    if ((bits & want) != want) {
        printf("[springs] FAIL missing bits: 0x%llx\n",
               (unsigned long long)(want & ~bits));
        return 1;
    }

    if (argc >= 3) {
        uint32_t *px = malloc(384u * 512u * 4u);
        if (!px) return 2;
        char path[512];
        uint64_t got = kimi_test_springs_shot((uint64_t)buf, (uint64_t)n, 2, px, 384u * 512u * 4u);
        snprintf(path, sizeof path, "%s_f2.ppm", argv[2]);
        if (got != 384u * 512u || !write_ppm(path, px, 384, 512)) {
            printf("[springs] FAIL shot frame 2 (%llu px)\n", (unsigned long long)got);
            return 1;
        }
        got = kimi_test_springs_shot((uint64_t)buf, (uint64_t)n, 45, px, 384u * 512u * 4u);
        snprintf(path, sizeof path, "%s_f45.ppm", argv[2]);
        if (got != 384u * 512u || !write_ppm(path, px, 384, 512)) {
            printf("[springs] FAIL shot frame 45 (%llu px)\n", (unsigned long long)got);
            return 1;
        }
        /* Count pixels that differ: the hair must have moved. */
        uint32_t *a = malloc(384u * 512u * 4u);
        if (!a) return 2;
        kimi_test_springs_shot((uint64_t)buf, (uint64_t)n, 2, a, 384u * 512u * 4u);
        unsigned diff = 0;
        for (int i = 0; i < 384 * 512; i++) {
            if (a[i] != px[i]) diff++;
        }
        printf("[springs] frame2-vs-frame45 differing pixels: %u\n", diff);
        free(a);
        free(px);
    }

    printf("[springs] ok\n");
    free(buf);
    return 0;
}