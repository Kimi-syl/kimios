/* Resource access for the loaded image.
 *
 * The loader keeps the mapped image in memory, so every resource RVA can be
 * addressed as base + rva without another file read.  Only the image that was
 * started is available; other module handles have no resource section here and
 * fail with ERROR_MOD_NOT_FOUND instead of pretending to work.
 *
 * Covered: RT_STRING lookup (LoadStringW/A) and the generic FindResource /
 * LoadResource / LockResource / SizeofResource / FreeResource quartet, which is
 * what the console tools use for dialogs, message tables and embedded data.
 */
#include "win32_internal.h"
#include "win32_shims.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RES_ERROR_INVALID_HANDLE 6
#define RES_ERROR_MOD_NOT_FOUND 126
#define RES_ERROR_RESOURCE_TYPE_NOT_FOUND 1813
#define RES_ERROR_RESOURCE_NAME_NOT_FOUND 1814
#define RES_ERROR_RESOURCE_LANG_NOT_FOUND 1815
#define RES_ERROR_BAD_ARGUMENTS 160

#define RT_STRING_ID 6

static uint16_t res_u16(const uint8_t *p)
{
    uint16_t v;

    memcpy(&v, p, 2);
    return v;
}

static uint32_t res_u32(const uint8_t *p)
{
    uint32_t v;

    memcpy(&v, p, 4);
    return v;
}

/* The mapped image that resources are served from, or NULL. */
static const uint8_t *res_base(kimi_w32_ctx *c, w32_handle mod, size_t *total)
{
    const uint8_t *base;

    if (!c || !c->img.base)
        return NULL;
    base = c->img.base;
    if (mod != 0 && mod != (w32_handle)(uintptr_t)base &&
        mod != (w32_handle)0x70000001u)
        return NULL;
    *total = c->img.size_image;
    return base;
}

/* Resource directory RVA from the optional header data directory. */
static uint32_t res_dir_rva(const uint8_t *base, size_t total)
{
    size_t pe;
    uint16_t magic;
    size_t dd;

    if (total < 0x40 || base[0] != 'M' || base[1] != 'Z')
        return 0;
    pe = res_u32(base + 0x3C);
    if (pe + 0x18 > total || memcmp(base + pe, "PE\0\0", 4) != 0)
        return 0;
    magic = res_u16(base + pe + 24);
    dd = (size_t)pe + 24 + (magic == 0x20B ? 112 : 96);
    if (dd + 24 > total)
        return 0;
    return res_u32(base + dd + 2 * 8);
}

/* Does this directory entry name match the wanted numeric id or string? */
static int res_name_matches(const uint8_t *base, size_t total, uint32_t name_field,
                            w32_dword id, const uint16_t *str)
{
    if (name_field & 0x80000000u) {
        uint32_t off = name_field & 0x7FFFFFFFu;
        uint16_t len;
        uint32_t i;

        if (!str)
            return 0;
        if ((size_t)off + 2 > total)
            return 0;
        len = res_u16(base + off);
        if ((size_t)off + 2 + (size_t)len * 2 > total)
            return 0;
        for (i = 0; i < len; i++)
            if (res_u16(base + off + 2 + i * 2) != str[i])
                return 0;
        return str[len] == 0;
    }
    return !str && name_field == id;
}

/* Walk type, then name, then the first language and report the data entry. */
static int res_lookup(const uint8_t *base, size_t total, w32_dword type_id,
                      const uint16_t *type_str, w32_dword name_id,
                      const uint16_t *name_str, w32_dword *rva, w32_dword *size)
{
    uint32_t root = res_dir_rva(base, total);
    uint32_t n, i, j, k;

    if (root == 0 || (size_t)root + 16 > total)
        return 0;
    n = (uint32_t)res_u16(base + root + 12) + res_u16(base + root + 14);
    for (i = 0; i < n && i < 4096; i++) {
        const uint8_t *e = base + root + 16 + (size_t)i * 8;
        uint32_t off;

        if (!res_name_matches(base, total, res_u32(e), type_id, type_str))
            continue;
        off = res_u32(e + 4);
        if (!(off & 0x80000000u))
            continue;
        {
            uint32_t d2 = root + (off & 0x7FFFFFFFu);
            uint32_t n2;

            if ((size_t)d2 + 16 > total)
                return 0;
            n2 = (uint32_t)res_u16(base + d2 + 12) + res_u16(base + d2 + 14);
            for (j = 0; j < n2 && j < 4096; j++) {
                const uint8_t *e2 = base + d2 + 16 + (size_t)j * 8;
                uint32_t off2;

                if (!res_name_matches(base, total, res_u32(e2), name_id, name_str))
                    continue;
                off2 = res_u32(e2 + 4);
                if (!(off2 & 0x80000000u))
                    continue;
                {
                    uint32_t d3 = root + (off2 & 0x7FFFFFFFu);
                    uint32_t n3;

                    if ((size_t)d3 + 16 > total)
                        return 0;
                    n3 = (uint32_t)res_u16(base + d3 + 12) + res_u16(base + d3 + 14);
                    for (k = 0; k < n3 && k < 4096; k++) {
                        const uint8_t *e3 = base + d3 + 16 + (size_t)k * 8;
                        uint32_t de = root + res_u32(e3 + 4);

                        if (res_u32(e3 + 4) & 0x80000000u)
                            continue;
                        if ((size_t)de + 16 > total)
                            return 0;
                        *rva = res_u32(base + de);
                        *size = res_u32(base + de + 4);
                        return *size != 0;
                    }
                }
            }
        }
    }
    return 0;
}

/* ------------------------------------------------------------- LoadString */

KIMI_WINAPI w32_bool shim_LoadStringW(w32_handle mod, w32_dword id, uint16_t *buf,
                                      int32_t cap)
{
    kimi_w32_ctx *c = kimi_ctx();
    const uint8_t *base;
    uint8_t *blob;
    size_t total;
    w32_dword block = (id >> 4) + 1, rva = 0, size = 0, off;
    uint32_t i;

    if (!buf || cap <= 0 || !kimi_ptr_ok(buf, (size_t)cap * 2))
        return 0;
    buf[0] = 0;
    base = res_base(c, mod, &total);
    if (!base)
        return 0;
    if (!res_lookup(base, total, RT_STRING_ID, NULL, block, NULL, &rva, &size))
        return 0;
    blob = (uint8_t *)base + rva;
    off = 0;
    for (i = 0; i < 16; i++) {
        uint16_t len;

        if ((size_t)off + 2 > size)
            return 0;
        len = res_u16(blob + off);
        off += 2;
        if ((size_t)off + (size_t)len * 2 > size)
            return 0;
        if (i == (id & 15u)) {
            uint16_t n = len < (uint16_t)(cap - 1) ? len : (uint16_t)(cap - 1);
            uint16_t j;

            for (j = 0; j < n; j++)
                buf[j] = res_u16(blob + off + (size_t)j * 2);
            buf[n] = 0;
            return (w32_bool)n;
        }
        off += (uint32_t)len * 2;
        if (len & 1u)
            off += 2; /* entries are word aligned */
    }
    return 0;
}

KIMI_WINAPI w32_bool shim_LoadStringA(w32_handle mod, w32_dword id, char *buf, int32_t cap)
{
    uint16_t *wide;
    size_t units;
    int32_t n;

    if (!buf || cap <= 0)
        return 0;
    buf[0] = 0;
    wide = (uint16_t *)calloc((size_t)cap + 1, sizeof(uint16_t));
    if (!wide)
        return 0;
    n = (int32_t)shim_LoadStringW(mod, id, wide, cap);
    if (n > 0) {
        char narrow[4096];

        narrow[0] = 0;
        units = kimi_utf16_to_utf8(wide, (size_t)n, narrow, sizeof(narrow));
        if (units != 0) {
            snprintf(buf, (size_t)cap, "%s", narrow);
            n = (int32_t)strlen(buf);
        } else {
            buf[0] = 0;
            n = 0;
        }
    }
    free(wide);
    return (w32_bool)n;
}

/* ------------------------------------------------- FindResource and friends */

/* The handle Windows hands out is a pointer to the IMAGE_RESOURCE_DATA_ENTRY,
 * so LoadResource and SizeofResource can read the payload RVA and size back
 * from it without remembering a table. */
static int res_entry(const uint8_t *base, size_t total, w32_dword type_id,
                     const uint16_t *type_str, w32_dword name_id,
                     const uint16_t *name_str, size_t *entry)
{
    uint32_t root = res_dir_rva(base, total);
    uint32_t n, i, j, k;

    if (root == 0 || (size_t)root + 16 > total)
        return 0;
    n = (uint32_t)res_u16(base + root + 12) + res_u16(base + root + 14);
    for (i = 0; i < n && i < 4096; i++) {
        const uint8_t *e = base + root + 16 + (size_t)i * 8;
        uint32_t off, d2, n2;

        if (!res_name_matches(base, total, res_u32(e), type_id, type_str))
            continue;
        off = res_u32(e + 4);
        if (!(off & 0x80000000u))
            continue;
        d2 = root + (off & 0x7FFFFFFFu);
        if ((size_t)d2 + 16 > total)
            return 0;
        n2 = (uint32_t)res_u16(base + d2 + 12) + res_u16(base + d2 + 14);
        for (j = 0; j < n2 && j < 4096; j++) {
            const uint8_t *e2 = base + d2 + 16 + (size_t)j * 8;
            uint32_t off2, d3, n3;

            if (!res_name_matches(base, total, res_u32(e2), name_id, name_str))
                continue;
            off2 = res_u32(e2 + 4);
            if (!(off2 & 0x80000000u))
                continue;
            d3 = root + (off2 & 0x7FFFFFFFu);
            if ((size_t)d3 + 16 > total)
                return 0;
            n3 = (uint32_t)res_u16(base + d3 + 12) + res_u16(base + d3 + 14);
            for (k = 0; k < n3 && k < 4096; k++) {
                const uint8_t *e3 = base + d3 + 16 + (size_t)k * 8;
                uint32_t de;

                if (res_u32(e3 + 4) & 0x80000000u)
                    continue;
                de = root + res_u32(e3 + 4);
                if ((size_t)de + 16 > total)
                    return 0;
                *entry = (size_t)de;
                return 1;
            }
        }
    }
    return 0;
}

KIMI_WINAPI w32_handle shim_FindResourceExW(w32_handle mod, const uint16_t *name,
                                            const uint16_t *type, w32_dword lang)
{
    kimi_w32_ctx *c = kimi_ctx();
    const uint8_t *base;
    size_t total, entry = 0;
    w32_dword name_id = 0, type_id = 0;
    const uint16_t *name_str = NULL, *type_str = NULL;

    (void)lang;
    if (!kimi_ptr_ok(name, 2) || !kimi_ptr_ok(type, 2)) {
        kimi_set_last_error(c, RES_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    base = res_base(c, mod, &total);
    if (!base) {
        kimi_set_last_error(c, RES_ERROR_MOD_NOT_FOUND);
        return 0;
    }
    if ((uintptr_t)type >> 16)
        type_str = type;
    else
        type_id = (w32_dword)(uintptr_t)type;
    if ((uintptr_t)name >> 16)
        name_str = name;
    else
        name_id = (w32_dword)(uintptr_t)name;
    if (!res_entry(base, total, type_id, type_str, name_id, name_str, &entry)) {
        size_t e2 = 0;

        /* Report "type missing" when the type itself is absent. */
        if (!res_entry(base, total, type_id, type_str, 1, NULL, &e2))
            kimi_set_last_error(c, RES_ERROR_RESOURCE_TYPE_NOT_FOUND);
        else
            kimi_set_last_error(c, RES_ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    }
    return (w32_handle)((uintptr_t)base + entry);
}

KIMI_WINAPI w32_handle shim_FindResourceW(w32_handle mod, const uint16_t *name,
                                          const uint16_t *type)
{
    return shim_FindResourceExW(mod, name, type, 0);
}

KIMI_WINAPI w32_handle shim_FindResourceExA(w32_handle mod, const char *name,
                                            const char *type, w32_dword lang)
{
    uint16_t wname[512], wtype[512];
    const uint16_t *np = (const uint16_t *)name;
    const uint16_t *tp = (const uint16_t *)type;

    if (!name || !type || !kimi_ptr_ok(name, 1) || !kimi_ptr_ok(type, 1)) {
        kimi_set_last_error(kimi_ctx(), RES_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if ((uintptr_t)name >> 16) {
        if (!kimi_utf8_to_utf16(name, wname, 512))
            return 0;
        np = wname;
    }
    if ((uintptr_t)type >> 16) {
        if (!kimi_utf8_to_utf16(type, wtype, 512))
            return 0;
        tp = wtype;
    }
    return shim_FindResourceExW(mod, np, tp, lang);
}

KIMI_WINAPI w32_handle shim_FindResourceA(w32_handle mod, const char *name, const char *type)
{
    return shim_FindResourceExA(mod, name, type, 0);
}

/* LoadResource turns the data entry into a pointer to the payload. */
KIMI_WINAPI w32_ptr shim_LoadResource(w32_handle mod, w32_handle res)
{
    kimi_w32_ctx *c = kimi_ctx();
    const uint8_t *entry = (const uint8_t *)(uintptr_t)res;
    size_t total;

    (void)mod;
    if (!res || !kimi_ptr_ok(entry, 8)) {
        kimi_set_last_error(c, RES_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (!res_base(c, 0, &total)) {
        kimi_set_last_error(c, RES_ERROR_MOD_NOT_FOUND);
        return 0;
    }
    return (w32_ptr)(uintptr_t)((const uint8_t *)c->img.base + res_u32(entry));
}

KIMI_WINAPI w32_ptr shim_LockResource(w32_ptr res)
{
    return res;
}

KIMI_WINAPI w32_dword shim_SizeofResource(w32_handle mod, w32_handle res)
{
    const uint8_t *entry = (const uint8_t *)(uintptr_t)res;
    kimi_w32_ctx *c = kimi_ctx();
    size_t total;

    (void)mod;
    if (!res || !kimi_ptr_ok(entry, 8)) {
        kimi_set_last_error(c, RES_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (!res_base(c, 0, &total)) {
        kimi_set_last_error(c, RES_ERROR_MOD_NOT_FOUND);
        return 0;
    }
    return res_u32(entry + 4);
}

KIMI_WINAPI w32_bool shim_FreeResource(w32_handle res)
{
    (void)res;
    return 0;
}
