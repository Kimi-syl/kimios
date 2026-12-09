/* KimiOS Windows compatibility layer - bcrypt.dll.
 *
 * Only BCryptGenRandom is imported by curl.exe.  It is a real CSPRNG: the bytes
 * come from the kernel (getrandom) or, where that call is unavailable, from
 * /dev/urandom.  No deterministic PRNG is ever used to answer a request that
 * the guest believes is cryptographically random.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#include <sys/syscall.h>

#include "win32_internal.h"

#define BCRYPT_USE_SYSTEM_PREFERRED_RNG 0x00000002

#define STATUS_SUCCESS              ((int32_t)0x00000000)
#define STATUS_INVALID_HANDLE       ((int32_t)0xC0000008)
#define STATUS_INVALID_PARAMETER    ((int32_t)0xC000000D)

int kimi_fill_random(uint8_t *buf, size_t len)
{
    size_t done = 0;

    while (done < len) {
        ssize_t n;
#if defined(SYS_getrandom)
        n = (ssize_t)syscall(SYS_getrandom, buf + done, len - done, 0);
#else
        n = -1;
        errno = ENOSYS;
#endif
        if (n > 0) {
            done += (size_t)n;
            continue;
        }
        if (n < 0 && errno == EINTR)
            continue;
        break;
    }
    if (done == len)
        return 0;
    {
        int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
        ssize_t n;

        if (fd < 0)
            return -1;
        while (done < len) {
            n = read(fd, buf + done, len - done);
            if (n < 0 && errno == EINTR)
                continue;
            if (n <= 0) {
                close(fd);
                return -1;
            }
            done += (size_t)n;
        }
        close(fd);
    }
    return 0;
}

KIMI_WINAPI int32_t shim_BCryptGenRandom(void *algorithm, uint8_t *buffer, uint32_t length,
                                         uint32_t flags)
{
    if (!buffer && length != 0)
        return STATUS_INVALID_PARAMETER;
    if (flags & ~BCRYPT_USE_SYSTEM_PREFERRED_RNG)
        return STATUS_INVALID_PARAMETER;
    if (!algorithm && !(flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG))
        return STATUS_INVALID_HANDLE;
    if (length == 0)
        return STATUS_SUCCESS;
    if (!kimi_ptr_ok(buffer, length))
        return STATUS_INVALID_PARAMETER;
    if (kimi_fill_random(buffer, length) != 0) {
        kimi_dbg("bcrypt: no kernel entropy source available");
        return STATUS_INVALID_PARAMETER;
    }
    return STATUS_SUCCESS;
}

/* Legacy CryptoAPI RNG, imported by OpenSSL on Windows (libcrypto imports
 * CryptGenRandom/CryptAcquireContextW/CryptReleaseContext from ADVAPI32 and
 * seeds its DRBG from it).  The provider handle is an opaque non-NULL token:
 * the bytes come from the kernel CSPRNG, never from a deterministic PRNG. */
#define CRYPT_VERIFYCONTEXT 0xF0000000u
#define CRYPT_DELETEKEYSET  0x00000010u

KIMI_WINAPI w32_bool shim_CryptAcquireContextW(void **prov, const uint16_t *container,
                                               const uint16_t *provider, w32_dword type,
                                               w32_dword flags)
{
    (void)container;
    (void)provider;
    (void)type;
    if (!prov || !kimi_ptr_ok(prov, sizeof(void *))) {
        kimi_set_last_error(kimi_ctx(), 87 /* ERROR_INVALID_PARAMETER */);
        return 0;
    }
    if (flags & CRYPT_DELETEKEYSET) {
        *prov = NULL;
        return 1;
    }
    *prov = (void *)(uintptr_t)1;
    return 1;
}

KIMI_WINAPI w32_bool shim_CryptAcquireContextA(void **prov, const char *container,
                                               const char *provider, w32_dword type,
                                               w32_dword flags)
{
    (void)container;
    (void)provider;
    return shim_CryptAcquireContextW(prov, NULL, NULL, type, flags);
}

KIMI_WINAPI w32_bool shim_CryptReleaseContext(void *prov, w32_dword flags)
{
    (void)prov;
    (void)flags;
    return 1;
}

KIMI_WINAPI w32_bool shim_CryptGenRandom(void *prov, w32_dword length, uint8_t *buffer)
{
    (void)prov;
    if (length != 0) {
        if (!buffer || !kimi_ptr_ok(buffer, length)) {
            kimi_set_last_error(kimi_ctx(), 87 /* ERROR_INVALID_PARAMETER */);
            return 0;
        }
        if (kimi_fill_random(buffer, (size_t)length) != 0) {
            kimi_dbg("cryptoapi: no kernel entropy source available\n");
            kimi_set_last_error(kimi_ctx(), 87 /* ERROR_INVALID_PARAMETER */);
            return 0;
        }
    }
    return 1;
}
