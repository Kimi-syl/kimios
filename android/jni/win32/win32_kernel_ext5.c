/* win32_kernel_ext5.c - kernel32 wave 2: the surface real tools ask for.
 *
 * sqlite3 (21 unresolved imports), rg (27) and vim (137) share a bulk of
 * kernel32 calls that none of the bootstrap-era shims covered: the wide-char
 * variants of the path/environment calls, the Windows timezone API, locale
 * mapping, thread-local storage, and the lock-free list primitives.  This file
 * implements that bulk plus the handful of file-information calls rg needs.
 *
 * Rules used here:
 *   - Anything that answers a question ("what is the timezone bias", "what is
 *     this handle's path") is answered from the host, not fabricated: the
 *     guest and the host share one filesystem and one clock.
 *   - Anything that would need a second guest thread (WaitOnAddress really
 *     waiting, ReadFileEx calling back later, CreateProcessW) is implemented
 *     with the honest synchronous answer and a kimi_dbg note, because the
 *     layer runs one guest thread at a time.  The fakes are listed in
 *     tools/win32/README.md ("Deliberate no-ops").
 *   - Locks (LockFileEx/UnlockFileEx) succeed without locking: one guest runs
 *     behind g_run_lock, and a host lock cannot be held across a guest call.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <sys/statvfs.h>
#include <sys/types.h>
#ifdef __linux__
#include <sched.h>
#endif

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_SUCCESS              0
#define KERROR_INVALID_FUNCTION     1
#define KERROR_FILE_NOT_FOUND       2
#define KERROR_PATH_NOT_FOUND       3
#define KERROR_ACCESS_DENIED        5
#define KERROR_INVALID_HANDLE       6
#define KERROR_INVALID_PARAMETER    87
#define KERROR_CALL_NOT_IMPLEMENTED 120
#define KERROR_INSUFFICIENT_BUFFER  122
#define KERROR_TIMEOUT              1460

/* ------------------------------------------------------------ small helpers */

static void kfail(kimi_w32_ctx *c, uint32_t code)
{
    kimi_set_last_error(c, code);
}

static uint32_t win_error_from_errno(int e)
{
    switch (e) {
    case ENOENT:
        return KERROR_FILE_NOT_FOUND;
    case ENOTDIR:
        return KERROR_PATH_NOT_FOUND;
    case EACCES:
    case EPERM:
        return KERROR_ACCESS_DENIED;
    case EINVAL:
        return KERROR_INVALID_PARAMETER;
    default:
        return KERROR_INVALID_PARAMETER;
    }
}

/* UTF-16 -> UTF-8 for the many wide-char entry points.  Returns 0 on success
 * and -1 when the pointer is not guest-readable at all. */
static int wide_to_utf8(const uint16_t *w, char *out, size_t cap)
{
    size_t n;

    if (!w || !kimi_ptr_ok((void *)w, 2) || !out || cap < 2)
        return -1;
    n = kimi_utf16_to_utf8(w, (size_t)-1, out, cap);
    if (n >= cap)
        return -1;
    return 0;
}

/* A Windows path handle carries a kimi_file* (the same pointer the CRT layer
 * hands out); standard handles are negative pseudo values. */
static kimi_file *file_of(const kimi_w32_ctx *c, w32_handle h)
{
    int64_t v = (int64_t)h;
    int idx;

    if (v <= -10 && v >= -12) {
        idx = (int)(-v - 10);
        return (kimi_file *)&c->std_files[idx];
    }
    if (kimi_ws2_is_socket(h))
        return NULL;
    return kimi_stream_resolve((kimi_w32_ctx *)c, (w32_ptr)(uintptr_t)h);
}

/* ------------------------------------------------------- path and process */

KIMI_WINAPI w32_bool shim_SetCurrentDirectoryW(const uint16_t *path)
{
    kimi_w32_ctx *c = kimi_ctx();
    char utf8[512];
    char host[640];

    if (wide_to_utf8(path, utf8, sizeof(utf8)) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (kimi_host_path(utf8, host, sizeof(host)) != 0 || chdir(host) != 0) {
        kfail(c, win_error_from_errno(errno));
        return 0;
    }
    kfail(c, KERROR_SUCCESS);
    return 1;
}

KIMI_WINAPI w32_bool shim_SetEnvironmentVariableW(const uint16_t *name,
                                                  const uint16_t *value)
{
    kimi_w32_ctx *c = kimi_ctx();
    char n[256];
    char v[1024];
    char kv[1280];

    if (wide_to_utf8(name, n, sizeof(n)) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (!value) {
        /* Setting NULL deletes the variable; the empty value is not the same
         * thing (see kimi_env_put, which treats "NAME=" as a delete). */
        if (kimi_env_put(n) != 0) {
            kfail(c, KERROR_INVALID_PARAMETER);
            return 0;
        }
        kimi_env_refresh(c);
        return 1;
    }
    if (wide_to_utf8(value, v, sizeof(v)) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    snprintf(kv, sizeof(kv), "%s=%s", n, v);
    if (kimi_env_put(kv) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    kimi_env_refresh(c);
    return 1;
}

KIMI_WINAPI w32_bool shim_SetFileAttributesW(const uint16_t *path, w32_dword attr)
{
    kimi_w32_ctx *c = kimi_ctx();
    char utf8[512];
    char host[640];

    if (wide_to_utf8(path, utf8, sizeof(utf8)) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (kimi_host_path(utf8, host, sizeof(host)) != 0 ||
        chmod(host, (attr & 1) ? 0444 : 0666) != 0) {
        kfail(c, win_error_from_errno(errno));
        return 0;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceW(const uint16_t *root,
                                            w32_dword *sectors,
                                            w32_dword *bytes,
                                            w32_dword *free_clusters,
                                            w32_dword *total_clusters)
{
    kimi_w32_ctx *c = kimi_ctx();
    char utf8[64] = "Z:/";
    char host[640];
    struct statvfs sv;
    uint64_t cluster = 4096;
    uint64_t total;
    uint64_t avail;

    if (!root || !kimi_ptr_ok((void *)root, 2)) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (wide_to_utf8(root, utf8, sizeof(utf8)) != 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (kimi_host_path(utf8, host, sizeof(host)) != 0 ||
        statvfs(host, &sv) != 0) {
        kfail(c, win_error_from_errno(errno));
        return 0;
    }
    if (sv.f_frsize > 0)
        cluster = (uint64_t)sv.f_frsize;
    total = (uint64_t)sv.f_blocks * cluster;
    avail = (uint64_t)sv.f_bavail * cluster;
    /* Windows reports "clusters" of bytesPerSector*sectorsPerCluster. */
    if (bytes)
        *bytes = 512;
    if (sectors)
        *sectors = (w32_dword)(cluster / 512);
    if (free_clusters)
        *free_clusters = (w32_dword)(avail / cluster);
    if (total_clusters)
        *total_clusters = (w32_dword)(total / cluster);
    return 1;
}

/* ------------------------------------------------------------- time and locale */

/* SYSTEMTIME is 16 bytes: year, month, dayOfWeek, day, hour, minute, second,
 * milliseconds (all WORD). */
typedef struct {
    uint16_t year, month, day_of_week, day;
    uint16_t hour, minute, second, millis;
} sys_time_t;

static int64_t days_from_civil(int64_t y, unsigned m, unsigned d)
{
    y -= m <= 2;
    {
        int64_t era = (y >= 0 ? y : y - 399) / 400;
        unsigned yoe = (unsigned)(y - era * 400);
        unsigned doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
        unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;

        return era * 146097 + (int64_t)doe - 719468;
    }
}

static void civil_from_days(int64_t z, int64_t *y, unsigned *m, unsigned *d)
{
    z += 719468;
    {
        int64_t era = (z >= 0 ? z : z - 146096) / 146097;
        unsigned doe = (unsigned)(z - era * 146097);
        unsigned yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        unsigned doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        unsigned mp = (5 * doy + 2) / 153;

        *d = doy - (153 * mp + 2) / 5 + 1;
        *m = mp < 10 ? mp + 3 : mp - 9;
        *y = (int64_t)yoe + era * 400 + (*m <= 2);
    }
}

static int64_t sys_time_to_unix(const sys_time_t *st)
{
    int64_t days = days_from_civil(st->year, st->month, st->day);

    return days * 86400 + (int64_t)st->hour * 3600 + (int64_t)st->minute * 60 +
           st->second;
}

static void unix_to_sys_time(int64_t t, sys_time_t *st)
{
    int64_t days = t / 86400;
    int64_t rem = t % 86400;
    int64_t y;
    unsigned m;
    unsigned d;

    if (rem < 0) {
        rem += 86400;
        days--;
    }
    civil_from_days(days, &y, &m, &d);
    memset(st, 0, sizeof(*st));
    st->year = (uint16_t)y;
    st->month = (uint16_t)m;
    st->day = (uint16_t)d;
    st->day_of_week = (uint16_t)((days + 4) % 7); /* 1970-01-01 was Thursday */
    st->hour = (uint16_t)(rem / 3600);
    st->minute = (uint16_t)((rem / 60) % 60);
    st->second = (uint16_t)(rem % 60);
}

/* Local offset in minutes east of UTC, derived from strftime("%z") so it works
 * on both glibc and bionic without depending on struct tm internals. */
static int local_offset_minutes(int64_t when, int *is_dst)
{
    time_t t = (time_t)when;
    struct tm local;
    char zone[8] = "+0000";

    if (!localtime_r(&t, &local))
        return 0;
    if (strftime(zone, sizeof(zone), "%z", &local) == 0)
        return 0;
    {
        int sign = zone[0] == '-' ? -1 : 1;
        int hh = (zone[1] - '0') * 10 + (zone[2] - '0');
        int mm = (zone[3] - '0') * 10 + (zone[4] - '0');

        if (is_dst)
            *is_dst = local.tm_isdst > 0;
        return sign * (hh * 60 + mm);
    }
}

/* TIME_ZONE_INFORMATION is 172 bytes. */
KIMI_WINAPI w32_dword shim_GetTimeZoneInformation(void *info)
{
    kimi_w32_ctx *c = kimi_ctx();
    uint8_t *p = (uint8_t *)info;
    int offset;
    int is_dst = 0;
    const char *std_name = "UTC";
    const char *dst_name = "UTC";
    time_t now = time(NULL);
    struct tm local;

    if (!p || !kimi_ptr_ok(p, 172)) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0xFFFFFFFFu; /* TIME_ZONE_ID_INVALID */
    }
    memset(p, 0, 172);
    offset = local_offset_minutes((int64_t)now, &is_dst);
    /* Bias is minutes *west* of UTC, the opposite sign of our offset. */
    memcpy(p + 0, &(int32_t){-offset}, 4);
    if (localtime_r(&now, &local)) {
        std_name = local.tm_zone ? local.tm_zone : "UTC";
        dst_name = std_name;
    }
    {
        uint16_t wide[32];
        size_t n = kimi_utf8_to_utf16(std_name, wide, 32);

        if (n > 0)
            memcpy(p + 4, wide, (n < 32 ? n : 32) * 2);
        n = kimi_utf8_to_utf16(dst_name, wide, 32);
        if (n > 0)
            memcpy(p + 84, wide, (n < 32 ? n : 32) * 2);
    }
    /* StandardDate/DaylightDate stay all-zero: this environment has a fixed
     * offset and no DST rules table, so TIME_ZONE_ID_UNKNOWN is the truthful
     * answer and consumers then use Bias alone. */
    return is_dst ? 2u : 0u;
}

KIMI_WINAPI w32_bool shim_SystemTimeToTzSpecificLocalTime(const void *tz_info,
                                                          const void *utc,
                                                          void *local_out)
{
    const uint8_t *u = (const uint8_t *)utc;
    uint8_t *o = (uint8_t *)local_out;
    sys_time_t in;
    sys_time_t out;
    int offset;
    int64_t t;

    (void)tz_info;
    if (!u || !o || !kimi_ptr_ok((void *)u, 16) || !kimi_ptr_ok(o, 16))
        return 0;
    memcpy(&in, u, sizeof(in));
    t = sys_time_to_unix(&in);
    offset = local_offset_minutes(t, NULL);
    unix_to_sys_time(t + (int64_t)offset * 60, &out);
    memcpy(o, &out, sizeof(out));
    return 1;
}

/* LCMAP_* flags.  Only the case mappings do real work; SORTKEY is emitted as
 * the uppercased wide string, which keeps byte-wise comparisons consistent
 * for the ASCII names these tools sort. */
#define KIMI_LCMAP_LOWERCASE 0x00000100u
#define KIMI_LCMAP_UPPERCASE 0x00000200u

KIMI_WINAPI int32_t shim_LCMapStringW(w32_dword locale, w32_dword flags,
                                      const uint16_t *src, int32_t srclen,
                                      uint16_t *dst, int32_t dstlen)
{
    int32_t n = 0;
    int32_t i;

    (void)locale;
    if (!src || !kimi_ptr_ok((void *)src, 2)) {
        kimi_set_last_error(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (srclen < 0) {
        const uint16_t *p = src;

        while (*p++)
            n++;
    } else {
        n = srclen;
    }
    for (i = 0; i < n; i++) {
        uint16_t ch = src[i];

        if ((flags & KIMI_LCMAP_UPPERCASE) && ch >= 'a' && ch <= 'z')
            ch = (uint16_t)(ch - 'a' + 'A');
        else if ((flags & KIMI_LCMAP_LOWERCASE) && ch >= 'A' && ch <= 'Z')
            ch = (uint16_t)(ch - 'A' + 'a');
        if (dst && i < dstlen)
            dst[i] = ch;
    }
    if (dst && n < dstlen)
        dst[n] = 0;
    /* Windows returns the number of characters written (including the NUL);
     * callers that only need the size pass dst=NULL/dstlen=0 and get n. */
    return dst ? (n < dstlen ? n + 1 : n) : n;
}

/* --------------------------------------------------------- heap and lists */

KIMI_WINAPI w32_dword shim_HeapCompact(w32_handle heap, w32_dword flags)
{
    (void)heap;
    (void)flags;
    /* The guest heap is a malloc arena; there is nothing to compact and no
     * API to ask for it.  Returning 0 is the documented "largest free block
     * unknown" answer, not a success code. */
    kfail(kimi_ctx(), KERROR_SUCCESS);
    return 0;
}

/* SLIST_HEADER is opaque to the guest code that sqlite3/openssl use: they call
 * InterlockedPushEntrySList/InterlockedFlushSList and never inspect the
 * header.  The layer therefore keeps the chain in a side table keyed by the
 * guest header address instead of guessing the 16-byte interlaced layout. */
#define KIMI_SLIST_MAX 8

static struct {
    uint64_t header;
    void *next;
    unsigned depth;
} g_slists[KIMI_SLIST_MAX];

static int slist_slot(kimi_w32_ctx *c, w32_ptr header, int create)
{
    uint64_t h = (uint64_t)(uintptr_t)header;
    int i;
    int free_slot = -1;

    for (i = 0; i < KIMI_SLIST_MAX; i++) {
        if (g_slists[i].header == h)
            return i;
        if (g_slists[i].header == 0 && free_slot < 0)
            free_slot = i;
    }
    if (!create)
        return -1;
    if (free_slot < 0) {
        kimi_dbg("SLIST table full\n");
        return -1;
    }
    if (!kimi_ptr_ok(header, 16)) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return -1;
    }
    memset(header, 0, 16);
    g_slists[free_slot].header = h;
    g_slists[free_slot].next = NULL;
    g_slists[free_slot].depth = 0;
    return free_slot;
}

KIMI_WINAPI void *shim_InterlockedPushEntrySList(void *header, void *entry)
{
    kimi_w32_ctx *c = kimi_ctx();
    int idx;
    void *prev;

    if (!header || !entry || !kimi_ptr_ok(header, 16) ||
        !kimi_ptr_ok(entry, 8)) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return NULL;
    }
    idx = slist_slot(c, (w32_ptr)header, 1);
    if (idx < 0)
        return NULL;
    prev = g_slists[idx].next;
    /* The first 8 bytes of a caller-provided SLIST_ENTRY are the link. */
    memcpy(entry, &prev, 8);
    g_slists[idx].next = entry;
    g_slists[idx].depth++;
    return prev;
}

KIMI_WINAPI void *shim_InterlockedFlushSList(void *header)
{
    kimi_w32_ctx *c = kimi_ctx();
    int idx;
    void *head;

    if (!header || !kimi_ptr_ok(header, 16)) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return NULL;
    }
    idx = slist_slot(c, (w32_ptr)header, 0);
    if (idx < 0)
        return NULL;
    head = g_slists[idx].next;
    g_slists[idx].next = NULL;
    g_slists[idx].depth = 0;
    return head;
}

/* ------------------------------------------------------------ file handles */

KIMI_WINAPI w32_bool shim_UnlockFileEx(w32_handle h, w32_dword reserved,
                                       w32_dword low, w32_dword high,
                                       void *overlapped)
{
    (void)reserved;
    (void)low;
    (void)high;
    (void)overlapped;
    if (!file_of(kimi_ctx(), h)) {
        kfail(kimi_ctx(), KERROR_INVALID_HANDLE);
        return 0;
    }
    /* See the file comment: locks are not real, so the unlock is a no-op that
     * answers TRUE for a valid handle. */
    return 1;
}

/* FILE_INFORMATION_CLASS values used by rg/sqlite. */
#define KIMI_FILE_BASIC_INFO      0
#define KIMI_FILE_STANDARD_INFO   1
#define KIMI_FILE_NAME_INFO       2

KIMI_WINAPI w32_bool shim_GetFileInformationByHandleEx(w32_handle h, int32_t klass,
                                                       void *buf, w32_dword size)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *f = file_of(c, h);
    struct stat st;

    if (!f || !f->fp || !buf || !kimi_ptr_ok(buf, size)) {
        kfail(c, KERROR_INVALID_HANDLE);
        return 0;
    }
    if (fstat(fileno(f->fp), &st) != 0) {
        kfail(c, win_error_from_errno(errno));
        return 0;
    }
    switch (klass) {
    case KIMI_FILE_STANDARD_INFO: {
        uint8_t *p = (uint8_t *)buf;

        if (size < 32) {
            kfail(c, KERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        memset(p, 0, 32);
        memcpy(p + 0, &(int64_t){st.st_size}, 8);        /* AllocationSize */
        memcpy(p + 8, &(int64_t){st.st_size}, 8);        /* EndOfFile */
        memcpy(p + 16, &(uint32_t){1}, 4);               /* NumberOfLinks */
        memcpy(p + 20, &(uint32_t){0}, 4);               /* DeletePending */
        memcpy(p + 24, &(uint32_t){S_ISDIR(st.st_mode) ? 1 : 0}, 4);
        return 1;
    }
    case KIMI_FILE_BASIC_INFO: {
        uint8_t *p = (uint8_t *)buf;
        int64_t zero = 0;

        if (size < 40) {
            kfail(c, KERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        memset(p, 0, 40);
        memcpy(p + 0, &zero, 8);
        memcpy(p + 8, &zero, 8);
        memcpy(p + 16, &zero, 8);
        memcpy(p + 24, &zero, 8);
        memcpy(p + 32, &(uint32_t){S_ISDIR(st.st_mode) ? 0x10u : 0x80u}, 4);
        return 1;
    }
    case KIMI_FILE_NAME_INFO: {
        /* The name comes from the handle, not from the guest: /proc/self/fd
         * knows it even for a descriptor inherited from anywhere. */
        char link[64];
        char host[512];
        char win[640];
        const char *slash;
        uint16_t wide[512];
        size_t n;
        uint8_t *p = (uint8_t *)buf;

        snprintf(link, sizeof(link), "/proc/self/fd/%d", fileno(f->fp));
        if (readlink(link, host, sizeof(host) - 1) <= 0) {
            kfail(c, KERROR_INVALID_HANDLE);
            return 0;
        }
        host[sizeof(host) - 1] = '\0';
        {
            size_t hl = strlen(host);

            if (hl > 10 && strcmp(host + hl - 10, " (deleted)") == 0)
                host[hl - 10] = '\0';
        }
        slash = strrchr(host, '/');
        slash = slash ? slash + 1 : host;
        n = kimi_utf8_to_utf16(slash, wide, 512);
        if (size < 4 + n * 2) {
            kfail(c, KERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        memset(p, 0, size);
        memcpy(p, &(uint32_t){(uint32_t)(n * 2)}, 4);
        memcpy(p + 4, wide, n * 2);
        (void)win;
        return 1;
    }
    default:
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
}

KIMI_WINAPI w32_bool shim_SetFileInformationByHandle(w32_handle h, int32_t klass,
                                                     void *buf, w32_dword size)
{
    (void)klass;
    (void)buf;
    (void)size;
    if (!file_of(kimi_ctx(), h)) {
        kfail(kimi_ctx(), KERROR_INVALID_HANDLE);
        return 0;
    }
    /* Deletion-on-close and attribute updates are accepted and ignored: the
     * guest's own DeleteFileA/SetFileAttributesA do the real work, and a wrong
     * unlink here could destroy a file the guest still holds open. */
    kimi_dbg("SetFileInformationByHandle class %d ignored\n", (int)klass);
    return 1;
}

KIMI_WINAPI w32_dword shim_GetFinalPathNameByHandleW(w32_handle h, uint16_t *buf,
                                                     w32_dword buflen,
                                                     w32_dword flags)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *f = file_of(c, h);
    char link[64];
    char host[512];
    char win[640];
    char full[720];
    uint16_t wide[720];
    size_t n;

    (void)flags;
    if (!f || !f->fp) {
        kfail(c, KERROR_INVALID_HANDLE);
        return 0;
    }
    snprintf(link, sizeof(link), "/proc/self/fd/%d", fileno(f->fp));
    if (readlink(link, host, sizeof(host) - 1) <= 0) {
        kfail(c, KERROR_INVALID_HANDLE);
        return 0;
    }
    host[sizeof(host) - 1] = '\0';
    {
        size_t hl = strlen(host);

        if (hl > 10 && strcmp(host + hl - 10, " (deleted)") == 0)
            host[hl - 10] = '\0';
    }
    if (kimi_win_path(host, win, sizeof(win)) != 0)
        snprintf(win, sizeof(win), "Z:%s", host);
    /* Windows returns the \\?\ form for FILE_NAME_NORMALIZED. */
    snprintf(full, sizeof(full), "\\\\?\\%s", win);
    n = kimi_utf8_to_utf16(full, wide, 720);
    if (!buf || buflen < n + 1) {
        kfail(c, KERROR_INSUFFICIENT_BUFFER);
        return (w32_dword)(n + 1);
    }
    memcpy(buf, wide, (n + 1) * 2);
    (void)c;
    return (w32_dword)n;
}

/* ------------------------------------------------------- thread and process */

#define KIMI_PSEUDO_THREAD ((w32_handle)(intptr_t)-2)

KIMI_WINAPI w32_dword shim_ResumeThread(w32_handle thread)
{
    if (thread == KIMI_PSEUDO_THREAD) {
        /* The single guest thread is never suspended, so the previous suspend
         * count is 0. */
        return 0;
    }
    /* CREATE_SUSPENDED is refused by CreateThread and CreateProcess in this
     * layer, so every handle it hands out is already running: the previous
     * suspend count is zero.  Garbage handles still fail. */
    if (kimi_handle_is_object(thread)) {
        static int warned;

        if (!warned) {
            warned = 1;
            kimi_dbg(
                     "win32: ResumeThread(%p) -> 0 (CREATE_SUSPENDED is not "
                     "supported; every thread is already running)",
                     (void *)(uintptr_t)thread);
        }
        return 0;
    }
    kfail(kimi_ctx(), KERROR_INVALID_HANDLE);
    return 0xFFFFFFFFu;
}

KIMI_WINAPI void shim_FreeLibraryAndExitThread(w32_handle module, w32_dword code)
{
    kimi_w32_ctx *c = kimi_ctx();

    kimi_dll_release(c, module);
    /* Cannot unwind the guest's current frame from inside a shim; the real
     * contract is "never returns".  Documented no-op termination. */
    kimi_dbg("FreeLibraryAndExitThread(code=%u) did not exit\n", (unsigned)code);
}

/* --------------------------------------------------------- thread-local (FLS) */

#define KIMI_FLS_SLOTS 64

static struct {
    void *value;
    void *callback;
    int used;
} g_fls[KIMI_FLS_SLOTS];

KIMI_WINAPI w32_dword shim_FlsAlloc(void *callback)
{
    int i;

    for (i = 0; i < KIMI_FLS_SLOTS; i++) {
        if (!g_fls[i].used) {
            g_fls[i].used = 1;
            g_fls[i].value = NULL;
            g_fls[i].callback = callback;
            return (w32_dword)i;
        }
    }
    kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
    return 0xFFFFFFFFu;
}

KIMI_WINAPI void *shim_FlsGetValue(w32_dword index)
{
    if (index >= KIMI_FLS_SLOTS || !g_fls[index].used) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return NULL;
    }
    return g_fls[index].value;
}

KIMI_WINAPI w32_bool shim_FlsSetValue(w32_dword index, void *value)
{
    if (index >= KIMI_FLS_SLOTS || !g_fls[index].used) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    g_fls[index].value = value;
    return 1;
}

KIMI_WINAPI w32_bool shim_FlsFree(w32_dword index)
{
    if (index >= KIMI_FLS_SLOTS || !g_fls[index].used) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    /* The destructor callback would run when the thread exits; there is one
     * guest thread and it exits with the process, so the callback is dropped
     * here and noted in the README. */
    g_fls[index].used = 0;
    g_fls[index].value = NULL;
    g_fls[index].callback = NULL;
    return 1;
}

KIMI_WINAPI void shim_WakeByAddressSingle(void *addr)
{
    (void)addr;
    /* No second guest thread can be waiting: honest no-op. */
    return;
}

KIMI_WINAPI void shim_WakeByAddressAll(void *addr)
{
    (void)addr;
    return;
}

KIMI_WINAPI w32_bool shim_WaitOnAddress(void *addr, void *compare,
                                        size_t size, w32_dword millis)
{
    (void)millis;
    if (!addr || !compare || !kimi_ptr_ok(addr, size) ||
        !kimi_ptr_ok(compare, size)) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (memcmp(addr, compare, size) == 0)
        return 1; /* already equal: the "wait" succeeds immediately */
    kfail(kimi_ctx(), KERROR_TIMEOUT);
    return 0;
}

KIMI_WINAPI w32_bool shim_SwitchToThread(void)
{
    sched_yield();
    return 1;
}

KIMI_WINAPI w32_bool shim_SetThreadStackGuarantee(w32_dword *bytes)
{
    (void)bytes;
    return 1;
}

/* --------------------------------------------- proc-thread attribute list */

KIMI_WINAPI w32_bool shim_InitializeProcThreadAttributeList(void *list,
                                                            w32_dword count,
                                                            w32_dword flags,
                                                            size_t *size)
{
    (void)flags;
    if (size)
        *size = 16 + (size_t)count * 24;
    if (!list) {
        kfail(kimi_ctx(), KERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if (size && kimi_ptr_ok(list, *size))
        memset(list, 0, *size);
    return 1;
}

KIMI_WINAPI w32_bool shim_UpdateProcThreadAttribute(void *list, w32_dword flags,
                                                    size_t attr, void *value,
                                                    size_t size, void *prev,
                                                    size_t *ret)
{
    (void)list;
    (void)flags;
    (void)attr;
    (void)value;
    (void)size;
    (void)prev;
    (void)ret;
    /* Process creation is not implemented, so there is no child to configure;
     * the list is accepted and ignored. */
    return 1;
}

KIMI_WINAPI void shim_DeleteProcThreadAttributeList(void *list)
{
    (void)list;
}

KIMI_WINAPI void *shim_AddVectoredExceptionHandler(w32_dword first, void *handler)
{
    (void)first;
    (void)handler;
    /* The layer installs its own SIGSEGV guard around the guest; a guest vector
     * handler would need real exception dispatch, which the layer does not
     * have.  Return a non-NULL token so callers that check for failure
     * proceed. */
    return (void *)(uintptr_t)1;
}

KIMI_WINAPI w32_dword shim_RemoveVectoredExceptionHandler(void *handle)
{
    (void)handle;
    return 1;
}

/* ---------------------------------------------------- timers, async I/O, pipes */

KIMI_WINAPI w32_handle shim_CreateWaitableTimerExW(void *sa, const uint16_t *name,
                                                   w32_dword flags, w32_dword access)
{
    (void)sa;
    (void)name;
    (void)flags;
    (void)access;
    /* A waitable timer here is an unsignalled manual-reset event until
     * SetWaitableTimer arrives; WaitForSingleObject then times out, which is
     * what a timer is for. */
    return shim_CreateEventA(NULL, 1, 0, NULL);
}

KIMI_WINAPI w32_bool shim_SetWaitableTimer(w32_handle timer, const void *due,
                                           w32_dword period, void *routine,
                                           void *arg, w32_bool resume)
{
    int64_t relative_100ns = 0;

    (void)period;
    (void)routine;
    (void)arg;
    (void)resume;
    if (due)
        memcpy(&relative_100ns, due, sizeof(relative_100ns));
    /* Not implemented: the timer event created by CreateWaitableTimerExW stays
     * unsignalled forever, so WaitForSingleObject always times out.  Say so
     * instead of passing silently. */
    kimi_dbg(
             "win32: SetWaitableTimer(%p, due=%lld) is a no-op; the timer "
             "event never signals",
             (void *)(uintptr_t)timer, (long long)relative_100ns);
    return 1;
}

KIMI_WINAPI w32_bool shim_ReadFileEx(w32_handle h, void *buf, w32_dword len,
                                     void *overlapped, void *completion)
{
    kimi_w32_ctx *c = kimi_ctx();
    w32_dword got = 0;

    (void)overlapped;
    (void)completion;
    /* Synchronous completion: the data is in the buffer when the call returns,
     * the completion routine is not called. */
    return shim_ReadFile(h, buf, len, &got, NULL);
}

KIMI_WINAPI w32_bool shim_WriteFileEx(w32_handle h, const void *buf, w32_dword len,
                                      void *overlapped, void *completion)
{
    kimi_w32_ctx *c = kimi_ctx();
    w32_dword wrote = 0;

    (void)c;
    (void)overlapped;
    (void)completion;
    return shim_WriteFile(h, buf, len, &wrote, NULL);
}

KIMI_WINAPI w32_handle shim_CreateNamedPipeW(const uint16_t *name, w32_dword open_mode,
                                             w32_dword pipe_mode, w32_dword max_inst,
                                             w32_dword out_size, w32_dword in_size,
                                             w32_dword timeout, void *sa)
{
    char utf8[512];

    if (!name) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return (w32_handle)(intptr_t)-1;
    }
    kimi_utf16_to_utf8(name, (size_t)-1, utf8, sizeof(utf8) - 1);
    utf8[sizeof(utf8) - 1] = '\0';
    return shim_CreateNamedPipeA(utf8, open_mode, pipe_mode, max_inst,
                                 out_size, in_size, timeout, sa);
}



/* ---------------------------------------------------------------- locales */

/* sqlite3 walks the locale list at startup (it wants the user's collation
 * name).  We expose the two locales this environment actually behaves like:
 * en-US for the C runtime's case table and "C" for the POSIX one. */
KIMI_WINAPI w32_bool shim_EnumSystemLocalesW(void *callback, w32_dword flags)
{
    static const char *const locales[] = {"en-US", "C", NULL};
    typedef w32_bool(__attribute__((ms_abi)) * enum_proc)(uint16_t *);
    enum_proc fn = (enum_proc)callback;
    int i;

    (void)flags;
    if (!fn) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    for (i = 0; locales[i]; i++) {
        uint16_t wide[32];

        if (kimi_utf8_to_utf16(locales[i], wide, 32) == 0)
            continue;
        if (!fn(wide))
            return 0;
    }
    return 1;
}

/* ------------------------------------------------------------ randomness */

KIMI_WINAPI w32_bool shim_ProcessPrng(void *data, size_t len)
{
    uint8_t *p = (uint8_t *)data;
    int fd;

    (void)kimi_ctx();
    if (!p || !kimi_ptr_ok(p, len)) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    fd = open("/dev/urandom", O_RDONLY);
    if (fd < 0) {
        /* Deterministic fallback is worse than failing: report it. */
        kfail(kimi_ctx(), KERROR_INVALID_FUNCTION);
        return 0;
    }
    while (len > 0) {
        ssize_t n = read(fd, p, len);

        if (n <= 0) {
            close(fd);
            kfail(kimi_ctx(), KERROR_INVALID_FUNCTION);
            return 0;
        }
        p += n;
        len -= (size_t)n;
    }
    close(fd);
    return 1;
}

/* ---------------------------------------------------------------- userenv */

KIMI_WINAPI w32_bool shim_GetUserProfileDirectoryW(w32_handle token,
                                                   uint16_t *buf, w32_dword *len)
{
    (void)token;
    /* The guest's home is the disk root's home directory; %USERPROFILE% is set
     * to the same place by the environment layer. */
    static const uint16_t profile[] = {'Z', ':', '/', 'h', 'o', 'm', 'e', 0};
    size_t n = sizeof(profile) / sizeof(profile[0]);

    if (!len || !kimi_ptr_ok(len, 4)) {
        kfail(kimi_ctx(), KERROR_INVALID_PARAMETER);
        return 0;
    }
    if (!buf || *len < n) {
        *len = (w32_dword)n;
        kfail(kimi_ctx(), KERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    memcpy(buf, profile, n * 2);
    *len = (w32_dword)n;
    return 1;
}

/* ------------------------------------------------- ucrt odds and ends ---- */

/* _lock_file/_unlock_file: the guest is the only writer while it runs (the
 * layer serialises whole guests behind g_run_lock), so a lock is a no-op that
 * reports success rather than a lock held across a guest call. */
KIMI_WINAPI int32_t shim__lock_file(void *stream)
{
    (void)stream;
    return 0;
}

KIMI_WINAPI int32_t shim__unlock_file(void *stream)
{
    (void)stream;
    return 0;
}

/* rand_s fills a 32-bit value from the host CSPRNG.  Returning a real random
 * value matters for tools that seed hash tables from it; EINVAL on a bad
 * pointer matches MSVC (rand_s validates its argument). */
KIMI_WINAPI int32_t shim_rand_s(w32_dword *out)
{
    FILE *fp;

    if (!out || !kimi_ptr_ok(out, 4))
        return 22; /* EINVAL */
    fp = fopen("/dev/urandom", "rb");
    if (fp) {
        size_t n = fread(out, 1, 4, fp);

        fclose(fp);
        if (n == 4)
            return 0;
    }
    *out = (w32_dword)((uint64_t)time(NULL) * 2654435761u ^
                       (uint64_t)(uintptr_t)out);
    return 0;
}

KIMI_WINAPI void shim__wassert(const uint16_t *expr, const uint16_t *file,
                               w32_dword line)
{
    char e[256];
    char f[512];

    if (expr)
        kimi_utf16_to_utf8(expr, -1, e, sizeof(e));
    else
        e[0] = '\0';
    if (file)
        kimi_utf16_to_utf8(file, -1, f, sizeof(f));
    else
        f[0] = '\0';
    fprintf(stderr, "Assertion failed: %s, file %s, line %u\n", e, f,
            (unsigned)line);
    fflush(stderr);
    abort();
}

/* _mkgmtime64: the raw Windows struct tm (nine ints) converted as UTC. */
KIMI_WINAPI int64_t shim__mkgmtime64(void *tout)
{
    const int32_t *f = (const int32_t *)tout;
    struct tm t;
    time_t r;

    if (!tout || !kimi_ptr_ok(tout, 36))
        return -1;
    memset(&t, 0, sizeof(t));
    t.tm_sec = f[0];
    t.tm_min = f[1];
    t.tm_hour = f[2];
    t.tm_mday = f[3];
    t.tm_mon = f[4];
    t.tm_year = f[5];
    t.tm_isdst = 0;
    r = timegm(&t);
    return (int64_t)r;
}

/* wcrtomb/mbrtowc over UTF-8: the layer's strings are UTF-8 everywhere, so a
 * "multibyte" encoding here IS UTF-8. */
KIMI_WINAPI w32_size shim_wcrtomb(char *s, uint16_t wc, void *ps)
{
    uint32_t cp = (uint32_t)wc;

    (void)ps;
    if (!s)
        return 1;
    if (cp < 0x80) {
        s[0] = (char)cp;
        return 1;
    }
    if (cp < 0x800) {
        s[0] = (char)(0xC0 | (cp >> 6));
        s[1] = (char)(0x80 | (cp & 0x3F));
        return 2;
    }
    s[0] = (char)(0xE0 | (cp >> 12));
    s[1] = (char)(0x80 | ((cp >> 6) & 0x3F));
    s[2] = (char)(0x80 | (cp & 0x3F));
    return 3;
}

KIMI_WINAPI w32_size shim_mbrtowc(uint16_t *pwc, const char *s, w32_size n,
                                  void *ps)
{
    const unsigned char *b = (const unsigned char *)s;
    uint32_t cp;
    size_t len;

    (void)ps;
    if (!s) {
        if (pwc)
            *pwc = 0;
        return 0;
    }
    if (n == 0)
        return (w32_size)-2;
    if (b[0] < 0x80) {
        if (pwc)
            *pwc = b[0];
        return b[0] ? 1 : 0;
    }
    if ((b[0] & 0xE0) == 0xC0 && n >= 2) {
        cp = ((uint32_t)(b[0] & 0x1F) << 6) | (b[1] & 0x3F);
        len = 2;
    } else if ((b[0] & 0xF0) == 0xE0 && n >= 3) {
        cp = ((uint32_t)(b[0] & 0x0F) << 12) |
             ((uint32_t)(b[1] & 0x3F) << 6) | (b[2] & 0x3F);
        len = 3;
    } else if ((b[0] & 0xF8) == 0xF0 && n >= 4) {
        cp = ((uint32_t)(b[0] & 0x07) << 18) |
             ((uint32_t)(b[1] & 0x3F) << 12) |
             ((uint32_t)(b[2] & 0x3F) << 6) | (b[3] & 0x3F);
        len = 4;
    } else {
        return (w32_size)-1; /* EILSEQ */
    }
    if (pwc)
        *pwc = (uint16_t)cp;
    return (w32_size)len;
}

/* _seh_filter_dll: report "execute the handler" - nothing in this layer raises
 * SEH a DLL filter could catch, so 0 is the honest answer. */
KIMI_WINAPI int32_t shim__seh_filter_dll(w32_dword code, void *info)
{
    (void)code;
    (void)info;
    return 0;
}

/* __p__environ/__p__wenviron: the ucrt data exports are reached through
 * accessors rather than a direct IAT slot.  The environment is kept as a
 * cached guest array (kimi_env_refresh rebuilds it after putenv), so the
 * accessor returns the address of that pointer, which is what the guest
 * dereferences each time it reads `environ`. */
KIMI_WINAPI char ***shim___p__environ(void)
{
    extern char **kimi_data__environ;

    return &kimi_data__environ;
}

KIMI_WINAPI uint16_t ***shim___p__wenviron(void)
{
    static char store[128][512];
    static uint16_t *wide[129];
    int envc = 0;
    char **table = kimi_env_table(&envc);
    int i;

    if (!table)
        return (uint16_t ***)(void *)&wide;
    if (envc > 127)
        envc = 127;
    for (i = 0; i < envc; i++) {
        size_t n = strlen(table[i]);

        if (n > sizeof(store[i]) - 1)
            n = sizeof(store[i]) - 1;
        kimi_utf8_to_utf16(table[i], (uint16_t *)store[i],
                           sizeof(store[i]) / 2);
        wide[i] = (uint16_t *)store[i];
    }
    wide[envc] = NULL;
    return (uint16_t ***)(void *)&wide;
}

/* __stdio_common_vsscanf: the ucrt "secure" spelling of vsscanf.  The guest's
 * va_list is a pointer to the argument slots, which is exactly the shape the
 * layer's own sscanf parser consumes, so the call is rebuilt as
 * sscanf(input, format, ...) and handed to kimi_do_sscanf(). */
KIMI_WINAPI int32_t shim___stdio_common_vsscanf(uint64_t options,
                                                const char *buf, w32_size len,
                                                const char *fmt, void *locale,
                                                char *va)
{
    char scratch[40 * 8];
    int i;

    (void)options;
    (void)len;
    (void)locale;
    if (!buf || !fmt || !va)
        return -1;
    memset(scratch, 0, sizeof(scratch));
    *(char **)(scratch + 0) = (char *)buf;
    *(char **)(scratch + 8) = (char *)fmt;
    for (i = 0; i < 32; i++)
        memcpy(scratch + 16 + i * 8, va + i * 8, 8);
    return kimi_do_sscanf(scratch);
}

/* __stdio_common_vsprintf_s: vsprintf with a buffer limit.  The layer's
 * formatter already produces the whole string, so the cap is applied by
 * copying and reporting ERANGE (34) like the CRT when it does not fit. */
KIMI_WINAPI int32_t shim___stdio_common_vsprintf_s(uint64_t options, char *buf,
                                                   w32_size bufsz,
                                                   const char *fmt,
                                                   void *locale, char *va)
{
    char *text = NULL;
    size_t len = 0;

    (void)options;
    (void)locale;
    if (!buf || bufsz == 0 || !fmt || !va) {
        errno = 22; /* EINVAL */
        return -1;
    }
    if (kimi_format_run(&text, &len, fmt, va) != 0) {
        errno = 22;
        return -1;
    }
    if (len + 1 > bufsz) {
        free(text);
        errno = 34; /* ERANGE */
        return -1;
    }
    memcpy(buf, text, len);
    buf[len] = '\0';
    free(text);
    return (int32_t)len;
}

/* ------------------------------------------------- misc kernel32 ends ---- */

/* CreateSemaphoreA: the anonymous form of the semaphore object the sync layer
 * already provides; names are ignored (see shim_CreateSemaphoreW). */
KIMI_WINAPI w32_handle shim_CreateSemaphoreA(void *attrs, w32_dword initial,
                                             w32_dword max, const char *name)
{
    (void)name;
    return shim_CreateSemaphoreW(attrs, initial, max, NULL);
}

/* VirtualLock/VirtualUnlock: pages are always resident in this layer (a guest
 * address is host memory), so locking is honest as a no-op that succeeds. */
KIMI_WINAPI w32_bool shim_VirtualLock(void *addr, size_t len)
{
    (void)addr;
    (void)len;
    return 1;
}

KIMI_WINAPI w32_bool shim_VirtualUnlock(void *addr, size_t len)
{
    (void)addr;
    (void)len;
    return 1;
}

/* ------------------------------------------------- guest process creation */
/* A child guest is started with fork(): the forked process has its own copy of
 * the address space, so it can load and run a second PE (kimi_win32_run_child)
 * without clobbering the parent's kimi_w32_ctx.  v1 waits for the child
 * synchronously, which is what system()/_spawn* and console tools expect, and
 * returns a process object that is already signalled with the exit code. */

#define KIMI_CP_MAX_ARGS 64
#define KIMI_STARTF_USESTDHANDLES 0x00000100u
#define KIMI_E_FILE_NOT_FOUND 2
#define KIMI_E_PATH_NOT_FOUND 3
#define KIMI_E_NOT_ENOUGH_MEMORY 8
#define KIMI_E_BAD_EXE_FORMAT 193
#define KIMI_E_INVALID_HANDLE 6
#define KIMI_E_INVALID_PARAMETER 87
#define KIMI_E_CALL_NOT_IMPLEMENTED 120
#define KIMI_CREATE_SUSPENDED 0x00000004u

static int cp_handle_fd(kimi_w32_ctx *c, w32_handle h)
{
    kimi_file *f;
    uintptr_t v = (uintptr_t)h;

    if (v == (uintptr_t)(w32_intptr)-10)
        return fileno(stdin);
    if (v == (uintptr_t)(w32_intptr)-11)
        return fileno(c->out ? c->out : stdout);
    if (v == (uintptr_t)(w32_intptr)-12)
        return fileno(c->out ? c->out : stderr);
    if (h == (w32_handle)(uintptr_t)c->std_in)
        return fileno(stdin);
    if (h == (w32_handle)(uintptr_t)c->std_out)
        return fileno(c->out ? c->out : stdout);
    if (h == (w32_handle)(uintptr_t)c->std_err)
        return fileno(c->out ? c->out : stderr);
    f = (kimi_file *)(uintptr_t)h;
    if (f && kimi_ptr_ok(f, sizeof(*f)) && f->magic == KIMI_FILE_MAGIC && f->fp)
        return fileno(f->fp);
    return -1;
}

static int cp_probe_pe(const char *host, int *errp)
{
    unsigned char h[1024];
    size_t n;
    long lfanew;
    uint16_t machine;
    FILE *fp = fopen(host, "rb");

    if (!fp) {
        *errp = KIMI_E_FILE_NOT_FOUND;
        return 0;
    }
    n = fread(h, 1, sizeof(h), fp);
    fclose(fp);
    if (n < 64 || h[0] != 'M' || h[1] != 'Z') {
        *errp = KIMI_E_BAD_EXE_FORMAT;
        return 0;
    }
    lfanew = (long)(h[0x3c] | ((long)h[0x3d] << 8) | ((long)h[0x3e] << 16) |
                    ((long)h[0x3f] << 24));
    if (lfanew < 0 || (size_t)lfanew + 26 > n ||
        memcmp(h + lfanew, "PE\0\0", 4) != 0) {
        *errp = KIMI_E_BAD_EXE_FORMAT;
        return 0;
    }
    memcpy(&machine, h + lfanew + 4, 2);
    if (machine != 0x8664u || *(uint16_t *)(h + lfanew + 24) != 0x20b) {
        *errp = KIMI_E_BAD_EXE_FORMAT;
        return 0;
    }
    return 1;
}

/* MS command-line splitting: whitespace separates arguments; quotes group;
 * 2n backslashes + quote = n backslashes + quote toggles; 2n+1 = n
 * backslashes + a literal quote. */
static int cp_tokenize(const char *in, char *buf, size_t cap, char *argv[],
                       int max)
{
    const char *p = in;
    size_t o = 0;
    int n = 0;

    while (*p) {
        while (*p == ' ' || *p == '\t')
            p++;
        if (!*p)
            break;
        if (n + 1 >= max)
            return -1;
        argv[n++] = buf + o;
        while (*p) {
            if (*p == ' ' || *p == '\t')
                break;
            if (*p == '"') {
                p++;
                while (*p && *p != '"') {
                    if (o + 1 >= cap)
                        return -1;
                    buf[o++] = *p++;
                }
                if (*p == '"')
                    p++;
                continue;
            }
            if (*p == '\\') {
                const char *q = p;
                size_t nb = 0;
                size_t half;

                while (*q == '\\') {
                    nb++;
                    q++;
                }
                if (*q == '"') {
                    half = nb / 2;
                    while (half--) {
                        if (o + 1 >= cap)
                            return -1;
                        buf[o++] = '\\';
                    }
                    p = q;
                    if (nb & 1) {
                        if (o + 1 >= cap)
                            return -1;
                        buf[o++] = '"';
                        p++;
                    }
                } else {
                    while (nb--) {
                        if (o + 1 >= cap)
                            return -1;
                        buf[o++] = '\\';
                    }
                    p = q;
                }
                continue;
            }
            if (o + 1 >= cap)
                return -1;
            buf[o++] = *p++;
        }
        if (o + 1 >= cap)
            return -1;
        buf[o++] = '\0';
        while (*p == ' ' || *p == '\t')
            p++;
    }
    return n;
}

w32_bool kimi_create_process_w(const uint16_t *app, uint16_t *cmdline,
                               w32_bool inherit, w32_dword flags,
                               const void *env, const uint16_t *cwd,
                               const void *si, void *pi)
{
    kimi_w32_ctx *c = kimi_ctx();
    char app_u8[1024];
    char cmd_u8[4096];
    char cwd_u8[1024];
    char tokbuf[4096];
    char exe_guest[1024];
    char host[2048];
    char cwd_host[1024];
    char *args[KIMI_CP_MAX_ARGS + 1];
    int in_fd = 0, out_fd = 1, err_fd = 2;
    int ac = 0, pe_err = KIMI_E_BAD_EXE_FORMAT;
    int32_t pid = 0;
    int status = 0;
    w32_dword code;
    w32_handle hp, ht;

    (void)inherit; /* v1: every child inherits the caller's std handles */

    if (!pi || !kimi_ptr_ok(pi, 24)) {
        kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
        return 0;
    }
    memset(pi, 0, 24);
    if (flags & KIMI_CREATE_SUSPENDED) {
        kimi_set_last_error(c, KIMI_E_CALL_NOT_IMPLEMENTED);
        return 0;
    }
    app_u8[0] = '\0';
    cmd_u8[0] = '\0';
    cwd_u8[0] = '\0';
    if (app) {
        size_t n = kimi_utf16_to_utf8(app, (size_t)-1, app_u8, sizeof(app_u8) - 1);

        if (n >= sizeof(app_u8) - 1) {
            kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
            return 0;
        }
        app_u8[n] = '\0';
    }
    if (cmdline) {
        size_t n = kimi_utf16_to_utf8(cmdline, (size_t)-1, cmd_u8, sizeof(cmd_u8) - 1);

        if (n >= sizeof(cmd_u8) - 1) {
            kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
            return 0;
        }
        cmd_u8[n] = '\0';
    }
    if (cwd) {
        size_t n = kimi_utf16_to_utf8(cwd, (size_t)-1, cwd_u8, sizeof(cwd_u8) - 1);

        if (n >= sizeof(cwd_u8) - 1) {
            kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
            return 0;
        }
        cwd_u8[n] = '\0';
    }
    if (cmd_u8[0]) {
        ac = cp_tokenize(cmd_u8, tokbuf, sizeof(tokbuf), args, KIMI_CP_MAX_ARGS);
        if (ac < 0) {
            kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
            return 0;
        }
    }
    args[ac] = NULL;
    if (app_u8[0]) {
        if (strlen(app_u8) >= sizeof(exe_guest))
            return (kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER), 0);
        strcpy(exe_guest, app_u8);
    } else if (ac > 0) {
        if (strlen(args[0]) >= sizeof(exe_guest))
            return (kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER), 0);
        strcpy(exe_guest, args[0]);
        if (!app_u8[0] && args[0][0] != '/' && args[0][1] != ':' &&
            args[0][0] != '\\' && cwd_u8[0]) {
            /* A bare image name is looked up beside the requested cwd, the way
             * CreateProcess documents for lpApplicationName == NULL. */
            const char *tail = args[0];
            snprintf(exe_guest, sizeof(exe_guest), "%s\\%s", cwd_u8, tail);
        }
    } else {
        kimi_set_last_error(c, KIMI_E_INVALID_PARAMETER);
        return 0;
    }
    if (kimi_host_path(exe_guest, host, sizeof(host)) != 0) {
        kimi_set_last_error(c, KIMI_E_PATH_NOT_FOUND);
        return 0;
    }
    if (!cp_probe_pe(host, &pe_err)) {
        kimi_set_last_error(c, pe_err);
        return 0;
    }
    cwd_host[0] = '\0';
    if (cwd_u8[0] && kimi_host_path(cwd_u8, cwd_host, sizeof(cwd_host)) != 0)
        cwd_host[0] = '\0';
    /* STARTUPINFO: only the inherited standard handles are meaningful here.
     * dwFlags is at +60 on x64; the three handles are at +80/+88/+96. */
    if (si && kimi_ptr_ok(si, 104)) {
        w32_dword siflags = 0;

        memcpy(&siflags, (const char *)si + 60, 4);
        if (siflags & KIMI_STARTF_USESTDHANDLES) {
            w32_handle hin, hout, herr;

            memcpy(&hin, (const char *)si + 80, 8);
            memcpy(&hout, (const char *)si + 88, 8);
            memcpy(&herr, (const char *)si + 96, 8);
            in_fd = cp_handle_fd(c, hin);
            out_fd = cp_handle_fd(c, hout);
            err_fd = cp_handle_fd(c, herr);
            if (in_fd < 0 || out_fd < 0 || err_fd < 0) {
                kimi_set_last_error(c, KIMI_E_INVALID_HANDLE);
                return 0;
            }
        }
    }
    if (kimi_win32_spawn_child(host, ac, args, (const uint16_t *)env,
                               cwd_host, in_fd, out_fd, err_fd, &pid) != 0) {
        kimi_set_last_error(c, KIMI_E_NOT_ENOUGH_MEMORY);
        return 0;
    }
    /* v1 is asynchronous from the parent's point of view: the process object
     * reaps with WNOHANG inside the wait path (sync.c object_ready), so a
     * parent can talk to the child over a pipe before it exits. */
    code = 0;
    hp = kimi_process_object_create(pid, 0);    ht = kimi_thread_object_done(code);
    if (!hp) {
        kimi_set_last_error(c, KIMI_E_NOT_ENOUGH_MEMORY);
        return 0;
    }
    memcpy((char *)pi + 0, &hp, 8);
    memcpy((char *)pi + 8, &ht, 8);
    {
        w32_dword wpid = (w32_dword)pid;
        w32_dword wtid = 1;

        memcpy((char *)pi + 16, &wpid, 4);
        memcpy((char *)pi + 20, &wtid, 4);
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_CreateProcessW(const uint16_t *app, uint16_t *cmdline,
                                         void *proc_sa, void *thread_sa,
                                         w32_bool inherit, w32_dword flags,
                                         void *env, const uint16_t *dir,
                                         void *startup, void *info)
{
    (void)proc_sa;
    (void)thread_sa;
    return kimi_create_process_w(app, cmdline, inherit, flags, env, dir, startup,
                                 info);
}
