// Host harness for the Photos app probe.
//
//   harness_photos [root]
//   harness_photos --shot <out.ppm> [root]
//
// Links the filesystem bridge (`kimi_host_fs.c`) so `/disk/photo_probe` maps
// to `<kimiroot>/photo_probe`, then asks the engine's probe to check the scan,
// decode, ring, viewer, swipe and zoom logic. `--shot` paints one viewer frame
// (480x800) to a PPM for visual inspection.

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

long kimi_host_cntpct(void);
long kimi_host_syscall(long number, long a0, long a1, long a2);
void kimi_fs_root(const char *path);

unsigned long kimi_test_photos(void);
unsigned long kimi_test_photos_shot(unsigned int *out, unsigned int w, unsigned int h);
unsigned long kimi_test_photos_grid(unsigned int *out, unsigned int w, unsigned int h);

static void on_alarm(int sig) {
    (void)sig;
    printf("[photos] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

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
    signal(SIGALRM, on_alarm);
    alarm(120);

    const char *shot = NULL;
    const char *grid = NULL;
    const char *root = argc > 2 ? argv[2] : "/mnt/c/Users/Siu/Documents/kimios/tools/host/kimiroot";
    if (argc > 1 && (strcmp(argv[1], "--shot") == 0 || strcmp(argv[1], "--grid") == 0)) {
        int is_grid = strcmp(argv[1], "--grid") == 0;
        if (argc < 3) {
            fprintf(stderr, "usage: %s [--shot|--grid] <out.ppm> [root]\n", argv[0]);
            return 2;
        }
        if (is_grid) {
            grid = argv[2];
        } else {
            shot = argv[2];
        }
        root = argc > 3 ? argv[3] : "/mnt/c/Users/Siu/Documents/kimios/tools/host/kimiroot";
    }

    kimi_fs_root(root);

    if (shot || grid) {
        const int W = 480, H = 800;
        const char *out = shot ? shot : grid;
        unsigned int *px = malloc((size_t)W * H * 4);
        if (!px) return 2;
        memset(px, 0, (size_t)W * H * 4);
        unsigned long rc = shot
            ? kimi_test_photos_shot(px, (unsigned int)W, (unsigned int)H)
            : kimi_test_photos_grid(px, (unsigned int)W, (unsigned int)H);
        if (rc != 0) {
            printf("[photos] FAIL %s rc=%lu\n", shot ? "shot" : "grid", rc);
            free(px);
            return 1;
        }
        if (!write_ppm(out, px, W, H)) {
            free(px);
            return 1;
        }
        printf("[photos] %s frame -> %s\n", shot ? "viewer" : "grid", out);
        free(px);
        return 0;
    }

    unsigned long bad = kimi_test_photos();
    int failed = 0;
    if (bad & 1u) {
        printf("[photos] FAIL scan found nothing under /disk/photo_probe\n");
        failed = 1;
    }
    if (bad & 2u) {
        printf("[photos] FAIL 8x8 PNG did not decode to a uniform colour\n");
        failed = 1;
    }
    if (bad & 4u) {
        printf("[photos] FAIL thumbnail ring did not overwrite the oldest slot\n");
        failed = 1;
    }
    if (bad & 8u) {
        printf("[photos] FAIL viewer counter did not format as '3 / 24'\n");
        failed = 1;
    }
    if (bad & 16u) {
        printf("[photos] FAIL tap did not open the viewer or the chevron did not close it\n");
        failed = 1;
    }
    if (bad & 32u) {
        printf("[photos] FAIL swipe did not step, snap back or wrap\n");
        failed = 1;
    }
    if (bad & 64u) {
        printf("[photos] FAIL drag down did not dismiss the viewer\n");
        failed = 1;
    }
    if (bad & 128u) {
        printf("[photos] FAIL double tap did not toggle the zoom\n");
        failed = 1;
    }
    if (!failed) {
        printf("[photos] 8 check(s), 0 failure(s)\n");
        printf("[photos] PASS\n");
    } else {
        printf("[photos] FAIL (bits 0x%lx)\n", bad);
    }
    fflush(stdout);
    _exit(failed == 0 ? 0 : 1);
}