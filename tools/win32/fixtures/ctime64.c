#include <stdio.h>
#include <string.h>
#include <time.h>

/* _ctime64 takes only the time pointer and returns a CRT-owned buffer.  The
 * layer used to declare it as (time, buf) and return NULL whenever the guest
 * happened to leave a junk second argument in rdx, which is how busybox's
 * `ls -l` got 0x4 and then crashed formatting "%s". */
int main(void)
{
    __time64_t t = 1700000000; /* 2023-11-14 22:13:20 UTC */
    char *s = _ctime64(&t);
    size_t n;

    if (!s) {
        printf("ctime=null\n");
        return 1;
    }
    n = strlen(s);
    printf("len=%u newline=%d year=%d\n", (unsigned)n,
           (int)(n > 0 && s[n - 1] == '\n'), strstr(s, "2023") != NULL ? 1 : 0);
    return 0;
}