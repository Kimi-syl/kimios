/* KimiOS Windows compatibility layer - advapi32 (partial).
 *
 * System32 command line tools link advapi32.dll for two very different
 * reasons: the registry (more.com, certutil) and IsTextUnicode (sort).  Both
 * are implemented here for real; everything else that advapi32 exports in a
 * full Windows install resolves to the linked honest-failure stub instead of
 * being faked.
 *
 * The registry is a real, small, in-memory tree.  It is not backed by the
 * host registry (there is none), it starts out holding only the values this
 * layer itself reports through GetVersionExW, and a lookup of anything else
 * fails with ERROR_FILE_NOT_FOUND exactly as it would on a Windows install
 * where the key does not exist.  Code paths that read optional settings see
 * "not configured", which is what an untouched profile looks like, rather
 * than a silently fabricated success.
 */
#define _GNU_SOURCE
#include "win32_internal.h"
#include "win32_shims.h"

#include <stdlib.h>
#include <string.h>
#include <ctype.h>

static kimi_w32_ctx *RX(void)
{
    return kimi_ctx();
}

static int rfail(kimi_w32_ctx *c, w32_dword err)
{
    kimi_set_last_error(c, err);
    return err;
}

/* ------------------------------------------------------ small text helpers */

static size_t awlen(const uint16_t *s)
{
    size_t n = 0;

    if (!s)
        return 0;
    while (s[n])
        n++;
    return n;
}

static int aicmp(const char *a, const char *b)
{
    while (*a && *b) {
        int ca = tolower((unsigned char)*a);
        int cb = tolower((unsigned char)*b);

        if (ca != cb)
            return ca - cb;
        a++;
        b++;
    }
    return tolower((unsigned char)*a) - tolower((unsigned char)*b);
}

static int wicmp(const uint16_t *a, const uint16_t *b)
{
    size_t i = 0;

    for (;;) {
        uint16_t ca = a ? a[i] : 0;
        uint16_t cb = b ? b[i] : 0;

        if (!ca || !cb)
            return (int)ca - (int)cb;
        if (ca != cb) {
            int la = (ca >= 'A' && ca <= 'Z') ? ca + 32 : ca;
            int lb = (cb >= 'A' && cb <= 'Z') ? cb + 32 : cb;

            if (la != lb)
                return la - lb;
        }
        i++;
    }
}

static void wcopy(uint16_t *dst, const char *src, size_t cap)
{
    size_t i = 0;

    if (!dst || cap == 0)
        return;
    while (src && src[i] && i + 1 < cap) {
        dst[i] = (uint16_t)(unsigned char)src[i];
        i++;
    }
    dst[i] = 0;
}

static size_t acopy(char *dst, const uint16_t *src, size_t cap)
{
    size_t i = 0;

    if (!dst || cap == 0)
        return 0;
    while (src && src[i] && i + 1 < cap) {
        uint16_t ch = src[i];

        dst[i] = (ch < 0x80) ? (char)ch : '?';
        i++;
    }
    dst[i] = '\0';
    return i;
}

/* --------------------------------------------------- in-memory registry */

#define REG_MAX_KEYS 64
#define REG_MAX_VALUES 16
#define REG_VALUE_MAX 1024
#define REG_HANDLE_BASE 0x0A000000u
#define REG_PATH_MAX 384

typedef struct {
    int used;
    int root;
    char path[REG_PATH_MAX];
    int nvalues;
    struct {
        int used;
        char name[64];
        w32_dword type;
        w32_dword len;
        unsigned char data[REG_VALUE_MAX];
    } values[REG_MAX_VALUES];
} reg_key;

static reg_key g_reg[REG_MAX_KEYS];
static int g_reg_init;

static const char *const g_reg_roots[] = {
    "HKEY_CLASSES_ROOT",
    "HKEY_CURRENT_USER",
    "HKEY_LOCAL_MACHINE",
    "HKEY_USERS",
    "HKEY_CURRENT_CONFIG",
    "HKEY_PERFORMANCE_DATA",
};

static int reg_new_key(const char *path, int root)
{
    int i;

    for (i = 0; i < REG_MAX_KEYS; i++) {
        reg_key *k = &g_reg[i];

        if (!k->used) {
            memset(k, 0, sizeof(*k));
            k->used = 1;
            k->root = root;
            strncpy(k->path, path, sizeof(k->path) - 1);
            return i;
        }
    }
    return -1;
}

static int reg_find(const char *path)
{
    int i;

    for (i = 0; i < REG_MAX_KEYS; i++)
        if (g_reg[i].used && aicmp(g_reg[i].path, path) == 0)
            return i;
    return -1;
}

static int reg_root_index(w32_handle hkey)
{
    switch ((w32_dword)hkey) {
    case 0x80000000u:
        return 0;
    case 0x80000001u:
        return 1;
    case 0x80000002u:
        return 2;
    case 0x80000003u:
        return 3;
    case 0x80000005u:
        return 4;
    case 0x80000004u:
        return 5;
    default:
        return -1;
    }
}

/* Resolve a guest KEY handle to a key index. */
static int reg_index(w32_handle hkey)
{
    int r = reg_root_index(hkey);
    w32_dword v = (w32_dword)hkey;

    if (r >= 0)
        return r;
    if (v < REG_HANDLE_BASE || v >= REG_HANDLE_BASE + REG_MAX_KEYS)
        return -1;
    r = (int)(v - REG_HANDLE_BASE);
    return g_reg[r].used ? r : -1;
}

static int reg_set(w32_dword type, const void *data, w32_dword len)
{
    return (type == 1 || type == 2 || type == 3 || type == 4 || type == 7 ||
            type == 0x10000) && len <= REG_VALUE_MAX && (data || len == 0);
}

static void reg_seed(void)
{
    int i, k;
    static const struct {
        const char *name;
        const char *value;
    } version[] = {
        {"ProductName", "Windows 10 Pro"},
        {"CurrentBuild", "19045"},
        {"CurrentVersion", "6.3"},
        {"CurrentBuildNumber", "19045"},
    };
    char path[REG_PATH_MAX];

    if (g_reg_init)
        return;
    g_reg_init = 1;
    for (i = 0; i < (int)(sizeof(g_reg_roots) / sizeof(g_reg_roots[0])); i++)
        reg_new_key(g_reg_roots[i], 1);
    snprintf(path, sizeof(path), "%s\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
             "HKEY_LOCAL_MACHINE");
    k = reg_find(path);
    if (k < 0)
        k = reg_new_key(path, 0);
    if (k < 0)
        return;
    for (i = 0; i < (int)(sizeof(version) / sizeof(version[0])); i++) {
        size_t chars = strlen(version[i].value) + 1;
        w32_dword bytes = (w32_dword)(chars * 2);
        uint16_t *dst;

        if (bytes > REG_VALUE_MAX || g_reg[k].nvalues >= REG_MAX_VALUES)
            break;
        strncpy(g_reg[k].values[g_reg[k].nvalues].name, version[i].name, 63);
        g_reg[k].values[g_reg[k].nvalues].type = 1;
        g_reg[k].values[g_reg[k].nvalues].len = bytes;
        dst = (uint16_t *)g_reg[k].values[g_reg[k].nvalues].data;
        wcopy(dst, version[i].value, chars);
        g_reg[k].values[g_reg[k].nvalues].used = 1;
        g_reg[k].nvalues++;
    }
}

static int reg_value(reg_key *k, const uint16_t *name)
{
    int i;

    if (!name || !name[0])
        return -1; /* the unnamed default value is not modelled */
    for (i = 0; i < k->nvalues; i++) {
        uint16_t wn[64];

        if (!k->values[i].used)
            continue;
        wcopy(wn, k->values[i].name, 64);
        if (wicmp(wn, name) == 0)
            return i;
    }
    return -1;
}

/* Build the full path of a key opened relative to |base|. */
static int reg_join(int base, const uint16_t *sub, char *out, size_t cap)
{
    size_t n;
    char narrow[REG_PATH_MAX];

    if (!g_reg[base].path[0])
        return -1;
    n = strlen(g_reg[base].path);
    if (n + 2 >= cap)
        return -1;
    memcpy(out, g_reg[base].path, n);
    out[n] = '\\';
    out[n + 1] = '\0';
    /* Sub key names are ASCII in every program this layer supports. */
    if (acopy(narrow, sub, sizeof(narrow)) > 0) {
        if (n + 1 + strlen(narrow) + 1 > cap)
            return -1;
        strcat(out, narrow);
    } else {
        out[n] = '\0';
    }
    return 0;
}

static w32_dword reg_open(w32_handle hkey, const uint16_t *sub, w32_dword *out)
{
    kimi_w32_ctx *c = RX();
    int base, idx;
    char path[REG_PATH_MAX];

    reg_seed();
    base = reg_index(hkey);
    if (base < 0)
        return (w32_dword)rfail(c, 6 /* ERROR_INVALID_HANDLE */);
    if (!sub || !sub[0]) {
        *out = (w32_dword)(REG_HANDLE_BASE + base);
        return 0;
    }
    if (reg_join(base, sub, path, sizeof(path)) != 0)
        return (w32_dword)rfail(c, 87 /* ERROR_INVALID_PARAMETER */);
    idx = reg_find(path);
    if (idx < 0)
        return (w32_dword)rfail(c, 2 /* ERROR_FILE_NOT_FOUND */);
    *out = (w32_dword)(REG_HANDLE_BASE + idx);
    return 0;
}

KIMI_WINAPI w32_dword shim_RegOpenKeyExW(w32_handle hkey, const uint16_t *sub,
                                         w32_dword options, w32_dword desired,
                                         w32_dword *result)
{
    (void)options;
    (void)desired;
    if (!result || !kimi_ptr_ok(result, sizeof(*result)))
        return (w32_dword)rfail(RX(), 87);
    return reg_open(hkey, sub, result);
}

KIMI_WINAPI w32_dword shim_RegOpenKeyExA(w32_handle hkey, const char *sub,
                                         w32_dword options, w32_dword desired,
                                         w32_dword *result)
{
    uint16_t wsub[REG_PATH_MAX];

    if (!sub) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    if (kimi_utf8_to_utf16(sub, wsub, REG_PATH_MAX) == (size_t)-1) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    return shim_RegOpenKeyExW(hkey, wsub, options, desired, result);
}

KIMI_WINAPI w32_dword shim_RegOpenKeyW(w32_handle hkey, const uint16_t *sub,
                                       w32_dword *result)
{
    return shim_RegOpenKeyExW(hkey, sub, 0, 0x20019, result);
}

KIMI_WINAPI w32_dword shim_RegOpenKeyA(w32_handle hkey, const char *sub,
                                       w32_dword *result)
{
    return shim_RegOpenKeyExA(hkey, sub, 0, 0x20019, result);
}

KIMI_WINAPI w32_dword shim_RegCloseKey(w32_handle hkey)
{
    int idx;

    reg_seed();
    idx = reg_index(hkey);
    if (idx < 0)
        return (w32_dword)rfail(RX(), 6);
    return 0;
}

KIMI_WINAPI w32_dword shim_RegQueryValueExW(w32_handle hkey, const uint16_t *name,
                                            w32_dword *reserved, w32_dword *type,
                                            unsigned char *data, w32_dword *cbData)
{
    kimi_w32_ctx *c = RX();
    int idx, vi;
    reg_key *k;
    w32_dword *tdword;

    (void)reserved;
    reg_seed();
    idx = reg_index(hkey);
    if (idx < 0)
        return (w32_dword)rfail(c, 6);
    k = &g_reg[idx];
    vi = reg_value(k, name);
    if (vi < 0)
        return (w32_dword)rfail(c, 2);
    if (type) {
        if (!kimi_ptr_ok(type, sizeof(*type)))
            return (w32_dword)rfail(c, 87);
        /* Checked before use: several callers pass a pointer that must stay
         * writable, so validate with kimi_ptr_ok above instead of trusting it. */
        tdword = type;
        *tdword = k->values[vi].type;
    }
    if (!cbData || !kimi_ptr_ok(cbData, sizeof(*cbData)))
        return (w32_dword)rfail(c, 87);
    if (!data) {
        *cbData = k->values[vi].len;
        return 0;
    }
    if (*cbData < k->values[vi].len) {
        *cbData = k->values[vi].len;
        return (w32_dword)rfail(c, 234 /* ERROR_MORE_DATA */);
    }
    if (!kimi_ptr_ok(data, k->values[vi].len))
        return (w32_dword)rfail(c, 87);
    memcpy(data, k->values[vi].data, k->values[vi].len);
    *cbData = k->values[vi].len;
    return 0;
}

KIMI_WINAPI w32_dword shim_RegQueryValueExA(w32_handle hkey, const char *name,
                                            w32_dword *reserved, w32_dword *type,
                                            unsigned char *data, w32_dword *cbData)
{
    uint16_t wname[256];

    if (!name || !kimi_ptr_ok(name, 1)) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    if (kimi_utf8_to_utf16(name, wname, 256) == (size_t)-1) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    return shim_RegQueryValueExW(hkey, wname, reserved, type, data, cbData);
}

KIMI_WINAPI w32_dword shim_RegQueryValueW(w32_handle hkey, const uint16_t *name,
                                          uint16_t *data, w32_dword *cbData)
{
    kimi_w32_ctx *c = RX();
    int idx, vi;
    reg_key *k;

    reg_seed();
    idx = reg_index(hkey);
    if (idx < 0)
        return (w32_dword)rfail(c, 6);
    k = &g_reg[idx];
    vi = reg_value(k, name);
    if (vi < 0)
        return (w32_dword)rfail(c, 2);
    if (!cbData || !kimi_ptr_ok(cbData, sizeof(*cbData)))
        return (w32_dword)rfail(c, 87);
    if (!data) {
        *cbData = k->values[vi].len;
        return 0;
    }
    if (*cbData < k->values[vi].len) {
        *cbData = k->values[vi].len;
        return (w32_dword)rfail(c, 234);
    }
    memcpy(data, k->values[vi].data, k->values[vi].len);
    *cbData = k->values[vi].len;
    return 0;
}

KIMI_WINAPI w32_dword shim_RegQueryValueA(w32_handle hkey, const char *name,
                                          char *data, w32_dword *cbData)
{
    uint16_t wname[256];

    if (!name || !kimi_ptr_ok(name, 1)) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    if (kimi_utf8_to_utf16(name, wname, 256) == (size_t)-1) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    {
        uint16_t wbuf[REG_VALUE_MAX / 2];
        w32_dword bytes = (w32_dword)sizeof(wbuf);
        w32_dword rc = shim_RegQueryValueW(hkey, wname, wbuf, &bytes);

        if (rc != 0 && rc != 234)
            return rc;
        if (data && cbData && *cbData >= bytes) {
            acopy(data, wbuf, *cbData);
            *cbData = (w32_dword)strlen(data) + 1;
        } else if (cbData) {
            *cbData = bytes;
        }
        return rc;
    }
}

KIMI_WINAPI w32_dword shim_RegSetValueExW(w32_handle hkey, const uint16_t *name,
                                          w32_dword reserved, w32_dword type,
                                          const unsigned char *data, w32_dword cbData)
{
    kimi_w32_ctx *c = RX();
    int idx, vi;
    reg_key *k;

    (void)reserved;
    reg_seed();
    idx = reg_index(hkey);
    if (idx < 0)
        return (w32_dword)rfail(c, 6);
    if (!reg_set(type, data, cbData) || (!name || !name[0]))
        return (w32_dword)rfail(c, 87);
    k = &g_reg[idx];
    vi = reg_value(k, name);
    if (vi < 0) {
        if (k->nvalues >= REG_MAX_VALUES)
            return (w32_dword)rfail(c, 8 /* ERROR_NOT_ENOUGH_MEMORY */);
        vi = k->nvalues++;
        k->values[vi].used = 1;
        acopy(k->values[vi].name, name, 64);
    }
    k->values[vi].type = type;
    k->values[vi].len = cbData;
    memset(k->values[vi].data, 0, REG_VALUE_MAX);
    if (cbData && data) {
        if (!kimi_ptr_ok(data, cbData))
            return (w32_dword)rfail(c, 87);
        memcpy(k->values[vi].data, data, cbData);
    }
    return 0;
}

KIMI_WINAPI w32_dword shim_RegSetValueW(w32_handle hkey, const uint16_t *sub,
                                        w32_dword type, const uint16_t *data,
                                        w32_dword cbData)
{
    if (cbData == (w32_dword)-1 && data)
        cbData = (w32_dword)((awlen(data) + 1) * 2);
    return shim_RegSetValueExW(hkey, sub, 0, type, (const unsigned char *)data, cbData);
}

KIMI_WINAPI w32_dword shim_RegCreateKeyExW(w32_handle hkey, const uint16_t *sub,
                                           w32_dword reserved, uint16_t *cls,
                                           w32_dword options, w32_dword desired,
                                           void *sa, w32_dword *result,
                                           w32_dword *disposition)
{
    kimi_w32_ctx *c = RX();
    int base, idx;
    char path[REG_PATH_MAX];

    (void)reserved;
    (void)cls;
    (void)options;
    (void)desired;
    (void)sa;
    reg_seed();
    base = reg_index(hkey);
    if (base < 0 || !result || !kimi_ptr_ok(result, sizeof(*result)))
        return (w32_dword)rfail(c, 87);
    if (!sub || !sub[0]) {
        *result = (w32_dword)(REG_HANDLE_BASE + base);
        if (disposition && kimi_ptr_ok(disposition, 4))
            *(w32_dword *)disposition = 2 /* REG_OPENED_EXISTING_KEY */;
        return 0;
    }
    if (reg_join(base, sub, path, sizeof(path)) != 0)
        return (w32_dword)rfail(c, 87);
    idx = reg_find(path);
    if (idx >= 0) {
        *result = (w32_dword)(REG_HANDLE_BASE + idx);
        if (disposition && kimi_ptr_ok(disposition, 4))
            *(w32_dword *)disposition = 2;
        return 0;
    }
    idx = reg_new_key(path, 0);
    if (idx < 0)
        return (w32_dword)rfail(c, 8);
    *result = (w32_dword)(REG_HANDLE_BASE + idx);
    if (disposition && kimi_ptr_ok(disposition, 4))
        *(w32_dword *)disposition = 1 /* REG_CREATED_NEW_KEY */;
    return 0;
}

KIMI_WINAPI w32_dword shim_RegCreateKeyExA(w32_handle hkey, const char *sub,
                                           w32_dword reserved, char *cls,
                                           w32_dword options, w32_dword desired,
                                           void *sa, w32_dword *result,
                                           w32_dword *disposition)
{
    uint16_t wsub[REG_PATH_MAX], wcls[256];

    (void)cls;
    if (!sub) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    if (kimi_utf8_to_utf16(sub, wsub, REG_PATH_MAX) == (size_t)-1) {
        kimi_set_last_error(RX(), 87);
        return 87;
    }
    return shim_RegCreateKeyExW(hkey, wsub, reserved, wcls, options, desired, sa,
                                result, disposition);
}

KIMI_WINAPI w32_dword shim_RegDeleteKeyW(w32_handle hkey, const uint16_t *sub)
{
    kimi_w32_ctx *c = RX();
    int base, idx;
    char path[REG_PATH_MAX];

    reg_seed();
    base = reg_index(hkey);
    if (base < 0)
        return (w32_dword)rfail(c, 6);
    if (reg_join(base, sub, path, sizeof(path)) != 0)
        return (w32_dword)rfail(c, 87);
    idx = reg_find(path);
    if (idx < 0)
        return (w32_dword)rfail(c, 2);
    if (g_reg[idx].nvalues > 0)
        return (w32_dword)rfail(c, 5 /* ERROR_ACCESS_DENIED: key not empty */);
    memset(&g_reg[idx], 0, sizeof(g_reg[idx]));
    return 0;
}

KIMI_WINAPI w32_dword shim_RegDeleteValueW(w32_handle hkey, const uint16_t *name)
{
    kimi_w32_ctx *c = RX();
    int idx, vi;

    reg_seed();
    idx = reg_index(hkey);
    if (idx < 0)
        return (w32_dword)rfail(c, 6);
    vi = reg_value(&g_reg[idx], name);
    if (vi < 0)
        return (w32_dword)rfail(c, 2);
    memset(&g_reg[idx].values[vi], 0, sizeof(g_reg[idx].values[vi]));
    return 0;
}

KIMI_WINAPI w32_dword shim_RegEnumKeyExW(w32_handle hkey, w32_dword index,
                                         uint16_t *name, w32_dword *cchName,
                                         w32_dword *reserved, uint16_t *cls,
                                         w32_dword *cchClass, void *lastWrite)
{
    kimi_w32_ctx *c = RX();
    int base, i, seen = 0;
    size_t plen;

    (void)reserved;
    (void)cls;
    (void)cchClass;
    reg_seed();
    base = reg_index(hkey);
    if (base < 0)
        return (w32_dword)rfail(c, 6);
    if (!name || !cchName || !kimi_ptr_ok(cchName, 4))
        return (w32_dword)rfail(c, 87);
    plen = strlen(g_reg[base].path);
    for (i = 0; i < REG_MAX_KEYS; i++) {
        const char *p = g_reg[i].path;
        const char *child;

        if (!g_reg[i].used || g_reg[i].root || i == base)
            continue;
        if (strlen(p) <= plen + 1)
            continue;
        if (strncmp(p, g_reg[base].path, plen) != 0 || p[plen] != '\\')
            continue;
        child = p + plen + 1;
        if (strchr(child, '\\'))
            continue; /* only direct children are enumerated */
        if (seen++ != (int)index)
            continue;
        {
            w32_dword need = (w32_dword)(strlen(child) + 1);

            if (*cchName < need) {
                *cchName = need;
                return (w32_dword)rfail(c, 234);
            }
            wcopy(name, child, *cchName);
            *cchName = need - 1;
        }
        if (lastWrite && kimi_ptr_ok(lastWrite, 8))
            memset(lastWrite, 0, 8);
        return 0;
    }
    return (w32_dword)rfail(c, 259 /* ERROR_NO_MORE_ITEMS */);
}

KIMI_WINAPI w32_dword shim_RegEnumValueW(w32_handle hkey, w32_dword index,
                                         uint16_t *name, w32_dword *cchName,
                                         w32_dword *reserved, w32_dword *type,
                                         unsigned char *data, w32_dword *cbData)
{
    kimi_w32_ctx *c = RX();
    int base, i, seen = 0;

    (void)reserved;
    reg_seed();
    base = reg_index(hkey);
    if (base < 0)
        return (w32_dword)rfail(c, 6);
    for (i = 0; i < g_reg[base].nvalues; i++) {
        w32_dword need;

        if (!g_reg[base].values[i].used)
            continue;
        if (seen++ != (int)index)
            continue;
        if (name && cchName && kimi_ptr_ok(cchName, 4)) {
            need = (w32_dword)(strlen(g_reg[base].values[i].name) + 1);
            if (*cchName < need) {
                *cchName = need;
                return (w32_dword)rfail(c, 234);
            }
            wcopy(name, g_reg[base].values[i].name, *cchName);
            *cchName = need - 1;
        }
        if (type && kimi_ptr_ok(type, 4))
            *(w32_dword *)type = g_reg[base].values[i].type;
        if (cbData && kimi_ptr_ok(cbData, 4)) {
            if (!data) {
                *cbData = g_reg[base].values[i].len;
            } else if (*cbData < g_reg[base].values[i].len) {
                *cbData = g_reg[base].values[i].len;
                return (w32_dword)rfail(c, 234);
            } else {
                memcpy(data, g_reg[base].values[i].data, g_reg[base].values[i].len);
                *cbData = g_reg[base].values[i].len;
            }
        }
        return 0;
    }
    return (w32_dword)rfail(c, 259);
}

KIMI_WINAPI w32_dword shim_RegQueryInfoKeyW(w32_handle hkey, uint16_t *cls,
                                            w32_dword *cchClass,
                                            w32_dword *reserved, w32_dword *subKeys,
                                            w32_dword *maxSubKey,
                                            w32_dword *maxClass,
                                            w32_dword *values,
                                            w32_dword *maxValueName,
                                            w32_dword *maxValueData,
                                            w32_dword *secDesc, void *lastWrite)
{
    kimi_w32_ctx *c = RX();
    int base, i, nsub = 0, nval = 0, maxname = 0, maxdata = 0;
    size_t plen;

    (void)cls;
    (void)cchClass;
    (void)reserved;
    (void)maxClass;
    (void)secDesc;
    reg_seed();
    base = reg_index(hkey);
    if (base < 0)
        return (w32_dword)rfail(c, 6);
    plen = strlen(g_reg[base].path);
    for (i = 0; i < REG_MAX_KEYS; i++) {
        const char *p = g_reg[i].path;

        if (!g_reg[i].used || i == base || strlen(p) <= plen + 1)
            continue;
        if (strncmp(p, g_reg[base].path, plen) != 0 || p[plen] != '\\')
            continue;
        if (strchr(p + plen + 1, '\\'))
            continue;
        nsub++;
    }
    for (i = 0; i < g_reg[base].nvalues; i++) {
        int nl;

        if (!g_reg[base].values[i].used)
            continue;
        nval++;
        nl = (int)strlen(g_reg[base].values[i].name);
        if (nl > maxname)
            maxname = nl;
        if ((int)g_reg[base].values[i].len > maxdata)
            maxdata = (int)g_reg[base].values[i].len;
    }
    if (subKeys && kimi_ptr_ok(subKeys, 4))
        *(w32_dword *)subKeys = (w32_dword)nsub;
    if (maxSubKey && kimi_ptr_ok(maxSubKey, 4))
        *(w32_dword *)maxSubKey = 64;
    if (values && kimi_ptr_ok(values, 4))
        *(w32_dword *)values = (w32_dword)nval;
    if (maxValueName && kimi_ptr_ok(maxValueName, 4))
        *(w32_dword *)maxValueName = (w32_dword)maxname;
    if (maxValueData && kimi_ptr_ok(maxValueData, 4))
        *(w32_dword *)maxValueData = (w32_dword)maxdata;
    if (lastWrite && kimi_ptr_ok(lastWrite, 8))
        memset(lastWrite, 0, 8);
    return 0;
}

/* RegGetValue is the "one call" query used when the caller does not want to
 * open a key; only the no-flags form is supported. */
KIMI_WINAPI w32_dword shim_RegGetValueW(w32_handle hkey, const uint16_t *sub,
                                        const uint16_t *value, w32_dword flags,
                                        w32_dword *type, void *data,
                                        w32_dword *cbData)
{
    w32_dword k = 0;
    w32_dword rc = reg_open(hkey, sub, &k);

    if (rc != 0)
        return rc;
    rc = shim_RegQueryValueExW(k, value, NULL, type, (unsigned char *)data, cbData);
    if (flags & 0x1) /* RRF_RT_REG_SZ */
        if (type && *type != 1)
            rc = 2;
    return rc;
}

/* ---------------------------------------------------------- IsTextUnicode */

#define IS_TXT_UNICODE_ASCII16 0x0001u
#define IS_TXT_UNICODE_REVERSE_ASCII16 0x0010u
#define IS_TXT_UNICODE_STATISTICS 0x0002u
#define IS_TXT_UNICODE_CONTROL_CHARS 0x0004u
#define IS_TXT_UNICODE_ZEROS 0x0008u
#define IS_TXT_UNICODE_REVERSE_STATISTICS 0x0020u
#define IS_TXT_UNICODE_REVERSE_CONTROL_CHARS 0x0040u
#define IS_TXT_ILLEGAL_CHARS 0x0100u
#define IS_TXT_REVERSE_ILLEGAL_CHARS 0x0200u
#define IS_TXT_ODD_LENGTH 0x0400u
#define IS_TXT_BINARY 0x0800u
#define IS_TXT_ASCII16 0x1000u

/* A real heuristic, not a constant answer: Win32 decides "is this Unicode?"
 * from the byte statistics of the buffer, and callers (sort.exe) act on the
 * result, so returning a fixed value would corrupt their behaviour. */
KIMI_WINAPI int32_t shim_IsTextUnicode(const void *buf, int32_t size,
                                       int32_t *flags)
{
    const unsigned char *p = (const unsigned char *)buf;
    uint32_t f = 0;
    int32_t i, zeros_even = 0, zeros_odd = 0, ctrl = 0, hi = 0;
    int32_t half_ok, reverse_ok, unicode_ok;
    int32_t n = size;

    if (!flags || !kimi_ptr_ok(flags, 4))
        return 0;
    *flags = 0;
    if (!p || n == 0 || !kimi_ptr_ok(p, (size_t)(n > 0 ? n : 1)))
        return 0;
    if (n < 0)
        n = 0; /* -1 (callers pass wcslen()*2) is not a length we can use */
    if (n < 2)
        return 0;
    if (n & 1) {
        f |= IS_TXT_ODD_LENGTH;
        n--;
    }
    for (i = 0; i < n; i += 2) {
        unsigned char a = p[i], b = p[i + 1];

        if (!a)
            zeros_even++;
        if (!b)
            zeros_odd++;
        if ((b == 0 && (a < 0x20) && a != '\t' && a != '\r' && a != '\n') ||
            (a == 0 && (b < 0x20) && b != '\t' && b != '\r' && b != '\n'))
            ctrl++;
        if (a >= 0x80 || b)
            hi++;
        if (a == 0xFF && b == 0xFE)
            return (f |= IS_TXT_UNICODE_ASCII16, *flags = (int32_t)f, 1);
    }
    half_ok = (zeros_odd * 3 > (n / 2)) && (zeros_even * 20 < (n / 2));
    reverse_ok = (zeros_even * 3 > (n / 2)) && (zeros_odd * 20 < (n / 2));
    unicode_ok = (zeros_odd * 2 > (n / 2)) || (zeros_even * 2 > (n / 2));
    if (half_ok)
        f |= IS_TXT_UNICODE_ZEROS;
    else if (reverse_ok)
        f |= IS_TXT_UNICODE_ZEROS | IS_TXT_UNICODE_REVERSE_STATISTICS;
    else if (!unicode_ok)
        f |= IS_TXT_BINARY;
    if (ctrl)
        f |= half_ok ? IS_TXT_UNICODE_CONTROL_CHARS : IS_TXT_ILLEGAL_CHARS;
    if (hi && !half_ok && !reverse_ok)
        f |= IS_TXT_BINARY;
    *flags = (int32_t)(f | IS_TXT_UNICODE_STATISTICS);
    if (n == 2) {
        if (!p[1])
            return (*flags |= (int32_t)IS_TXT_ASCII16, 1);
        if (!p[0])
            return (*flags |= (int32_t)IS_TXT_UNICODE_REVERSE_ASCII16, 1);
        return 0;
    }
    return half_ok || reverse_ok;
}