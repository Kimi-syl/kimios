/* crash.c - a guest that faults on purpose.
 *
 * The host must survive it: the loader installs signal handlers around the
 * guest call, reports a clean error and never lets the fault escape into the
 * Android process. */
#include <stdio.h>

int main(void)
{
    volatile int *p = (volatile int *)0;

    printf("about to crash\n");
    fflush(stdout);
    *p = 1;
    printf("unreachable\n");
    return 0;
}