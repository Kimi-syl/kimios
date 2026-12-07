/* win32_kernel_ext4.c - environment blocks, find-ex, time/date pictures and
 * the thread pool surface the System32 console tools touch.
 *
 * where.exe asks for the environment and the working directory in wide form,
 * choice.exe prints its prompt with GetTimeFormatW/GetDateFormatW-free paths
 * but certutil.exe starts thread pool timers before doing any work, so both
 * halves live here.
 *
 * The thread pool is the one place where "pretend it worked" would be worse
 * than failing: a timer that never fires silently changes program behaviour.
 * Creation therefore fails with ERROR_CALL_NOT_IMPLEMENTED (120), which the
 * caller can report, and the cancel/wait/close entry points - which every
 * program calls unconditionally during cleanup - are no-ops on any handle.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_SUCCESS              0
#define KERROR_FILE_NOT_FOUND       2
#define KERROR_INVALID_HANDLE       6
#define KERROR_INVALID_PARAMETER    87
#define KERROR_CALL_NOT_IMPLEMENTED 120
#define KERROR_INSUFFICIENT_BUFFER  122
#define KERROR_ENVVAR_NOT_FOUND     203

#define INVALID_HANDLE_VALUE        ((w32_handle)(uintptr_t)-1)

static kimi_w32_ctx *EX(void)
{
    return kimi_ctx();
}

static w32_dword efail(kimi_w32_ctx *c, w32_dword err)
{
    kimi_set_last_error(c, err);
    return err;
}

static size_t ewlen(const uint16_t *s)
{
    size_t n = 0;

    if (!s)
        return 0;
    while (s[n])
        n++;
    return n;
}

/* ------------------------------------------------------------ environment */

KIMI_WINAPI w32_dword shim_GetEnvironmentVariableW(const uint16_t *name,
                                                   uint16_t *buf, w32_dword cap)
{
    kimi_w32_ctx *c = EX();
    char narrow[1024];
    uint16_t wide[4096];
    const char *v;
    size_t units;

    if (!name || !kimi_ptr_ok(name, 2))
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    if (kimi_utf16_to_utf8(name, -1, narrow, sizeof(narrow)) == (size_t)-1)
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    v = kimi_env_get(narrow);
    if (!v)
        return (efail(c, KERROR_ENVVAR_NOT_FOUND), 0);
    if (kimi_utf8_to_utf16(v, wide, 4096) == (size_t)-1)
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    units = ewlen(wide);
    if (!buf || cap == 0)
        return (w32_dword)(units + 1);
    if (cap <= units) {
        /* Windows reports the needed size, terminator included, when the
         * buffer is too small and leaves the buffer untouched. */
        efail(c, KERROR_INSUFFICIENT_BUFFER);
        return (w32_dword)(units + 1);
    }
    if (!kimi_ptr_ok(buf, (cap > 0 ? cap : 2) * 2))
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    memcpy(buf, wide, (units + 1) * 2);
    return (w32_dword)units;
}

KIMI_WINAPI w32_dword shim_GetCurrentDirectoryW(w32_dword cap, uint16_t *buf)
{
    kimi_w32_ctx *c = EX();
    char cwd[2048], win[2100];
    uint16_t wide[2100];
    size_t units;

    if (!getcwd(cwd, sizeof(cwd)))
        return 0;
    kimi_win_path(cwd, win, sizeof(win));
    if (kimi_utf8_to_utf16(win, wide, 2100) == (size_t)-1)
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    units = ewlen(wide);
    if (!buf || cap == 0)
        return (w32_dword)(units + 1);
    if (cap <= units)
        return (efail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    memcpy(buf, wide, (units + 1) * 2);
    return (w32_dword)units;
}

/* FIND_FIRST_EX_* flags are performance hints; the search itself is identical
 * to FindFirstFileW, so the call forwards and only the level/op are validated. */
KIMI_WINAPI w32_handle shim_FindFirstFileExW(const uint16_t *pattern,
                                             w32_dword level, void *data,
                                             w32_dword search_op, void *filter,
                                             w32_dword flags)
{
    (void)filter;
    (void)flags;
    if (level > 1 || search_op > 1) {
        efail(EX(), KERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    if (kimi_dbg_enabled()) {
        char narrow[1024];

        if (pattern && kimi_utf16_to_utf8(pattern, -1, narrow, sizeof(narrow)))
            kimi_dbg("FindFirstFileExW(%s, level=%u)\n", narrow, (unsigned)level);
    }
    return shim_FindFirstFileW(pattern, data);
}


/* ------------------------------------------------------ time and date text */

typedef struct {
    uint16_t year, month, dow, day, hour, minute, second, ms;
} wsys_time;

static int put_u16_text(uint16_t *out, size_t cap, size_t *pos, uint16_t ch)
{
    if (*pos + 1 >= cap)
        return 0;
    out[(*pos)++] = ch;
    return 1;
}

static int put_ascii_text(uint16_t *out, size_t cap, size_t *pos, const char *s)
{
    while (*s) {
        if (!put_u16_text(out, cap, pos, (uint16_t)(unsigned char)*s))
            return 0;
        s++;
    }
    return 1;
}

static int put_number_text(uint16_t *out, size_t cap, size_t *pos, unsigned v,
                           int digits)
{
    uint16_t tmp[8];
    int n = 0, i;

    if (v == 0)
        tmp[n++] = '0';
    while (v > 0 && n < 8) {
        tmp[n++] = (uint16_t)('0' + (v % 10));
        v /= 10;
    }
    while (n < digits && n < 8)
        tmp[n++] = '0';
    for (i = n - 1; i >= 0; i--)
        if (!put_u16_text(out, cap, pos, tmp[i]))
            return 0;
    return 1;
}

static const char *const short_days[7] = {"Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"};
static const char *const long_days[7] = {"Sunday", "Monday", "Tuesday", "Wednesday",
                                         "Thursday", "Friday", "Saturday"};
static const char *const short_months[12] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun",
                                             "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};
static const char *const long_months[12] = {"January", "February", "March", "April",
                                            "May", "June", "July", "August",
                                            "September", "October", "November",
                                            "December"};

/* Picture strings are the documented Windows format: h/hh/H/HH, m/mm, s/ss,
 * t/tt, d/dd/ddd/dddd, M/MM/MMM/MMMM, y/yy/yyyy, '/' and single quotes for
 * literals.  Anything unrecognised is copied through, which is what the Win32
 * implementation does with separators. */
static int format_picture(const wsys_time *t, const uint16_t *pic, int is_time,
                          uint16_t *out, size_t cap, size_t *pos)
{
    size_t i = 0;
    int quoted = 0;

    while (pic[i]) {
        uint16_t ch = pic[i];

        if (quoted) {
            if (ch == '\'') {
                quoted = 0;
            } else if (!put_u16_text(out, cap, pos, ch)) {
                return 0;
            }
            i++;
            continue;
        }
        if (ch == '\'') {
            quoted = 1;
            i++;
            continue;
        }
        if (is_time && (ch == 'h' || ch == 'H')) {
            unsigned hour = t->hour;
            unsigned digits = (pic[i + 1] == ch) ? 2u : 1u;

            if (ch == 'h') {
                hour = hour % 12;
                if (hour == 0)
                    hour = 12;
            }
            if (!put_number_text(out, cap, pos, hour, (int)digits))
                return 0;
            i += digits;
            continue;
        }
        if (ch == 'h' || ch == 'H') {
            /* time tokens inside a date picture: copy through */
            if (!put_u16_text(out, cap, pos, ch))
                return 0;
            i++;
            continue;
        }
        if (ch == 'm') {
            if (pic[i + 1] == 'm') {
                if (!put_number_text(out, cap, pos, t->minute, 2))
                    return 0;
                i += 2;
            } else {
                if (!put_number_text(out, cap, pos, t->minute, 0))
                    return 0;
                i++;
            }
            continue;
        }
        if (ch == 's') {
            if (pic[i + 1] == 's') {
                if (!put_number_text(out, cap, pos, t->second, 2))
                    return 0;
                i += 2;
            } else {
                if (!put_number_text(out, cap, pos, t->second, 0))
                    return 0;
                i++;
            }
            continue;
        }
        if (ch == 't') {
            const char *ampm = t->hour < 12 ? "AM" : "PM";

            if (pic[i + 1] == 't')
                i += 2;
            else
                i++;
            if (!put_ascii_text(out, cap, pos, ampm))
                return 0;
            continue;
        }
        if (ch == 'd') {
            unsigned n = 1;

            while (pic[i + n] == 'd' && n < 4)
                n++;
            if (n == 1)
                (void)put_number_text(out, cap, pos, t->day, 0);
            else if (n == 2)
                (void)put_number_text(out, cap, pos, t->day, 2);
            else if (n == 3)
                (void)put_ascii_text(out, cap, pos, short_days[t->dow % 7]);
            else
                (void)put_ascii_text(out, cap, pos, long_days[t->dow % 7]);
            i += n;
            continue;
        }
        if (ch == 'M') {
            unsigned n = 1;

            while (pic[i + n] == 'M' && n < 4)
                n++;
            if (n == 1)
                (void)put_number_text(out, cap, pos, t->month, 0);
            else if (n == 2)
                (void)put_number_text(out, cap, pos, t->month, 2);
            else if (n == 3)
                (void)put_ascii_text(out, cap, pos, short_months[(t->month - 1) % 12]);
            else
                (void)put_ascii_text(out, cap, pos, long_months[(t->month - 1) % 12]);
            i += n;
            continue;
        }
        if (ch == 'y') {
            unsigned n = 1;

            while (pic[i + n] == 'y' && n < 4)
                n++;
            if (n <= 2) {
                unsigned short_year = (unsigned)(t->year % 100);

                (void)put_number_text(out, cap, pos, short_year, n == 2 ? 2 : 0);
            } else {
                (void)put_number_text(out, cap, pos, t->year, 0);
            }
            i += n;
            continue;
        }
        if (!put_u16_text(out, cap, pos, ch))
            return 0;
        i++;
    }
    return 1;
}

static void read_system_time(const void *ptr, wsys_time *t)
{
    const uint16_t *w = (const uint16_t *)ptr;

    memset(t, 0, sizeof(*t));
    if (!ptr || !kimi_ptr_ok(ptr, 16))
        return;
    t->year = w[0];
    t->month = w[1];
    t->dow = w[2];
    t->day = w[3];
    t->hour = w[4];
    t->minute = w[5];
    t->second = w[6];
    t->ms = w[7];
}

static const uint16_t g_default_time_pic[] = {'h', ':', 'm', 'm', ':', 's', 's', ' ', 't', 't', 0};
static const uint16_t g_default_date_pic[] = {'M', '/', 'd', '/', 'y', 'y', 'y', 'y', 0};

KIMI_WINAPI int32_t shim_GetTimeFormatW(w32_dword locale, w32_dword flags,
                                        const void *systime,
                                        const uint16_t *pic, uint16_t *buf,
                                        int32_t cap)
{
    kimi_w32_ctx *c = EX();
    wsys_time t;
    uint16_t tmp[256];
    size_t pos = 0;
    size_t need;

    (void)locale;
    (void)flags;
    read_system_time(systime, &t);
    if (!format_picture(&t, pic ? pic : g_default_time_pic, 1, tmp,
                        sizeof(tmp) / sizeof(tmp[0]), &pos))
        return (efail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    tmp[pos] = 0;
    need = pos + 1;
    if (!buf || cap <= 0)
        return (w32_dword)need;
    if ((size_t)cap < need)
        return (efail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    if (!kimi_ptr_ok(buf, need * 2))
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    memcpy(buf, tmp, need * 2);
    return (w32_dword)pos;
}

KIMI_WINAPI int32_t shim_GetDateFormatW(w32_dword locale, w32_dword flags,
                                        const void *systime,
                                        const uint16_t *pic, uint16_t *buf,
                                        int32_t cap)
{
    kimi_w32_ctx *c = EX();
    wsys_time t;
    uint16_t tmp[256];
    size_t pos = 0;
    size_t need;

    (void)locale;
    (void)flags;
    read_system_time(systime, &t);
    if (!format_picture(&t, pic ? pic : g_default_date_pic, 0, tmp,
                        sizeof(tmp) / sizeof(tmp[0]), &pos))
        return (efail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    tmp[pos] = 0;
    need = pos + 1;
    if (!buf || cap <= 0)
        return (w32_dword)need;
    if ((size_t)cap < need)
        return (efail(c, KERROR_INSUFFICIENT_BUFFER), 0);
    if (!kimi_ptr_ok(buf, need * 2))
        return (efail(c, KERROR_INVALID_PARAMETER), 0);
    memcpy(buf, tmp, need * 2);
    return (w32_dword)pos;
}

/* ----------------------------------------------------------- thread pool */

KIMI_WINAPI w32_ptr shim_CreateThreadpoolTimer(void *callback, void *ctx,
                                               void *environment)
{
    (void)callback;
    (void)ctx;
    (void)environment;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI void shim_SetThreadpoolTimer(w32_ptr timer, void *due, w32_dword ms,
                                         w32_dword period)
{
    (void)timer;
    (void)due;
    (void)ms;
    (void)period;
}

KIMI_WINAPI void shim_WaitForThreadpoolTimerCallbacks(w32_ptr timer, w32_bool cancel)
{
    (void)timer;
    (void)cancel;
}

KIMI_WINAPI void shim_CloseThreadpoolTimer(w32_ptr timer)
{
    (void)timer;
}

KIMI_WINAPI w32_bool shim_IsThreadpoolTimerSet(w32_ptr timer)
{
    (void)timer;
    return 0; /* no timer was ever handed out */
}

KIMI_WINAPI w32_ptr shim_CreateThreadpoolWait(void *callback, void *ctx,
                                              void *environment)
{
    (void)callback;
    (void)ctx;
    (void)environment;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI void shim_SetThreadpoolWait(w32_ptr wait, w32_handle handle, void *timeout)
{
    (void)wait;
    (void)handle;
    (void)timeout;
}

KIMI_WINAPI void shim_WaitForThreadpoolWaitCallbacks(w32_ptr wait, w32_bool cancel)
{
    (void)wait;
    (void)cancel;
}

KIMI_WINAPI void shim_CloseThreadpoolWait(w32_ptr wait)
{
    (void)wait;
}

KIMI_WINAPI w32_ptr shim_CreateThreadpoolWork(void *callback, void *ctx,
                                              void *environment)
{
    (void)callback;
    (void)ctx;
    (void)environment;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI void shim_SubmitThreadpoolWork(w32_ptr work)
{
    (void)work;
}

KIMI_WINAPI void shim_WaitForThreadpoolWorkCallbacks(w32_ptr work, w32_bool cancel)
{
    (void)work;
    (void)cancel;
}

KIMI_WINAPI void shim_CloseThreadpoolWork(w32_ptr work)
{
    (void)work;
}

KIMI_WINAPI w32_bool shim_TrySubmitThreadpoolCallback(void *callback, void *ctx,
                                                      void *environment)
{
    (void)callback;
    (void)ctx;
    (void)environment;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

KIMI_WINAPI w32_ptr shim_CreateThreadpoolCleanupGroup(void)
{
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI void shim_CloseThreadpoolCleanupGroup(w32_ptr group)
{
    (void)group;
}

KIMI_WINAPI void shim_CloseThreadpoolCleanupGroupMembers(w32_ptr group, w32_bool cancel,
                                                         void *ctx)
{
    (void)group;
    (void)cancel;
    (void)ctx;
}

KIMI_WINAPI void shim_SetThreadpoolCallbackCleanupGroup(void *environment,
                                                        w32_ptr group, void *fn)
{
    (void)environment;
    (void)group;
    (void)fn;
}

KIMI_WINAPI w32_ptr shim_CreateThreadpool(void *environment)
{
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI void shim_CloseThreadpool(w32_ptr pool)
{
    (void)pool;
}

/* Directory change notifications would need a host inotify watcher; the
 * guest gets one honest failure instead of a handle that never signals. */
KIMI_WINAPI w32_handle shim_FindFirstChangeNotificationW(const uint16_t *path,
                                                         w32_bool subtree,
                                                         w32_dword filter)
{
    (void)path;
    (void)subtree;
    (void)filter;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return INVALID_HANDLE_VALUE;
}

KIMI_WINAPI w32_bool shim_FindNextChangeNotification(w32_handle change)
{
    (void)change;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

KIMI_WINAPI w32_bool shim_FindCloseChangeNotification(w32_handle change)
{
    (void)change;
    efail(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

/* No kernel object in this layer has a name, so an Open*ByName must not
 * invent one: ERROR_FILE_NOT_FOUND is what Windows reports for a missing
 * name. */
KIMI_WINAPI w32_handle shim_OpenSemaphoreW(w32_dword access, w32_bool inherit,
                                           const uint16_t *name)
{
    (void)access;
    (void)inherit;
    (void)name;
    efail(EX(), KERROR_FILE_NOT_FOUND);
    return 0;
}

KIMI_WINAPI w32_handle shim_OpenSemaphoreA(w32_dword access, w32_bool inherit,
                                           const char *name)
{
    (void)name;
    return shim_OpenSemaphoreW(access, inherit, NULL);
}

/* -------------------------------------------------------- attach / tables */

int kimi_kernel_ext4_attach(kimi_w32_ctx *c)
{
    (void)c;
    return 0;
}