#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* In-page anchors: a "#section" link must move the viewport to that element
   instead of starting another fetch of the same page. */
extern unsigned long long kimi_test_anchor_scroll(unsigned long long html,
                                                 unsigned long long len,
                                                 unsigned long long name,
                                                 unsigned long long namelen);
extern unsigned long long kimi_test_anchor_href(void);

static char *slurp(const char *path, size_t *out_len) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) {
        fprintf(stderr, "cannot open %s\n", path);
        return NULL;
    }
    size_t cap = 1 << 20;
    char *buf = malloc(cap);
    size_t n = 0;
    for (;;) {
        if (n + 4096 > cap) {
            cap *= 2;
            buf = realloc(buf, cap);
        }
        ssize_t got = read(fd, buf + n, cap - n);
        if (got <= 0) break;
        n += (size_t)got;
    }
    close(fd);
    if (out_len) *out_len = n;
    return buf;
}

static int checks = 0;
static int fails = 0;

static void expect(const char *what, int ok) {
    checks++;
    if (!ok) {
        fails++;
        printf("  FAIL %s\n", what);
    }
}

/* bit 32 = anchor found, 33 = scroll accepted, bits 40+ = clamped scroll_y. */
static unsigned long long scroll_of(const char *html, size_t len, const char *name) {
    return kimi_test_anchor_scroll((unsigned long long)(size_t)html, len,
                                   (unsigned long long)(size_t)name, strlen(name));
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s page.html\n", argv[0]);
        return 2;
    }
    size_t len = 0;
    char *page = slurp(argv[1], &len);
    if (!page) return 2;

    /* The fixture has a long preamble, then <h2 id="target">. */
    unsigned long long hit = scroll_of(page, len, "target");
    printf("[host] anchor #target: value=%llu found=%d accepted=%d scroll_y=%llu\n",
           hit, (int)((hit >> 32) & 1), (int)((hit >> 33) & 1),
           (unsigned long long)(hit >> 40));
    expect("anchor target found", ((hit >> 32) & 1) == 1);
    expect("anchor scroll accepted", ((hit >> 33) & 1) == 1);
    expect("anchor offset is positive", (hit & 0xffffffffu) > 1);
    /* The fixture puts the target far below the fold, so the clamp must not
       shove it back to zero. */
    expect("scrolled past the fold", (hit >> 40) > 100);

    unsigned long long miss = scroll_of(page, len, "no-such-anchor");
    printf("[host] anchor #no-such-anchor: value=%llu (expect 0)\n", miss);
    expect("unknown anchor reports nothing", miss == 0);

    /* A fragment-only href must resolve to the very same document, not to a
       second copy of it with "#target" glued on. */
    unsigned long long same = kimi_test_anchor_href();
    printf("[host] fragment href resolve: %llu\n", same);
    expect("fragment href stays on the document", same == 1);

    printf("[host] anchor: %d checks, %d failed\n", checks, fails);
    free(page);
    return fails == 0 ? 0 : 1;
}