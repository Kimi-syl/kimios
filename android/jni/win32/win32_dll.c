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
    uint32_t rva, size, base, nfuncs, nnames, names_rva, ords_rva;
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
    names_rva = dll_rd32(dir + 32);
    ords_rva = dll_rd32(dir + 36);

    if (ordinal) {
        uint32_t i = ordinal - base;

        if (i >= nfuncs)
            return 1;
        rva = dll_rd32(dir + 28 + 4 * i);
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
        rva = dll_rd32(dir + 28 + 4 * ord_index);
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

/* Run DllMain(PROCESS_ATTACH) for every loaded DLL, dependencies first.  The
 * call happens inside the guest entry point's signal guard (kimi_process_enter)
 * because DllMain is guest code: a crash there must unwind to the loader's
 * handler like any other guest fault, not kill the host. */
int kimi_dll_init_all(kimi_w32_ctx *c)
{
    int i;

    (void)c;
    for (i = 0; i < KIMI_DLL_MAX; i++) {
        kimi_dll *d = &g_dlls[i];
        typedef w32_bool(__attribute__((ms_abi)) * dllmain_fn)(void *, uint32_t, void *);
        dllmain_fn fn;
        w32_bool ok;

        if (!d->used || d->initialized || d->img.entry_rva == 0)
            continue;
        d->initialized = 1;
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

/* Number of companion DLLs currently mapped (diagnostics/tests). */
int kimi_dll_count(void)
{
    int i, n = 0;

    for (i = 0; i < KIMI_DLL_MAX; i++)
        n += g_dlls[i].used;
    return n;
}