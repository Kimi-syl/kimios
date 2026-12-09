/* UI display atlas probe (host test).
 *
 * `draw::kimi_test_font_big` reports one bit per font-picker check. Bits 0..7
 * cover the 24 px title atlas, bit 16 means the 48 px display atlas failed to
 * load, and bit 32 means a 48 px digit did not resolve to a 48 px glyph. This
 * harness prints those bits and fails when any of them is missing (or, for the
 * two display-atlas failure bits, set).
 */
#include <stdio.h>

extern unsigned long long kimi_test_font_big(void);

int main(void)
{
    unsigned long long bits = kimi_test_font_big();
    const char *names[8] = {
        "title-atlas", "A", "g", "%", "em-dash", "glyph16", "wide-market", "M-ink",
    };
    int i;
    int fail = 0;

    for (i = 0; i < 8; i++) {
        int ok = (bits & (1ull << i)) != 0;
        printf("[ui48] %-12s %s\n", names[i], ok ? "ok" : "MISSING");
        if (!ok) {
            fail = 1;
        }
    }
    if (bits & (1ull << 16)) {
        printf("[ui48] display-atlas LOAD FAILED\n");
        fail = 1;
    } else {
        printf("[ui48] display-atlas ok\n");
    }
    if (bits & (1ull << 32)) {
        printf("[ui48] 48px digit does NOT resolve to the ui48 face\n");
        fail = 1;
    } else {
        printf("[ui48] 48px digit resolves to ui48\n");
    }
    printf("[ui48] bits=0x%llx\n", bits);
    if (fail) {
        printf("[ui48] FAIL\n");
        return 1;
    }
    printf("[ui48] PASS\n");
    return 0;
}