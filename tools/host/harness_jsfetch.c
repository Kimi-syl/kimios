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
/* Request recorded by the mocked download slot (kimi_host_fs.c). */
extern const char *kimi_host_fetch_url(void);
extern const char *kimi_host_fetch_body(void);
extern const char *kimi_host_fetch_ctype(void);
extern const char *kimi_host_fetch_reqhdr(void);
extern int kimi_host_fetch_count(void);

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

/* Render with an explicit document URL so a same-origin `http(s)` fetch is
 * allowed (the slot transport only runs for network URLs). */
static void render_base(const char *dir, const char *name, const char *base) {
    long n = read_fixture(dir, name);
    unsigned long w = kimi_test_render_page(page, (unsigned long)n, base, fb, sizeof fb);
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

    /* POST through the reserved slot: body and Content-Type must reach the
     * transport, the JSON response must decode, and a 404 must resolve with
     * ok === false instead of rejecting. */
    render_base(dir, "js_fetch_post.html", "https://example.test/page.html");
    check("post fetch resolved with status 200", has("status 200"));
    check("post response body decoded as json", has("count 2"));
    check("404 resolves with ok false", has("ok false code 404"));
    check("404 does not reject", !has("rejected"));
    check("post body forwarded", strcmp(kimi_host_fetch_body(), "name=kimi&mode=post") == 0);
    check("post content type forwarded",
          strcmp(kimi_host_fetch_ctype(), "application/x-www-form-urlencoded") == 0);
    check("slot transport used", kimi_host_fetch_count() >= 2);

    /* XHR now travels on the same fetch transport: status/responseURL come from
     * the captured headers and the request headers go through the whitelist. */
    render_base(dir, "js_xhr_headers.html", "https://example.test/page.html");
    check("xhr via fetch transport reports 200", has("xhr2 200"));
    check("xhr responseURL is the request url", has("url https://example.test/api.json"));
    check("xhr getResponseHeader sees content-type", has("hdr application/json"));
    const char *rh = kimi_host_fetch_reqhdr();
    check("xhr whitelisted header forwarded", strstr(rh, "X-Requested-With: kimi-xhr") != NULL);
    check("xhr authorization forwarded", strstr(rh, "Authorization: Bearer t0ken") != NULL);
    check("xhr cookie not forwarded", strstr(rh, "Cookie") == NULL);
    check("xhr non-whitelisted header dropped", strstr(rh, "Dropped-Header") == NULL);

    /* fetch init headers: the whitelist admits Accept, drops the unknown name. */
    int before = kimi_host_fetch_count();
    render_base(dir, "js_fetch_headers.html", "https://example.test/page.html");
    check("fetch headers reached the transport", kimi_host_fetch_count() == before + 1);
    check("fetch accept forwarded", strstr(kimi_host_fetch_reqhdr(), "Accept: application/json") != NULL);
    check("fetch unknown header dropped", strstr(kimi_host_fetch_reqhdr(), "X-Bogus") == NULL);
    check("fetch response url is the request url", has("fname true code 200"));

    /* A queued XHR + fetch pair on the single transfer slot: both complete. */
    render_base(dir, "js_queue.html", "https://example.test/page.html");
    check("queued xhr completed", has("both "));
    check("queued xhr status", has("x200"));
    check("queued fetch status", has("f200"));

    printf("[jsfetch] %d check(s), %d failure(s)\n", checks, failed);
    if (failed) {
        printf("[jsfetch] FAIL\n");
    } else {
        printf("[jsfetch] PASS\n");
    }
    fflush(stdout);
    _exit(failed ? 1 : 0);
}