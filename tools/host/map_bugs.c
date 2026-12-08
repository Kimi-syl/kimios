// Host harness for the Maps *interaction* regressions found on the device.
//
// Checks the twenty-five behaviours behind `maps::probe::kimi_test_map_bugs`:
//   1  double tap zooms in by one level
//   2  two far-apart taps are not a double tap
//   3  a drag between taps cancels the armed tap
//   4  the OS fix drives `recentre` after a pan
//   5  a later fix replaces the earlier one
//   6  a tap near the right edge pins right of the centre
//   7  a tap left of the centre moves the pin by the tapped world offset
//   8  a tap below the centre is below it in latitude
//   9  `busy` is false before the map knows its viewport
//  10  `busy` is true while visible tiles are still owed
//  11  a tile with no cached bytes keeps `busy` true
//  12  a tile past its retry budget stops keeping `busy` true
//  13  fetched tiles reach the decoded ring and `busy` goes quiet
//  14  a finished transfer hands its host slot back (2/3 are not "owned")
//  15  no request storm: failed/backed-off tiles are not queued again
//  16  a spent retry budget draws the "unavailable" hatch
//
// Build (after the scratch lib exists ??see tools/host/run_maps_bugs.sh):
//   aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 \
//     -fno-link-libatomic -O2 -o $HOME/harness-out/map_bugs \
//     tools/host/map_bugs.c tools/host/rust_eh_stub.c $HOME/lib_maps.a \
//     -lpthread -lm -static
//   qemu-aarch64-static $HOME/harness-out/map_bugs
//
// Expected: `[map_bugs] checks=25 passed=25`, `HARNESS_EXIT=0`.

#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <time.h>

extern uint64_t kimi_test_map_bugs(void);
extern uint64_t kimi_test_map_bugs_info(uint64_t *out, uint64_t cap);

// The host stubs the static library normally gets from the guest kernel.
uint32_t kimi_host_cntpct(void) { return 0; }
uint64_t kimi_host_syscall(uint64_t n, uint64_t a, uint64_t b, uint64_t c,
                           uint64_t d, uint64_t e, uint64_t f) {
    (void)d; (void)e; (void)f;
    if (n == 1) { // SYS_WRITE: forward guest tracing to the host stderr.
        size_t len = (size_t)c;
        if (len > 0 && b != 0) {
            fwrite((const void *)(uintptr_t)b, 1, len, stderr);
            fflush(stderr);
        }
        return c;
    }
    // SYS_EXIT: the guest's `k::exit` only returns when no dispatcher reaps the
    // thread, and then it spins forever (the panic handler's exit included ??    // that is what pinned a qemu instance at 100 % in earlier runs). A test
    // harness has no dispatcher, so end the process here instead.
    if (n == 2) {
        exit((int)a);
    }
    // SYS_UPTIME (20): the guest's wall-clock gestures (pinch settle, double
    // tap) need a clock that actually advances. A frozen -1 made
    // `pinch_active()` true forever, so the settle spin loop never ended.
    if (n == 20) {
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
    }
    (void)a;
    return (uint64_t)-1;
}
uint32_t kimi_fs_root(const char *p) { (void)p; return 1; }
void kimiimg_on(unsigned id, int on) { (void)id; (void)on; }
void kimi_blob_free(unsigned id) { (void)id; }

int main(void) {
    uint64_t bits = kimi_test_map_bugs();
    uint64_t info[6] = {0, 0, 0, 0, 0, 0};
    kimi_test_map_bugs_info(info, 6);
    printf("[map_bugs] checks=%llu passed=%llu zoom=%llu lat=%lld lon=%lld pin_lat=%lld\n",
           (unsigned long long)info[0], (unsigned long long)info[1],
           (unsigned long long)info[2], (long long)info[3], (long long)info[4],
           (long long)info[5]);
    printf("[map_bugs] bits=0x%llx (want 0x1ffffff)\n", (unsigned long long)bits);
    int ok = info[0] == 25 && info[1] == 25 && (bits & 0x1ffffff) == 0x1ffffff;
    printf("HARNESS_EXIT=%d\n", ok ? 0 : 1);
    return ok ? 0 : 1;
}