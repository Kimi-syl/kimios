/* win32_shlwapi.c - shlwapi.dll string helpers used by System32 tools.
 *
 * Windows binaries such as where.exe normalise their arguments through
 * StrTrimW and compare paths with the StrCmp family.  These are small,
 * well-defined routines, so they are implemented for real rather than being
 * folded onto the honest-failure stub: a tool that trims a path expects the
 * trimmed string back, not a silent failure.
 */
#define _GNU_SOURCE
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "win32.h"
#include "win32_internal.h"

#define ERROR_INVALID_PARAMETER 87

static int sh_in_set(uint16_t ch, const uint16_t *set)
{
    if (!set)
        return ch == ' ';
    while (*set) {
        if (*set == ch)
            return 1;
        set++;
    }
    return 0;
}

KIMI_WINAPI w32_bool shim_StrTrimW(uint16_t *s, const uint16_t *trim)
{
    size_t start = 0, len = 0, end, n;

    if (!s || !kimi_ptr_ok(s, 2)) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    while (s[len])
        len++;
    end = len;
    while (start < len && sh_in_set(s[start], trim))
        start++;
    while (end > start && sh_in_set(s[end - 1], trim))
        end--;
    n = end - start;
    if (start)
        memmove(s, s + start, n * sizeof(uint16_t));
    s[n] = 0;
    /* StrTrimW returns TRUE when it removed anything. */
    return (w32_bool)(start != 0 || n != len);
}

KIMI_WINAPI w32_bool shim_StrTrimA(char *s, const char *trim)
{
    size_t i, start = 0, end, n;

    if (!s || !kimi_ptr_ok(s, 1)) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    n = strlen(s);
    while (start < n && trim && strchr(trim, s[start]))
        start++;
    end = n;
    while (end > start && trim && strchr(trim, s[end - 1]))
        end--;
    for (i = 0; i <= end - start; i++)
        s[i] = s[start + i];
    return (w32_bool)(start != 0 || end != n);
}

static int sh_strcmp(const uint16_t *a, const uint16_t *b, int fold)
{
    while (*a && *b) {
        uint16_t ca = *a, cb = *b;

        if (fold) {
            if (ca >= 'a' && ca <= 'z')
                ca = (uint16_t)(ca - 32);
            if (cb >= 'a' && cb <= 'z')
                cb = (uint16_t)(cb - 32);
        }
        if (ca != cb)
            return ca < cb ? -1 : 1;
        a++;
        b++;
    }
    if (*a == *b)
        return 0;
    return *a ? 1 : -1;
}

KIMI_WINAPI int32_t shim_StrCmpW(const uint16_t *a, const uint16_t *b)
{

    if (!a || !b) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    return sh_strcmp(a, b, 0);
}

KIMI_WINAPI int32_t shim_StrCmpIW(const uint16_t *a, const uint16_t *b)
{

    if (!a || !b) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    return sh_strcmp(a, b, 1);
}

KIMI_WINAPI int32_t shim_StrCmpA(const char *a, const char *b)
{
    if (!a || !b) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    return strcmp(a, b);
}

KIMI_WINAPI int32_t shim_StrCmpIA(const char *a, const char *b)
{
    if (!a || !b) {
        kimi_set_last_error(kimi_ctx(), ERROR_INVALID_PARAMETER);
        return 0;
    }
    return strcasecmp(a, b);
}

KIMI_WINAPI uint16_t *shim_PathFindFileNameW(uint16_t *path)
{
    uint16_t *last = NULL, *p;

    if (!path)
        return path;
    for (p = path; *p; p++) {
        if (*p == '\\' || *p == '/' || *p == ':')
            last = p;
    }
    return last ? last + 1 : path;
}

KIMI_WINAPI char *shim_PathFindFileNameA(char *path)
{
    char *last = NULL, *p;

    if (!path)
        return path;
    for (p = path; *p; p++) {
        if (*p == '\\' || *p == '/' || *p == ':')
            last = p;
    }
    return last ? last + 1 : path;
}