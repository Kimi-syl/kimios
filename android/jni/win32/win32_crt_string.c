/* win32_crt_string.c - CRT breadth for real Windows binaries.
 *
 * The host tools shipped in System32 (where.exe, sort.exe, findstr.exe,
 * fc.exe, choice.exe, more.com) are built against msvcrt.dll and use a much
 * wider slice of the C runtime than the MinGW fixtures do: character
 * classification, the wide string helpers, the strtol/wcstol family, the
 * collation helpers, _splitpath_s, _itoa_s and friends.
 *
 * Everything here is implemented for the "C" locale, which is what these
 * tools actually run under, and ASCII is the only classified character
 * range.  Numeric conversions clamp to the Windows type widths (LONG is 32
 * bits even though the host long is 64) and set the guest errno to ERANGE on
 * overflow, like the CRT does.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KX_EINVAL 22
#define KX_ERANGE 34
#define KX_ENOENT 2
#define KX_ENOMEM 12
#define KX_EACCES 13

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static void set_errno(int v)
{
    int *e = kimi_guest_errno();

    if (e)
        *e = v;
}

/* ------------------------------------------------------- wide primitives */

static size_t kx_wlen(const uint16_t *s)
{
    size_t n = 0;

    if (!s)
        return 0;
    while (s[n])
        n++;
    return n;
}

static uint16_t kx_lower(uint32_t ch)
{
    if (ch >= 'A' && ch <= 'Z')
        return (uint16_t)(ch - 'A' + 'a');
    return (uint16_t)ch;
}

static uint16_t kx_upper(uint32_t ch)
{
    if (ch >= 'a' && ch <= 'z')
        return (uint16_t)(ch - 'a' + 'A');
    return (uint16_t)ch;
}

static const uint16_t kx_empty[1];

static int kx_wcmp(const uint16_t *a, const uint16_t *b)
{
    size_t i = 0;

    if (!a)
        a = kx_empty;
    if (!b)
        b = kx_empty;
    while (a[i] && a[i] == b[i])
        i++;
    if (a[i] == b[i])
        return 0;
    return a[i] < b[i] ? -1 : 1;
}

static int kx_wncmp(const uint16_t *a, const uint16_t *b, size_t n)
{
    size_t i;

    for (i = 0; i < n; i++) {
        if (a[i] != b[i])
            return a[i] < b[i] ? -1 : 1;
        if (!a[i])
            return 0;
    }
    return 0;
}

static int kx_wicmp(const uint16_t *a, const uint16_t *b)
{
    size_t i = 0;

    while (a[i] && kx_lower(a[i]) == kx_lower(b[i]))
        i++;
    if (kx_lower(a[i]) == kx_lower(b[i]))
        return 0;
    return kx_lower(a[i]) < kx_lower(b[i]) ? -1 : 1;
}

static int kx_wnicmp(const uint16_t *a, const uint16_t *b, size_t n)
{
    size_t i;

    for (i = 0; i < n; i++) {
        uint16_t ca = kx_lower(a[i]);
        uint16_t cb = kx_lower(b[i]);

        if (ca != cb)
            return ca < cb ? -1 : 1;
        if (!a[i])
            return 0;
    }
    return 0;
}

static int kx_nicmp(const char *a, const char *b, size_t n)
{
    size_t i;

    for (i = 0; i < n; i++) {
        int ca = tolower((unsigned char)a[i]);
        int cb = tolower((unsigned char)b[i]);

        if (ca != cb)
            return ca < cb ? -1 : 1;
        if (!a[i])
            return 0;
    }
    return 0;
}

static uint16_t *kx_wchr(const uint16_t *s, int ch)
{
    size_t i;

    for (i = 0; s[i]; i++)
        if (s[i] == (uint16_t)ch)
            return (uint16_t *)(uintptr_t)(s + i);
    return (ch == 0) ? (uint16_t *)(uintptr_t)(s + i) : NULL;
}

static uint16_t *kx_wrchr(const uint16_t *s, int ch)
{
    size_t i = kx_wlen(s);
    uint16_t *hit = NULL;

    while (i-- > 0) {
        if (s[i] == (uint16_t)ch)
            return (uint16_t *)(uintptr_t)(s + i);
    }
    if (ch == 0)
        return (uint16_t *)(uintptr_t)(s + kx_wlen(s));
    return hit;
}

static uint16_t *kx_wpbrk(const uint16_t *s, const uint16_t *set)
{
    size_t i, j;

    for (i = 0; s[i]; i++)
        for (j = 0; set[j]; j++)
            if (s[i] == set[j])
                return (uint16_t *)(uintptr_t)(s + i);
    return NULL;
}

static uint16_t *kx_wstr(const uint16_t *hay, const uint16_t *needle)
{
    size_t n = kx_wlen(needle);
    size_t i;

    if (!n)
        return (uint16_t *)(uintptr_t)hay;
    for (i = 0; hay[i]; i++)
        if (kx_wncmp(hay + i, needle, n) == 0)
            return (uint16_t *)(uintptr_t)(hay + i);
    return NULL;
}

static __thread uint16_t *kx_wtok_state;

/* ------------------------------------------------- msvcrt wide strings */

KIMI_WINAPI uint16_t *shim_wcschr(const uint16_t *s, int32_t ch)
{
    if (!s)
        return NULL;
    return kx_wchr(s, (int)(ch & 0xFFFF));
}

KIMI_WINAPI uint16_t *shim_wcsrchr(const uint16_t *s, int32_t ch)
{
    if (!s)
        return NULL;
    return kx_wrchr(s, (int)(ch & 0xFFFF));
}

KIMI_WINAPI uint16_t *shim_wcspbrk(const uint16_t *s, const uint16_t *set)
{
    if (!s || !set)
        return NULL;
    return kx_wpbrk(s, set);
}

KIMI_WINAPI uint16_t *shim_wcsstr(const uint16_t *hay, const uint16_t *needle)
{
    if (!hay || !needle)
        return NULL;
    return kx_wstr(hay, needle);
}

/* wcstok() in msvcrt.dll keeps the scan position in per-thread state. */
KIMI_WINAPI uint16_t *shim_wcstok(uint16_t *str, const uint16_t *delim)
{
    uint16_t *s;
    uint16_t *tok;

    if (!delim)
        return NULL;
    s = str ? str : kx_wtok_state;
    if (!s)
        return NULL;
    while (*s && kx_wchr(delim, *s))
        s++;
    if (!*s) {
        kx_wtok_state = s;
        return NULL;
    }
    tok = s;
    while (*s && !kx_wchr(delim, *s))
        s++;
    if (*s) {
        *s = 0;
        kx_wtok_state = s + 1;
    } else {
        kx_wtok_state = s;
    }
    return tok;
}

KIMI_WINAPI w32_size shim_wcsspn(const uint16_t *s, const uint16_t *set)
{
    w32_size n = 0;

    while (s[n] && kx_wchr(set, s[n]))
        n++;
    return n;
}

KIMI_WINAPI w32_size shim_wcscspn(const uint16_t *s, const uint16_t *set)
{
    w32_size n = 0;

    while (s[n] && !kx_wchr(set, s[n]))
        n++;
    return n;
}

KIMI_WINAPI int32_t shim__wcsicmp(const uint16_t *a, const uint16_t *b)
{

    if (!a || !b)
        return a ? 1 : (b ? -1 : 0);
    return kx_wicmp(a, b);
}

KIMI_WINAPI int32_t shim__wcsnicmp(const uint16_t *a, const uint16_t *b, w32_size n)
{

    if (!a || !b)
        return a ? 1 : (b ? -1 : 0);
    return kx_wnicmp(a, b, (size_t)n);
}

KIMI_WINAPI int32_t shim_wcscoll(const uint16_t *a, const uint16_t *b)
{
    return kx_wcmp(a, b);
}

KIMI_WINAPI int32_t shim__wcsicoll(const uint16_t *a, const uint16_t *b)
{
    return kx_wicmp(a, b);
}

KIMI_WINAPI int32_t shim__wcsncoll(const uint16_t *a, const uint16_t *b, w32_size n)
{
    return kx_wncmp(a, b, (size_t)n);
}

KIMI_WINAPI int32_t shim__wcsnicoll(const uint16_t *a, const uint16_t *b, w32_size n)
{
    return kx_wnicmp(a, b, (size_t)n);
}

KIMI_WINAPI uint16_t *shim__wcslwr(uint16_t *s)
{
    size_t i;

    if (!s)
        return NULL;
    for (i = 0; s[i]; i++)
        s[i] = kx_lower(s[i]);
    return s;
}

KIMI_WINAPI uint16_t *shim__wcsupr(uint16_t *s)
{
    size_t i;

    if (!s)
        return NULL;
    for (i = 0; s[i]; i++)
        s[i] = kx_upper(s[i]);
    return s;
}

KIMI_WINAPI w32_size shim_wcsnlen(const uint16_t *s, w32_size cap)
{
    w32_size n = 0;

    if (!s)
        return 0;
    while (n < cap && s[n])
        n++;
    return n;
}

/* --------------------------------------------------- narrow string extras */

KIMI_WINAPI int32_t shim__memicmp(const void *a, const void *b, w32_size n)
{
    const unsigned char *pa = (const unsigned char *)a;
    const unsigned char *pb = (const unsigned char *)b;
    w32_size i;

    if (!a || !b)
        return a ? 1 : (b ? -1 : 0);
    for (i = 0; i < n; i++) {
        int ca = tolower(pa[i]);
        int cb = tolower(pb[i]);

        if (ca != cb)
            return ca < cb ? -1 : 1;
    }
    return 0;
}

KIMI_WINAPI int32_t shim__strnicmp(const char *a, const char *b, w32_size n)
{
    if (!a || !b)
        return a ? 1 : (b ? -1 : 0);
    return kx_nicmp(a, b, (size_t)n);
}

KIMI_WINAPI int32_t shim__strnicoll(const char *a, const char *b, w32_size n)
{
    return shim__strnicmp(a, b, n);
}

KIMI_WINAPI int32_t shim_strcoll(const char *a, const char *b)
{
    return strcmp(a ? a : "", b ? b : "");
}

KIMI_WINAPI int32_t shim_strncoll(const char *a, const char *b, w32_size n)
{
    return strncmp(a ? a : "", b ? b : "", (size_t)n);
}

KIMI_WINAPI int32_t shim_stricoll(const char *a, const char *b)
{
    return shim__stricmp(a ? a : "", b ? b : "");
}

KIMI_WINAPI int32_t shim__strcoll(const char *a, const char *b)
{
    return shim_strcoll(a, b);
}

KIMI_WINAPI int32_t shim__strncoll(const char *a, const char *b, w32_size n)
{
    return shim_strncoll(a, b, n);
}

KIMI_WINAPI int32_t shim__stricoll(const char *a, const char *b)
{
    return shim_stricoll(a, b);
}

KIMI_WINAPI char *shim__strlwr(char *s)
{
    size_t i;

    if (!s)
        return NULL;
    for (i = 0; s[i]; i++)
        s[i] = (char)kx_lower((unsigned char)s[i]);
    return s;
}

KIMI_WINAPI char *shim__strupr(char *s)
{
    size_t i;

    if (!s)
        return NULL;
    for (i = 0; s[i]; i++)
        s[i] = (char)kx_upper((unsigned char)s[i]);
    return s;
}

KIMI_WINAPI char *shim_strncat(char *dst, const char *src, w32_size n)
{
    size_t dl = strlen(dst);
    size_t i;

    for (i = 0; i < n && src[i]; i++)
        dst[dl + i] = src[i];
    dst[dl + i] = '\0';
    return dst;
}

KIMI_WINAPI w32_size shim_strnlen(const char *s, w32_size cap)
{
    w32_size n = 0;

    if (!s)
        return 0;
    while (n < cap && s[n])
        n++;
    return n;
}

/* strcat_s: Windows checks the destination and clears it on any error. */
KIMI_WINAPI int32_t shim_strcat_s(char *dst, w32_size dstsz, const char *src)
{
    size_t dl, sl;

    if (!dst || dstsz == 0) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (!src) {
        dst[0] = '\0';
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    dl = strlen(dst);
    sl = strlen(src);
    if (dl + sl + 1 > (size_t)dstsz) {
        dst[0] = '\0';
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    memcpy(dst + dl, src, sl + 1);
    return 0;
}

KIMI_WINAPI int32_t shim_strncat_s(char *dst, w32_size dstsz, const char *src, w32_size count)
{
    size_t dl, sl;

    if (!dst || dstsz == 0) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (!src) {
        dst[0] = '\0';
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    dl = strlen(dst);
    sl = strlen(src);
    if (count != (w32_size)-1 && sl > (size_t)count)
        sl = (size_t)count;
    if (dl + sl + 1 > (size_t)dstsz) {
        dst[0] = '\0';
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    memcpy(dst + dl, src, sl);
    dst[dl + sl] = '\0';
    return 0;
}

KIMI_WINAPI int32_t shim_memcpy_s(void *dst, w32_size dstsz, const void *src, w32_size n)
{
    if (!dst && dstsz) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (n > (size_t)dstsz) {
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    if (n && !src) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (n)
        memmove(dst, src, (size_t)n);
    return 0;
}

KIMI_WINAPI int32_t shim_memmove_s(void *dst, w32_size dstsz, const void *src, w32_size n)
{
    return shim_memcpy_s(dst, dstsz, src, n);
}

KIMI_WINAPI int32_t shim_wcscat_s(uint16_t *dst, w32_size dstsz, const uint16_t *src)
{
    size_t dl, sl;

    if (!dst || dstsz == 0) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (!src) {
        dst[0] = 0;
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    dl = kx_wlen(dst);
    sl = kx_wlen(src);
    if (dl + sl + 1 > (size_t)dstsz) {
        dst[0] = 0;
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    memcpy(dst + dl, src, (sl + 1) * sizeof(uint16_t));
    return 0;
}

/* ------------------------------------------------------ classification */

KIMI_WINAPI int32_t shim_isalpha(int32_t ch)
{
    return ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isdigit(int32_t ch)
{
    return (ch >= '0' && ch <= '9') ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isalnum(int32_t ch)
{
    return shim_isalpha(ch) || shim_isdigit(ch);
}

KIMI_WINAPI int32_t shim_isxdigit(int32_t ch)
{
    return (shim_isdigit(ch) || (ch >= 'a' && ch <= 'f') || (ch >= 'A' && ch <= 'F')) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isupper(int32_t ch)
{
    return (ch >= 'A' && ch <= 'Z') ? 1 : 0;
}

KIMI_WINAPI int32_t shim_islower(int32_t ch)
{
    return (ch >= 'a' && ch <= 'z') ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isspace(int32_t ch)
{
    return (ch == ' ' || ch == '\t' || ch == '\n' || ch == '\v' || ch == '\f' || ch == '\r')
               ? 1
               : 0;
}

KIMI_WINAPI int32_t shim_ispunct(int32_t ch)
{
    return (ch > 0x20 && ch < 0x7F && !shim_isalnum(ch)) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isprint(int32_t ch)
{
    return (ch >= 0x20 && ch < 0x7F) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isgraph(int32_t ch)
{
    return (ch > 0x20 && ch < 0x7F) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_iscntrl(int32_t ch)
{
    return ((ch >= 0 && ch < 0x20) || ch == 0x7F) ? 1 : 0;
}

KIMI_WINAPI int32_t shim_isblank(int32_t ch)
{
    return (ch == ' ' || ch == '\t') ? 1 : 0;
}

KIMI_WINAPI int32_t shim_iswalpha(uint32_t ch)
{
    return ch < 0x80 ? shim_isalpha((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswdigit(uint32_t ch)
{
    return ch < 0x80 ? shim_isdigit((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswalnum(uint32_t ch)
{
    return ch < 0x80 ? shim_isalnum((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswxdigit(uint32_t ch)
{
    return ch < 0x80 ? shim_isxdigit((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswupper(uint32_t ch)
{
    return ch < 0x80 ? shim_isupper((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswlower(uint32_t ch)
{
    return ch < 0x80 ? shim_islower((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswspace(uint32_t ch)
{
    return ch < 0x80 ? shim_isspace((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswpunct(uint32_t ch)
{
    return ch < 0x80 ? shim_ispunct((int32_t)ch) : 0;
}

KIMI_WINAPI int32_t shim_iswprint(uint32_t ch)
{
    return ch < 0x80 ? shim_isprint((int32_t)ch) : 0;
}

KIMI_WINAPI uint32_t shim_towupper(uint32_t ch)
{
    return ch < 0x80 ? (uint32_t)shim_toupper((int32_t)ch) : ch;
}

KIMI_WINAPI uint32_t shim_towlower(uint32_t ch)
{
    return ch < 0x80 ? (uint32_t)shim_tolower((int32_t)ch) : ch;
}

/* --------------------------------------------------- numeric conversion */

static int kx_digit(uint32_t ch)
{
    if (ch >= '0' && ch <= '9')
        return (int)(ch - '0');
    if (ch >= 'a' && ch <= 'z')
        return (int)(ch - 'a') + 10;
    if (ch >= 'A' && ch <= 'Z')
        return (int)(ch - 'A') + 10;
    return 99;
}

static int kx_isspace_w(uint32_t ch)
{
    return ch == ' ' || ch == '\t' || ch == '\n' || ch == '\v' || ch == '\f' || ch == '\r';
}

/* Common front end for the wcstol/wcstoul family.  Returns the magnitude and
 * flags overflow; `*end` is left at the first unconverted character. */
static uint64_t kx_scan_uint(const uint16_t *s, int base, uint64_t limit, int *overflow,
                             int *negative, const uint16_t **end)
{
    uint64_t acc = 0;
    const uint16_t *p = s;
    int neg = 0;
    int digits = 0;

    *overflow = 0;
    while (*p && kx_isspace_w(*p))
        p++;
    if (*p == '+' || *p == '-') {
        neg = (*p == '-');
        p++;
    }
    if (base == 0) {
        if (p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) {
            base = 16;
            p += 2;
            digits = 1; /* 0x alone is a valid prefix with no digits */
        } else if (p[0] == '0') {
            base = 8;
        } else {
            base = 10;
        }
    } else if (base == 16 && p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) {
        p += 2;
        digits = 1;
    }
    if (base < 2 || base > 36)
        base = 10;
    for (;;) {
        int d = kx_digit(*p);

        if (d >= base)
            break;
        if (acc > (limit - (uint64_t)d) / (uint64_t)base) {
            *overflow = 1;
        } else if (!*overflow) {
            acc = acc * (uint64_t)base + (uint64_t)d;
        }
        p++;
        digits = 1;
    }
    *negative = neg;
    if (end)
        *end = p;
    if (!digits)
        return 0;
    return acc;
}

KIMI_WINAPI int32_t shim_wcstol(const uint16_t *s, uint16_t **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *e = s;
    uint64_t limit = 0x7FFFFFFFull;
    uint64_t v;

    if (!s) {
        set_errno(KX_EINVAL);
        if (end)
            *end = NULL;
        return 0;
    }
    v = kx_scan_uint(s, base, limit + 1, &overflow, &neg, &e);
    if (end)
        *end = (uint16_t *)(uintptr_t)e;
    if (overflow || v > limit) {
        set_errno(KX_ERANGE);
        return neg ? (int32_t)(-0x7FFFFFFF - 1) : 0x7FFFFFFF;
    }
    if (neg)
        return (int32_t)(0u - (uint32_t)v);
    return (int32_t)v;
}

KIMI_WINAPI w32_ulong shim_wcstoul(const uint16_t *s, uint16_t **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *e = s;
    uint64_t v;

    if (!s) {
        set_errno(KX_EINVAL);
        if (end)
            *end = NULL;
        return 0;
    }
    v = kx_scan_uint(s, base, 0xFFFFFFFFull, &overflow, &neg, &e);
    if (end)
        *end = (uint16_t *)(uintptr_t)e;
    if (overflow || v > 0xFFFFFFFFull) {
        set_errno(KX_ERANGE);
        return 0xFFFFFFFFu;
    }
    (void)neg;
    return (w32_ulong)v;
}

KIMI_WINAPI int64_t shim__wcstoi64(const uint16_t *s, uint16_t **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *e = s;
    uint64_t limit = 0x7FFFFFFFFFFFFFFFull;
    uint64_t v;

    if (!s) {
        set_errno(KX_EINVAL);
        if (end)
            *end = NULL;
        return 0;
    }
    v = kx_scan_uint(s, base, limit + 1, &overflow, &neg, &e);
    if (end)
        *end = (uint16_t *)(uintptr_t)e;
    if (overflow || v > limit) {
        set_errno(KX_ERANGE);
        return neg ? (int64_t)(-0x7FFFFFFFFFFFFFFFll - 1) : (int64_t)limit;
    }
    return neg ? -(int64_t)v : (int64_t)v;
}

KIMI_WINAPI uint64_t shim__wcstoui64(const uint16_t *s, uint16_t **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *e = s;
    uint64_t v = kx_scan_uint(s, base, 0xFFFFFFFFFFFFFFFFull, &overflow, &neg, &e);

    (void)neg;
    if (end)
        *end = (uint16_t *)(uintptr_t)e;
    if (overflow) {
        set_errno(KX_ERANGE);
        return 0xFFFFFFFFFFFFFFFFull;
    }
    return v;
}

KIMI_WINAPI int32_t shim_wtoi(const uint16_t *s)
{
    return shim_wcstol(s, NULL, 10);
}

KIMI_WINAPI w32_long shim_wtol(const uint16_t *s)
{
    return shim_wcstol(s, NULL, 10);
}

KIMI_WINAPI int64_t shim__wtoi64(const uint16_t *s)
{
    return shim__wcstoi64(s, NULL, 10);
}

KIMI_WINAPI double shim_wcstod(const uint16_t *s, uint16_t **end)
{
    char tmp[512];
    char *he;
    double d;

    if (!s) {
        set_errno(KX_EINVAL);
        if (end)
            *end = NULL;
        return 0.0;
    }
    if (kimi_utf16_to_utf8(s, 511, tmp, sizeof(tmp)) == (size_t)-1)
        tmp[0] = '\0';
    d = strtod(tmp, &he);
    if (end) {
        size_t used = (size_t)(he - tmp);

        *end = (uint16_t *)(uintptr_t)(s + used);
    }
    if (d == 0.0 && he == tmp)
        set_errno(KX_EINVAL);
    return d;
}

KIMI_WINAPI w32_long shim_strtol(const char *s, char **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *w;
    const uint16_t *we = NULL;
    uint64_t v;
    uint16_t buf[512];
    size_t n;

    if (!s)
        return 0;
    n = kimi_utf8_to_utf16(s, buf, 511);
    buf[n < 511 ? n : 511] = 0;
    w = buf;
    v = kx_scan_uint(w, base, 0x80000000ull, &overflow, &neg, &we);
    if (end)
        *end = (char *)(uintptr_t)(s + (size_t)(we - w));
    if (overflow || v > 0x7FFFFFFFull) {
        set_errno(KX_ERANGE);
        return neg ? (w32_long)(-0x7FFFFFFF - 1) : 0x7FFFFFFF;
    }
    return neg ? (w32_long)(0u - (uint32_t)v) : (w32_long)v;
}

KIMI_WINAPI w32_ulong shim_strtoul(const char *s, char **end, int32_t base)
{
    int overflow = 0, neg = 0;
    const uint16_t *we = NULL;
    uint16_t buf[512];
    size_t n;
    uint64_t v;

    if (!s)
        return 0;
    n = kimi_utf8_to_utf16(s, buf, 511);
    buf[n < 511 ? n : 511] = 0;
    v = kx_scan_uint(buf, base, 0xFFFFFFFFull, &overflow, &neg, &we);
    if (end)
        *end = (char *)(uintptr_t)(s + (size_t)(we - buf));
    if (overflow || v > 0xFFFFFFFFull) {
        set_errno(KX_ERANGE);
        return 0xFFFFFFFFu;
    }
    return (w32_ulong)v;
}

KIMI_WINAPI double shim_strtod(const char *s, char **end)
{
    char *he;
    double d;

    if (!s) {
        if (end)
            *end = NULL;
        return 0.0;
    }
    d = strtod(s, &he);
    if (end)
        *end = he;
    return d;
}

/* ---------------------------------------------------------- _splitpath_s */

static int kx_copy_out(char *dst, size_t cap, const char *src, size_t len)
{
    if (!dst || cap == 0)
        return 0; /* caller ignores this component */
    if (len + 1 > cap) {
        dst[0] = '\0';
        return -1;
    }
    memcpy(dst, src, len);
    dst[len] = '\0';
    return 0;
}

KIMI_WINAPI int32_t shim__splitpath_s(const char *path, char *drive, w32_size drive_sz,
                                     char *dir, w32_size dir_sz, char *fname,
                                     w32_size fname_sz, char *ext, w32_size ext_sz)
{
    const char *p = path ? path : "";
    const char *rest = p;
    const char *last_sep = NULL;
    const char *dot = NULL;
    const char *q;
    const char *fname_start;
    size_t drive_len = 0, dir_len = 0, fname_len = 0, ext_len = 0;
    int bad = 0;

    if (!p || !*p) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    for (q = p; *q; q++)
        ;
    if (q - p > 3 && p[1] == ':' && (p[2] == '\\' || p[2] == '/'))
        drive_len = 2;
    rest = p + drive_len;

    for (q = rest; *q; q++) {
        if (*q == '\\' || *q == '/')
            last_sep = q;
        else if (*q == '.')
            dot = q;
    }
    if (last_sep) {
        dir_len = (size_t)(last_sep - rest) + 1;
        fname_start = last_sep + 1;
    } else {
        fname_start = rest;
    }
    if (dot && dot >= fname_start) {
        fname_len = (size_t)(dot - fname_start);
        ext_len = (size_t)((rest + (q - rest)) - dot);
    } else {
        fname_len = (size_t)((rest + (q - rest)) - fname_start);
        ext_len = 0;
    }

    if (drive && kx_copy_out(drive, (size_t)drive_sz, p, drive_len) != 0)
        bad = 1;
    if (dir && kx_copy_out(dir, (size_t)dir_sz, rest, dir_len) != 0)
        bad = 1;
    if (fname && kx_copy_out(fname, (size_t)fname_sz, fname_start, fname_len) != 0)
        bad = 1;
    if (ext && kx_copy_out(ext, (size_t)ext_sz, fname_start + fname_len, ext_len) != 0)
        bad = 1;
    if (bad) {
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    return 0;
}

KIMI_WINAPI void shim__splitpath(const char *path, char *drive, char *dir, char *fname,
                                 char *ext)
{
    shim__splitpath_s(path, drive, 3, dir, 256, fname, 256, ext, 256);
}

/* --------------------------------------------------------------- _itoa_s */

static size_t kx_utoa(uint64_t v, char *buf, size_t cap, int radix, int negative)
{
    char tmp[72];
    size_t n = 0, i;
    const char *digits = "0123456789abcdefghijklmnopqrstuvwxyz";

    if (radix < 2 || radix > 36)
        return 0;
    do {
        tmp[n++] = digits[v % (uint64_t)radix];
        v /= (uint64_t)radix;
    } while (v);
    if (negative)
        tmp[n++] = '-';
    if (n + 1 > cap)
        return 0;
    for (i = 0; i < n; i++)
        buf[i] = tmp[n - 1 - i];
    buf[n] = '\0';
    return n;
}

static size_t kx_utoa_w(uint64_t v, uint16_t *buf, size_t cap, int radix, int negative)
{
    char tmp[72];
    size_t n;

    n = kx_utoa(v, tmp, sizeof(tmp), radix, negative);
    if (!n || n + 1 > cap)
        return 0;
    return kimi_utf8_to_utf16(tmp, buf, cap);
}

KIMI_WINAPI int32_t shim__itoa_s(int32_t value, char *buf, w32_size size, int32_t radix)
{
    int neg = value < 0;
    uint64_t mag = neg ? (uint64_t)(0u - (uint32_t)value) : (uint64_t)(uint32_t)value;

    if (!buf || size == 0) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (!kx_utoa(mag, buf, (size_t)size, radix, neg)) {
        buf[0] = '\0';
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    return 0;
}

KIMI_WINAPI char *shim__itoa(int32_t value, char *buf, int32_t radix)
{
    int neg = value < 0;
    uint64_t mag = neg ? (uint64_t)(0u - (uint32_t)value) : (uint64_t)(uint32_t)value;

    kx_utoa(mag, buf, 40, radix, neg);
    return buf;
}

KIMI_WINAPI char *shim__ltoa(w32_long value, char *buf, int32_t radix)
{
    return shim__itoa(value, buf, radix);
}

KIMI_WINAPI char *shim__ultoa(w32_ulong value, char *buf, int32_t radix)
{
    kx_utoa((uint64_t)value, buf, 40, radix, 0);
    return buf;
}

KIMI_WINAPI uint16_t *shim__itow(int32_t value, uint16_t *buf, int32_t radix)
{
    int neg = value < 0;
    uint64_t mag = neg ? (uint64_t)(0u - (uint32_t)value) : (uint64_t)(uint32_t)value;

    if (!kx_utoa_w(mag, buf, 40, radix, neg))
        buf[0] = 0;
    return buf;
}

KIMI_WINAPI uint16_t *shim__ltow(w32_long value, uint16_t *buf, int32_t radix)
{
    return shim__itow(value, buf, radix);
}

KIMI_WINAPI uint16_t *shim__ultow(w32_ulong value, uint16_t *buf, int32_t radix)
{
    if (!kx_utoa_w((uint64_t)value, buf, 40, radix, 0))
        buf[0] = 0;
    return buf;
}

KIMI_WINAPI int32_t shim__i64toa_s(int64_t value, char *buf, w32_size size, int32_t radix)
{
    int neg = value < 0;
    uint64_t mag = neg ? (uint64_t)(-(value + 1)) + 1 : (uint64_t)value;

    if (!buf || size == 0) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    if (!kx_utoa(mag, buf, (size_t)size, radix, neg)) {
        buf[0] = '\0';
        set_errno(KX_ERANGE);
        return KX_ERANGE;
    }
    return 0;
}

/* ------------------------------------------------------- wide streams */

KIMI_WINAPI w32_ptr shim__wfopen(const uint16_t *path, const uint16_t *mode)
{
    char p[2048], m[16];

    if (!path || !mode)
        return NULL;
    if (kimi_utf16_to_utf8(path, (size_t)-1, p, sizeof(p)) == (size_t)-1)
        return NULL;
    if (kimi_utf16_to_utf8(mode, 15, m, sizeof(m)) == (size_t)-1)
        return NULL;
    return shim_fopen(p, m);
}

KIMI_WINAPI int32_t shim__wfopen_s(w32_ptr *out, const uint16_t *path, const uint16_t *mode)
{
    w32_ptr f;

    if (out)
        *out = NULL;
    if (!out || !path || !mode) {
        set_errno(KX_EINVAL);
        return KX_EINVAL;
    }
    f = shim__wfopen(path, mode);
    if (!f) {
        set_errno(KX_ENOENT);
        return KX_EINVAL;
    }
    *out = f;
    return 0;
}

KIMI_WINAPI uint16_t *shim_fgetws(uint16_t *buf, int32_t count, w32_ptr stream)
{
    char tmp[8192];
    int i = 0;

    if (!buf || count <= 0)
        return NULL;
    while (i < count - 1) {
        int32_t ch = shim_fgetc(stream);

        if (ch < 0)
            break;
        tmp[i++] = (char)ch;
        if (ch == '\n')
            break;
    }
    if (i == 0)
        return NULL;
    tmp[i] = '\0';
    kimi_utf8_to_utf16(tmp, buf, (size_t)count);
    return buf;
}

KIMI_WINAPI int32_t shim_fputws(const uint16_t *s, w32_ptr stream)
{
    char tmp[8192];
    size_t n;

    if (!s)
        return -1;
    n = kimi_utf16_to_utf8(s, (size_t)-1, tmp, sizeof(tmp));
    if (n == (size_t)-1)
        return -1;
    if (n && shim_fwrite(tmp, 1, (w32_size)n, stream) != (w32_size)n)
        return -1;
    return 0;
}

/* ------------------------------------------------------------- locale */

KIMI_WINAPI uint16_t *shim__wsetlocale(int32_t category, const uint16_t *locale)
{
    static uint16_t buf[32];

    (void)category;
    (void)locale;
    kimi_utf8_to_utf16("C", buf, 31);
    buf[31] = 0;
    return buf;
}

KIMI_WINAPI uint16_t *shim__wgetenv(const uint16_t *name)
{
    static __thread uint16_t bufs[4][2048];
    static __thread int slot;
    char n[512];
    char *v;
    uint16_t *out;

    if (!name)
        return NULL;
    if (kimi_utf16_to_utf8(name, 511, n, sizeof(n)) == (size_t)-1)
        return NULL;
    v = kimi_env_get(n);
    if (!v)
        return NULL;
    out = bufs[slot & 3];
    slot++;
    kimi_utf8_to_utf16(v, out, 2047);
    out[2047] = 0;
    return out;
}

KIMI_WINAPI int32_t shim__wputenv(const uint16_t *kv)
{
    char tmp[2048];

    if (!kv)
        return -1;
    if (kimi_utf16_to_utf8(kv, 2047, tmp, sizeof(tmp)) == (size_t)-1)
        return -1;
    return shim__putenv(tmp) == 0 ? 0 : -1;
}

/* _wcmdln is a data export: a pointer to the wide command line. */
uint16_t *kimi_w32_wcmdln;

void kimi_crt_ext_attach(kimi_w32_ctx *c)
{
    if (c)
        kimi_w32_wcmdln = kimi_guest_cmdline_w(c);
}

/* --------------------------------------------------------------- time */

static void kx_fill_tm(void *out, const struct tm *tmv)
{
    int32_t *p = (int32_t *)out;

    if (!p)
        return;
    p[0] = tmv->tm_sec;
    p[1] = tmv->tm_min;
    p[2] = tmv->tm_hour;
    p[3] = tmv->tm_mday;
    p[4] = tmv->tm_mon;
    p[5] = tmv->tm_year;
    p[6] = tmv->tm_wday;
    p[7] = tmv->tm_yday;
    p[8] = tmv->tm_isdst;
}

KIMI_WINAPI void *shim_localtime(const int64_t *when)
{
    static __thread uint8_t buf[64];
    time_t t = when ? (time_t)*when : time(NULL);
    struct tm tmv;

    if (!localtime_r(&t, &tmv))
        return NULL;
    kx_fill_tm(buf, &tmv);
    return buf;
}

KIMI_WINAPI void *shim_gmtime(const int64_t *when)
{
    static __thread uint8_t buf[64];
    time_t t = when ? (time_t)*when : time(NULL);
    struct tm tmv;

    if (!gmtime_r(&t, &tmv))
        return NULL;
    kx_fill_tm(buf, &tmv);
    return buf;
}

KIMI_WINAPI void *shim__localtime64(const int64_t *when)
{
    return shim_localtime(when);
}

KIMI_WINAPI void *shim__gmtime64(const int64_t *when)
{
    return shim_gmtime(when);
}

KIMI_WINAPI char *shim_asctime(const void *tmv)
{
    static __thread char buf[32];
    const int32_t *p = (const int32_t *)tmv;
    static const char *days[7] = {"Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"};
    static const char *mons[12] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun",
                                   "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};

    if (!p || p[6] < 0 || p[6] > 6 || p[4] < 0 || p[4] > 11)
        return NULL;
    snprintf(buf, sizeof(buf), "%s %s %2d %02d:%02d:%02d %d\n", days[p[6]], mons[p[4]],
             (int)p[3], (int)p[2], (int)p[1], (int)p[0], (int)(p[5] + 1900));
    return buf;
}

/* ------------------------------------------------------ legacy _wstat */

/* msvcrt.dll's _wstat fills struct _stat (the legacy 32-bit layout):
 * dev(4) ino(2) mode(2) nlink(2) uid(2) gid(2) rdev(4) size(4)
 * atime(4) mtime(4) ctime(4) - 36 bytes total, 4-byte aligned fields. */
KIMI_WINAPI int32_t shim__wstat(const uint16_t *path, void *out)
{
    char host[2048];
    char win[2048];
    struct stat st;
    uint8_t *p = (uint8_t *)out;
    static const uint8_t zero[36];

    if (!path || !out) {
        set_errno(KX_EINVAL);
        return -1;
    }
    if (kimi_utf16_to_utf8(path, (size_t)-1, win, sizeof(win)) == (size_t)-1) {
        set_errno(KX_EINVAL);
        return -1;
    }
    if (kimi_host_path(win, host, sizeof(host)) != 0 || stat(host, &st) != 0) {
        set_errno(KX_ENOENT);
        return -1;
    }
    memcpy(p, zero, sizeof(zero));
    {
        uint32_t mode = (uint32_t)((st.st_mode & 0777) |
                                   (S_ISDIR(st.st_mode) ? 0040000u : 0100000u));
        int32_t v;

        memcpy(p + 0, &(uint32_t){0}, 4); /* st_dev */
        {
            uint16_t ino = (uint16_t)(st.st_ino & 0xFFFF);
            uint16_t m16 = (uint16_t)mode;
            int16_t nl = (int16_t)st.st_nlink;

            memcpy(p + 4, &ino, 2);
            memcpy(p + 6, &m16, 2);
            memcpy(p + 8, &nl, 2);
        }
        memcpy(p + 16, &(uint32_t){0}, 4); /* st_rdev */
        v = (int32_t)st.st_size;
        memcpy(p + 20, &v, 4);
        v = (int32_t)st.st_atime;
        memcpy(p + 24, &v, 4);
        v = (int32_t)st.st_mtime;
        memcpy(p + 28, &v, 4);
        v = (int32_t)st.st_ctime;
        memcpy(p + 32, &v, 4);
    }
    return 0;
}
/* -------- plain (unchecked) wide copy helpers -------------------------
   These are the pre-UCRT msvcrt entry points; the _s variants live in
   win32_ucrt.c. */
KIMI_WINAPI uint16_t *shim_wcscpy(uint16_t *dst, const uint16_t *src)
{
    uint16_t *d = dst;

    if (!dst || !src)
        return dst;
    while ((*d++ = *src++) != 0)
        ;
    return dst;
}

KIMI_WINAPI uint16_t *shim_wcsncpy(uint16_t *dst, const uint16_t *src, size_t n)
{
    size_t i = 0;

    if (!dst || !src)
        return dst;
    for (; i < n && src[i]; i++)
        dst[i] = src[i];
    for (; i < n; i++)
        dst[i] = 0;
    return dst;
}

KIMI_WINAPI uint16_t *shim_wcscat(uint16_t *dst, const uint16_t *src)
{
    size_t n;

    if (!dst || !src)
        return dst;
    n = kx_wlen(dst);
    (void)shim_wcscpy(dst + n, src);
    return dst;
}

KIMI_WINAPI uint16_t *shim_wcsncat(uint16_t *dst, const uint16_t *src, size_t n)
{
    size_t at, i = 0;

    if (!dst || !src)
        return dst;
    at = kx_wlen(dst);
    for (; i < n && src[i]; i++)
        dst[at + i] = src[i];
    dst[at + i] = 0;
    return dst;
}

KIMI_WINAPI void *shim_wmemcpy(void *dst, const void *src, size_t n)
{
    if (dst && src && n)
        memcpy(dst, src, n);
    return dst;
}

KIMI_WINAPI void *shim_wmemmove(void *dst, const void *src, size_t n)
{
    if (dst && src && n)
        memmove(dst, src, n);
    return dst;
}

KIMI_WINAPI void *shim_wmemset(void *dst, int c, size_t n)
{
    if (dst && n)
        memset(dst, c, n);
    return dst;
}

KIMI_WINAPI int32_t shim_wmemcmp(const void *a, const void *b, size_t n)
{
    return (a && b) ? memcmp(a, b, n) : 0;
}

KIMI_WINAPI uint16_t *shim_wmemchr(const uint16_t *s, uint16_t c, size_t n)
{
    size_t i;

    if (!s)
        return NULL;
    for (i = 0; i < n; i++) {
        if (s[i] == c)
            return (uint16_t *)(s + i);
    }
    return NULL;
}

/* -------- wctype / iswctype ---------------------------------------------
   iswalpha() and friends are compiled by the MinGW headers into
   iswctype(c, <mask>), so the masks must be the MSVCRT ones, not a private
   encoding of our own. */
#define KXIS_UPPER 0x0001u
#define KXIS_LOWER 0x0002u
#define KXIS_DIGIT 0x0004u
#define KXIS_SPACE 0x0008u
#define KXIS_PUNCT 0x0010u
#define KXIS_CONTROL 0x0020u
#define KXIS_BLANK 0x0040u
#define KXIS_HEX 0x0080u
#define KXIS_ALPHA 0x0100u

KIMI_WINAPI w32_dword shim_wctype(const uint16_t *name)
{
    static const struct {
        const char *name;
        w32_dword mask;
    } table[] = {
        {"alnum", KXIS_ALPHA | KXIS_DIGIT},
        {"alpha", KXIS_ALPHA},
        {"blank", KXIS_BLANK},
        {"cntrl", KXIS_CONTROL},
        {"digit", KXIS_DIGIT},
        {"graph", KXIS_ALPHA | KXIS_DIGIT | KXIS_PUNCT},
        {"lower", KXIS_LOWER},
        {"print", KXIS_ALPHA | KXIS_DIGIT | KXIS_PUNCT | KXIS_BLANK},
        {"punct", KXIS_PUNCT},
        {"space", KXIS_SPACE},
        {"upper", KXIS_UPPER},
        {"xdigit", KXIS_HEX},
    };
    char tmp[16];
    size_t i;

    if (!name)
        return 0;
    if (kimi_utf16_to_utf8(name, (size_t)-1, tmp, sizeof(tmp)) == (size_t)-1)
        return 0;
    for (i = 0; i < sizeof(table) / sizeof(table[0]); i++) {
        if (strcmp(tmp, table[i].name) == 0)
            return table[i].mask;
    }
    return 0;
}

KIMI_WINAPI int32_t shim_iswctype(uint32_t c, w32_dword mask)
{
    if (!mask)
        return 0;
    if ((mask & KXIS_UPPER) && shim_iswupper(c))
        return 1;
    if ((mask & KXIS_LOWER) && shim_iswlower(c))
        return 1;
    if ((mask & KXIS_DIGIT) && shim_iswdigit(c))
        return 1;
    if ((mask & KXIS_SPACE) && shim_iswspace(c))
        return 1;
    if ((mask & KXIS_PUNCT) && shim_iswpunct(c))
        return 1;
    if ((mask & KXIS_CONTROL) && (c < 0x20 || c == 0x7f))
        return 1;
    if ((mask & KXIS_BLANK) && (c == ' ' || c == '	'))
        return 1;
    if ((mask & KXIS_HEX) && shim_iswxdigit(c))
        return 1;
    if ((mask & KXIS_ALPHA) && shim_iswalpha(c))
        return 1;
    return 0;
}
