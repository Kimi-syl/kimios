/*
 * Host harness: form controls end to end.
 *
 * Loads a page containing a GET form, focuses its text field, types into it and
 * activates the submit button, then checks that the engine navigated to the
 * expected URL. The submit target must exist inside the disk root.
 *
 * argv[1] page html path (host filesystem)
 * argv[2] disk root (for /disk/... lookups and the submit target)
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t kimi_test_form_submit(uint64_t html, uint64_t len, uint64_t base,
                                      uint64_t baselen, uint64_t text,
                                      uint64_t textlen, uint64_t want,
                                      uint64_t wantlen, uint64_t out, uint64_t cap);
void kimi_fs_root(const char *root);

int main(int argc, char **argv)
{
    if (argc < 3) {
        printf("[forms] usage: %s <page.html> <disk-root>\n", argv[0]);
        return 2;
    }
    kimi_fs_root(argv[2]);

    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        printf("[forms] cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (size <= 0) {
        fclose(f);
        printf("[forms] empty page\n");
        return 2;
    }
    unsigned char *page = (unsigned char *)malloc((size_t)size + 1);
    if (!page) {
        fclose(f);
        printf("[forms] out of memory\n");
        return 2;
    }
    if (fread(page, 1, (size_t)size, f) != (size_t)size) {
        fclose(f);
        free(page);
        printf("[forms] short read\n");
        return 2;
    }
    fclose(f);

    static const char base[] = "file:///disk/form_submit.html";
    static const char text[] = "hello";
    /* `set_url` canonicalises a local document to its /disk path. */
    static const char want[] = "/disk/form_ok.html?q=hello";
    static char msg[256];

    memset(msg, 0, sizeof msg);
    uint64_t r = kimi_test_form_submit((uint64_t)(uintptr_t)page, (uint64_t)size,
                                       (uint64_t)(uintptr_t)base,
                                       (uint64_t)(sizeof base - 1),
                                       (uint64_t)(uintptr_t)text,
                                       (uint64_t)(sizeof text - 1),
                                       (uint64_t)(uintptr_t)want,
                                       (uint64_t)(sizeof want - 1),
                                       (uint64_t)(uintptr_t)msg,
                                       (uint64_t)(sizeof msg - 1));
    free(page);

    if (r == 0) {
        printf("[forms] submit ok url=%s\n", want);
        return 0;
    }
    printf("[forms] FAIL result=%llu msg=\"%s\"\n",
           (unsigned long long)(r & 0xffffffffu), msg);
    return 1;
}