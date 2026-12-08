// Host harness for the Photos app probe.
//
//   harness_photos <tools/host dir> <kimiroot>
//
// Links the filesystem bridge (`kimi_host_fs.c`) so `/disk/photo_probe` maps
// to `<kimiroot>/photo_probe`, then asks the engine's probe to check the scan,
// decode, ring and counter logic.

#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

long kimi_host_cntpct(void);
long kimi_host_syscall(long number, long a0, long a1, long a2);
void kimi_fs_root(const char *path);

unsigned long kimi_test_photos(void);

static void on_alarm(int sig) {
    (void)sig;
    printf("[photos] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

int main(int argc, char **argv) {
    (void)argc;
    signal(SIGALRM, on_alarm);
    alarm(120);

    const char *root = argc > 2 ? argv[2] : "/mnt/c/Users/Siu/Documents/kimios/tools/host/kimiroot";
    kimi_fs_root(root);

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
    if (!failed) {
        printf("[photos] 4 check(s), 0 failure(s)\n");
        printf("[photos] PASS\n");
    } else {
        printf("[photos] FAIL\n");
    }
    fflush(stdout);
    _exit(failed == 0 ? 0 : 1);
}