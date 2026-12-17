#include <stdio.h>

/* Absolute pointers in .data force real base relocations. */
static const char *const msgs[] = {"one", "two", "three"};

typedef int (*triple_fn)(int);

static int triple(int x)
{
    return x * 3;
}

int main(void)
{
    triple_fn f = triple;
    int i;

    for (i = 0; i < 3; i++)
        printf("%s\n", msgs[i]);
    printf("triple=%d\n", f(14));
    return 0;
}