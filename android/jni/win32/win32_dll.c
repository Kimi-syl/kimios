/* win32_dll.c - companion DLL loading.
 *
 * Real Windows CLI tools almost always ship DLLs next to the .exe (openssl
 * ships libcrypto/libssl, vim ships its runtime DLLs, git ships dozens).  The
 * built-in shim table can only answer for kernel32/msvcrt/ucrt/ws2/... so an
 * import from one of those companion DLLs has to be satisfied by mapping the
 * DLL itself and binding the export.
 *
 * The search order matches what a console tool on Windows sees:
 *   1. the directory of the executable itself
 *   2. <exe dir>/dlls, /bin, /lib
 *   3. the guest system directories (Windows/System32 in the guest tree)
 *
 * A DLL is mapped at its preferred base when that address is free, exactly
 * like the main image, so both sides of a call see plain host addresses.  If
 * the preferred base is taken the image must carry base relocations; a DLL
 * without them is rejected with the loader's relocation diagnostic instead of
 * being called at a base its code cannot survive.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <dirent.h>
#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>

#define KIMI_DLL_MAX 8

typedef struct kimi_dll {
    int used;
    int resolving;   /* imports of this DLL are being patched right now */
    int initialized; /* DllMain(PROCESS_ATTACH) has run                  */
    int unloaded;    /* FreeLibrary dropped the last reference           */
    int datafile;    /* LoadLibraryExA(LOAD_LIBRARY_AS_DATAFILE): no init */
    int refs;        /* LoadLibrary references                           */
    char name[64];   /* canonical file name, e.g. "hello.dll"            */
    char path[512];
    kimi_pe_image img;
} kimi_dll;

static kimi_dll g_dlls[KIMI_DLL_MAX];
static char g_exe[512];

void kimi_dll_set_exe(const char *exe)
{
    memset(g_dlls, 0, sizeof(g_dlls));
    g_exe[0] = '\0';
    if (exe && *exe) {
        char host[512];

        if (exe[1] == ':') {
            /* Guest spelling (Z:/...): map it to the host tree first. */
            if (kimi_host_path(exe, host, sizeof(host)) == 0)
                snprintf(g_exe, sizeof(g_exe), "%s", host);
            else
                snprintf(g_exe, sizeof(g_exe), "%s", exe);
        } else {
            snprintf(g_exe, sizeof(g_exe), "%s", exe);
        }
    }
}

void kimi_dll_reset(void)
{
    memset(g_dlls, 0, sizeof(g_dlls));
    g_exe[0] = '\0';
}

static void dll_canon(const char *in, char *out, size_t cap)
{
    size_t n = 0;

    /* Strip any directory part and lower-case, so "Local\\Hello.DLL" and a
     * loader that asks for "hello.dll" are the same module. */
    const char *base = in;

    for (const char *p = in; *p; p++)
        if (*p == '/' || *p == '\\')
            base = p + 1;
    while (*base && n + 1 < cap) {
        char ch = *base++;

        if (ch >= 'A' && ch <= 'Z')
            ch = (char)(ch - 'A' + 'a');
        out[n++] = ch;
    }
    out[n] = '\0';
}

static uint32_t dll_rd32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static uint16_t dll_rd16(const uint8_t *p)
{
    return (uint16_t)((uint32_t)p[0] | ((uint32_t)p[1] << 8));
}

static kimi_dll *dll_find(const char *name)
{
    char canon[64];
    int i;

    dll_canon(name, canon, sizeof(canon));
    for (i = 0; i < KIMI_DLL_MAX; i++)
        if (g_dlls[i].used && strcmp(g_dlls[i].name, canon) == 0)
            return &g_dlls[i];
    return NULL;
}

/* Find `name` inside `dir`, tolerating a case difference: Windows file names
 * are case-insensitive and an import table often spells a DLL differently from
 * the file on disk. */
static int find_in_dir(const char *dir, const char *name, char *out, size_t cap)
{
    char path[512];
    struct stat st;
    DIR *d;
    struct dirent *ent;

    snprintf(path, sizeof(path), "%s/%s", dir, name);
    if (stat(path, &st) == 0 && S_ISREG(st.st_mode)) {
        snprintf(out, cap, "%s", path);
        return 0;
    }
    d = opendir(dir);
    if (!d)
        return -1;
    while ((ent = readdir(d)) != NULL) {
        if (strcasecmp(ent->d_name, name) != 0)
            continue;
        snprintf(path, sizeof(path), "%s/%s", dir, ent->d_name);
        closedir(d);
        if (stat(path, &st) == 0 && S_ISREG(st.st_mode)) {
            snprintf(out, cap, "%s", path);
            return 0;
        }
        return -1;
    }
    closedir(d);
    return -1;
}

static int locate_dll(const char *name, char *out, size_t cap)
{
    static const char *const subs[] = { "", "dlls", "bin", "lib" };
    static const char *const sysdirs[] = { "/Windows/System32",
                                           "/Windows/SysWOW64",
                                           "/usr/lib/windows" };
    char dir[512];
    char *slash;
    size_t i;

    dir[0] = '\0';
    snprintf(dir, sizeof(dir), "%s", g_exe);
    slash = strrchr(dir, '/');
    if (!slash)
        slash = strrchr(dir, '\\');
    if (slash)
        *slash = '\0';
    else
        snprintf(dir, sizeof(dir), ".");

    for (i = 0; i < sizeof(subs) / sizeof(subs[0]); i++) {
        char cand[512];

        if (!subs[i][0])
            snprintf(cand, sizeof(cand), "%s", dir);
        else
            snprintf(cand, sizeof(cand), "%s/%s", dir, subs[i]);
        if (find_in_dir(cand, name, out, cap) == 0)
            return 0;
    }
    for (i = 0; i < sizeof(sysdirs) / sizeof(sysdirs[0]); i++)
        if (find_in_dir(sysdirs[i], name, out, cap) == 0)
            return 0;
    if (find_in_dir(".", name, out, cap) == 0)
        return 0;
    return -1;
}

/* Find an export by name or ordinal.  Returns 0 and the guest-visible address
 * on success, 1 when the DLL simply does not export it, -1 for a forwarded
 * export (which needs the target DLL, not a thunk to nowhere). */
static int export_find(const kimi_pe_image *img, const char *symbol,
                       unsigned ordinal, void **addr)
{
    uint32_t rva, size, base, nfuncs, nnames, funcs_rva, names_rva, ords_rva;
    const uint8_t *dir;

    if (img->dir_count <= 0 || img->dirs[0].rva == 0)
        return 1;
    rva = img->dirs[0].rva;
    size = img->dirs[0].size;
    if ((uint64_t)rva + 40 > img->size_image)
        return 1;
    dir = img->base + rva;
    base = dll_rd32(dir + 16);
    nfuncs = dll_rd32(dir + 20);
    nnames = dll_rd32(dir + 24);
    funcs_rva = dll_rd32(dir + 28);
    names_rva = dll_rd32(dir + 32);
    ords_rva = dll_rd32(dir + 36);

    if (ordinal) {
        uint32_t i = ordinal - base;

        if (i >= nfuncs)
            return 1;
        rva = dll_rd32(img->base + funcs_rva + 4 * i);
        if (rva == 0)
            return 1;
        if (rva >= img->dirs[0].rva && rva < img->dirs[0].rva + size)
            return -1;
        *addr = (void *)(img->base + rva);
        return 0;
    }
    if (!symbol)
        return 1;
    for (uint32_t i = 0; i < nnames && i < 65536; i++) {
        const char *ename;
        uint32_t name_rva = dll_rd32(img->base + names_rva + 4 * i);
        uint16_t ord_index = dll_rd16(img->base + ords_rva + 2 * i);

        if (name_rva >= img->size_image || ord_index >= nfuncs)
            continue;
        ename = (const char *)(img->base + name_rva);
        if (strcmp(ename, symbol) != 0)
            continue;
        rva = dll_rd32(img->base + funcs_rva + 4 * ord_index);
        if (rva == 0)
            return 1;
        if (rva >= img->dirs[0].rva && rva < img->dirs[0].rva + size)
            return -1;
        *addr = (void *)(img->base + rva);
        return 0;
    }
    return 1;
}

/* Load (map, relocate, resolve imports of) one companion DLL. */
static int dll_load(kimi_w32_ctx *c, const char *name)
{
    kimi_dll *d;
    char path[512];
    int i, rc;

    dll_canon(name, path, sizeof(path));
    for (i = 0; i < KIMI_DLL_MAX; i++) {
        if (!g_dlls[i].used) {
            d = &g_dlls[i];
            break;
        }
        if (i == KIMI_DLL_MAX - 1)
            return kimi_err(c, KIMI_W32_ERR_IMPORT,
                            "too many companion DLLs (max %d)\n", KIMI_DLL_MAX);
    }
    if (locate_dll(name, path, sizeof(path)) != 0)
        return 1; /* not found: caller reports it as a missing module */
    memset(d, 0, sizeof(*d));
    d->used = 1;
    d->resolving = 1;
    dll_canon(name, d->name, sizeof(d->name));
    snprintf(d->path, sizeof(d->path), "%s", path);

    kimi_dbg("dll load %s -> %s\n", d->name, d->path);
    rc = kimi_pe_load_module(c, d->path, &d->img, 1);
    if (rc)
        goto fail;
    rc = kimi_pe_relocate(c, &d->img);
    if (rc)
        goto fail;
    /* The DLL's own imports point at our shims or at other companion DLLs;
     * this recurses through kimi_dll_lookup for the latter. */
    rc = kimi_import_resolve(c, &d->img);
    if (rc)
        goto fail;
    rc = kimi_pe_protect(c, &d->img);
    if (rc)
        goto fail;
    d->resolving = 0;
    d->refs = 1;
    return 0;

fail:
    memset(d, 0, sizeof(*d));
    return rc < 0 ? rc : KIMI_W32_ERR_IMPORT;
}

/* Resolve one import of the main image (or of a DLL) against a companion DLL.
 * Returns 0 when bound, 1 when no such module/export exists, and a negative
 * loader error when the DLL was found but could not be loaded - that message
 * (wrong machine type, unrelocatable base, failing imports) is the useful one
 * and must not be swallowed by the "unresolved import" summary. */
int kimi_dll_lookup(kimi_w32_ctx *c, const char *dll_name, const char *symbol,
                    unsigned ordinal, void **addr)
{
    kimi_dll *d = dll_find(dll_name);
    int rc;

    if (!d) {
        rc = dll_load(c, dll_name);
        if (rc < 0)
            return rc;
        if (rc > 0)
            return 1;
        d = dll_find(dll_name);
        if (!d)
            return 1;
    }
    rc = export_find(&d->img, symbol, ordinal, addr);
    if (rc < 0) {
        kimi_dbg("dll %s: forwarded export %s is not supported\n", d->name,
                 symbol ? symbol : "(ordinal)");
        return 1;
    }
    if (rc == 0) {
        kimi_dbg("dll bind %s!%s -> %p\n", d->name,
                 symbol ? symbol : "(ordinal)", *addr);
        return 0;
    }
    return 1;
}

/* Static TLS: the module's `_tls_index` names a slot in the TEB TLS pointer
 * array (gs:[58h]).  A thread that touches a __declspec(thread) variable first
 * reads that slot and then the variable from the block it points at, so every
 * thread needs its own copy of the module's initialiser template.  Attach
 * fills one thread's slot on demand; the index and the template are per
 * module, the block is per thread.
 *
 * Returns 0 when the thread already has a block (or has no TEB), 1 on success. */
static int dll_tls_attach(kimi_w32_ctx *c, kimi_pe_image *img, uint32_t index)
{
    uint64_t raw_len;
    size_t total;
    uint8_t *teb;
    uint64_t *array;
    uint8_t *block;

    if (!img->has_tls || index >= 64)
        return 0;
    teb = kimi_current_teb(c);
    if (!teb)
        return 0;
    array = *(uint64_t **)(teb + 0x58); /* TEB->ThreadLocalStoragePointer */
    if (!array || array[index])
        return 0;
    raw_len = img->tls_raw_end - img->tls_raw_start;
    total = (size_t)raw_len + img->tls_zero_fill;
    block = (uint8_t *)kimi_guest_alloc(c, total ? total : 8, 16);
    if (!block)
        return 0;
    memset(block, 0, total ? total : 8);
    if (raw_len)
        memcpy(block, img->base + img->tls_raw_start, (size_t)raw_len);
    array[index] = (uint64_t)(uintptr_t)block;
    kimi_dbg("dll TLS: index %u block %p (%zu bytes) for teb %p\n", index,
             (void *)block, total, (void *)teb);
    return 1;
}

/* Give every module's static TLS a block in the calling thread.  Called when a
 * guest thread starts (the main thread is covered by kimi_process_setup for
 * the image and by dll_tls_init for DLLs) and after a late LoadLibrary. */
void kimi_dll_tls_attach_thread(kimi_w32_ctx *c)
{
    int i;

    if (!c)
        return;
    if (c->img.has_tls)
        dll_tls_attach(c, &c->img, c->tls_index);
    for (i = 0; i < KIMI_DLL_MAX; i++) {
        kimi_dll *d = &g_dlls[i];
        uint32_t index;

        if (!d->used || !d->img.has_tls || !d->img.tls_index_addr)
            continue;
        index = *(uint32_t *)(d->img.base + d->img.tls_index_addr);
        dll_tls_attach(c, &d->img, index);
    }
}

static void dll_tls_init(kimi_w32_ctx *c, kimi_dll *d)
{
    kimi_pe_image *img = &d->img;
    int index;

    (void)c;
    if (!img->has_tls)
        return;
    if (img->tls_index_addr) {
        uint32_t *slot = (uint32_t *)(img->base + img->tls_index_addr);

        index = kimi_tls_alloc();
        if (index < 0) {
            kimi_dbg("dll %s: no free TLS slot for its static TLS index\n", d->name);
        } else {
            *slot = (uint32_t)index;
            kimi_dbg("dll %s: static TLS index %d\n", d->name, index);
            /* This thread is loading the module: give it a template copy now. */
            dll_tls_attach(c, img, (uint32_t)index);
        }
    }
    if (img->tls_callbacks) {
        uint64_t *cb = (uint64_t *)(img->base + img->tls_callbacks);
        int i;

        for (i = 0; i < 64; i++) {
            typedef void(__attribute__((ms_abi)) * tls_cb)(void *, uint32_t, void *);
            uint64_t fn = cb[i];

            if (!fn)
                break;
            if (fn >= img->preferred && fn < img->preferred + img->size_image)
                fn = fn - img->preferred + (uintptr_t)img->base;
            if (!kimi_ptr_ok((void *)(uintptr_t)fn, 1))
                continue;
            kimi_dbg("dll %s: TLS callback %p\n", d->name, (void *)(uintptr_t)fn);
            ((tls_cb)(void *)(uintptr_t)fn)(img->base, 1 /* DLL_PROCESS_ATTACH */, NULL);
        }
    }
}

/* Run DllMain(PROCESS_ATTACH) for every loaded DLL, dependencies first.  The
 * call happens inside the guest entry point's signal guard (kimi_process_enter)
 * because DllMain is guest code: a crash there must unwind to the loader's
 * handler like any other guest fault, not kill the host. */
int kimi_dll_init_all(kimi_w32_ctx *c)
{
    int i;

    for (i = 0; i < KIMI_DLL_MAX; i++) {
        kimi_dll *d = &g_dlls[i];
        typedef w32_bool(__attribute__((ms_abi)) * dllmain_fn)(void *, uint32_t, void *);
        dllmain_fn fn;
        w32_bool ok;

        if (!d->used || d->initialized || d->unloaded || d->datafile)
            continue;
        d->initialized = 1;
        dll_tls_init(c, d);
        if (d->img.entry_rva == 0)
            continue;
        fn = (dllmain_fn)(void *)(d->img.base + d->img.entry_rva);
        kimi_dbg("dll init %s at %p\n", d->name, (void *)fn);
        ok = fn(d->img.base, 1 /* DLL_PROCESS_ATTACH */, NULL);
        if (!ok) {
            kimi_dbg("dll %s DllMain returned FALSE\n", d->name);
            return -1;
        }
    }
    return 0;
}

/* DLL_PROCESS_DETACH for every loaded companion DLL, reverse load order, so a
 * DLL is not detached before modules loaded after it.  Guest code: must run
 * while the guest GS/TEB are still installed. */
void kimi_dll_detach_all(kimi_w32_ctx *c)
{
    int i;

    (void)c;
    for (i = KIMI_DLL_MAX - 1; i >= 0; i--) {
        kimi_dll *d = &g_dlls[i];
        typedef w32_bool(__attribute__((ms_abi)) * dllmain_fn)(void *, uint32_t, void *);
        dllmain_fn fn;

        if (!d->used || !d->initialized || d->unloaded || d->datafile)
            continue;
        if (d->img.entry_rva == 0) {
            d->unloaded = 1;
            continue;
        }
        d->unloaded = 1;
        KIMI_EXIT_LOG1("dll-detach", (unsigned long)i);
        fn = (dllmain_fn)(void *)(d->img.base + d->img.entry_rva);
        fn(d->img.base, 0 /* DLL_PROCESS_DETACH */, NULL);
    }
}

/* ------------------------------------------------------ module API ------- */

static kimi_dll *dll_by_handle(w32_handle h)
{
    uintptr_t m = (uintptr_t)h;
    int i;

    for (i = 0; i < KIMI_DLL_MAX; i++)
        if (g_dlls[i].used && !g_dlls[i].unloaded &&
            (uintptr_t)g_dlls[i].img.base == m)
            return &g_dlls[i];
    return NULL;
}

int kimi_dll_is_handle(w32_handle h)
{
    return dll_by_handle(h) != NULL;
}

/* LoadLibraryA/ExA.  Returns the module base as the handle, or 0 when the
 * file cannot be located/mapped (c->err carries the loader diagnostic). */
w32_handle kimi_dll_load_ex(kimi_w32_ctx *c, const char *name, w32_dword flags)
{
    kimi_dll *d;
    int rc;

    if (!name || !kimi_ptr_ok(name, 1))
        return (kimi_set_last_error(c, 87 /* ERROR_INVALID_PARAMETER */), (w32_handle)0);
    d = dll_find(name);
    if (d && !d->unloaded) {
        d->refs++;
        return (w32_handle)(uintptr_t)d->img.base;
    }
    rc = dll_load(c, name);
    if (rc < 0)
        return (w32_handle)0; /* dll_load already filled c->err */
    if (rc > 0)
        return (kimi_set_last_error(c, 126 /* ERROR_MOD_NOT_FOUND */), (w32_handle)0);
    d = dll_find(name);
    if (!d) {
        kimi_set_last_error(c, 126);
        return (w32_handle)0;
    }
    /* LOAD_LIBRARY_AS_DATAFILE (0x2): map the image without running its
     * initialisers, which is what data-file users expect. */
    d->datafile = (flags & 0x2) ? 1 : 0;
    return (w32_handle)(uintptr_t)d->img.base;
}

/* GetProcAddress for a companion DLL.  `symbol` may be a name, "#123" or a
 * bare ordinal encoded in the low 16 bits of the pointer (what an import
 * thunk carries).  Forwarded exports return NULL as Windows does. */
void *kimi_dll_get_proc(kimi_w32_ctx *c, w32_handle mod, const char *symbol)
{
    kimi_dll *d = dll_by_handle(mod);
    void *addr = NULL;
    unsigned ordinal = 0;
    const char *name = symbol;
    int rc;

    if (!d)
        return NULL;
    if ((uintptr_t)symbol <= 0xFFFFu) {
        ordinal = (unsigned)(uintptr_t)symbol;
        name = NULL;
    } else if (symbol && symbol[0] == '#' && symbol[1]) {
        const char *p = symbol + 1;

        while (*p >= '0' && *p <= '9')
            ordinal = ordinal * 10 + (unsigned)(*p++ - '0');
        name = NULL;
    }
    rc = export_find(&d->img, name, ordinal, &addr);
    if (rc == 0) {
        kimi_dbg("GetProcAddress %s!%s -> %p\n", d->name,
                 name ? name : "(ordinal)", addr);
        return addr;
    }
    if (rc < 0)
        kimi_dbg("GetProcAddress %s!%s: forwarded export, not bindable\n",
                 d->name, name ? name : "(ordinal)");
    kimi_set_last_error(c, 127 /* ERROR_PROC_NOT_FOUND */);
    return NULL;
}

/* GetModuleHandleA: only modules that are already loaded, never a load. */
w32_handle kimi_dll_module_by_name(const char *name)
{
    kimi_dll *d = dll_find(name);

    return (d && !d->unloaded) ? (w32_handle)(uintptr_t)d->img.base : 0;
}

/* GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS). */
w32_handle kimi_dll_from_address(const void *addr)
{
    uintptr_t a = (uintptr_t)addr;
    int i;

    for (i = 0; i < KIMI_DLL_MAX; i++)
        if (g_dlls[i].used && !g_dlls[i].unloaded &&
            a >= (uintptr_t)g_dlls[i].img.base &&
            a < (uintptr_t)g_dlls[i].img.base + g_dlls[i].img.size_image)
            return (w32_handle)(uintptr_t)g_dlls[i].img.base;
    return 0;
}

/* FreeLibrary: drop the reference and, at zero, run DllMain(DETACH) and mark
 * the module unloaded.  The mapping itself is deliberately never unmapped: a
 * stale guest function pointer is far worse than leaked address space, and
 * real tools keep handles alive after use anyway. */
int kimi_dll_release(kimi_w32_ctx *c, w32_handle mod)
{
    kimi_dll *d = dll_by_handle(mod);
    typedef w32_bool(__attribute__((ms_abi)) * dllmain_fn)(void *, uint32_t, void *);

    if (!d)
        return 1; /* pseudo-module handle (kernel32/msvcrt): nothing to do */
    if (d->refs > 0)
        d->refs--;
    if (d->refs > 0)
        return 1;
    d->unloaded = 1;
    if (d->initialized && d->img.entry_rva) {
        dllmain_fn fn = (dllmain_fn)(void *)(d->img.base + d->img.entry_rva);

        kimi_dbg("dll detach %s\n", d->name);
        d->initialized = 0;
        if (!fn(d->img.base, 0 /* DLL_PROCESS_DETACH */, NULL))
            kimi_dbg("dll %s DllMain(DETACH) returned FALSE\n", d->name);
    }
    (void)c;
    return 1;
}

/* Number of companion DLLs currently mapped (diagnostics/tests). */
int kimi_dll_count(void)
{
    int i, n = 0;

    for (i = 0; i < KIMI_DLL_MAX; i++)
        n += g_dlls[i].used;
    return n;
}