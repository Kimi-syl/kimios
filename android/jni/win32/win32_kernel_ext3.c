/* win32_kernel_ext3.c - file system, memory mapping and version surface.
 *
 * sort.exe asks for temp paths and free space, findstr.exe walks the
 * directory with the ANSI find API, fc.exe maps both input files into memory,
 * and every console tool calls GetVersionEx.  The guest runs in the host
 * address space at the PE's preferred image base, so a mapped view can be an
 * ordinary host allocation: the guest's pointers are host pointers.
 *
 * Named mappings are different: a name is process-global state (busybox-w32's
 * fork protocol hands state to a child through one), so a named section is a
 * real POSIX shared-memory object (`shm_open` + `ftruncate` + `mmap(MAP_SHARED)`)
 * rather than a private heap copy.  Two handles for one name share the same
 * bytes, which is what makes the handshake work.
 */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_SUCCESS            0
#define KERROR_FILE_NOT_FOUND     2
#define KERROR_MOD_NOT_FOUND 126
#define KERROR_PROC_NOT_FOUND 127
#define KERROR_PATH_NOT_FOUND     3
#define KERROR_ACCESS_DENIED      5
#define KERROR_INVALID_HANDLE     6
#define KERROR_NOT_ENOUGH_MEMORY  8
#define KERROR_NO_MORE_FILES      18
#define KERROR_INVALID_PARAMETER  87
#define KERROR_INSUFFICIENT_BUFFER 122
#define KERROR_ALREADY_EXISTS     183
#define KERROR_IO_INCOMPLETE      996
#define KERROR_DIR_NOT_EMPTY      145

#define KFILE_ATTRIBUTE_DIRECTORY 0x10
#define KFILE_ATTRIBUTE_NORMAL    0x80
#define KINVALID_FILE_ATTRIBUTES  ((w32_dword)0xFFFFFFFFu)
#define KINVALID_HANDLE_VALUE     ((w32_handle)(w32_intptr)-1)

#define KMAP_BASE ((w32_handle)0x60000000)
#define KMAP_SLOTS 16

#define FILE_MAP_WRITE 0x0002
#define FILE_MAP_READ  0x0004
#define FILE_MAP_COPY  0x0001

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static w32_bool kfail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

static int hpath(const char *win, char *host, size_t cap)
{
    if (!win || !kimi_ptr_ok(win, 1))
        return -1;
    return kimi_host_path(win, host, cap);
}

static int whost(const uint16_t *wpath, char *host, size_t cap)
{
    char win[2048];

    if (!wpath || !kimi_ptr_ok(wpath, 2))
        return -1;
    if (kimi_utf16_to_utf8(wpath, (size_t)-1, win, sizeof(win)) == (size_t)-1)
        return -1;
    return kimi_host_path(win, host, cap);
}

static w32_dword kputw(uint16_t *dst, w32_dword cap, const char *src)
{
    size_t units;

    if (!dst || cap == 0)
        return 0;
    units = kimi_utf8_to_utf16(src, dst, (size_t)cap);
    return (w32_dword)(units < (size_t)cap ? units : (size_t)cap - 1);
}

static void put_u32(uint8_t *p, uint32_t v)
{
    memcpy(p, &v, 4);
}

static void put_u64(uint8_t *p, uint64_t v)
{
    memcpy(p, &v, 8);
}

static uint64_t ft_of(int64_t t)
{
    return (uint64_t)((t + 11644473600ll) * 10000000ll);
}

/* --------------------------------------------------------- find (ANSI) */

/* WIN32_FIND_DATAA is 320 bytes: attributes at 0, times at 4/12/20, sizes at
 * 28/32, cFileName[260] at 44, cAlternateFileName[14] at 304. */
static void ffd_w_to_a(const uint8_t *w, uint8_t *a)
{
    char name[300];
    size_t units = 0;

    memset(a, 0, 320);
    memcpy(a, w, 44);
    while (units < 259) {
        uint16_t ch;

        memcpy(&ch, w + 44 + units * 2, 2);
        if (!ch)
            break;
        name[units] = (char)(ch < 0x80 ? ch : '?');
        units++;
    }
    name[units] = 0;
    memcpy(a + 44, name, units + 1);
    /* cAlternateFileName: empty is valid on NTFS systems. */
}

KIMI_WINAPI w32_handle shim_FindFirstFileA(const char *pattern, void *data)
{
    uint16_t wpat[2048];
    uint8_t wdata[592];
    w32_handle h;

    if (!pattern || !data)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), (w32_handle)KINVALID_HANDLE_VALUE);
    kputw(wpat, 2047, pattern);
    wpat[2047] = 0;
    h = shim_FindFirstFileW(wpat, wdata);
    if (h == KINVALID_HANDLE_VALUE)
        return h;
    ffd_w_to_a(wdata, (uint8_t *)data);
    return h;
}

KIMI_WINAPI w32_handle shim_FindFirstFileExA(const char *pattern, int32_t level, void *data,
                                             int32_t search_op, const void *filter,
                                             w32_dword flags)
{
    (void)level;
    (void)search_op;
    (void)filter;
    (void)flags;
    return shim_FindFirstFileA(pattern, data);
}

KIMI_WINAPI w32_bool shim_FindNextFileA(w32_handle h, void *data)
{
    uint8_t wdata[592];

    if (!data)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (!shim_FindNextFileW(h, wdata))
        return 0;
    ffd_w_to_a(wdata, (uint8_t *)data);
    return 1;
}

/* ------------------------------------------------------- temp / paths */

KIMI_WINAPI w32_dword shim_GetTempPathW(w32_dword cap, uint16_t *buf)
{
    const char *tmp = getenv("TMPDIR");

    if (!tmp || !*tmp)
        tmp = getenv("TMP");
    if (!tmp || !*tmp)
        tmp = getenv("TEMP");
    if (!tmp || !*tmp)
        tmp = "/tmp";
    {
        char win[2048];
        size_t n;

        kimi_win_path(tmp, win, sizeof(win));
        n = strlen(win);
        if (n && win[n - 1] != '\\') {
            win[n++] = '\\';
            win[n] = '\0';
        }
        if (!buf || cap == 0)
            return (w32_dword)n + 1;
        if (cap < n + 1)
            return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
        kputw(buf, cap, win);
        return (w32_dword)n;
    }
}

KIMI_WINAPI w32_dword shim_GetTempPathA(w32_dword cap, char *buf)
{
    const char *tmp = getenv("TMPDIR");

    if (!tmp || !*tmp)
        tmp = getenv("TMP");
    if (!tmp || !*tmp)
        tmp = getenv("TEMP");
    if (!tmp || !*tmp)
        tmp = "/tmp";
    {
        char win[2048];
        size_t n;

        kimi_win_path(tmp, win, sizeof(win));
        n = strlen(win);
        if (n && win[n - 1] != '\\') {
            win[n++] = '\\';
            win[n] = '\0';
        }
        if (!buf || cap == 0)
            return (w32_dword)n + 1;
        if (cap < n + 1)
            return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
        memcpy(buf, win, n + 1);
        return (w32_dword)n;
    }
}

KIMI_WINAPI w32_dword shim_GetTempPath2W(w32_dword cap, uint16_t *buf)
{
    return shim_GetTempPathW(cap, buf);
}

KIMI_WINAPI w32_dword shim_GetTempPath2A(w32_dword cap, char *buf)
{
    return shim_GetTempPathA(cap, buf);
}

KIMI_WINAPI w32_dword shim_GetTempFileNameA(const char *path, const char *prefix,
                                            w32_dword unique, char *out)
{
    char hostdir[2048], host[2400];
    unsigned int base = unique;
    unsigned int i;

    if (!path || !out)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    if (hpath(path, hostdir, sizeof(hostdir)) != 0)
        return (kfail(CX(), KERROR_PATH_NOT_FOUND), 0);
    for (i = 0; i < 1000; i++) {
        int fd;
        unsigned int n = base ? base : (unsigned int)(getpid() * 37u);
        char tmpname[64];
        char win[2400];

        snprintf(tmpname, sizeof(tmpname), "%s%03X.tmp", prefix ? prefix : "tmp",
                 (n + i) & 0xFFF);
        snprintf(host, sizeof(host), "%s/%s", hostdir, tmpname);
        fd = open(host, O_CREAT | O_EXCL | O_WRONLY, 0600);
        if (fd >= 0) {
            close(fd);
            snprintf(win, sizeof(win), "%s\\%s", path, tmpname);
            {
                size_t len = strlen(win);

                if (len + 1 > 260) {
                    unlink(host);
                    return (kfail(CX(), KERROR_INSUFFICIENT_BUFFER), 0);
                }
                memcpy(out, win, len + 1);
                return (w32_dword)len;
            }
        }
        if (errno != EEXIST)
            break;
    }
    return (kfail(CX(), KERROR_ACCESS_DENIED), 0);
}

KIMI_WINAPI w32_dword shim_GetTempFileNameW(const uint16_t *path, const uint16_t *prefix,
                                            w32_dword unique, uint16_t *out)
{
    char wpath[2048], wprefix[64], ansi[260];

    if (!path || !out)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    if (kimi_utf16_to_utf8(path, (size_t)-1, wpath, sizeof(wpath)) == (size_t)-1)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    if (prefix)
        kimi_utf16_to_utf8(prefix, 3, wprefix, sizeof(wprefix));
    else
        wprefix[0] = 0;
    if (shim_GetTempFileNameA(wpath, wprefix, unique, ansi) == 0)
        return 0;
    return kputw(out, 260, ansi);
}

/* --------------------------------------------------------- attributes */

KIMI_WINAPI w32_bool shim_GetFileAttributesExA(const char *path, w32_dword level, void *info)
{
    uint16_t wpath[2048];

    if (!path)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    kputw(wpath, 2047, path);
    wpath[2047] = 0;
    return shim_GetFileAttributesExW(wpath, level, info);
}


KIMI_WINAPI w32_bool shim_CreateDirectoryW(const uint16_t *path, void *sa)
{
    char host[2048];

    (void)sa;
    if (whost(path, host, sizeof(host)) != 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (mkdir(host, 0777) != 0) {
        kimi_set_last_error(CX(), errno == EEXIST ? KERROR_ALREADY_EXISTS : KERROR_ACCESS_DENIED);
        return 0;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_RemoveDirectoryW(const uint16_t *path)
{
    char host[2048];

    if (whost(path, host, sizeof(host)) != 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (rmdir(host) != 0) {
        kimi_set_last_error(CX(), errno == ENOENT ? KERROR_FILE_NOT_FOUND
                                                 : (errno == ENOTEMPTY ? KERROR_DIR_NOT_EMPTY
                                                                       : KERROR_ACCESS_DENIED));
        return 0;
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_CopyFileW(const uint16_t *src, const uint16_t *dst, w32_bool fail_if)
{
    char hs[2048], hd[2048];
    FILE *in, *out;
    char buf[65536];
    size_t n;
    w32_bool ok = 1;

    if (whost(src, hs, sizeof(hs)) != 0 || whost(dst, hd, sizeof(hd)) != 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (fail_if && access(hd, F_OK) == 0)
        return kfail(CX(), KERROR_ALREADY_EXISTS);
    in = fopen(hs, "rb");
    if (!in)
        return kfail(CX(), KERROR_FILE_NOT_FOUND);
    out = fopen(hd, "wb");
    if (!out) {
        fclose(in);
        return kfail(CX(), KERROR_ACCESS_DENIED);
    }
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) {
            ok = 0;
            break;
        }
    }
    fclose(in);
    fclose(out);
    if (!ok) {
        unlink(hd);
        return kfail(CX(), KERROR_ACCESS_DENIED);
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_MoveFileW(const uint16_t *src, const uint16_t *dst)
{
    char hs[2048], hd[2048];

    if (whost(src, hs, sizeof(hs)) != 0 || whost(dst, hd, sizeof(hd)) != 0)
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (rename(hs, hd) != 0)
        return kfail(CX(), errno == ENOENT ? KERROR_FILE_NOT_FOUND : KERROR_ACCESS_DENIED);
    return 1;
}


/* ------------------------------------------------------------ volumes */

KIMI_WINAPI int32_t shim_GetDriveTypeW(const uint16_t *root)
{
    char host[2048];

    if (!root || (whost(root, host, sizeof(host)) != 0))
        return 1; /* DRIVE_NO_ROOT_DIR */
    if (host[0] == '/' && host[1] == '/')
        return 4; /* DRIVE_REMOTE */
    return 3;     /* DRIVE_FIXED */
}

KIMI_WINAPI int32_t shim_GetDriveTypeA(const char *root)
{
    uint16_t w[1024];

    if (!root)
        return 1;
    kputw(w, 1023, root);
    w[1023] = 0;
    return shim_GetDriveTypeW(w);
}

static int statvfs_for(const char *win, struct statvfs *vfs)
{
    char host[2048];

    if (hpath(win, host, sizeof(host)) != 0)
        return -1;
    return statvfs(host, vfs);
}

KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceA(const char *root, w32_dword *spc, w32_dword *bps,
                                            w32_dword *free_clusters, w32_dword *total_clusters)
{
    struct statvfs vfs;
    uint64_t total, freeb;

    if (!root || statvfs_for(root, &vfs) != 0)
        return (kfail(CX(), KERROR_PATH_NOT_FOUND), 0);
    total = (uint64_t)vfs.f_blocks * vfs.f_frsize;
    freeb = (uint64_t)vfs.f_bavail * vfs.f_frsize;
    if (spc)
        *spc = 8;
    if (bps)
        *bps = 512;
    if (free_clusters)
        *free_clusters = (w32_dword)(freeb / 4096);
    if (total_clusters)
        *total_clusters = (w32_dword)(total / 4096);
    return 1;
}

KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceExW(const uint16_t *root, void *free_to_caller,
                                              void *total, void *total_free)
{
    struct statvfs vfs;
    char win[2048];
    uint64_t t, f;

    if (!root || kimi_utf16_to_utf8(root, (size_t)-1, win, sizeof(win)) == (size_t)-1)
        return (kfail(CX(), KERROR_INVALID_PARAMETER), 0);
    if (statvfs_for(win, &vfs) != 0)
        return (kfail(CX(), KERROR_PATH_NOT_FOUND), 0);
    t = (uint64_t)vfs.f_blocks * vfs.f_frsize;
    f = (uint64_t)vfs.f_bavail * vfs.f_frsize;
    if (free_to_caller)
        put_u64((uint8_t *)free_to_caller, f);
    if (total)
        put_u64((uint8_t *)total, t);
    if (total_free)
        put_u64((uint8_t *)total_free, f);
    return 1;
}

/* ----------------------------------------------------- memory mapping */

typedef struct {
    int used;
    w32_handle handle;
    uint8_t *base;
    uint64_t size;
    FILE *file;   /* non-NULL when the map is backed by a guest file */
    int shared;   /* base is a shm_open object shared by name */
    char key[72]; /* shm key when shared, "" otherwise */
} kmap;

/* One entry per live named section in this process: two CreateFileMappingA
 * calls for the same name must hand out views of the same bytes. */
typedef struct {
    int used;
    char key[72];
    uint8_t *base;
    uint64_t size;
    int refs;
} kshm;

#define KSHM_SLOTS 16

static kmap g_maps[KMAP_SLOTS];
static kshm g_shm[KSHM_SLOTS];
static w32_handle g_next_map = KMAP_BASE + 1;

/* "Local\foo" -> "/kimi_Local_foo": keep it readable for debugging, replace
 * every character POSIX shm does not allow.  A name is process-global here as
 * it is on Windows, and the object outlives the process (shm_unlink is not
 * called) until the host reboots or /dev/shm is cleaned. */
static void shm_key_for(const char *name, char *out, size_t cap)
{
    size_t i, o = 0;

    if (cap < 8)
        return;
    memcpy(out, "/kimi_", 6);
    o = 6;
    for (i = 0; name && name[i] && o + 1 < cap; i++) {
        char ch = name[i];

        out[o++] = ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
                    (ch >= '0' && ch <= '9'))
                       ? ch
                       : '_';
    }
    out[o] = '\0';
}

/* Pick a directory that can hold the backing file of a named section.  Both
 * glibc and bionic are inconsistent about declaring shm_open, and Android does
 * not always mount /dev/shm, so the object is an ordinary file opened from a
 * candidate list.  A name is process-global exactly like a POSIX shm name.
 */
static int shm_open_obj(const char *key, uint64_t size)
{
    char path[512];
    char name[128];
    int i, fd = -1;
    size_t k, n = 0;

    /* The key is a POSIX-looking "/kimi_Local_foo"; turn it into a plain file
     * name so it can live in any writable directory. */
    for (k = 0; key[k] && n < sizeof(name) - 1; k++)
        name[n++] = key[k] == '/' ? '_' : key[k];
    name[n] = '\0';

    for (i = 0; i < 6 && fd < 0; i++) {
        const char *cand;

        if (i == 0)
            cand = getenv("KIMI_SHM_DIR");
        else if (i == 1)
            cand = getenv("TMPDIR");
        else if (i == 2)
            cand = getenv("HOME");
        else if (i == 3)
            cand = "/dev/shm";
        else if (i == 4)
            cand = "/tmp";
        else
            cand = ".";
        if (!cand || !cand[0])
            continue;
        snprintf(path, sizeof(path), "%s/%s", cand, name);
        fd = open(path, O_CREAT | O_RDWR, 0600);
    }
    if (fd < 0)
        return -1;
    if (size > 0) {
        struct stat st;

        if (fstat(fd, &st) != 0 || ((uint64_t)st.st_size < size &&
                                    ftruncate(fd, (off_t)size) != 0) ||
            fstat(fd, &st) != 0 || (uint64_t)st.st_size < size) {
            close(fd);
            return -1;
        }
    }
    return fd;
}

static kshm *shm_find(const char *key)
{
    int i;

    for (i = 0; i < KSHM_SLOTS; i++)
        if (g_shm[i].used && strcmp(g_shm[i].key, key) == 0)
            return &g_shm[i];
    return NULL;
}

/* Attach to (or create) the shared object for `key` at `size` bytes. */
static kshm *shm_attach(kimi_w32_ctx *c, const char *key, uint64_t size)
{
    kshm *s = shm_find(key);
    int fd;
    void *base;
    int i;

    if (s) {
        if (size != 0 && size > s->size) {
            kfail(c, KERROR_INVALID_PARAMETER);
            return NULL;
        }
        s->refs++;
        return s;
    }
    if (size == 0) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return NULL;
    }
    for (i = 0; i < KSHM_SLOTS; i++)
        if (!g_shm[i].used)
            break;
    if (i == KSHM_SLOTS) {
        kfail(c, KERROR_NOT_ENOUGH_MEMORY);
        return NULL;
    }
    fd = shm_open_obj(key, size);
    if (fd < 0) {
        kfail(c, KERROR_ACCESS_DENIED);
        return NULL;
    }
    if (ftruncate(fd, (off_t)size) != 0) {
        close(fd);
        kfail(c, KERROR_ACCESS_DENIED);
        return NULL;
    }
    base = mmap(NULL, (size_t)size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (base == MAP_FAILED) {
        kfail(c, KERROR_NOT_ENOUGH_MEMORY);
        return NULL;
    }
    memset(&g_shm[i], 0, sizeof(g_shm[i]));
    g_shm[i].used = 1;
    snprintf(g_shm[i].key, sizeof(g_shm[i].key), "%s", key);
    g_shm[i].base = (uint8_t *)base;
    g_shm[i].size = size;
    g_shm[i].refs = 1;
    return &g_shm[i];
}

static kmap *map_alloc(kimi_w32_ctx *c)
{
    int i;

    for (i = 0; i < KMAP_SLOTS; i++)
        if (!g_maps[i].used) {
            memset(&g_maps[i], 0, sizeof(g_maps[i]));
            g_maps[i].used = 1;
            g_maps[i].handle = g_next_map++;
            return &g_maps[i];
        }
    kfail(c, KERROR_NOT_ENOUGH_MEMORY);
    return NULL;
}

KIMI_WINAPI w32_handle shim_CreateFileMappingA(w32_handle file, void *attrs, w32_dword protect,
                                               w32_dword size_hi, w32_dword size_lo,
                                               const char *name)
{
    kimi_w32_ctx *c = CX();
    uint64_t size = ((uint64_t)size_hi << 32) | size_lo;
    kmap *m;
    uint8_t *mem;
    int i;

    (void)attrs;
    (void)protect;
    if (size == 0) {
        FILE *fp = NULL;

        if (file && file != KINVALID_HANDLE_VALUE)
            fp = kimi_stream_fp(c, (w32_ptr)file);
        if (fp) {
            long cur = ftell(fp);
            long end;

            fseek(fp, 0, SEEK_END);
            end = ftell(fp);
            fseek(fp, cur < 0 ? 0 : cur, SEEK_SET);
            size = (uint64_t)(end < 0 ? 0 : end);
        }
        if (size == 0) {
            kfail(c, KERROR_INVALID_PARAMETER);
            return 0;
        }
    }
    m = map_alloc(c);
    if (!m)
        return 0;
    if (name && *name) {
        char key[72];
        kshm *s;

        shm_key_for(name, key, sizeof(key));
        s = shm_attach(c, key, size);
        if (!s) {
            m->used = 0;
            return 0;
        }
        m->base = s->base;
        m->size = s->size;
        m->shared = 1;
        snprintf(m->key, sizeof(m->key), "%s", key);
        return m->handle;
    }
    mem = (uint8_t *)kimi_heap_alloc((size_t)size, 16);
    if (!mem) {
        m->used = 0;
        kfail(c, KERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    memset(mem, 0, (size_t)size);
    m->base = mem;
    m->size = size;
    m->file = NULL;
    if (file && file != KINVALID_HANDLE_VALUE) {
        FILE *fp = kimi_stream_fp(c, (w32_ptr)file);

        if (fp) {
            long cur = ftell(fp);

            fseek(fp, 0, SEEK_SET);
            if (fread(mem, 1, (size_t)size, fp) == 0 && ferror(fp)) {
                kimi_heap_free(mem);
                m->used = 0;
                kfail(c, KERROR_ACCESS_DENIED);
                return 0;
            }
            fseek(fp, cur < 0 ? 0 : cur, SEEK_SET);
            m->file = fp;
        }
    }
    (void)i;
    return m->handle;
}

KIMI_WINAPI w32_handle shim_CreateFileMappingW(w32_handle file, void *attrs, w32_dword protect,
                                               w32_dword size_hi, w32_dword size_lo,
                                               const uint16_t *name)
{
    char utf8[256];

    if (name)
        kimi_utf16_to_utf8(name, (size_t)-1, utf8, sizeof(utf8));
    return shim_CreateFileMappingA(file, attrs, protect, size_hi, size_lo,
                                   name ? utf8 : NULL);
}

KIMI_WINAPI w32_handle shim_OpenFileMappingA(w32_dword access, w32_bool inherit, const char *name)
{
    kimi_w32_ctx *c = CX();
    char key[72];
    kshm *s;
    kmap *m;

    (void)access;
    (void)inherit;
    if (!name || !*name) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return 0;
    }
    shm_key_for(name, key, sizeof(key));
    s = shm_attach(c, key, 0);
    if (!s)
        return 0;
    m = map_alloc(c);
    if (!m) {
        if (s->refs > 0)
            s->refs--;
        return 0;
    }
    m->base = s->base;
    m->size = s->size;
    m->shared = 1;
    snprintf(m->key, sizeof(m->key), "%s", key);
    return m->handle;
}

KIMI_WINAPI w32_handle shim_OpenFileMappingW(w32_dword access, w32_bool inherit, const uint16_t *name)
{
    char utf8[256];

    if (!name)
        return shim_OpenFileMappingA(access, inherit, NULL);
    kimi_utf16_to_utf8(name, (size_t)-1, utf8, sizeof(utf8));
    return shim_OpenFileMappingA(access, inherit, utf8);
}

static kmap *map_find(w32_handle h)
{
    int i;

    for (i = 0; i < KMAP_SLOTS; i++)
        if (g_maps[i].used && g_maps[i].handle == h)
            return &g_maps[i];
    return NULL;
}

KIMI_WINAPI void *shim_MapViewOfFile(w32_handle h, w32_dword access, w32_dword off_hi,
                                     w32_dword off_lo, w32_size len)
{
    kimi_w32_ctx *c = CX();
    kmap *m = map_find(h);
    uint64_t off = ((uint64_t)off_hi << 32) | off_lo;

    (void)access;
    if (!m) {
        kfail(c, KERROR_INVALID_HANDLE);
        return NULL;
    }
    if (off > m->size) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return NULL;
    }
    if (len == 0 || off + len > m->size)
        len = (w32_size)(m->size - off);
    return m->base + off;
}

KIMI_WINAPI void *shim_MapViewOfFileEx(w32_handle h, w32_dword access, w32_dword off_hi,
                                       w32_dword off_lo, w32_size len, void *addr)
{
    (void)addr;
    return shim_MapViewOfFile(h, access, off_hi, off_lo, len);
}

KIMI_WINAPI w32_bool shim_UnmapViewOfFile(const void *addr)
{
    int i;

    for (i = 0; i < KMAP_SLOTS; i++) {
        if (g_maps[i].used && g_maps[i].base == (const uint8_t *)addr) {
            if (g_maps[i].shared) {
                /* Other handles (and other processes) still see the object;
                 * the mapping and the shm object stay alive for the process
                 * lifetime so no view can dangle. */
                kshm *s = shm_find(g_maps[i].key);

                if (s && s->refs > 0)
                    s->refs--;
            } else {
                kimi_heap_free(g_maps[i].base);
            }
            memset(&g_maps[i], 0, sizeof(g_maps[i]));
            return 1;
        }
    }
    /* Not a full view base (partial view): treat as already unmapped. */
    return 1;
}

KIMI_WINAPI w32_bool shim_FlushViewOfFile(const void *addr, w32_size len)
{
    int i;

    (void)len;
    for (i = 0; i < KMAP_SLOTS; i++) {
        if (g_maps[i].used && g_maps[i].base == (const uint8_t *)addr) {
            if (g_maps[i].shared) {
                msync(g_maps[i].base, (size_t)g_maps[i].size, MS_SYNC);
                return 1;
            }
            if (g_maps[i].file) {
                FILE *fp = g_maps[i].file;
                long cur = ftell(fp);

                fseek(fp, 0, SEEK_SET);
                if (fwrite(g_maps[i].base, 1, (size_t)g_maps[i].size, fp) !=
                    (size_t)g_maps[i].size) {
                    fseek(fp, cur < 0 ? 0 : cur, SEEK_SET);
                    return kfail(CX(), KERROR_ACCESS_DENIED);
                }
                fflush(fp);
                fseek(fp, cur < 0 ? 0 : cur, SEEK_SET);
                return 1;
            }
        }
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_GetOverlappedResult(w32_handle h, const void *ov, w32_dword *moved,
                                              w32_bool wait)
{
    kimi_w32_ctx *c = CX();
    uint32_t status = 0;
    uint64_t transferred = 0;

    (void)h;
    if (!ov || !kimi_ptr_ok(ov, 32))
        return kfail(c, KERROR_INVALID_PARAMETER);
    memcpy(&status, ov, 4);
    memcpy(&transferred, (const uint8_t *)ov + 8, 8);
    if ((int32_t)status == 0x103 /* STATUS_PENDING */ && !wait) {
        kimi_set_last_error(c, KERROR_IO_INCOMPLETE);
        return 0;
    }
    if (moved && kimi_ptr_ok(moved, 4))
        *moved = (w32_dword)transferred;
    return 1;
}

KIMI_WINAPI w32_bool shim_LockFile(w32_handle h, w32_dword lo, w32_dword hi, w32_dword nlo,
                                   w32_dword nhi)
{
    (void)lo;
    (void)hi;
    (void)nlo;
    (void)nhi;
    if (!h)
        return kfail(CX(), KERROR_INVALID_HANDLE);
    return 1;
}

KIMI_WINAPI w32_bool shim_UnlockFile(w32_handle h, w32_dword lo, w32_dword hi, w32_dword nlo,
                                     w32_dword nhi)
{
    return shim_LockFile(h, lo, hi, nlo, nhi);
}

KIMI_WINAPI void *shim_CreateFileMappingFromApp(void *file, void *attrs, w32_dword protect,
                                                uint64_t size, const uint16_t *name)
{
    (void)file;
    (void)attrs;
    (void)size;
    (void)name;
    (void)protect;
    return NULL;
}

/* -------------------------------------------------------------- version */

KIMI_WINAPI w32_bool shim_GetVersionExW(void *info)
{
    uint8_t *p = (uint8_t *)info;
    uint32_t size = 0;
    uint16_t empty[64];

    if (!info || !kimi_ptr_ok(info, 4))
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    memcpy(&size, p, 4);
    if (size < 276) {
        kfail(CX(), KERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    memset(empty, 0, sizeof(empty));
    memcpy(p + 4, &(uint32_t){10}, 4);    /* dwMajorVersion */
    memcpy(p + 8, &(uint32_t){0}, 4);     /* dwMinorVersion */
    memcpy(p + 12, &(uint32_t){19045}, 4); /* dwBuildNumber */
    memcpy(p + 16, &(uint32_t){2}, 4);    /* VER_PLATFORM_WIN32_NT */
    memcpy(p + 20, empty, 128);           /* szCSDVersion */
    if (size >= 276) {
        memcpy(p + 148, &(uint16_t){0}, 2);  /* wServicePackMajor */
        memcpy(p + 150, &(uint16_t){0}, 2);  /* wServicePackMinor */
        memcpy(p + 152, &(uint16_t){0x100}, 2); /* wSuiteMask: VER_SUITE_SINGLEUSERTS */
        memcpy(p + 154, &(uint8_t){1}, 1);   /* wProductType: VER_NT_WORKSTATION */
    }
    return 1;
}


KIMI_WINAPI w32_dword shim_GetProcessId(w32_handle proc)
{
    if (!proc)
        return 0;
    if ((uintptr_t)proc >= 0x20000000u && (uintptr_t)proc <= 0x200000FFu)
        return (w32_dword)getpid();
    if ((uintptr_t)proc == 0x20000002u)
        return 4;
    return (w32_dword)getpid();
}

KIMI_WINAPI w32_bool shim_GetExitCodeProcess(w32_handle proc, w32_dword *code)
{
    int32_t pid = 0;
    w32_dword exit_code = 259;
    int done = 0;

    if (!code || !kimi_ptr_ok(code, 4))
        return kfail(CX(), KERROR_INVALID_PARAMETER);
    if (kimi_process_object_query(proc, &pid, &exit_code, &done)) {
        *code = done ? exit_code : 259; /* STILL_ACTIVE */
        return 1;
    }
    *code = 259; /* STILL_ACTIVE for handles this layer does not model */
    return 1;
}

KIMI_WINAPI w32_dword shim_SetHandleCount(w32_dword n)
{
    return n;
}

/* --------------------------------------------------- delay-load support */

/* IMAGE_DELAYLOAD_DESCRIPTOR (32 bytes) uses image-relative addresses when
 * grAttrs bit 0 is set, which is what every modern binary does.  Resolve the
 * thunk the guest jumped through by matching its IAT slot against the import
 * name table, then hand back the shim address. */
KIMI_WINAPI void *shim_ResolveDelayLoadedAPI(void *base, const void *descr, void *failure_hook,
                                             void *null_hook, void *thunk_addr)
{
    kimi_w32_ctx *c = CX();
    const uint8_t *d = (const uint8_t *)descr;
    uint32_t attrs, rva_dll, rva_iat, rva_int;
    const char *dll;
    uint64_t *iat, *intab;
    size_t i, slot = (size_t)-1;
    char key[64];
    const kimi_shim *s;

    (void)failure_hook;
    (void)null_hook;
    if (!base || !descr || !thunk_addr) {
        kfail(c, KERROR_INVALID_PARAMETER);
        return NULL;
    }
    memcpy(&attrs, d + 0, 4);
    memcpy(&rva_dll, d + 4, 4);
    memcpy(&rva_iat, d + 12, 4);
    memcpy(&rva_int, d + 16, 4);
    if (!(attrs & 1))
        return NULL;
    dll = (const char *)base + rva_dll;
    iat = (uint64_t *)((uint8_t *)base + rva_iat);
    intab = (uint64_t *)((uint8_t *)base + rva_int);
    for (i = 0; i < 512; i++) {
        if ((const void *)&iat[i] == thunk_addr) {
            slot = i;
            break;
        }
        if (!intab[i])
            break;
    }
    if (slot == (size_t)-1) {
        kfail(c, KERROR_PROC_NOT_FOUND);
        return NULL;
    }
    {
        uint64_t entry = intab[slot];
        const char *fname;

        if (entry & 0x8000000000000000ull) {
            /* import by ordinal: no name to look up */
            kfail(c, KERROR_PROC_NOT_FOUND);
            return NULL;
        }
        fname = (const char *)base + (uint32_t)entry + 2; /* skip Hint */
        if (kimi_module_key(dll, key, sizeof(key)) != 0) {
            kfail(c, KERROR_MOD_NOT_FOUND);
            return NULL;
        }
        s = kimi_shim_find(key, fname);
        if (!s) {
            kfail(c, KERROR_PROC_NOT_FOUND);
            return NULL;
        }
        return (void *)s->fn;
    }
}

KIMI_WINAPI void *shim_DelayLoadFailureHook(const char *dll, const char *proc)
{
    kimi_w32_ctx *c = CX();

    kimi_dbg("delay-load: %s!%s is unavailable\n", dll ? dll : "?", proc ? proc : "?");
    kfail(c, KERROR_PROC_NOT_FOUND);
    return NULL;
}

/* ------------------------------------------------------------- attach */

void kimi_kernel_ext3_attach(kimi_w32_ctx *c)
{
    (void)c;
}
