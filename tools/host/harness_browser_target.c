/* Address-bar classification and search-URL building.
 *
 * A phone keyboard cannot type "https://", so the browser has to tell a URL
 * from a query on its own: "example.com" is opened, "rust waker" is searched.
 * Getting this wrong is the difference between a browser and a text field, so
 * every rule is pinned here.
 *
 * Exit code 0 = all checks passed.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

extern uint64_t kimi_test_browser_target(uint64_t text, uint64_t len, uint64_t out, uint64_t cap);

static int failures;

/* type: 'a' = address (nothing written), 's' = search (URL compared). */
static void check(const char *input, char type, const char *want) {
    char out[320];
    memset(out, 0, sizeof out);
    uint64_t r = kimi_test_browser_target((uint64_t)input, strlen(input),
                                          (uint64_t)out, sizeof out);
    uint64_t kind = r & 0xff;
    uint64_t n = r >> 8;

    if (type == 'a') {
        if (kind != 0) {
            printf("FAIL \"%s\": expected an address, got kind=%llu\n", input,
                   (unsigned long long)kind);
            failures++;
        }
        return;
    }
    if (kind != 1) {
        printf("FAIL \"%s\": expected a search, got kind=%llu\n", input,
               (unsigned long long)kind);
        failures++;
        return;
    }
    if (n != strlen(want) || memcmp(out, want, n) != 0) {
        printf("FAIL \"%s\": url \"%.*s\" != \"%s\"\n", input, (int)n, out, want);
        failures++;
    }
}

int main(void) {
    /* Addresses: scheme, path, dotted host, host with a numeric port. */
    check("example.com", 'a', 0);
    check("www.example.com", 'a', 0);
    check("https://example.com/a/b?c=d", 'a', 0);
    check("http://localhost:8000/x", 'a', 0);
    check("localhost:8080", 'a', 0);
    check("192.168.1.1", 'a', 0);
    check("/disk/site/index.html", 'a', 0);
    check("file:///disk/site/index.html", 'a', 0);

    /* Queries: bare words, phrases, and things that only look like a scheme. */
    check("rust", 's', "https://lite.duckduckgo.com/lite/?q=rust");
    check("rust waker", 's', "https://lite.duckduckgo.com/lite/?q=rust+waker");
    check("  spaced  query  ", 's',
          "https://lite.duckduckgo.com/lite/?q=++spaced++query++");
    check("foo:bar", 's', "https://lite.duckduckgo.com/lite/?q=foo%3Abar");
    check("a&b=c", 's', "https://lite.duckduckgo.com/lite/?q=a%26b%3Dc");
    check("100% sure", 's', "https://lite.duckduckgo.com/lite/?q=100%25+sure");
    check("caf\u00e9", 's', "https://lite.duckduckgo.com/lite/?q=caf%C3%A9");

    if (failures == 0) {
        printf("[host] browser_target: 15 checks passed\n");
        return 0;
    }
    printf("[host] browser_target: %d FAILED\n", failures);
    return 1;
}