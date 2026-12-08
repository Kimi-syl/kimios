/* win32_compat_data.c - process-global data exports and the compat init hook.
 *
 * A PE import table can name DATA, not only functions: msvcrt exports __argv,
 * _environ and _timezone as variables and links the guest's code directly at
 * those addresses.  The layer's IAT patcher only knew about functions, so a
 * binary importing any of these failed with "unresolved imports" even though
 * every function it needed existed.  The variables live here (so both the
 * loader and the shims can see them) and win32_imports.c writes their
 * addresses into the IAT slots instead of a shim address.
 *
 * _environ/__argv are filled from the guest argv/envp arrays the process
 * builder already owns; _timezone follows the host, because a guest that
 * formats local time should agree with the terminal it prints to.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <string.h>
#include <time.h>

#include "win32_internal.h"
#include "win32_shims.h"

char **kimi_data___argv;
char **kimi_data__environ;
int32_t kimi_data__timezone;

void kimi_compat_data_init(kimi_w32_ctx *c)
{
    int argc = 0;
    char **argv = NULL;
    char **envp = NULL;

    if (!c)
        return;
    if (kimi_guest_args(c, &argc, &argv, &envp) == 0) {
        kimi_data___argv = argv;
        kimi_data__environ = envp;
    }
    tzset();
    kimi_data__timezone = (int32_t)(-timezone);
}

void *kimi_w32_data_find(const char *module, const char *name)
{
#define KIMI_DATA_ROW(dll, sym, var)                                           \
    {                                                                          \
        #dll, #sym, (void *)&(var)                                             \
    },
    static const struct {
        const char *module;
        const char *name;
        void *addr;
    } table[] = {KIMI_W32_DATA(KIMI_DATA_ROW)};
#undef KIMI_DATA_ROW
    size_t i;

    if (!module || !name)
        return NULL;
    for (i = 0; i < sizeof(table) / sizeof(table[0]); i++) {
        if (strcmp(table[i].module, module) == 0 &&
            strcmp(table[i].name, name) == 0)
            return table[i].addr;
    }
    return NULL;
}