/*
 * Host harness: form-control state machine (caret, textarea, select, Tab).
 *
 * Loads a form page through the real engine and drives the control state
 * machine directly (kimi_test_forms_ui in kimi-gui/src/web/engine.rs), which is
 * the only way a host process can assert caret insertion, the select menu and
 * the Tab focus order without a device.
 *
 * argv[1] page html path (host filesystem)
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_forms_ui(const char *html, unsigned long len, char *out,
                                   unsigned long cap);

int main(int argc, char **argv)
{
    if (argc < 2) {
        printf("[ui] usage: %s <page.html>\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        printf("[ui] cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (size <= 0) {
        fclose(f);
        printf("[ui] empty page\n");
        return 2;
    }
    char *page = (char *)malloc((size_t)size + 1);
    if (!page) {
        fclose(f);
        printf("[ui] out of memory\n");
        return 2;
    }
    if (fread(page, 1, (size_t)size, f) != (size_t)size) {
        fclose(f);
        free(page);
        printf("[ui] short read\n");
        return 2;
    }
    fclose(f);

    static char msg[1024];
    memset(msg, 0, sizeof msg);
    uint64_t bits = kimi_test_forms_ui(page, (unsigned long)size, msg, sizeof msg);
    free(page);

    printf("[ui] report:\n%s", msg);
    const uint64_t want = 1u | 2u | 4u | 8u | 16u | 32u | 64u | 128u | 256u | 512u | 1024u | 2048u;
    if ((bits & want) != want) {
        printf("[ui] FAIL bits=0x%llx missing=0x%llx\n",
               (unsigned long long)bits, (unsigned long long)(want & ~bits));
        return 1;
    }
    printf("[ui] ok bits=0x%llx\n", (unsigned long long)bits);
    return 0;
}