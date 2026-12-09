/* Font-family classification checks for the cascade (host test).
 *
 * The engine has one bitmap atlas per family class, so a sheet's
 * `font-family` collapses to Style::font_kind (0 serif/default, 1 sans,
 * 2 monospace). This harness renders small inline pages and asserts the
 * class reached the right node, including inheritance and the `font`
 * shorthand.
 */
#include <stdio.h>
#include <string.h>

extern unsigned long long kimi_test_render_page(const char *html, unsigned long len,
                                                const char *base, unsigned char *out,
                                                unsigned long cap);
extern unsigned long long kimi_test_node_count(void);
extern unsigned long long kimi_test_node_tag_name(unsigned idx, char *out, unsigned cap);
extern long long kimi_test_style_word(unsigned idx, unsigned field);
void kimi_fs_root(const char *root);

static unsigned char g_fb[480 * 800 * 4];
static int g_fail;

#define KIND_OF(i) ((int)kimi_test_style_word((i), 18))
#define SIZE_OF(i) ((int)kimi_test_style_word((i), 11))

static unsigned render(const char *html) {
    return (unsigned)kimi_test_render_page(html, (unsigned long)strlen(html),
                                           "file:///disk/preview.html", g_fb,
                                           sizeof g_fb);
}

/* Find the nth element with this tag name (0 = first). */
static int find_tag(const char *tag, unsigned nth) {
    unsigned cnt = (unsigned)kimi_test_node_count();
    unsigned i;
    unsigned seen = 0;
    for (i = 0; i < cnt; i++) {
        char name[24];
        unsigned n = (unsigned)kimi_test_node_tag_name(i, name, sizeof name - 1);
        name[n] = 0;
        if (n && strcmp(name, tag) == 0) {
            if (seen == nth) {
                return (int)i;
            }
            seen++;
        }
    }
    return -1;
}

static void check(const char *label, int got, int want) {
    if (got == want) {
        printf("[fontkind] ok   %-46s got=%d\n", label, got);
    } else {
        printf("[fontkind] FAIL %-46s got=%d want=%d\n", label, got, want);
        g_fail++;
    }
}

int main(int argc, char **argv) {
    int body, p, code, div, span;
    kimi_fs_root(argc > 1 ? argv[1] : "/tmp/kimiroot");

    /* 1. Verdana on body -> sans. */
    render("<html><head><style>body{font-family:Verdana}</style></head>"
           "<body><p>x</p></body></html>");
    body = find_tag("body", 0);
    check("body{font-family:Verdana}", KIND_OF(body), 1);

    /* 2. monospace on code -> monospace. */
    render("<html><head><style>body{font-family:Verdana}"
           "code{font-family:monospace}</style></head>"
           "<body><p><code>x</code></p></body></html>");
    code = find_tag("code", 0);
    check("code{font-family:monospace}", KIND_OF(code), 2);

    /* 3. Georgia explicitly resets an inherited sans back to serif. */
    render("<html><head><style>body{font-family:Verdana}"
           "p{font-family:Georgia}</style></head><body><p>x</p></body></html>");
    body = find_tag("body", 0);
    p = find_tag("p", 0);
    check("body{font-family:Verdana}", KIND_OF(body), 1);
    check("p{font-family:Georgia} over an inherited sans", KIND_OF(p), 0);

    /* 4. An unknown web font is skipped, not treated as final. */
    render("<html><head><style>div{font-family:\"X Unknown\", sans-serif}"
           "</style></head><body><div>x</div></body></html>");
    div = find_tag("div", 0);
    check("div{font-family:\"X Unknown\", sans-serif}", KIND_OF(div), 1);

    /* 5. The class inherits into a nested span with no rule of its own. */
    render("<html><head><style>body{font-family:Verdana}</style></head>"
           "<body><div><span>s</span></div></body></html>");
    span = find_tag("span", 0);
    check("nested span inherits body sans", KIND_OF(span), 1);

    /* 6. The `font` shorthand sets size and class together. */
    render("<html><head><style>p{font:13px/1.4 monospace}</style></head>"
           "<body><p>x</p></body></html>");
    p = find_tag("p", 0);
    check("font:13px/1.4 monospace -> size", SIZE_OF(p), 13);
    check("font:13px/1.4 monospace -> kind", KIND_OF(p), 2);

    /* 7. A family whose text cannot load must not change the size, and the
     *    next candidate still classifies. */
    render("<html><head><style>body{font:100% \"Trebuchet MS\", sans-serif}"
           "</style></head><body><p>x</p></body></html>");
    body = find_tag("body", 0);
    check("font:100% \"Trebuchet MS\", sans-serif -> size", SIZE_OF(body), 16);
    check("font:100% \"Trebuchet MS\", sans-serif -> kind", KIND_OF(body), 1);

    /* 8. Default (no declaration) stays the default serif class. */
    render("<html><body><p>x</p></body></html>");
    p = find_tag("p", 0);
    check("no font-family declaration", KIND_OF(p), 0);

    if (g_fail) {
        printf("[fontkind] FAIL (%d failure(s))\n", g_fail);
        return 1;
    }
    printf("[fontkind] PASS\n");
    return 0;
}