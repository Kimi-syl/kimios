/* win32_compat_kernel.c - the kernel32 surface busybox-w32 needs to start.
 *
 * busybox probes a lot of Windows before it prints anything: it reads the
 * drive mask, asks for the console size and title, walks volumes, queries
 * free space, and enumerates processes.  Almost none of that is essential to
 * computing a result - but all of it must answer coherently, because a tool
 * that cannot size its terminal falls back to 80 columns, and a tool that
 * cannot answer GetLogicalDrives skips the filesystem entirely.
 *
 * Three groups live here:
 *   1. console reporting - a virtual 80x25 colour console that is really the
 *      process' stdout stream, so `ls` paginates and `clear` behaves.
 *   2. volume/system information - Z: (and C:) resolve to the Android files
 *      root through kimi_host_path(), so the answers come from statvfs/stat.
 *   3. process and thread queries - one process (this guest) and one thread,
 *      which is the truth: the layer runs one guest at a time.
 *
 * Points that deliberately do not pretend:
 *   CreateProcessA/CreateRemoteThread return FALSE with
 *   ERROR_CALL_NOT_IMPLEMENTED: the layer serialises guests behind a mutex and
 *   has one address space, so fabricating a child handle would only move the
 *   failure to the first WaitForSingleObject.
 *   ReadDirectoryChangesW fails with ERROR_INVALID_FUNCTION for the same
 *   reason - there is no change-notification queue to deliver.
 *   SetSystemTime fails with ERROR_PRIVILEGE_NOT_HELD: nothing in this
 *   environment may set the clock.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <poll.h>
#include <pthread.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_SUCCESS              0
#define KERROR_INVALID_FUNCTION     1
#define KERROR_FILE_NOT_FOUND       2
#define KERROR_PATH_NOT_FOUND       3
#define KERROR_ACCESS_DENIED        5
#define KERROR_INVALID_HANDLE       6
#define KERROR_NOT_ENOUGH_MEMORY    8
#define KERROR_NO_MORE_FILES        18
#define KERROR_WRITE_PROTECT        19
#define KERROR_NOT_SUPPORTED        50
#define KERROR_INVALID_PARAMETER    87
#define KERROR_BROKEN_PIPE          109
#define KERROR_CALL_NOT_IMPLEMENTED 120
#define KERROR_INSUFFICIENT_BUFFER  122
#define KERROR_PRIVILEGE_NOT_HELD   1314
#define KERROR_ALREADY_EXISTS       183
#define KERROR_ENVVAR_NOT_FOUND     203
#define KERROR_SEM_TIMEOUT          121
#define KERROR_PIPE_BUSY            231

#define INVALID_HANDLE_VALUE ((w32_handle)(uintptr_t)-1)
#define CURRENT_PROCESS      ((w32_handle)(uintptr_t)-1)

/* Windows console geometry: the layer is line oriented, so report the VT100
 * default the guest would find on a serial console. */
#define CON_COLS 80
#define CON_ROWS 25
#define CON_ATTR 0x0007 /* grey on black */

static kimi_w32_ctx *EX(void)
{
    return kimi_ctx();
}

static w32_bool ok(void)
{
    return 1;
}

static w32_bool fail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

static const char *base_name(const char *path)
{
    const char *slash;

    if (!path)
        return "";
    slash = strrchr(path, '/');
    return slash ? slash + 1 : path;
}

/* ------------------------------------------------------------- life cycle */

/* Anonymous console screen buffers.  Handles are not pointers (they carry the
 * 0x7FFE prefix) and every console entry point treats them alike; this only
 * exists so that CreateConsoleScreenBuffer + SetConsoleActiveScreenBuffer
 * round-trips for curses-style tools. */
static unsigned g_console_next;

static w32_handle console_new(void)
{
    return (w32_handle)(0x7FFE0000u + ++g_console_next);
}

KIMI_WINAPI w32_handle shim_CreateConsoleScreenBuffer(w32_dword access,
                                                      w32_dword share,
                                                      const void *sa,
                                                      w32_dword flags,
                                                      const void *reserved)
{
    (void)access;
    (void)share;
    (void)sa;
    (void)flags;
    (void)reserved;
    return console_new();
}

KIMI_WINAPI w32_bool shim_SetConsoleActiveScreenBuffer(w32_handle h)
{
    (void)h;
    return ok();
}

KIMI_WINAPI w32_dword shim_GetConsoleTitleA(char *buf, w32_dword cap)
{
    static const char title[] = "KimiOS console";
    size_t n = sizeof(title) - 1;

    if (!buf || cap == 0)
        return 0;
    if (!kimi_ptr_ok(buf, cap))
        return 0;
    if (n > cap - 1)
        n = cap - 1;
    memcpy(buf, title, n);
    buf[n] = '\0';
    return (w32_dword)n;
}

KIMI_WINAPI w32_bool shim_SetConsoleScreenBufferSize(w32_handle h, w32_dword size)
{
    (void)h;
    (void)size;
    return ok();
}

KIMI_WINAPI w32_bool shim_SetConsoleCP(w32_dword cp)
{
    (void)cp;
    return ok();
}

KIMI_WINAPI w32_bool shim_FillConsoleOutputAttribute(w32_handle h,
                                                     w32_word attr,
                                                     w32_dword count,
                                                     w32_dword coord,
                                                     w32_dword *written)
{
    (void)h;
    (void)attr;
    (void)coord;
    if (written && kimi_ptr_ok(written, 4))
        *written = count;
    return ok();
}

KIMI_WINAPI w32_bool shim_FillConsoleOutputCharacterA(w32_handle h,
                                                      char ch,
                                                      w32_dword count,
                                                      w32_dword coord,
                                                      w32_dword *written)
{
    kimi_w32_ctx *c = EX();
    char tmp[128];

    (void)h;
    (void)coord;
    if (written && kimi_ptr_ok(written, 4))
        *written = count;
    if (!c || count == 0)
        return ok();
    /* Filling the console is only ever observable on a terminal; emit the
     * character so `clear`/progress-code actually moves the cursor. */
    memset(tmp, ch, sizeof(tmp));
    while (count > 0) {
        w32_dword chunk = count > sizeof(tmp) ? (w32_dword)sizeof(tmp) : count;

        if (kimi_stream_write(c, kimi_iob_ptr(c, 1), tmp, chunk) != 0)
            break;
        count -= chunk;
    }
    return ok();
}

/* ------------------------------------------------------- environment block */

KIMI_WINAPI w32_bool shim_SetEnvironmentVariableA(const char *name,
                                                  const char *value)
{
    kimi_w32_ctx *c = EX();
    char kv[2048];

    if (!name || !*name)
        return fail(c, KERROR_INVALID_PARAMETER);
    /* An "=X:" style name is the undocumented per-drive cwd entry. */
    if (name[0] == '=')
        return ok();
    if (!value) {
        if (kimi_env_put(name) != 0)
            return fail(c, KERROR_NOT_ENOUGH_MEMORY);
        return ok();
    }
    if (snprintf(kv, sizeof(kv), "%s=%s", name, value) >= (int)sizeof(kv))
        return fail(c, KERROR_INVALID_PARAMETER);
    if (kimi_env_put(kv) != 0)
        return fail(c, KERROR_NOT_ENOUGH_MEMORY);
    return ok();
}

/* ---------------------------------------------------------- system queries */

KIMI_WINAPI w32_dword shim_GetLogicalDrives(void)
{
    /* Z: is the Android files root, C: is accepted as an alias by
     * kimi_host_path().  Everything else would stat directories that do not
     * exist, so the mask names exactly those two. */
    return (1u << ('C' - 'A')) | (1u << ('Z' - 'A'));
}

KIMI_WINAPI w32_bool shim_GetProcessAffinityMask(w32_handle h, w32_size *proc,
                                                 w32_size *sys)
{
    kimi_w32_ctx *c = EX();

    if (h != CURRENT_PROCESS)
        return fail(c, KERROR_INVALID_HANDLE);
    if (proc && kimi_ptr_ok(proc, 8))
        *proc = 1;
    if (sys && kimi_ptr_ok(sys, 8))
        *sys = 1;
    return ok();
}

KIMI_WINAPI w32_bool shim_IsWow64Process(w32_handle h, int32_t *result)
{
    kimi_w32_ctx *c = EX();

    if (h != CURRENT_PROCESS)
        return fail(c, KERROR_INVALID_HANDLE);
    if (result && kimi_ptr_ok(result, 4))
        *result = 0;
    return ok();
}

KIMI_WINAPI w32_bool shim_IsValidCodePage(w32_dword cp)
{
    switch (cp) {
    case 0:
    case 437:
    case 850:
    case 852:
    case 866:
    case 874:
    case 932:
    case 936:
    case 949:
    case 950:
    case 1250:
    case 1251:
    case 1252:
    case 1253:
    case 1254:
    case 1255:
    case 1256:
    case 1257:
    case 1258:
    case 65000:
    case 65001:
        return 1;
    default:
        return 0;
    }
}

KIMI_WINAPI w32_bool shim_SetHandleInformation(w32_handle h, w32_dword mask,
                                               w32_dword flags)
{
    (void)h;
    (void)mask;
    (void)flags;
    /* Handles are process-local pointers here; none are inheritable, and the
     * guest is free to believe whatever it asked for. */
    return ok();
}

KIMI_WINAPI w32_bool shim_SetSystemTime(const void *st)
{
    (void)st;
    return fail(EX(), KERROR_PRIVILEGE_NOT_HELD);
}

/* ------------------------------------------------------------- attributes */

KIMI_WINAPI w32_bool shim_SetFileAttributesA(const char *path, w32_dword attr)
{
    kimi_w32_ctx *c = EX();
    char host[1024];
    struct stat st;

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0)
        return fail(c, KERROR_INVALID_PARAMETER);
    if (stat(host, &st) != 0)
        return fail(c, KERROR_FILE_NOT_FOUND);
    if (attr & 0x00000001 /* FILE_ATTRIBUTE_READONLY */) {
        if (chmod(host, st.st_mode & ~0222) != 0 && errno != EPERM)
            return fail(c, KERROR_ACCESS_DENIED);
    } else {
        if (chmod(host, st.st_mode | 0200) != 0)
            return fail(c, KERROR_ACCESS_DENIED);
    }
    return ok();
}

/* ---------------------------------------------------------------- volumes */

#define VOLUME_GUID "\\\\?\\Volume{6b696d69-6d69-6f73-0000-000000000000}\\"
#define VOLUME_GUID_LEN (sizeof(VOLUME_GUID) - 1)

/* FindFirstVolumeA hands out a handle that remembers only which find this is;
 * there is exactly one volume, so FindNextVolumeA finishes immediately. */
static w32_handle g_vol_find[8];

static int vol_find_slot(w32_handle h)
{
    size_t i;

    for (i = 0; i < sizeof(g_vol_find) / sizeof(g_vol_find[0]); i++) {
        if (g_vol_find[i] == h && h != 0)
            return (int)i;
    }
    return -1;
}

KIMI_WINAPI w32_handle shim_FindFirstVolumeA(char *buf, w32_dword cap)
{
    kimi_w32_ctx *c = EX();
    size_t i;

    if (!buf || cap < VOLUME_GUID_LEN + 1 || !kimi_ptr_ok(buf, cap)) {
        fail(c, KERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    memcpy(buf, VOLUME_GUID, VOLUME_GUID_LEN + 1);
    for (i = 0; i < sizeof(g_vol_find) / sizeof(g_vol_find[0]); i++) {
        if (!g_vol_find[i]) {
            g_vol_find[i] = (w32_handle)(0x7FFD0000u + (w32_dword)i + 1);
            return g_vol_find[i];
        }
    }
    return INVALID_HANDLE_VALUE;
}

KIMI_WINAPI w32_bool shim_FindNextVolumeA(w32_handle h, char *buf, w32_dword cap)
{
    kimi_w32_ctx *c = EX();

    (void)buf;
    (void)cap;
    if (vol_find_slot(h) < 0)
        return fail(c, KERROR_INVALID_HANDLE);
    return fail(c, KERROR_NO_MORE_FILES);
}

KIMI_WINAPI w32_bool shim_FindVolumeClose(w32_handle h)
{
    int slot = vol_find_slot(h);

    if (slot < 0)
        return fail(EX(), KERROR_INVALID_HANDLE);
    g_vol_find[slot] = 0;
    return ok();
}

KIMI_WINAPI w32_handle shim_FindFirstVolumeW(uint16_t *buf, w32_dword cap)
{
    char narrow[128];
    w32_handle h = shim_FindFirstVolumeA(narrow, sizeof(narrow));
    size_t units;

    if (!buf || !kimi_ptr_ok(buf, (size_t)cap * 2)) {
        shim_FindVolumeClose(h);
        return INVALID_HANDLE_VALUE;
    }
    units = kimi_utf8_to_utf16(narrow, buf, cap);
    if (units == 0 || units >= cap) {
        shim_FindVolumeClose(h);
        return INVALID_HANDLE_VALUE;
    }
    buf[units] = 0;
    return h;
}

KIMI_WINAPI w32_bool shim_FindNextVolumeW(w32_handle h, uint16_t *buf,
                                          w32_dword cap)
{
    (void)buf;
    (void)cap;
    return shim_FindNextVolumeA(h, NULL, 0);
}

KIMI_WINAPI w32_bool shim_GetVolumeInformationA(const char *root, char *name,
                                                w32_dword namecap,
                                                w32_dword *serial,
                                                w32_dword *maxcomp,
                                                w32_dword *flags,
                                                char *fsname,
                                                w32_dword fscap)
{
    kimi_w32_ctx *c = EX();

    (void)root;
    if (name && namecap && kimi_ptr_ok(name, namecap))
        name[0] = '\0'; /* anonymous volume: never matches a real drive name */
    if (serial && kimi_ptr_ok(serial, 4))
        *serial = 0x4B494D49u; /* "KIMI" */
    if (maxcomp && kimi_ptr_ok(maxcomp, 4))
        *maxcomp = 255;
    if (flags && kimi_ptr_ok(flags, 4))
        *flags = 0x00000001u | 0x00000002u | 0x00000004u; /* case search,
                                                          * case preserved,
                                                          * unicode on disk */
    if (fsname && fscap && kimi_ptr_ok(fsname, fscap))
        snprintf(fsname, fscap, "KIMIOS");
    kimi_set_last_error(c, KERROR_SUCCESS);
    return ok();
}

KIMI_WINAPI w32_bool shim_GetVolumeInformationW(const uint16_t *root,
                                                uint16_t *name, w32_dword namecap,
                                                w32_dword *serial,
                                                w32_dword *maxcomp,
                                                w32_dword *flags,
                                                uint16_t *fsname, w32_dword fscap)
{
    char nbuf[2] = {0, 0};
    char fbuf[16];
    w32_bool rc;

    rc = shim_GetVolumeInformationA(root ? "Z:\\" : NULL, nbuf, sizeof(nbuf),
                                    serial, maxcomp, flags, fbuf, sizeof(fbuf));
    if (name && namecap && kimi_ptr_ok(name, (size_t)namecap * 2))
        name[0] = 0;
    if (fsname && fscap && kimi_ptr_ok(fsname, (size_t)fscap * 2)) {
        size_t units = kimi_utf8_to_utf16(fbuf, fsname, fscap);

        if (units < fscap)
            fsname[units] = 0;
        else
            fsname[0] = 0;
    }
    return rc;
}

KIMI_WINAPI w32_bool shim_GetVolumeNameForVolumeMountPointA(const char *mnt,
                                                            char *buf,
                                                            w32_dword cap)
{
    kimi_w32_ctx *c = EX();

    (void)mnt;
    if (!buf || cap < VOLUME_GUID_LEN + 1 || !kimi_ptr_ok(buf, cap))
        return fail(c, KERROR_INVALID_PARAMETER);
    memcpy(buf, VOLUME_GUID, VOLUME_GUID_LEN + 1);
    return ok();
}

KIMI_WINAPI w32_bool shim_GetVolumeNameForVolumeMountPointW(const uint16_t *mnt,
                                                            uint16_t *buf,
                                                            w32_dword cap)
{
    size_t units;

    (void)mnt;
    if (!buf || cap < VOLUME_GUID_LEN + 1 || !kimi_ptr_ok(buf, (size_t)cap * 2))
        return fail(EX(), KERROR_INVALID_PARAMETER);
    units = kimi_utf8_to_utf16(VOLUME_GUID, buf, cap);
    if (units >= cap)
        return fail(EX(), KERROR_INSUFFICIENT_BUFFER);
    buf[units] = 0;
    return ok();
}

KIMI_WINAPI w32_bool shim_GetVolumePathNamesForVolumeNameA(const char *volume,
                                                           char *buf,
                                                           w32_dword cap,
                                                           w32_dword *needed)
{
    kimi_w32_ctx *c = EX();
    /* "C:\\\0Z:\\\0\0" */
    static const char names[] = "C:\\\0Z:\\\0";
    size_t total = sizeof(names) + 1;

    (void)volume;
    if (!buf || cap < total) {
        if (needed && kimi_ptr_ok(needed, 4))
            *needed = (w32_dword)total;
        return fail(c, KERROR_INSUFFICIENT_BUFFER);
    }
    if (!kimi_ptr_ok(buf, total))
        return fail(c, KERROR_INVALID_PARAMETER);
    memcpy(buf, names, sizeof(names));
    buf[sizeof(names)] = '\0';
    if (needed && kimi_ptr_ok(needed, 4))
        *needed = (w32_dword)total;
    return ok();
}

KIMI_WINAPI w32_bool shim_GetVolumePathNamesForVolumeNameW(const uint16_t *volume,
                                                           uint16_t *buf,
                                                           w32_dword cap,
                                                           w32_dword *needed)
{
    kimi_w32_ctx *c = EX();
    static const uint16_t names[] = {'C', ':', '\\', 0, 'Z', ':', '\\', 0, 0};
    size_t total = sizeof(names) / sizeof(names[0]);

    (void)volume;
    if (!buf || cap < total) {
        if (needed && kimi_ptr_ok(needed, 4))
            *needed = (w32_dword)total;
        return fail(c, KERROR_INSUFFICIENT_BUFFER);
    }
    if (!kimi_ptr_ok(buf, total * 2))
        return fail(c, KERROR_INVALID_PARAMETER);
    memcpy(buf, names, total * 2);
    if (needed && kimi_ptr_ok(needed, 4))
        *needed = (w32_dword)total;
    return ok();
}

KIMI_WINAPI w32_dword shim_GetCompressedFileSizeA(const char *path,
                                                  w32_dword *high)
{
    kimi_w32_ctx *c = EX();
    char host[1024];
    struct stat st;

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0) {
        fail(c, KERROR_INVALID_PARAMETER);
        return (w32_dword)-1;
    }
    if (stat(host, &st) != 0) {
        fail(c, KERROR_FILE_NOT_FOUND);
        return (w32_dword)-1;
    }
    if (high && kimi_ptr_ok(high, 4))
        *high = (w32_dword)((uint64_t)st.st_size >> 32);
    return (w32_dword)((uint64_t)st.st_size & 0xFFFFFFFFu);
}

KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceExA(const char *dir,
                                              uint64_t *free_avail,
                                              uint64_t *total,
                                              uint64_t *total_free)
{
    kimi_w32_ctx *c = EX();
    char host[1024];
    struct statvfs vfs;

    if (!dir || kimi_host_path(dir, host, sizeof(host)) != 0)
        return fail(c, KERROR_INVALID_PARAMETER);
    if (statvfs(host, &vfs) != 0)
        return fail(c, KERROR_FILE_NOT_FOUND);
    if (free_avail && kimi_ptr_ok(free_avail, 8))
        *free_avail = (uint64_t)vfs.f_bavail * vfs.f_frsize;
    if (total && kimi_ptr_ok(total, 8))
        *total = (uint64_t)vfs.f_blocks * vfs.f_frsize;
    if (total_free && kimi_ptr_ok(total_free, 8))
        *total_free = (uint64_t)vfs.f_bfree * vfs.f_frsize;
    return ok();
}

/* ------------------------------------------------------------------ pipes */

/* A pipe handle is a kimi_file stream like any other, so ReadFile/WriteFile,
 * _get_osfhandle and _fdopen all keep working on it.  Unbuffered FILE* keeps
 * pipe semantics (no data stuck in a stdio buffer while a reader waits). */
KIMI_WINAPI w32_bool shim_CreatePipe(w32_handle *read_h, w32_handle *write_h,
                                     const void *sa, w32_dword size)
{
    kimi_w32_ctx *c = EX();
    int fds[2];
    FILE *rf;
    FILE *wf;
    kimi_file *r;
    kimi_file *w;

    (void)sa;
    (void)size;
    if (!c || !read_h || !write_h || !kimi_ptr_ok(read_h, 8) ||
        !kimi_ptr_ok(write_h, 8))
        return fail(c, KERROR_INVALID_PARAMETER);
    if (pipe(fds) != 0)
        return fail(c, KERROR_NOT_ENOUGH_MEMORY);
    rf = fdopen(fds[0], "rb");
    wf = fdopen(fds[1], "wb");
    if (!rf || !wf) {
        if (rf)
            fclose(rf);
        else
            close(fds[0]);
        if (wf)
            fclose(wf);
        else
            close(fds[1]);
        return fail(c, KERROR_NOT_ENOUGH_MEMORY);
    }
    setvbuf(rf, NULL, _IONBF, 0);
    setvbuf(wf, NULL, _IONBF, 0);
    r = kimi_stream_new(c, rf, KIMI_FILE_DISK);
    w = kimi_stream_new(c, wf, KIMI_FILE_DISK);
    if (!r || !w) {
        if (r)
            kimi_stream_close(c, r);
        if (w)
            kimi_stream_close(c, w);
        return fail(c, KERROR_NOT_ENOUGH_MEMORY);
    }
    *read_h = (w32_handle)(uintptr_t)r;
    *write_h = (w32_handle)(uintptr_t)w;
    return ok();
}

/* ------------------------------------------------------------------ files */

KIMI_WINAPI w32_bool shim_MoveFileExA(const char *from, const char *to,
                                      w32_dword flags)
{
    kimi_w32_ctx *c = EX();
    char hfrom[1024];
    char hto[1024];
    struct stat st;

    if (!from || !to || kimi_host_path(from, hfrom, sizeof(hfrom)) != 0 ||
        kimi_host_path(to, hto, sizeof(hto)) != 0)
        return fail(c, KERROR_INVALID_PARAMETER);
    if (stat(hto, &st) == 0 && !(flags & 0x00000001u /* REPLACE_EXISTING */))
        return fail(c, KERROR_ALREADY_EXISTS);
    if (rename(hfrom, hto) == 0)
        return ok();
    if (errno == EXDEV) {
        /* Cross-device: copy through a private buffer then unlink. */
        FILE *in = fopen(hfrom, "rb");
        FILE *out;
        char buf[64 * 1024];
        size_t n;
        int wrote = 1;

        if (!in)
            return fail(c, KERROR_FILE_NOT_FOUND);
        out = fopen(hto, "wb");
        if (!out) {
            fclose(in);
            return fail(c, KERROR_ACCESS_DENIED);
        }
        while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
            if (fwrite(buf, 1, n, out) != n) {
                wrote = 0;
                break;
            }
        }
        fclose(in);
        if (fclose(out) != 0)
            wrote = 0;
        if (!wrote) {
            unlink(hto);
            return fail(c, KERROR_ACCESS_DENIED);
        }
        unlink(hfrom);
        return ok();
    }
    if (errno == ENOENT) {
        struct stat sfrom;

        return fail(c, stat(hfrom, &sfrom) == 0 ? KERROR_ACCESS_DENIED
                                                : KERROR_FILE_NOT_FOUND);
    }
    return fail(c, KERROR_ACCESS_DENIED);
}

KIMI_WINAPI w32_bool shim_LockFileEx(w32_handle h, w32_dword flags,
                                     w32_dword reserved, w32_dword low,
                                     w32_dword high, void *ov)
{
    (void)h;
    (void)flags;
    (void)reserved;
    (void)low;
    (void)high;
    (void)ov;
    /* The layer runs one guest at a time behind g_run_lock, so byte-range
     * locks cannot observe contention.  Reporting success is accurate for
     * every caller that uses them for advisory serialisation. */
    return ok();
}

KIMI_WINAPI w32_bool shim_ReadDirectoryChangesW(w32_handle h, void *buf,
                                                w32_dword len, w32_bool subtree,
                                                w32_dword filter,
                                                w32_dword *returned,
                                                void *ov, void *routine,
                                                void *param)
{
    (void)h;
    (void)buf;
    (void)len;
    (void)subtree;
    (void)filter;
    (void)ov;
    (void)routine;
    (void)param;
    if (returned && kimi_ptr_ok(returned, 4))
        *returned = 0;
    return fail(EX(), KERROR_INVALID_FUNCTION);
}

KIMI_WINAPI w32_bool shim_ReadProcessMemory(w32_handle h, const void *addr,
                                            void *buf, w32_size size,
                                            w32_size *read)
{
    kimi_w32_ctx *c = EX();

    if (h != CURRENT_PROCESS || !addr || !buf)
        return fail(c, KERROR_INVALID_HANDLE);
    if (!kimi_ptr_ok(addr, (size_t)size) || !kimi_ptr_ok(buf, (size_t)size))
        return fail(c, KERROR_INVALID_PARAMETER);
    memcpy(buf, addr, (size_t)size);
    if (read && kimi_ptr_ok(read, 8))
        *read = size;
    return ok();
}

/* ---------------------------------------------------------------- devices */

KIMI_WINAPI w32_bool shim_DeviceIoControl(w32_handle h, w32_dword code,
                                          const void *in, w32_dword inlen,
                                          void *out, w32_dword outlen,
                                          w32_dword *returned, void *ov)
{
    (void)h;
    (void)code;
    (void)in;
    (void)inlen;
    (void)out;
    (void)outlen;
    (void)ov;
    if (returned && kimi_ptr_ok(returned, 4))
        *returned = 0;
    return fail(EX(), KERROR_INVALID_FUNCTION);
}

/* ------------------------------------------------------- process creation */

KIMI_WINAPI w32_bool shim_CreateProcessA(const char *app, char *cmdline,
                                         const void *pa, const void *ta,
                                         w32_bool inherit, w32_dword flags,
                                         const void *env, const char *cwd,
                                         const void *si, void *pi)
{
    static uint16_t app_w[1024];
    static uint16_t cmd_w[4096];
    static uint16_t cwd_w[1024];
    static uint16_t env_w[8192];

    (void)pa;
    (void)ta;
    if (app) {
        kimi_utf8_to_utf16(app, app_w, 1024);
        app_w[1023] = 0;
    } else {
        app_w[0] = 0;
    }
    if (cmdline) {
        kimi_utf8_to_utf16(cmdline, cmd_w, 4096);
        cmd_w[4095] = 0;
    } else {
        cmd_w[0] = 0;
    }
    if (cwd) {
        kimi_utf8_to_utf16(cwd, cwd_w, 1024);
        cwd_w[1023] = 0;
    } else {
        cwd_w[0] = 0;
    }
    env_w[0] = 0;
    if (env) {
        const char *src = (const char *)env;
        size_t out = 0;

        /* lpEnvironment is a NUL-separated ANSI block terminated by an empty
         * string; widen it into a local UTF-16 copy. */
        while (*src && out + 1100 < 8190) {
            size_t n = 0;

            while (src[n] && n < 1023) {
                unsigned char ch = (unsigned char)src[n];

                env_w[out + n] = ch < 0x80 ? ch : '?';
                n++;
            }
            out += n + 1;
            env_w[out - 1] = 0;
            src += n;
            if (*src)
                src++;
        }
        env_w[out] = 0;
        if (out + 1 < 8192)
            env_w[out + 1] = 0;
    }
    return kimi_create_process_w(app_w, cmd_w, inherit, flags,
                                 env ? env_w : NULL, cwd_w, si, pi);
}
KIMI_WINAPI w32_handle shim_CreateRemoteThread(w32_handle proc, const void *sa,
                                               w32_size stack, void *start,
                                               void *param, w32_dword flags,
                                               w32_dword *tid)
{
    (void)proc;
    (void)sa;
    (void)stack;
    (void)start;
    (void)param;
    (void)flags;
    if (tid && kimi_ptr_ok(tid, 4))
        *tid = 0;
    kimi_set_last_error(EX(), KERROR_CALL_NOT_IMPLEMENTED);
    return (w32_handle)0;
}

/* ----------------------------------------------------------- named pipes
 * The guest has one process at a time, so a "named" pipe only has to
 * rendezvous inside this process: CreateNamedPipeA publishes a socketpair
 * under the pipe name, and CreateFileA("\\\\.\\pipe\\NAME") takes the other
 * end.  ConnectNamedPipe blocks until the client opens (notified over a
 * helper pipe).  Data then flows through the same kimi_file stream handles
 * CreatePipe uses, so ReadFile/WriteFile/PeekNamedPipe/CloseHandle need no
 * special cases.
 */
#define KIMI_NP_MAX 8
#define KIMI_NP_NAME_MAX 128

typedef struct {
    int used;
    int connected;
    char name[KIMI_NP_NAME_MAX];
    int cli_fd;
    int notify_r;
    int notify_w;
    kimi_file *srv_kf;
} kimi_named_pipe;

static kimi_named_pipe g_np[KIMI_NP_MAX];
static pthread_mutex_t g_np_mu = PTHREAD_MUTEX_INITIALIZER;

int kimi_named_pipe_is_name(const char *name)
{
    if (!name)
        return 0;
    return strncmp(name, "\\\\?\\pipe\\", 9) == 0 ||
           strncmp(name, "\\\\.\\pipe\\", 9) == 0 ||
           strncmp(name, "//./pipe/", 9) == 0 ||
           strncmp(name, "/pipe/", 6) == 0;
}

static void np_name_of(const char *name, char *out, size_t cap)
{
    const char *p = name;
    const char *base;
    size_t i = 0;

    /* Skip a device prefix, then keep only the final path element; Windows
     * treats "\\.\pipe\a\b" and "\\.\pipe\b" as the same name. */
    if (strncmp(p, "\\\\?\\pipe\\", 9) == 0)
        p += 9;
    else if (strncmp(p, "\\\\.\\pipe\\", 9) == 0)
        p += 9;
    else if (strncmp(p, "//./pipe/", 9) == 0)
        p += 9;
    else if (strncmp(p, "/pipe/", 6) == 0)
        p += 6;
    base = p;
    while (*p) {
        if (*p == '\\' || *p == '/')
            base = p + 1;
        p++;
    }
    while (*base && i + 1 < cap)
        out[i++] = *base++;
    out[i] = '\0';
}

static kimi_named_pipe *np_by_name(const char *name)
{
    char want[KIMI_NP_NAME_MAX];
    int i;

    np_name_of(name, want, sizeof(want));
    for (i = 0; i < KIMI_NP_MAX; i++)
        if (g_np[i].used && strcmp(g_np[i].name, want) == 0)
            return &g_np[i];
    return NULL;
}

static kimi_named_pipe *np_by_handle(w32_handle h)
{
    int i;

    for (i = 0; i < KIMI_NP_MAX; i++)
        if (g_np[i].used && g_np[i].srv_kf &&
            g_np[i].srv_kf == (kimi_file *)(uintptr_t)h)
            return &g_np[i];
    return NULL;
}

/* Called from CreateFileA when the path names a pipe. */
w32_handle kimi_named_pipe_connect(const char *name)
{
    kimi_w32_ctx *c = EX();
    kimi_named_pipe *np;
    kimi_file *kf;
    FILE *cf;
    unsigned char one = 1;

    pthread_mutex_lock(&g_np_mu);
    np = np_by_name(name);
    if (!np) {
        pthread_mutex_unlock(&g_np_mu);
        kimi_set_last_error(c, KERROR_FILE_NOT_FOUND);
        return W32_INVALID_HANDLE;
    }
    if (np->connected) {
        pthread_mutex_unlock(&g_np_mu);
        kimi_set_last_error(c, KERROR_PIPE_BUSY);
        return W32_INVALID_HANDLE;
    }
    cf = fdopen(dup(np->cli_fd), "r+b");
    if (!cf) {
        pthread_mutex_unlock(&g_np_mu);
        kimi_set_last_error(c, KERROR_NOT_ENOUGH_MEMORY);
        return W32_INVALID_HANDLE;
    }
    setvbuf(cf, NULL, _IONBF, 0);
    np->connected = 1;
    (void)write(np->notify_w, &one, 1);
    pthread_mutex_unlock(&g_np_mu);
    kf = kimi_stream_new(c, cf, KIMI_FILE_PIPE);
    if (!kf) {
        fclose(cf);
        kimi_set_last_error(c, KERROR_NOT_ENOUGH_MEMORY);
        return W32_INVALID_HANDLE;
    }
    return (w32_handle)(uintptr_t)kf;
}

static int np_connect_server(w32_handle h, w32_dword timeout_ms)
{
    kimi_named_pipe *np;
    struct pollfd pfd;
    unsigned char one;
    int rc;

    pthread_mutex_lock(&g_np_mu);
    np = np_by_handle(h);
    if (!np) {
        pthread_mutex_unlock(&g_np_mu);
        kimi_set_last_error(EX(), KERROR_INVALID_HANDLE);
        return 0;
    }
    if (np->connected) {
        pthread_mutex_unlock(&g_np_mu);
        return 1;
    }
    pfd.fd = np->notify_r;
    pfd.events = POLLIN;
    pfd.revents = 0;
    pthread_mutex_unlock(&g_np_mu);
    rc = poll(&pfd, 1, timeout_ms == 0xFFFFFFFFu ? -1 : (int)timeout_ms);
    if (rc <= 0) {
        kimi_set_last_error(EX(), rc == 0 ? KERROR_SEM_TIMEOUT
                                          : KERROR_INVALID_HANDLE);
        return 0;
    }
    pthread_mutex_lock(&g_np_mu);
    if (np->used) {
        (void)read(np->notify_r, &one, 1);
        np->connected = 1;
    }
    pthread_mutex_unlock(&g_np_mu);
    return 1;
}

static int np_wait(const char *name)
{
    kimi_named_pipe *np;

    pthread_mutex_lock(&g_np_mu);
    np = np_by_name(name);
    pthread_mutex_unlock(&g_np_mu);
    if (!np) {
        kimi_set_last_error(EX(), KERROR_FILE_NOT_FOUND);
        return 0;
    }
    return 1;
}

w32_bool kimi_named_pipe_wait(const char *name, w32_dword timeout_ms)
{
    /* Sockets are created synchronously, so there is nothing to wait for. */
    (void)timeout_ms;
    return np_wait(name) ? 1 : 0;
}
KIMI_WINAPI w32_handle shim_CreateNamedPipeA(const char *name,
                                             w32_dword openmode,
                                             w32_dword pipemode,
                                             w32_dword instances,
                                             w32_dword outbuf,
                                             w32_dword inbuf,
                                             w32_dword timeout,
                                             const void *sa)
{
    kimi_w32_ctx *c = EX();
    kimi_named_pipe *np = NULL;
    kimi_file *kf;
    FILE *sf;
    int sv[2];
    int nt[2];
    int i;

    (void)openmode;
    (void)pipemode;
    (void)instances;
    (void)outbuf;
    (void)inbuf;
    (void)timeout;
    (void)sa;
    if (!name || !kimi_ptr_ok(name, 1) || !kimi_named_pipe_is_name(name))
        return (fail(c, KERROR_INVALID_PARAMETER), W32_INVALID_HANDLE);
    pthread_mutex_lock(&g_np_mu);
    for (i = 0; i < KIMI_NP_MAX; i++) {
        if (!g_np[i].used) {
            np = &g_np[i];
            break;
        }
    }
    if (!np) {
        pthread_mutex_unlock(&g_np_mu);
        return (fail(c, KERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);
    }
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0 || pipe(nt) != 0) {
        pthread_mutex_unlock(&g_np_mu);
        return (fail(c, KERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);
    }
    sf = fdopen(sv[0], "r+b");
    if (!sf) {
        close(sv[1]);
        close(nt[0]);
        close(nt[1]);
        pthread_mutex_unlock(&g_np_mu);
        return (fail(c, KERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);
    }
    setvbuf(sf, NULL, _IONBF, 0);
    kf = kimi_stream_new(c, sf, KIMI_FILE_PIPE);
    if (!kf) {
        close(sv[1]);
        close(nt[0]);
        close(nt[1]);
        pthread_mutex_unlock(&g_np_mu);
        return (fail(c, KERROR_NOT_ENOUGH_MEMORY), W32_INVALID_HANDLE);
    }
    memset(np, 0, sizeof(*np));
    np->used = 1;
    np_name_of(name, np->name, sizeof(np->name));
    np->cli_fd = sv[1];
    np->notify_r = nt[0];
    np->notify_w = nt[1];
    np->srv_kf = kf;
    pthread_mutex_unlock(&g_np_mu);
    return (w32_handle)(uintptr_t)kf;
}

KIMI_WINAPI w32_bool shim_ConnectNamedPipe(w32_handle h, void *ov)
{
    (void)ov;
    return (w32_bool)np_connect_server(h, 0xFFFFFFFFu);
}

KIMI_WINAPI w32_bool shim_DisconnectNamedPipe(w32_handle h)
{
    kimi_named_pipe *np;

    pthread_mutex_lock(&g_np_mu);
    np = np_by_handle(h);
    if (np)
        np->connected = 0;
    pthread_mutex_unlock(&g_np_mu);
    if (!np)
        return (fail(EX(), KERROR_INVALID_HANDLE), 0);
    return 1;
}

KIMI_WINAPI w32_bool shim_WaitNamedPipeA(const char *name, w32_dword ms)
{
    return (w32_bool)kimi_named_pipe_wait(name, ms);
}

KIMI_WINAPI w32_bool shim_WaitNamedPipeW(const uint16_t *name, w32_dword ms)
{
    char utf8[512];

    if (!name)
        return (fail(EX(), KERROR_INVALID_PARAMETER), 0);
    kimi_utf16_to_utf8(name, (size_t)-1, utf8, sizeof(utf8) - 1);
    utf8[sizeof(utf8) - 1] = '\0';
    return (w32_bool)kimi_named_pipe_wait(utf8, ms);
}

KIMI_WINAPI w32_bool shim_ReadConsoleInputA(w32_handle h, void *records,
                                            w32_dword count, w32_dword *read)
{
    (void)h;
    (void)records;
    (void)count;
    if (read && kimi_ptr_ok(read, 4))
        *read = 0;
    /* There is no input event queue: stdin may be a pipe or the host's own
     * tty, neither of which the layer re-encodes as INPUT_RECORDs.  Failing
     * lets a pager fall back to ReadFile instead of spinning on zero events. */
    return fail(EX(), KERROR_INVALID_FUNCTION);
}

/* ---------------------------------------------------------- process walks */

#define PROCESSENTRY32_SIZE 304
#define TH32CS_SNAPPROCESS  0x00000002u

static void fill_process_entry(kimi_w32_ctx *c, uint8_t *p, w32_dword cap)
{
    const char *exe = base_name(c && c->exe_path ? c->exe_path : "guest.exe");
    size_t n;

    memset(p, 0, cap < PROCESSENTRY32_SIZE ? cap : PROCESSENTRY32_SIZE);
    if (cap < PROCESSENTRY32_SIZE)
        return;
    *(w32_dword *)(p + 0) = cap;
    *(w32_dword *)(p + 8) = (w32_dword)getpid();
    *(w32_size *)(p + 16) = 0;
    *(w32_dword *)(p + 28) = 1; /* cntThreads */
    *(w32_dword *)(p + 36) = 8; /* PC_PRIORITY_NORMAL */
    n = strlen(exe);
    if (n > 259)
        n = 259;
    memcpy(p + 44, exe, n);
    p[44 + n] = 0;
}

KIMI_WINAPI w32_bool shim_Process32First(w32_handle snap, void *entry)
{
    kimi_w32_ctx *c = EX();
    uint8_t *p = (uint8_t *)entry;
    w32_dword cap;

    (void)snap;
    if (!p || !kimi_ptr_ok(p, 4))
        return fail(c, KERROR_INVALID_PARAMETER);
    cap = *(w32_dword *)p;
    if (cap < PROCESSENTRY32_SIZE)
        return fail(c, KERROR_INVALID_PARAMETER);
    fill_process_entry(c, p, cap);
    return ok();
}

KIMI_WINAPI w32_bool shim_Process32Next(w32_handle snap, void *entry)
{
    (void)snap;
    (void)entry;
    return fail(EX(), KERROR_NO_MORE_FILES);
}