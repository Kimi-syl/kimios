/* win32_kernel_ext2.c - kernel32 surface the System32 console tools need.
 *
 * where.exe, sort.exe, findstr.exe, fc.exe and choice.exe are console
 * programs: they probe the console, look up locales, format Win32 error
 * messages, convert file times and ask for system information.  None of that
 * needs to pretend: the host really is an x86_64 Linux with a UTF-8 stdin and
 * a single "console", so the shims below report exactly that.
 *
 * Layouts follow the Windows SDK and are written field by field because the
 * guest reads them at their native offsets.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_SUCCESS            0
#define KERROR_FILE_NOT_FOUND     2
#define KERROR_PATH_NOT_FOUND     3
#define KERROR_ACCESS_DENIED      5
#define KERROR_INVALID_HANDLE     6
#define KERROR_NOT_ENOUGH_MEMORY  8
#define KERROR_INVALID_PARAMETER  87
#define KERROR_CALL_NOT_IMPLEMENTED 120
#define KERROR_INSUFFICIENT_BUFFER 122
#define KERROR_ENVVAR_NOT_FOUND   203
#define KERROR_MR_MID_NOT_FOUND   317
#define KERROR_RESOURCE_TYPE_NOT_FOUND 1813

#define KFILE_ATTRIBUTE_READONLY  0x01
#define KFILE_ATTRIBUTE_DIRECTORY 0x10
#define KFILE_ATTRIBUTE_NORMAL    0x80
#define KINVALID_FILE_ATTRIBUTES  ((w32_dword)0xFFFFFFFFu)

#define LOCALE_USER_DEFAULT 0x0400u
#define LOCALE_SYSTEM_DEFAULT 0x0800u
#define LCID_EN_US 0x0409u

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static w32_bool kfail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

/* Windows path (UTF-16) -> host path. */
static int whost(const uint16_t *wpath, char *host, size_t cap)
{
    char win[2048];

    if (!wpath || !kimi_ptr_ok(wpath, 2))
        return -1;
    if (kimi_utf16_to_utf8(wpath, (size_t)-1, win, sizeof(win)) == (size_t)-1)
        return -1;
    return kimi_host_path(win, host, cap);
}

/* UTF-8 -> guest UTF-16 buffer, returns units written (no NUL). */
static w32_dword kputw(uint16_t *dst, w32_dword cap, const char *src)
{
    size_t units;

    if (!dst || cap == 0)
        return 0;
    units = kimi_utf8_to_utf16(src, dst, (size_t)cap);
    return (w32_dword)(units < (size_t)cap ? units : (size_t)cap - 1);
}

/* ------------------------------------------------------------ console */

/* --- console input -------------------------------------------------------
   ReadConsole returns AT MOST nInputChars and leaves the rest of the console
   input buffer untouched.  Interactive programs (choice.exe is the motivating
   one) read one keystroke at a time and then expect the CR/LF that follows
   it, so a host line has to be spilled into a pushback buffer rather than
   handed to the first caller in one piece. */
static uint16_t g_cpush[4096];
static size_t g_cpush_len;
static size_t g_cpush_pos;

static int kx_console_fill(void)
{
    char line[8192];

    if (g_cpush_pos < g_cpush_len)
        return 1;
    if (!fgets(line, sizeof(line), stdin))
        return 0;
    g_cpush_len = kimi_utf8_to_utf16(line, g_cpush, 4096);
    g_cpush_pos = 0;
    if (!g_cpush_len)
        return 0;
    /* the console delivers CRLF for the Enter key */
    if (g_cpush[g_cpush_len - 1] == '\n' &&
        !(g_cpush_len >= 2 && g_cpush[g_cpush_len - 2] == '\r')) {
        g_cpush[g_cpush_len - 1] = '\r';
        if (g_cpush_len < 4095)
            g_cpush[g_cpush_len++] = '\n';
    }
    return 1;
}

int kimi_console_wait_stdin(void)
{
    return kx_console_fill();
}

/* Number of synthesized KEY_EVENT records still queued.  A CRLF produced by
   the Enter key is one key press on Windows, so the LF is not an event. */
static size_t kx_event_count(void)
{
    size_t i, n = 0;

    for (i = g_cpush_pos; i < g_cpush_len; i++) {
        if (g_cpush[i] != '\n')
            n++;
    }
    return n;
}

static void kx_make_record(uint8_t *rec, uint16_t ch)
{
    memset(rec, 0, 20);
    *(uint16_t *)(rec + 0) = 1;   /* KEY_EVENT */
    *(uint32_t *)(rec + 4) = 1;   /* bKeyDown */
    *(uint16_t *)(rec + 8) = 1;   /* wRepeatCount */
    *(uint16_t *)(rec + 10) = ch == '\r' ? 0x0D : ch;
    *(uint16_t *)(rec + 12) = 0;  /* wVirtualScanCode */
    *(uint16_t *)(rec + 14) = ch; /* uChar */
    *(uint32_t *)(rec + 16) = 0;  /* dwControlKeyState */
}

static int kx_console_records(w32_ptr recs, w32_dword len, w32_dword *got, int consume)
{
    uint8_t *dst;
    size_t i, n = 0;

    if (got)
        *got = 0;
    if (!recs || !len) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (!kx_console_fill())
        return 1; /* end of input: no events, not an error */
    dst = (uint8_t *)(uintptr_t)recs;
    for (i = g_cpush_pos; i < g_cpush_len && n < (size_t)len; i++) {
        if (g_cpush[i] == '\n') {
            if (consume)
                g_cpush_pos = i + 1;
            continue;
        }
        kx_make_record(dst + n * 20, g_cpush[i]);
        n++;
        if (consume)
            g_cpush_pos = i + 1;
    }
    if (got)
        *got = (w32_dword)n;
    return 1;
}

static int kx_console_read(kimi_w32_ctx *c, w32_ptr buf, w32_dword chars,
                           w32_dword *read_chars)
{
    size_t want, avail, take, i;

    if (read_chars)
        *read_chars = 0;
    if (!buf || !chars) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (!kx_console_fill())
        return 1; /* EOF: a zero length read, not an error */
    want = (size_t)chars;
    avail = g_cpush_len - g_cpush_pos;
    take = want < avail ? want : avail;
    for (i = 0; i < take; i++)
        *(uint16_t *)((uint8_t *)(uintptr_t)buf + i * 2) = g_cpush[g_cpush_pos + i];
    g_cpush_pos += take;
    if (read_chars)
        *read_chars = (w32_dword)take;
    return 1;
}

KIMI_WINAPI w32_bool shim_ReadConsoleW(w32_handle h, w32_ptr buf, w32_dword chars,
                                       w32_dword *read_chars, w32_ptr ctl)
{
    (void)h;
    (void)ctl; /* pInputControl / UNICODE_NULL */
    return kx_console_read(CX(), buf, chars, read_chars);
}

KIMI_WINAPI w32_bool shim_ReadConsoleA(w32_handle h, w32_ptr buf, w32_dword chars,
                                       w32_dword *read_chars, w32_ptr ctl)
{
    uint16_t converted[4096];
    w32_dword got = 0;
    size_t bytes;

    (void)h;
    (void)ctl;
    if (!buf || !chars) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (!kx_console_read(CX(), (w32_ptr)(uintptr_t)converted,
                         chars > 4096 ? 4096 : chars, &got))
        return 0;
    bytes = kimi_utf16_to_utf8(converted, got, (char *)(uintptr_t)buf, chars);
    if (bytes == (size_t)-1) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (read_chars)
        *read_chars = (w32_dword)bytes;
    return 1;
}

KIMI_WINAPI w32_bool shim_FlushConsoleInputBuffer(w32_handle h)
{
    (void)h;
    g_cpush_pos = g_cpush_len;
    return 1;
}

KIMI_WINAPI w32_bool shim_PeekConsoleInputW(w32_handle h, void *recs, w32_dword len,
                                            w32_dword *read_chars)
{
    (void)h;
    return kx_console_records((w32_ptr)(uintptr_t)recs, len, read_chars, 0);
}

KIMI_WINAPI w32_bool shim_ReadConsoleInputW(w32_handle h, void *recs, w32_dword len,
                                            w32_dword *read_chars)
{
    (void)h;
    return kx_console_records((w32_ptr)(uintptr_t)recs, len, read_chars, 1);
}

KIMI_WINAPI w32_bool shim_GetNumberOfConsoleInputEvents(w32_handle h, w32_dword *count)
{
    (void)h;
    if (!count) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    (void)kx_console_fill();
    *count = (w32_dword)(g_cpush_pos < g_cpush_len ? kx_event_count() : 0);
    return 1;
}

KIMI_WINAPI w32_bool shim_Beep(w32_dword freq, w32_dword dur)
{
    /* No host speaker is wired up, but the request is not an error: Windows
     * only fails Beep when the console is detached. */
    (void)freq;
    (void)dur;
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleTextAttribute(w32_handle h, uint16_t attr)
{
    kimi_console_set_attr(h, attr);
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleCursorPosition(w32_handle h, w32_dword pos)
{
    /* Bit-packed COORD: low 16 bits X, high 16 bits Y. */
    kimi_console_set_cursor(h, (int)(pos & 0xFFFFu), (int)(pos >> 16));
    return 1;
}

KIMI_WINAPI w32_dword shim_GetConsoleCP(void)
{
    return 65001;
}

KIMI_WINAPI w32_bool shim_AllocConsole(void)
{
    return 0; /* the guest already owns the host stdin/stdout */
}

KIMI_WINAPI w32_bool shim_FreeConsole(void)
{
    return 0;
}

KIMI_WINAPI w32_handle shim_GetConsoleWindow(void)
{
    return 0;
}

KIMI_WINAPI w32_bool shim_SetConsoleTitleW(const uint16_t *title)
{
    (void)title;
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleTitleA(const char *title)
{
    (void)title;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetConsoleTitleW(uint16_t *buf, w32_dword cap)
{
    if (buf && cap)
        buf[0] = 0;
    return 0;
}

/* ------------------------------------------------------------- locale */

KIMI_WINAPI w32_dword shim_GetThreadLocale(void)
{
    return LCID_EN_US;
}

KIMI_WINAPI w32_dword shim_GetUserDefaultLCID(void)
{
    return LCID_EN_US;
}

KIMI_WINAPI w32_dword shim_GetSystemDefaultLCID(void)
{
    return LCID_EN_US;
}

KIMI_WINAPI w32_dword shim_GetUserDefaultUILanguage(void)
{
    return LCID_EN_US;
}

KIMI_WINAPI w32_dword shim_GetSystemDefaultUILanguage(void)
{
    return LCID_EN_US;
}

KIMI_WINAPI uint16_t shim_GetSystemDefaultLangID(void)
{
    return 0x0409;
}

KIMI_WINAPI uint16_t shim_GetUserDefaultLangID(void)
{
    return 0x0409;
}

KIMI_WINAPI w32_dword shim_SetThreadUILanguage(w32_dword lang)
{
    return lang ? lang : LCID_EN_US;
}

KIMI_WINAPI w32_bool shim_SetThreadPreferredUILanguages(w32_dword flags, const void *langs,
                                                        w32_dword *count)
{
    (void)flags;
    (void)langs;
    if (count && kimi_ptr_ok(count, 4))
        *count = 1;
    return 1;
}

KIMI_WINAPI int32_t shim_LCIDToLocaleName(w32_dword lcid, uint16_t *name, int32_t cap,
                                          w32_dword flags)
{
    (void)flags;
    if (!name || cap <= 0)
        return 0;
    kputw(name, (w32_dword)cap, "en-US");
    return 6;
}

KIMI_WINAPI w32_dword shim_LocaleNameToLCID(const uint16_t *name, w32_dword flags)
{
    (void)name;
    (void)flags;
    return LCID_EN_US;
}

KIMI_WINAPI w32_bool shim_IsValidLocale(w32_dword lcid, w32_dword flags)
{
    (void)flags;
    return lcid == LCID_EN_US || lcid == LOCALE_USER_DEFAULT || lcid == LOCALE_SYSTEM_DEFAULT;
}

KIMI_WINAPI w32_bool shim_IsValidLocaleName(const uint16_t *name)
{
    (void)name;
    return 1;
}

/* LOCALE_* constants (subset that console tools ask for). */
#define LC_NONE 0
KIMI_WINAPI int32_t shim_GetLocaleInfoW(w32_dword lcid, w32_dword lctype, uint16_t *buf,
                                        int32_t cap)
{
    const char *s = NULL;
    char tmp[64];

    (void)lcid;
    switch (lctype) {
    case 0x00000001: /* LOCALE_ILANGUAGE */
        s = "0409";
        break;
    case 0x00000002: /* LOCALE_SLANGUAGE */
        s = "English (United States)";
        break;
    case 0x00000003: /* LOCALE_SABBREVLANGNAME */
        s = "ENU";
        break;
    case 0x00000004: /* LOCALE_SNATIVELANGNAME */
        s = "English";
        break;
    case 0x00000006: /* LOCALE_SCOUNTRY */
        s = "United States";
        break;
    case 0x00000007: /* LOCALE_SABBREVCTRYNAME */
        s = "USA";
        break;
    case 0x00000008: /* LOCALE_SNATIVECTRYNAME */
        s = "United States";
        break;
    case 0x0000000e: /* LOCALE_SDECIMAL */
        s = ".";
        break;
    case 0x0000000f: /* LOCALE_STHOUSAND */
        s = ",";
        break;
    case 0x00000010: /* LOCALE_SGROUPING */
        s = "3;0";
        break;
    case 0x00000011: /* LOCALE_IDIGITS */
        s = "2";
        break;
    case 0x00000012: /* LOCALE_ILZERO */
        s = "1";
        break;
    case 0x00000013: /* LOCALE_SNATIVEDIGITS */
        s = "0123456789";
        break;
    case 0x00000014: /* LOCALE_SCURRENCY */
        s = "$";
        break;
    case 0x00000016: /* LOCALE_SMONDECIMALSEP */
        s = ".";
        break;
    case 0x00000017: /* LOCALE_SMONTHOUSANDSEP */
        s = ",";
        break;
    case 0x0000001d: /* LOCALE_SDATE */
        s = "/";
        break;
    case 0x0000001e: /* LOCALE_STIME */
        s = ":";
        break;
    case 0x0000001f: /* LOCALE_SSHORTDATE */
        s = "M/d/yyyy";
        break;
    case 0x00000020: /* LOCALE_SLONGDATE */
        s = "dddd, MMMM d, yyyy";
        break;
    case 0x00000021: /* LOCALE_IDATE */
        s = "0";
        break;
    case 0x00000023: /* LOCALE_ITIME */
        s = "0";
        break;
    case 0x00000028: /* LOCALE_S1159 */
        s = "AM";
        break;
    case 0x00000029: /* LOCALE_S2359 */
        s = "PM";
        break;
    case 0x0000002a:
    case 0x0000002b:
    case 0x0000002c:
    case 0x0000002d:
    case 0x0000002e:
    case 0x0000002f:
    case 0x00000030: { /* LOCALE_SDAYNAME1..7 */
        static const char *days[7] = {"Monday", "Tuesday", "Wednesday", "Thursday",
                                      "Friday", "Saturday", "Sunday"};

        s = days[lctype - 0x2a];
        break;
    }
    case 0x00000038: { /* LOCALE_SMONTHNAME1 */
        s = "January";
        break;
    }
    case 0x00000039:
        s = "February";
        break;
    case 0x0000003a:
        s = "March";
        break;
    case 0x0000003b:
        s = "April";
        break;
    case 0x0000003c:
        s = "May";
        break;
    case 0x0000003d:
        s = "June";
        break;
    case 0x0000003e:
        s = "July";
        break;
    case 0x0000003f:
        s = "August";
        break;
    case 0x00000040:
        s = "September";
        break;
    case 0x00000041:
        s = "October";
        break;
    case 0x00000042:
        s = "November";
        break;
    case 0x00000043:
        s = "December";
        break;
    case 0x00000058: /* LOCALE_FONTSIGNATURE */
        return 0;
    case 0x00000059: /* LOCALE_SISO639LANGNAME */
        s = "en";
        break;
    case 0x0000005a: /* LOCALE_SISO3166CTRYNAME */
        s = "US";
        break;
    case 0x0000005c: /* LOCALE_SNAME */
        s = "en-US";
        break;
    case 0x00001003: /* LOCALE_STIMEFORMAT */
        s = "h:mm:ss tt";
        break;
    case 0x00001006: /* LOCALE_SYEARMONTH */
        s = "MMMM yyyy";
        break;
    default:
        return 0;
    }
    if (!s) {
        snprintf(tmp, sizeof(tmp), "%d", 0);
        s = tmp;
    }
    if (!buf || cap <= 0)
        return (int32_t)strlen(s) + 1;
    if ((size_t)cap < strlen(s) + 1)
        return 0;
    kputw(buf, (w32_dword)cap, s);
    return (int32_t)strlen(s) + 1;
}

KIMI_WINAPI int32_t shim_GetLocaleInfoEx(const uint16_t *name, w32_dword lctype, uint16_t *buf,
                                         int32_t cap)
{
    (void)name;
    return shim_GetLocaleInfoW(LCID_EN_US, lctype, buf, cap);
}

/* CompareString: CSTR_LESS_THAN(1), CSTR_EQUAL(2), CSTR_GREATER_THAN(3). */
static int32_t cmp_result(int cmp)
{
    if (cmp < 0)
        return 1;
    if (cmp > 0)
        return 3;
    return 2;
}

KIMI_WINAPI int32_t shim_CompareStringA(w32_dword lcid, w32_dword flags, const char *a,
                                        int32_t alen, const char *b, int32_t blen)
{

    size_t la, lb;
    int ignore = (flags & 1) != 0; /* NORM_IGNORECASE */
    int r;

    (void)lcid;
    if (!a || !b) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    la = alen < 0 ? strlen(a) : (size_t)alen;
    lb = blen < 0 ? strlen(b) : (size_t)blen;
    if (la != lb) {
        size_t n = la < lb ? la : lb;

        r = memcmp(a, b, n);
        if (r == 0)
            return la < lb ? 1 : 3;
    }
    r = ignore ? strncasecmp(a, b, la < lb ? la : lb) : strncmp(a, b, la < lb ? la : lb);
    if (r == 0 && la != lb)
        return la < lb ? 1 : 3;
    return cmp_result(r);
}

KIMI_WINAPI int32_t shim_CompareStringW(w32_dword lcid, w32_dword flags, const uint16_t *a,
                                        int32_t alen, const uint16_t *b, int32_t blen)
{
    size_t la, lb, i, n;
    int ignore = (flags & 1) != 0;

    (void)lcid;
    if (!a || !b) {
        kfail(CX(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    la = alen < 0 ? shim_wcslen(a) : (size_t)alen;
    lb = blen < 0 ? shim_wcslen(b) : (size_t)blen;
    n = la < lb ? la : lb;
    for (i = 0; i < n; i++) {
        uint32_t ca = a[i], cb = b[i];

        if (ignore) {
            ca = shim_towlower(ca);
            cb = shim_towlower(cb);
        }
        if (ca != cb)
            return ca < cb ? 1 : 3;
    }
    if (la == lb)
        return 2;
    return la < lb ? 1 : 3;
}

KIMI_WINAPI int32_t shim_CompareStringOrdinal(const uint16_t *a, int32_t alen,
                                              const uint16_t *b, int32_t blen,
                                              w32_bool ignore_case)
{
    return shim_CompareStringW(LCID_EN_US, ignore_case ? 1 : 0, a, alen, b, blen);
}

/* FindStringOrdinal(FIND_FROMSTART ...). */
KIMI_WINAPI int32_t shim_FindStringOrdinal(w32_dword flags, const uint16_t *hay, int32_t haylen,
                                           const uint16_t *needle, int32_t needlelen,
                                           w32_bool ignore_case)
{

    size_t hlen, nlen, i;
    int from_end = (flags & 0x800000) != 0;
    int startswith = (flags & 0x100000) != 0;
    int endswith = (flags & 0x200000) != 0;

    if (!hay || !needle)
        return -1;
    hlen = haylen < 0 ? shim_wcslen(hay) : (size_t)haylen;
    nlen = needlelen < 0 ? shim_wcslen(needle) : (size_t)needlelen;
    if (nlen > hlen)
        return -1;
    if (startswith) {
        for (i = 0; i < nlen; i++) {
            uint32_t ca = hay[i], cb = needle[i];

            if (ignore_case) {
                ca = shim_towlower(ca);
                cb = shim_towlower(cb);
            }
            if (ca != cb)
                return -1;
        }
        return 0;
    }
    if (endswith) {
        size_t off = hlen - nlen;

        for (i = 0; i < nlen; i++) {
            uint32_t ca = hay[off + i], cb = needle[i];

            if (ignore_case) {
                ca = shim_towlower(ca);
                cb = shim_towlower(cb);
            }
            if (ca != cb)
                return -1;
        }
        return (int32_t)off;
    }
    if (from_end) {
        size_t k = hlen - nlen;

        for (;;) {
            int match = 1;

            for (i = 0; i < nlen; i++) {
                uint32_t ca = hay[k + i], cb = needle[i];

                if (ignore_case) {
                    ca = shim_towlower(ca);
                    cb = shim_towlower(cb);
                }
                if (ca != cb) {
                    match = 0;
                    break;
                }
            }
            if (match)
                return (int32_t)k;
            if (k == 0)
                break;
            k--;
        }
        return -1;
    }
    for (i = 0; i + nlen <= hlen; i++) {
        size_t j;
        int match = 1;

        for (j = 0; j < nlen; j++) {
            uint32_t ca = hay[i + j], cb = needle[j];

            if (ignore_case) {
                ca = shim_towlower(ca);
                cb = shim_towlower(cb);
            }
            if (ca != cb) {
                match = 0;
                break;
            }
        }
        if (match)
            return (int32_t)i;
    }
    return -1;
}

KIMI_WINAPI int32_t shim_lstrcmpW(const uint16_t *a, const uint16_t *b)
{

    return shim_wcscmp(a, b);
}

KIMI_WINAPI int32_t shim_lstrcmpiW(const uint16_t *a, const uint16_t *b)
{

    return shim__wcsicmp(a, b);
}

KIMI_WINAPI w32_bool shim_FoldStringW(w32_dword flags, const uint16_t *src, int32_t srclen,
                                      uint16_t *dst, int32_t dstlen)
{
    size_t n, i, out = 0;
    int upper = (flags & 0x0001) != 0; /* MAP_UPPER */
    int lower = (flags & 0x0002) != 0; /* MAP_LOWER */

    if (!src || !dst || dstlen <= 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    n = srclen < 0 ? shim_wcslen(src) : (size_t)srclen;
    if ((size_t)dstlen <= n) {
        if (srclen < 0) {
            dstlen = (int32_t)n + 1;
            dst[dstlen - 1] = 0;
        } else {
            return kfail(CX(), KERROR_INSUFFICIENT_BUFFER);
        }
    }
    for (i = 0; i < n && out + 1 < (size_t)dstlen; i++) {
        uint16_t ch = src[i];

        if (upper)
            ch = (uint16_t)shim_towupper(ch);
        else if (lower)
            ch = (uint16_t)shim_towlower(ch);
        dst[out++] = ch;
    }
    dst[out] = 0;
    return (w32_bool)out;
}

/* CT_CTYPE1 classification used by GetStringTypeW. */
KIMI_WINAPI w32_bool shim_GetStringTypeW(w32_dword type, const uint16_t *src, int32_t len,
                                         uint16_t *out)
{
    size_t n, i;

    if (type != 1) /* CT_CTYPE1 is all the console tools use */
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (!src || !out)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    n = len < 0 ? shim_wcslen(src) : (size_t)len;
    for (i = 0; i < n; i++) {
        uint32_t ch = src[i];
        uint16_t f = 0;

        if (ch < 0x80) {
            if (ch >= 'A' && ch <= 'Z') {
                f |= 0x0001; /* C1_UPPER */
                f |= 0x0100; /* C1_ALPHA */
                if (ch <= 'F')
                    f |= 0x0080; /* C1_XDIGIT */
            } else if (ch >= 'a' && ch <= 'z') {
                f |= 0x0002; /* C1_LOWER */
                f |= 0x0100;
                if (ch <= 'f')
                    f |= 0x0080;
            } else if (ch >= '0' && ch <= '9') {
                f |= 0x0004; /* C1_DIGIT */
                f |= 0x0080;
            } else if (ch == ' ' || ch == '\t') {
                f |= 0x0008; /* C1_SPACE */
                if (ch == ' ')
                    f |= 0x0040; /* C1_BLANK */
            } else if (ch == '\n' || ch == '\r' || ch == '\f' || ch == '\v' || ch < 0x20) {
                f |= 0x0020; /* C1_CNTRL */
            } else {
                f |= 0x0010; /* C1_PUNCT */
            }
        } else {
            f |= 0x0100;
        }
        out[i] = f;
    }
    return 1;
}

/* ------------------------------------------------------- error messages */

struct kmsg {
    w32_dword code;
    const char *text;
};

static const struct kmsg kmsgs[] = {
    {2, "The system cannot find the file specified."},
    {3, "The system cannot find the path specified."},
    {5, "Access is denied."},
    {6, "The handle is invalid."},
    {8, "Not enough storage is available to process this command."},
    {13, "The data is invalid."},
    {14, "Not enough storage is available to complete this operation."},
    {18, "No more files have been found."},
    {19, "The media is write protected."},
    {24, "The program issued a command but the command length is incorrect."},
    {29, "The system cannot write to the specified device."},
    {30, "The system cannot read from the specified device."},
    {32, "The process cannot access the file because it is being used by another process."},
    {33, "The process cannot access the file because another process has locked a portion "
         "of the file."},
    {39, "The disk is full."},
    {80, "The file exists."},
    {87, "The parameter is incorrect."},
    {109, "The pipe has been ended."},
    {112, "There is not enough space on the disk."},
    {120, "This function is not supported on this system."},
    {122, "The data area passed to a system call is too small."},
    {126, "The specified module could not be found."},
    {127, "The specified procedure could not be found."},
    {183, "Cannot create a file when that file already exists."},
    {203, "The system could not find the environment option that was entered."},
    {206, "The filename or extension is too long."},
    {234, "More data is available."},
    {487, "Attempt to access invalid address."},
    {1008, "An attempt was made to reference a token that does not exist."},
    {1010, "The configuration registry key is invalid."},
    {1011, "The configuration registry key could not be opened."},
    {1012, "The configuration registry key could not be read."},
    {1013, "The configuration registry key could not be written."},
};

static const char *kmsg_lookup(w32_dword code)
{
    size_t i;

    for (i = 0; i < sizeof(kmsgs) / sizeof(kmsgs[0]); i++)
        if (kmsgs[i].code == code)
            return kmsgs[i].text;
    return NULL;
}

#define FMT_ALLOCATE_BUFFER 0x00000100
#define FMT_IGNORE_INSERTS  0x00000200
#define FMT_FROM_SYSTEM     0x00001000
#define FMT_FROM_HMODULE    0x00000800

KIMI_WINAPI w32_dword shim_FormatMessageW(w32_dword flags, const void *source, w32_dword msgid,
                                          w32_dword langid, uint16_t *buf, w32_dword size,
                                          void *args)
{
    kimi_w32_ctx *c = CX();
    const char *text;
    char full[512];
    size_t units;

    (void)langid;
    (void)args;
    if (!(flags & (FMT_FROM_SYSTEM | FMT_FROM_HMODULE)))
        return (kfail(c, KERROR_INVALID_PARAMETER), 0);
    if (flags & FMT_FROM_HMODULE) {
        kimi_set_last_error(c, KERROR_RESOURCE_TYPE_NOT_FOUND);
        return 0;
    }
    text = kmsg_lookup(msgid);
    if (!text) {
        kimi_set_last_error(c, KERROR_MR_MID_NOT_FOUND);
        return 0;
    }
    snprintf(full, sizeof(full), "%s\r\n", text);
    units = strlen(full);
    if (flags & FMT_ALLOCATE_BUFFER) {
        uint16_t *mem;

        if (!buf)
            return (kfail(c, KERROR_INVALID_PARAMETER), 0);
        mem = (uint16_t *)kimi_heap_alloc((units + 1) * 2, 2);
        if (!mem)
            return (kfail(c, KERROR_NOT_ENOUGH_MEMORY), 0);
        kputw(mem, (w32_dword)units + 1, full);
        *(uint16_t **)buf = mem;
        return (w32_dword)units;
    }
    if (!buf || size == 0)
        return (kfail(c, KERROR_INVALID_PARAMETER), 0);
    if (size < units + 1)
        return (kfail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    kputw(buf, size, full);
    return (w32_dword)units;
}


/* ---------------------------------------------------------- file times */

static void put_u16(uint8_t *p, uint16_t v)
{
    memcpy(p, &v, 2);
}

static void put_u32(uint8_t *p, uint32_t v)
{
    memcpy(p, &v, 4);
}

static void put_u64(uint8_t *p, uint64_t v)
{
    memcpy(p, &v, 8);
}

/* UTC FILETIME for a host unix time (100ns ticks since 1601). */
static uint64_t ft_from_unix(int64_t t)
{
    return (uint64_t)((t + 11644473600ll) * 10000000ll);
}

/* SYSTEMTIME is eight uint16s: year, month, dow, day, hour, min, sec, ms. */
static void fill_systemtime(uint8_t *out, int64_t unix_s, int64_t sub100ns)
{
    struct tm tmv;
    time_t t = (time_t)unix_s;

    memset(out, 0, 16);
    if (!gmtime_r(&t, &tmv)) {
        put_u16(out + 0, 1601);
        put_u16(out + 2, 1);
        put_u16(out + 6, 1);
        return;
    }
    put_u16(out + 0, (uint16_t)(tmv.tm_year + 1900));
    put_u16(out + 2, (uint16_t)(tmv.tm_mon + 1));
    put_u16(out + 4, (uint16_t)tmv.tm_wday);
    put_u16(out + 6, (uint16_t)tmv.tm_mday);
    put_u16(out + 8, (uint16_t)tmv.tm_hour);
    put_u16(out + 10, (uint16_t)tmv.tm_min);
    put_u16(out + 12, (uint16_t)tmv.tm_sec);
    put_u16(out + 14, (uint16_t)(sub100ns / 10000));
}

KIMI_WINAPI w32_bool shim_FileTimeToSystemTime(const void *ft, void *st)
{
    uint64_t ticks;
    int64_t unix_s;
    int64_t rem;

    if (!ft || !st || !kimi_ptr_ok(ft, 8) || !kimi_ptr_ok(st, 16))
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    memcpy(&ticks, ft, 8);
    unix_s = (int64_t)(ticks / 10000000ull) - 11644473600ll;
    rem = (int64_t)(ticks % 10000000ull);
    fill_systemtime((uint8_t *)st, unix_s, rem);
    return 1;
}

/* Time-zone offset in seconds for a unix instant (east positive). */
static int64_t tz_offset(int64_t t)
{
    time_t tt = (time_t)t;
    struct tm ltm;

    if (!localtime_r(&tt, &ltm))
        return 0;
    return (int64_t)ltm.tm_gmtoff;
}

KIMI_WINAPI w32_bool shim_FileTimeToLocalFileTime(const void *ft, void *out)
{
    uint64_t ticks;
    int64_t t;
    int64_t off;

    if (!ft || !out)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    memcpy(&ticks, ft, 8);
    t = (int64_t)(ticks / 10000000ull) - 11644473600ll;
    off = tz_offset(t);
    ticks = (uint64_t)((t + off + 11644473600ll) * 10000000ll);
    memcpy(out, &ticks, 8);
    return 1;
}

KIMI_WINAPI w32_bool shim_LocalFileTimeToFileTime(const void *ft, void *out)
{
    uint64_t ticks;
    int64_t t;
    int64_t off;

    if (!ft || !out)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    memcpy(&ticks, ft, 8);
    t = (int64_t)(ticks / 10000000ull) - 11644473600ll;
    off = tz_offset(t);
    ticks = (uint64_t)((t - off + 11644473600ll) * 10000000ll);
    memcpy(out, &ticks, 8);
    return 1;
}

KIMI_WINAPI int32_t shim_CompareFileTime(const void *a, const void *b)
{
    uint64_t ta = 0, tb = 0;

    if (a)
        memcpy(&ta, a, 8);
    if (b)
        memcpy(&tb, b, 8);
    if (ta < tb)
        return -1;
    if (ta > tb)
        return 1;
    return 0;
}

KIMI_WINAPI void shim_GetSystemTimePreciseAsFileTime(void *ft)
{
    shim_GetSystemTimeAsFileTime(ft);
}

/* --------------------------------------------------------- file info */

KIMI_WINAPI w32_dword shim_GetFileAttributesW(const uint16_t *path)
{
    char host[2048];
    struct stat st;
    w32_dword attr;

    if (whost(path, host, sizeof(host)) != 0)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), KINVALID_FILE_ATTRIBUTES);
    if (stat(host, &st) != 0)
        return (kfail(CX(), KERROR_FILE_NOT_FOUND), KINVALID_FILE_ATTRIBUTES);
    attr = S_ISDIR(st.st_mode) ? KFILE_ATTRIBUTE_DIRECTORY : KFILE_ATTRIBUTE_NORMAL;
    if ((st.st_mode & 0222) == 0)
        attr |= KFILE_ATTRIBUTE_READONLY;
    return attr;
}

KIMI_WINAPI w32_bool shim_GetFileAttributesExW(const uint16_t *path, w32_dword level, void *info)
{
    char host[2048];
    struct stat st;
    uint8_t *p = (uint8_t *)info;

    if (!info || level != 0 /* GetFileExInfoStandard */)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (whost(path, host, sizeof(host)) != 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (stat(host, &st) != 0) {
        kimi_set_last_error(CX(), KERROR_FILE_NOT_FOUND);
        return 0;
    }
    memset(p, 0, 36);
    put_u32(p + 0, S_ISDIR(st.st_mode) ? KFILE_ATTRIBUTE_DIRECTORY : KFILE_ATTRIBUTE_NORMAL);
    put_u64(p + 4, ft_from_unix(st.st_ctime));
    put_u64(p + 12, ft_from_unix(st.st_atime));
    put_u64(p + 20, ft_from_unix(st.st_mtime));
    put_u32(p + 28, (uint32_t)((uint64_t)st.st_size >> 32));
    put_u32(p + 32, (uint32_t)st.st_size);
    return 1;
}

KIMI_WINAPI w32_bool shim_GetFileInformationByHandle(w32_handle h, void *info)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    uint8_t *p = (uint8_t *)info;
    struct stat st;
    int fd;

    if (!info)
        return kfail(c, KERROR_INVALID_PARAMETER);
    fp = kimi_stream_fp(c, (w32_ptr)h);
    if (!fp)
        return kfail(c, KERROR_INVALID_HANDLE);
    fd = fileno(fp);
    if (fstat(fd, &st) != 0)
        return kfail(c, KERROR_INVALID_HANDLE);
    memset(p, 0, 52);
    put_u32(p + 0, S_ISDIR(st.st_mode) ? KFILE_ATTRIBUTE_DIRECTORY : KFILE_ATTRIBUTE_NORMAL);
    put_u64(p + 4, ft_from_unix(st.st_ctime));
    put_u64(p + 12, ft_from_unix(st.st_atime));
    put_u64(p + 20, ft_from_unix(st.st_mtime));
    put_u32(p + 28, 0x1234ABCD);
    put_u32(p + 32, (uint32_t)((uint64_t)st.st_size >> 32));
    put_u32(p + 36, (uint32_t)st.st_size);
    put_u32(p + 40, (uint32_t)st.st_nlink);
    put_u32(p + 44, 0);
    put_u32(p + 48, (uint32_t)(st.st_ino & 0xFFFFFFFF));
    return 1;
}

KIMI_WINAPI w32_dword shim_GetLongPathNameW(const uint16_t *path, uint16_t *buf, w32_dword cap)
{
    char host[2048], real[4096], win[4200];

    if (whost(path, host, sizeof(host)) != 0)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    if (!realpath(host, real))
        return (kfail(CX(), KERROR_FILE_NOT_FOUND), 0);
    kimi_win_path(real, win, sizeof(win));
    if (!buf || cap == 0)
        return (w32_dword)strlen(win) + 1;
    if (cap < strlen(win) + 1)
        return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
    return kputw(buf, cap, win);
}

KIMI_WINAPI w32_dword shim_GetLongPathNameA(const char *path, char *buf, w32_dword cap)
{
    uint16_t wpath[2048], wbuf[4200];
    w32_dword n;

    if (!path)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    kputw(wpath, 2047, path);
    wpath[2047] = 0;
    n = shim_GetLongPathNameW(wpath, wbuf, 4200);
    if (n == 0)
        return 0;
    if (!buf || cap == 0)
        return n;
    {
        char utf8[4200];
        size_t units = kimi_utf16_to_utf8(wbuf, (size_t)-1, utf8, sizeof(utf8));

        if (units == (size_t)-1)
            return 0;
        if (cap < units + 1)
            return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
        memcpy(buf, utf8, units + 1);
        return (w32_dword)units;
    }
}

/* -------------------------------------------------------------- system */

KIMI_WINAPI w32_bool shim_HeapSetInformation(w32_handle heap, int32_t cls, void *info,
                                             w32_size len)
{
    (void)heap;
    (void)cls;
    (void)info;
    (void)len;
    return 1;
}

KIMI_WINAPI w32_bool shim_HeapValidate(w32_handle heap, w32_dword flags, const void *ptr)
{
    (void)heap;
    (void)flags;
    (void)ptr;
    return 1;
}

KIMI_WINAPI w32_bool shim_GlobalMemoryStatusEx(void *info)
{
    uint8_t *p = (uint8_t *)info;
    uint64_t total = 0, avail = 0;
    FILE *fp;

    if (!info || !kimi_ptr_ok(info, 64))
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    {
        uint32_t len = 0;

        memcpy(&len, p, 4);
        if (len < 64)
            return kfail(CX(), KERROR_INVALID_PARAMETER);
    }
    fp = fopen("/proc/meminfo", "r");
    if (fp) {
        char line[256];

        while (fgets(line, sizeof(line), fp)) {
            unsigned long long kb;

            if (sscanf(line, "MemTotal: %llu kB", &kb) == 1)
                total = (uint64_t)kb * 1024ull;
            else if (sscanf(line, "MemAvailable: %llu kB", &kb) == 1)
                avail = (uint64_t)kb * 1024ull;
        }
        fclose(fp);
    }
    if (!total)
        total = 8ull << 30;
    if (!avail)
        avail = total / 2;
    memset(p + 4, 0, 60);
    put_u32(p + 4, (uint32_t)((total - avail) * 100ull / total));
    put_u64(p + 8, total);
    put_u64(p + 16, avail);
    put_u64(p + 24, total + (total / 2));
    put_u64(p + 32, avail + (total / 4));
    put_u64(p + 40, (uint64_t)1 << 43);
    put_u64(p + 48, (uint64_t)1 << 43);
    put_u64(p + 56, 0);
    return 1;
}


KIMI_WINAPI void shim_GetNativeSystemInfo(void *info)
{
    shim_GetSystemInfo(info);
}

KIMI_WINAPI w32_bool shim_GetComputerNameW(uint16_t *buf, w32_dword *size)
{
    char name[256];
    size_t n;

    if (!buf || !size)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (gethostname(name, sizeof(name)) != 0)
        snprintf(name, sizeof(name), "KIMI");
    name[sizeof(name) - 1] = 0;
    n = strlen(name);
    if (*size < n + 1)
        return kfail(CX(), KERROR_INSUFFICIENT_BUFFER);
    kputw(buf, *size, name);
    *size = (w32_dword)n;
    return 1;
}

KIMI_WINAPI w32_bool shim_GetComputerNameExW(int32_t fmt, uint16_t *buf, w32_dword *size)
{
    char name[256];
    size_t n;

    if (!buf || !size)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (gethostname(name, sizeof(name)) != 0)
        snprintf(name, sizeof(name), "kimi");
    name[sizeof(name) - 1] = 0;
    if (fmt == 1 /* ComputerNameDnsDomain */) {
        char *dot = strchr(name, '.');

        if (dot)
            snprintf(name, sizeof(name), "%s", dot + 1);
        else
            name[0] = 0;
    } else if (fmt == 2 || fmt == 3) { /* DnsFullyQualified / NetBIOS */
        char *dot = strchr(name, '.');

        if (dot && fmt == 3)
            *dot = 0;
    }
    n = strlen(name);
    if (*size < n + 1)
        return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
    kputw(buf, *size, name);
    *size = (w32_dword)n;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetSystemDirectoryW(uint16_t *buf, w32_dword cap)
{
    if (!buf || cap == 0)
        return 0;
    if (cap < 20)
        return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
    kputw(buf, cap, "C:\\Windows\\System32");
    return 19;
}

KIMI_WINAPI w32_dword shim_GetSystemDirectoryA(char *buf, w32_dword cap)
{
    const char *s = "C:\\Windows\\System32";

    if (!buf || cap == 0)
        return 0;
    if (cap < strlen(s) + 1)
        return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
    strcpy(buf, s);
    return (w32_dword)strlen(s);
}

KIMI_WINAPI w32_dword shim_GetWindowsDirectoryW(uint16_t *buf, w32_dword cap)
{
    if (!buf || cap == 0)
        return 0;
    if (cap < 12)
        return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
    kputw(buf, cap, "C:\\Windows");
    return 10;
}

KIMI_WINAPI w32_bool shim_QueryFullProcessImageNameW(w32_handle proc, w32_dword flags,
                                                     uint16_t *buf, w32_dword *size)
{
    kimi_w32_ctx *c = CX();
    const char *path = (c && c->exe_path[0]) ? c->exe_path : "C:\\guest.exe";
    size_t n = strlen(path);

    (void)proc;
    (void)flags;
    if (!buf || !size)
        return kfail(c, KERROR_INVALID_PARAMETER);
    if (*size < n + 1)
        return (kfail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    kputw(buf, *size, path);
    *size = (w32_dword)n;
    return 1;
}

KIMI_WINAPI w32_bool shim_GetProcessTimes(w32_handle proc, void *creation, void *exit_t,
                                          void *kernel_t, void *user_t)
{
    kimi_w32_ctx *c = CX();
    int64_t now = (int64_t)(kimi_now_ns() / 1000000000ll);
    int64_t start = c && c->start_ms ? (int64_t)(c->start_ms / 1000) : now;

    (void)proc;
    if (creation)
        put_u64((uint8_t *)creation, ft_from_unix(start));
    if (exit_t)
        put_u64((uint8_t *)exit_t, 0);
    if (kernel_t)
        put_u64((uint8_t *)kernel_t, (uint64_t)((now - start) / 4) * 10000000ull);
    if (user_t)
        put_u64((uint8_t *)user_t, (uint64_t)((now - start) / 4) * 10000000ull);
    return 1;
}

KIMI_WINAPI w32_handle shim_OpenProcess(w32_dword access, w32_bool inherit, w32_dword pid)
{
    kimi_w32_ctx *c = CX();

    (void)access;
    (void)inherit;
    if (pid == (w32_dword)getpid())
        return (w32_handle)0x20000001; /* pseudo handle for ourselves */
    if (pid == 4)
        return (w32_handle)0x20000002; /* the System process always "exists" */
    kfail(c, KERROR_INVALID_PARAMETER);
    return 0;
}

static w32_dword g_error_mode;

KIMI_WINAPI w32_dword shim_GetErrorMode(void)
{
    return g_error_mode;
}

KIMI_WINAPI w32_dword shim_SetErrorMode(w32_dword mode)
{
    w32_dword old = g_error_mode;

    g_error_mode = mode;
    return old;
}

KIMI_WINAPI w32_bool shim_SetThreadErrorMode(w32_dword mode, w32_dword *old)
{
    if (old && kimi_ptr_ok(old, 4))
        *old = g_error_mode;
    g_error_mode = mode;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetThreadErrorMode(void)
{
    return g_error_mode;
}

KIMI_WINAPI w32_bool shim_InitOnceExecuteOnce(void *once, void *fn, void *param, void **ctx)
{
    w32_dword *state = (w32_dword *)once;
    w32_bool (*init)(void *, void *, void **) = (w32_bool (*)(void *, void *, void **))(uintptr_t)fn;

    if (!once || !fn)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (*state)
        return 1; /* already completed */
    if (!init(NULL, param, ctx))
        return 0;
    *state = 1;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetCurrentProcessorNumber(void)
{
    return 0;
}

KIMI_WINAPI w32_bool shim_AreFileApisANSI(void)
{
    return 1;
}

KIMI_WINAPI void shim_SetFileApisToANSI(void)
{
}

KIMI_WINAPI void shim_SetFileApisToOEM(void)
{
    /* The host has no OEM code page; conversions stay ANSI/UTF-8. */
}

KIMI_WINAPI w32_bool shim_IsDBCSLeadByte(uint8_t ch)
{
    (void)ch;
    return 0;
}

KIMI_WINAPI w32_bool shim_ApiSetQueryApiSetPresence(const uint16_t *name, w32_bool *present)
{
    (void)name;
    if (present && kimi_ptr_ok(present, 4))
        *present = 0;
    return 1;
}

KIMI_WINAPI void shim_DebugBreak(void)
{
    kimi_dbg("guest breakpoint\n");
}

KIMI_WINAPI void shim_OutputDebugStringW(const uint16_t *s)
{
    (void)s;
}

KIMI_WINAPI w32_dword shim_GetProfileStringA(const char *section, const char *key,
                                             const char *def, char *buf, w32_dword cap)
{
    (void)section;
    (void)key;
    if (!buf || cap == 0)
        return 0;
    if (!def)
        def = "";
    if (strlen(def) + 1 > cap)
        return 0;
    strcpy(buf, def);
    return (w32_dword)strlen(def);
}

KIMI_WINAPI w32_dword shim_GetProfileStringW(const uint16_t *section, const uint16_t *key,
                                             const uint16_t *def, uint16_t *buf, w32_dword cap)
{
    size_t n = 0;

    (void)section;
    (void)key;
    if (!buf || cap == 0)
        return 0;
    if (def)
        n = shim_wcslen(def);
    if (n + 1 > cap)
        return 0;
    if (n)
        memcpy(buf, def, (n + 1) * 2);
    else
        buf[0] = 0;
    return (w32_dword)n;
}

/* --------------------------------------------------- sync supplements */

/* CreateMutexExW is CreateMutexW with an access-rights word and the same
   ownership semantics, which the single-threaded guest models as an
   initially-signalled manual-reset event. */
KIMI_WINAPI w32_handle shim_CreateMutexExW(const void *attrs, const uint16_t *name,
                                           w32_dword flags, w32_dword access)
{
    (void)flags;
    (void)access;
    return shim_CreateMutexW((void *)attrs, 0, name);
}

/* K32GetProcessImageFileNameW is QueryFullProcessImageNameW without the
   flags word; both answer with the path this layer launched. */
KIMI_WINAPI w32_dword shim_K32GetProcessImageFileNameW(w32_handle proc, uint16_t *buf,
                                                       w32_dword cap)
{
    kimi_w32_ctx *c = CX();
    const char *path = (c && c->exe_path[0]) ? c->exe_path : "C:\\guest.exe";
    size_t units;

    if (!buf || !cap) {
        (void)kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    units = kimi_utf8_to_utf16(path, buf, cap);
    return (w32_dword)units;
}

KIMI_WINAPI w32_handle shim_CreateMutexW(void *attrs, w32_bool initial_owner, const uint16_t *name)
{
    /* An uncontended mutex behaves exactly like a manual-reset event that
     * starts out signalled; the guest is single threaded, so that is exact. */
    return shim_CreateEventW(attrs, 1, !initial_owner, name);
}

KIMI_WINAPI w32_handle shim_CreateMutexA(void *attrs, w32_bool initial_owner, const char *name)
{
    return shim_CreateEventA(attrs, 1, !initial_owner, name);
}

KIMI_WINAPI w32_bool shim_ReleaseMutex(w32_handle h)
{
    if (!h)
        return kfail(CX(), KERROR_INVALID_HANDLE);
    return 1;
}

KIMI_WINAPI w32_handle shim_CreateSemaphoreW(void *attrs, w32_dword initial, w32_dword max,
                                             const uint16_t *name)
{
    w32_handle h;

    (void)attrs;
    /* A named semaphore would need a name table shared with an existing
     * kernel object; guest software uses the unnamed form. */
    if (name && kimi_ptr_ok(name, 2) && name[0]) {
        kfail(CX(), KERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    }
    h = kimi_semaphore_create(initial, max);
    if (!h)
        kfail(CX(), KERROR_INVALID_PARAMETER);
    return h;
}

KIMI_WINAPI w32_handle shim_CreateSemaphoreExW(void *attrs, w32_dword initial, w32_dword max,
                                               const uint16_t *name, w32_dword flags,
                                               w32_dword access)
{
    (void)flags;
    (void)access;
    return shim_CreateSemaphoreW(attrs, initial, max, name);
}

KIMI_WINAPI w32_bool shim_ReleaseSemaphore(w32_handle h, w32_dword count, w32_dword *prev)
{
    w32_dword previous = 0;

    if (!kimi_semaphore_release(h, count, &previous)) {
        /* 298 = ERROR_TOO_MANY_POSTS: the release would exceed the maximum. */
        kfail(CX(), count == 0 ? KERROR_INVALID_PARAMETER : 298u);
        return 0;
    }
    if (prev && kimi_ptr_ok(prev, 4))
        *prev = previous;
    return 1;
}

KIMI_WINAPI w32_handle shim_OpenEventW(w32_dword access, w32_bool inherit, const uint16_t *name)
{
    (void)access;
    (void)inherit;
    (void)name;
    kfail(CX(), KERROR_FILE_NOT_FOUND);
    return 0;
}

KIMI_WINAPI w32_handle shim_OpenMutexW(w32_dword access, w32_bool inherit, const uint16_t *name)
{
    return shim_OpenEventW(access, inherit, name);
}

KIMI_WINAPI w32_bool shim_PulseEvent(w32_handle h)
{
    if (!h)
        return kfail(CX(), KERROR_INVALID_HANDLE);
    return 1;
}

KIMI_WINAPI w32_handle shim_CreateEventExW(void *attrs, const uint16_t *name, w32_dword flags,
                                           w32_dword access)
{
    (void)access;
    return shim_CreateEventW(attrs, (flags & 2) ? 1 : 0, (flags & 1) ? 1 : 0, name);
}

/* ------------------------------------------------------------- attach */

void kimi_kernel_ext2_attach(kimi_w32_ctx *c)
{
    (void)c;
}

/* GenerateConsoleCtrlEvent: there is no host console and no way to deliver a
 * CTRL_C/CTRL_BREAK event to a guest thread, but returning failure here aborts
 * shutdown paths in tools such as more.com that only issue it as a courtesy.
 * The event is accepted and dropped; the documented event ids are validated
 * so an obviously wrong argument is still rejected. */
KIMI_WINAPI w32_bool shim_GenerateConsoleCtrlEvent(w32_dword event, w32_dword group)
{
    kimi_w32_ctx *c = kimi_ctx();

    if (event != 0 && event != 1)
        return kfail(c, KERROR_INVALID_PARAMETER);
    (void)group;
    return 1;
}
