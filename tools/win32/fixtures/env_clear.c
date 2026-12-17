/* env_clear.c - _putenv("NAME=") must DELETE the variable.
 *
 * A Windows CRT treats "NAME=" as "remove this name" (glibc's putenv keeps an
 * empty value instead).  busybox's shell removes environment entries one at a
 * time while walking `_environ`, so with "set to empty" it kept finding the
 * name it had just removed and spun forever calling putenv("NAME=") — the
 * `sh -c "cmd"` hang.  It also needs `_environ` itself to change when the
 * environment changes, hence the data export refresh in kimi_env_refresh().
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern char **_environ;

static int env_has(const char *name)
{
    char **p;
    size_t n = strlen(name);

    for (p = _environ; p && *p; p++) {
        if (strncmp(*p, name, n) == 0 && (*p)[n] == '=')
            return 1;
    }
    return 0;
}

int main(void)
{
    int bad = 0;

    _putenv("KIMI_KEEP=keep");
    _putenv("KIMI_GONE=1");
    if (!getenv("KIMI_GONE")) {
        printf("set failed\n");
        return 1;
    }
    if (!env_has("KIMI_GONE")) {
        printf("_environ did not see the new name\n");
        return 1;
    }
    _putenv("KIMI_GONE=");
    if (getenv("KIMI_GONE")) {
        printf("still visible through getenv\n");
        bad = 1;
    }
    if (env_has("KIMI_GONE")) {
        printf("still visible through _environ\n");
        bad = 1;
    }
    if (strcmp(getenv("KIMI_KEEP") ? getenv("KIMI_KEEP") : "", "keep")) {
        printf("removal damaged another entry\n");
        bad = 1;
    }
    printf("env_clear %s\n", bad ? "FAILED" : "ok");
    return bad ? 1 : 0;
}