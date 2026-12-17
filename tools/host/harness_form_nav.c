/* Form serialization and reload/history intent checks (host harness).
 *
 * This is separate from harness_forms.c (which drives form fields through the
 * shell input path); this one exercises the pure module API:
 *
 *   - GET submission builds `?a=b&c=d` with percent-encoding,
 *   - POST submission carries an `application/x-www-form-urlencoded` body,
 *   - the submitter's own pair is included only for the control that submitted,
 *   - unchecked checkboxes are skipped, `<select>` uses its selected option,
 *   - `<textarea>` contributes its text,
 *   - Enter in a text input submits, a click on it does not,
 *   - `location.reload()` / `history.back()` / `history.forward()` set the
 *     pending intent the shell drains with `web::nav::take_request`, and
 *     history is bounded at 32 entries.
 *
 * It parses the fixtures with the real parser but needs no `/disk`, so it
 * links no bridge and supplies its own syscall stubs.
 *
 *   harness_form_nav <toolkit-dir>
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>

extern unsigned long long kimi_test_forms_load(const char *html, unsigned long len,
                                               const char *base);
extern unsigned long long kimi_test_form_submit_by_id(const char *id, char *out,
                                                      unsigned long cap,
                                                      unsigned long enter);
extern unsigned long long kimi_test_form_submit_index(unsigned long index, char *out,
                                                      unsigned long cap);
extern void kimi_test_nav_reset(void);
extern unsigned long long kimi_test_nav_push(const char *url);
extern unsigned long long kimi_test_nav_take(char *out, unsigned long cap);
extern unsigned long long kimi_test_nav_current(char *out, unsigned long cap);
extern unsigned long long kimi_test_js_eval(const char *src, unsigned long len,
                                            char *out, unsigned long cap);
extern unsigned long long kimi_test_js_status(void);

static int checks;
static int failed;
static char page[65536];
static char out[8192];
static char url[1024];

static void on_alarm(int sig) {
    (void)sig;
    printf("[forms_nav] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

static long read_fixture(const char *dir, const char *name) {
    char path[1024];
    snprintf(path, sizeof path, "%s/pages/%s", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("[forms_nav] FAIL cannot open %s\n", path);
        exit(1);
    }
    long n = (long)fread(page, 1, sizeof page - 1, f);
    fclose(f);
    page[n] = 0;
    return n;
}

static void check(const char *label, int got) {
    checks++;
    if (got) {
        printf("[forms_nav] ok   %s\n", label);
    } else {
        failed++;
        printf("[forms_nav] FAIL %s\n", label);
    }
}

static void check_str(const char *label, const char *want) {
    checks++;
    if (strcmp(out, want) == 0) {
        printf("[forms_nav] ok   %s\n", label);
    } else {
        failed++;
        printf("[forms_nav] FAIL %s: got \"%s\" want \"%s\"\n", label, out, want);
    }
}

static void load(const char *dir, const char *name, const char *base) {
    long n = read_fixture(dir, name);
    unsigned long long forms = kimi_test_forms_load(page, (unsigned long)n, base);
    (void)forms;
}

static void submit_id(const char *id, unsigned long enter) {
    out[0] = 0;
    unsigned long long n =
        kimi_test_form_submit_by_id(id, out, sizeof out - 1, enter);
    if (n < sizeof out) {
        out[n] = 0;
    }
}

static int js_eval(const char *src) {
    char r[256];
    unsigned long long n =
        kimi_test_js_eval(src, (unsigned long)strlen(src), r, sizeof r - 1);
    if (n < sizeof r) {
        r[n] = 0;
    }
    return (int)kimi_test_js_status();
}

int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : "tools/host";
    signal(SIGALRM, on_alarm);
    alarm(120);

    /* --- GET: click on a submit input ------------------------------------ */
    load(dir, "form_get.html", "https://example.test/page.html");
    submit_id("go", 0);
    check_str("click submit input builds the GET query",
              "GET https://example.test/search?q=hello%20world&lang=en&remember=yes&size=20&notes=note&go=Go");

    /* Implicit submission (no submitter) keeps the same fields minus `go`. */
    out[0] = 0;
    unsigned long long n = kimi_test_form_submit_index(0, out, sizeof out - 1);
    if (n < sizeof out) {
        out[n] = 0;
    }
    check_str("implicit submit omits the submitter pair",
              "GET https://example.test/search?q=hello%20world&lang=en&remember=yes&size=20&notes=note");

    /* --- POST: click on a submit button ---------------------------------- */
    load(dir, "form_post.html", "https://example.test/page.html");
    submit_id("sbtn", 0);
    check_str("click submit button builds the POST body",
              "POST https://example.test/submit\nuser=a%20b&pwd=p%40ss&enc=a%20b%26c%3Dd%2Fe%3Ff&go=send");

    out[0] = 0;
    n = kimi_test_form_submit_index(0, out, sizeof out - 1);
    if (n < sizeof out) {
        out[n] = 0;
    }
    check_str("POST implicit submit omits the button pair",
              "POST https://example.test/submit\nuser=a%20b&pwd=p%40ss&enc=a%20b%26c%3Dd%2Fe%3Ff");

    /* --- Enter vs click on a text input ---------------------------------- */
    load(dir, "form_enter.html", "https://example.test/enter.html");
    submit_id("q", 1);
    check_str("Enter in a text input submits with the document URL",
              "GET https://example.test/enter.html?q=x");

    submit_id("q", 0);
    check("a click on a text input does not submit", out[0] == 0);

    submit_id("loose", 1);
    check("an input outside a form does not submit", out[0] == 0);

    submit_id("nope", 0);
    check("an unknown id does not submit", out[0] == 0);

    /* --- reload / history intents ---------------------------------------- */
    kimi_test_nav_reset();
    kimi_test_nav_push("https://example.test/a");
    kimi_test_nav_push("https://example.test/b");
    kimi_test_nav_push("https://example.test/c");

    check("three pushes make three entries",
          kimi_test_nav_push("https://example.test/c") == 3);

    js_eval("history.back()");
    unsigned long long kind = kimi_test_nav_take(out, sizeof out - 1);
    check("history.back() queues a Back intent", kind == 2);
    check_str("Back points at the previous entry", "https://example.test/b");

    js_eval("history.forward()");
    kind = kimi_test_nav_take(out, sizeof out - 1);
    check("history.forward() queues a Forward intent", kind == 3);
    check_str("Forward points at the next entry", "https://example.test/c");

    js_eval("location.reload()");
    kind = kimi_test_nav_take(out, sizeof out - 1);
    check("location.reload() queues a Reload intent", kind == 1);
    check_str("Reload points at the current entry", "https://example.test/c");

    check("the intent is drained once",
          kimi_test_nav_take(out, sizeof out - 1) == 0);

    /* Walking back past the oldest entry is a no-op. */
    js_eval("history.back()");
    kimi_test_nav_take(out, sizeof out - 1);
    js_eval("history.back()");
    kimi_test_nav_take(out, sizeof out - 1);
    js_eval("history.back()");
    check("Back at the oldest entry is a no-op",
          kimi_test_nav_take(out, sizeof out - 1) == 0);

    /* History is bounded: 40 pushes keep the newest 32. */
    kimi_test_nav_reset();
    for (int i = 0; i < 40; i++) {
        char u[64];
        snprintf(u, sizeof u, "https://example.test/p%d", i);
        kimi_test_nav_push(u);
    }
    out[0] = 0;
    unsigned long long cn = kimi_test_nav_current(out, sizeof out - 1);
    if (cn < sizeof out) {
        out[cn] = 0;
    }
    check("history is bounded at 32 entries",
          kimi_test_nav_push("https://example.test/p39") == 32);
    check_str("the newest entry is the current one", "https://example.test/p39");

    printf("[forms_nav] %d check(s), %d failure(s)\n", checks, failed);
    if (failed) {
        printf("[forms_nav] FAIL\n");
        return 1;
    }
    printf("[forms_nav] PASS\n");
    return 0;
}