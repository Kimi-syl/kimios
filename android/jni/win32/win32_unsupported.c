/* KimiOS Windows compatibility layer - honest failure modules.
 *
 * curl.exe imports a few certificate, crypto and network-interface helpers that
 * this layer cannot provide: there is no certificate store, no TLS and no host
 * adapter enumeration.  Rather than returning plausible-looking success, every
 * entry point here fails with the documented "not implemented" status so a
 * caller can branch on it and print an accurate diagnostic.
 *
 * The module keys are real (see kimi_module_key): crypt32, cryptoapi, iphlpapi
 * and sspicli.  Their exported names resolve; only the behaviour is missing.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <string.h>

#include "win32_internal.h"

#define ERROR_CALL_NOT_IMPLEMENTED 120

#define UNSUP_BOOL(name)                                     \
    KIMI_WINAPI w32_bool name(void)                    \
    {                                                        \
        kimi_set_last_error(kimi_ctx(), ERROR_CALL_NOT_IMPLEMENTED); \
        return 0;                                            \
    }

#define UNSUP_PTR(name)                                      \
    KIMI_WINAPI void *name(void)                       \
    {                                                        \
        kimi_set_last_error(kimi_ctx(), ERROR_CALL_NOT_IMPLEMENTED); \
        return NULL;                                         \
    }

#define UNSUP_DWORD(name)                                    \
    KIMI_WINAPI w32_dword name(void)                   \
    {                                                        \
        kimi_set_last_error(kimi_ctx(), ERROR_CALL_NOT_IMPLEMENTED); \
        return 0;                                            \
    }

#define UNSUP_VOID(name)                                     \
    KIMI_WINAPI void name(void)                        \
    {                                                        \
        kimi_set_last_error(kimi_ctx(), ERROR_CALL_NOT_IMPLEMENTED); \
    }

/* ---- crypt32: no certificate store, no chain engine, no PFX import ---- */
UNSUP_BOOL(shim_CryptDecodeObjectEx)
UNSUP_BOOL(shim_CertFreeCertificateContext)
UNSUP_BOOL(shim_CertCloseStore)
UNSUP_BOOL(shim_CertGetCertificateChain)
UNSUP_PTR(shim_CertFindCertificateInStore)
UNSUP_PTR(shim_CertOpenStore)
UNSUP_PTR(shim_CertFindExtension)
UNSUP_VOID(shim_CertFreeCertificateChainEngine)
UNSUP_BOOL(shim_CertAddCertificateContextToStore)
UNSUP_BOOL(shim_CryptQueryObject)
UNSUP_BOOL(shim_CertCreateCertificateChainEngine)
UNSUP_DWORD(shim_CertGetNameStringW)
UNSUP_VOID(shim_CertFreeCertificateChain)
UNSUP_PTR(shim_CertEnumCertificatesInStore)
UNSUP_BOOL(shim_CryptStringToBinaryW)
UNSUP_PTR(shim_PFXImportCertStore)

/* ---- api-ms-win-security-cryptoapi: no CSP provider or hash objects ---- */
UNSUP_BOOL(shim_CryptAcquireContextW)
UNSUP_BOOL(shim_CryptDestroyHash)
UNSUP_BOOL(shim_CryptCreateHash)
UNSUP_BOOL(shim_CryptHashData)
UNSUP_BOOL(shim_CryptReleaseContext)
UNSUP_BOOL(shim_CryptGetHashParam)

/* ---- iphlpapi: the guest has no host adapter table ---- */
UNSUP_DWORD(shim_if_nametoindex)

/* ---- ulib.dll / ntdll.dll: machine-level helper surfaces ----
 *
 * ulib.dll is the Vista+ user-mode helper library that a few System32
 * binaries (fc.exe, more.com) import wholesale for its C++ template
 * helpers; there is no documented stable export set to implement.  ntdll is
 * handled by win32_ntdll.c for the safe Rtl* primitives, and everything else
 * it exports lands on the shared stub below.  Both modules are accepted as
 * module keys so the loader can bind them; only the symbols that matter are
 * real, and kimi_linked_stub reports the rest honestly.
 */

/* ---- wldap32: curl links LDAP but no program needs it on this OS ----
 *
 * Windows curl imports the whole LDAP client, so refusing the module would
 * make every `curl` invocation fail before main() even when the URL is https.
 * Rather than enumerate a few dozen LDAP entry points, members of this module
 * resolve to one shared stub that reports ERROR_CALL_NOT_IMPLEMENTED; the
 * protocols list simply fails to bind when something actually asks for LDAP.
 */
KIMI_WINAPI uintptr_t kimi_linked_stub(void)
{
    kimi_set_last_error(kimi_ctx(), ERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

int kimi_module_linked_stub(const char *key)
{
    /* These modules are linked in by real System32 binaries without any of
     * their exports being required for the program's primary job: whatever is
     * not implemented below resolves to the honest-failure stub, which
     * returns 0 and sets ERROR_CALL_NOT_IMPLEMENTED.
     * crypt32/cryptoapi/iphlpapi/sspicli/bcrypt are honest-failure modules too:
     * their UNSUP_* table covers the common entry points and everything else
     * falls back to the same stub, so a program that touches one rare API
     * still starts and can report a precise error. */
    return strcmp(key, "wldap32") == 0 || strcmp(key, "ntdll") == 0 ||
           strcmp(key, "ulib") == 0 || strcmp(key, "advapi32") == 0 ||
           strcmp(key, "user32") == 0 || strcmp(key, "version") == 0 ||
           strcmp(key, "shlwapi") == 0 || strcmp(key, "crypt32") == 0 ||
           strcmp(key, "cryptoapi") == 0 || strcmp(key, "iphlpapi") == 0 ||
           strcmp(key, "sspicli") == 0 || strcmp(key, "bcrypt") == 0;
}