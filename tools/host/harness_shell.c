/*
 * Shell navigation: bottom flings, status-bar pulls, edge-back, lock unlock,
 * Clear all, do-not-disturb and a Maps pan, driven through the real event
 * handler. Each check runs in its own call so a hang or crash names the step.
 * The filesystem bridge is linked for the read paths the render touches.
 */
#include <stdint.h>
#include <stdio.h>

uint64_t kimi_test_shell(void);
uint64_t kimi_test_shell_one(uint64_t step);

static const char *LABELS[12] = {
    "fling up from home opens the switcher",
    "fling up from the switcher goes home",
    "pull down from the status bar opens the shade",
    "push up closes the shade",
    "tap on the lock screen unlocks",
    "quick fling from an app goes home",
    "held fling from an app opens the switcher",
    "left-edge swipe goes back",
    "Clear all empties the shade",
    "do-not-disturb keeps the card off the screen",
    "the same notice raises a card without do-not-disturb",
    "a single-finger pan pans the map",
};

int main(void) {
    int i;
    int bad = 0;
    for (i = 0; i < 12; i++) {
        uint64_t r = kimi_test_shell_one((uint64_t)(i + 1));
        printf("[shell] %2d %-46s %s\n", i + 1, LABELS[i], r == 0 ? "ok" : "FAIL");
        fflush(stdout);
        bad |= (int)r;
    }
    printf("[shell] bits=0x%llx %s\n",
           (unsigned long long)kimi_test_shell(), bad ? "FAIL" : "PASS");
    return bad ? 1 : 0;
}
