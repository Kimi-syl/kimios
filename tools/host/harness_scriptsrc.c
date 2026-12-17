/* External `<script src>` checks (host harness).
 *
 * Covers round 10 of the browser work:
 *   - a classic external script is fetched, executed and runs BEFORE the
 *     inline script that follows it (the inline one reads its global),
 *   - a 404 external script logs and counts as done, so the next script still
 *     runs,
 *   - `type="module"` is not executed (no module loader), with one log line.
 *
 * Renders through the real engine, which needs the filesystem bridge for the
 * script file under /disk, so this harness links kimi_host_fs.c (no local
 * stubs here: that would clash).
 *
 *   harness_scriptsrc <toolkit-dir> [disk-root]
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
    printf("[scriptsrc] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

static long read_fixture(const char *dir, const char *name) {
    char path[1024];
    snprintf(path, sizeof path, "%s/pages/%s", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[scriptsrc] FAIL cannot open %s\n", path);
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
    printf("[scriptsrc] %s text: %s\n", name, text);
}

static int has(const char *needle) {
    return strstr(text, needle) != NULL;
}

static void check(const char *label, int got) {
    checks++;
    if (got) {
        printf("[scriptsrc] ok   %s\n", label);
    } else {
        failed++;
        printf("[scriptsrc] FAIL %s\n", label);
    }
}

int main(int argc, char **argv) {
    const char *dir = (argc > 1) ? argv[1] : "tools/host";
    if (argc > 2) {
        kimi_fs_root(argv[2]);
    }
    signal(SIGALRM, on_alarm);
    alarm(60);

    render(dir, "js_src.html");
    check("external script ran before the inline script", has("inline saw 42"));
    check("module script is not executed", !has("module ran"));

    render(dir, "js_src_fail.html");
    check("404 script does not stop the following script", has("still ran"));

    printf("[scriptsrc] %d check(s), %d failure(s)\n", checks, failed);
    if (failed) {
        printf("[scriptsrc] FAIL\n");
    } else {
        printf("[scriptsrc] PASS\n");
    }
    fflush(stdout);
    _exit(failed ? 1 : 0);
}