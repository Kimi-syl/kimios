/* KimiOS Windows compatibility layer - import resolution.
 *
 * The shim table is generated from KIMI_W32_SHIMS so the exported set and the
 * implemented set can never drift apart.  Image import descriptors are walked
 * in order; each IAT slot is patched with the address of the matching shim.
 * Unresolved names are collected and reported together, and the load is
 * aborted with KIMI_W32_ERR_IMPORT - never with a crash later at call time.
 */
#define _GNU_SOURCE
#include "win32_internal.h"
#include "win32_shims.h"

#include <stdlib.h>
#include <string.h>

#define X(mod, name, fn) {#mod, #name, (void *)(fn), 0},
#define O(mod, ord, name, fn) {#mod, #name, (void *)(fn), (uint16_t)(ord)},
const kimi_shim kimi_shims[] = {KIMI_W32_SHIMS(X) KIMI_W32_ORDINALS(O)};
#undef X
#undef O

const size_t kimi_shim_count = sizeof(kimi_shims) / sizeof(kimi_shims[0]);

/* ---------------------------------------------------------- table lookup */

const kimi_shim *kimi_shim_find(const char *module_key, const char *name)
{
    size_t i;

    if (!module_key || !name)
        return NULL;
    for (i = 0; i < kimi_shim_count; i++) {
        if (strcmp(kimi_shims[i].module, module_key) == 0 &&
            strcmp(kimi_shims[i].name, name) == 0)
            return &kimi_shims[i];
    }
    return NULL;
}

const kimi_shim *kimi_shim_find_ordinal(const char *module_key, unsigned ord)
{
    size_t i;

    if (!module_key || !ord)
        return NULL;
    for (i = 0; i < kimi_shim_count; i++) {
        if (strcmp(kimi_shims[i].module, module_key) == 0 &&
            kimi_shims[i].ordinal == ord)
            return &kimi_shims[i];
    }
    return NULL;
}

int kimi_module_key(const char *dll_name, char *out, size_t cap)
{
    const char *base = dll_name ? dll_name : "";
    const char *p;
    size_t n = 0;

    for (p = base; *p; p++) {
        if (*p == '/' || *p == '\\')
            base = p + 1;
    }
    while (*base && n + 1 < cap) {
        char ch = *base++;

        if (ch >= 'A' && ch <= 'Z')
            ch = (char)(ch - 'A' + 'a');
        out[n++] = ch;
    }
    out[n] = '\0';
    if (n > 4 && strcmp(out + n - 4, ".dll") == 0)
        out[n - 4] = '\0';

    /* Fold the API set / implementation DLLs we substitute.
     *
     * Modern MSVC binaries never import kernel32/ucrtbase directly: the
     * linker emits API-set names such as `api-ms-win-core-file-l1-1-0.dll`
     * or `api-ms-win-crt-stdio-l1-1-0.dll`.  Wine resolves an API set to the
     * real module that implements it; we only implement the kernel32, UCRT
     * and ws2 surfaces, so fold `api-ms-win-core-winsock-*` and ws2_32 onto
     * ws2, every other `api-ms-win-core-*` set onto kernel32 and every
     * `api-ms-win-crt-*` set onto ucrt.  The winsock test comes first because
     * api-ms-win-core-winsock-* is also api-ms-win-core*.
     *
     * Every other module is left alone: folding, say, user32 onto kernel32
     * would only rename the missing imports and lie about which DLL is
     * needed.  The missing list below names the real module instead. */
    if (strncmp(out, "api-ms-win-core-winsock", 23) == 0 ||
        strcmp(out, "ws2_32") == 0 || strcmp(out, "wsock32") == 0)
        strcpy(out, "ws2");
    else if (strncmp(out, "api-ms-win-crt", 14) == 0)
        strcpy(out, "ucrt");
    else if (strncmp(out, "api-ms-win-security-cryptoapi", 29) == 0)
        strcpy(out, "cryptoapi");
    else if (strncmp(out, "api-ms-win-core", 15) == 0)
        strcpy(out, "kernel32");
    else if (strcmp(out, "ucrtbase") == 0)
        strcpy(out, "ucrt");
    else if (strcmp(out, "kernelbase") == 0)
        strcpy(out, "kernel32");

    /* This function only canonicalises the module name.  Whether the layer
     * actually binds the resulting key is decided in exactly one place,
     * kimi_module_supported(), so the two lists cannot drift apart. */
    return 0;
}

int kimi_module_supported(const char *key)
{
    static const char *const accepted[] = {
        "kernel32", "msvcrt",  "ucrt",    "ws2",     "bcrypt",
        "crypt32",  "cryptoapi", "iphlpapi", "sspicli", "wldap32",
        "ntdll",    "ulib",    "advapi32", "user32", "version",
        "shlwapi",
    };
    size_t i;

    for (i = 0; i < sizeof(accepted) / sizeof(accepted[0]); i++)
        if (strcmp(key, accepted[i]) == 0)
            return 1;
    return 0;
}

/* ------------------------------------------------------------ resolution */


static uint32_t rd32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static uint64_t rd64(const uint8_t *p)
{
    return (uint64_t)rd32(p) | ((uint64_t)rd32(p + 4) << 32);
}

#define DIR_IMPORT 1

typedef struct missing_list {
    char names[48][160];
    int count;
    int overflow;
} missing_list;

static void add_missing(missing_list *m, const char *module, const char *name,
                        unsigned ordinal)
{
    if (m->count >= 48) {
        m->overflow = 1;
        return;
    }
    if (name)
        snprintf(m->names[m->count], sizeof(m->names[0]), "%s!%s", module, name);
    else
        snprintf(m->names[m->count], sizeof(m->names[0]), "%s!#%u", module, ordinal);
    m->count++;
}

int kimi_import_resolve(kimi_w32_ctx *c, kimi_pe_image *img)
{
    const uint8_t *desc;
    size_t i, remaining;
    missing_list missing;
    int rc = 0;

    memset(&missing, 0, sizeof(missing));
    if (img->dir_count <= DIR_IMPORT || img->dirs[DIR_IMPORT].rva == 0)
        return 0;

    remaining = img->dirs[DIR_IMPORT].size / 20;
    if (remaining == 0 || remaining > 512)
        remaining = 512;

    desc = img->base + img->dirs[DIR_IMPORT].rva;
    for (i = 0; i < remaining; i++, desc += 20) {
        uint32_t name_rva = rd32(desc + 12);
        uint32_t oft = rd32(desc + 0);
        uint32_t ft = rd32(desc + 16);
        char key[64];
        char dll_name[128];
        const uint8_t *thunk;
        uint64_t *iat;
        size_t j;

        if (name_rva == 0)
            break; /* end of descriptor array */
        if (name_rva >= img->size_image || ft >= img->size_image) {
            return kimi_err(c, KIMI_W32_ERR_FORMAT,
                            "image import descriptor %u points outside the image\n",
                            (unsigned)i);
        }
        for (j = 0; j + 1 < sizeof(dll_name); j++) {
            dll_name[j] = (char)img->base[name_rva + j];
            if (!dll_name[j])
                break;
        }
        dll_name[sizeof(dll_name) - 1] = '\0';
        kimi_module_key(dll_name, key, sizeof(key));

        if (!kimi_module_supported(key)) {
            /* Report every module the image needs in one pass instead of
             * dying on the first: a diagnostic that only names one missing
             * DLL per build/run cycle is useless.  The `!*` suffix marks the
             * whole module as unsupported rather than a single symbol. */
            add_missing(&missing, dll_name, "*", 0);
            continue;
        }

        thunk = img->base + (oft ? oft : ft);
        iat = (uint64_t *)(img->base + ft);
        for (j = 0; j < 65536; j++) {
            uint64_t t = rd64(thunk + j * 8);
            const kimi_shim *shim = NULL;
            const char *import_name = NULL;

            if (!t)
                break;
            if (t & 0x8000000000000000ull) {
                unsigned ord = (unsigned)(t & 0xffffu);

                shim = kimi_shim_find_ordinal(key, ord);
                if (!shim && !kimi_module_linked_stub(key))
                    add_missing(&missing, key, NULL, ord);
            } else {
                uint32_t rva = (uint32_t)t;

                if ((uint64_t)rva + 2 >= img->size_image) {
                    return kimi_err(c, KIMI_W32_ERR_FORMAT,
                                    "import thunk %u of '%s' points outside the image\n",
                                    (unsigned)j, dll_name);
                }
                import_name = (const char *)(img->base + rva + 2);
                shim = kimi_shim_find(key, import_name);
                /* msvcrt.dll is the pre-UCRT C runtime; ucrtbase.dll inherits
                 * most of its exports.  Both import spellings land in the same
                 * implementation here, so a name exported by msvcrt but
                 * registered once under `ucrt` must not be reported missing.
                 * Ordinals are not aliased: they were renumbered. */
                if (!shim && strcmp(key, "msvcrt") == 0)
                    shim = kimi_shim_find("ucrt", import_name);
                if (!shim && !kimi_module_linked_stub(key))
                    add_missing(&missing, key, import_name, 0);
            }
            if (shim)
                iat[j] = (uint64_t)(uintptr_t)shim->fn;
            else if (kimi_module_linked_stub(key)) {
                /* Debug-visible: a program that silently takes a different
                 * path because an API is stubbed is the hardest failure to
                 * diagnose, so name every stubbed import when tracing. */
                kimi_dbg("stub %s!%s\n", key,
                         import_name && *import_name ? import_name : "(ordinal)");
                iat[j] = (uint64_t)(uintptr_t)kimi_linked_stub;
            } else
                iat[j] = 0;
        }
    }

    if (missing.count) {
        char *p;
        int k;
        size_t left;

        rc = kimi_err(c, KIMI_W32_ERR_IMPORT,
                      "%d unresolved import%s (%s):\n", missing.count,
                      missing.count == 1 ? "" : "s",
                      "the guest needs a Windows API this shim does not provide");
        (void)rc;
        p = c->err + strlen(c->err);
        left = c->errlen > (size_t)(p - c->err) ? c->errlen - (size_t)(p - c->err) : 0;
        for (k = 0; k < missing.count && left > 1; k++) {
            int n = snprintf(p, left, "  %s\n", missing.names[k]);

            if (n < 0 || (size_t)n >= left)
                break;
            p += n;
            left -= (size_t)n;
        }
        if (missing.overflow && left > 1)
            snprintf(p, left, "  (further names omitted)\n");
        return KIMI_W32_ERR_IMPORT;
    }
    return 0;
}

int kimi_import_attach(kimi_w32_ctx *c, kimi_pe_image *img)
{
    const uint8_t *desc;
    size_t i, remaining;
    char seen[16][64];
    int nseen = 0;

    if (img->dir_count <= DIR_IMPORT || img->dirs[DIR_IMPORT].rva == 0)
        return 0;

    remaining = img->dirs[DIR_IMPORT].size / 20;
    if (remaining == 0 || remaining > 512)
        remaining = 512;

    desc = img->base + img->dirs[DIR_IMPORT].rva;
    for (i = 0; i < remaining; i++, desc += 20) {
        uint32_t name_rva = rd32(desc + 12);
        char dll_name[128];
        char key[64];
        size_t j;
        int k, already = 0;

        if (name_rva == 0)
            break;
        if (name_rva >= img->size_image)
            return kimi_err(c, KIMI_W32_ERR_FORMAT,
                            "image import descriptor points outside the image\n");
        for (j = 0; j + 1 < sizeof(dll_name); j++) {
            dll_name[j] = (char)img->base[name_rva + j];
            if (!dll_name[j])
                break;
        }
        dll_name[sizeof(dll_name) - 1] = '\0';
        kimi_module_key(dll_name, key, sizeof(key));
        for (k = 0; k < nseen; k++) {
            if (strcmp(seen[k], key) == 0) {
                already = 1;
                break;
            }
        }
        if (already)
            continue;
        if (nseen < 16)
            strcpy(seen[nseen++], key);

        if (strcmp(key, "kernel32") == 0) {
            kimi_kernel32_attach(c);
            c->shim_modules |= KIMI_MODULE_KERNEL32;
        } else if (strcmp(key, "msvcrt") == 0) {
            kimi_msvcrt_attach(c);
            c->shim_modules |= KIMI_MODULE_MSVCRT;
        } else if (strcmp(key, "ucrt") == 0) {
            kimi_msvcrt_attach(c);
            c->shim_modules |= KIMI_MODULE_UCRT;
        } else if (strcmp(key, "ws2") == 0) {
            kimi_ws2_attach(c);
            c->shim_modules |= KIMI_MODULE_WS2;
        } else if (strcmp(key, "bcrypt") == 0) {
            c->shim_modules |= KIMI_MODULE_BCRYPT;
        } else if (strcmp(key, "crypt32") == 0) {
            c->shim_modules |= KIMI_MODULE_CRYPT32;
        } else if (strcmp(key, "cryptoapi") == 0) {
            c->shim_modules |= KIMI_MODULE_CRYPTOAPI;
        } else if (strcmp(key, "iphlpapi") == 0) {
            c->shim_modules |= KIMI_MODULE_IPHLPAPI;
        } else if (strcmp(key, "sspicli") == 0) {
            c->shim_modules |= KIMI_MODULE_SSPICLI;
        }
    }
    return 0;
}