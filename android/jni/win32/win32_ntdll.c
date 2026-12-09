/* win32_ntdll.c - the small, safe part of ntdll.dll.
 *
 * Every Windows binary of the last two decades ends up importing a handful of
 * Rtl helpers from ntdll: memory moves, version checks, the heap.  Those are
 * kernel-level primitives with exact, documented semantics, so they get real
 * implementations here instead of a stub.  Everything else that ntdll exports
 * is resolved to the shared honest-failure stub (see kimi_imports.c), which is
 * visible in the missing-import diagnostic rather than silently returning a
 * plausible value.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define NTERR_SUCCESS                 0
#define NTERR_NOT_IMPLEMENTED         0xC0000002u
#define NTERR_INVALID_INFO_CLASS      0xC0000003u
#define NTERR_BUFFER_TOO_SMALL        0xC0000023u
#define NTERR_INVALID_PARAMETER       0xC000000Du

#define VER_EQUAL         1
#define VER_GREATER       2
#define VER_GREATER_EQUAL 3
#define VER_LESS          4
#define VER_LESS_EQUAL    5

#define VER_MINORVERSION     0x0000001
#define VER_MAJORVERSION     0x0000002
#define VER_BUILDNUMBER      0x0000004
#define VER_PLATFORMID       0x0000008
#define VER_SERVICEPACKMINOR 0x0000010
#define VER_SERVICEPACKMAJOR 0x0000020
#define VER_SUITENAME        0x0000040
#define VER_PRODUCT_TYPE     0x0000080

/* The image the guest is running under.  RtlImageNtHeader and friends must
 * agree with shim_GetModuleHandle(NULL), so take the real base. */
static const uint8_t *guest_image_base(void)
{
    kimi_w32_ctx *c = kimi_ctx();

    return c ? (const uint8_t *)c->img.base : NULL;
}

KIMI_WINAPI void shim_RtlZeroMemory(void *dst, w32_size len)
{
    if (dst && len)
        memset(dst, 0, (size_t)len);
}

KIMI_WINAPI void shim_RtlFillMemory(void *dst, w32_size len, uint8_t fill)
{
    if (dst && len)
        memset(dst, fill, (size_t)len);
}

KIMI_WINAPI void shim_RtlFillMemory2(void *dst, w32_size len, w32_dword fill)
{
    if (dst && len)
        memset(dst, (int)(fill & 0xff), (size_t)len);
}

KIMI_WINAPI void shim_RtlCopyMemory(void *dst, const void *src, w32_size len)
{
    if (dst && src && len)
        memcpy(dst, src, (size_t)len);
}

KIMI_WINAPI void shim_RtlMoveMemory(void *dst, const void *src, w32_size len)
{
    if (dst && src && len)
        memmove(dst, src, (size_t)len);
}

KIMI_WINAPI w32_size shim_RtlCompareMemory(const void *a, const void *b, w32_size len)
{
    const uint8_t *pa = (const uint8_t *)a;
    const uint8_t *pb = (const uint8_t *)b;
    w32_size i;

    if (!a || !b)
        return 0;
    for (i = 0; i < len; i++)
        if (pa[i] != pb[i])
            return i;
    return len;
}

KIMI_WINAPI w32_size shim_RtlCompareMemoryUlong(const void *a, w32_size len, w32_dword value)
{
    const uint8_t *p = (const uint8_t *)a;
    w32_size i;

    if (!a)
        return 0;
    for (i = 0; i + 4 <= len; i += 4) {
        uint32_t v;

        memcpy(&v, p + i, 4);
        if (v != value)
            return i;
    }
    return len;
}

KIMI_WINAPI w32_bool shim_RtlEqualMemory(const void *a, const void *b, w32_size len)
{
    if (!a || !b)
        return 0;
    return memcmp(a, b, (size_t)len) == 0;
}

KIMI_WINAPI void *shim_RtlImageNtHeader(void *base)
{
    const uint8_t *p = (const uint8_t *)base;
    uint32_t lfanew;

    if (!p)
        p = guest_image_base();
    if (!p || !kimi_ptr_ok(p, 0x40))
        return NULL;
    if (p[0] != 'M' || p[1] != 'Z')
        return NULL;
    memcpy(&lfanew, p + 0x3C, 4);
    if (lfanew < 0x40 || lfanew > 0x1000)
        return NULL;
    if (!kimi_ptr_ok(p + lfanew, 4))
        return NULL;
    if (memcmp(p + lfanew, "PE\0\0", 4) != 0)
        return NULL;
    return (void *)(p + lfanew);
}

KIMI_WINAPI void *shim_RtlImageDirectoryEntryToData(void *base, w32_bool mapped, w32_dword dir,
                                                    w32_dword *size)
{
    const uint8_t *p = (const uint8_t *)base;
    uint8_t *nt;
    uint16_t magic;
    uint32_t nsections;
    uint32_t rva = 0;
    uint32_t bytes = 0;
    uint32_t opt_off;

    (void)mapped;
    if (size)
        *size = 0;
    nt = (uint8_t *)shim_RtlImageNtHeader((void *)p);
    if (!nt)
        return NULL;
    if (dir >= 16)
        return NULL;
    memcpy(&magic, nt + 24, 2);
    opt_off = 24;
    if (magic == 0x20b) {
        if (!kimi_ptr_ok(nt + 0x84, 4))
            return NULL;
        memcpy(&rva, nt + 0x70 + dir * 8 + 4, 4);
        memcpy(&bytes, nt + 0x70 + dir * 8, 4);
    } else if (magic == 0x10b) {
        memcpy(&rva, nt + 0x60 + dir * 8 + 4, 4);
        memcpy(&bytes, nt + 0x60 + dir * 8, 4);
    } else {
        return NULL;
    }
    (void)opt_off;
    if (rva == 0 || bytes == 0)
        return NULL;
    /* Directory entries are RVAs: translate through the section table so
     * callers get a host pointer into the mapped image. */
    {
        uint16_t nsec;
        uint16_t optsize;
        const uint8_t *sec;

        memcpy(&nsec, nt + 6, 2);
        memcpy(&optsize, nt + 20, 2);
        sec = nt + 24 + optsize;
        {
            uint16_t i;
            for (i = 0; i < nsec; i++, sec += 40) {
                uint32_t vsize, vaddr, rawsize, rawptr;

                memcpy(&vsize, sec + 8, 4);
                memcpy(&vaddr, sec + 12, 4);
                memcpy(&rawsize, sec + 16, 4);
                memcpy(&rawptr, sec + 20, 4);
                (void)vsize;
                if (rva >= vaddr && rva < vaddr + rawsize) {
                    if (size)
                        *size = bytes;
                    return (void *)(p + rawptr + (rva - vaddr));
                }
            }
        }
    }
    if (size)
        *size = bytes;
    return (void *)(p + rva);
}

KIMI_WINAPI void *shim_RtlPcToFileHeader(void *pc, void **base)
{
    if (base)
        *base = (void *)guest_image_base();
    (void)pc;
    return (void *)guest_image_base();
}

KIMI_WINAPI w32_dword shim_RtlGetVersion(void *info)
{
    uint8_t *p = (uint8_t *)info;
    uint32_t major = 10, minor = 0, build = 19045, platform = 2;
    uint16_t zero[64];

    if (!p || !kimi_ptr_ok(p, 276))
        return NTERR_INVALID_PARAMETER;
    memset(zero, 0, sizeof(zero));
    memcpy(p + 4, &major, 4);
    memcpy(p + 8, &minor, 4);
    memcpy(p + 12, &build, 4);
    memcpy(p + 16, &platform, 4);
    memcpy(p + 20, zero, 128);
    return NTERR_SUCCESS;
}

/* RtlVerifyVersionInfo answers "is the running OS at least/most X" from a
 * caller-filled OSVERSIONINFOEXW plus a condition mask.  Each bit of
 * TypeMask selects one field; the matching 8-bit group of ConditionMask holds
 * VER_* comparison operators. */
static int cond_ok(uint64_t a, uint64_t b, unsigned op)
{
    switch (op) {
    case 0:
    case VER_EQUAL:
        return a == b;
    case VER_GREATER:
        return a > b;
    case VER_GREATER_EQUAL:
        return a >= b;
    case VER_LESS:
        return a < b;
    case VER_LESS_EQUAL:
        return a <= b;
    default:
        return a == b;
    }
}

KIMI_WINAPI w32_dword shim_RtlVerifyVersionInfo(const void *info, w32_dword type_mask,
                                                uint64_t cond_mask)
{
    const uint8_t *p = (const uint8_t *)info;
    uint32_t major = 10, minor = 0, build = 19045, platform = 2, sp_major = 0, sp_minor = 0;
    uint16_t product = 1, suite = 0x100;

    if (!p || !kimi_ptr_ok(p, 276))
        return NTERR_INVALID_PARAMETER;
    if (type_mask & VER_MAJORVERSION) {
        uint32_t v;

        memcpy(&v, p + 4, 4);
        if (!cond_ok(major, v, (unsigned)(cond_mask >> 0) & 7))
            return 1 /* STATUS_REVISION_MISMATCH */;
    }
    if (type_mask & VER_MINORVERSION) {
        uint32_t v;

        memcpy(&v, p + 8, 4);
        if (!cond_ok(minor, v, (unsigned)(cond_mask >> 8) & 7))
            return 1;
    }
    if (type_mask & VER_BUILDNUMBER) {
        uint32_t v;

        memcpy(&v, p + 12, 4);
        if (!cond_ok(build, v, (unsigned)(cond_mask >> 16) & 7))
            return 1;
    }
    if (type_mask & VER_PLATFORMID) {
        uint32_t v;

        memcpy(&v, p + 16, 4);
        if (!cond_ok(platform, v, (unsigned)(cond_mask >> 24) & 7))
            return 1;
    }
    if (type_mask & VER_SERVICEPACKMAJOR) {
        uint16_t v;

        memcpy(&v, p + 148, 2);
        if (!cond_ok(sp_major, v, (unsigned)(cond_mask >> 32) & 7))
            return 1;
    }
    if (type_mask & VER_SERVICEPACKMINOR) {
        uint16_t v;

        memcpy(&v, p + 150, 2);
        if (!cond_ok(sp_minor, v, (unsigned)(cond_mask >> 40) & 7))
            return 1;
    }
    if (type_mask & VER_PRODUCT_TYPE) {
        uint16_t v;

        memcpy(&v, p + 154, 2);
        if (!cond_ok(product, v, (unsigned)(cond_mask >> 48) & 7))
            return 1;
    }
    if (type_mask & VER_SUITENAME) {
        uint16_t v;

        memcpy(&v, p + 152, 2);
        if (!cond_ok(suite, v, (unsigned)(cond_mask >> 56) & 7))
            return 1;
    }
    return NTERR_SUCCESS;
}

KIMI_WINAPI void *shim_RtlAllocateHeap(w32_handle heap, w32_dword flags, w32_size size)
{
    (void)heap;
    (void)flags;
    return kimi_heap_alloc((size_t)size, 16);
}

KIMI_WINAPI w32_bool shim_RtlFreeHeap(w32_handle heap, w32_dword flags, void *ptr)
{
    (void)heap;
    (void)flags;
    if (ptr)
        kimi_heap_free(ptr);
    return 1;
}

KIMI_WINAPI void *shim_RtlReAllocateHeap(w32_handle heap, w32_dword flags, void *ptr, w32_size size)
{
    (void)heap;
    (void)flags;
    return kimi_heap_realloc(ptr, (size_t)size);
}

KIMI_WINAPI w32_size shim_RtlSizeHeap(w32_handle heap, w32_dword flags, const void *ptr)
{
    (void)heap;
    (void)flags;
    return (w32_size)kimi_heap_size((void *)ptr);
}

KIMI_WINAPI w32_dword shim_RtlGetLastWin32Error(void)
{
    return kimi_get_last_error(kimi_ctx());
}

KIMI_WINAPI void shim_RtlSetLastWin32Error(w32_dword err)
{
    kimi_set_last_error(kimi_ctx(), err);
}

KIMI_WINAPI void shim_RtlRestoreLastWin32Error(w32_dword err)
{
    kimi_set_last_error(kimi_ctx(), err);
}

/* UNICODE_STRING on x64: uint16 Length, uint16 MaximumLength, pad, wchar*}. */
KIMI_WINAPI void shim_RtlInitUnicodeString(void *dst, const uint16_t *src)
{
    uint8_t *d = (uint8_t *)dst;
    uint16_t len = 0;

    if (!d || !kimi_ptr_ok(d, 16))
        return;
    if (src) {
        while (src[len])
            len++;
    }
    memcpy(d + 0, &len, 2);
    memcpy(d + 2, &(uint16_t){(uint16_t)(src ? (len + 1) * 2 : 2)}, 2);
    {
        uintptr_t buf = (uintptr_t)src;
        memcpy(d + 8, &buf, 8);
    }
}

KIMI_WINAPI w32_dword shim_RtlMultiByteToUnicodeN(uint16_t *dst, w32_dword max_bytes,
                                                  w32_dword *written, const char *src,
                                                  w32_dword src_bytes)
{
    size_t units;
    w32_size cap = max_bytes / 2;

    if (written)
        *written = 0;
    if (!src || !src_bytes)
        return NTERR_SUCCESS;
    if (!dst || cap == 0)
        return NTERR_BUFFER_TOO_SMALL;
    units = kimi_utf8_to_utf16(src, dst, (size_t)cap + 1);
    if (units > cap)
        units = cap;
    if (written)
        *written = (w32_dword)(units * 2);
    return NTERR_SUCCESS;
}

KIMI_WINAPI w32_dword shim_RtlUnicodeToMultiByteN(char *dst, w32_dword max_bytes,
                                                  w32_dword *written, const uint16_t *src,
                                                  w32_dword src_bytes)
{
    size_t units = src_bytes / 2;
    size_t n;

    if (written)
        *written = 0;
    if (!src || units == 0)
        return NTERR_SUCCESS;
    n = kimi_utf16_to_utf8(src, units, dst && max_bytes ? dst : NULL,
                           max_bytes ? (size_t)max_bytes + 1 : 0);
    if (n == (size_t)-1)
        return NTERR_INVALID_PARAMETER;
    if (dst && max_bytes && n > max_bytes) {
        /* Truncate on a UTF-16 boundary like the kernel does. */
        n = max_bytes;
        while (n > 0 && (((uint8_t)dst[n]) & 0xC0) == 0x80)
            n--;
        dst[n] = '\0';
    }
    if (written)
        *written = (w32_dword)n;
    return NTERR_SUCCESS;
}

KIMI_WINAPI w32_dword shim_RtlUnicodeToOemN(char *dst, w32_dword max_bytes, w32_dword *written,
                                            const uint16_t *src, w32_dword src_bytes)
{
    return shim_RtlUnicodeToMultiByteN(dst, max_bytes, written, src, src_bytes);
}

KIMI_WINAPI w32_dword shim_RtlOemStringToUnicodeString(void *dst, const char *src,
                                                       uint8_t allocate)
{
    uint16_t tmp[1024];
    size_t units;
    w32_dword written = 0;

    (void)allocate;
    units = kimi_utf8_to_utf16(src ? src : "", tmp, 1023);
    tmp[units] = 0;
    shim_RtlInitUnicodeString(dst, tmp);
    (void)written;
    return NTERR_SUCCESS;
}

KIMI_WINAPI w32_bool shim_RtlTimeToSecondsSince1970(const uint64_t *nt_time, w32_dword *secs)
{
    uint64_t t;

    if (!nt_time || !secs)
        return 0;
    t = *nt_time;
    if (t < 116444736000000000ull)
        return 0;
    *secs = (w32_dword)((t - 116444736000000000ull) / 10000000ull);
    return 1;
}

KIMI_WINAPI w32_dword shim_NtQuerySystemTime(uint64_t *out)
{
    struct timespec ts;

    if (!out)
        return NTERR_INVALID_PARAMETER;
    clock_gettime(CLOCK_REALTIME, &ts);
    *out = (uint64_t)(ts.tv_sec + 11644473600ll) * 10000000ull +
           (uint64_t)(ts.tv_nsec / 100);
    return NTERR_SUCCESS;
}

KIMI_WINAPI w32_dword shim_NtQuerySystemInformationEx(w32_dword cls, const void *in,
                                                       w32_dword in_len, void *out, w32_dword out_len,
                                                       w32_dword *ret_len)
{
    (void)cls;
    (void)in;
    (void)in_len;
    (void)out;
    (void)out_len;
    if (ret_len && kimi_ptr_ok(ret_len, 4))
        *ret_len = 0;
    return NTERR_INVALID_INFO_CLASS;
}

KIMI_WINAPI w32_dword shim_NtQuerySystemInformation(w32_dword cls, void *out, w32_dword out_len,
                                                    w32_dword *ret_len)
{
    return shim_NtQuerySystemInformationEx(cls, NULL, 0, out, out_len, ret_len);
}

KIMI_WINAPI w32_dword shim_NtQueryInformationProcess(w32_handle proc, w32_dword cls, void *out,
                                                     w32_dword out_len, w32_dword *ret_len)
{
    (void)proc;
    if (ret_len && kimi_ptr_ok(ret_len, 4))
        *ret_len = 0;
    if (cls == 0 /* ProcessBasicInformation */ && out && out_len >= 48) {
        /* 0: ExitStatus, 8: PebBaseAddress, 16: AffinityMask, 24: BasePriority,
         * 32: UniqueProcessId, 40: InheritedFromUniqueProcessId */
        memset(out, 0, 48);
        memcpy((uint8_t *)out + 32, &(uintptr_t){(uintptr_t)getpid()}, 8);
        return NTERR_SUCCESS;
    }
    return NTERR_INVALID_INFO_CLASS;
}

KIMI_WINAPI w32_dword shim_NtClose(w32_handle h)
{
    (void)h;
    return NTERR_SUCCESS;
}

KIMI_WINAPI w32_dword shim_RtlNtStatusToDosError(w32_dword status)
{
    if ((int32_t)status >= 0)
        return status;
    switch (status) {
    case NTERR_INVALID_PARAMETER:
        return 87;
    case NTERR_NOT_IMPLEMENTED:
        return 120;
    case NTERR_BUFFER_TOO_SMALL:
        return 122;
    case NTERR_INVALID_INFO_CLASS:
        return 87;
    default:
        return 31; /* ERROR_GEN_FAILURE */
    }
}

/* "Not a debugger" is the truthful answer: DbgPrint output has nowhere to go
 * unless a kernel debugger is attached. */
KIMI_WINAPI w32_dword shim_DbgPrint(void)
{
    return 0;
}

KIMI_WINAPI w32_dword shim_DbgPrintEx(void)
{
    return 0;
}

KIMI_WINAPI void shim_WinSqmIncrementDWORD(w32_dword data, w32_dword flag, w32_dword size)
{
    (void)data;
    (void)flag;
    (void)size;
}

KIMI_WINAPI void shim_RtlUnwind(void)
{
    kimi_dbg("RtlUnwind: exception unwinding is not implemented\n");
}

KIMI_WINAPI void shim_RtlRestoreContext(void)
{
    kimi_dbg("RtlRestoreContext: exception unwinding is not implemented\n");
}

KIMI_WINAPI w32_dword shim_NtCreateFile(void)
{
    return NTERR_NOT_IMPLEMENTED;
}

KIMI_WINAPI w32_dword shim_NtOpenFile(void)
{
    return NTERR_NOT_IMPLEMENTED;
}

KIMI_WINAPI w32_dword shim_NtQueryVolumeInformationFile(void)
{
    return NTERR_NOT_IMPLEMENTED;
}

KIMI_WINAPI w32_dword shim_NtQueryInformationFile(void)
{
    return NTERR_NOT_IMPLEMENTED;
}

KIMI_WINAPI w32_dword shim_NtQueryDirectoryFile(void)
{
    return NTERR_NOT_IMPLEMENTED;
}

void kimi_ntdll_attach(kimi_w32_ctx *c)
{
    (void)c;
}