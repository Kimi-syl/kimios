/* atexit_order.c - registered handlers must run in reverse order at exit. */
#include <stdio.h>
#include <stdlib.h>

static void first(void)
{
    printf("handler=first\n");
}

static void second(void)
{
    printf("handler=second\n");
}

static void third(void)
{
    printf("handler=third\n");
}

int main(void)
{
    if (atexit(first) != 0 || atexit(second) != 0 || atexit(third) != 0) {
        printf("register=fail\n");
        return 1;
    }
    printf("main=done\n");
    return 0;
}