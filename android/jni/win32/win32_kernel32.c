/* KimiOS Windows compatibility layer - kernel32 shim.
 *
 * Every entry point here is KIMI_WINAPI (Microsoft x64 calling convention) and
 * fixed arity, because GCC does not implement variadic functions with ms_abi:
 * see docs/win32-compat.md.  The few variadic Windows APIs live in
 * win32_printf.c as assembly stubs.
 *
 * The guest is a single-threaded process.  Handles are tagged values:
 *   -10/-11/-12   standard input/output/error (console)
 *   -1/-2         pseudo process/thread handles
 *   0x7000000n    loaded shim modules (kernel32, msvcrt, ucrt)
 *   0x5000000n    heaps
 *   0x4000000n    open file objects
 *   0x1000000n    event / mutex / semaphore objects
 * Anything else is invalid and makes the shim fail with ERROR_INVALID_HANDLE.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <signal.h>
#include <time.h>
#include <unistd.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>

#include "win32_internal.h"

#ifndef MAP_FIXED_NOREPLACE
#define MAP_FIXED_NOREPLACE 0x100000
#endif

/* ------------------------------------------------------------- constants */

#define W32_STD_INPUT_HANDLE  ((w32_handle)(w32_intptr)-10)
#define W32_STD_OUTPUT_HANDLE ((w32_handle)(w32_intptr)-11)
#define W32_STD_ERROR_HANDLE  ((w32_handle)(w32_intptr)-12)

#define W32_INVALID_HANDLE ((w32_handle)(w32_intptr)-1)
#define W32_INVALID_FILE_ATTRIBUTES ((w32_dword)0xFFFFFFFFu)
#define W32_INVALID_SET_FILE_POINTER ((w32_dword)0xFFFFFFFFu)

#define H_MODULE_KERNEL32 ((w32_handle)0x70000001)
#define H_MODULE_MSVCRT   ((w32_handle)0x70000002)
#define H_MODULE_UCRT     ((w32_handle)0x70000003)
#define H_MODULE_WS2      ((w32_handle)0x70000004)
#define H_MODULE_BCRYPT   ((w32_handle)0x70000005)
#define H_HEAP_BASE       ((w32_handle)0x50000000)
#define H_FILE_BASE       ((w32_handle)0x40000000)
#define H_EVENT_BASE      ((w32_handle)0x10000000)
#define H_FIND_BASE       ((w32_handle)0x30000000)
#define H_FIND_SLOTS      16

#define ERROR_SUCCESS            0
#define ERROR_INVALID_FUNCTION   1
#define ERROR_FILE_NOT_FOUND     2
#define ERROR_PATH_NOT_FOUND     3
#define ERROR_ACCESS_DENIED      5
#define ERROR_INVALID_HANDLE     6
#define ERROR_NOT_ENOUGH_MEMORY  8
#define ERROR_BAD_LENGTH         24
#define ERROR_NO_MORE_FILES      18
#define ERROR_WRITE_FAULT        29
#define ERROR_READ_FAULT         30
#define ERROR_FILE_EXISTS        80
#define ERROR_INVALID_PARAMETER  87
#define ERROR_INVALID_ADDRESS    487
#define ERROR_BROKEN_PIPE        109
#define ERROR_DISK_FULL          112
#define ERROR_CALL_NOT_IMPLEMENTED 120
#define ERROR_INSUFFICIENT_BUFFER 122
#define ERROR_MOD_NOT_FOUND      126
#define ERROR_PROC_NOT_FOUND     127
#define ERROR_ALREADY_EXISTS     183
#define ERROR_ENVVAR_NOT_FOUND   203
#define ERROR_FILENAME_EXCED_RANGE 206

#define PAGE_NOACCESS           0x01
#define PAGE_READONLY           0x02
#define PAGE_READWRITE          0x04
#define PAGE_WRITECOPY          0x08
#define PAGE_EXECUTE            0x10
#define PAGE_EXECUTE_READ       0x20
#define PAGE_EXECUTE_READWRITE  0x40
#define MEM_COMMIT              0x1000
#define MEM_RESERVE             0x2000
#define MEM_RELEASE             0x8000
#define MEM_DECOMMIT            0x4000

#define ERROR_ALREADY_EXISTS_183 183

#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define FILE_ATTRIBUTE_NORMAL    0x80
#define FILE_ATTRIBUTE_READONLY  0x01
#define FILE_TYPE_CHAR           0x0002
#define FILE_TYPE_DISK           0x0001
#define FILE_TYPE_PIPE           0x0003

#define INVALID_SET_FILE_POINTER ((w32_dword)0xFFFFFFFFu)

/* ---------------------------------------------------------------- helper */

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static w32_bool fail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

/* Write a NUL terminated string into a fixed guest buffer, truncating. */
static w32_dword copy_out(char *dst, w32_dword cap, const char *src)
{
    size_t n;

    if (!dst || cap == 0)
        return 0;
    n = strlen(src);
    if (n >= cap)
        n = cap - 1;
    memcpy(dst, src, n);
    dst[n] = '\0';
    return (w32_dword)n;
}

static int is_std_handle(w32_handle h)
{
    return h == W32_STD_INPUT_HANDLE || h == W32_STD_OUTPUT_HANDLE ||
           h == W32_STD_ERROR_HANDLE;
}

/* Map a console handle to the host FILE* that receives the guest output. */
static FILE *std_stream(kimi_w32_ctx *c, w32_handle h)
{
    if (h == W32_STD_INPUT_HANDLE)
        return stdin;
    if (h == W32_STD_ERROR_HANDLE)
        return c->out; /* stderr is folded into the captured output */
    if (h == W32_STD_OUTPUT_HANDLE)
        return c->out;
    return NULL;
}

static w32_dword errno_to_win(int e)
{
    switch (e) {
    case 0: return ERROR_SUCCESS;
    case ENOENT: return ERROR_FILE_NOT_FOUND;
    case ENOTDIR: return ERROR_PATH_NOT_FOUND;
    case EACCES:
    case EPERM:
    case EISDIR: return ERROR_ACCESS_DENIED;
    case EEXIST: return ERROR_ALREADY_EXISTS;
    case ENOSPC:
    case EDQUOT: return ERROR_DISK_FULL;
    case EMFILE:
    case ENFILE: return ERROR_INVALID_HANDLE;
    case ENAMETOOLONG: return ERROR_FILENAME_EXCED_RANGE;
    case EINVAL: return ERROR_INVALID_PARAMETER;
    case ENOMEM: return ERROR_NOT_ENOUGH_MEMORY;
    default: return ERROR_INVALID_PARAMETER;
    }
}

/* Exactly one guest runs at a time in this host process, so the small
 * bookkeeping tables below live at file scope. */
#define MAX_VA 128
static struct {
    void *base;
    size_t len;
} g_va[MAX_VA];
static int g_nva;

static w32_handle g_next_heap = H_HEAP_BASE + 1;
static void *g_unhandled_filter;

#define HEAP_MAGIC 0x4B4D48454150ull

typedef struct {
    uint64_t magic;
    uint64_t size;
    uint64_t raw;  /* malloc() base, needed by HeapFree */
    uint64_t heap; /* owning heap handle, informational */
} heap_hdr;

/* Block registry (defined below; these are used by the allocator above). */
int kimi_heap_owns(const void *ptr, size_t len);
static int hblk_track(uintptr_t lo, uintptr_t hi);
static int hblk_untrack(uintptr_t lo);

/* -------------------------------------------------------- heap emulation */

void *kimi_heap_alloc(size_t size, size_t align)
{
    void *raw, *ret;
    uintptr_t r;
    heap_hdr *h;
    size_t total;

    if (size == 0)
        size = 1;
    total = (size_t)size + sizeof(heap_hdr) + (align > 1 ? (size_t)align : 16);
    raw = malloc(total);
    if (!raw)
        return NULL;
    if (align > 1) {
        r = ((uintptr_t)raw + sizeof(heap_hdr) + align - 1) & ~(uintptr_t)(align - 1);
    } else {
        r = ((uintptr_t)raw + sizeof(heap_hdr) + 15) & ~(uintptr_t)15;
    }
    h = (heap_hdr *)(r - sizeof(heap_hdr));
    h->magic = HEAP_MAGIC;
    h->size = size;
    h->raw = (uint64_t)(uintptr_t)raw;
    h->heap = 0;
    ret = (void *)r;
    hblk_track(r, r + size);
    return ret;
}

/* Guest heap blocks live in host malloc()ed memory, so they sit outside every
 * registered region.  Pointer validation still has to accept them, otherwise
 * a guest that reads a file straight into a HeapAlloc()ed buffer (curl does)
 * sees every write rejected.
 *
 * The set of blocks is tracked as a sorted array of [lo, hi) intervals: a
 * block header can only be trusted once the address is known to be ours, and
 * probing arbitrary guest pointers for a magic value is how you turn a bad
 * pointer into a host segfault. */
typedef struct {
    uintptr_t lo;
    uintptr_t hi;
    int used;
} heap_blk;

static heap_blk *g_hblk;
static size_t g_nhblk;
static size_t g_chblk;


static size_t hblk_lower_bound(uintptr_t a)
{
    size_t lo = 0, hi = g_nhblk;

    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;

        if (g_hblk[mid].lo < a)
            lo = mid + 1;
        else
            hi = mid;
    }
    return lo;
}

static int hblk_track(uintptr_t lo, uintptr_t hi)
{
    size_t at = hblk_lower_bound(lo);

    /* Reusing the address of a block that was freed earlier: refresh the
     * existing interval instead of inserting a duplicate.  Duplicates used to
     * shadow each other (the stale copy has used == 0 and sits after the live
     * one), which made kimi_heap_owns() reject a perfectly good block and in
     * turn made realloc() believe the old size was zero, silently dropping the
     * payload - that is what emptied every second line busbox's sort read. */
    if (at < g_nhblk && g_hblk[at].lo == lo && !g_hblk[at].used) {
        g_hblk[at].hi = hi;
        g_hblk[at].used = 1;
        return 1;
    }
    if (!g_hblk || g_nhblk == g_chblk) {
        size_t want = g_chblk ? g_chblk * 2 : 64;
        heap_blk *p = (heap_blk *)realloc(g_hblk, want * sizeof(*p));

        if (!p)
            return 0;
        g_hblk = p;
        g_chblk = want;
    }
    at = hblk_lower_bound(lo);
    memmove(&g_hblk[at + 1], &g_hblk[at], (g_nhblk - at) * sizeof(*g_hblk));
    g_hblk[at].lo = lo;
    g_hblk[at].hi = hi;
    g_hblk[at].used = 1;
    g_nhblk++;
    return 1;
}

static int hblk_untrack(uintptr_t lo)
{
    size_t at = hblk_lower_bound(lo);

    if (at < g_nhblk && g_hblk[at].lo == lo) {
        memmove(&g_hblk[at], &g_hblk[at + 1],
                (g_nhblk - at - 1) * sizeof(*g_hblk));
        g_nhblk--;
        return 1;
    }
    return 0;
}

int kimi_heap_owns(const void *ptr, size_t len)
{
    uintptr_t a = (uintptr_t)ptr;
    size_t at;

    if (!ptr || !g_nhblk)
        return 0;
    at = hblk_lower_bound(a + 1);
    if (at > 0) {
        const heap_blk *b = &g_hblk[at - 1];

        if (b->used && a >= b->lo && a + len <= b->hi)
            return 1;
    }
    return 0;
}

void kimi_heap_free(void *ptr)
{
    heap_hdr *h;

    if (!ptr)
        return;
    if (!kimi_heap_owns(ptr, 0))
        return; /* never dereference an address we did not hand out */
    h = (heap_hdr *)((uintptr_t)ptr - sizeof(heap_hdr));
    if (h->magic != HEAP_MAGIC)
        return; /* not ours: silently ignore (guest passed a bad pointer) */
    h->magic = 0;
    hblk_untrack((uintptr_t)ptr);
    if (h->raw)
        free((void *)(uintptr_t)h->raw);
}

size_t kimi_heap_size(const void *ptr)
{
    const heap_hdr *h;

    if (!ptr)
        return 0;
    if (!kimi_heap_owns(ptr, 0))
        return 0;
    h = (const heap_hdr *)((uintptr_t)ptr - sizeof(heap_hdr));
    if (h->magic != HEAP_MAGIC)
        return 0;
    return (size_t)h->size;
}

/* Grow or shrink an allocation, preserving the old contents. */
void *kimi_heap_realloc(void *ptr, size_t size)
{
    heap_hdr *h;
    void *n;
    size_t old;

    if (!ptr)
        return kimi_heap_alloc(size, 0);
    if (size == 0) {
        kimi_heap_free(ptr);
        return NULL;
    }
    old = kimi_heap_size(ptr);
    if (old == size)
        return ptr;
    h = (heap_hdr *)((uintptr_t)ptr - sizeof(heap_hdr));
    if (h->magic != HEAP_MAGIC)
        return NULL;
    n = kimi_heap_alloc(size, 16);
    if (!n)
        return NULL;
    memcpy(n, ptr, old < size ? old : size);
    kimi_heap_free(ptr);
    return n;
}

/* ------------------------------------------------------------------ time */

static int64_t realtime_ns(void)
{
    struct timespec ts;

    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000000000ll + ts.tv_nsec;
}

static int64_t monotonic_ms(kimi_w32_ctx *c)
{
    return (kimi_now_ns() - c->start_ms) / 1000000ll;
}

static void filetime_now(kimi_w32_ctx *c, w32_dword *low, w32_dword *high)
{
    int64_t ns = realtime_ns();
    uint64_t ft = (uint64_t)(ns / 100) + 116444736000000000ull;

    (void)c;
    if (low)
        *low = (w32_dword)(ft & 0xFFFFFFFFu);
    if (high)
        *high = (w32_dword)(ft >> 32);
}

static void fill_systemtime(void *st, int local)
{
    time_t t = time(NULL);
    struct tm tmv;
    uint8_t *p = (uint8_t *)st;
    uint16_t fields[8];

    if (!p)
        return;
    if (local)
        localtime_r(&t, &tmv);
    else
        gmtime_r(&t, &tmv);
    /* SYSTEMTIME: year, month, day-of-week, day, hour, minute, second, ms -
       every field is a 16-bit little-endian value. */
    fields[0] = (uint16_t)(tmv.tm_year + 1900);
    fields[1] = (uint16_t)(tmv.tm_mon + 1);
    fields[2] = (uint16_t)tmv.tm_wday;
    fields[3] = (uint16_t)tmv.tm_mday;
    fields[4] = (uint16_t)tmv.tm_hour;
    fields[5] = (uint16_t)tmv.tm_min;
    fields[6] = (uint16_t)tmv.tm_sec;
    fields[7] = 0;
    memcpy(p, fields, sizeof(fields));
}

/* ------------------------------------------------- find file enumeration */

static FILE *handle_stream(kimi_w32_ctx *c, w32_handle h, int *is_console);
KIMI_WINAPI w32_bool shim_FindNextFileW(w32_handle h, void *data);

typedef struct find_slot {
    DIR *dir;
    char pattern[512];
    char host_dir[2048];
} find_slot;

static find_slot g_finds[H_FIND_SLOTS];

static void put_u32(uint8_t *p, w32_dword v)
{
    p[0] = (uint8_t)(v & 0xFF);
    p[1] = (uint8_t)((v >> 8) & 0xFF);
    p[2] = (uint8_t)((v >> 16) & 0xFF);
    p[3] = (uint8_t)((v >> 24) & 0xFF);
}

static uint64_t unix_to_filetime(time_t t)
{
    /* 100 ns ticks since 1601-01-01; Unix epoch offset 11644473600 s. */
    return ((uint64_t)(int64_t)t + 11644473600ull) * 10000000ull;
}

static void put_filetime(uint8_t *p, time_t t)
{
    uint64_t ft = unix_to_filetime(t);

    put_u32(p, (w32_dword)(ft & 0xFFFFFFFFu));
    put_u32(p + 4, (w32_dword)(ft >> 32));
}

/* Case-insensitive Windows wildcard match, including the "*.*" == "*" quirk. */
static int wild_match(const char *pat, const char *name)
{
    if (strcmp(pat, "*.*") == 0)
        return 1;
    while (*pat) {
        if (*pat == '*') {
            while (*pat == '*')
                pat++;
            if (!*pat)
                return 1;
            for (;;) {
                if (wild_match(pat, name))
                    return 1;
                if (!*name)
                    break;
                name++;
            }
            return 0;
        }
        if (*pat == '?') {
            if (!*name)
                return 0;
            pat++;
            name++;
            continue;
        }
        if (tolower((unsigned char)*pat) != tolower((unsigned char)*name))
            return 0;
        pat++;
        name++;
    }
    return *name == '\0';
}

/* WIN32_FIND_DATAW is 592 bytes on x64 (all fields natural alignment). */
static void fill_find_data(uint8_t *d, const char *name, const struct stat *st)
{
    uint16_t *uni = (uint16_t *)(void *)(d + 44);
    size_t i;

    memset(d, 0, 592);
    put_u32(d + 0, S_ISDIR(st->st_mode) ? FILE_ATTRIBUTE_DIRECTORY
                                        : (FILE_ATTRIBUTE_NORMAL |
                                           ((st->st_mode & S_IWUSR) ? 0
                                                                    : FILE_ATTRIBUTE_READONLY)));
    put_filetime(d + 4, st->st_ctime);
    put_filetime(d + 12, st->st_atime);
    put_filetime(d + 20, st->st_mtime);
    put_u32(d + 28, (w32_dword)((uint64_t)st->st_size >> 32));
    put_u32(d + 32, (w32_dword)((uint64_t)st->st_size & 0xFFFFFFFFu));
    for (i = 0; i + 1 < 260 && name[i]; i++)
        uni[i] = (uint16_t)(unsigned char)name[i];
    uni[i] = 0;
}

static find_slot *find_slot_for(w32_handle h)
{
    uintptr_t idx;

    if (h < H_FIND_BASE || h >= H_FIND_BASE + H_FIND_SLOTS)
        return NULL;
    idx = (uintptr_t)(h - H_FIND_BASE);
    if (!g_finds[idx].dir)
        return NULL;
    return &g_finds[idx];
}

static w32_bool find_close(w32_handle h)
{
    find_slot *s = find_slot_for(h);

    if (!s)
        return fail(CX(), ERROR_INVALID_HANDLE);
    closedir(s->dir);
    memset(s, 0, sizeof(*s));
    return 1;
}

static void find_reset(void)
{
    size_t i;

    for (i = 0; i < H_FIND_SLOTS; i++) {
        if (g_finds[i].dir) {
            closedir(g_finds[i].dir);
            memset(&g_finds[i], 0, sizeof(g_finds[i]));
        }
    }
}

KIMI_WINAPI w32_handle shim_FindFirstFileW(const uint16_t *pattern, void *data)
{
    kimi_w32_ctx *c = CX();
    char utf8[2048], windir[2048];
    const char *base;
    char *slash;
    size_t i;
    DIR *dir;

    if (!pattern || !kimi_ptr_ok(pattern, 2) || !data || !kimi_ptr_ok(data, 592))
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);
    if (kimi_utf16_to_utf8(pattern, (size_t)-1, utf8, sizeof(utf8)) == (size_t)-1)
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);

    base = utf8;
    /* Windows accepts forward slashes in FindFirstFile patterns, and the
     * guest CLI (busybox ash) passes them through verbatim, so both
     * separators have to split the directory from the file name here. */
    slash = strrchr(utf8, '\\');
    {
        char *fwd = strrchr(utf8, '/');

        if (fwd && (!slash || fwd > slash))
            slash = fwd;
    }
    if (slash)
        base = slash + 1;
    if (!*base)
        return (fail(c, ERROR_FILE_NOT_FOUND), W32_INVALID_HANDLE);

    for (i = 0; i < H_FIND_SLOTS; i++)
        if (!g_finds[i].dir)
            break;
    if (i == H_FIND_SLOTS)
        return (fail(c, ERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);

    if (slash) {
        size_t dlen = (size_t)(slash - utf8);

        if (dlen >= sizeof(windir))
            dlen = sizeof(windir) - 1;
        memcpy(windir, utf8, dlen);
        windir[dlen] = '\0';
    } else {
        strcpy(windir, ".");
    }
    snprintf(g_finds[i].pattern, sizeof(g_finds[i].pattern), "%.511s", base);

    /* The enumeration works on the host form of the directory: stat() below
     * cannot resolve a "Z:\..." path. */
    if (kimi_host_path(windir, g_finds[i].host_dir, sizeof(g_finds[i].host_dir)) != 0)
        return (fail(c, ERROR_PATH_NOT_FOUND), W32_INVALID_HANDLE);
    dir = opendir(g_finds[i].host_dir);
    if (!dir)
        return (fail(c, errno_to_win(errno)), W32_INVALID_HANDLE);
    g_finds[i].dir = dir;
    if (!shim_FindNextFileW(H_FIND_BASE + (w32_handle)i, data)) {
        w32_dword err = c->last_error;

        closedir(dir);
        memset(&g_finds[i], 0, sizeof(g_finds[i]));
        /* Windows reports "no matching file" (not "no more files") here. */
        if (err == ERROR_NO_MORE_FILES)
            err = ERROR_FILE_NOT_FOUND;
        return (fail(c, err), W32_INVALID_HANDLE);
    }
    return H_FIND_BASE + (w32_handle)i;
}

KIMI_WINAPI w32_bool shim_FindNextFileW(w32_handle h, void *data)
{
    kimi_w32_ctx *c = CX();
    find_slot *s = find_slot_for(h);
    struct dirent *de;

    if (!s)
        return fail(c, ERROR_INVALID_HANDLE);
    if (!data || !kimi_ptr_ok(data, 592))
        return fail(c, ERROR_INVALID_PARAMETER);
    while ((de = readdir(s->dir)) != NULL) {
        char full[4096];
        struct stat st;

        if (strcmp(de->d_name, ".") == 0 || strcmp(de->d_name, "..") == 0)
            continue;
        if (!wild_match(s->pattern, de->d_name))
            continue;
        snprintf(full, sizeof(full), "%s/%s", s->host_dir, de->d_name);
        if (stat(full, &st) != 0) {
            continue;
        }
        fill_find_data((uint8_t *)data, de->d_name, &st);
        return 1;
    }
    return fail(c, ERROR_NO_MORE_FILES);
}

KIMI_WINAPI w32_bool shim_FindClose(w32_handle h)
{
    return find_close(h);
}

KIMI_WINAPI w32_bool shim_GetFileTime(w32_handle h, void *creation, void *access,
                                      void *write_time)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    struct stat st;
    int cons = 0;

    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (cons || fstat(fileno(fp), &st) != 0)
        return fail(c, ERROR_INVALID_HANDLE);
    if (creation) {
        if (!kimi_ptr_ok(creation, 8))
            return fail(c, ERROR_INVALID_PARAMETER);
        put_filetime((uint8_t *)creation, st.st_ctime);
    }
    if (access) {
        if (!kimi_ptr_ok(access, 8))
            return fail(c, ERROR_INVALID_PARAMETER);
        put_filetime((uint8_t *)access, st.st_atime);
    }
    if (write_time) {
        if (!kimi_ptr_ok(write_time, 8))
            return fail(c, ERROR_INVALID_PARAMETER);
        put_filetime((uint8_t *)write_time, st.st_mtime);
    }
    return 1;
}

/* ---------------------------------------------------------- files/streams */

KIMI_WINAPI w32_handle shim_GetStdHandle(w32_dword n)
{
    kimi_w32_ctx *c = CX();

    switch (n) {
    case (w32_dword)-10:
        return c->std_in ? c->std_in : W32_STD_INPUT_HANDLE;
    case (w32_dword)-11:
        return c->std_out ? c->std_out : W32_STD_OUTPUT_HANDLE;
    case (w32_dword)-12:
        return c->std_err ? c->std_err : W32_STD_ERROR_HANDLE;
    default:
        fail(c, ERROR_INVALID_HANDLE);
        return W32_INVALID_HANDLE;
    }
}

KIMI_WINAPI w32_bool shim_SetStdHandle(w32_dword which, w32_handle h)
{
    kimi_w32_ctx *c = CX();

    switch (which) {
    case (w32_dword)-10:
        c->std_in = h;
        return 1;
    case (w32_dword)-11:
        c->std_out = h;
        return 1;
    case (w32_dword)-12:
        c->std_err = h;
        return 1;
    default:
        return fail(c, ERROR_INVALID_HANDLE);
    }
}

/* There is no console under the compat layer: stdout may be a pipe, a file or
 * the app log.  Reporting "not a console" is the truthful answer, and callers
 * such as curl degrade to non-console output instead of spinning. */
KIMI_WINAPI w32_bool shim_GetConsoleScreenBufferInfo(w32_handle h, void *info)
{
    uint8_t *p = (uint8_t *)info;
    kimi_w32_ctx *c = CX();

    (void)h;
    if (!c || !p || !kimi_ptr_ok(p, 22))
        return fail(c, ERROR_INVALID_PARAMETER);
    /* The terminal app is the console: report its real geometry (rows/cols
     * come from the UI / tty), not an invented 80x25 buffer. */
    {
        int cols = kimi_console_cols(), rows = kimi_console_rows();
        int cx = 0, cy = 0;
        kimi_console_cursor(&cx, &cy);
        *(int16_t *)(p + 0) = (int16_t)cols;
        *(int16_t *)(p + 2) = (int16_t)rows;
        *(int16_t *)(p + 4) = (int16_t)cx;
        *(int16_t *)(p + 6) = (int16_t)cy;
        *(uint16_t *)(p + 8) = kimi_console_attr();
        *(int16_t *)(p + 10) = 0;
        *(int16_t *)(p + 12) = 0;
        *(int16_t *)(p + 14) = (int16_t)(cols - 1);
        *(int16_t *)(p + 16) = (int16_t)(rows - 1);
        *(int16_t *)(p + 18) = (int16_t)cols;
        *(int16_t *)(p + 20) = (int16_t)rows;
    }
    return 1;
}

/* Translate a Windows path to a host path, resolving special console names.
 * Returns 0 on success. */
static int host_path(const char *win, char *out, size_t cap)
{
    if (!win)
        return -1;
    if (strcasecmp(win, "CONOUT$") == 0 || strcasecmp(win, "CON") == 0 ||
        strcasecmp(win, "CONOUT") == 0) {
        snprintf(out, cap, "/dev/tty");
        return 0;
    }
    if (strcasecmp(win, "CONIN$") == 0 || strcasecmp(win, "CONIN") == 0) {
        snprintf(out, cap, "/dev/tty");
        return 0;
    }
    if (strcasecmp(win, "NUL") == 0) {
        snprintf(out, cap, "/dev/null");
        return 0;
    }
    return kimi_host_path(win, out, cap);
}

/* Resolve a kernel32 handle to a host FILE*.  Standard handles map to the
 * console streams; file handles map to a kimi_file owned by the context. */
static FILE *handle_stream(kimi_w32_ctx *c, w32_handle h, int *is_console)
{
    kimi_file *f;

    if (is_console)
        *is_console = 0;
    if (is_std_handle(h)) {
        if (is_console)
            *is_console = 1;
        return std_stream(c, h);
    }
    f = (kimi_file *)(uintptr_t)h;
    if (!f || !kimi_ptr_ok(f, sizeof(*f)) || f->magic != KIMI_FILE_MAGIC)
        return NULL;
    if (is_console)
        *is_console = (f->kind == KIMI_FILE_STDIN || f->kind == KIMI_FILE_STDOUT ||
                       f->kind == KIMI_FILE_STDERR);
    return f->fp;
}

KIMI_WINAPI w32_handle shim_CreateFileA(const char *path, w32_dword access,
                                        w32_dword share, void *sa, w32_dword disp,
                                        w32_dword flags, w32_handle tmpl)
{
    kimi_w32_ctx *c = CX();
    char host[2048];
    const char *mode;
    int want_write = (access & 0x40000000u) != 0;
    FILE *fp;

    (void)share;
    (void)sa;
    (void)flags;
    (void)tmpl;
    if (!path || !kimi_ptr_ok(path, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);
    if (kimi_named_pipe_is_name(path))
        return kimi_named_pipe_connect(path);
    if (host_path(path, host, sizeof(host)) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);

    if (strcmp(host, "/dev/tty") == 0) {
        /* Console names.  We have no tty in the host harness. */
        if (access & 0x80000000u)
            return W32_STD_INPUT_HANDLE;
        if (access & 0x40000000u)
            return W32_STD_OUTPUT_HANDLE;
        return W32_STD_INPUT_HANDLE;
    }

    switch (disp) {
    case 1: /* CREATE_NEW */
        if (access & 0x80000000u) { /* GENERIC_READ probes existence */
            fp = fopen(host, "rb");
            if (fp) {
                fclose(fp);
                return (fail(c, ERROR_FILE_EXISTS), W32_INVALID_HANDLE);
            }
        }
        mode = "w+b";
        break;
    case 2: /* CREATE_ALWAYS */
        mode = "w+b";
        break;
    case 3: /* OPEN_EXISTING */
        mode = want_write ? "r+b" : "rb";
        break;
    case 4: /* OPEN_ALWAYS */
        fp = fopen(host, want_write ? "r+b" : "rb");
        if (fp) {
            kimi_file *kf = kimi_stream_new(c, fp, KIMI_FILE_DISK);
            if (!kf) { fclose(fp); return (fail(c, ERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE); }
            return (w32_handle)(uintptr_t)kf;
        }
        mode = "w+b";
        break;
    case 5: /* TRUNCATE_EXISTING */
        mode = "w+b";
        break;
    default:
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);
    }

    fp = fopen(host, mode);
    if (!fp) {
        w32_dword e = errno_to_win(errno);
        if (e == ERROR_FILE_NOT_FOUND && disp == 3) {
            struct stat st;
            if (stat(host, &st) == 0 && S_ISDIR(st.st_mode))
                e = ERROR_ACCESS_DENIED;
        }
        return (fail(c, e), W32_INVALID_HANDLE);
    }
    {
        kimi_file *kf = kimi_stream_new(c, fp, KIMI_FILE_DISK);

        if (!kf) {
            fclose(fp);
            return (fail(c, ERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);
        }
        return (w32_handle)(uintptr_t)kf;
    }
}

KIMI_WINAPI w32_handle shim_CreateFileW(const uint16_t *path, w32_dword access,
                                        w32_dword share, void *sa, w32_dword disp,
                                        w32_dword flags, w32_handle tmpl)
{
    char utf8[2048];
    size_t n;

    if (!path || !kimi_ptr_ok(path, 2))
        return shim_CreateFileA(NULL, access, share, sa, disp, flags, tmpl);
    n = kimi_utf16_to_utf8((const uint16_t *)path, -1, utf8, sizeof(utf8));
    if (n == (size_t)-1)
        utf8[0] = '\0';
    return shim_CreateFileA(utf8, access, share, sa, disp, flags, tmpl);
}

/* Position a disk stream at the offset carried in an OVERLAPPED.  sqlite3 and
 * other Windows tools read and write pages with explicit offsets instead of
 * seeking first, so ignoring the OVERLAPPED made every page access continue
 * wherever the previous call left the stream - that is what produced
 * sqlite3's "file is not a database" for a database it had just written. */
static void ov_seek(FILE *fp, const void *ov)
{
    uint32_t lo = 0, hi = 0;
    int64_t off;

    if (!ov || !kimi_ptr_ok((void *)(uintptr_t)ov, 24))
        return;
    memcpy(&lo, (const char *)ov + 16, 4);
    memcpy(&hi, (const char *)ov + 20, 4);
    off = ((int64_t)hi << 32) | (int64_t)lo;
    (void)fseeko(fp, (off_t)off, SEEK_SET);
}

/* Parameter names "read"/"written" shadow the POSIX calls inside the shims,
 * so the pipe paths go through these file-scope wrappers. */
static ssize_t kimi_os_read(int fd, void *buf, size_t n)
{
    return read(fd, buf, n);
}

static ssize_t kimi_os_write(int fd, const void *buf, size_t n)
{
    return write(fd, buf, n);
}
KIMI_WINAPI w32_bool shim_WriteFile(w32_handle h, const void *buf, w32_dword len,
                                    w32_dword *written, void *ov)
{
    kimi_w32_ctx *c = CX();
    int cons;
    FILE *fp;

    if (written && kimi_ptr_ok(written, 4))
        *written = 0;
{
        kimi_file *pf = (kimi_file *)(uintptr_t)h;

        if (pf && kimi_ptr_ok(pf, sizeof(*pf)) && pf->magic == KIMI_FILE_MAGIC &&
            pf->kind == KIMI_FILE_PIPE && pf->fp) {
            int pfd = fileno(pf->fp);
            size_t off = 0;

            if (len && !kimi_ptr_ok(buf, len))
                return fail(c, ERROR_INVALID_PARAMETER);
            while (off < len) {
                ssize_t n2 = kimi_os_write(pfd, (const char *)buf + off, len - off);

                if (n2 < 0) {
                    if (errno == EINTR)
                        continue;
                    return fail(c, ERROR_WRITE_FAULT);
                }
                off += (size_t)n2;
            }
            if (written && kimi_ptr_ok(written, 4))
                *written = len;
            return 1;
        }
    }
    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (len && !kimi_ptr_ok(buf, len))
        return fail(c, ERROR_INVALID_PARAMETER);
    if (!cons)
        ov_seek(fp, ov);
    if (len) {
        size_t n = fwrite(buf, 1, len, fp);

        if (n != len)
            return fail(c, ERROR_WRITE_FAULT);
        if (written && kimi_ptr_ok(written, 4))
            *written = len;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_WriteConsoleA(w32_handle h, const void *buf, w32_dword len,
                                        w32_dword *written, void *reserved)
{
    (void)reserved;
    return shim_WriteFile(h, buf, len, written, NULL);
}

KIMI_WINAPI w32_bool shim_WriteConsoleW(w32_handle h, const void *buf, w32_dword len,
                                        w32_dword *written, void *reserved)
{
    kimi_w32_ctx *c = CX();
    char utf8[8192];
    size_t o = 0;
    w32_dword i;

    (void)h;
    (void)reserved;
    if (written && kimi_ptr_ok(written, 4))
        *written = 0;
    if (len && !kimi_ptr_ok(buf, (size_t)len * 2))
        return fail(c, ERROR_INVALID_PARAMETER);
    if (getenv("KIMI_WIN32_IOTRACE")) {
        unsigned k;

        fprintf(stderr, "[consolew] len=%u units:", (unsigned)len);
        for (k = 0; k < len && k < 8; k++)
            fprintf(stderr, " %04x", ((const uint16_t *)buf)[k]);
        fprintf(stderr, "\n");
    }
    for (i = 0; i < len; i++) {
        uint32_t cp = ((const uint16_t *)buf)[i];

        if (cp >= 0xD800 && cp <= 0xDBFF && i + 1 < len) {
            uint32_t lo = ((const uint16_t *)buf)[i + 1];

            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                i++;
            }
        }
        if (o + 4 >= sizeof(utf8))
            break;
        if (cp < 0x80) {
            utf8[o++] = (char)cp;
        } else if (cp < 0x800) {
            utf8[o++] = (char)(0xC0 | (cp >> 6));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        } else if (cp < 0x10000) {
            utf8[o++] = (char)(0xE0 | (cp >> 12));
            utf8[o++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        } else {
            utf8[o++] = (char)(0xF0 | (cp >> 18));
            utf8[o++] = (char)(0x80 | ((cp >> 12) & 0x3F));
            utf8[o++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        }
    }
    if (o > 0) {
        if (fwrite(utf8, 1, o, c->out) != o)
            return fail(c, ERROR_WRITE_FAULT);
        if (written && kimi_ptr_ok(written, 4))
            *written = len;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_ReadFile(w32_handle h, void *buf, w32_dword len,
                                   w32_dword *read, void *ov)
{
    kimi_w32_ctx *c = CX();
    int cons;
    FILE *fp;
    size_t n;

    (void)ov;
    if (read && kimi_ptr_ok(read, 4))
        *read = 0;
{
        /* Named pipes are byte streams: Windows ReadFile returns what is
         * available, while fread() on a blocking stream insists on the whole
         * count.  Go straight to the descriptor for pipe handles. */
        kimi_file *pf = (kimi_file *)(uintptr_t)h;

        if (pf && kimi_ptr_ok(pf, sizeof(*pf)) && pf->magic == KIMI_FILE_MAGIC &&
            pf->kind == KIMI_FILE_PIPE && pf->fp) {
            int pfd = fileno(pf->fp);

            if (len && !kimi_ptr_ok(buf, len))
                return fail(c, ERROR_INVALID_PARAMETER);
            for (;;) {
                ssize_t r = kimi_os_read(pfd, buf, len);

                if (r >= 0) {
                    if (read && kimi_ptr_ok(read, 4))
                        *read = (w32_dword)r;
                    return 1;
                }
                if (errno != EINTR)
                    return fail(c, ERROR_READ_FAULT);
            }
        }
    }
    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (len && !kimi_ptr_ok(buf, len))
        return fail(c, ERROR_INVALID_PARAMETER);
    if (!cons)
        ov_seek(fp, ov);
    n = len ? fread(buf, 1, len, fp) : 0;
    if (read && kimi_ptr_ok(read, 4))
        *read = (w32_dword)n;
    if (len && n == 0 && ferror(fp))
        return fail(c, ERROR_READ_FAULT);
    return 1;
}

/* ReadConsoleA lives in win32_kernel_ext2.c together with ReadConsoleW: both
   share the console input queue, which a plain ReadFile cannot model. */

KIMI_WINAPI w32_bool shim_CloseHandle(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    if (is_std_handle(h) || h == (w32_handle)(w32_intptr)-1 || h == (w32_handle)(w32_intptr)-2)
        return 1;
    /* File handles are pointers to guest arena resident kimi_file objects. */
    f = (kimi_file *)(uintptr_t)h;
    if (f && kimi_ptr_ok(f, sizeof(*f)) && f->magic == KIMI_FILE_MAGIC) {
        if (--f->refs > 0)
            return 1;
        kimi_stream_close(c, f);
        return 1;
    }
    if ((uintptr_t)h >= H_HEAP_BASE && (uintptr_t)h < H_HEAP_BASE + 0x100000)
        return 1;
    if ((uintptr_t)h >= H_EVENT_BASE && (uintptr_t)h < H_EVENT_BASE + 0x100000)
        return 1;
    if ((uintptr_t)h >= H_FIND_BASE && (uintptr_t)h < H_FIND_BASE + H_FIND_SLOTS)
        return find_close(h);
    if (kimi_handle_close(h))
        return 1;
    return fail(c, ERROR_INVALID_HANDLE);
}

KIMI_WINAPI w32_dword shim_SetFilePointer(w32_handle h, w32_long dist, w32_long *high,
                                          w32_dword method)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    int cons;
    long pos;

    fp = handle_stream(c, h, &cons);
    if (!fp)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_SET_FILE_POINTER);
    if (cons)
        return (fail(c, ERROR_INVALID_FUNCTION), W32_INVALID_SET_FILE_POINTER);
    if (high && kimi_ptr_ok(high, 4) && *high != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_SET_FILE_POINTER);
    if (fseek(fp, (long)dist, method == 0 ? SEEK_SET : method == 1 ? SEEK_CUR : SEEK_END) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_SET_FILE_POINTER);
    pos = ftell(fp);
    if (pos < 0)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_SET_FILE_POINTER);
    if (high && kimi_ptr_ok(high, 4))
        *high = 0;
    return (w32_dword)pos;
}

KIMI_WINAPI w32_bool shim_SetFilePointerEx(w32_handle h, int64_t dist, int64_t *newpos,
                                           w32_dword method)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    int cons;
    long pos;

    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (cons)
        return fail(c, ERROR_INVALID_FUNCTION);
    if (fseeko(fp, (off_t)dist, method == 0 ? SEEK_SET : method == 1 ? SEEK_CUR : SEEK_END) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    pos = (long)ftello(fp);
    if (pos < 0)
        return fail(c, ERROR_INVALID_HANDLE);
    if (newpos && kimi_ptr_ok(newpos, 8))
        *newpos = (int64_t)pos;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetFileSize(w32_handle h, w32_dword *high)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    int cons;
    long cur, end;

    if (high && kimi_ptr_ok(high, 4))
        *high = 0;
    fp = handle_stream(c, h, &cons);
    if (!fp)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_FILE_ATTRIBUTES);
    if (cons)
        return 0;
    cur = ftell(fp);
    if (cur < 0)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_FILE_ATTRIBUTES);
    if (fseek(fp, 0, SEEK_END) != 0)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_FILE_ATTRIBUTES);
    end = ftell(fp);
    fseek(fp, cur, SEEK_SET);
    if (end < 0)
        return (fail(c, ERROR_INVALID_HANDLE), W32_INVALID_FILE_ATTRIBUTES);
    return (w32_dword)end;
}

KIMI_WINAPI w32_bool shim_GetFileSizeEx(w32_handle h, int64_t *size)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    int cons;
    long cur, end;

    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (!size || !kimi_ptr_ok(size, 8))
        return fail(c, ERROR_INVALID_PARAMETER);
    if (cons) {
        *size = 0;
        return 1;
    }
    cur = ftell(fp);
    fseek(fp, 0, SEEK_END);
    end = ftell(fp);
    fseek(fp, cur < 0 ? 0 : cur, SEEK_SET);
    *size = (int64_t)end;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetFileType(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    int cons;
    FILE *fp = handle_stream(c, h, &cons);

    if (!fp)
        return (fail(c, ERROR_INVALID_HANDLE), 0);
    /* A redirected standard input is a pipe on the host, not a console, and
       reporting it honestly is what makes console programs fall back to the
       byte-stream path instead of polling for input events that will never
       arrive (choice.exe is the motivating case). */
    if (h == c->std_in && !isatty(fileno(stdin)))
        return FILE_TYPE_PIPE;
    return cons ? FILE_TYPE_CHAR : FILE_TYPE_DISK;
}

KIMI_WINAPI w32_bool shim_SetEndOfFile(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    FILE *fp;
    int cons;
    long pos;

    fp = handle_stream(c, h, &cons);
    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    if (cons)
        return fail(c, ERROR_INVALID_FUNCTION);
    pos = ftell(fp);
    if (pos < 0)
        return fail(c, ERROR_INVALID_HANDLE);
    if (ftruncate(fileno(fp), (off_t)pos) != 0)
        return fail(c, ERROR_INVALID_FUNCTION);
    return 1;
}

static int path_buf(const char *win, char *out, size_t cap)
{
    if (!win || !kimi_ptr_ok(win, 1))
        return -1;
    return kimi_host_path(win, out, cap);
}

KIMI_WINAPI w32_bool shim_DeleteFileA(const char *path)
{
    kimi_w32_ctx *c = CX();
    char host[2048];

    if (path_buf(path, host, sizeof(host)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (unlink(host) != 0)
        return fail(c, errno_to_win(errno));
    return 1;
}

KIMI_WINAPI w32_bool shim_DeleteFileW(const uint16_t *path)
{
    char utf8[2048];

    if (!path || !kimi_ptr_ok(path, 2))
        return fail(CX(), ERROR_INVALID_PARAMETER);
    if (kimi_utf16_to_utf8(path, (size_t)-1, utf8, sizeof(utf8)) == (size_t)-1)
        return fail(CX(), ERROR_INVALID_PARAMETER);
    return shim_DeleteFileA(utf8);
}

KIMI_WINAPI w32_bool shim_MoveFileA(const char *from, const char *to)
{
    kimi_w32_ctx *c = CX();
    char hfrom[2048], hto[2048];
    struct stat st;

    if (path_buf(from, hfrom, sizeof(hfrom)) != 0 || path_buf(to, hto, sizeof(hto)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (stat(hto, &st) == 0)
        return fail(c, ERROR_ALREADY_EXISTS_183);
    if (rename(hfrom, hto) != 0)
        return fail(c, errno_to_win(errno));
    return 1;
}

KIMI_WINAPI w32_bool shim_CopyFileA(const char *from, const char *to, w32_bool fail_if_exists)
{
    kimi_w32_ctx *c = CX();
    char hfrom[2048], hto[2048];
    struct stat st;
    FILE *in, *out;
    char buf[8192];
    size_t n;

    if (path_buf(from, hfrom, sizeof(hfrom)) != 0 || path_buf(to, hto, sizeof(hto)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (fail_if_exists && stat(hto, &st) == 0)
        return fail(c, ERROR_FILE_EXISTS);
    in = fopen(hfrom, "rb");
    if (!in)
        return fail(c, errno_to_win(errno));
    out = fopen(hto, "wb");
    if (!out) {
        w32_dword e = errno_to_win(errno);
        fclose(in);
        return fail(c, e);
    }
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) {
            fclose(in);
            fclose(out);
            return fail(c, ERROR_WRITE_FAULT);
        }
    }
    fclose(in);
    fclose(out);
    return 1;
}

KIMI_WINAPI w32_bool shim_CreateDirectoryA(const char *path, void *sa)
{
    kimi_w32_ctx *c = CX();
    char host[2048];
    struct stat st;

    (void)sa;
    if (path_buf(path, host, sizeof(host)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (stat(host, &st) == 0 && S_ISDIR(st.st_mode))
        return fail(c, ERROR_ALREADY_EXISTS);
    if (mkdir(host, 0777) != 0)
        return fail(c, errno_to_win(errno));
    return 1;
}

KIMI_WINAPI w32_bool shim_RemoveDirectoryA(const char *path)
{
    kimi_w32_ctx *c = CX();
    char host[2048];

    if (path_buf(path, host, sizeof(host)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (rmdir(host) != 0)
        return fail(c, errno_to_win(errno));
    return 1;
}

KIMI_WINAPI w32_dword shim_GetCurrentDirectoryA(w32_dword cap, char *buf)
{
    kimi_w32_ctx *c = CX();
    char cwd[2048], win[2100];
    size_t n;

    if (!getcwd(cwd, sizeof(cwd)))
        return 0;
    kimi_win_path(cwd, win, sizeof(win));
    n = strlen(win);
    if (!buf || cap == 0)
        return (w32_dword)n + 1;
    if (cap <= n)
        return (fail(c, ERROR_INSUFFICIENT_BUFFER), 0);
    if (!kimi_ptr_ok(buf, cap))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    copy_out(buf, cap, win);
    return (w32_dword)n;
}

KIMI_WINAPI w32_bool shim_SetCurrentDirectoryA(const char *path)
{
    kimi_w32_ctx *c = CX();
    char host[2048];

    if (path_buf(path, host, sizeof(host)) != 0)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (chdir(host) != 0)
        return fail(c, errno_to_win(errno));
    return 1;
}

KIMI_WINAPI w32_dword shim_GetFileAttributesA(const char *path)
{
    kimi_w32_ctx *c = CX();
    char host[2048];
    struct stat st;

    if (path_buf(path, host, sizeof(host)) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), W32_INVALID_FILE_ATTRIBUTES);
    if (stat(host, &st) != 0)
        return (fail(c, errno_to_win(errno)), W32_INVALID_FILE_ATTRIBUTES);
    return S_ISDIR(st.st_mode) ? FILE_ATTRIBUTE_DIRECTORY : FILE_ATTRIBUTE_NORMAL;
}

/* Normalise a Windows path to an absolute drive-letter form without touching
 * guest pointers, so the A and W variants can share it. */
static int win_full_path(const char *win, char *out, size_t cap)
{
    char host[2048], abs_path[4096];

    if (!win || kimi_host_path(win, host, sizeof(host)) != 0)
        return -1;
    if (realpath(host, abs_path) == NULL) {
        if (host[0] == '/') {
            snprintf(abs_path, sizeof(abs_path), "%s", host);
        } else {
            char cwd[1024];

            if (!getcwd(cwd, sizeof(cwd)))
                strcpy(cwd, "/");
            snprintf(abs_path, sizeof(abs_path), "%s/%s", cwd, host);
        }
    }
    kimi_win_path(abs_path, out, cap);
    return 0;
}

KIMI_WINAPI w32_dword shim_GetFullPathNameA(const char *path, w32_dword cap, char *buf,
                                            char **file_part)
{
    kimi_w32_ctx *c = CX();
    char win[4200];
    size_t n;

    if (!path || !kimi_ptr_ok(path, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (win_full_path(path, win, sizeof(win)) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    n = strlen(win);
    if (!buf || cap == 0)
        return (w32_dword)n + 1;
    if (cap <= n)
        return (fail(c, ERROR_INSUFFICIENT_BUFFER), 0);
    if (!kimi_ptr_ok(buf, cap))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    copy_out(buf, cap, win);
    if (file_part && kimi_ptr_ok(file_part, sizeof(void *))) {
        char *slash = strrchr(buf, '\\');

        *file_part = slash ? slash + 1 : buf;
    }
    return (w32_dword)n;
}

KIMI_WINAPI w32_dword shim_GetFullPathNameW(const uint16_t *path, w32_dword cap,
                                            uint16_t *buf, uint16_t **file_part)
{
    kimi_w32_ctx *c = CX();
    char utf8_path[2048], win[4200];
    size_t units, off = 0;
    char *slash;

    if (!path || !kimi_ptr_ok(path, 2))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (kimi_utf16_to_utf8(path, (size_t)-1, utf8_path, sizeof(utf8_path)) == (size_t)-1)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (win_full_path(utf8_path, win, sizeof(win)) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    units = kimi_utf8_to_utf16(win, NULL, 0) + 1; /* includes the NUL */
    if (!buf || cap == 0)
        return (w32_dword)units;
    if (!kimi_ptr_ok(buf, 2))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    /* Windows returns the required size including the NUL and does not set an
     * error when the buffer is too small; it truncates instead of failing. */
    kimi_utf8_to_utf16(win, buf, cap);
    slash = strrchr(win, '\\');
    if (slash) {
        char save = slash[1];

        slash[1] = '\0';
        off = kimi_utf8_to_utf16(win, NULL, 0);
        slash[1] = save;
    }
    if (file_part && kimi_ptr_ok(file_part, sizeof(void *)) && off < cap)
        *file_part = buf + off;
    return (w32_dword)units;
}

/* strlcpy-style join that cannot be flagged as a truncating %s pair. */
static void join2(char *out, size_t cap, const char *a, const char *b)
{
    size_t n = 0;

    if (!cap)
        return;
    while (*a && n + 1 < cap)
        out[n++] = *a++;
    while (*b && n + 1 < cap)
        out[n++] = *b++;
    out[n] = '\0';
}

/* Try one directory (host path, "" = current directory) for a host-relative
 * file name.  On success the normalised Windows path lands in `win`. */
static int search_try_dir(const char *host_dir, const char *host_name, char *win,
                          size_t cap)
{
    char cand[4096];
    struct stat st;

    if (!host_dir || !*host_dir)
        snprintf(cand, sizeof(cand), "%s", host_name);
    else if (host_name[0] == '/')
        snprintf(cand, sizeof(cand), "%s", host_name);
    else
        snprintf(cand, sizeof(cand), "%s/%s", host_dir, host_name);
    if (stat(cand, &st) != 0)
        return 0;
    return win_full_path(cand, win, cap) == 0;
}

KIMI_WINAPI w32_dword shim_SearchPathW(const uint16_t *path, const uint16_t *file,
                                       const uint16_t *ext, w32_dword cap,
                                       uint16_t *buf, uint16_t **file_part)
{
    kimi_w32_ctx *c = CX();
    char name[2048], host_name[2048], ext8[256] = "";
    char win[4200], dirs[4096];
    char with_ext[2048];
    const char *dir_list = NULL;
    size_t units, off = 0;
    char *slash;
    int found = 0;

    if (!file || !kimi_ptr_ok(file, 2))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (kimi_utf16_to_utf8(file, (size_t)-1, name, sizeof(name)) == (size_t)-1)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (kimi_host_path(name, host_name, sizeof(host_name)) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (ext && kimi_ptr_ok(ext, 2) &&
        kimi_utf16_to_utf8(ext, (size_t)-1, ext8, sizeof(ext8)) == (size_t)-1)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);

    /* A file name without an extension gets the supplied one appended. */
    slash = strrchr(host_name, '/');
    slash = slash ? slash + 1 : host_name;
    if (strchr(slash, '.'))
        ext8[0] = '\0';
    join2(with_ext, sizeof(with_ext), host_name, ext8);

    found = search_try_dir("", host_name, win, sizeof(win));
    if (!found && ext8[0])
        found = search_try_dir("", with_ext, win, sizeof(win));

    if (!found) {
        if (path && kimi_ptr_ok(path, 2)) {
            if (kimi_utf16_to_utf8(path, (size_t)-1, dirs, sizeof(dirs)) == (size_t)-1)
                dirs[0] = '\0';
            dir_list = dirs;
        } else {
            dir_list = getenv("PATH");
            if (dir_list)
                snprintf(dirs, sizeof(dirs), "%s", dir_list);
            dir_list = dirs[0] ? dirs : NULL;
        }
    }

    if (!found && dir_list) {
        char *save = NULL;
        char *tok = strtok_r((char *)dir_list, ";:", &save);

        while (tok && !found) {
            char host_dir[2048];

            while (*tok == ' ')
                tok++;
            if (kimi_host_path(tok, host_dir, sizeof(host_dir)) != 0)
                host_dir[0] = '\0';
            if ((found = search_try_dir(host_dir, host_name, win, sizeof(win))))
                break;
            if (ext8[0])
                found = search_try_dir(host_dir, with_ext, win, sizeof(win));
            tok = strtok_r(NULL, ";:", &save);
        }
    }

    if (!found)
        return (fail(c, ERROR_FILE_NOT_FOUND), 0);

    units = kimi_utf8_to_utf16(win, NULL, 0) + 1;
    if (!buf || cap == 0)
        return (w32_dword)units;
    if (cap < units)
        return (w32_dword)units; /* required size, no error */
    if (!kimi_ptr_ok(buf, 2))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    kimi_utf8_to_utf16(win, buf, cap);
    slash = strrchr(win, '\\');
    if (slash) {
        char save = slash[1];

        slash[1] = '\0';
        off = kimi_utf8_to_utf16(win, NULL, 0);
        slash[1] = save;
    }
    if (file_part && kimi_ptr_ok(file_part, sizeof(void *)) && off < cap)
        *file_part = buf + off;
    return (w32_dword)(units - 1);
}

/* ---------------------------------------------------- process / console */

KIMI_WINAPI void shim_ExitProcess(w32_dword code)
{
    kimi_exit_guest(CX(), code);
}

KIMI_WINAPI w32_dword shim_GetLastError(void)
{
    return kimi_get_last_error(CX());
}

KIMI_WINAPI void shim_SetLastError(w32_dword e)
{
    kimi_set_last_error(CX(), e);
}

KIMI_WINAPI w32_dword shim_GetCurrentProcessId(void)
{
    return CX()->pid;
}

KIMI_WINAPI w32_dword shim_GetCurrentThreadId(void)
{
    return (w32_dword)kimi_tls_tid;
}

KIMI_WINAPI w32_handle shim_GetCurrentProcess(void)
{
    return (w32_handle)(w32_intptr)-1;
}

KIMI_WINAPI w32_handle shim_GetCurrentThread(void)
{
    return (w32_handle)(w32_intptr)-2;
}

KIMI_WINAPI w32_bool shim_TerminateProcess(w32_handle h, w32_dword code)
{
    int32_t pid = 0;
    w32_dword exit_code = 0;
    int done = 0;

    /* A child process object refers to a forked host process. */
    if (kimi_process_object_query(h, &pid, &exit_code, &done)) {
        if (done) {
            kimi_set_last_error(CX(), 5 /* ERROR_ACCESS_DENIED */);
            return 0;
        }
        if (pid > 0)
            kill((pid_t)pid, SIGKILL);
        return 1;
    }
    kimi_exit_guest(CX(), code);
}

KIMI_WINAPI w32_bool shim_SetConsoleCtrlHandler(void *fn, w32_bool add)
{
    (void)fn;
    (void)add;
    return 1;
}

KIMI_WINAPI w32_bool shim_FlushFileBuffers(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    int cons;
    FILE *fp = handle_stream(c, h, &cons);

    if (!fp)
        return fail(c, ERROR_INVALID_HANDLE);
    fflush(fp);
    return 1;
}

KIMI_WINAPI void shim_OutputDebugStringA(const char *s)
{
    if (!s || !kimi_ptr_ok(s, 1))
        return;
    kimi_dbg("guest debug: %s", s);
}

KIMI_WINAPI char *shim_GetCommandLineA(void)
{
    return kimi_guest_cmdline(CX());
}

KIMI_WINAPI uint16_t *shim_GetCommandLineW(void)
{
    return kimi_guest_cmdline_w(CX());
}

/* STARTUPINFOA / STARTUPINFOW are 104 bytes on x64; both have the standard
 * handle fields at the same offsets (80/88/96). */
KIMI_WINAPI void shim_GetStartupInfoA(void *si)
{
    kimi_w32_ctx *c = CX();
    uint8_t *p = (uint8_t *)si;

    if (!p || !kimi_ptr_ok(p, 104))
        return;
    memset(p, 0, 104);
    *(uint32_t *)(p + 0) = 104;
    *(void **)(p + 80) = (void *)(uintptr_t)c->std_in;
    *(void **)(p + 88) = (void *)(uintptr_t)c->std_out;
    *(void **)(p + 96) = (void *)(uintptr_t)c->std_err;
}

KIMI_WINAPI void shim_GetStartupInfoW(void *si)
{
    shim_GetStartupInfoA(si);
}

KIMI_WINAPI w32_bool shim_IsDebuggerPresent(void)
{
    return 0;
}

/* ----------------------------------------------------- modules / memory */

static const char *base_name(const char *p)
{
    const char *s = strrchr(p, '\\');
    const char *t = strrchr(p, '/');

    if (s && t)
        return s > t ? s + 1 : t + 1;
    if (s)
        return s + 1;
    if (t)
        return t + 1;
    return p;
}

static w32_handle module_handle_for_key(const char *mod)
{
    if (strcmp(mod, "kernel32") == 0)
        return H_MODULE_KERNEL32;
    if (strcmp(mod, "msvcrt") == 0)
        return H_MODULE_MSVCRT;
    if (strcmp(mod, "ucrt") == 0)
        return H_MODULE_UCRT;
    if (strcmp(mod, "ws2") == 0)
        return H_MODULE_WS2;
    if (strcmp(mod, "bcrypt") == 0)
        return H_MODULE_BCRYPT;
    return 0;
}

/* Windows form of a shim module's file name, used by GetModuleFileName and
 * toolhelp so loaded-module enumeration is consistent with LoadLibrary. */
static const char *module_file_name(w32_handle m)
{
    switch ((uintptr_t)m) {
    case (uintptr_t)H_MODULE_KERNEL32: return "C:\\Windows\\System32\\kernel32.dll";
    case (uintptr_t)H_MODULE_MSVCRT:   return "C:\\Windows\\System32\\msvcrt.dll";
    case (uintptr_t)H_MODULE_UCRT:     return "C:\\Windows\\System32\\ucrtbase.dll";
    case (uintptr_t)H_MODULE_WS2:      return "C:\\Windows\\System32\\ws2_32.dll";
    case (uintptr_t)H_MODULE_BCRYPT:   return "C:\\Windows\\System32\\bcrypt.dll";
    default: return NULL;
    }
}

KIMI_WINAPI w32_handle shim_GetModuleHandleA(const char *name)
{
    kimi_w32_ctx *c = CX();
    char mod[64];
    w32_handle h;

    if (!name || !kimi_ptr_ok(name, 1))
        return c->hinstance ? c->hinstance : (w32_handle)0x400000;
    if (kimi_module_key(base_name(name), mod, sizeof(mod)) == 0) {
        h = module_handle_for_key(mod);
        if (h)
            return h;
    }
    if (c->exe_path[0] && strcasecmp(base_name(name), base_name(c->exe_path)) == 0)
        return c->hinstance;
    /* A companion DLL loaded earlier (explicitly or by an import) is a module
     * too; GetModuleHandle never loads on its own. */
    {
        w32_handle dl = kimi_dll_module_by_name(name);

        if (dl)
            return dl;
    }
    return (fail(c, ERROR_MOD_NOT_FOUND), (w32_handle)0);
}

KIMI_WINAPI w32_handle shim_GetModuleHandleW(const uint16_t *name)
{
    char utf8[1024];

    if (!name || !kimi_ptr_ok(name, 2))
        return shim_GetModuleHandleA(NULL);
    kimi_utf16_to_utf8(name, -1, utf8, sizeof(utf8));
    return shim_GetModuleHandleA(utf8);
}

KIMI_WINAPI w32_dword shim_GetModuleFileNameA(w32_handle mod, char *buf, w32_dword cap)
{
    kimi_w32_ctx *c = CX();
    const char *path;

    if (!buf || cap == 0 || !kimi_ptr_ok(buf, cap))
        return 0;
    if (!mod || mod == c->hinstance) {
        path = c->exe_path[0] ? c->exe_path : "C:\\guest.exe";
    } else {
        path = module_file_name(mod);
        if (!path)
            return (fail(c, ERROR_INVALID_HANDLE), 0);
    }
    return copy_out(buf, cap, path);
}

KIMI_WINAPI w32_dword shim_GetModuleFileNameW(w32_handle mod, uint16_t *buf, w32_dword cap)
{
    char utf8[1024];
    w32_dword n;

    n = shim_GetModuleFileNameA(mod, utf8, sizeof(utf8));
    if (n == 0 || !buf || cap == 0)
        return n;
    kimi_utf8_to_utf16(utf8, buf, cap);
    return (w32_dword)(strlen(utf8) < cap ? strlen(utf8) : cap - 1);
}

KIMI_WINAPI void *shim_GetProcAddress(w32_handle mod, const char *name)
{
    kimi_w32_ctx *c = CX();
    uintptr_t m = (uintptr_t)mod;
    const kimi_shim *s;
    const char *key;

    if (!name)
        return (fail(c, ERROR_INVALID_PARAMETER), NULL);
    /* A companion DLL first: its exports are addressed by name, by "#NNN" or
     * by a bare ordinal in the low 16 bits (the encoding an import thunk
     * carries), so the pointer check must come after this branch. */
    if (kimi_dll_is_handle(mod)) {
        void *fn = kimi_dll_get_proc(c, mod, name);

        return fn ? fn : (fail(c, ERROR_PROC_NOT_FOUND), NULL);
    }
    if (!kimi_ptr_ok(name, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), NULL);
    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[GetProcAddress] mod=%p name=%.48s\n",
                (void *)(uintptr_t)m, (const char *)name);
    switch (m) {
    case (uintptr_t)H_MODULE_KERNEL32:
        key = "kernel32";
        break;
    case (uintptr_t)H_MODULE_MSVCRT:
        key = "msvcrt";
        break;
    case (uintptr_t)H_MODULE_UCRT:
        key = "ucrt";
        break;
    case (uintptr_t)H_MODULE_WS2:
        key = "ws2";
        break;
    case (uintptr_t)H_MODULE_BCRYPT:
        key = "bcrypt";
        break;
    default:
        return (fail(c, ERROR_MOD_NOT_FOUND), NULL);
    }
    if (m == (uintptr_t)H_MODULE_KERNEL32 &&
        (uint16_t)((uintptr_t)name >> 16) == 0)
        s = kimi_shim_find_ordinal(key, (w32_dword)(uintptr_t)name);
    else
        s = kimi_shim_find(key, (const char *)name);
    if (!s)
        return (fail(c, ERROR_PROC_NOT_FOUND), NULL);
    return (void *)s->fn;
}

KIMI_WINAPI w32_handle shim_LoadLibraryA(const char *name)
{
    kimi_w32_ctx *c = CX();
    char mod[64];
    w32_handle h;

    if (!name || !kimi_ptr_ok(name, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    if (kimi_module_key(base_name(name), mod, sizeof(mod)) == 0) {
        h = module_handle_for_key(mod);
        if (h)
            return h;
    }
    /* A companion DLL next to the .exe: map it (imports included) or fail with
     * the loader's own diagnostic in c->err. */
    return kimi_dll_load_ex(c, name, 0);
}

KIMI_WINAPI w32_bool shim_FreeLibrary(w32_handle mod)
{
    return (w32_bool)kimi_dll_release(CX(), mod);
}

KIMI_WINAPI void *shim_VirtualAlloc(void *addr, w32_size size, w32_dword type, w32_dword prot)
{
    kimi_w32_ctx *c = CX();
    size_t len;
    int p = PROT_READ | PROT_WRITE;
    void *map;

    if (size == 0)
        size = 1;
    len = ((size_t)size + 4095) & ~(size_t)4095;
    if (prot == PAGE_NOACCESS)
        p = PROT_NONE;
    if (prot & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE))
        p |= PROT_EXEC;
    (void)type;
    map = NULL;
    if (addr) {
        uintptr_t a = (uintptr_t)addr;

        if ((a & 0xFFF) == 0) {
            map = mmap(addr, len, p, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
            if (map == MAP_FAILED)
                map = NULL;
        }
    }
    if (!map) {
        map = mmap(NULL, len, p, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (map == MAP_FAILED)
            return (fail(c, ERROR_NOT_ENOUGH_MEMORY), NULL);
    }
    kimi_region_add((uint64_t)(uintptr_t)map, len);
    if (g_nva < MAX_VA) {
        g_va[g_nva].base = map;
        g_va[g_nva].len = len;
        g_nva++;
    }
    return map;
}

KIMI_WINAPI w32_bool shim_VirtualFree(void *addr, w32_size size, w32_dword type)
{
    kimi_w32_ctx *c = CX();
    int i;

    (void)size;
    if (!addr)
        return fail(c, ERROR_INVALID_PARAMETER);
    if (type & MEM_RELEASE) {
        for (i = 0; i < g_nva; i++) {
            if (g_va[i].base == addr) {
                munmap(g_va[i].base, g_va[i].len);
                kimi_region_del((uint64_t)(uintptr_t)addr);
                g_va[i] = g_va[g_nva - 1];
                g_nva--;
                return 1;
            }
        }
        return fail(c, ERROR_INVALID_PARAMETER);
    }
    return 1;
}

KIMI_WINAPI w32_handle shim_HeapCreate(w32_dword flags, w32_size initial, w32_size max)
{
    (void)flags;
    (void)initial;
    (void)max;
    return g_next_heap++;
}

KIMI_WINAPI w32_bool shim_HeapDestroy(w32_handle heap)
{
    (void)heap;
    return 1;
}

KIMI_WINAPI void *shim_HeapAlloc(w32_handle heap, w32_dword flags, w32_size size)
{
    kimi_w32_ctx *c = CX();
    void *p = kimi_heap_alloc((size_t)size, 0);

    (void)heap;
    if (!p) {
        fail(c, ERROR_NOT_ENOUGH_MEMORY);
        return NULL;
    }
    if (flags & 8) /* HEAP_ZERO_MEMORY */
        memset(p, 0, size);
    return p;
}

KIMI_WINAPI w32_bool shim_HeapFree(w32_handle heap, w32_dword flags, void *ptr)
{
    (void)heap;
    (void)flags;
    kimi_heap_free(ptr);
    return 1;
}

KIMI_WINAPI void *shim_HeapReAlloc(w32_handle heap, w32_dword flags, void *ptr, w32_size size)
{
    kimi_w32_ctx *c = CX();
    void *n;
    w32_size old;

    (void)heap;
    (void)flags;
    if (!ptr)
        return shim_HeapAlloc(heap, flags, size);
    old = kimi_heap_size(ptr);
    n = kimi_heap_alloc((size_t)size, 0);
    if (!n) {
        fail(c, ERROR_NOT_ENOUGH_MEMORY);
        return NULL;
    }
    memcpy(n, ptr, old < size ? old : size);
    kimi_heap_free(ptr);
    return n;
}

KIMI_WINAPI w32_size shim_HeapSize(w32_handle heap, w32_dword flags, const void *ptr)
{
    (void)heap;
    (void)flags;
    return (w32_size)kimi_heap_size(ptr);
}

KIMI_WINAPI w32_handle shim_GetProcessHeap(void)
{
    return CX()->process_heap;
}

/* ------------------------------------------------------------------ time */

KIMI_WINAPI void shim_GetSystemTimeAsFileTime(void *ft)
{
    w32_dword lo = 0, hi = 0;

    if (!ft || !kimi_ptr_ok(ft, 8))
        return;
    filetime_now(CX(), &lo, &hi);
    *(w32_dword *)((uint8_t *)ft + 0) = lo;
    *(w32_dword *)((uint8_t *)ft + 4) = hi;
}

KIMI_WINAPI void shim_GetSystemTime(void *st)
{
    fill_systemtime(st, 0);
}

KIMI_WINAPI void shim_GetLocalTime(void *st)
{
    fill_systemtime(st, 1);
}

KIMI_WINAPI w32_dword shim_GetTickCount(void)
{
    int64_t ms = monotonic_ms(CX());

    if (ms < 0)
        ms = 0;
    return (w32_dword)ms;
}

KIMI_WINAPI uint64_t shim_GetTickCount64(void)
{
    int64_t ms = monotonic_ms(CX());

    return ms < 0 ? 0 : (uint64_t)ms;
}

KIMI_WINAPI w32_bool shim_QueryPerformanceCounter(int64_t *out)
{
    if (!out || !kimi_ptr_ok(out, 8))
        return 0;
    *out = kimi_now_ns();
    return 1;
}

KIMI_WINAPI w32_bool shim_QueryPerformanceFrequency(int64_t *out)
{
    if (!out || !kimi_ptr_ok(out, 8))
        return 0;
    *out = CX()->qpc_freq;
    return 1;
}

KIMI_WINAPI void shim_Sleep(w32_dword ms)
{
    struct timespec ts;

    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR)
        ;
}

/* ----------------------------------------------------------- environment */

KIMI_WINAPI w32_dword shim_GetEnvironmentVariableA(const char *name, char *buf, w32_dword cap)
{
    kimi_w32_ctx *c = CX();
    const char *v;
    size_t n;

    if (!name || !kimi_ptr_ok(name, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    v = kimi_env_get(name);
    if (!v)
        return (fail(c, ERROR_ENVVAR_NOT_FOUND), 0);
    n = strlen(v);
    if (!buf || cap == 0)
        return (w32_dword)n + 1;
    if (cap <= n)
        return (fail(c, ERROR_INSUFFICIENT_BUFFER), 0);
    if (!kimi_ptr_ok(buf, cap))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    copy_out(buf, cap, v);
    return (w32_dword)n;
}

KIMI_WINAPI char *shim_GetEnvironmentStrings(void)
{
    kimi_w32_ctx *c = CX();
    char **env = kimi_env_table(NULL);
    size_t total = 0;
    int i;
    char *block, *p;

    if (!env)
        return NULL;
    for (i = 0; env[i]; i++)
        total += strlen(env[i]) + 1;
    total += 1;
    block = (char *)kimi_guest_alloc(c, total, 8);
    if (!block)
        return NULL;
    p = block;
    for (i = 0; env[i]; i++) {
        size_t n = strlen(env[i]) + 1;

        memcpy(p, env[i], n);
        p += n;
    }
    *p = '\0';
    return block;
}

KIMI_WINAPI uint16_t *shim_GetEnvironmentStringsW(void)
{
    kimi_w32_ctx *c = CX();
    char **env = kimi_env_table(NULL);
    size_t total = 0, left;
    int i;
    uint16_t *block, *p;

    if (!env)
        return NULL;
    for (i = 0; env[i]; i++)
        total += strlen(env[i]) + 1;
    total += 1;
    block = (uint16_t *)kimi_guest_alloc(c, total * 2, 2);
    if (!block)
        return NULL;
    p = block;
    left = total;
    for (i = 0; env[i]; i++) {
        size_t units = kimi_utf8_to_utf16(env[i], p, left);

        if (units == 0)
            break;
        p += units - 1; /* units includes the terminator */
        left -= units - 1;
    }
    *p = 0;
    return block;
}

KIMI_WINAPI w32_bool shim_FreeEnvironmentStringsA(char *block)
{
    (void)block;
    return 1;
}

KIMI_WINAPI w32_bool shim_FreeEnvironmentStringsW(uint16_t *block)
{
    (void)block;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetACP(void)
{
    return 65001;
}

KIMI_WINAPI w32_dword shim_GetOEMCP(void)
{
    return 65001;
}

KIMI_WINAPI w32_bool shim_GetCPInfo(w32_dword cp, void *info)
{
    (void)cp;
    if (!info || !kimi_ptr_ok(info, 24))
        return 0;
    memset(info, 0, 24);
    *(uint32_t *)((uint8_t *)info + 0) = 4; /* MaxCharSize */
    return 1;
}

KIMI_WINAPI w32_bool shim_IsProcessorFeaturePresent(w32_dword feature)
{
    (void)feature;
    return 0;
}

KIMI_WINAPI void shim_GetSystemInfo(void *si)
{
    uint8_t *p = (uint8_t *)si;

    if (!p || !kimi_ptr_ok(p, 48))
        return;
    memset(p, 0, 48);
    *(uint32_t *)(p + 0) = 9;      /* PROCESSOR_ARCHITECTURE_AMD64 */
    *(uint32_t *)(p + 4) = 0x10000;
    *(uint32_t *)(p + 8) = 0x1000;
    *(void **)(p + 16) = NULL;
    *(uint32_t *)(p + 24) = 1;
    *(uint32_t *)(p + 28) = 0x3F00;
    *(uint32_t *)(p + 32) = 9;
    *(uint32_t *)(p + 36) = 0x10000;
}

KIMI_WINAPI w32_bool shim_GetVersionExA(void *vi)
{
    uint8_t *p = (uint8_t *)vi;

    if (!p || !kimi_ptr_ok(p, 24))
        return fail(CX(), ERROR_INVALID_PARAMETER);
    if (*(uint32_t *)(p + 0) != 276)
        return fail(CX(), ERROR_INVALID_PARAMETER);
    *(uint32_t *)(p + 4) = 10;
    *(uint32_t *)(p + 8) = 0;
    *(uint32_t *)(p + 12) = 19045;
    *(uint32_t *)(p + 16) = 2;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetVersion(void)
{
    return (19045u << 16) | (0u << 8) | 10u;
}

KIMI_WINAPI int32_t shim_MultiByteToWideChar(w32_dword cp, w32_dword flags, const char *in,
                                             int32_t in_len, uint16_t *out, int32_t out_cap)
{
    (void)cp;
    (void)flags;
    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[mb2wc] in=%s in_len=%d out=%p cap=%d\n",
                in ? in : "(null)", (int)in_len, (void *)out, (int)out_cap);
    if (!in || !kimi_ptr_ok(in, 1))
        return 0;
    /* Windows treats cchWideChar < 0 as "the string is NUL terminated and the
     * terminator is part of the conversion", so the returned count includes
     * it.  A positive length converts exactly that many characters and no
     * terminator is counted.  Getting this wrong truncates the last byte of
     * every command line argument - curl.exe's "option --versio" bug. */
    if (in_len < 0) {
        size_t units = kimi_utf8_to_utf16(in, out, out_cap > 0 ? (size_t)out_cap : 0);

        return (int32_t)(units + 1);
    }
    {
        char tmp[4096];
        size_t n = (size_t)in_len < sizeof(tmp) - 1 ? (size_t)in_len : sizeof(tmp) - 1;
        size_t units;

        memcpy(tmp, in, n);
        tmp[n] = '\0';
        units = kimi_utf8_to_utf16(tmp, out, out_cap > 0 ? (size_t)out_cap : 0);
        if (getenv("KIMI_WIN32_IOTRACE"))
            fprintf(stderr, "[mb2wc] wrote units=%u out0=%04x\n",
                    (unsigned)units, out && out_cap > 0 ? out[0] : 0);
        return (int32_t)units;
    }
}

KIMI_WINAPI int32_t shim_WideCharToMultiByte(w32_dword cp, w32_dword flags, const uint16_t *in,
                                             int32_t in_len, char *out, int32_t out_cap,
                                             const char *def_char, void *used_def)
{
    size_t bytes;

    (void)cp;
    (void)flags;
    (void)def_char;
    (void)used_def;
    if (!in || !kimi_ptr_ok(in, 2))
        return 0;
    if (in_len < 0) {
        size_t len = 0;

        while (in[len])
            len++;
        bytes = kimi_utf16_to_utf8(in, len, out, out_cap > 0 ? (size_t)out_cap : 0);
        if (bytes == (size_t)-1)
            return 0;
        if (out) {
            if ((size_t)out_cap <= bytes)
                return 0; /* buffer too small for the terminator */
            out[bytes] = '\0';
        }
        return (int32_t)(bytes + 1);
    }
    bytes = kimi_utf16_to_utf8(in, (size_t)in_len, out,
                               out_cap > 0 ? (size_t)out_cap : 0);
    if (bytes == (size_t)-1)
        return 0;
    if (out && (size_t)out_cap > bytes)
        out[bytes] = '\0';
    return (int32_t)bytes;
}

/* -------------------------------------------------------- synchronisation */

/* Critical sections, SRW locks, condition variables, threads and waits live in
 * win32_sync.c; these entry points are registered there. */

KIMI_WINAPI w32_long shim_InterlockedIncrement(w32_long *p)
{
    return __atomic_add_fetch(p, 1, __ATOMIC_SEQ_CST);
}

KIMI_WINAPI w32_long shim_InterlockedDecrement(w32_long *p)
{
    return __atomic_sub_fetch(p, 1, __ATOMIC_SEQ_CST);
}

KIMI_WINAPI w32_long shim_InterlockedExchange(w32_long *p, w32_long v)
{
    return __atomic_exchange_n(p, v, __ATOMIC_SEQ_CST);
}

KIMI_WINAPI w32_long shim_InterlockedExchangeAdd(w32_long *p, w32_long v)
{
    return __atomic_fetch_add(p, v, __ATOMIC_SEQ_CST);
}

KIMI_WINAPI w32_long shim_InterlockedCompareExchange(w32_long *p, w32_long v, w32_long cmp)
{
    __atomic_compare_exchange_n(p, &cmp, v, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    return cmp;
}

KIMI_WINAPI void *shim_EncodePointer(void *p)
{
    return p;
}

KIMI_WINAPI void *shim_DecodePointer(void *p)
{
    return p;
}

KIMI_WINAPI w32_dword shim_TlsAlloc(void)
{
    int index = kimi_tls_alloc();

    return index < 0 ? 0xFFFFFFFFu : (w32_dword)index;
}

KIMI_WINAPI w32_bool shim_TlsFree(w32_dword idx)
{
    if (idx >= 64)
        return 0;
    kimi_tls_free((int)idx);
    return 1;
}

KIMI_WINAPI void *shim_TlsGetValue(w32_dword idx)
{
    if (idx >= 64)
        return NULL;
    return kimi_tls_get((int)idx);
}

KIMI_WINAPI w32_bool shim_TlsSetValue(w32_dword idx, void *val)
{
    if (idx >= 64)
        return 0;
    return (w32_bool)kimi_tls_set((int)idx, val);
}

KIMI_WINAPI void *shim_SetUnhandledExceptionFilter(void *fn)
{
    void *old = g_unhandled_filter;

    g_unhandled_filter = fn;
    return old;
}

KIMI_WINAPI w32_long shim_UnhandledExceptionFilter(void *info)
{
    (void)info;
    return 1; /* EXCEPTION_EXECUTE_HANDLER */
}

KIMI_WINAPI void shim_RaiseException(w32_dword code, w32_dword flags, w32_dword nargs,
                                     const void *args)
{
    kimi_w32_ctx *c = CX();

    (void)flags;
    (void)nargs;
    (void)args;
    kimi_dbg("guest raised exception 0x%08x\n", code);
    kimi_exit_guest(c, (uint32_t)(code & 0xFF));
}

/* ---------------------------------------------------- page protection */

KIMI_WINAPI w32_bool shim_VirtualProtect(void *addr, w32_size size, w32_dword prot,
                                        w32_dword *old)
{
    kimi_w32_ctx *c = CX();
    uintptr_t base;
    size_t len;
    int host_prot;
    uint64_t rbase = 0, rlen = 0;

    if (!addr || size == 0)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    base = (uintptr_t)addr & ~(uintptr_t)0xFFF;
    len = (((uintptr_t)addr + size + 0xFFF) & ~(uintptr_t)0xFFF) - base;
    if (!kimi_region_query((uint64_t)base, &rbase, &rlen) || base < rbase ||
        base + len > rbase + rlen)
        return (fail(c, ERROR_INVALID_ADDRESS), 0);
    if (prot & 0x100 /* PAGE_GUARD */)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    host_prot = PROT_READ;
    if (prot & (0x04 | 0x40 | 0x80)) /* PAGE_READWRITE / _EXECUTE_READWRITE / _EXECUTE_WRITECOPY */
        host_prot = PROT_READ | PROT_WRITE;
    if (prot & (0x02 | 0x20 | 0x40 | 0x80)) /* PAGE_READONLY, _EXECUTE_READ, ... */
        host_prot = PROT_READ;
    if (prot & (0x10 | 0x20 | 0x40 | 0x80)) /* any execute flavour */
        host_prot |= PROT_EXEC;
    if (prot & 0x01) /* PAGE_NOACCESS */
        host_prot = PROT_NONE;
    if (mprotect((void *)base, len, host_prot) != 0)
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    if (old && kimi_ptr_ok(old, 4))
        *old = 0x04; /* PAGE_READWRITE: the only thing guests check */
    return 1;
}

/* MEMORY_BASIC_INFORMATION on x86_64 is 48 bytes. */
KIMI_WINAPI w32_size shim_VirtualQuery(const void *addr, void *info, w32_size len)
{
    kimi_w32_ctx *c = CX();
    uint64_t rbase = 0, rlen = 0;
    uint8_t *out = (uint8_t *)info;
    uintptr_t a = (uintptr_t)addr;

    if (len < 48 || !info || !kimi_ptr_ok(info, len))
        return (fail(c, ERROR_INVALID_PARAMETER), 0);
    memset(out, 0, 48);
    if (!kimi_region_query((uint64_t)a, &rbase, &rlen)) {
        /* Anything outside our registry is unmapped guest memory. */
        *(uint64_t *)(out + 0x00) = a & ~(uintptr_t)0xFFF;
        *(uint64_t *)(out + 0x08) = 0;
        *(uint32_t *)(out + 0x10) = 0;
        *(uint64_t *)(out + 0x18) = 0;
        *(uint32_t *)(out + 0x20) = 0x10000; /* MEM_FREE */
        *(uint32_t *)(out + 0x24) = 0x01;    /* PAGE_NOACCESS */
        *(uint32_t *)(out + 0x28) = 0;
        return 48;
    }
    *(uint64_t *)(out + 0x00) = a & ~(uintptr_t)0xFFF;
    *(uint64_t *)(out + 0x08) = rbase;
    *(uint32_t *)(out + 0x10) = 0x04; /* PAGE_READWRITE */
    *(uint64_t *)(out + 0x18) = rlen;
    *(uint32_t *)(out + 0x20) = 0x1000; /* MEM_COMMIT */
    *(uint32_t *)(out + 0x24) = 0x04;   /* PAGE_READWRITE */
    *(uint32_t *)(out + 0x28) = 0x20000; /* MEM_PRIVATE */
    return 48;
}

/* --------------------------------------------------------- strings */

KIMI_WINAPI w32_dword shim_lstrlenA(const char *s)
{
    return s ? (w32_dword)strlen(s) : 0;
}

KIMI_WINAPI w32_dword shim_lstrlenW(const uint16_t *s)
{
    w32_dword n = 0;

    if (!s)
        return 0;
    while (s[n])
        n++;
    return n;
}

KIMI_WINAPI char *shim_lstrcpyA(char *dst, const char *src)
{
    return strcpy(dst, src);
}

KIMI_WINAPI int32_t shim_lstrcmpA(const char *a, const char *b)
{
    return strcmp(a, b);
}

KIMI_WINAPI int32_t shim_lstrcmpiA(const char *a, const char *b)
{
    return strcasecmp(a, b);
}

KIMI_WINAPI w32_bool shim_IsDBCSLeadByteEx(w32_dword cp, uint8_t ch)
{
    (void)cp;
    (void)ch;
    return 0; /* UTF-8 has no lead-byte ranges msvcrt needs to know about */
}

/* --------------------------------------------------------- console */

KIMI_WINAPI w32_bool shim_GetConsoleMode(w32_handle h, w32_dword *mode)
{
    kimi_w32_ctx *c = CX();

    if (!is_std_handle(h)) {
        int console = 0;

        if (!handle_stream(c, h, &console) || !console)
            return (fail(c, ERROR_INVALID_HANDLE), 0);
    }
    /* The host hands the guest a pipe or a file for a redirected standard
       input, so it is not a console handle and GetConsoleMode has to say so
       (otherwise programs take the console-event path for piped input). */
    if (h == c->std_in && !isatty(fileno(stdin)))
        return (fail(c, ERROR_INVALID_HANDLE), 0);
    if (mode && kimi_ptr_ok(mode, 4)) {
        /* Report what we can honour: VT processing on output, and the input
           modes the terminal shims implement. */
        if (h == c->std_in)
            *mode = kimi_console_mode_in();
        else
            *mode = kimi_console_mode_out();
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleMode(w32_handle h, w32_dword mode)
{
    kimi_w32_ctx *c = CX();

    if (!is_std_handle(h))
        return (fail(c, ERROR_INVALID_HANDLE), 0);
    if (h == c->std_in)
        kimi_console_set_mode_in(mode);
    else
        kimi_console_set_mode_out(mode);
    return 1;
}

KIMI_WINAPI w32_dword shim_GetConsoleOutputCP(void)
{
    return 65001;
}

KIMI_WINAPI w32_bool shim_SetConsoleOutputCP(w32_dword cp)
{
    (void)cp;
    return 1;
}

/* ------------------------------------------------------------ attach */

void kimi_kernel32_attach(kimi_w32_ctx *c)
{
    find_reset();
    if (!c->process_heap)
        c->process_heap = g_next_heap++;
    if (!c->std_in)
        c->std_in = W32_STD_INPUT_HANDLE;
    if (!c->std_out)
        c->std_out = W32_STD_OUTPUT_HANDLE;
    if (!c->std_err)
        c->std_err = W32_STD_ERROR_HANDLE;
    if (!c->qpc_freq)
        c->qpc_freq = 1000000000ll;
    if (!c->start_ms)
        c->start_ms = kimi_now_ns() / 1000000ll;
}
