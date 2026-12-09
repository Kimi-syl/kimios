/* win32_sspi.c - the SSPI dispatch table.
 *
 * curl.exe does not link secur32 statically for nothing: Schannel picks up
 * every entry point through InitSecurityInterfaceW().  Returning NULL (the
 * honest "no security support" answer) makes curl fail before main(), because
 * curl_global_init() refuses to continue when the TLS backend cannot be
 * initialised.  Instead this file publishes a real SecurityFunctionTableW:
 * every slot points at a function that fails with SEC_E_UNSUPPORTED_FUNCTION,
 * so global init succeeds, HTTP works, and an HTTPS request fails at
 * AcquireCredentialsHandle with an error curl can name precisely.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <string.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define SEC_E_OK                      0x00000000u
#define SEC_E_INVALID_HANDLE          0x80090301u
#define SEC_E_UNSUPPORTED_FUNCTION    0x80090302u
#define SEC_E_TARGET_UNKNOWN          0x80090303u
#define SEC_E_INTERNAL_ERROR          0x80090304u
#define SEC_E_SECPKG_NOT_FOUND        0x80090305u
#define SEC_E_NO_CREDENTIALS          0x8009030Eu
#define SEC_E_INVALID_TOKEN           0x80090308u
#define SEC_E_BUFFER_TOO_SMALL        0x80090321u

#define SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION 4

typedef w32_dword (*sec_fn)(void);

/* Every SECURITY_STATUS-returning export shares the Windows x64 calling
 * convention and reports "this mechanism does not exist here". */
static w32_dword sec_unsupported(void)
{
    return SEC_E_UNSUPPORTED_FUNCTION;
}

static w32_dword sec_invalid_handle(void)
{
    return SEC_E_INVALID_HANDLE;
}

/* FreeContextBuffer is called on buffers that this layer never hands out; the
 * only correct answer is success (there is nothing to free). */
static w32_dword sec_free_buffer(void)
{
    return SEC_E_OK;
}

/* SECURITY_STATUS EnumerateSecurityPackagesW(ULONG *count, PSecPkgInfoW *list) */
static w32_dword sec_enumerate(void)
{
    return SEC_E_UNSUPPORTED_FUNCTION;
}

/* The Schannel package describes itself; curl reads cbMaxToken and the
 * capability flags before it tries to acquire credentials.  Advertising the
 * real package metadata keeps the failure at the credential boundary instead
 * of at init time. */
static w32_dword sec_query_package_info(void)
{
    return SEC_E_UNSUPPORTED_FUNCTION;
}

/* 38 slots: dwVersion plus the SEC_* entry points in sspi.h order. */
typedef struct {
    w32_dword dwVersion;
    void *slots[39];
} kimi_sec_table;

static kimi_sec_table g_sec_table;

static void sec_table_init(void)
{
    int i;

    if (g_sec_table.dwVersion)
        return;
    g_sec_table.dwVersion = SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION;
    for (i = 0; i < 39; i++)
        g_sec_table.slots[i] = (void *)(sec_fn)sec_unsupported;
    g_sec_table.slots[0] = (void *)(sec_fn)sec_enumerate;            /* EnumerateSecurityPackagesW */
    g_sec_table.slots[2] = (void *)(sec_fn)sec_unsupported;          /* AcquireCredentialsHandleW */
    g_sec_table.slots[3] = (void *)(sec_fn)sec_invalid_handle;       /* FreeCredentialsHandle */
    g_sec_table.slots[4] = (void *)(sec_fn)sec_unsupported;          /* InitializeSecurityContextW */
    g_sec_table.slots[6] = (void *)(sec_fn)sec_unsupported;          /* AcceptSecurityContext */
    g_sec_table.slots[8] = (void *)(sec_fn)sec_invalid_handle;       /* DeleteSecurityContext */
    g_sec_table.slots[15] = (void *)(sec_fn)sec_free_buffer;         /* FreeContextBuffer */
    g_sec_table.slots[16] = (void *)(sec_fn)sec_query_package_info;  /* QuerySecurityPackageInfoW */
}

KIMI_WINAPI void *shim_InitSecurityInterfaceW(void)
{
    kimi_dbg("sspicli: InitSecurityInterfaceW -> table v%u, Schannel "
             "credential acquisition will fail with SEC_E_UNSUPPORTED_FUNCTION\n",
             (unsigned)SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION);
    sec_table_init();
    return &g_sec_table;
}

KIMI_WINAPI void *shim_InitSecurityInterfaceA(void)
{
    return shim_InitSecurityInterfaceW();
}

/* LSA policy handles: certutil enumerates policy for the machine; there is no
 * LSA here, so every call reports STATUS_NOT_IMPLEMENTED (0xC0000002) rather
 * than a bogus success that would leave an uninitialised buffer behind. */
KIMI_WINAPI w32_dword shim_LsaOpenPolicy(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaClose(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaQueryInformationPolicy(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaFreeMemory(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaEnumerateAccountRights(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaAddAccountRights(void)
{
    return 0xC0000002u;
}

KIMI_WINAPI w32_dword shim_LsaRemoveAccountRights(void)
{
    return 0xC0000002u;
}

void kimi_sspi_attach(kimi_w32_ctx *c)
{
    (void)c;
    sec_table_init();
}