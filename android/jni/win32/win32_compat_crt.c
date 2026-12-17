/* win32_compat_crt.c - the msvcrt surface a real console tool links against.
 *
 * Everything busybox-w32 needs from the C runtime that the layer did not
 * already implement: descriptor-level file I/O (_open/_pipe/_dup/_access),
 * the 64-bit time helpers, the string/number conversions, the RNG and the
 * setjmp/longjmp pair.
 *
 * Two pieces are written in assembly on purpose:
 *   _setjmp/longjmp must capture and restore the GUEST's callee-saved
 *   registers, so the exported symbol is the assembler label itself; a C
 *   wrapper would save the shim frame and longjmp would return into a frame
 *   that no longer exists.
 *   sscanf is variadic; GCC cannot build an ms_abi va_list for a guest call,
 *   so the stub spills rcx/rdx/r8/r9 into the shadow space and a small parser
 *   walks that flat window (see win32_printf.c for the same trick with
 *   printf).
 *
 * File descriptors are the layer's own small integers carried in kimi_file,
 * never host descriptors, so pipe()/_dup() cannot collide with stdio.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdarg.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>

#include "win32_internal.h"
#include "win32_shims.h"

/* msvcrt file open flags */
#define MSV_O_RDONLY 0x0000
#define MSV_O_WRONLY 0x0001
#define MSV_O_RDWR   0x0002
#define MSV_O_APPEND 0x0008
#define MSV_O_CREAT  0x0100
#define MSV_O_TRUNC  0x0200
#define MSV_O_EXCL   0x0400

/* _access() mode bits */
#define MSV_F_OK 0
#define MSV_W_OK 2
#define MSV_R_OK 4

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

/* Opt-in I/O trace: KIMI_WIN32_IOTRACE=1 makes the CRT file calls loud enough
 * to follow a real program's open/read/write sequence. */
static int io_trace_on(void)
{
    static int on = -1;

    if (on < 0) {
        const char *v = getenv("KIMI_WIN32_IOTRACE");

        on = (v && *v && *v != '0') ? 1 : 0;
    }
    return on;
}

static void io_dbg(const char *fmt, ...)
{
    va_list ap;

    if (!io_trace_on())
        return;
    va_start(ap, fmt);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
    fflush(stderr);
}

static kimi_file *crt_file(kimi_w32_ctx *c, int fd)
{
    kimi_file *f;

    if (!c || fd < 0)
        return NULL;
    for (f = c->files; f; f = f->next) {
        if (f->magic == KIMI_FILE_MAGIC && f->fd == fd)
            return f;
    }
    return NULL;
}

static FILE *crt_stream(kimi_w32_ctx *c, int fd)
{
    kimi_file *f;

    if (!c)
        return NULL;
    /* A redirect (dup2 onto 0/1/2) replaces the std stream behind the guest's
     * _iobuf array, so an explicit record wins over the built-in fallback. */
    if (fd >= 0 && fd <= 2 && c->std_files &&
        kimi_ptr_ok(c->std_files, 3 * sizeof(kimi_file)) && c->std_files[fd].fp)
        return c->std_files[fd].fp;
    if (fd == 0)
        return stdin;
    if (fd == 1 || fd == 2)
        return c->out;
    f = crt_file(c, fd);
    return f ? f->fp : NULL;
}

static int crt_register(kimi_w32_ctx *c, FILE *fp, int kind)
{
    kimi_file *f = kimi_stream_new(c, fp, kind);

    if (!f)
        return -1;
    return f->fd;
}

static const char *mode_for_flags(int flags)
{
    int want_write = (flags & MSV_O_WRONLY) || (flags & MSV_O_RDWR);

    if (!want_write)
        return "rb";
    if (flags & MSV_O_APPEND)
        return "ab";
    if (flags & MSV_O_RDWR)
        return "r+b";
    return "wb";
}

/* ------------------------------------------------------------ descriptors */

KIMI_WINAPI int32_t shim__open(const char *path, int32_t oflag, int32_t pmode)
{
    kimi_w32_ctx *c = CX();
    char host[1024];
    int flags = 0;
    int fd;
    FILE *fp;
    int rc;

    if (!c || !path)
        return -1;
    if (kimi_host_path(path, host, sizeof(host)) != 0)
        return -1;
    switch (oflag & 3) {
    case MSV_O_RDONLY:
        flags = O_RDONLY;
        break;
    case MSV_O_WRONLY:
        flags = O_WRONLY;
        break;
    default:
        flags = O_RDWR;
        break;
    }
    if (oflag & MSV_O_CREAT)
        flags |= O_CREAT;
    if (oflag & MSV_O_TRUNC)
        flags |= O_TRUNC;
    if (oflag & MSV_O_EXCL)
        flags |= O_EXCL;
    fd = open(host, flags, (mode_t)(pmode & 0777));
    if (fd < 0) {
        io_dbg("[crt] open %s -> host %s failed (errno %d)\n", path, host, errno);
        return -1;
    }
    io_dbg("[crt] open %s -> host %s fd=%d\n", path, host, fd);
    if (oflag & MSV_O_APPEND)
        lseek(fd, 0, SEEK_END);
    fp = fdopen(fd, mode_for_flags(oflag));
    if (!fp) {
        close(fd);
        return -1;
    }
    setvbuf(fp, NULL, _IOFBF, 4096);
    rc = crt_register(c, fp, KIMI_FILE_DISK);
    if (rc < 0) {
        fclose(fp);
        return -1;
    }
    return rc;
}

KIMI_WINAPI int32_t shim__creat(const char *path, int32_t pmode)
{
    return shim__open(path, MSV_O_CREAT | MSV_O_TRUNC | MSV_O_WRONLY, pmode);
}

KIMI_WINAPI int32_t shim__pipe(int32_t *pfds, w32_dword psize, int32_t mode)
{
    kimi_w32_ctx *c = CX();
    int fds[2];
    FILE *rf;
    FILE *wf;
    int rfd;
    int wfd;

    (void)psize;
    (void)mode;
    if (!c || !pfds || !kimi_ptr_ok(pfds, 8))
        return -1;
    if (pipe(fds) != 0)
        return -1;
    rf = fdopen(fds[0], "rb");
    wf = fdopen(fds[1], "wb");
    if (!rf || !wf) {
        if (rf)
            fclose(rf);
        else
            close(fds[0]);
        if (wf)
            fclose(wf);
        else
            close(fds[1]);
        return -1;
    }
    setvbuf(rf, NULL, _IONBF, 0);
    setvbuf(wf, NULL, _IONBF, 0);
    rfd = crt_register(c, rf, KIMI_FILE_DISK);
    wfd = crt_register(c, wf, KIMI_FILE_DISK);
    if (rfd < 0 || wfd < 0) {
        if (rfd >= 0)
            shim__close(rfd);
        if (wfd >= 0)
            shim__close(wfd);
        return -1;
    }
    pfds[0] = rfd;
    pfds[1] = wfd;
    return 0;
}

KIMI_WINAPI int32_t shim__access(const char *path, int32_t mode)
{
    char host[1024];
    struct stat st;

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0)
        return -1;
    if (stat(host, &st) != 0)
        return -1;
    if (mode == MSV_F_OK)
        return 0;
    if ((mode & MSV_W_OK) && access(host, W_OK) != 0)
        return -1;
    if ((mode & MSV_R_OK) && access(host, R_OK) != 0)
        return -1;
    return 0;
}

KIMI_WINAPI int32_t shim__chmod(const char *path, int32_t mode)
{
    char host[1024];
    struct stat st;

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0)
        return -1;
    if (stat(host, &st) != 0)
        return -1;
    /* msvcrt only knows read/write bits: 0400 / 0200. */
    if (chmod(host, (mode & 0200) ? 0666 : 0444) != 0)
        return -1;
    return 0;
}

KIMI_WINAPI int32_t shim__chdir(const char *path)
{
    char host[1024];

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0)
        return -1;
    return chdir(host) == 0 ? 0 : -1;
}

KIMI_WINAPI char *shim__getcwd(char *buf, int32_t cap)
{
    char host[1024];
    char win[1024];
    size_t n;

    if (!buf || cap <= 0 || !kimi_ptr_ok(buf, (size_t)cap))
        return NULL;
    if (!getcwd(host, sizeof(host)))
        return NULL;
    if (kimi_win_path(host, win, sizeof(win)) != 0)
        snprintf(win, sizeof(win), "Z:%s", host);
    n = strlen(win);
    if (n + 1 > (size_t)cap)
        return NULL;
    memcpy(buf, win, n + 1);
    return buf;
}

KIMI_WINAPI int32_t shim__rmdir(const char *path)
{
    char host[1024];

    if (!path || kimi_host_path(path, host, sizeof(host)) != 0)
        return -1;
    return rmdir(host) == 0 ? 0 : -1;
}

KIMI_WINAPI int32_t shim__umask(int32_t mask)
{
    return (int32_t)umask((mode_t)(mask & 0777));
}

KIMI_WINAPI int32_t shim__dup(int32_t fd)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = crt_stream(c, fd);
    int hostfd;
    int flags;
    int newfd;
    FILE *dfp;

    if (!c || !fp) {
        io_dbg("[dup] fd=%d no stream (c=%p)\n", fd, (void *)c);
        return -1;
    }
    hostfd = fileno(fp);
    flags = fcntl(hostfd, F_GETFL);
    if (flags < 0) {
        io_dbg("[dup] fd=%d fileno=%d F_GETFL failed errno=%d\n", fd, hostfd, errno);
        return -1;
    }
    newfd = dup(hostfd);
    if (newfd < 0) {
        io_dbg("[dup] fd=%d dup(%d) failed errno=%d\n", fd, hostfd, errno);
        return -1;
    }
    dfp = fdopen(newfd, (flags & O_ACCMODE) == O_RDONLY  ? "rb"
                          : (flags & O_ACCMODE) == O_WRONLY ? "wb"
                                                            : "r+b");
    if (!dfp) {
        io_dbg("[dup] fd=%d fdopen(%d) failed errno=%d\n", fd, newfd, errno);
        close(newfd);
        return -1;
    }
    setvbuf(dfp, NULL, _IOFBF, 4096);
    {
        kimi_file *f = kimi_stream_new(c, dfp, KIMI_FILE_DISK);

        if (!f) {
            io_dbg("[dup] fd=%d kimi_stream_new failed errno=%d\n", fd, errno);
            fclose(dfp);
            return -1;
        }
        return f->fd;
    }
}

KIMI_WINAPI int32_t shim__dup2(int32_t oldfd, int32_t newfd)
{
    kimi_w32_ctx *c = CX();
    kimi_file *nf;
    int dupfd;

    if (!c || newfd < 0)
        return -1;
    io_dbg("[dup2] %d -> %d\n", (int)oldfd, (int)newfd);
    if (oldfd == newfd)
        return newfd;
    if (newfd <= 2) {
        /* Shell redirection dups a file or pipe onto stdin/stdout/stderr.
         * Those descriptors are addressed through the guest-visible 48-byte
         * _iobuf array, so the redirect has to move the layer record behind
         * that array too, not just add a new one. */
        kimi_file *src = crt_file(c, oldfd);
        FILE *srcfp;
        int hostfd, dupfd;
        FILE *dfp;

        if (!c->std_files)
            return -1;
        srcfp = src ? src->fp
                    : (oldfd == 0 ? stdin
                                  : (oldfd == 1 || oldfd == 2) ? c->out : NULL);
        if (!srcfp)
            return -1;
        hostfd = fileno(srcfp);
        if (hostfd < 0)
            return -1;
        {
            int fl = fcntl(hostfd, F_GETFL);
            const char *mode = (fl < 0 || (fl & O_ACCMODE) == O_RDWR) ? "r+b"
                               : ((fl & O_ACCMODE) == O_WRONLY)        ? "wb"
                                                                       : "rb";

            dupfd = dup(hostfd);
            if (dupfd < 0)
                return -1;
            dfp = fdopen(dupfd, mode);
        }
        if (!dfp) {
            close(dupfd);
            return -1;
        }
        setvbuf(dfp, NULL, _IONBF, 0);
        {
            kimi_file *dst = &c->std_files[newfd];

            /* The std streams had their stdio buffer released when the CRT
             * initialised (the guest never buffers 0/1/2 itself), so give the
             * redirected stream a fresh one ??the layer's read path fills it
             * with fread and hands bytes out through _filbuf. */
            if (!dst->base) {
                dst->base = (char *)calloc(1, KIMI_STREAM_BUFSIZ);
                dst->bufsiz = dst->base ? KIMI_STREAM_BUFSIZ : 0;
            }
            dst->ptr = dst->base;
            dst->fp = dfp;
            dst->fd = newfd;
            dst->kind = KIMI_FILE_DISK;
            dst->eof = 0;
            dst->err = 0;
            dst->ungot = -1;
            dst->cnt = 0;
            dst->ptr = NULL;
        }
        return newfd;
    }
    nf = crt_file(c, newfd);
    if (nf)
        kimi_stream_close(c, nf);
    dupfd = shim__dup(oldfd);
    if (dupfd < 0)
        return -1;
    nf = crt_file(c, dupfd);
    if (!nf)
        return -1;
    nf->fd = newfd; /* renumber the freshly duplicated descriptor */
    return newfd;
}

/* fcntl: busybox's shell redirection wants F_DUPFD (a descriptor at or above
 * a requested number) and probes F_GETFD/F_SETFD/F_GETFL. mingw's <fcntl.h>
 * numbers them 0..4 with F_DUPFD_CLOEXEC as 1030. */
#define KIMI_F_DUPFD 0
#define KIMI_F_GETFD 1
#define KIMI_F_SETFD 2
#define KIMI_F_GETFL 3
#define KIMI_F_SETFL 4
#define KIMI_F_DUPFD_CLOEXEC 1030

KIMI_WINAPI int32_t shim_fcntl(int32_t fd, int32_t cmd, int32_t arg)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = crt_stream(c, fd);

    if (!c || !fp)
        return -1;
    switch (cmd) {
    case KIMI_F_DUPFD:
    case KIMI_F_DUPFD_CLOEXEC: {
        int nfd;

        for (nfd = (arg < 3 ? 3 : arg); nfd < 1024; nfd++) {
            if (nfd <= 2 || crt_file(c, nfd))
                continue;
            if (shim__dup2(fd, nfd) == nfd)
                return nfd;
        }
        return -1;
    }
    case KIMI_F_GETFD:
        return 0;
    case KIMI_F_SETFD:
        return 0; /* close-on-exec has no meaning without process creation */
    case KIMI_F_GETFL: {
        int flags = fcntl(fileno(fp), F_GETFL);

        if (flags < 0)
            return -1;
        return flags & O_ACCMODE; /* mingw: O_RDONLY 0, O_WRONLY 1, O_RDWR 2 */
    }
    case KIMI_F_SETFL:
        return 0;
    default:
        return -1;
    }
}

KIMI_WINAPI w32_intptr shim__open_osfhandle(w32_intptr osf, int32_t flags)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    (void)flags;
    if (!c)
        return -1;
    if (osf >= -12 && osf <= -10)
        return (w32_intptr)(-10 - osf); /* console pseudo handles */
    if (kimi_ws2_is_socket((w32_handle)osf)) {
        /* busybox-w32 turns every socket into a CRT descriptor before it
         * connects; the descriptor is what its read/write/select wrappers
         * then use, so it must exist and lead back to the handle. */
        kimi_file *sf = kimi_stream_socket(c, (w32_handle)osf);

        if (!sf)
            return -1;
        return sf->fd;
    }
    for (f = c->files; f; f = f->next) {
        if (f->magic == KIMI_FILE_MAGIC && (w32_intptr)(intptr_t)f == osf) {
            if (f->fd < 0) {
                kimi_file *nf = kimi_stream_new(c, f->fp, f->kind);

                if (!nf)
                    return -1;
                f->fd = nf->fd;
                kimi_stream_close(c, nf);
            }
            return f->fd;
        }
    }
    if (io_trace_on())
        fprintf(stderr, "[osf] unknown handle %llx -> -1\n", (unsigned long long)osf);
    return -1;
}

KIMI_WINAPI int32_t shim__getche(void)
{
    int ch = getchar();

    if (ch == EOF)
        return -1;
    return ch;
}

KIMI_WINAPI int32_t shim__filbuf(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    if (!c || !c->iob)
        return -1;
    if (!stream) {
        /* msvcrt treats a null stream as stdin. */
        f = kimi_stream_resolve(c, kimi_iob_ptr(c, 0));
    } else {
        f = kimi_stream_resolve(c, stream);
    }
    if (!f)
        return -1;
    return kimi_stream_filbuf(f);
}

/* ------------------------------------------------------------- formatting */

KIMI_WINAPI int32_t shim__vscprintf(const char *fmt, char *va)
{
    char *text = NULL;
    size_t len = 0;
    int32_t rc;

    if (!fmt || !va)
        return -1;
    if (kimi_format_run(&text, &len, fmt, va) != 0)
        return -1;
    rc = (int32_t)len;
    free(text);
    return rc;
}

/* --------------------------------------------------------------- scanning */

/* The flat argument window: index 0 is the first integer slot.  Every msvcrt
 * *scanf conversion consumes exactly one 8-byte slot, whatever the width. */
static uint64_t scan_slot(char *args, int index)
{
    return ((const uint64_t *)(const void *)args)[index];
}

/* Parses one conversion.  Returns 1 on a successful assignment, 0 on an input
 * mismatch, -1 on end of input before anything could be read. */
static int scan_long(char **src, int base, int64_t *out)
{
    char *p = *src;
    char *end;
    long long v;

    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r' || *p == '\v' ||
           *p == '\f')
        p++;
    if (!*p)
        return -1;
    errno = 0;
    v = strtoll(p, &end, base);
    if (end == p)
        return 0;
    *out = v;
    *src = end;
    return 1;
}

static int scan_ulong(char **src, int base, uint64_t *out)
{
    char *p = *src;
    char *end;
    unsigned long long v;

    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r' || *p == '\v' ||
           *p == '\f')
        p++;
    if (!*p)
        return -1;
    if (*p == '-') {
        /* msvcrt accepts a minus sign for unsigned conversions. */
        long long sv = strtoll(p, &end, base);

        if (end == p)
            return 0;
        *out = (uint64_t)sv;
        *src = end;
        return 1;
    }
    v = strtoull(p, &end, base);
    if (end == p)
        return 0;
    *out = (uint64_t)v;
    *src = end;
    return 1;
}

static void scan_copy(char *dst, const char *src, size_t n)
{
    if (dst)
        memcpy(dst, src, n);
    if (dst)
        dst[n] = '\0';
}

static int scan_float(char **src, double *out)
{
    char *p = *src;
    char *end;
    double v;

    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r' || *p == '\v' ||
           *p == '\f')
        p++;
    if (!*p)
        return -1;
    v = strtod(p, &end);
    if (end == p)
        return 0;
    *out = v;
    *src = end;
    return 1;
}

int32_t kimi_do_sscanf(char *args)
{
    const char *input = (const char *)(uintptr_t)scan_slot(args, 0);
    const char *fmt = (const char *)(uintptr_t)scan_slot(args, 1);
    char *src;
    int slot = 2;
    int assigned = 0;
    int suppressed;

    if (!input || !fmt)
        return -1;
    src = (char *)(uintptr_t)input;
    while (*fmt) {
        if (*fmt != '%') {
            if (*fmt == ' ' || *fmt == '\t' || *fmt == '\n' || *fmt == '\r' ||
                *fmt == '\v' || *fmt == '\f') {
                while (*src == ' ' || *src == '\t' || *src == '\n' ||
                       *src == '\r' || *src == '\v' || *src == '\f')
                    src++;
                fmt++;
                continue;
            }
            if (*src != *fmt)
                return assigned ? assigned : 0;
            src++;
            fmt++;
            continue;
        }
        fmt++;
        if (*fmt == '%') {
            if (*src != '%')
                return assigned ? assigned : 0;
            src++;
            fmt++;
            continue;
        }
        suppressed = 0;
        if (*fmt == '*') {
            suppressed = 1;
            fmt++;
        }
        {
            int width = 0;
            int base = 10;
            int is_wide = 0;
            int is_long = 0;   /* l or ll */
            int is_short = 0;
            int is_size = 0;
            int count_only = 0;
            int conv;
            int rc;
            int64_t sv = 0;
            uint64_t uv = 0;
            double dv = 0;

            while (*fmt >= '0' && *fmt <= '9') {
                width = width * 10 + (*fmt - '0');
                fmt++;
            }
            for (;;) {
                if (*fmt == 'h') {
                    is_short++;
                    fmt++;
                } else if (*fmt == 'l') {
                    is_long++;
                    fmt++;
                } else if (*fmt == 'z' || *fmt == 'j' || *fmt == 't' || *fmt == 'L') {
                    is_long += 2;
                    fmt++;
                } else if (*fmt == 'I' && fmt[1] == '6' && fmt[2] == '4') {
                    is_long += 2;
                    fmt += 3;
                } else if (*fmt == 'I' && fmt[1] == '3' && fmt[2] == '2') {
                    fmt += 3;
                } else {
                    break;
                }
            }
            conv = (unsigned char)*fmt;
            if (!*fmt)
                break;
            fmt++;
            if (conv == 'n') {
                if (!suppressed) {
                    void *dst = (void *)(uintptr_t)scan_slot(args, slot++);

                    if (dst && kimi_ptr_ok(dst, 4))
                        *(int32_t *)dst = (int32_t)(src - input);
                }
                continue;
            }
            if (conv == 's' || conv == 'c' || conv == '[') {
                char *dst = suppressed ? NULL
                                       : (char *)(uintptr_t)scan_slot(args, slot++);
                size_t n = 0;
                char *start;
                char set[256];
                int negate = 0;
                int any = 0;

                if (conv == 's') {
                    while (*src == ' ' || *src == '\t' || *src == '\n' ||
                           *src == '\r' || *src == '\v' || *src == '\f')
                        src++;
                    if (!*src)
                        return assigned ? assigned : -1;
                    start = src;
                    while (*src && !(*src == ' ' || *src == '\t' || *src == '\n' ||
                                     *src == '\r' || *src == '\v' || *src == '\f')) {
                        src++;
                        n++;
                        if (width && n >= (size_t)width)
                            break;
                    }
                } else if (conv == 'c') {
                    size_t want = width ? (size_t)width : 1;

                    if (!*src)
                        return assigned ? assigned : -1;
                    start = src;
                    while (*src && n < want) {
                        src++;
                        n++;
                    }
                    if (n < want)
                        return assigned ? assigned : -1;
                    if (dst) {
                        memcpy(dst, start, n);
                        if (kimi_ptr_ok(dst, n))
                            dst[n] = '\0';
                    }
                    assigned++;
                    continue;
                } else { /* scanset */
                    memset(set, 0, sizeof(set));
                    if (*fmt == '^') {
                        negate = 1;
                        fmt++;
                    }
                    if (*fmt == ']') {
                        set[(unsigned char)']'] = 1;
                        fmt++;
                    }
                    for (; *fmt && *fmt != ']'; fmt++)
                        set[(unsigned char)*fmt] = 1;
                    if (*fmt == ']')
                        fmt++;
                    if (!*src)
                        return assigned ? assigned : -1;
                    start = src;
                    while (*src && ((set[(unsigned char)*src] != 0) != negate)) {
                        any = 1;
                        src++;
                        n++;
                        if (width && n >= (size_t)width)
                            break;
                    }
                    if (!any)
                        return assigned ? assigned : 0;
                }
                if (dst) {
                    scan_copy(dst, start, n);
                    if (kimi_ptr_ok(dst, n + 1))
                        dst[n] = '\0';
                }
                assigned++;
                continue;
            }
            if (conv == 'd' || conv == 'i' || conv == 'u' || conv == 'o' ||
                conv == 'x' || conv == 'X' || conv == 'p') {
                if (conv == 'o')
                    base = 8;
                else if (conv == 'x' || conv == 'X' || conv == 'p')
                    base = 16;
                else if (conv == 'i')
                    base = 0;
                if (base == 16)
                    rc = scan_ulong(&src, 16, &uv);
                else
                    rc = suppressed ? scan_long(&src, base ? base : 10, &sv)
                                    : scan_long(&src, base ? base : 10, &sv);
                if (rc < 0)
                    return assigned ? assigned : -1;
                if (rc == 0)
                    return assigned;
                if (!suppressed) {
                    void *dst = (void *)(uintptr_t)scan_slot(args, slot++);

                    if (dst) {
                        if (is_long >= 2)
                            *(int64_t *)dst = sv;
                        else if (is_long == 1)
                            *(int32_t *)dst = (int32_t)sv;
                        else if (is_short >= 2)
                            *(int8_t *)dst = (int8_t)sv;
                        else if (is_short == 1)
                            *(int16_t *)dst = (int16_t)sv;
                        else
                            *(int32_t *)dst = (int32_t)sv;
                    }
                    assigned++;
                }
                continue;
            }
            if (conv == 'e' || conv == 'E' || conv == 'f' || conv == 'F' ||
                conv == 'g' || conv == 'G' || conv == 'a' || conv == 'A') {
                rc = scan_float(&src, &dv);
                if (rc < 0)
                    return assigned ? assigned : -1;
                if (rc == 0)
                    return assigned;
                if (!suppressed) {
                    void *dst = (void *)(uintptr_t)scan_slot(args, slot++);

                    if (dst) {
                        if (is_long)
                            *(double *)dst = dv;
                        else
                            *(float *)dst = (float)dv;
                    }
                    assigned++;
                }
                continue;
            }
            if (count_only)
                continue;
            /* Unknown conversion: treat it as a literal match attempt. */
            if (*src != conv)
                return assigned ? assigned : 0;
            src++;
        }
    }
    return assigned;
}

/* --------------------------------------------------------- time and math */

KIMI_WINAPI void shim__tzset(void)
{
    extern int32_t kimi_data__timezone;

    tzset();
    kimi_data__timezone = (int32_t)(-timezone);
}

/* Windows struct tm: 36 bytes, tm_year already has 1900 added, tm_mon is 0-11
 * and tm_wday/tm_yday are ordinary. */
static void win_tm_to_host(const void *src, struct tm *out)
{
    const int32_t *p = (const int32_t *)src;

    memset(out, 0, sizeof(*out));
    out->tm_sec = p[0];
    out->tm_min = p[1];
    out->tm_hour = p[2];
    out->tm_mday = p[3];
    out->tm_mon = p[4];
    out->tm_year = p[5];
    out->tm_wday = p[6];
    out->tm_yday = p[7];
    out->tm_isdst = p[8];
}

KIMI_WINAPI int64_t shim__mktime64(const void *tmv)
{
    struct tm t;

    if (!tmv || !kimi_ptr_ok(tmv, 36))
        return -1;
    win_tm_to_host(tmv, &t);
    t.tm_isdst = -1;
    return (int64_t)mktime(&t);
}

/* _ctime64(const __time64_t *) -> "Www Mmm dd hh:mm:ss yyyy\n" in a buffer the
 * CRT owns.  The guest passes only the time pointer (ctime() is an alias of
 * _ctime64 on x64), so a caller-supplied buffer must never be assumed. */
KIMI_WINAPI char *shim__ctime64(const int64_t *when)
{
    static char ctime_buf[32];
    time_t t;
    struct tm tmv;
    char tmp[64];
    size_t n;

    if (!when)
        return NULL;
    t = (time_t)*when;
    if (!localtime_r(&t, &tmv))
        return NULL;
    if (strftime(tmp, sizeof(tmp), "%a %b %e %H:%M:%S %Y\n", &tmv) == 0)
        return NULL;
    n = strlen(tmp);
    if (n > 25)
        n = 25;
    memcpy(ctime_buf, tmp, n);
    ctime_buf[n] = '\0';
    return ctime_buf;
}

KIMI_WINAPI int64_t shim__strtoi64(const char *str, char **end, int32_t base)
{
    return (int64_t)strtoll(str, end, base);
}

KIMI_WINAPI uint64_t shim__strtoui64(const char *str, char **end, int32_t base)
{
    return (uint64_t)strtoull(str, end, base);
}

KIMI_WINAPI int64_t shim__telli64(int32_t fd)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = crt_stream(c, fd);

    if (!fp)
        return -1;
    return (int64_t)ftello(fp);
}

KIMI_WINAPI double shim_ldexp(double value, int32_t exp)
{
    return ldexp(value, exp);
}

/* ----------------------------------------------------------- misc helpers */

KIMI_WINAPI void *shim_memchr(const void *s, int32_t c, w32_size n)
{
    return (void *)(uintptr_t)memchr(s, c, (size_t)n);
}

KIMI_WINAPI char *shim_strtok(char *s, const char *delim)
{
    return strtok(s, delim);
}

/* msvcrt's rand() is an LCG whose high bits are returned; reproduce it so
 * scripts that seed and compare (busybox uses it only for temp names) get the
 * documented sequence. */
static uint32_t g_rand_state = 1;

KIMI_WINAPI int32_t shim_rand(void)
{
    g_rand_state = g_rand_state * 214013u + 2531011u;
    return (int32_t)((g_rand_state >> 16) & 0x7FFF);
}

KIMI_WINAPI void shim_srand(uint32_t seed)
{
    g_rand_state = seed;
}

KIMI_WINAPI char *shim__mktemp(char *tpl)
{
    static const char alnum[] =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    size_t len;
    size_t i;

    if (!tpl)
        return NULL;
    len = strlen(tpl);
    if (len < 6)
        return NULL;
    for (i = len - 6; i < len; i++)
        tpl[i] = alnum[(unsigned)shim_rand() % (sizeof(alnum) - 1)];
    return tpl;
}

KIMI_WINAPI w32_intptr shim__spawnve(int32_t mode, const char *path,
                                     char *const *argv, char *const *envp)
{
    char cmd[4096];
    uint16_t cmd_w[4096];
    uint16_t path_w[1024];
    w32_handle pi[3];
    w32_dword code = 0;

    (void)envp;
    /* Only P_WAIT is modelled: v1's CreateProcess runs the child to
     * completion anyway, and P_NOWAIT would need a poller. */
    if (mode != 0 /* _P_WAIT */ || !path || !*path) {
        errno = EINVAL;
        return (w32_intptr)-1;
    }
    if (kimi_w32_build_cmdline(argv, cmd, sizeof(cmd)) != 0) {
        errno = E2BIG;
        return (w32_intptr)-1;
    }
    kimi_utf8_to_utf16(cmd, cmd_w, 4096);
    cmd_w[4095] = 0;
    kimi_utf8_to_utf16(path, path_w, 1024);
    path_w[1023] = 0;
    memset(pi, 0, sizeof(pi));
    if (!kimi_create_process_w(NULL, cmd_w, 1, 0, NULL, NULL, NULL, pi)) {
        /* Map the Win32 failure the same way the CRT does. */
        switch (shim_GetLastError()) {
        case 2: /* ERROR_FILE_NOT_FOUND */
        case 3: /* ERROR_PATH_NOT_FOUND */
            errno = ENOENT;
            break;
        case 193: /* ERROR_BAD_EXE_FORMAT */
            errno = ENOEXEC;
            break;
        case 87: /* ERROR_INVALID_PARAMETER */
            errno = EINVAL;
            break;
        default:
            errno = EIO;
            break;
        }
        return (w32_intptr)-1;
    }
    shim_GetExitCodeProcess(pi[0], &code);
    kimi_handle_close(pi[0]);
    kimi_handle_close(pi[1]);
    return (w32_intptr)code;
}

/* ------------------------------------------------- setjmp / longjmp (asm) */

#if defined(__x86_64__)
__asm__(".text\n"
        /* jmp_buf: rbx rbp rdi rsi r12 r13 r14 r15 rsp rip xmm6..xmm15 */
        ".globl shim__setjmp\n"
        ".type shim__setjmp, @function\n"
        "shim__setjmp:\n"
        "movq %rbx, 0(%rcx)\n"
        "movq %rbp, 8(%rcx)\n"
        "movq %rdi, 16(%rcx)\n"
        "movq %rsi, 24(%rcx)\n"
        "movq %r12, 32(%rcx)\n"
        "movq %r13, 40(%rcx)\n"
        "movq %r14, 48(%rcx)\n"
        "movq %r15, 56(%rcx)\n"
        "leaq 8(%rsp), %rax\n"
        "movq %rax, 64(%rcx)\n"
        "movq (%rsp), %rax\n"
        "movq %rax, 72(%rcx)\n"
        "movups %xmm6, 80(%rcx)\n"
        "movups %xmm7, 96(%rcx)\n"
        "movups %xmm8, 112(%rcx)\n"
        "movups %xmm9, 128(%rcx)\n"
        "movups %xmm10, 144(%rcx)\n"
        "movups %xmm11, 160(%rcx)\n"
        "movups %xmm12, 176(%rcx)\n"
        "movups %xmm13, 192(%rcx)\n"
        "movups %xmm14, 208(%rcx)\n"
        "movups %xmm15, 224(%rcx)\n"
        "xorl %eax, %eax\n"
        "ret\n"
        ".size shim__setjmp, .-shim__setjmp\n"
        ".globl shim_longjmp\n"
        ".type shim_longjmp, @function\n"
        "shim_longjmp:\n"
        "movq 0(%rcx), %rbx\n"
        "movq 8(%rcx), %rbp\n"
        "movq 16(%rcx), %rdi\n"
        "movq 24(%rcx), %rsi\n"
        "movq 32(%rcx), %r12\n"
        "movq 40(%rcx), %r13\n"
        "movq 48(%rcx), %r14\n"
        "movq 56(%rcx), %r15\n"
        "movups 80(%rcx), %xmm6\n"
        "movups 96(%rcx), %xmm7\n"
        "movups 112(%rcx), %xmm8\n"
        "movups 128(%rcx), %xmm9\n"
        "movups 144(%rcx), %xmm10\n"
        "movups 160(%rcx), %xmm11\n"
        "movups 176(%rcx), %xmm12\n"
        "movups 192(%rcx), %xmm13\n"
        "movups 208(%rcx), %xmm14\n"
        "movups 224(%rcx), %xmm15\n"
        "movl %edx, %eax\n"
        "testl %eax, %eax\n"
        "jne 1f\n"
        "incl %eax\n"
        "1:\n"
        "movq 72(%rcx), %r11\n"
        "movq 64(%rcx), %rsp\n"
        "jmp *%r11\n"
        ".size shim_longjmp, .-shim_longjmp\n"
        /* sscanf: same flat-window trick as printf */
        ".globl kimi_stub_sscanf\n"
        ".type kimi_stub_sscanf, @function\n"
        "kimi_stub_sscanf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do_sscanf\n"
        ".size kimi_stub_sscanf, .-kimi_stub_sscanf\n");
#endif