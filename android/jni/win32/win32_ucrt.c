/* KimiOS Windows compatibility layer - UCRT breadth module.
 *
 * The universal CRT ships a wider surface than the msvcrt shim: the secure
 * string family, the onexit-table startup protocol, low-level POSIX-style file
 * descriptors and a handful of conversion/utility routines.  This file
 * implements those directly on top of the host layer instead of aliasing them
 * to the CRT's own, so the semantics stay under our control.
 *
 * Divergences from Windows are documented in docs/win32-compat.md: the default
 * invalid-parameter handler terminates the process (Windows would hit Watson),
 * the SEH filter always continues the search, and the locale is always "C".
 */
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define EINVAL_ 22
#define ERANGE_ 34

#define MSVC_O_RDONLY 0x0000
#define MSVC_O_WRONLY 0x0001
#define MSVC_O_RDWR   0x0002
#define MSVC_O_APPEND 0x0008
#define MSVC_O_CREAT  0x0100
#define MSVC_O_TRUNC  0x0200
#define MSVC_O_EXCL   0x0400
#define MSVC_O_BINARY 0x8000

static w32_size wstr_len(const uint16_t *s)
{
    w32_size n = 0;

    while (s && s[n])
        n++;
    return n;
}

static int set_errno_rt(int value)
{
    if (kimi_guest_errno())
        *kimi_guest_errno() = value;
    return value;
}

/* ------------------------------------------------- _s strings + handler */

typedef kimi_invalid_param_handler ucrt_param_handler;

static ucrt_param_handler g_invalid_handler;

KIMI_WINAPI ucrt_param_handler shim__set_invalid_parameter_handler(ucrt_param_handler handler)
{
    ucrt_param_handler old = g_invalid_handler;

    g_invalid_handler = handler;
    return old;
}

KIMI_WINAPI ucrt_param_handler shim__get_invalid_parameter_handler(void)
{
    return g_invalid_handler;
}

static void invalid_parameter(const uint16_t *what)
{
    if (g_invalid_handler)
        g_invalid_handler(what, NULL, NULL, 0, 0);
    else
        abort(); /* The documented release-mode fate of an invalid parameter. */
}

static int secure_check(uint16_t *dst, w32_size dstsz, const uint16_t *src, w32_size count,
                        w32_size len, int truncating)
{
    if (!dst || dstsz == 0) {
        invalid_parameter(NULL);
        set_errno_rt(EINVAL_);
        return EINVAL_;
    }
    if (!src) {
        dst[0] = 0;
        invalid_parameter(NULL);
        set_errno_rt(EINVAL_);
        return EINVAL_;
    }
    if (len >= dstsz) {
        dst[0] = 0;
        invalid_parameter(NULL);
        if (truncating)
            set_errno_rt(ERANGE_);
        return truncating ? ERANGE_ : EINVAL_;
    }
    if (count != (w32_size)-1 && count < len) {
        dst[0] = 0;
        invalid_parameter(NULL);
        set_errno_rt(EINVAL_);
        return EINVAL_;
    }
    return 0;
}

KIMI_WINAPI int shim_wcsncpy_s(uint16_t *dst, w32_size dstsz, const uint16_t *src,
                               w32_size count)
{
    w32_size n = wstr_len(src);
    int rc;

    rc = secure_check(dst, dstsz, src, count, n, 1);
    if (rc != 0)
        return rc;
    if (n == 0) {
        dst[0] = 0;
        return 0;
    }
    memcpy(dst, src, n * sizeof(uint16_t));
    dst[n] = 0;
    return 0;
}

KIMI_WINAPI int shim_wcscpy_s(uint16_t *dst, w32_size dstsz, const uint16_t *src)
{
    return shim_wcsncpy_s(dst, dstsz, src, (w32_size)-1);
}

KIMI_WINAPI int shim_strcpy_s(char *dst, w32_size dstsz, const char *src)
{
    size_t n = src ? strlen(src) : 0;

    if (!dst || dstsz == 0) {
        invalid_parameter(NULL);
        return set_errno_rt(EINVAL_);
    }
    if (!src) {
        dst[0] = 0;
        invalid_parameter(NULL);
        return set_errno_rt(EINVAL_);
    }
    if (n >= dstsz) {
        dst[0] = 0;
        invalid_parameter(NULL);
        return set_errno_rt(ERANGE_);
    }
    memcpy(dst, src, n + 1);
    return 0;
}

KIMI_WINAPI int shim_strncpy_s(char *dst, w32_size dstsz, const char *src, w32_size count)
{
    size_t n = src ? strlen(src) : 0;

    if (!dst || dstsz == 0) {
        invalid_parameter(NULL);
        return set_errno_rt(EINVAL_);
    }
    if (!src) {
        dst[0] = 0;
        invalid_parameter(NULL);
        return set_errno_rt(EINVAL_);
    }
    if (count != (w32_size)-1 && n > count)
        n = count;
    if (n >= dstsz) {
        dst[0] = 0;
        invalid_parameter(NULL);
        return set_errno_rt(ERANGE_);
    }
    memcpy(dst, src, n);
    dst[n] = 0;
    return 0;
}

KIMI_WINAPI int shim_strerror_s(char *buf, w32_size size, int32_t err)
{
    const char *msg = shim_strerror(err);
    size_t n;

    if (!buf || size == 0) {
        invalid_parameter(NULL);
        return EINVAL_;
    }
    n = strlen(msg);
    if (n + 1 > size) {
        buf[0] = 0;
        return ERANGE_;
    }
    memcpy(buf, msg, n + 1);
    return 0;
}

/* The C locale string helpers the CRT imports by name. */
KIMI_WINAPI w32_size shim_strspn(const char *s, const char *accept)
{
    w32_size n = 0;

    while (s && s[n] && accept && strchr(accept, s[n]))
        n++;
    return n;
}

KIMI_WINAPI w32_size shim_strcspn(const char *s, const char *reject)
{
    w32_size n = 0;

    while (s && s[n] && !(reject && strchr(reject, s[n])))
        n++;
    return n;
}

KIMI_WINAPI char *shim_strpbrk(const char *s, const char *accept)
{
    while (s && *s) {
        if (accept && strchr(accept, *s))
            return (char *)s;
        s++;
    }
    return NULL;
}

KIMI_WINAPI int32_t shim__stricmp(const char *a, const char *b)
{

    int ca, cb;

    for (;;) {
        ca = (unsigned char)(a ? *a : 0);
        cb = (unsigned char)(b ? *b : 0);
        ca = (ca >= 'A' && ca <= 'Z') ? ca + 32 : ca;
        cb = (cb >= 'A' && cb <= 'Z') ? cb + 32 : cb;
        if (ca != cb || ca == 0)
            break;
        a++;
        b++;
    }
    return ca - cb;
}

KIMI_WINAPI int32_t shim_wcsncmp(const uint16_t *a, const uint16_t *b, w32_size n)
{
    w32_size i;

    for (i = 0; i < n; i++) {
        uint16_t ca = a ? a[i] : 0;
        uint16_t cb = b ? b[i] : 0;

        if (ca != cb)
            return (int32_t)ca - (int32_t)cb;
        if (!ca)
            return 0;
    }
    return 0;
}

KIMI_WINAPI int32_t shim_wcscmp(const uint16_t *a, const uint16_t *b)
{

    return shim_wcsncmp(a, b, (w32_size)-1);
}

/* --------------------------------------------------------- onexit tables */

typedef struct {
    void **first;
    void **last;
    void **end;
} kimi_onexit_table;

#define MAX_ONEXIT_TABLES 8
static kimi_onexit_table *g_tables[MAX_ONEXIT_TABLES];
static int g_ntables;

/* The EXE's own table, used by _crt_atexit.  It lives in the layer's BSS, not
 * in guest memory, so the validity check below must accept it explicitly. */
static kimi_onexit_table g_exe_table;
static int g_exe_table_ready;

KIMI_WINAPI int32_t shim__initialize_onexit_table(void *table)
{
    kimi_onexit_table *t = (kimi_onexit_table *)table;

    if (!t || (t != &g_exe_table && !kimi_ptr_ok(t, sizeof(*t)))) {
        invalid_parameter(NULL);
        return EINVAL_;
    }
    t->first = NULL;
    t->last = NULL;
    t->end = NULL;
    if (g_ntables < MAX_ONEXIT_TABLES)
        g_tables[g_ntables++] = t;
    return 0;
}

KIMI_WINAPI int32_t shim__register_onexit_function(void *table, void *fn)
{
    kimi_onexit_table *t = (kimi_onexit_table *)table;
    size_t cap;
    size_t used;
    void **p;

    if (!t || !fn) {
        invalid_parameter(NULL);
        return -1;
    }
    if (!t->first || !t->last || t->last >= t->end) {
        cap = t->first ? (size_t)(t->end - t->first) * 2 : 32;
        p = (void **)kimi_heap_alloc(cap * sizeof(void *), 8);
        if (!p) {
            set_errno_rt(12); /* ENOMEM */
            return -1;
        }
        used = t->first ? (size_t)(t->last - t->first) : 0;
        if (used)
            memcpy(p, t->first, used * sizeof(void *));
        if (t->first)
            kimi_heap_free(t->first);
        t->first = p;
        t->last = p + used;
        t->end = p + cap;
    }
    *t->last++ = fn;
    return 0;
}

KIMI_WINAPI int32_t shim__execute_onexit_table(void *table)
{
    kimi_onexit_table *t = (kimi_onexit_table *)table;
    int rc = 0;

    if (!t) {
        invalid_parameter(NULL);
        return EINVAL_;
    }
    while (t->first && t->last > t->first) {
        void *fn = *--t->last;

        if (fn)
            ((void(KIMI_WINAPI *)(void))(uintptr_t)fn)();
    }
    return rc;
}

void kimi_ucrt_atexit_all(void)
{
    int i;

    for (i = g_ntables - 1; i >= 0; i--)
        shim__execute_onexit_table(g_tables[i]);
}

/* Shared with msvcrt's _register_onexit_function/_crt_atexit.  A NULL table
 * means the EXE table. */
int kimi_onexit_register(void *table, void *fn)
{
    if (!table) {
        if (!g_exe_table_ready) {
            /* `g_exe_table` lives in the shim's own data segment, so the
             * guest-pointer validation in `_initialize_onexit_table` would
             * (correctly) reject it and abort the process.  Initialise it
             * here instead of routing our own static through the guest path. */
            g_exe_table.first = NULL;
            g_exe_table.last = NULL;
            g_exe_table.end = NULL;
            if (g_ntables < MAX_ONEXIT_TABLES)
                g_tables[g_ntables++] = &g_exe_table;
            g_exe_table_ready = 1;
        }
        table = &g_exe_table;
    }
    return shim__register_onexit_function(table, fn);
}

/* Thread-local atexit callbacks: up to 8 per thread, run LIFO at exit. */
#define MAX_TLS_ATEXIT 8
static __thread void (KIMI_WINAPI *g_tls_atexit[MAX_TLS_ATEXIT])(void);
static __thread int g_ntls_atexit;

KIMI_WINAPI int shim__register_thread_local_exe_atexit_callback(void *cb)
{
    if (!cb)
        return 0;
    if (g_ntls_atexit < MAX_TLS_ATEXIT) {
        g_tls_atexit[g_ntls_atexit++] = (void (KIMI_WINAPI *)(void))cb;
        return 0;
    }
    return -1;
}

void kimi_thread_atexit_run(void)
{
    while (g_ntls_atexit > 0) {
        void (KIMI_WINAPI *cb)(void) = g_tls_atexit[--g_ntls_atexit];

        if (cb)
            cb();
    }
}

/* ----------------------------------------------------------- entry points */

void kimi_ucrt_do_init(void)
{
    /* Tables live in guest memory only when the CRT asks for them. */
}

KIMI_WINAPI int shim__seh_filter_exe(unsigned code, void *info)
{
    (void)code;
    (void)info;
    return 0; /* EXCEPTION_CONTINUE_SEARCH: no in-process dispatcher. */
}

KIMI_WINAPI void shim_terminate(void)
{
    abort();
}

KIMI_WINAPI int shim__set_new_mode(int mode)
{
    static int g_new_mode;
    int old = g_new_mode;

    g_new_mode = mode;
    return old;
}

KIMI_WINAPI void shim__c_exit(void)
{
    fflush(NULL);
    kimi_ucrt_atexit_all();
    kimi_exit_guest(kimi_ctx(), 0);
}

KIMI_WINAPI int shim__initialize_wide_environment(void)
{
    kimi_w32_ctx *c = kimi_ctx();
    int count = 0;
    char **env;
    uint16_t **wide;
    int i;

    if (c->gw_envp)
        return 0;
    env = kimi_env_table(&count);
    wide = (uint16_t **)kimi_guest_alloc(c, (size_t)(count + 1) * sizeof(uint16_t *), 8);
    if (!wide)
        return -1;
    for (i = 0; i < count; i++) {
        size_t need = strlen(env[i]) + 1;
        uint16_t *w = (uint16_t *)kimi_guest_alloc(c, need * sizeof(uint16_t), 2);

        if (!w) {
            c->gw_envp = wide;
            return -1;
        }
        w[0] = 0;
        kimi_utf8_to_utf16(env[i], w, need);
        wide[i] = w;
    }
    wide[count] = NULL;
    c->gw_envp = wide;
    return 0;
}

KIMI_WINAPI int32_t shim__get_initial_wide_environment(void)
{
    return shim__initialize_wide_environment();
}

KIMI_WINAPI int32_t shim__configure_narrow_argv(int32_t mode)
{
    (void)mode;
    return shim__initialize_narrow_environment();
}

KIMI_WINAPI int shim__configure_wide_argv(int mode)
{
    kimi_w32_ctx *c = kimi_ctx();
    int i;

    (void)mode;
    if (c->gw_argv)
        return 0;
    c->gw_argv = (uint16_t **)kimi_guest_alloc(c, (size_t)(c->argc + 1) * sizeof(uint16_t *), 8);
    if (!c->gw_argv)
        return -1;
    for (i = 0; i < c->argc; i++) {
        size_t need = strlen(c->argv[i]) + 1;
        uint16_t *w = (uint16_t *)kimi_guest_alloc(c, need * sizeof(uint16_t), 2);

        if (!w)
            return -1;
        w[0] = 0;
        kimi_utf8_to_utf16(c->argv[i], w, need);
        c->gw_argv[i] = w;
    }
    c->gw_argv[c->argc] = NULL;
    c->gw_argc = c->argc;
    return 0;
}

/* ------------------------------------------------------- low-level files */

static kimi_file *fd_file(kimi_w32_ctx *c, int fd)
{
    kimi_file *f;

    for (f = c->files; f; f = f->next) {
        if (f->fd == fd && f->magic == KIMI_FILE_MAGIC)
            return f;
    }
    return NULL;
}

static FILE *fd_stream(kimi_w32_ctx *c, int fd)
{
    kimi_file *f = fd_file(c, fd);

    /* A redirect (dup2 onto 0/1/2) replaces the std stream's host FILE behind
     * the guest's _iobuf, so the std record wins over the built-in fallback. */
    if (f && f->fp)
        return f->fp;
    if (fd >= 0 && fd <= 2 && c->std_files &&
        kimi_ptr_ok(c->std_files, 3 * sizeof(kimi_file)) && c->std_files[fd].fp)
        return c->std_files[fd].fp;
    if (fd == 0)
        return stdin;
    if (fd == 1 || fd == 2)
        return c->out;
    return NULL;
}

KIMI_WINAPI int32_t shim__read(int32_t fd, void *buf, w32_dword count)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *rec = fd_file(c, fd);
    FILE *fp = fd_stream(c, fd);
    size_t got;

    /* A socket wrapped by _open_osfhandle/_fdopen still reads through the
     * descriptor: busybox does exactly that in its wget/ftpget applets. */
    if (rec && rec->kind == KIMI_FILE_SOCKET) {
        int sock = kimi_ws2_host_fd(kimi_stream_socket_handle(c, fd));
        long n;

        if (sock < 0 || (!buf && count))
            return -1;
        n = recv(sock, buf, count, 0);
        return n < 0 ? -1 : (int32_t)n;
    }
    if (!fp || !buf)
        return -1;
    got = fread(buf, 1, count, fp);
    if (got == 0 && count != 0 && ferror(fp))
        return -1;
    return (int32_t)got;
}

KIMI_WINAPI int32_t shim__write(int32_t fd, const void *buf, w32_dword count)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *rec = fd_file(c, fd);
    FILE *fp = fd_stream(c, fd);

    if (rec && rec->kind == KIMI_FILE_SOCKET) {
        int sock = kimi_ws2_host_fd(kimi_stream_socket_handle(c, fd));
        long n;

        if (sock < 0 || (!buf && count))
            return -1;
        if (count == 0)
            return 0;
        n = send(sock, buf, count, 0);
        return n < 0 ? -1 : (int32_t)n;
    }
    if (!fp || (!buf && count))
        return -1;
    if (count == 0)
        return 0;
    return fwrite(buf, 1, count, fp) == count ? (int32_t)count : -1;
}

KIMI_WINAPI int32_t shim__close(int32_t fd)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *f;

    if (fd <= 2)
        return 0; /* The console streams stay open for the process lifetime. */
    f = fd_file(c, fd);
    if (!f)
        return -1;
    kimi_stream_close(c, f);
    return 0;
}

KIMI_WINAPI int32_t shim__lseek(int32_t fd, int32_t off, int32_t whence)
{
    kimi_w32_ctx *c = kimi_ctx();
    FILE *fp = fd_stream(c, fd);

    if (!fp)
        return -1;
    if (fseeko(fp, (off_t)off, whence) != 0)
        return -1;
    return (int32_t)ftello(fp);
}

KIMI_WINAPI int32_t shim__kbhit(void)
{
    return 0; /* no console input queue in the shim; pollers just idle */
}
KIMI_WINAPI int64_t shim__lseeki64(int32_t fd, int64_t off, int32_t whence)
{
    kimi_w32_ctx *c = kimi_ctx();
    FILE *fp = fd_stream(c, fd);

    if (!fp)
        return -1;
    if (fseeko(fp, (off_t)off, whence) != 0)
        return -1;
    return (int64_t)ftello(fp);
}

static void fill_stat64(struct stat *st, uint8_t *out)
{
    memset(out, 0, 56);
    *(uint32_t *)(out + 0) = (uint32_t)st->st_dev;
    *(uint32_t *)(out + 4) = 0; /* ino */
    *(uint16_t *)(out + 6) = (uint16_t)((st->st_mode & 0777) |
                                        (S_ISDIR(st->st_mode) ? 0040000 : 0100000));
    *(uint16_t *)(out + 8) = (uint16_t)st->st_nlink;
    *(uint16_t *)(out + 10) = (uint16_t)st->st_uid;
    *(uint16_t *)(out + 12) = (uint16_t)st->st_gid;
    *(uint16_t *)(out + 16) = (uint16_t)st->st_rdev;
    *(int64_t *)(out + 24) = (int64_t)st->st_size;
    *(int64_t *)(out + 32) = (int64_t)st->st_atime;
    *(int64_t *)(out + 40) = (int64_t)st->st_mtime;
    *(int64_t *)(out + 48) = (int64_t)st->st_ctime;
}

KIMI_WINAPI int shim__fstat64(int32_t fd, void *out)
{
    kimi_w32_ctx *c = kimi_ctx();
    FILE *fp = fd_stream(c, fd);
    struct stat st;

    if (!fp || !out || !kimi_ptr_ok(out, 56))
        return -1;
    if (fstat(fileno(fp), &st) != 0)
        return -1;
    fill_stat64(&st, (uint8_t *)out);
    return 0;
}

/* _stat64i32/_fstat64i32: the layout MSVC kept before large-file support.
 * st_size is a 32-bit long at offset 20 instead of a 64-bit value at 24, so
 * these cannot alias _stat64.  Tools built against the 32-bit time/size CRT
 * (openssl, vim) size the struct themselves and would read garbage from a
 * _stat64 buffer. */
static void fill_stat32(struct stat *st, uint8_t *out)
{
    memset(out, 0, 36);
    *(uint32_t *)(out + 0) = (uint32_t)st->st_dev;
    *(uint16_t *)(out + 4) = 0; /* ino */
    *(uint16_t *)(out + 6) = (uint16_t)((st->st_mode & 0777) |
                                        (S_ISDIR(st->st_mode) ? 0040000 : 0100000));
    *(uint16_t *)(out + 8) = (uint16_t)st->st_nlink;
    *(uint16_t *)(out + 10) = (uint16_t)st->st_uid;
    *(uint16_t *)(out + 12) = (uint16_t)st->st_gid;
    *(uint32_t *)(out + 16) = (uint32_t)st->st_rdev;
    *(int32_t *)(out + 20) = (int32_t)st->st_size;
    *(int32_t *)(out + 24) = (int32_t)st->st_atime;
    *(int32_t *)(out + 28) = (int32_t)st->st_mtime;
    *(int32_t *)(out + 32) = (int32_t)st->st_ctime;
}

KIMI_WINAPI int shim__fstat64i32(int32_t fd, void *out)
{
    kimi_w32_ctx *c = kimi_ctx();
    FILE *fp = fd_stream(c, fd);
    struct stat st;

    if (!fp || !out || !kimi_ptr_ok(out, 36))
        return -1;
    if (fstat(fileno(fp), &st) != 0)
        return -1;
    fill_stat32(&st, (uint8_t *)out);
    return 0;
}

KIMI_WINAPI int shim__stat64i32(const char *path, void *out)
{
    char h[1024];
    struct stat st;

    if (!path || !out || !kimi_ptr_ok(out, 36))
        return -1;
    if (kimi_host_path(path, h, sizeof(h)) != 0)
        return -1;
    if (stat(h, &st) != 0)
        return -1;
    fill_stat32(&st, (uint8_t *)out);
    return 0;
}

KIMI_WINAPI int shim__wstat64(const uint16_t *path, void *out)
{
    char p[1024];
    char h[1024];
    struct stat st;

    if (!path || !out || !kimi_ptr_ok(path, 2) || !kimi_ptr_ok(out, 56))
        return -1;
    kimi_utf16_to_utf8(path, -1, p, sizeof(p));
    if (kimi_host_path(p, h, sizeof(h)) != 0)
        return -1;
    if (stat(h, &st) != 0)
        return -1;
    fill_stat64(&st, (uint8_t *)out);
    return 0;
}

KIMI_WINAPI int32_t shim__unlink(const char *path)
{
    char h[1024];

    if (!path || kimi_host_path(path, h, sizeof(h)) != 0)
        return -1;
    return unlink(h) == 0 ? 0 : -1;
}

KIMI_WINAPI int32_t shim__mkdir(const char *path)
{
    char h[1024];

    if (!path || kimi_host_path(path, h, sizeof(h)) != 0)
        return -1;
    if (mkdir(h, 0777) != 0)
        return -1;
    return 0;
}

KIMI_WINAPI char *shim__fullpath(char *abs, const char *rel, w32_size max)
{
    char buf[2048];
    size_t n;

    if (!rel)
        return NULL;
    if (rel[0] == '/' || (rel[0] && rel[1] == ':'))
        n = (size_t)snprintf(buf, sizeof(buf), "%s", rel);
    else {
        char cwd[1024];

        if (!getcwd(cwd, sizeof(cwd)))
            return NULL;
        n = (size_t)snprintf(buf, sizeof(buf), "%s/%s", cwd, rel);
    }
    if (n >= sizeof(buf))
        return NULL;
    if (!abs) {
        char *heap = (char *)kimi_heap_alloc(n + 1, 8);

        if (!heap)
            return NULL;
        memcpy(heap, buf, n + 1);
        return heap;
    }
    if (max == 0 || n + 1 > max)
        return NULL;
    memcpy(abs, buf, n + 1);
    return abs;
}

/* ------------------------------------------------------- stream wrappers */

KIMI_WINAPI char *shim_fgets(char *buf, int32_t size, void *stream)
{
    kimi_w32_ctx *c = kimi_ctx();
    int i = 0;
    int trace = getenv("KIMI_WIN32_IOTRACE") != NULL;

    if (!buf || size <= 0)
        return NULL;
    while (i < size - 1) {
        char ch;

        if (kimi_stream_read(c, (w32_ptr)stream, &ch, 1) != 1)
            break;
        buf[i++] = ch;
        if (ch == '\n')
            break;
    }
    if (trace)
        fprintf(stderr, "[fgets] buf=%p size=%d got=%d\n", buf, size, i);
    if (i == 0)
        return NULL;
    buf[i] = 0;
    return buf;
}

KIMI_WINAPI int32_t shim_getc(void *stream)
{
    kimi_w32_ctx *c = kimi_ctx();
    char ch;

    if (kimi_stream_read(c, (w32_ptr)stream, &ch, 1) != 1)
        return -1;
    return (int32_t)(unsigned char)ch;
}

KIMI_WINAPI int32_t shim__getch(void)
{
    char ch;
    ssize_t n = read(0, &ch, 1);

    return n == 1 ? (int32_t)(unsigned char)ch : -1;
}

KIMI_WINAPI void *shim__fdopen(int32_t fd, const char *mode)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file *f;

    (void)mode;
    if (fd >= 0 && fd <= 2)
        return kimi_iob_ptr(c, fd);
    f = fd_file(c, fd);
    return f;
}

static const char *msvc_mode(int flags)
{
    int rw = flags & (MSVC_O_RDWR | MSVC_O_WRONLY);

    if (flags & MSVC_O_RDWR) {
        if (flags & MSVC_O_CREAT)
            return (flags & MSVC_O_TRUNC) ? "w+b" : "r+b";
        return "rb";
    }
    if (rw == MSVC_O_WRONLY) {
        if (flags & MSVC_O_APPEND)
            return "ab";
        if (flags & MSVC_O_CREAT)
            return (flags & MSVC_O_EXCL) ? "wbx" : (flags & MSVC_O_TRUNC) ? "wb" : "r+b";
        return "r+b";
    }
    return "rb";
}

KIMI_WINAPI int shim__wsopen_s(int *pfh, const uint16_t *path, int oflag, int shflag, int pmode)
{
    kimi_w32_ctx *c = kimi_ctx();
    char p[1024];
    char h[1024];
    FILE *fp;
    kimi_file *f;

    (void)shflag;
    (void)pmode;
    if (!pfh || !path || !kimi_ptr_ok(path, 2))
        return EINVAL_;
    kimi_utf16_to_utf8(path, -1, p, sizeof(p));
    if (kimi_host_path(p, h, sizeof(h)) != 0)
        return EINVAL_;
    fp = fopen(h, msvc_mode(oflag));
    if (!fp)
        return errno == ENOENT ? 2 : (errno == EACCES ? 13 : EINVAL_);
    f = kimi_stream_new(c, fp, KIMI_FILE_DISK);
    if (!f) {
        fclose(fp);
        return 12;
    }
    *pfh = f->fd;
    return 0;
}

KIMI_WINAPI void *shim__wfsopen(const uint16_t *path, const uint16_t *mode, int shflag)
{
    kimi_w32_ctx *c = kimi_ctx();
    char p[1024];
    char m[16];
    char h[1024];
    FILE *fp;
    kimi_file *f;

    (void)shflag;
    if (!path || !mode)
        return NULL;
    kimi_utf16_to_utf8(path, -1, p, sizeof(p));
    kimi_utf16_to_utf8(mode, -1, m, sizeof(m));
    if (kimi_host_path(p, h, sizeof(h)) != 0)
        return NULL;
    fp = fopen(h, m);
    if (!fp)
        return NULL;
    f = kimi_stream_new(c, fp, KIMI_FILE_DISK);
    if (!f) {
        fclose(fp);
        return NULL;
    }
    return f;
}

KIMI_WINAPI int shim__wfreopen_s(void *pfile, const uint16_t *path, const uint16_t *mode,
                                 void *stream)
{
    kimi_w32_ctx *c = kimi_ctx();
    kimi_file old;
    void *nf;

    if (!pfile || !kimi_ptr_ok(pfile, sizeof(void *)))
        return EINVAL_;
    if (stream) {
        old = *(kimi_file *)(uintptr_t)stream;
    } else {
        memset(&old, 0, sizeof(old));
    }
    nf = shim__wfsopen(path, mode, 0);
    if (!nf) {
        *(void **)pfile = NULL;
        return EINVAL_;
    }
    if (stream && old.magic == KIMI_FILE_MAGIC) {
        kimi_file *dst = (kimi_file *)(uintptr_t)stream;
        kimi_file *src = (kimi_file *)nf;

        kimi_stream_close(c, dst);
        *dst = *src;
        dst->magic = KIMI_FILE_MAGIC;
        src->magic = 0;
        *(void **)pfile = dst;
    } else {
        *(void **)pfile = nf;
    }
    return 0;
}

/* ------------------------------------------------------ time / locale */



static int copy_tm(void *dst, const struct tm *src)
{
    int *p = (int *)dst;

    if (!p)
        return EINVAL_;
    p[0] = src->tm_sec;
    p[1] = src->tm_min;
    p[2] = src->tm_hour;
    p[3] = src->tm_mday;
    p[4] = src->tm_mon;
    p[5] = src->tm_year;
    p[6] = src->tm_wday;
    p[7] = src->tm_yday;
    p[8] = src->tm_isdst;
    return 0;
}

KIMI_WINAPI int shim__localtime64_s(void *out, const int64_t *when)
{
    time_t t;
    struct tm tm;

    if (!out || !when)
        return EINVAL_;
    t = (time_t)*when;
    if (!localtime_r(&t, &tm))
        return EINVAL_;
    return copy_tm(out, &tm);
}

KIMI_WINAPI int shim__gmtime64_s(void *out, const int64_t *when)
{
    time_t t;
    struct tm tm;

    if (!out || !when)
        return EINVAL_;
    t = (time_t)*when;
    if (!gmtime_r(&t, &tm))
        return EINVAL_;
    return copy_tm(out, &tm);
}

KIMI_WINAPI w32_size shim_strftime(char *buf, w32_size size, const char *fmt, const void *tmv)
{
    const int *p = (const int *)tmv;
    struct tm tm;

    if (!buf || size == 0 || !fmt || !p)
        return 0;
    memset(&tm, 0, sizeof(tm));
    tm.tm_sec = p[0];
    tm.tm_min = p[1];
    tm.tm_hour = p[2];
    tm.tm_mday = p[3];
    tm.tm_mon = p[4];
    tm.tm_year = p[5];
    tm.tm_wday = p[6];
    tm.tm_yday = p[7];
    tm.tm_isdst = p[8];
    return strftime(buf, size, fmt, &tm);
}

KIMI_WINAPI char *shim_setlocale(int category, const char *locale)
{
    (void)category;
    if (!locale)
        return (char *)"C";
    if (strcmp(locale, "C") == 0 || locale[0] == 0)
        return (char *)"C";
    set_errno_rt(EINVAL_);
    return NULL;
}

/* ------------------------------------------------------- sort / search */

static void heapsort_bytes(uint8_t *base, size_t n, size_t width,
                           int (KIMI_WINAPI *cmp)(const void *, const void *))
{
    size_t start;
    size_t end;
    uint8_t tmp[256];
    uint8_t *swap;

    if (n < 2 || width == 0)
        return;
    swap = width <= sizeof(tmp) ? tmp : (uint8_t *)malloc(width);
    if (!swap)
        return;

#define ELEM(i) (base + (i) * width)
    for (start = (n - 2) / 2 + 1; start-- > 0;) {
        size_t root = start;

        for (;;) {
            size_t child = root * 2 + 1;

            if (child >= n)
                break;
            if (child + 1 < n && cmp(ELEM(child), ELEM(child + 1)) < 0)
                child++;
            if (cmp(ELEM(root), ELEM(child)) < 0) {
                memcpy(swap, ELEM(root), width);
                memcpy(ELEM(root), ELEM(child), width);
                memcpy(ELEM(child), swap, width);
                root = child;
            } else {
                break;
            }
        }
    }
    for (end = n - 1; end > 0; end--) {
        memcpy(swap, ELEM(0), width);
        memcpy(ELEM(0), ELEM(end), width);
        memcpy(ELEM(end), swap, width);
        {
            size_t root = 0;

            for (;;) {
                size_t child = root * 2 + 1;

                if (child >= end)
                    break;
                if (child + 1 < end && cmp(ELEM(child), ELEM(child + 1)) < 0)
                    child++;
                if (cmp(ELEM(root), ELEM(child)) < 0) {
                    memcpy(swap, ELEM(root), width);
                    memcpy(ELEM(root), ELEM(child), width);
                    memcpy(ELEM(child), swap, width);
                    root = child;
                } else {
                    break;
                }
            }
        }
    }
#undef ELEM
    if (swap != tmp)
        free(swap);
}

KIMI_WINAPI void shim_qsort(void *base, w32_size n, w32_size width,
                            int (KIMI_WINAPI *cmp)(const void *, const void *))
{
    if (!base || !cmp)
        return;
    if (getenv("KIMI_WIN32_IOTRACE")) {
        size_t k;

        fprintf(stderr, "[qsort] base=%p n=%llu width=%llu\n", base,
                (unsigned long long)n, (unsigned long long)width);
        if (width == sizeof(void *) && n < 64) {
            for (k = 0; k < n; k++) {
                const char *sp = ((const char *const *)base)[k];

                fprintf(stderr, "  str[%zu]=%p '%.16s'", k, (const void *)sp,
                        sp ? sp : "");
                if (sp) {
                    fprintf(stderr, " [");
                    for (int q = 0; q < 8; q++)
                        fprintf(stderr, " %02x", (unsigned char)sp[q]);
                    fprintf(stderr, " ]");
                }
                fprintf(stderr, "\n");
            }
        }
        for (k = 0; k < n && k < 6 && width <= 64; k++) {
            fprintf(stderr, "  [%zu] ", k);
            for (size_t b = 0; b < width; b++)
                fprintf(stderr, "%02x", ((const uint8_t *)base)[k * width + b]);
            fprintf(stderr, "\n");
        }
    }
    heapsort_bytes((uint8_t *)base, n, width, cmp);
    if (getenv("KIMI_WIN32_IOTRACE")) {
        size_t k;

        fprintf(stderr, "[qsort-after]\n");
        for (k = 0; k < n && k < 6 && width <= 64; k++) {
            fprintf(stderr, "  <%zu> ", k);
            for (size_t b = 0; b < width; b++)
                fprintf(stderr, "%02x", ((const uint8_t *)base)[k * width + b]);
            fprintf(stderr, "\n");
        }
    }
}

KIMI_WINAPI void *shim_bsearch(const void *key, const void *base, w32_size n, w32_size width,
                               int (KIMI_WINAPI *cmp)(const void *, const void *))
{
    size_t lo = 0;
    size_t hi = n;

    if (!key || !base || !cmp)
        return NULL;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        const uint8_t *elem = (const uint8_t *)base + mid * width;
        int rc = cmp(key, elem);

        if (rc == 0)
            return (void *)elem;
        if (rc < 0)
            hi = mid;
        else
            lo = mid + 1;
    }
    return NULL;
}