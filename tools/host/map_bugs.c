// Host harness for the Maps *interaction* regressions found on the device.
//
// Checks the ten behaviours behind `maps::probe::kimi_test_map_bugs`:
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
//
// Build (after the scratch lib exists — see tools/host/run_maps_bugs.sh):
//   aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 \
//     -fno-link-libatomic -O2 -o $HOME/harness-out/map_bugs \
//     tools/host/map_bugs.c tools/host/rust_eh_stub.c $HOME/lib_maps.a \
//     -lpthread -lm -static
//   qemu-aarch64-static $HOME/harness-out/map_bugs
//
// Expected: `[map_bugs] checks=10 passed=10`, `HARNESS_EXIT=0`.

#include <stdio.h>
#include <stdint.h>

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
    printf("[map_bugs] bits=0x%llx (want 0x3fff)\n", (unsigned long long)bits);
    int ok = info[0] == 14 && info[1] == 14 && (bits & 0x3fff) == 0x3fff;
    printf("HARNESS_EXIT=%d\n", ok ? 0 : 1);
    return ok ? 0 : 1;
}