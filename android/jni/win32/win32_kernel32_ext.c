/* KimiOS Windows compatibility layer - extended kernel32 surface.
 *
 * This file covers the second wave of kernel32 imports that real MSVC console
 * software (curl.exe) needs: FormatMessage/local heaps, file timestamps,
 * MoveFileExW, IDN helpers, version verification, LoadLibraryEx,
 * GetModuleHandleEx, PeekNamedPipe, SList and the x64 unwind entry points.
 *
 * Everything here uses the same conventions as win32_kernel32.c: KIMI_WINAPI
 * fixed-arity shims, tagged handles, per-thread last-error.  The x64 unwind
 * support is deliberately leaf-only; the loader does not parse .pdata yet.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

/* Same tagged values win32_kernel32.c uses for the shim modules. */
#define H_MODULE_KERNEL32 ((w32_handle)0x70000001)
#define H_MODULE_MSVCRT   ((w32_handle)0x70000002)
#define H_MODULE_UCRT     ((w32_handle)0x70000003)
#define H_MODULE_WS2      ((w32_handle)0x70000004)
#define H_MODULE_BCRYPT   ((w32_handle)0x70000005)

#define ERROR_FILE_NOT_FOUND      2
#define ERROR_PATH_NOT_FOUND      3
#define ERROR_ACCESS_DENIED       5
#define ERROR_INVALID_HANDLE      6
#define ERROR_NOT_ENOUGH_MEMORY   8
#define ERROR_INVALID_PARAMETER   87
#define ERROR_DISK_FULL           112
#define ERROR_CALL_NOT_IMPLEMENTED 120
#define ERROR_INSUFFICIENT_BUFFER 122
#define ERROR_MOD_NOT_FOUND       126
#define ERROR_PROC_NOT_FOUND      127
#define ERROR_ALREADY_EXISTS      183
#define ERROR_NOT_SAME_DEVICE     17
#define ERROR_OLD_WIN_VERSION     1150
#define ERROR_MR_MID_NOT_FOUND    317
#define ERROR_NOT_SUPPORTED       50
#define ERROR_INVALID_FUNCTION    1

#define VER_MINORVERSION       0x0000001
#define VER_MAJORVERSION       0x0000002
#define VER_BUILDNUMBER        0x0000004
#define VER_PLATFORMID         0x0000008
#define VER_SERVICEPACKMINOR   0x0000010
#define VER_SERVICEPACKMAJOR   0x0000020
#define VER_SUITENAME          0x0000040
#define VER_PRODUCT_TYPE       0x0000080

#define VER_EQUAL              1
#define VER_GREATER            2
#define VER_GREATER_EQUAL      3
#define VER_LESS               4
#define VER_LESS_EQUAL         5
#define VER_AND                6
#define VER_OR                 7

#define VER_NT_WORKSTATION     0x0000001

#define MOVEFILE_REPLACE_EXISTING   0x1
#define MOVEFILE_COPY_ALLOWED       0x2
#define MOVEFILE_DELAY_UNTIL_REBOOT 0x4
#define MOVEFILE_WRITE_THROUGH      0x8

#define FORMAT_MESSAGE_ALLOCATE_BUFFER 0x00000100
#define FORMAT_MESSAGE_IGNORE_INSERTS  0x00000200
#define FORMAT_MESSAGE_FROM_STRING     0x00000400
#define FORMAT_MESSAGE_FROM_HMODULE    0x00000800
#define FORMAT_MESSAGE_FROM_SYSTEM     0x00001000

#define LMEM_ZEROINIT  0x0040
#define LMEM_MOVEABLE  0x0002

#define GET_MODULE_HANDLE_EX_FLAG_PIN                0x00000001
#define GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT 0x00000002
#define GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS       0x00000004

#define LOAD_LIBRARY_AS_DATAFILE            0x00000002
#define DONT_RESOLVE_DLL_REFERENCES         0x00000001
#define LOAD_WITH_ALTERED_SEARCH_PATH       0x00000008
#define LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR    0x00000100
#define LOAD_LIBRARY_SEARCH_APPLICATION_DIR 0x00000200
#define LOAD_LIBRARY_SEARCH_USER_DIRS       0x00000400
#define LOAD_LIBRARY_SEARCH_SYSTEM32        0x00000800
#define LOAD_LIBRARY_SEARCH_DEFAULT_DIRS    0x00001000

/* Identity reported by GetVersionExA in win32_kernel32.c. */
static const w32_dword kimi_ver_major = 10;
static const w32_dword kimi_ver_minor = 0;
static const w32_dword kimi_ver_build = 19045;
static const w32_dword kimi_ver_platform = 2;

static w32_bool ext_fail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

/* Host stream for a guest file handle (console handles map to c->out). */
static FILE *ext_stream(kimi_w32_ctx *c, w32_handle h, int *console)
{
    kimi_file *f = (kimi_file *)(uintptr_t)h;
    w32_intptr v = (w32_intptr)h;

    if (console)
        *console = 0;
    if (v == -10)
        return stdin;
    if (v == -11 || v == -12) {
        if (console)
            *console = 1;
        return c->out;
    }
    if (f && kimi_ptr_ok(f, sizeof(*f)) && f->magic == KIMI_FILE_MAGIC) {
        if (f->kind != KIMI_FILE_DISK && console)
            *console = 1;
        return f->fp;
    }
    return NULL;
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

static const char *ext_base_name(const char *p)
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

/* ------------------------------------------------------------ local heap */

KIMI_WINAPI void *shim_LocalAlloc(w32_dword flags, w32_size size)
{
    kimi_w32_ctx *c = kimi_ctx();
    void *p;

    if (flags & LMEM_MOVEABLE)
        return (ext_fail(c, ERROR_INVALID_PARAMETER), NULL);
    p = kimi_heap_alloc(size ? (size_t)size : 1, 8);
    if (!p)
        return (ext_fail(c, ERROR_NOT_ENOUGH_MEMORY), NULL);
    if (flags & LMEM_ZEROINIT)
        memset(p, 0, size ? (size_t)size : 1);
    return p;
}

KIMI_WINAPI w32_bool shim_LocalFree(void *p)
{
    if (p)
        kimi_heap_free(p);
    return 1;
}

KIMI_WINAPI void *shim_LocalReAlloc(void *p, w32_dword flags, w32_size size)
{
    void *q = kimi_heap_realloc(p, size ? (size_t)size : 1);

    (void)flags;
    if (!q)
        return (ext_fail(kimi_ctx(), ERROR_NOT_ENOUGH_MEMORY), NULL);
    return q;
}

KIMI_WINAPI w32_size shim_LocalSize(void *p)
{
    return p ? (w32_size)kimi_heap_size(p) : 0;
}

KIMI_WINAPI w32_size shim_LocalCompact(w32_dword min_free, w32_dword *num_free)
{
    (void)min_free;
    if (num_free && kimi_ptr_ok(num_free, 4))
        *num_free = 0;
    return 0;
}

/* --------------------------------------------------------- FormatMessage */

/* Message text for the system errors a console tool is likely to print.  An
 * unknown code fails with ERROR_MR_MID_NOT_FOUND, which is what Windows does
 * when the message table lacks an entry. */
static const char *system_error_text(w32_dword code)
{
    switch (code) {
    case 1: return "Incorrect function.";
    case 2: return "The system cannot find the file specified.";
    case 3: return "The system cannot find the path specified.";
    case 4: return "The system cannot open the file.";
    case 5: return "Access is denied.";
    case 6: return "The handle is invalid.";
    case 8: return "Not enough memory resources are available to process this command.";
    case 11: return "An attempt was made to load a program with an incorrect format.";
    case 12: return "The access code is invalid.";
    case 13: return "The data is invalid.";
    case 14: return "Not enough memory is available to complete this operation.";
    case 15: return "The system cannot find the drive specified.";
    case 16: return "The directory cannot be removed.";
    case 17: return "The system cannot move the file to a different disk drive.";
    case 18: return "There are no more files.";
    case 19: return "The media is write protected.";
    case 20: return "The system cannot find the device specified.";
    case 21: return "The device is not ready.";
    case 22: return "The device does not recognize the command.";
    case 23: return "Data error (cyclic redundancy check).";
    case 24: return "The program issued a command but the command length is incorrect.";
    case 25: return "The drive cannot locate a specific area or track on the disk.";
    case 26: return "The specified disk or diskette cannot be accessed.";
    case 27: return "The drive cannot find the sector requested.";
    case 28: return "The printer is out of paper.";
    case 29: return "The system cannot write to the specified device.";
    case 30: return "The system cannot read from the specified device.";
    case 31: return "A device attached to the system is not functioning.";
    case 32: return "The process cannot access the file because it is being used by another process.";
    case 33: return "The process cannot access the file because another process has locked a portion of the file.";
    case 36: return "Too many files opened for sharing.";
    case 38: return "Reached the end of the file.";
    case 39: return "The disk is full.";
    case 50: return "The request is not supported.";
    case 53: return "The network path was not found.";
    case 55: return "The specified network resource or device is no longer available.";
    case 57: return "The network adapter hardware is unavailable.";
    case 59: return "An unexpected network error occurred.";
    case 64: return "The network name is no longer available.";
    case 65: return "The network access is denied.";
    case 67: return "The network name cannot be found.";
    case 80: return "The file exists.";
    case 82: return "The directory or file cannot be created.";
    case 83: return "Fail on INT 24.";
    case 85: return "The local device name is already in use.";
    case 86: return "The specified network password is not correct.";
    case 87: return "The parameter is incorrect.";
    case 88: return "A write fault occurred on the network.";
    case 89: return "The system cannot start another process at this time.";
    case 100: return "Cannot create another system semaphore.";
    case 101: return "The exclusive semaphore is owned by another process.";
    case 102: return "The semaphore is set and cannot be closed.";
    case 103: return "The semaphore cannot be set again.";
    case 105: return "The previous ownership of this semaphore has ended.";
    case 106: return "Insert the diskette for drive %1.";
    case 107: return "The program stopped because an alternate diskette was not inserted.";
    case 108: return "The disk is in use or locked by another process.";
    case 109: return "The pipe has been ended.";
    case 110: return "The system cannot open the device or file specified.";
    case 111: return "The file name is too long.";
    case 112: return "There is not enough space on the disk.";
    case 114: return "The target internal file identifier is incorrect.";
    case 117: return "The IOCTL call made by the application program is not correct.";
    case 118: return "The verify-on-write switch parameter value is not correct.";
    case 119: return "The system does not support the command requested.";
    case 120: return "This function is not supported on this system.";
    case 121: return "The semaphore timeout period has expired.";
    case 122: return "The data area passed to a system call is too small.";
    case 123: return "The filename, directory name, or volume label syntax is incorrect.";
    case 124: return "The system call level is not correct.";
    case 125: return "The disk has no volume label.";
    case 126: return "The specified module could not be found.";
    case 127: return "The specified procedure could not be found.";
    case 128: return "There are no child processes to wait for.";
    case 130: return "An attempt was made to use a file handle to an open disk partition for an operation other than raw disk I/O.";
    case 131: return "An attempt was made to move the file pointer before the beginning of the file.";
    case 132: return "The file pointer cannot be set on the specified device or file.";
    case 145: return "The directory is not empty.";
    case 147: return "Not enough resources are available to process this command.";
    case 155: return "Cannot create another thread.";
    case 156: return "The recipient process has refused the signal.";
    case 157: return "The segment is already discarded and cannot be locked.";
    case 158: return "The segment is already unlocked.";
    case 159: return "The address for the thread ID is not correct.";
    case 160: return "One or more arguments are not correct.";
    case 161: return "The specified path is invalid.";
    case 162: return "A signal is already pending.";
    case 163: return "No more threads can be created in the system.";
    case 164: return "Unable to lock a region of a file.";
    case 167: return "The file cannot be accessed by the system.";
    case 170: return "The resource is in use.";
    case 173: return "A lock request was not outstanding for the supplied cancel region.";
    case 174: return "The file system does not support atomic changes to the lock type.";
    case 180: return "The system detected a segment number that was not correct.";
    case 182: return "The operating system cannot run %1.";
    case 183: return "Cannot create a file when that file already exists.";
    case 186: return "The flag passed is not correct.";
    case 187: return "The specified system semaphore name was not found.";
    case 196: return "The operating system cannot run this application program.";
    case 197: return "The operating system is not presently configured to run this application.";
    case 200: return "The code segment cannot be greater than or equal to 64K.";
    case 203: return "The system could not find the environment option that was entered.";
    case 205: return "No process in the command subtree has a signal handler.";
    case 206: return "The filename or extension is too long.";
    case 207: return "The ring 2 stack is in use.";
    case 208: return "The global filename characters, * or ?, are entered incorrectly or too many global filename characters are specified.";
    case 209: return "The signal being posted is not correct.";
    case 210: return "The signal handler cannot be set.";
    case 212: return "The segment is locked and cannot be reallocated.";
    case 214: return "Too many dynamic-link modules are attached to this program or dynamic-link module.";
    case 215: return "Cannot nest calls to LoadModule.";
    case 216: return "This version of %1 is not compatible with the version of Windows you are running.";
    case 230: return "The pipe state is invalid.";
    case 231: return "All pipe instances are busy.";
    case 232: return "The pipe is being closed.";
    case 233: return "No process is on the other end of the pipe.";
    case 234: return "More data is available.";
    case 240: return "The session name specified is not valid.";
    case 254: return "The specified extended attribute name was invalid.";
    case 255: return "The extended attributes are inconsistent.";
    case 258: return "The wait operation timed out.";
    case 259: return "No more data is available.";
    case 266: return "The copy functions cannot be used.";
    case 267: return "The directory name is invalid.";
    case 275: return "The extended attributes did not fit in the buffer.";
    case 276: return "The extended attribute file on the mounted file system is corrupt.";
    case 277: return "The extended attribute table file is full.";
    case 278: return "The specified extended attribute handle is invalid.";
    case 282: return "The mounted file system does not support extended attributes.";
    case 288: return "Attempt to release mutex not owned by caller.";
    case 298: return "Too many posts were made to a semaphore.";
    case 299: return "Only part of a ReadProcessMemory or WriteProcessMemory request was completed.";
    case 300: return "The oplock request is denied.";
    case 301: return "An invalid oplock acknowledgment was received by the system.";
    case 302: return "The volume is too fragmented to complete this operation.";
    case 303: return "The file cannot be opened because it is in the process of being deleted.";
    case 317: return "The system cannot find message text for message number 0x%1 in the message file for %2.";
    case 487: return "Attempt to access invalid address.";
    case 995: return "The operation was aborted.";
    case 997: return "Overlapped I/O operation is in progress.";
    case 998: return "Invalid access to memory location.";
    case 1008: return "An attempt was made to reference a token that does not exist.";
    case 1009: return "The configuration registry database is corrupt.";
    case 1010: return "The configuration registry key is invalid.";
    case 1011: return "The configuration registry key could not be opened.";
    case 1012: return "The configuration registry key could not be read.";
    case 1013: return "The configuration registry key could not be written.";
    case 1014: return "One of the files in the registry database had to be recovered by use of a log or alternate copy.";
    case 1015: return "The registry is corrupt.";
    case 1060: return "The specified service does not exist as an installed service.";
    case 1062: return "The service has not been started.";
    case 1067: return "The process terminated unexpectedly.";
    case 1068: return "The dependency service or group failed to start.";
    default: return NULL;
    }
}

/* Substitute %1..%9 from the argument array FormatMessage received.  On x64
 * the va_list pointer addresses an array of 8-byte argument slots. */
static size_t format_message_build(char *out, size_t cap, const char *fmt, void *args)
{
    size_t o = 0;
    size_t i;

    for (i = 0; fmt[i] && o + 1 < cap; i++) {
        if (fmt[i] == '%' && fmt[i + 1] >= '1' && fmt[i + 1] <= '9') {
            unsigned slot = (unsigned)(fmt[i + 1] - '0');
            const char *sub = NULL;
            uint64_t *argv = (uint64_t *)args;

            if (argv)
                sub = (const char *)(uintptr_t)argv[slot - 1];
            if (!sub) {
                out[o++] = '%';
                if (o + 1 < cap)
                    out[o++] = fmt[i + 1];
                i++;
                continue;
            }
            while (*sub && o + 1 < cap)
                out[o++] = *sub++;
            i++;
            continue;
        }
        if (fmt[i] == '%' && fmt[i + 1] == '%') {
            out[o++] = '%';
            i++;
            continue;
        }
        out[o++] = fmt[i];
    }
    out[o] = 0;
    while (o > 0 && (out[o - 1] == '\r' || out[o - 1] == '\n' || out[o - 1] == ' '))
        out[--o] = 0;
    return o;
}

KIMI_WINAPI w32_dword shim_FormatMessageA(w32_dword flags, const void *source,
                                          w32_dword msg_id, w32_dword lang, char *buffer,
                                          w32_dword size, void *args)
{
    kimi_w32_ctx *c = kimi_ctx();
    const char *fmt;
    char tmp[1024];
    size_t len;

    (void)lang;
    if (!buffer && !(flags & FORMAT_MESSAGE_ALLOCATE_BUFFER))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (flags & FORMAT_MESSAGE_FROM_HMODULE)
        return ext_fail(c, ERROR_CALL_NOT_IMPLEMENTED);
    if (flags & FORMAT_MESSAGE_FROM_STRING) {
        if (!source || !kimi_ptr_ok(source, 1))
            return ext_fail(c, ERROR_INVALID_PARAMETER);
        fmt = (const char *)source;
    } else {
        fmt = system_error_text(msg_id);
        if (!fmt)
            return ext_fail(c, ERROR_MR_MID_NOT_FOUND);
    }
    if ((flags & FORMAT_MESSAGE_IGNORE_INSERTS) || !args)
        len = (size_t)snprintf(tmp, sizeof(tmp), "%s", fmt);
    else
        len = format_message_build(tmp, sizeof(tmp), fmt, args);

    if (flags & FORMAT_MESSAGE_ALLOCATE_BUFFER) {
        char *out = (char *)kimi_heap_alloc(len + 1, 8);

        if (!out)
            return ext_fail(c, ERROR_NOT_ENOUGH_MEMORY);
        memcpy(out, tmp, len + 1);
        *(char **)buffer = out;
        return (w32_dword)len;
    }
    if (!size || !kimi_ptr_ok(buffer, size))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (len + 1 > size) {
        buffer[0] = 0;
        return ext_fail(c, ERROR_INSUFFICIENT_BUFFER);
    }
    memcpy(buffer, tmp, len + 1);
    return (w32_dword)len;
}

/* ---------------------------------------------------------------- time */

/* Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant). */
static int64_t days_from_civil(int64_t y, unsigned m, unsigned d)
{
    int64_t era;
    unsigned yoe;
    unsigned doy;
    unsigned doe;

    y -= m <= 2;
    era = (y >= 0 ? y : y - 399) / 400;
    yoe = (unsigned)(y - era * 400);
    doy = (153u * (m + (m > 2 ? (unsigned)-3 : 9u)) + 2u) / 5u + d - 1u;
    doe = yoe * 365u + yoe / 4u - yoe / 100u + doy;
    return era * 146097 + (int64_t)doe - 719468;
}

KIMI_WINAPI w32_bool shim_SystemTimeToFileTime(const void *st, void *ft)
{
    kimi_w32_ctx *c = kimi_ctx();
    const uint16_t *p = (const uint16_t *)st;
    uint16_t *out = (uint16_t *)ft;
    unsigned year, month, day, hour, minute, second, ms;
    int64_t days, secs;
    uint64_t ft64;

    if (!st || !ft || !kimi_ptr_ok(st, 16) || !kimi_ptr_ok(ft, 8))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    year = p[0];
    month = p[1];
    day = p[3];
    hour = p[4];
    minute = p[5];
    second = p[6];
    ms = p[7];
    if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 ||
        second > 59 || ms > 999 || year < 1601)
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    days = days_from_civil((int64_t)year, month, day);
    secs = days * 86400 + (int64_t)hour * 3600 + (int64_t)minute * 60 + (int64_t)second;
    ft64 = (uint64_t)(secs + 11644473600LL) * 10000000ull + (uint64_t)ms * 10000ull;
    out[0] = (uint16_t)(ft64 & 0xFFFFu);
    out[1] = (uint16_t)((ft64 >> 16) & 0xFFFFu);
    out[2] = (uint16_t)((ft64 >> 32) & 0xFFFFu);
    out[3] = (uint16_t)((ft64 >> 48) & 0xFFFFu);
    return 1;
}

static void filetime_to_timespec(const void *ft, struct timespec *ts)
{
    uint64_t v = 0;

    memcpy(&v, ft, sizeof(v));
    ts->tv_sec = (time_t)((int64_t)v / 10000000LL - 11644473600LL);
    ts->tv_nsec = (long)((v % 10000000ull) * 100ull);
}

KIMI_WINAPI w32_bool shim_SetFileTime(w32_handle h, const void *creation, const void *access,
                                      const void *write)
{
    kimi_w32_ctx *c = kimi_ctx();
    FILE *fp;
    int cons;
    struct timespec ts[2];
    int have = 0;

    fp = ext_stream(c, h, &cons);
    if (!fp)
        return ext_fail(c, ERROR_INVALID_HANDLE);
    if (cons)
        return ext_fail(c, ERROR_INVALID_FUNCTION);
    (void)creation; /* Creation time has no host representation. */
    memset(ts, 0, sizeof(ts));
    if (access && kimi_ptr_ok(access, 8)) {
        filetime_to_timespec(access, &ts[0]);
        have = 1;
    }
    if (write && kimi_ptr_ok(write, 8)) {
        filetime_to_timespec(write, &ts[1]);
        have = 1;
    }
    if (!have)
        return 1;
    if (access == NULL) {
        struct stat sb;

        if (fstat(fileno(fp), &sb) == 0) {
            ts[0].tv_sec = sb.st_atime;
            ts[0].tv_nsec = 0;
        }
    }
    if (!write || !kimi_ptr_ok(write, 8)) {
        struct stat sb;

        if (fstat(fileno(fp), &sb) == 0) {
            ts[1].tv_sec = sb.st_mtime;
            ts[1].tv_nsec = 0;
        }
    }
    if (futimens(fileno(fp), ts) != 0)
        return ext_fail(c, ERROR_ACCESS_DENIED);
    return 1;
}

/* --------------------------------------------------------------- files */

KIMI_WINAPI w32_bool shim_MoveFileExW(const uint16_t *from, const uint16_t *to, w32_dword flags)
{
    kimi_w32_ctx *c = kimi_ctx();
    char from8[1024];
    char to8[1024];
    char fromh[1024];
    char toh[1024];
    struct stat st;

    if (!from || !to || !kimi_ptr_ok(from, 2) || !kimi_ptr_ok(to, 2))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (flags & MOVEFILE_DELAY_UNTIL_REBOOT)
        return ext_fail(c, ERROR_CALL_NOT_IMPLEMENTED);
    kimi_utf16_to_utf8(from, -1, from8, sizeof(from8));
    kimi_utf16_to_utf8(to, -1, to8, sizeof(to8));
    if (kimi_host_path(from8, fromh, sizeof(fromh)) != 0 ||
        kimi_host_path(to8, toh, sizeof(toh)) != 0)
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (!(flags & MOVEFILE_REPLACE_EXISTING) && stat(toh, &st) == 0)
        return ext_fail(c, ERROR_ALREADY_EXISTS);
    if (rename(fromh, toh) == 0)
        return 1;
    if (errno == EXDEV) {
        FILE *in;
        FILE *out;
        char buf[8192];
        size_t n;

        if (!(flags & MOVEFILE_COPY_ALLOWED))
            return ext_fail(c, ERROR_NOT_SAME_DEVICE);
        in = fopen(fromh, "rb");
        if (!in)
            return ext_fail(c, errno == EACCES ? ERROR_ACCESS_DENIED : ERROR_FILE_NOT_FOUND);
        out = fopen(toh, "wb");
        if (!out) {
            fclose(in);
            return ext_fail(c, errno == EACCES ? ERROR_ACCESS_DENIED : ERROR_PATH_NOT_FOUND);
        }
        while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
            if (fwrite(buf, 1, n, out) != n) {
                fclose(in);
                fclose(out);
                unlink(toh);
                return ext_fail(c, ERROR_DISK_FULL);
            }
        }
        fclose(in);
        fclose(out);
        if (unlink(fromh) != 0)
            return ext_fail(c, ERROR_ACCESS_DENIED);
        return 1;
    }
    if (errno == ENOENT)
        return ext_fail(c, ERROR_FILE_NOT_FOUND);
    if (errno == EACCES)
        return ext_fail(c, ERROR_ACCESS_DENIED);
    if (errno == ENOTEMPTY || errno == EEXIST)
        return ext_fail(c, ERROR_ALREADY_EXISTS);
    return ext_fail(c, ERROR_ACCESS_DENIED);
}

/* ---------------------------------------------------------- IDN helpers */

/* ASCII identity only: real punycode needs IDNA2008 tables that the loader does
 * not carry.  Non-ASCII input fails with ERROR_INVALID_PARAMETER instead of
 * returning a name that would end up on the wire. */
static w32_dword idn_identity(const uint16_t *in, int32_t in_len, uint16_t *out,
                              int32_t out_cap, w32_dword flags, kimi_w32_ctx *c)
{
    size_t n = 0;
    size_t i;
    size_t cap;

    if (flags & ~0xFu)
        return (ext_fail(c, ERROR_INVALID_PARAMETER), 0);
    if (!in || !kimi_ptr_ok(in, 2))
        return (ext_fail(c, ERROR_INVALID_PARAMETER), 0);
    if (in_len < 0) {
        while (kimi_ptr_ok(in + n, 2) && in[n])
            n++;
    } else {
        n = (size_t)in_len;
    }
    if (!out) {
        if (out_cap != 0)
            return (ext_fail(c, ERROR_INVALID_PARAMETER), 0);
        return (w32_dword)(n + 1);
    }
    cap = out_cap > 0 ? (size_t)out_cap : 0;
    if (!kimi_ptr_ok(out, (cap ? cap : 1) * 2))
        return (ext_fail(c, ERROR_INVALID_PARAMETER), 0);
    if (n + 1 > cap)
        return (ext_fail(c, ERROR_INSUFFICIENT_BUFFER), 0);
    for (i = 0; i < n; i++) {
        if (in[i] >= 0x80)
            return (ext_fail(c, ERROR_INVALID_PARAMETER), 0);
        out[i] = in[i];
    }
    out[n] = 0;
    return (w32_dword)(n + 1);
}

KIMI_WINAPI w32_dword shim_IdnToAscii(w32_dword flags, const uint16_t *name, int32_t len,
                                      uint16_t *out, int32_t cap)
{
    return idn_identity(name, len, out, cap, flags, kimi_ctx());
}

KIMI_WINAPI w32_dword shim_IdnToUnicode(w32_dword flags, const uint16_t *name, int32_t len,
                                        uint16_t *out, int32_t cap)
{
    return idn_identity(name, len, out, cap, flags, kimi_ctx());
}

/* -------------------------------------------------------- version verify */

KIMI_WINAPI uint64_t shim_VerSetConditionMask(uint64_t mask, w32_dword type, uint8_t cond)
{
    unsigned i;

    for (i = 0; i < 8; i++) {
        if (type & (1u << i)) {
            mask &= ~((uint64_t)7 << (i * 3));
            mask |= ((uint64_t)(cond & 7)) << (i * 3);
        }
    }
    return mask;
}

static int version_compare(w32_dword actual, w32_dword expected, unsigned cond)
{
    switch (cond) {
    case VER_EQUAL: return actual == expected;
    case VER_GREATER: return actual > expected;
    case VER_GREATER_EQUAL: return actual >= expected;
    case VER_LESS: return actual < expected;
    case VER_LESS_EQUAL: return actual <= expected;
    default: return 0;
    }
}

KIMI_WINAPI w32_bool shim_VerifyVersionInfoW(void *info, w32_dword type, uint64_t mask)
{
    kimi_w32_ctx *c = kimi_ctx();
    const uint8_t *p = (const uint8_t *)info;
    w32_dword size;
    w32_dword major, minor, build, platform;
    uint16_t sp_major, sp_minor, suite;
    uint8_t product;
    unsigned i, cond;

    if (!info || !kimi_ptr_ok(info, 4))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    size = *(const w32_dword *)p;
    if (size != 284 && size != 276)
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (!kimi_ptr_ok(info, size))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    if (type == 0 || (type & ~0xFFu))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    major = *(const w32_dword *)(p + 4);
    minor = *(const w32_dword *)(p + 8);
    build = *(const w32_dword *)(p + 12);
    platform = *(const w32_dword *)(p + 16);
    sp_major = *(const uint16_t *)(p + 276);
    sp_minor = *(const uint16_t *)(p + 278);
    suite = *(const uint16_t *)(p + 280);
    product = *(const uint8_t *)(p + 282);
    for (i = 0; i < 8; i++) {
        if (!(type & (1u << i)))
            continue;
        cond = (unsigned)((mask >> (i * 3)) & 7);
        switch (1u << i) {
        case VER_MAJORVERSION:
            if (!version_compare(kimi_ver_major, major, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_MINORVERSION:
            if (!version_compare(kimi_ver_minor, minor, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_BUILDNUMBER:
            if (!version_compare(kimi_ver_build, build, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_PLATFORMID:
            if (!version_compare(kimi_ver_platform, platform, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_SERVICEPACKMINOR:
            if (!version_compare(0, sp_minor, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_SERVICEPACKMAJOR:
            if (!version_compare(0, sp_major, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_PRODUCT_TYPE:
            if (!version_compare(VER_NT_WORKSTATION, product, cond))
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            break;
        case VER_SUITENAME:
            /* The machine reports no optional suite bits. */
            if (cond == VER_AND) {
                if ((0u & suite) != suite)
                    return ext_fail(c, ERROR_OLD_WIN_VERSION);
            } else if (cond == VER_OR) {
                if ((0u & suite) == 0 && suite != 0)
                    return ext_fail(c, ERROR_OLD_WIN_VERSION);
            } else {
                return ext_fail(c, ERROR_OLD_WIN_VERSION);
            }
            break;
        default:
            return ext_fail(c, ERROR_OLD_WIN_VERSION);
        }
    }
    return 1;
}

/* -------------------------------------------------------------- modules */

static const struct {
    uint32_t base;
    uint32_t size;
    w32_handle handle;
} g_module_ranges[] = {
    { 0x7B000000u, 0x00100000u, H_MODULE_KERNEL32 },
    { 0x7B100000u, 0x00080000u, H_MODULE_MSVCRT },
    { 0x7B180000u, 0x00180000u, H_MODULE_UCRT },
    { 0x7B300000u, 0x00060000u, H_MODULE_WS2 },
    { 0x7B360000u, 0x00030000u, H_MODULE_BCRYPT },
};

static w32_handle resolve_library(const char *name, w32_dword flags, kimi_w32_ctx *c)
{
    char mod[64];
    w32_handle h;

    if (!name || !kimi_ptr_ok(name, 1))
        return (ext_fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    if (flags & ~(DONT_RESOLVE_DLL_REFERENCES | LOAD_LIBRARY_AS_DATAFILE |
                  LOAD_WITH_ALTERED_SEARCH_PATH | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                  LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_USER_DIRS |
                  LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS))
        return (ext_fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    if (kimi_module_key(ext_base_name(name), mod, sizeof(mod)) == 0) {
        h = module_handle_for_key(mod);
        if (h)
            return h;
    }
    /* A real file on disk: let the companion-DLL loader map it (and its own
     * imports) before reporting ERROR_MOD_NOT_FOUND. */
    {
        w32_handle dl = kimi_dll_load_ex(c, name, flags);

        if (dl)
            return dl;
    }
    return (ext_fail(c, ERROR_MOD_NOT_FOUND), (w32_handle)0);
}

KIMI_WINAPI w32_handle shim_LoadLibraryExA(const char *name, void *file, w32_dword flags)
{
    (void)file;
    return resolve_library(name, flags, kimi_ctx());
}

KIMI_WINAPI w32_handle shim_LoadLibraryExW(const uint16_t *name, void *file, w32_dword flags)
{
    char utf8[1024];

    (void)file;
    if (!name || !kimi_ptr_ok(name, 2))
        return (ext_fail(kimi_ctx(), ERROR_INVALID_PARAMETER), (w32_handle)0);
    kimi_utf16_to_utf8(name, -1, utf8, sizeof(utf8));
    return resolve_library(utf8, flags, kimi_ctx());
}

KIMI_WINAPI w32_handle shim_LoadLibraryW(const uint16_t *name)
{
    char utf8[1024];

    if (!name || !kimi_ptr_ok(name, 2))
        return (w32_handle)0;
    kimi_utf16_to_utf8(name, -1, utf8, sizeof(utf8));
    return shim_LoadLibraryA(utf8);
}

KIMI_WINAPI w32_bool shim_GetModuleHandleExW(w32_dword flags, const uint16_t *name, void *out)
{
    kimi_w32_ctx *c = kimi_ctx();

    if (!out || !kimi_ptr_ok(out, sizeof(w32_handle)))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    (void)flags;
    if (flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS) {
        uintptr_t addr = (uintptr_t)name;
        size_t i;

        if (c->img.base && addr >= (uintptr_t)c->img.base &&
            addr < (uintptr_t)c->img.base + c->img.size_image) {
            *(w32_handle *)out = c->hinstance;
            return 1;
        }
        for (i = 0; i < sizeof(g_module_ranges) / sizeof(g_module_ranges[0]); i++) {
            if (addr >= g_module_ranges[i].base &&
                addr < g_module_ranges[i].base + g_module_ranges[i].size) {
                *(w32_handle *)out = g_module_ranges[i].handle;
                return 1;
            }
        }
        {
            w32_handle dl = kimi_dll_from_address((const void *)addr);

            if (dl) {
                *(w32_handle *)out = dl;
                return 1;
            }
        }
        return ext_fail(c, ERROR_MOD_NOT_FOUND);
    }
    if (!name || !kimi_ptr_ok(name, 2)) {
        *(w32_handle *)out = c->hinstance;
        return 1;
    }
    {
        char utf8[1024];
        w32_handle h;

        kimi_utf16_to_utf8(name, -1, utf8, sizeof(utf8));
        h = shim_GetModuleHandleA(utf8);
        if (!h)
            return 0;
        *(w32_handle *)out = h;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_GetModuleHandleExA(w32_dword flags, const char *name, void *out)
{
    kimi_w32_ctx *c = kimi_ctx();

    if (!out || !kimi_ptr_ok(out, sizeof(w32_handle)))
        return ext_fail(c, ERROR_INVALID_PARAMETER);
    (void)flags;
    if (flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS) {
        uintptr_t addr = (uintptr_t)name;

        if (c->img.base && addr >= (uintptr_t)c->img.base &&
            addr < (uintptr_t)c->img.base + c->img.size_image) {
            *(w32_handle *)out = c->hinstance;
            return 1;
        }
        {
            w32_handle dl = kimi_dll_from_address((const void *)addr);

            if (dl) {
                *(w32_handle *)out = dl;
                return 1;
            }
        }
        return ext_fail(c, ERROR_MOD_NOT_FOUND);
    }
    if (!name || !kimi_ptr_ok(name, 1)) {
        *(w32_handle *)out = c->hinstance;
        return 1;
    }
    {
        w32_handle h = shim_GetModuleHandleA(name);

        if (!h)
            return 0;
        *(w32_handle *)out = h;
    }
    return 1;
}

/* ---------------------------------------------------------------- pipes */

KIMI_WINAPI w32_bool shim_PeekNamedPipe(w32_handle h, void *buffer, w32_dword buffer_size,
                                        w32_dword *read, w32_dword *available,
                                        w32_dword *left)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *f = (kimi_file *)(uintptr_t)h;
    int avail = 0;
    int host_fd;

    (void)buffer;
    (void)buffer_size;
    if (read && kimi_ptr_ok(read, 4))
        *read = 0;
    if (left && kimi_ptr_ok(left, 4))
        *left = 0;
    if (!f || !kimi_ptr_ok(f, sizeof(*f)) || f->magic != KIMI_FILE_MAGIC)
        return ext_fail(c, ERROR_INVALID_HANDLE);
    /* CreatePipe() hands out ordinary kimi_file streams, so ask the host pipe
     * how many bytes are queued.  A regular file or console answers EINVAL,
     * which Windows also reports as an invalid handle for peek. */
    if (f->fp && (host_fd = fileno(f->fp)) >= 0 &&
        ioctl(host_fd, FIONREAD, &avail) == 0) {
        if (available && kimi_ptr_ok(available, 4))
            *available = (w32_dword)avail;
        return 1;
    }
    return ext_fail(c, ERROR_INVALID_HANDLE);
}

/* --------------------------------------------------------- SList / unwind */

KIMI_WINAPI void shim_InitializeSListHead(void *head)
{
    if (head && kimi_ptr_ok(head, 16))
        memset(head, 0, 16);
}

/* x64 CONTEXT offsets (winnt.h); sizeof(CONTEXT) == 1232. */
#define CTX_CONTEXT_FLAGS 0x30
#define CTX_EFLAGS        0x44
#define CTX_RBX           0x90
#define CTX_RSP           0x98
#define CTX_RBP           0xA0
#define CTX_RSI           0xA8
#define CTX_RDI           0xB0
#define CTX_R12           0xD8
#define CTX_R13           0xE0
#define CTX_R14           0xE8
#define CTX_R15           0xF0
#define CTX_RIP           0xF8
#define CONTEXT_AMD64     0x00100000
#define CONTEXT_CONTROL   0x00000001
#define CONTEXT_INTEGER   0x00000002
#define CONTEXT_SEGMENTS  0x00000004

KIMI_WINAPI void shim_RtlCaptureContext(void *ctx)
{
    uint8_t *p = (uint8_t *)ctx;
    uint64_t rbx, rbp, rsi, rdi, r12, r13, r14, r15, rsp, flags;
    void *rip;

    if (!p || !kimi_ptr_ok(p, 1232))
        return;
    memset(p, 0, 1232);
#if defined(__x86_64__)
    __asm__ volatile("movq %%rbx, %0" : "=r"(rbx));
    __asm__ volatile("movq %%rbp, %0" : "=r"(rbp));
    __asm__ volatile("movq %%rsi, %0" : "=r"(rsi));
    __asm__ volatile("movq %%rdi, %0" : "=r"(rdi));
    __asm__ volatile("movq %%r12, %0" : "=r"(r12));
    __asm__ volatile("movq %%r13, %0" : "=r"(r13));
    __asm__ volatile("movq %%r14, %0" : "=r"(r14));
    __asm__ volatile("movq %%r15, %0" : "=r"(r15));
    __asm__ volatile("movq %%rsp, %0" : "=r"(rsp));
    __asm__ volatile("pushfq; popq %0" : "=r"(flags));
#else
    rbx = rbp = rsi = rdi = r12 = r13 = r14 = r15 = rsp = flags = 0;
#endif
    rip = __builtin_return_address(0);
    *(uint32_t *)(p + CTX_CONTEXT_FLAGS) =
        CONTEXT_AMD64 | CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_SEGMENTS;
    *(uint64_t *)(p + CTX_RBX) = rbx;
    *(uint64_t *)(p + CTX_RBP) = rbp;
    *(uint64_t *)(p + CTX_RSI) = rsi;
    *(uint64_t *)(p + CTX_RDI) = rdi;
    *(uint64_t *)(p + CTX_R12) = r12;
    *(uint64_t *)(p + CTX_R13) = r13;
    *(uint64_t *)(p + CTX_R14) = r14;
    *(uint64_t *)(p + CTX_R15) = r15;
    *(uint64_t *)(p + CTX_RSP) = rsp + 8; /* the caller's stack pointer */
    *(uint64_t *)(p + CTX_RIP) = (uint64_t)(uintptr_t)rip;
    *(uint64_t *)(p + CTX_EFLAGS) = flags;
    *(uint16_t *)(p + 0x38) = 0x33; /* SegCs */
    *(uint16_t *)(p + 0x3E) = 0x2B; /* SegFs */
    *(uint16_t *)(p + 0x40) = 0x2B; /* SegGs */
    *(uint16_t *)(p + 0x42) = 0x2B; /* SegSs */
}

KIMI_WINAPI void *shim_RtlLookupFunctionEntry(uint64_t pc, uint64_t *image_base,
                                              void *history_table)
{
    kimi_w32_ctx *c = kimi_ctx();

    (void)history_table;
    (void)pc;
    if (image_base && kimi_ptr_ok(image_base, 8))
        *image_base = (uint64_t)(uintptr_t)(c ? c->hinstance : 0);
    /* No .pdata parsing yet: every frame is treated as a leaf frame. */
    return NULL;
}

KIMI_WINAPI void *shim_RtlVirtualUnwind(w32_dword handler_type, uint64_t image_base,
                                        uint64_t pc, const void *function_entry, void *ctx,
                                        void **handler_data, uint64_t *establisher_frame,
                                        void *context_pointers)
{
    uint8_t *p = (uint8_t *)ctx;

    (void)handler_type;
    (void)image_base;
    (void)pc;
    (void)function_entry;
    (void)context_pointers;
    if (!p || !kimi_ptr_ok(p, 1232))
        return NULL;
    if (*(uint64_t *)(p + CTX_RSP) &&
        kimi_ptr_ok((const void *)(uintptr_t)*(uint64_t *)(p + CTX_RSP), 8)) {
        uint64_t rsp = *(uint64_t *)(p + CTX_RSP);
        uint64_t ret = *(uint64_t *)rsp;

        *(uint64_t *)(p + CTX_RIP) = ret;
        *(uint64_t *)(p + CTX_RSP) = rsp + 8;
    }
    if (handler_data && kimi_ptr_ok(handler_data, sizeof(void *)))
        *handler_data = NULL;
    if (establisher_frame && kimi_ptr_ok(establisher_frame, 8))
        *establisher_frame = *(uint64_t *)(p + CTX_RSP);
    return NULL;
}

KIMI_WINAPI void shim_RtlUnwindEx(void *target_frame, void *target_ip,
                                  void *exception_record, void *return_value,
                                  void *context_record, void *history_table)
{
    uint8_t *p = (uint8_t *)context_record;

    (void)exception_record;
    (void)return_value;
    (void)history_table;
    if (!p || !kimi_ptr_ok(p, 1232))
        return;
    if (target_ip)
        *(uint64_t *)(p + CTX_RIP) = (uint64_t)(uintptr_t)target_ip;
    if (target_frame)
        *(uint64_t *)(p + CTX_RSP) = (uint64_t)(uintptr_t)target_frame;
    /* Terminal state only: enough to leave a frame, not enough to run SEH
     * handlers (the loader has no exception dispatcher). */
}