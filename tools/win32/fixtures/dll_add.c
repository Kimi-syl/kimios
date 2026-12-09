/* Companion DLL for the loader test.  Exports are given ordinals by the .def
 * file so GetProcAddress can also be checked by ordinal, and the DllMain
 * counters prove PROCESS_ATTACH/DETACH ran. */
#include <windows.h>
#include <stdarg.h>

static int g_attach;
static int g_detach;

int add(int a, int b)
{
    return a + b;
}

/* Varargs with a pointer argument: the shim layer must be able to call this
 * through the import table exactly like a natively bound call. */
int concat(char *out, const char *first, ...)
{
    va_list ap;
    const char *s = first;
    int n = 0;

    va_start(ap, first);
    while (s != NULL) {
        while (*s)
            out[n++] = *s++;
        s = va_arg(ap, const char *);
    }
    va_end(ap);
    out[n] = '\0';
    return n;
}

int dll_attach_count(void)
{
    return g_attach;
}

int dll_detach_count(void)
{
    return g_detach;
}

BOOL WINAPI DllMain(HINSTANCE inst, DWORD reason, LPVOID reserved)
{
    (void)inst;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        g_attach++;
    } else if (reason == DLL_PROCESS_DETACH) {
        g_detach++;
    }
    return TRUE;
}