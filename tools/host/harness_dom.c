/* Host harness: the round-2 JS DOM and event APIs.
 *
 * Unlike harness_js.c this one drives the real engine (a page is loaded, the
 * scripts run, styles are computed), so it links the filesystem bridge and the
 * `kimi_test_dom_text` / `kimi_test_style_by_id` entry points.
 *
 *   harness_dom <fixtures-dir>
 *
 * Prints one line per failed assertion and PASS/FAIL at the end.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

extern uint64_t kimi_test_dom_text(uint64_t html, uint64_t len, uint64_t click,
                                   uint64_t out, uint64_t cap);
extern int32_t kimi_test_style_by_id(uint64_t html, uint64_t len, uint64_t id,
                                     uint64_t idlen, uint64_t field);
extern int32_t kimi_test_dom_style(uint64_t html, uint64_t len, uint64_t id,
                                   uint64_t idlen, uint64_t click, uint64_t field);

static int checks;
static int failed;

/* Text of the last loaded page, space separated. */
static char text[16384];
static char file_text[32768];
static size_t file_len;

static void check(const char *label, int ok) {
    checks++;
    if (!ok) {
        failed++;
        printf("[dom] FAIL %s\n", label);
    }
}

static int has(const char *needle) { return strstr(text, needle) != NULL; }

static int load(const char *path) {
    FILE *f = fopen(path, "rb");
    if (f == NULL) {
        printf("[dom] cannot open %s\n", path);
        return 0;
    }
    file_len = fread(file_text, 1, sizeof file_text - 1, f);
    fclose(f);
    file_text[file_len] = 0;
    uint64_t n = kimi_test_dom_text((uint64_t)(uintptr_t)file_text, file_len, 0,
                                    (uint64_t)(uintptr_t)text, sizeof text - 1);
    if (n < sizeof text) {
        text[n] = 0;
    } else {
        text[sizeof text - 1] = 0;
    }
    return 1;
}

static int load_clicked(const char *path) {
    FILE *f = fopen(path, "rb");
    if (f == NULL) {
        printf("[dom] cannot open %s\n", path);
        return 0;
    }
    file_len = fread(file_text, 1, sizeof file_text - 1, f);
    fclose(f);
    file_text[file_len] = 0;
    uint64_t n = kimi_test_dom_text((uint64_t)(uintptr_t)file_text, file_len, 1,
                                    (uint64_t)(uintptr_t)text, sizeof text - 1);
    if (n < sizeof text) {
        text[n] = 0;
    } else {
        text[sizeof text - 1] = 0;
    }
    return 1;
}

/* Reload `path` and dispatch a click on `#btn` before reading the style. */
static int32_t style_after_click(const char *path, const char *id, uint64_t field) {
    (void)path;
    return kimi_test_dom_style((uint64_t)(uintptr_t)file_text, file_len,
                               (uint64_t)(uintptr_t)id, strlen(id), 1, field);
}

static int32_t style_of(const char *id, uint64_t field) {
    uint64_t n = kimi_test_dom_style((uint64_t)(uintptr_t)file_text, file_len,
                                     (uint64_t)(uintptr_t)id, strlen(id), 0, field);
    return (int32_t)n;
}

/* Watchdog: exit hard instead of spinning qemu forever on a wedged dispatch. */
static void on_alarm(int sig) {
    (void)sig;
    printf("[dom] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

int main(int argc, char **argv) {
    /* The harness must never outlive its checks: a wedged interpreter or event
     * dispatch would otherwise hang the whole host suite under qemu. */
    signal(SIGALRM, on_alarm);
    alarm(60);
    const char *path =
        argc > 1 ? argv[1] : "/mnt/c/Users/Siu/Documents/kimios/tools/host/pages/js_dom.html";

    if (load(path)) {
        /* textContent set through getElementById. */
        check("textContent set", has("set by js"));
        check("old text replaced", !has("before"));
        /* createElement + appendChild: the new text is in the tree. */
        check("createElement+appendChild", has("created"));
        /* innerHTML parses markup children: both words are in the subtree. */
        check("innerHTML set", has("inner") && has("replaced"));
        /* A JSON block must never execute. */
        check("json script skipped", !has("nope"));
        /* DOMContentLoaded listener ran after the scripts. */
        check("DOMContentLoaded", has("dcl"));
        /* classList.add from querySelector: computed colour is the rule's. */
        int32_t c = style_of("plain", 10);
        checks++;
        if (c != 0x009900) {
            failed++;
            printf("[dom] FAIL classList colour: got %d want %d\n", c, 0x009900);
        }
    }

    if (load_clicked(path)) {
        check("onclick handler ran", has("clicked"));
        int32_t c = style_after_click(path, "box", 10);
        checks++;
        if (c != 0xFF0000) {
            failed++;
            printf("[dom] FAIL click classList colour: got %d want %d\n", c, 0xFF0000);
        }
    }

    /* Round 15: selector lists, attribute selectors, collections and element
     * navigation, exercised by js_dom2.html next to the fixture under test. */
    char p2[640];
    const char *slash = strrchr(path, '/');
    if (slash != NULL) {
        int dirlen = (int)(slash - path) + 1;
        snprintf(p2, sizeof p2, "%.*sjs_dom2.html", dirlen, path);
    } else {
        snprintf(p2, sizeof p2, "%s", "js_dom2.html");
    }
    if (load(p2)) {
        check("selector list (#root p)", has("|q1=2"));
        check("selector list union (p, span)", has("|q2=4"));
        check("child combinator (#root > span)", has("|q3=1"));
        check("two-level descendant (#tier1 p)", has("|q4=1"));
        check("attribute equals selector", has("|at=2"));
        check("setAttribute/getAttribute round-trip", has("|dx=7"));
        check("getElementsByClassName length", has("|byclass=3"));
        check("getElementsByTagName length", has("|bytag=3"));
        check("firstElementChild", has("|first=one"));
        check("lastElementChild", has("|last=three"));
        check("nextElementSibling", has("|next=two"));
        check("previousElementSibling", has("|prev=two"));
        check("classList.length counts tokens", has("|clen=3"));
    }

    /* Round 16: parser-retained attributes, dataset, matches/closest and the
     * structural pseudo-classes, exercised by js_dom3.html. */
    char p3[640];
    if (slash != NULL) {
        int d3 = (int)(slash - path) + 1;
        snprintf(p3, sizeof p3, "%.*sjs_dom3.html", d3, path);
    } else {
        snprintf(p3, sizeof p3, "%s", "js_dom3.html");
    }
    if (load(p3)) {
        check("parsed [data-*] attribute selector", has("|attrs=3"));
        check("parsed attribute equals selector", has("|state=2"));
        check("parsed attribute prefix selector", has("|pfx=1"));
        check("parsed [aria-expanded] selector", has("|aria=1"));
        check(":nth-child(even) query", has("|nth=b"));
        check(":nth-child(odd) collection", has("|odd=2"));
        check(":first-child", has("|first=a"));
        check(":last-child", has("|last=c"));
        check(":not(.class)", has("|not=2"));
        check("dataset read", has("|dx=1"));
        check("dataset camelCase read", has("|camel=z"));
        check("dataset write -> data-*", has("|dy=2"));
        check("hasAttribute true", has("|has1=true"));
        check("hasAttribute false", has("|has2=false"));
        check("getAttributeNames includes parsed", has("|names=6"));
        check("matches() with descendant chain", has("|match=true"));
        check("closest() by attribute", has("|close=wrap"));
        check("closest() by class", has("|close2=mid"));
    }

    printf("[dom] %d check(s), %d failure(s)\n", checks, failed);
    printf("[dom] %s\n", failed == 0 ? "PASS" : "FAIL");
    /* Explicit exit: some engines leave the interpreter shim's state alive and
     * qemu would otherwise never terminate after the last check. */
    fflush(stdout);
    _exit(failed == 0 ? 0 : 1);
}