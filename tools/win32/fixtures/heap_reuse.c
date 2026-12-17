#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* The layer keeps a sorted registry of live guest heap blocks.  When a block
 * was freed and the very next allocation landed on the same address, the stale
 * entry used to stay in the array and shadow the new one, so realloc() believed
 * the block had size 0 and copied no bytes.  busybox sort showed this as every
 * other line turning into an empty string.
 *
 * This fixture forces exactly that pattern and checks the payload survives a
 * shrink and a grow. */
int main(void)
{
    char *a = (char *)malloc(64);
    char *b;
    char *c;
    char big[200];

    if (!a)
        return 1;
    strcpy(a, "apple");
    free(a);
    b = (char *)malloc(64); /* very likely the same block as `a` */
    if (!b)
        return 1;
    strcpy(b, "banana");
    c = (char *)realloc(b, 8); /* shrink: payload must be copied */
    if (!c) {
        printf("realloc-shrink=failed\n");
        return 1;
    }
    printf("shrink=%s\n", c);

    memset(c, 'x', 7);
    c[7] = 0;
    c = (char *)realloc(c, 150); /* grow: payload must be copied */
    if (!c) {
        printf("realloc-grow=failed\n");
        return 1;
    }
    printf("grow=%s\n", c);

    /* The same pattern through a second live allocation, so a registry that
     * merely remembers one address does not pass by accident. */
    free(c);
    memset(big, 'A', sizeof(big) - 1);
    big[sizeof(big) - 1] = 0;
    c = (char *)malloc(sizeof(big));
    if (!c)
        return 1;
    memcpy(c, big, sizeof(big));
    free(c);
    c = (char *)malloc(32);
    if (!c)
        return 1;
    strcpy(c, "kept");
    c = (char *)realloc(c, 64);
    if (!c)
        return 1;
    printf("again=%s\n", c);
    free(c);
    return 0;
}