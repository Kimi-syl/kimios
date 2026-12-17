/* crt.c - CRT surface: atexit, snprintf, environment, exit codes.
 *
 * Exercises the startup pieces the MinGW CRT really needs (__getmainargs,
 * _initterm, _cexit, atexit, __p___argv) plus narrow formatting into a buffer.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void bye(void)
{
    printf("atexit handler ran\n");
}

int main(int argc, char **argv)
{
    char buf[128];
    int n;
    const char *env = getenv("KIMI_GUEST_ENV");

    n = snprintf(buf, sizeof(buf), "snprintf %s %d %c", "works", 7, 'x');
    printf("%s\n", buf);
    printf("ret=%s\n", n == (int)strlen(buf) ? "ok" : "bad");
    printf("argv0=%s argc=%d\n", argv[0] ? "set" : "null", argc);
    printf("env=%s\n", env ? env : "unset");
    atexit(bye);
    return 3;
}