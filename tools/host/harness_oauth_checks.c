/*
 * Host harness for the OAuth / test hooks that do not need a filesystem.
 *
 * Links against libkimi_gui.a and runs under qemu-aarch64-static, so these
 * pure-logic checks (PKCE, authorize/token URL building, token JSON, the
 * shipped CJK font, Hub download URL parsing) can run on the dev box instead
 * of the emulator.
 *
 * Every hook returns 0 when its check passes and a non-zero bitmask / code
 * otherwise. The process exit status is 1 if anything failed.
 */
#include <stdint.h>
#include <stdio.h>

uint64_t kimi_test_pkce(void);
uint64_t kimi_test_oauth(void);
uint64_t kimi_test_vroid_dl(void);
uint64_t kimi_test_font(void);
uint64_t kimi_test_kpkg(void);

int main(void) {
    uint64_t pkce = kimi_test_pkce();
    uint64_t oauth = kimi_test_oauth();
    uint64_t vroid = kimi_test_vroid_dl();
    uint64_t font = kimi_test_font();
    uint64_t kpkg = kimi_test_kpkg();
    printf("[host] pkce=%llu oauth=%llu vroid_dl=%llu font=%llu kpkg=%llu\n",
           (unsigned long long)pkce, (unsigned long long)oauth,
           (unsigned long long)vroid, (unsigned long long)font,
           (unsigned long long)kpkg);
    /* The packaged-app test needs /disk, so it is informational only. */
    return (pkce == 0 && oauth == 0 && vroid == 0 && font == 0) ? 0 : 1;
}