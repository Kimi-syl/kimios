/* Host harness: does tapping the address bar take the keyboard off a page
 * control?
 *
 * The reader taps a text field (so the page owns the keyboard), then taps the
 * address pill and types. Before the fix the keystrokes kept going into the
 * form field and the URL never changed; this harness reproduces exactly that
 * sequence through the real input path and reports which branch saw them.
 *
 *   harness_browser_addr <page.html>
 *
 * Prints the flag bitfield from kimi_test_browser_addr and PASS/FAIL.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_browser_addr(uint64_t html, uint64_t len,
                                       uint64_t base, uint64_t baselen);

/* libkimi routes hosted syscalls through these. The page is handed in from
 * memory, so image loads simply report "unavailable" and are skipped. */
uint64_t kimi_host_cntpct(void) { return 0; }
uint64_t kimi_host_syscall(uint64_t number, uint64_t a0, uint64_t a1,
                           uint64_t a2, uint64_t a3) {
    (void)number; (void)a0; (void)a1; (void)a2; (void)a3;
    return (uint64_t)-1;
}

static char *slurp(const char *path, size_t *len_out) {
    FILE *f = fopen(path, "rb");
    if (!f) return 0;
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return 0; }
    long n = ftell(f);
    if (n < 0) { fclose(f); return 0; }
    rewind(f);
    char *buf = malloc((size_t)n + 1);
    if (!buf) { fclose(f); return 0; }
    size_t got = fread(buf, 1, (size_t)n, f);
    fclose(f);
    buf[got] = 0;
    *len_out = got;
    return buf;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <page.html>\n", argv[0]);
        return 2;
    }
    size_t len = 0;
    char *html = slurp(argv[1], &len);
    if (!html || len == 0) {
        fprintf(stderr, "[host] cannot read %s\n", argv[1]);
        return 2;
    }
    /* The page's own directory is its base, so relative images resolve the way
     * they do when the reader opens the file. */
    char base[512];
    const char *slash = strrchr(argv[1], '/');
    if (slash) {
        size_t dirlen = (size_t)(slash - argv[1]);
        if (dirlen >= sizeof(base)) dirlen = sizeof(base) - 1;
        memcpy(base, argv[1], dirlen);
        base[dirlen] = 0;
    } else {
        strcpy(base, ".");
    }
    uint64_t flags = kimi_test_browser_addr((uint64_t)(uintptr_t)html,
                                           (uint64_t)len,
                                           (uint64_t)(uintptr_t)base,
                                           (uint64_t)strlen(base));
    free(html);
    if (flags == UINT64_MAX) {
        printf("[host] addr=setup-failed (base is not valid UTF-8)\n");
        return 1;
    }
    if (flags == UINT64_MAX - 1) {
        printf("[host] addr=setup-failed (page has no text field)\n");
        return 1;
    }
    printf("[host] addr=0x%llx editing=%d page_focus=%d url_typed=%d "
           "engine_blurred=%d setup_focus=%d osk=%d\n",
           (unsigned long long)flags,
           flags & 1 ? 1 : 0, flags & 2 ? 1 : 0, flags & 4 ? 1 : 0,
           flags & 8 ? 1 : 0, flags & 16 ? 1 : 0, flags & 32 ? 1 : 0);
    /* The sequence only proves anything if the page really had the keyboard
     * first (setup_focus), and success needs: address editing, no page focus,
     * the typed text in the URL, and the engine focus cleared. */
    uint64_t need = 1 | 4 | 8 | 16;
    if ((flags & need) != need || (flags & 2) != 0) {
        printf("FAIL (want bits 0x%llx, page focus clear)\n",
               (unsigned long long)need);
        return 1;
    }
    printf("PASS\n");
    return 0;
}