/* Web storage and cookie persistence checks (host harness).
 *
 * Round 12 of the browser work:
 *   - localStorage set -> document reload / app restart -> get round-trip,
 *   - sessionStorage survives a navigation in the session but not a restart,
 *   - the 64 KiB quota evicts oldest-first instead of failing,
 *   - document.cookie set/overwrite/Max-Age=0 removal/HttpOnly invisibility,
 *   - cookies persist across a restart and are attached to same-origin
 *     fetches, while a cross-origin fetch never reaches the transport.
 *
 * Renders through the real engine, so this harness links kimi_host_fs.c and
 * needs the `/disk` fixtures under the mapped root.
 *
 *   harness_storage <toolkit-dir> [disk-root]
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
extern uint64_t kimi_test_storage_restart(void);
extern void kimi_fs_root(const char *root);
extern const char *kimi_host_fetch_cookie(void);
extern int kimi_host_fetch_count(void);

static int checks;
static int failed;
static unsigned char fb[480 * 800 * 4];
static char page[65536];
static char text[16384];

static void on_alarm(int sig) {
    (void)sig;
    printf("[storage] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

static long read_fixture(const char *dir, const char *name) {
    char path[1024];
    snprintf(path, sizeof path, "%s/pages/%s", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[storage] FAIL cannot open %s\n", path);
        exit(1);
    }
    long n = (long)fread(page, 1, sizeof page - 1, f);
    fclose(f);
    page[n] = 0;
    return n;
}

static void render(const char *dir, const char *name, const char *base) {
    long n = read_fixture(dir, name);
    unsigned long w = kimi_test_render_page(page, (unsigned long)n, base, fb, sizeof fb);
    text[0] = 0;
    if (w > 0) {
        uint64_t tn = kimi_test_body_text((uint64_t)(uintptr_t)text, sizeof text - 1);
        if (tn < sizeof text) {
            text[tn] = 0;
        }
    }
    printf("[storage] %s text: %s\n", name, text);
}

static int has(const char *needle) {
    return strstr(text, needle) != NULL;
}

/* The store files are runtime state: start and end every run with none, so
 * repeated runs are deterministic and the fixture tree stays clean. */
static void clean_store(const char *root) {
    char path[1200];
    snprintf(path, sizeof path, "%s/web/localstorage.txt", root);
    unlink(path);
    snprintf(path, sizeof path, "%s/web/cookies.txt", root);
    unlink(path);
}

static void check(const char *label, int got) {
    checks++;
    if (got) {
        printf("[storage] ok   %s\n", label);
    } else {
        failed++;
        printf("[storage] FAIL %s\n", label);
    }
}

int main(int argc, char **argv) {
    const char *dir = (argc > 1) ? argv[1] : "tools/host";
    const char *root = (argc > 2) ? argv[2] : "tools/host/kimiroot";
    kimi_fs_root(root);
    clean_store(root);
    signal(SIGALRM, on_alarm);
    alarm(120);

    const char *file_base = "file:///disk/preview.html";
    const char *net_base = "https://example.test/page.html";

    /* localStorage round-trip: the set page also calls location.reload() to
     * prove that a reloaded document still sees what it wrote. */
    render(dir, "storage_set.html", file_base);
    check("set page read its value back", has("set hello"));
    render(dir, "storage_read.html", file_base);
    check("same-session read sees localStorage", has("k=hello"));
    check("sessionStorage visible in the session", has("|s=sess"));
    check("sessionStorage is separate from localStorage", has("|sk=session-hello"));
    check("escaped newline survives", has("nl=true"));
    check("escaped tab survives", has("tab=true"));
    check("escaped value length is 5", has("|esc=5"));
    check("missing key reads null", has("|miss=null"));

    /* App restart: flush, drop the in-memory table, load from disk again. */
    kimi_test_storage_restart();
    render(dir, "storage_read.html", file_base);
    check("localStorage survives an app restart", has("k=hello"));
    check("escaped value survives an app restart", has("tab=true") && has("nl=true"));
    check("sessionStorage does not survive a restart", has("|s=none"));
    check("sessionStorage key does not survive a restart", has("|sk=null"));

    /* Quota: 200 x ~500 B is well over the 64 KiB cap. */
    render(dir, "storage_quota.html", "file:///disk/quota.html");
    check("quota page ran", has("qlen="));
    check("quota kept the table below its cap", !has("qlen=200"));
    check("oldest entries were evicted", has("first=gone"));
    check("newest entry survived", has("last=present"));
    check("newest value kept its length", has("lastlen=500"));

    /* Cookies: set, overwrite, remove with Max-Age=0, HttpOnly invisible. */
    render(dir, "storage_cookies.html", net_base);
    check("cookie page ran", has("ck="));
    check("kept cookie is readable", has("b=2"));
    check("Max-Age=0 removed the cookie", !has("a=1"));
    check("HttpOnly cookie is invisible", !has("h=3"));
    check("expired cookie is not stored", !has("e=4"));

    /* Cookie persistence across a restart. */
    kimi_test_storage_restart();
    render(dir, "storage_cookie_read.html", net_base);
    check("cookie survived a restart", has("b=2"));

    /* Same-origin fetch carries the cookie; cross-origin never reaches the
     * transport (and so cannot leak it). */
    int before = kimi_host_fetch_count();
    render(dir, "storage_fetch_cross.html", net_base);
    check("cross-origin fetch is blocked", has("blocked"));
    check("cross-origin fetch never reached the transport",
          kimi_host_fetch_count() == before);

    render(dir, "storage_fetch_same.html", net_base);
    check("same-origin fetch resolved", has("same body"));
    check("same-origin request carried its cookie",
          strstr(kimi_host_fetch_cookie(), "c=9") != NULL);

    clean_store(root);

    printf("[storage] %d check(s), %d failure(s)\n", checks, failed);
    if (failed) {
        printf("[storage] FAIL\n");
    } else {
        printf("[storage] PASS\n");
    }
    fflush(stdout);
    _exit(failed ? 1 : 0);
}