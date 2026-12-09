/* Modern CSS selector / at-rule checks for the cascade (host harness).
 *
 * Covers the round-8 constructs real pages rely on:
 *   - `@supports` with `not` / `and` / `or` and a feature test table,
 *   - `:is()` / `:where()` / `:not()` with selector lists and their
 *     specificity rules,
 *   - `calc()` / `min()` / `max()` / `clamp()` including `var()` arguments,
 *   - inline `onclick="..."` handlers compiled and dispatched.
 *
 * The page is rendered through the real engine, so this harness is mostly
 * logic but still needs the host syscall stubs the library expects; it does
 * not link the filesystem bridge and reads its fixture with stdio.
 *
 *   harness_css_extra <toolkit-dir> [fixture]
 *
 * Prints one line per failed assertion and PASS/FAIL at the end.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

extern unsigned long long kimi_test_render_page(const char *html, unsigned long len,
                                                const char *base, unsigned char *out,
                                                unsigned long cap);
extern int32_t kimi_test_style_by_id(uint64_t html, uint64_t len, uint64_t id,
                                     uint64_t idlen, uint64_t field);
extern uint64_t kimi_test_dom_text(uint64_t html, uint64_t len, uint64_t click,
                                   uint64_t out, uint64_t cap);

/* The library references these even when a harness never touches the fs. */
long kimi_host_cntpct(void) { return 0; }
long kimi_host_syscall(long n, long a, long b, long c) {
    (void)n;
    (void)a;
    (void)b;
    (void)c;
    return -1;
}
void kimi_fs_root(const char *root) { (void)root; }

static int checks;
static int failed;

static char page[65536];
static size_t page_len;
static unsigned char fb[480 * 800 * 4];
static char text[32768];

static void check(const char *label, int got, int want) {
    checks++;
    if (got == want) {
        printf("[css_extra] ok   %-40s got=%d\n", label, got);
    } else {
        printf("[css_extra] FAIL %-40s got=%d want=%d\n", label, got, want);
        failed++;
    }
}

static int32_t style_of(const char *id, uint64_t field) {
    int32_t v = kimi_test_style_by_id((uint64_t)(uintptr_t)page, page_len,
                                      (uint64_t)(uintptr_t)id, strlen(id), field);
    return v;
}

int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : "/mnt/c/Users/Siu/Documents/kimios/tools/host";
    char path[1024];
    snprintf(path, sizeof path, "%s/pages/css_modern.html", dir);
    const char *fixture = argc > 2 ? argv[2] : path;
    FILE *f = fopen(fixture, "rb");
    if (!f) {
        printf("[css_extra] FAIL cannot open %s\n", fixture);
        return 1;
    }
    page_len = fread(page, 1, sizeof page - 1, f);
    fclose(f);
    page[page_len] = 0;
    if (page_len == 0) {
        printf("[css_extra] FAIL empty fixture\n");
        return 1;
    }

    int32_t w = (int32_t)kimi_test_render_page(page, (unsigned long)page_len,
                                               "file:///disk/preview.html", fb, sizeof fb);
    if (w <= 0) {
        printf("[css_extra] FAIL render failed\n");
        return 1;
    }

    /* @supports conditions. */
    check("@supports (display:grid) applied", style_of("sup1", 8), 0x112233);
    check("@supports color-mix() not applied", style_of("sup2", 8), 0);
    check("@supports not (...) not applied", style_of("sup3", 10), 0x111111);
    check("@supports (a) and (b) applied", style_of("sup4", 10), 0x123456);
    check("@supports (a) or (b) applied", style_of("sup5", 10), 0x654321);

    /* Functional pseudo-classes and specificity. */
    check(":is(#id) beats p and :is(.cls)", style_of("is1", 10), 0xaa0000);
    check(":is(.cls) beats plain tag rule", style_of("leaf", 10), 0x00aa00);
    check(":where() contributes no specificity", style_of("leaf", 10) == 0xff00ff, 0);
    check(":not(.bad, .worse) matches clean p", style_of("leaf", 8), 0xeeeeee);
    check(":not(.bad, .worse) rejects .bad", style_of("badp", 8), 0);

    /* Math functions. */
    check("calc(10px + 5px)", style_of("calc1", 25), 15);
    check("calc(2 * 10px)", style_of("calc2", 25), 20);
    check("calc(100px / 4)", style_of("calc3", 25), 25);
    check("min(30px, 20px)", style_of("min1", 25), 20);
    check("max(5px, 12px)", style_of("max1", 25), 12);
    check("clamp(10px, 40px, 30px)", style_of("clamp1", 25), 30);
    check("calc(20px + var(--m))", style_of("var1", 25), 24);

    /* Inline onclick handler runs on a dispatched click. */
    memset(text, 0, sizeof text);
    (void)kimi_test_dom_text((uint64_t)(uintptr_t)page, page_len, 1,
                             (uint64_t)(uintptr_t)text, sizeof text - 1);
    check("inline onclick runs", strstr(text, "clicked") != NULL, 1);

    /* @supports regression fixture: parenthesized negation, comments inside a
       prelude and nested @supports blocks. The condition must be evaluated,
       and a skipped body must never be parsed as style rules. */
    snprintf(path, sizeof path, "%s/pages/css_supports.html", dir);
    f = fopen(path, "rb");
    if (!f) {
        printf("[css_extra] FAIL cannot open %s\n", path);
        failed++;
    } else {
        page_len = fread(page, 1, sizeof page - 1, f);
        fclose(f);
        page[page_len] = 0;
        (void)kimi_test_render_page(page, (unsigned long)page_len,
                                    "file:///disk/preview.html", fb, sizeof fb);
        check("supports and(not inline-grid) skipped", style_of("supA", 10), 0x112233);
        check("supports and(not unknown) applied", style_of("supB", 10), 0x778899);
        check("supports wrapped (not ...) applied", style_of("supC", 10), 0xaabbcc);
        check("supports unsupported value skipped", style_of("supD", 10), 0x000000);
        check("supports nested both true applied", style_of("supE", 10), 0x123123);
        check("supports nested inner false skipped", style_of("supF", 10), 0x000000);
        check("supports comment in prelude applied", style_of("supG", 10), 0x006600);
        check("supports not(or) skipped", style_of("supH", 10), 0x000000);
        check("supports not of false applied", style_of("supI", 10), 0x665500);
        check("supports skipped body not rules", style_of("supJ", 10), 0x000000);
    }

    printf("[css_extra] %d check(s), %d failure(s)\n", checks, failed);
    printf("[css_extra] %s\n", failed == 0 ? "PASS" : "FAIL");
    fflush(stdout);
    _exit(failed == 0 ? 0 : 1);
}