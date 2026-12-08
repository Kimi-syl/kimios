/* `fetch()` / `XMLHttpRequest` checks (host harness).
 *
 * Covers round 11 of the browser work:
 *   - fetch(url).then(r => r.json()).then(d => ...) mutates the DOM,
 *   - a fetch that fails rejects, and the rejection handler runs,
 *   - a cross-origin fetch is rejected without a request being attempted,
 *   - XMLHttpRequest loads the same file and fires onload.
 *
 * Renders through the real engine, which needs the filesystem bridge for the
 * `/disk` fixtures, so this harness links kimi_host_fs.c (no local stubs).
 *
 *   harness_jsfetch <toolkit-dir> [disk-root]
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

extern unsigned long long kimi_test_render_page(const char *html, unsigned long len,
                                                const char *base, unsigned char *out,
                                                unsigned long cap);
extern uint64_t kimi_test_body_text(uint64_t out, uint64_t cap);
extern void kimi_fs_root(const char *root);

static int checks;
static int failed;
static unsigned char fb[480 * 800 * 4];
static char page[65536];
static char text[16384];

static void on_alarm(int sig) {
    (void)sig;
    printf("[jsfetch] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

static long read_fixture(const char *dir, const char *name) {
    char path[1024];
    snprintf(path, sizeof path, "%s/pages/%s", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[jsfetch] FAIL cannot open %s\n", path);
        exit(1);
    }
    long n = (long)fread(page, 1, sizeof page - 1, f);
    fclose(f);
    page[n] = 0;
    return n;
}

static void render(const char *dir, const char *name) {
    long n = read_fixture(dir, name);
    unsigned long w = kimi_test_render_page(page, (unsigned long)n,
                                            "file:///disk/preview.html", fb, sizeof fb);
    text[0] = 0;
    if (w > 0) {
        uint64_t tn = kimi_test_body_text((uint64_t)(uintptr_t)text, sizeof text - 1);
        if (tn < sizeof text) {
            text[tn] = 0;
        }
    }
    printf("[jsfetch] %s text: %s\n", name, text);
}

static int has(const char *needle) {
    return strstr(text, needle) != NULL;
}

static void check(const char *label, int got) {
    checks++;
    if (got) {
        printf("[jsfetch] ok   %s\n", label);
    } else {
        failed++;
        printf("[jsfetch] FAIL %s\n", label);
    }
}

int main(int argc, char **argv) {
    const char *dir = (argc > 1) ? argv[1] : "tools/host";
    if (argc > 2) {
        kimi_fs_root(argv[2]);
    }
    signal(SIGALRM, on_alarm);
    alarm(60);

    render(dir, "js_fetch.html");
    check("fetch json callback set the count", has("items 2"));
    check("fetch json callback read the array", has("alpha/beta"));
    check("a failed fetch rejects", has("rejected"));
    check("a failed fetch does not fulfil", !has("unexpected"));

    render(dir, "js_fetch_fail.html");
    check("cross-origin fetch is rejected", has("blocked"));
    check("cross-origin fetch does not fulfil", !has("unexpected"));

    render(dir, "js_xhr.html");
    check("xhr onload ran with status 200", has("xhr 200"));
    check("xhr responseText holds the body", has("has alpha"));

    printf("[jsfetch] %d check(s), %d failure(s)\n", checks, failed);
    if (failed) {
        printf("[jsfetch] FAIL\n");
    } else {
        printf("[jsfetch] PASS\n");
    }
    fflush(stdout);
    _exit(failed ? 1 : 0);
}