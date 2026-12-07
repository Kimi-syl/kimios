/* ucrt_s.c - _s string functions reject overruns with ERANGE and empty output.
 *
 * MinGW gets its own _set_invalid_parameter_handler from libmingwex, so the
 * handler is installed through GetProcAddress to reach the layer's UCRT shim. */
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>

typedef void (*kimi_param_handler)(const wchar_t *, const wchar_t *, const wchar_t *,
                                   unsigned int, uintptr_t);
typedef kimi_param_handler (*kimi_set_handler_fn)(kimi_param_handler);

static int g_handler_calls;

static void invalid_handler(const wchar_t *expression, const wchar_t *function,
                            const wchar_t *file, unsigned int line, uintptr_t reserved)
{
    (void)expression;
    (void)function;
    (void)file;
    (void)line;
    (void)reserved;
    g_handler_calls++;
}

int main(void)
{
    HMODULE ucrt = GetModuleHandleA("ucrtbase");
    void *raw = ucrt ? (void *)GetProcAddress(ucrt, "_set_invalid_parameter_handler") : NULL;
    kimi_set_handler_fn install_handler = (kimi_set_handler_fn)raw;
    wchar_t wide[4];
    char narrow[4];
    errno_t wreject, nreject, wok;
    int handler_calls;

    if (!install_handler) {
        printf("handler_install=fail\n");
        return 1;
    }
    install_handler(invalid_handler);

    wide[0] = L'x';
    errno = 0;
    wreject = wcsncpy_s(wide, 4, L"abcdef", 6);
    printf("wcsncpy_s=%d errno=%d dst_empty=%d\n", (int)wreject, errno,
           wide[0] == 0 ? 1 : 0);

    narrow[0] = 'x';
    errno = 0;
    nreject = strncpy_s(narrow, 4, "abcdef", 6);
    printf("strncpy_s=%d errno=%d dst_empty=%d\n", (int)nreject, errno,
           narrow[0] == 0 ? 1 : 0);

    handler_calls = g_handler_calls;
    wok = wcscpy_s(wide, 4, L"abc");
    printf("wcscpy_s=%d value=%d handler=%d\n", (int)wok,
           wcscmp(wide, L"abc") == 0 ? 1 : 0, handler_calls);
    return 0;
}