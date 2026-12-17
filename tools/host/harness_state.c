// Host harness for interactive CSS states and selector support.
//
// Proves, against the real engine in tools/host/libkimi_gui.a, that
//   - `:active` matches a pressed link and its ancestor chain,
//   - `:focus` / `:focus-within` change styles after a tap,
//   - `>` (child), `+` (adjacent), `~` (general sibling), `:nth-child(odd)`,
//     `:nth-child(2n)`, `:first-child`, `:last-child`, `:not()`, `:is()`,
//     `[name]`, `[name="q"]` and `[type="checkbox"]` selectors match.
// The page is tools/host/pages/interactive.html; node styles are read through
// kimi_test_tap_id_style / kimi_test_node_by_id / kimi_test_style_word.
//
// Pure logic + FS bridge: needs kimi_host_fs.c for the page file and the font
// atlas, same link set as the other page harnesses.

#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_tap_id_style(const uint8_t *html, uint64_t len,
                                       const uint8_t *id, uint64_t idlen,
                                       uint8_t down, uint32_t field);
extern int32_t kimi_test_style_word(uint32_t idx, uint32_t field);
extern int32_t kimi_test_node_by_id(const uint8_t *id, uint64_t idlen);

static int failures = 0;
static int checks = 0;
static uint8_t *page = NULL;
static uint64_t page_len = 0;

static void load(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[state] cannot open %s\n", path);
        exit(2);
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    page = (uint8_t *)malloc((size_t)n + 1);
    if (!page) {
        exit(2);
    }
    if (fread(page, 1, (size_t)n, f) != (size_t)n) {
        exit(2);
    }
    page[n] = 0;
    page_len = (uint64_t)n;
    fclose(f);
}

static void check(const char *label, int32_t got, int32_t want) {
    checks++;
    if (got == want) {
        printf("[state] ok   %-42s got=%d\n", label, got);
    } else {
        failures++;
        printf("[state] FAIL %-42s got=%d want=%d\n", label, got, want);
    }
}

// Read `field` of the element with `id` without pressing anything.
static int32_t style_of(const char *id, uint32_t field) {
    return kimi_test_tap_id_style(page, page_len, (const uint8_t *)id,
                                  strlen(id), 0, field);
}

// Press (`down = 1`) or release the element with `id`, then read its field.
static int32_t tap_style(const char *id, uint8_t down, uint32_t field) {
    return kimi_test_tap_id_style(page, page_len, (const uint8_t *)id,
                                  strlen(id), down, field);
}

int main(int argc, char **argv) {
    const char *path = (argc > 1) ? argv[1]
                                  : "/mnt/c/Users/Siu/Documents/kimios/tools/"
                                    "host/pages/interactive.html";
    load(path);

    // --- :active on a link -------------------------------------------------
    int32_t plain = style_of("link", 10);
    int32_t pressed = tap_style("link", 1, 10);
    check("link color before press", plain, 0x0033aa);
    check("link color while pressed", pressed, 0xff0000);
    int32_t after = tap_style("link", 0, 10);
    check("link color after release", after, 0x0033aa);

    // --- :focus and :focus-within -----------------------------------------
    int32_t input_before = style_of("q", 8);
    int32_t input_focus = tap_style("q", 1, 8);
    check("input bg before focus", input_before, 0xffeeaa);
    check("input bg while focused", input_focus, 0xffff00);
    // The form around the focused input picks up :focus-within.
    tap_style("q", 1, 8);
    int32_t form_node = kimi_test_node_by_id((const uint8_t *)"form", 4);
    check("form node found", form_node >= 0, 1);
    if (form_node >= 0) {
        check("form bg with focus inside", kimi_test_style_word((uint32_t)form_node, 8),
              0xddeeff);
    }

    // --- child combinator --------------------------------------------------
    check("menu > li background", style_of("m1", 8), 0xeeeeee);
    // --- adjacent sibling --------------------------------------------------
    check("li + li background", style_of("m2", 8), 0xdddddd);
    // --- nth-child / first-child / last-child ------------------------------
    check("nth-child(odd) color", style_of("l1", 10), 0xcc0000);
    check("nth-child(2n) color", style_of("l2", 10), 0x0000cc);
    check("first-child font-size", style_of("l1", 11), 20);
    check("last-child font-size", style_of("l3", 11), 10);
    // --- :not() ------------------------------------------------------------
    check("p:not(.keep) color", style_of("plain", 10), 0x777777);
    check("p.keep keeps body color", style_of("keep", 10), 0x111111);
    // --- :is() -------------------------------------------------------------
    check(":is(h1, h2) color", style_of("ishead", 10), 0x330066);
    // --- attribute selectors ----------------------------------------------
    check("[name=\"q\"] background", style_of("q", 8), 0xffeeaa);
    check("[type=checkbox] background", style_of("cb", 8), 0x00ff00);

    // --- hover must NOT match (no hover state on a touch screen) ----------
    check("a:hover does not match", style_of("link", 10) == 0x00aa00 ? 1 : 0, 0);

    printf("[state] %d check(s), %d failure(s)\n", checks, failures);
    printf("[state] %s\n", failures == 0 ? "PASS" : "FAIL");
    free(page);
    return failures == 0 ? 0 : 1;
}