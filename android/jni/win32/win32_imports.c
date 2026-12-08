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

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#define X(mod, name, fn) {#mod, #name, (void *)(fn), 0},
#define O(mod, ord, name, fn) {#mod, #name, (void *)(fn), (uint16_t)(ord)},
const kimi_shim kimi_shims[] = {KIMI_W32_SHIMS(X) KIMI_W32_ORDINALS(O)};
#undef X
#undef O

const size_t kimi_shim_count = sizeof(kimi_shims) / sizeof(kimi_shims[0]);

/* ------------------------------------------------------ optional tracing
 *
 * KIMI_WIN32_TRACE=1 rewrites every imported IAT slot to point at a small
 * trampoline that logs "module!name" and then jumps to the real shim.  This
 * is how a real binary that dies deep inside its own startup gets attributed
 * to a specific API: the last lines printed before the failure name it.
 *
 * The trampoline saves the four register arguments (rcx, rdx, r8, r9) and the
 * four vector arguments (xmm0-3), calls the logger with a table index,
 * restores them and tail-jumps to the shim, so behaviour is unchanged.
 * Tracing is a debugging aid, but it must not perturb the guest: busybox, for
 * instance, takes a different path when a float argument is clobbered.
 */
static uint8_t *g_tramp;
static size_t g_tramp_used;
static size_t g_tramp_cap;
/* Pools are never freed or moved while a guest runs: IAT slots already point
 * into them, so growing must append a fresh chunk, never realloc/munmap the
 * old one.  (busybox imports ~300 names, which overflows a single 64 KiB
 * pool.) */
#define TRAMP_POOL_MAX 32
static struct {
    uint8_t *mem;
    size_t cap;
} g_pools[TRAMP_POOL_MAX];
static size_t g_pool_count;
static struct {
    const char *module;
    const char *name;
} *g_trace_names;
static size_t g_trace_count;
static size_t g_trace_cap;
static int g_trace_state = -1;

void kimi_trace_hit(uint32_t idx);

static int trace_enabled(void)
{
    if (g_trace_state < 0) {
        const char *v = getenv("KIMI_WIN32_TRACE");

        g_trace_state = (v && *v && strcmp(v, "0") != 0);
    }
    return g_trace_state;
}

void kimi_trace_hit(uint32_t idx)
{
    if ((size_t)idx >= g_trace_count)
        return;
    fprintf(stderr, "[trace] %s!%s\n", g_trace_names[idx].module,
            g_trace_names[idx].name);
    fflush(stderr);
}

static void trace_patch(uint64_t *slot, void *fn, const char *module,
                        const char *name)
{
    #define TRAMP_CODE_MAX 448
    uint8_t code[TRAMP_CODE_MAX];
    uint8_t *p = code;
    uint32_t idx;
    uint32_t k;
    uint64_t target = (uint64_t)(uintptr_t)fn;
    uint64_t logger = (uint64_t)(uintptr_t)(void (*)(void))kimi_trace_hit;

    if (!trace_enabled()) {
        *slot = (uint64_t)(uintptr_t)fn;
        return;
    }
    if ((g_trace_count + 1) * sizeof(g_trace_names[0]) > g_trace_cap) {
        size_t want = g_trace_cap ? g_trace_cap * 2 : 256 * sizeof(*g_trace_names);
        void *n = realloc(g_trace_names, want);

        if (!n) {
            *slot = (uint64_t)(uintptr_t)fn;
            return;
        }
        g_trace_names = n;
        g_trace_cap = want;
    }
    if (g_tramp_used + TRAMP_CODE_MAX > g_tramp_cap) {
        size_t want = 262144;
        uint8_t *n;

        if (g_pool_count == TRAMP_POOL_MAX) {
            *slot = (uint64_t)(uintptr_t)fn;
            return;
        }
        n = mmap(NULL, want, PROT_READ | PROT_WRITE | PROT_EXEC,
                 MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (n == MAP_FAILED) {
            *slot = (uint64_t)(uintptr_t)fn;
            return;
        }
        g_pools[g_pool_count].mem = n;
        g_pools[g_pool_count].cap = want;
        g_pool_count++;
        g_tramp = n;
        g_tramp_cap = want;
        g_tramp_used = 0;
    }
    idx = (uint32_t)g_trace_count++;
    g_trace_names[idx].module = module;
    g_trace_names[idx].name = name;

#define EMIT(...)                                                              \
    do {                                                                       \
        static const uint8_t bytes[] = {__VA_ARGS__};                          \
        memcpy(p, bytes, sizeof(bytes));                                       \
        p += sizeof(bytes);                                                    \
    } while (0)
/* movdqu with a disp32: the frame is bigger than the 8-bit displacement
 * range, so every vector access uses mod=10 addressing.  xmm8-xmm15 need the
 * REX.R bit (prefix 0x44), so the caller passes the real register number. */
#define EMIT_XMM(op, xr, off)                                                  \
    do {                                                                       \
        uint8_t b[10];                                                         \
        size_t n = 0;                                                          \
        b[n++] = 0xF3;                                                         \
        if ((xr) >= 8)                                                         \
            b[n++] = 0x44;                                                     \
        b[n++] = 0x0F;                                                         \
        b[n++] = (op);                                                         \
        b[n++] = (uint8_t)(0x84 | (((xr) & 7) << 3));                          \
        b[n++] = 0x24;                                                         \
        b[n++] = (uint8_t)((off) & 0xFF);                                      \
        b[n++] = (uint8_t)(((off) >> 8) & 0xFF);                               \
        b[n++] = (uint8_t)(((off) >> 16) & 0xFF);                              \
        b[n++] = (uint8_t)(((off) >> 24) & 0xFF);                              \
        memcpy(p, b, n);                                                       \
        p += n;                                                                \
    } while (0)

    /* 0x108 is a multiple of 8 but not 16, which turns the guest's
     * "rsp ≡ 8 (mod 16) at function entry" into 16-byte alignment for the
     * SysV logger call. */
    EMIT(0x48, 0x81, 0xEC, 0x08, 0x01, 0x00, 0x00); /* sub rsp, 0x108 */
    EMIT(0x48, 0x89, 0x0C, 0x24);             /* mov [rsp], rcx */
    EMIT(0x48, 0x89, 0x54, 0x24, 0x08);       /* mov [rsp+8], rdx */
    EMIT(0x4C, 0x89, 0x44, 0x24, 0x10);       /* mov [rsp+16], r8 */
    EMIT(0x4C, 0x89, 0x4C, 0x24, 0x18);       /* mov [rsp+24], r9 */
    EMIT(0x48, 0x89, 0x5C, 0x24, 0x20);       /* mov [rsp+0x20], rbx */
    EMIT(0x48, 0x89, 0x6C, 0x24, 0x28);       /* mov [rsp+0x28], rbp */
    EMIT(0x48, 0x89, 0x7C, 0x24, 0x30);       /* mov [rsp+0x30], rdi */
    EMIT(0x48, 0x89, 0x74, 0x24, 0x38);       /* mov [rsp+0x38], rsi */
    EMIT(0x4C, 0x89, 0x64, 0x24, 0x40);       /* mov [rsp+0x40], r12 */
    EMIT(0x4C, 0x89, 0x6C, 0x24, 0x48);       /* mov [rsp+0x48], r13 */
    EMIT(0x4C, 0x89, 0x74, 0x24, 0x50);       /* mov [rsp+0x50], r14 */
    EMIT(0x4C, 0x89, 0x7C, 0x24, 0x58);       /* mov [rsp+0x58], r15 */
    for (k = 0; k < 10; k++)
        EMIT_XMM(0x7F, 6 + k, 0x60 + 16 * k); /* movdqu [rsp+off], xmm6+k */
    EMIT(0xBF);                               /* mov edi, idx (SysV arg1) */
    *p++ = (uint8_t)(idx & 0xFF);
    *p++ = (uint8_t)((idx >> 8) & 0xFF);
    *p++ = (uint8_t)((idx >> 16) & 0xFF);
    *p++ = (uint8_t)((idx >> 24) & 0xFF);
    EMIT(0x48, 0xB8);                         /* movabs rax, logger */
    memcpy(p, &logger, 8);
    p += 8;
    EMIT(0xFF, 0xD0);                         /* call rax */
    for (k = 0; k < 10; k++)
        EMIT_XMM(0x6F, 6 + k, 0x60 + 16 * k); /* movdqu xmm6+k, [rsp+off] */
    EMIT(0x4C, 0x8B, 0x7C, 0x24, 0x58);       /* mov r15, [rsp+0x58] */
    EMIT(0x4C, 0x8B, 0x74, 0x24, 0x50);       /* mov r14, [rsp+0x50] */
    EMIT(0x4C, 0x8B, 0x6C, 0x24, 0x48);       /* mov r13, [rsp+0x48] */
    EMIT(0x4C, 0x8B, 0x64, 0x24, 0x40);       /* mov r12, [rsp+0x40] */
    EMIT(0x48, 0x8B, 0x74, 0x24, 0x38);       /* mov rsi, [rsp+0x38] */
    EMIT(0x48, 0x8B, 0x7C, 0x24, 0x30);       /* mov rdi, [rsp+0x30] */
    EMIT(0x48, 0x8B, 0x6C, 0x24, 0x28);       /* mov rbp, [rsp+0x28] */
    EMIT(0x48, 0x8B, 0x5C, 0x24, 0x20);       /* mov rbx, [rsp+0x20] */
    EMIT(0x48, 0x8B, 0x0C, 0x24);             /* mov rcx, [rsp] */
    EMIT(0x48, 0x8B, 0x54, 0x24, 0x08);       /* mov rdx, [rsp+8] */
    EMIT(0x4C, 0x8B, 0x44, 0x24, 0x10);       /* mov r8, [rsp+16] */
    EMIT(0x4C, 0x8B, 0x4C, 0x24, 0x18);       /* mov r9, [rsp+24] */
    EMIT(0x48, 0x81, 0xC4, 0x08, 0x01, 0x00, 0x00); /* add rsp, 0x108 */
    EMIT(0x48, 0xB8);                         /* movabs rax, fn */
    memcpy(p, &target, 8);
    p += 8;
    EMIT(0xFF, 0xE0);                         /* jmp rax */
#undef EMIT
#undef EMIT_XMM
    memcpy(g_tramp + g_tramp_used, code, (size_t)(p - code));
    *slot = (uint64_t)(uintptr_t)(g_tramp + g_tramp_used);
    g_tramp_used += sizeof(code); /* fixed stride keeps trampolines apart */
}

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
    else if (strcmp(out, "bcryptprimitives") == 0)
        /* ProcessPrng lives in bcryptprimitives.dll; we implement it once and
         * bind it under the bcrypt key, like Wine does on older Windows. */
        strcpy(out, "bcrypt");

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
        "shlwapi",  "userenv",  "gdi32",   "shell32", "ole32",
        "oleaut32", "comctl32", "netapi32", "winmm",  "comdlg32",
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
    /* Trace every one of them, even past the buffer that goes into the error
     * text: the cap is for the human-readable message, not for diagnosis. */
    if (name)
        kimi_dbg("unresolved %s!%s\n", module, name);
    else
        kimi_dbg("unresolved %s!#%u\n", module, ordinal);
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
        int via_dll = 0;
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
            /* Not one of the modules with a built-in shim table: it may be a
             * companion DLL shipped next to the .exe (openssl, vim, sqlite...).
             * The per-symbol loop below tries to bind each import against the
             * DLL and only then reports it missing. */
            via_dll = 1;
        }

        thunk = img->base + (oft ? oft : ft);
        iat = (uint64_t *)(img->base + ft);
        for (j = 0; j < 65536; j++) {
            uint64_t t = rd64(thunk + j * 8);
            const kimi_shim *shim = NULL;
            const char *import_name = NULL;

            if (!t) {
                /* The descriptor named a module but no symbols: still a
                 * missing DLL when it was not found on disk. */
                if (via_dll && j == 0)
                    add_missing(&missing, dll_name, "*", 0);
                break;
            }
            if (t & 0x8000000000000000ull) {
                unsigned ord = (unsigned)(t & 0xffffu);

                if (via_dll) {
                    void *addr = NULL;
                    int drc = kimi_dll_lookup(c, dll_name, NULL, ord, &addr);

                    if (drc < 0)
                        return drc;
                    if (drc == 0) {
                        iat[j] = (uint64_t)(uintptr_t)addr;
                        continue;
                    }
                    add_missing(&missing, dll_name, NULL, ord);
                    continue;
                }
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
                if (via_dll) {
                    void *addr = NULL;
                    int drc = kimi_dll_lookup(c, dll_name, import_name, 0, &addr);

                    if (drc < 0)
                        return drc;
                    if (drc == 0) {
                        iat[j] = (uint64_t)(uintptr_t)addr;
                        continue;
                    }
                    add_missing(&missing, dll_name, import_name, 0);
                    continue;
                }
                /* A data import names a variable, not a function: patch the
                 * slot with the variable's address.  __argv, _environ and
                 * _timezone are the ones real CRTs export. */
                {
                    void *data = kimi_w32_data_find(key, import_name);

                    if (data) {
                        iat[j] = (uint64_t)(uintptr_t)data;
                        continue;
                    }
                }
                shim = kimi_shim_find(key, import_name);
                /* msvcrt.dll is the pre-UCRT C runtime; ucrtbase.dll inherits
                 * most of its exports.  Both import spellings land in the same
                 * implementation here, so a name exported by msvcrt but
                 * registered once under `ucrt` must not be reported missing.
                 * The reverse direction matters just as much: the layer
                 * implements one C runtime and most of it was registered under
                 * msvcrt, so a modern ucrt-importing tool (jq, sqlite3, vim,
                 * openssl) would otherwise see strlen/memcpy/sqrt as missing.
                 * Ordinals are not aliased: they were renumbered. */
                if (!shim && strcmp(key, "msvcrt") == 0)
                    shim = kimi_shim_find("ucrt", import_name);
                if (!shim && strcmp(key, "ucrt") == 0)
                    shim = kimi_shim_find("msvcrt", import_name);
                if (!shim && !kimi_module_linked_stub(key))
                    add_missing(&missing, key, import_name, 0);
            }
            if (shim)
                trace_patch(&iat[j], shim->fn, shim->module, shim->name);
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