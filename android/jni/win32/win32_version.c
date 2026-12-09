/* win32_version.c - version.dll (version information resources).
 *
 * This is a real implementation, not a stub: GetFileVersionInfo(Size)W reads
 * the PE image of the requested file, walks its resource directory for
 * RT_VERSION entry 1 and hands back the VS_VERSIONINFO block that the image
 * actually contains.  VerQueryValue then walks that block for the root
 * VS_FIXEDFILEINFO, \\VarFileInfo\\Translation and any
 * \\StringFileInfo\\<lang><codepage>\\<key> string.  A file with no version
 * resource fails with ERROR_RESOURCE_DATA_NOT_FOUND and a missing string
 * fails with ERROR_RESOURCE_NAME_NOT_FOUND, exactly like Windows.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include <strings.h>
#include <sys/stat.h>
#include <unistd.h>

#include "win32.h"
#include "win32_internal.h"

#define V_ERROR_RESOURCE_DATA_NOT_FOUND 1812
#define V_ERROR_RESOURCE_TYPE_NOT_FOUND 1813
#define V_ERROR_RESOURCE_NAME_NOT_FOUND 1814
#define V_ERROR_BAD_ARGUMENTS 160

#define RT_VERSION 16
#define VS_FFI_SIGNATURE 0xFEEF04BDu

static w32_bool vfail(kimi_w32_ctx *c, w32_dword err)
{
    kimi_set_last_error(kimi_ctx(), err);
    return 0;
}

/* ------------------------------------------------------------ file image */

typedef struct {
    uint8_t *data;
    size_t len;
} vfile;

static int vfile_read(const uint16_t *wpath, vfile *out)
{
    char host[4096];
    struct stat st;
    int fd;
    ssize_t got;
    uint8_t *buf;

    memset(out, 0, sizeof(*out));
    if (!wpath || kimi_utf16_to_utf8(wpath, -1, host, sizeof(host)) == 0 || !host[0])
        return 0;
    if (kimi_host_path(host, host, sizeof(host)) != 0)
        return 0;
    fd = open(host, O_RDONLY);
    if (fd < 0)
        return 0;
    if (fstat(fd, &st) != 0 || st.st_size <= 0) {
        close(fd);
        return 0;
    }
    buf = (uint8_t *)malloc((size_t)st.st_size);
    if (!buf) {
        close(fd);
        return 0;
    }
    got = read(fd, buf, (size_t)st.st_size);
    close(fd);
    if (got != st.st_size) {
        free(buf);
        return 0;
    }
    out->data = buf;
    out->len = (size_t)st.st_size;
    return 1;
}

static w32_dword v_u32(const uint8_t *p)
{
    w32_dword v;
    memcpy(&v, p, 4);
    return v;
}

static uint16_t v_u16(const uint8_t *p)
{
    uint16_t v;
    memcpy(&v, p, 2);
    return v;
}

/* Translate an RVA into a file offset using the section table. */
static size_t v_rva_to_off(const uint8_t *img, size_t len, size_t pe, w32_dword rva)
{
    const uint8_t *coff = img + pe + 4;
    uint16_t nsect = v_u16(coff + 2);
    uint16_t optsize = v_u16(coff + 16);
    const uint8_t *sec = coff + 20 + optsize;
    unsigned i;

    for (i = 0; i < nsect; i++, sec += 40) {
        w32_dword va = v_u32(sec + 12);
        w32_dword vsize = v_u32(sec + 8);
        w32_dword raw = v_u32(sec + 20);
        size_t span = vsize ? vsize : v_u32(sec + 16);

        if (rva >= va && (size_t)(rva - va) < span) {
            size_t off = raw + (size_t)(rva - va);

            if (off >= len || off == 0)
                return 0;
            return off;
        }
    }
    return 0;
}

/* Walk the resource directory tree.  Every offset stored in an entry is
 * relative to the resource directory root (not to the enclosing directory),
 * so the root offset is carried along as `base`.  The root level selects the
 * resource type; the name and language levels below it take the first entry.
 * Returns 0 when no matching data entry exists. */
static int v_res_dir(const uint8_t *img, size_t len, size_t base, size_t dir_off,
                     w32_dword want_name, int by_name, int depth,
                     w32_dword *data_rva, w32_dword *data_size)
{
    /* NumberOfNamedEntries lives at +12 and NumberOfIdEntries at +14, both
     * 16-bit, so they must not be read as one 32-bit word. */
    w32_dword nr = (w32_dword)v_u16(img + dir_off + 12) + v_u16(img + dir_off + 14);
    unsigned i;

    if (depth > 4 || dir_off + 16 > len)
        return 0;
    for (i = 0; i < nr && i < 4096; i++) {
        const uint8_t *ent = img + dir_off + 16 + (size_t)i * 8;
        w32_dword name = v_u32(ent);
        w32_dword off = v_u32(ent + 4);

        if (dir_off + 16 + (size_t)i * 8 + 8 > len)
            return 0;
        if (by_name) {
            /* The name level: any numeric id will do. */
            if (name & 0x80000000u)
                continue;
        } else {
            if ((name & 0x80000000u) || name != want_name)
                continue;
        }
        if (off & 0x80000000u) {
            size_t child = base + (size_t)(off & 0x7FFFFFFFu);

            if (child + 16 > len)
                continue;
            if (v_res_dir(img, len, base, child, want_name, 1, depth + 1,
                          data_rva, data_size))
                return 1;
            continue;
        }
        {
            size_t de = base + (size_t)off;

            if (de + 16 > len)
                return 0;
            *data_rva = v_u32(img + de);
            *data_size = v_u32(img + de + 4);
            return 1;
        }
    }
    return 0;
}

static int v_read_version(const uint16_t *wpath, uint8_t **blob, size_t *blob_len,
                          w32_dword *w32err)
{
    vfile f;
    size_t pe, res_off;
    w32_dword res_rva, data_rva = 0, data_size = 0;
    size_t off;

    *blob = NULL;
    *blob_len = 0;
    if (!vfile_read(wpath, &f)) {
        *w32err = V_ERROR_RESOURCE_TYPE_NOT_FOUND;
        return 0;
    }
    if (f.len < 0x40 || f.data[0] != 'M' || f.data[1] != 'Z') {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_TYPE_NOT_FOUND;
        return 0;
    }
    pe = v_u32(f.data + 0x3C);
    if (pe + 24 > f.len || memcmp(f.data + pe, "PE\0\0", 4) != 0) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_TYPE_NOT_FOUND;
        return 0;
    }
    {
        const uint8_t *coff = f.data + pe + 4;
        uint16_t optsize = v_u16(coff + 16);
        const uint8_t *opt = coff + 20;

        if (optsize < 112 || (size_t)(opt - f.data) + optsize > f.len) {
            free(f.data);
            *w32err = V_ERROR_RESOURCE_TYPE_NOT_FOUND;
            return 0;
        }
        /* PE32 optional headers start the data directories at +96, PE32+ at
         * +112 because ImageBase is 8 bytes wide.  The resource directory is
         * entry 2 in both layouts. */
        {
            uint16_t magic = v_u16(opt);

            res_rva = v_u32(opt + (magic == 0x20B ? 112 : 96) + 2 * 8);
        }
    }
    if (res_rva == 0) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_DATA_NOT_FOUND;
        return 0;
    }
    res_off = v_rva_to_off(f.data, f.len, pe, res_rva);
    if (res_off == 0) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_DATA_NOT_FOUND;
        return 0;
    }
    if (!v_res_dir(f.data, f.len, res_off, res_off, RT_VERSION, 0, 0, &data_rva, &data_size) ||
        data_size == 0) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_DATA_NOT_FOUND;
        return 0;
    }
    off = v_rva_to_off(f.data, f.len, pe, data_rva);
    if (off == 0 || off + data_size > f.len) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_DATA_NOT_FOUND;
        return 0;
    }
    *blob = (uint8_t *)malloc(data_size);
    if (!*blob) {
        free(f.data);
        *w32err = V_ERROR_RESOURCE_DATA_NOT_FOUND;
        return 0;
    }
    memcpy(*blob, f.data + off, data_size);
    *blob_len = data_size;
    free(f.data);
    return 1;
}

/* --------------------------------------------------- GetFileVersionInfo* */

/* The block handed out is cached so GetFileVersionInfoSize + GetFileVersionInfo
 * do not read the file twice; only the most recent request is kept, which is
 * what the API's (path, handle) pairing actually requires. */
static struct {
    char path[4096];
    uint8_t *data;
    size_t len;
    int valid;
} g_vcache;

static w32_dword v_size_common(const uint16_t *wpath)
{
    kimi_w32_ctx *c = kimi_ctx();
    char host[4096];
    uint8_t *blob = NULL;
    size_t blen = 0;
    w32_dword err = 0;

    if (!wpath || !kimi_ptr_ok(wpath, 2)) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (!v_read_version(wpath, &blob, &blen, &err)) {
        kimi_set_last_error(kimi_ctx(), err);
        return 0;
    }
    if (g_vcache.valid)
        free(g_vcache.data);
    g_vcache.data = blob;
    g_vcache.len = blen;
    g_vcache.valid = 1;
    g_vcache.path[0] = '\0';
    if (kimi_utf16_to_utf8(wpath, -1, host, sizeof(host)))
        snprintf(g_vcache.path, sizeof(g_vcache.path), "%s", host);
    (void)c;
    return (w32_dword)blen;
}

KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeW(const uint16_t *wpath, w32_dword *handle)
{
    return v_size_common(wpath);
}

KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeExW(w32_dword flags, const uint16_t *wpath,
                                                     w32_dword *handle)
{
    if (flags & ~7u) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    return v_size_common(wpath);
}

KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeA(const char *path, w32_dword *handle)
{
    uint16_t wpath[4096];

    if (!path || !kimi_ptr_ok(path, 1) || kimi_utf8_to_utf16(path, wpath, 4096) == 0) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    return v_size_common(wpath);
}

KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeExA(w32_dword flags, const char *path,
                                                     w32_dword *handle)
{
    uint16_t wpath[4096];

    if (flags & ~7u) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (!path || !kimi_ptr_ok(path, 1) || kimi_utf8_to_utf16(path, wpath, 4096) == 0) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    return v_size_common(wpath);
}

static w32_bool v_info_common(const uint16_t *wpath, void *block, w32_dword len)
{
    char host[4096];
    uint8_t *blob = NULL;
    size_t blen = 0;
    w32_dword err = 0;
    int cached;

    if (!wpath || !block || len == 0 || !kimi_ptr_ok(block, len)) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    cached = 0;
    if (g_vcache.valid && kimi_utf16_to_utf8(wpath, -1, host, sizeof(host))) {
        if (strcmp(host, g_vcache.path) == 0) {
            blob = g_vcache.data;
            blen = g_vcache.len;
            cached = 1;
        }
    }
    if (!cached) {
        if (!v_read_version(wpath, &blob, &blen, &err)) {
            kimi_set_last_error(kimi_ctx(), err);
            return 0;
        }
    }
    if (blen > len)
        blen = len;
    memcpy(block, blob, blen);
    if (!cached)
        free(blob);
    return 1;
}

KIMI_WINAPI w32_bool shim_GetFileVersionInfoW(const uint16_t *wpath, w32_dword handle,
                                              w32_dword len, void *block)
{
    (void)handle;
    return v_info_common(wpath, block, len);
}

KIMI_WINAPI w32_bool shim_GetFileVersionInfoExW(w32_dword flags, const uint16_t *wpath,
                                                w32_dword handle, w32_dword len, void *block)
{
    (void)handle;
    if (flags & ~7u)
        return vfail(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
    return v_info_common(wpath, block, len);
}

KIMI_WINAPI w32_bool shim_GetFileVersionInfoA(const char *path, w32_dword handle,
                                              w32_dword len, void *block)
{
    uint16_t wpath[4096];

    if (!path || !kimi_ptr_ok(path, 1) || kimi_utf8_to_utf16(path, wpath, 4096) == 0)
        return vfail(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
    return v_info_common(wpath, block, len);
}

KIMI_WINAPI w32_bool shim_GetFileVersionInfoExA(w32_dword flags, const char *path,
                                                w32_dword handle, w32_dword len, void *block)
{
    uint16_t wpath[4096];

    if (flags & ~7u)
        return vfail(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
    if (!path || !kimi_ptr_ok(path, 1) || kimi_utf8_to_utf16(path, wpath, 4096) == 0)
        return vfail(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
    return v_info_common(wpath, block, len);
}

/* --------------------------------------------------------- VerQueryValue */

/* VS_VERSIONINFO node layout: WORD wLength, WORD wValueLength, WORD wType,
 * WCHAR szKey[], padding to 4, value, padding to 4, children. */
typedef struct {
    const uint8_t *base;
    size_t off;     /* offset of the node inside the block */
    size_t len;     /* wLength */
    size_t vlen;    /* wValueLength (bytes for binary, units for text) */
    size_t key_off; /* offset of szKey */
    size_t key_chars;
    size_t value_off;
    size_t child_off;
    int has_children;
} vnode;

static size_t v_align4(size_t n)
{
    return (n + 3) & ~(size_t)3;
}

static int v_node(const uint8_t *base, size_t total, size_t off, vnode *n)
{
    size_t i, k;

    if (off + 6 > total)
        return 0;
    n->base = base;
    n->off = off;
    n->len = v_u16(base + off);
    n->vlen = v_u16(base + off + 2);
    n->key_off = off + 6;
    if (n->len < 6 || off + n->len > total)
        return 0;
    for (i = 0, k = n->key_off; k + 2 <= off + n->len; k += 2, i++)
        if (v_u16(base + k) == 0)
            break;
    n->key_chars = i;
    n->value_off = v_align4(k + 2);
    n->has_children = n->value_off < off + n->len;
    n->child_off = n->value_off;
    if (n->has_children) {
        if (n->len > 0 && v_u16(base + off + 2) != 0)
            n->child_off = v_align4(n->value_off + n->vlen);
    }
    return 1;
}

static int v_key_is(const vnode *n, const char *ascii)
{
    size_t i, alen = strlen(ascii);

    if (n->key_chars != alen)
        return 0;
    for (i = 0; i < alen; i++)
        if (v_u16(n->base + n->key_off + i * 2) != (uint16_t)(uint8_t)ascii[i])
            return 0;
    return 1;
}

static void v_key_to_ascii(const vnode *n, char *out, size_t cap)
{
    size_t i;

    for (i = 0; i + 1 < cap && i < n->key_chars; i++)
        out[i] = (char)(v_u16(n->base + n->key_off + i * 2) & 0x7F);
    if (cap)
        out[i < cap ? i : cap - 1] = '\0';
}

/* Iterate the children of a node; returns the next child offset or 0. */
static size_t v_child(const vnode *parent, size_t cur)
{
    size_t off = cur ? cur : parent->child_off;

    if (off == 0 || off < parent->off || off >= parent->off + parent->len)
        return 0;
    if (v_u16(parent->base + off) == 0)
        return 0;
    return off;
}

static size_t v_child_next(const vnode *parent, size_t cur)
{
    size_t off;

    if (!cur)
        return 0;
    off = cur + v_u16(parent->base + cur);
    if (off >= parent->off + parent->len)
        return 0;
    off = v_align4(off);
    if (off >= parent->off + parent->len || v_u16(parent->base + off) == 0)
        return 0;
    return off;
}

/* Walks "\StringFileInfo\040904b0\Key" style paths. */
static int v_query_string(const uint8_t *base, size_t total, const char *sub,
                          void **out, w32_dword *outlen)
{
    vnode root, sfi, table, str;
    char key[256];
    size_t off;
    const char *p, *dot;
    int found;

    if (!v_node(base, total, 0, &root))
        return 0;
    p = sub;
    while (*p == '\\')
        p++;
    if (strncmp(p, "StringFileInfo", 14) != 0)
        return 0;
    p += 14;
    while (*p == '\\')
        p++;
    /* language + codepage, always 8 hex digits */
    for (off = 0; off < 8 && p[off]; off++)
        if (!isxdigit((unsigned char)p[off]))
            return 0;
    if (off != 8)
        return 0;
    snprintf(key, sizeof(key), "%.8s", p);
    dot = p + 8;
    while (*dot == '\\')
        dot++;
    if (!*dot)
        return 0;

    found = 0;
    for (off = v_child(&root, 0); off; off = v_child_next(&root, off)) {
        char dk[64];

        if (!v_node(base, total, off, &sfi)) {
            kimi_dbg("vq: node fail at %zu\n", off);
            continue;
        }
        v_key_to_ascii(&sfi, dk, sizeof(dk));
        kimi_dbg("vq: root child '%s' child_off=%zu\n", dk, sfi.child_off);
        if (!v_key_is(&sfi, "StringFileInfo"))
            continue;
        {
            size_t toff;

            for (toff = v_child(&sfi, 0); toff; toff = v_child_next(&sfi, toff)) {
                char tk[16];

                if (!v_node(base, total, toff, &table))
                    continue;
                v_key_to_ascii(&table, tk, sizeof(tk));
                kimi_dbg("vq: table '%s' vs '%s' child_off=%zu\n", tk, key, table.child_off);
                if (strcasecmp(tk, key) != 0)
                    continue;
                {
                    size_t soff;

                    for (soff = v_child(&table, 0); soff;
                         soff = v_child_next(&table, soff)) {
                        char sk[64];

                        if (!v_node(base, total, soff, &str))
                            continue;
                        v_key_to_ascii(&str, sk, sizeof(sk));
                        kimi_dbg("vq: string '%s' want '%s' valoff=%zu vlen=%u\n", sk, dot,
                                 str.value_off, (unsigned)str.vlen);
                        if (!v_key_is(&str, dot))
                            continue;
                        *out = (void *)(uintptr_t)(base + str.value_off);
                        *outlen = (w32_dword)(str.vlen ? str.vlen * 2 : 0);
                        found = 1;
                        break;
                    }
                }
                if (found)
                    break;
            }
        }
        if (found)
            break;
    }
    return found;
}

static int v_query_translation(const uint8_t *base, size_t total, void **out, w32_dword *outlen)
{
    vnode root, vfi;
    size_t off;

    if (!v_node(base, total, 0, &root)) {
        return 0;
    }
    for (off = v_child(&root, 0); off; off = v_child_next(&root, off)) {
        if (!v_node(base, total, off, &vfi))
            continue;
        if (!v_key_is(&vfi, "VarFileInfo"))
            continue;
        {
            size_t toff;

            for (toff = v_child(&vfi, 0); toff; toff = v_child_next(&vfi, toff)) {
                vnode tr;

                if (!v_node(base, total, toff, &tr) || !v_key_is(&tr, "Translation"))
                    continue;
                *out = (void *)(uintptr_t)(base + tr.value_off);
                *outlen = (w32_dword)tr.vlen;
                return 1;
            }
        }
    }
    return 0;
}

KIMI_WINAPI w32_bool shim_VerQueryValueW(const void *block, const uint16_t *sub,
                                         void **buf, w32_dword *len)
{
    kimi_w32_ctx *c = kimi_ctx();
    char sub_ascii[512];
    const uint8_t *base = (const uint8_t *)block;
    size_t total;

    if (!block || !sub || !buf || !len || !kimi_ptr_ok(block, 6) || !kimi_ptr_ok(sub, 2)) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    total = v_u16(base);
    if (total < 6 || !kimi_ptr_ok(block, total)) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    *buf = NULL;
    *len = 0;
    if (kimi_utf16_to_utf8(sub, -1, sub_ascii, sizeof(sub_ascii)) == 0) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (strcmp(sub_ascii, "\\") == 0) {
        vnode root;

        if (!v_node(base, total, 0, &root) || root.vlen < 52 ||
            root.value_off + 52 > total)
            return vfail(c, V_ERROR_RESOURCE_NAME_NOT_FOUND);
        *buf = (void *)(uintptr_t)(base + root.value_off);
        *len = 52;
        return 1;
    }
    if (strncasecmp(sub_ascii, "\\VarFileInfo\\", 13) == 0) {
        if (!v_query_translation(base, total, buf, len))
            return vfail(c, V_ERROR_RESOURCE_NAME_NOT_FOUND);
        return 1;
    }
    if (strncasecmp(sub_ascii, "\\StringFileInfo\\", 15) == 0) {
        if (!v_query_string(base, total, sub_ascii, buf, len))
            return vfail(c, V_ERROR_RESOURCE_NAME_NOT_FOUND);
        return 1;
    }
    return vfail(c, V_ERROR_RESOURCE_NAME_NOT_FOUND);
}

/* VerQueryValueA returns ANSI strings for the StringFileInfo queries; convert
 * the UTF-16 value into a per-call buffer. */
static char g_va_buf[4096];

KIMI_WINAPI w32_bool shim_VerQueryValueA(const void *block, const char *sub,
                                         void **buf, w32_dword *len)
{
    uint16_t wsub[512];
    void *wbuf = NULL;
    w32_dword wlen = 0;

    if (!sub || !kimi_ptr_ok(sub, 1) || !kimi_utf8_to_utf16(sub, wsub, 512)) {
        kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
        return 0;
    }
    if (!shim_VerQueryValueW(block, wsub, &wbuf, &wlen))
        return 0;
    /* The root block and the translation table are binary: hand them back
     * unchanged.  Strings are converted. */
    if (strncasecmp(sub, "\\StringFileInfo\\", 15) == 0) {
        if (kimi_utf16_to_utf8((const uint16_t *)wbuf, (size_t)(wlen / 2), g_va_buf,
                               sizeof(g_va_buf)) == 0) {
            kimi_set_last_error(kimi_ctx(), V_ERROR_BAD_ARGUMENTS);
            return 0;
        }
        *buf = g_va_buf;
        *len = (w32_dword)strlen(g_va_buf) + 1;
        return 1;
    }
    *buf = wbuf;
    *len = wlen;
    return 1;
}

/* ------------------------------------------------------ VerLanguageName */

KIMI_WINAPI w32_dword shim_VerLanguageNameW(w32_dword lang, uint16_t *buf, w32_dword cap)
{
    const char *name = NULL;
    uint16_t wname[128];

    switch (lang) {
    case 0x0409: name = "English (United States)"; break;
    case 0x0809: name = "English (United Kingdom)"; break;
    case 0x0407: name = "German (Germany)"; break;
    case 0x040C: name = "French (France)"; break;
    case 0x0410: name = "Italian (Italy)"; break;
    case 0x040A: name = "Spanish (Spain)"; break;
    case 0x0411: name = "Japanese (Japan)"; break;
    case 0x0804: name = "Chinese (Simplified)"; break;
    case 0x0404: name = "Chinese (Traditional)"; break;
    case 0x0419: name = "Russian (Russia)"; break;
    default: name = NULL; break;
    }
    if (!name)
        return 0;
    if (kimi_utf8_to_utf16(name, wname, 128) == 0)
        return 0;
    {
        w32_dword i = 0;

        while (wname[i] && (cap == 0 || i + 1 < cap)) {
            if (buf)
                buf[i] = wname[i];
            i++;
        }
        if (buf && cap)
            buf[i] = 0;
        return i;
    }
}