/* Host harness: dump the radio-group DOM/fragment state after a tap. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

extern uint64_t kimi_test_forms_probe(const char *html, unsigned long len,
                                      char *out, unsigned long cap);

int main(int argc, char **argv) {
    if (argc < 2) {
        printf("[probe] usage: %s <page.html>\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        printf("[probe] cannot open %s\n", argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *page = malloc((size_t)n + 1);
    if (!page || fread(page, 1, (size_t)n, f) != (size_t)n) {
        printf("[probe] read failed\n");
        return 2;
    }
    fclose(f);
    page[n] = 0;
    char rep[520];
    memset(rep, 0, sizeof(rep));
    uint64_t got = kimi_test_forms_probe(page, (unsigned long)n, rep,
                                         (unsigned long)sizeof(rep));
    printf("[probe] %lu bytes\n%s\n", (unsigned long)got, rep);
    return 0;
}