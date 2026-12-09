/*
 * Host harness for UI gesture logic: feeds synthetic input events through the
 * real `handle()` dispatcher and reports the resulting app state.
 *
 * Coordinates: the framebuffer is 1080x1920, the UI is 480x853 logical for
 * input (480x800 in app space), so a logical x is scaled to 0..32766 and an
 * app-space y goes through 800 -> 853 -> 32766.
 */
#include <stdint.h>
#include <stdio.h>

#define EV_KEY 1
#define EV_ABS 3
#define ABS_X 0
#define ABS_Y 1
#define BTN_TOUCH 0x14a

#define KEY_A 30
#define KEY_ENTER 28
#define KEY_ESC 1

#define APP_MARKET 13

uint64_t kimi_test_scroll(uint64_t app, uint64_t events, uint64_t n, uint64_t out);

static uint64_t pack(uint64_t kind, uint64_t code, uint64_t value) {
    return (kind << 48) | (code << 32) | (value & 0xffffffffu);
}

static uint32_t raw_x(int lx) { return (uint32_t)((int64_t)lx * 32767 / 479); }
static uint32_t raw_y(int app_y) {
    int64_t logical = (int64_t)app_y * 853 / 800;
    if (logical > 852) logical = 852;
    return (uint32_t)(logical * 32767 / 852);
}

/* Current app state after running `events`. */
static uint64_t run(const uint64_t *events, uint64_t n, uint64_t *out) {
    return kimi_test_scroll(APP_MARKET, (uint64_t)events, n, (uint64_t)out);
}

static void report(const char *name, const uint64_t *out) {
    unsigned long long state = (unsigned long long)out[1];
    printf("%-28s scene=%llu tab=%llu search=%llu av_search=%llu av_len=%llu osk=%llu\n",
           name,
           (unsigned long long)out[0],
           (state & 0xff),
           (unsigned long long)((state >> 8) & 1),
           (unsigned long long)((state >> 9) & 1),
           (unsigned long long)((state >> 16) & 0xffff),
           (unsigned long long)out[2]);
}

int main(void) {
    uint64_t out[4];

    run(0, 0, out);
    report("baseline", out);

    /* Tap the Avatars tab (third tab in the market tab bar). */
    uint64_t tab[] = {
        pack(EV_ABS, ABS_X, raw_x(300)), pack(EV_ABS, ABS_Y, raw_y(40)),
        pack(EV_KEY, BTN_TOUCH, 1), pack(EV_KEY, BTN_TOUCH, 0),
    };
    run(tab, 4, out);
    report("tap avatars tab", out);

    /* Tap the search field: the on-screen keyboard must open. */
    uint64_t search[] = {
        pack(EV_ABS, ABS_X, raw_x(300)), pack(EV_ABS, ABS_Y, raw_y(40)),
        pack(EV_KEY, BTN_TOUCH, 1), pack(EV_KEY, BTN_TOUCH, 0),
        pack(EV_ABS, ABS_X, raw_x(120)), pack(EV_ABS, ABS_Y, raw_y(168)),
        pack(EV_KEY, BTN_TOUCH, 1), pack(EV_KEY, BTN_TOUCH, 0),
    };
    run(search, 8, out);
    report("tap search field", out);

    /* A second tap on an already focused field must not toggle it off. */
    uint64_t twice[12];
    for (int i = 0; i < 8; i++) twice[i] = search[i];
    for (int i = 0; i < 4; i++) twice[8 + i] = search[4 + i];
    run(twice, 12, out);
    report("tap search twice", out);

    /* Type one letter into the keyboard: the query must grow by one. */
    uint64_t typed[16];
    for (int i = 0; i < 8; i++) typed[i] = search[i];
    typed[8] = pack(EV_KEY, KEY_A, 1);
    typed[9] = pack(EV_KEY, KEY_A, 0);
    run(typed, 10, out);
    report("search + key", out);

    /* Escape must blur the field and close the keyboard. */
    typed[8] = pack(EV_KEY, KEY_ESC, 1);
    typed[9] = pack(EV_KEY, KEY_ESC, 0);
    run(typed, 10, out);
    report("escape", out);

    return 0;
}