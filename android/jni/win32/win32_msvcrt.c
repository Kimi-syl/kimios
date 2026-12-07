/* win32_msvcrt.c - the C runtime the guest MinGW/UCRT binaries link against.
 *
 * Two pieces live here: the CRT startup handshake (__getmainargs, _initterm,
 * exit and friends) and the stdio layer.  A guest FILE* is never a host
 * FILE*: it is a pointer into the guest data arena to a kimi_file record,
 * which lets us validate guest pointers and route everything the guest
 * prints into the single host FILE the caller handed to kimi_win32_run().
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "win32_internal.h"
#include "win32_shims.h"

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

/* Standard streams handed out by __acrt_iob_func / __iob_func. */
static w32_ptr std_stream(kimi_w32_ctx *c, int idx)
{
    if (!c || !c->iob)
        return NULL;
    return (w32_ptr)(uintptr_t)&c->iob[idx];
}

/* -------------------------------------------------------------- streams */

kimi_file *kimi_stream_new(kimi_w32_ctx *c, FILE *fp, int kind)
{
    static int next_fd = 3;
    kimi_file *f;

    if (!c)
        return NULL;
    f = (kimi_file *)kimi_guest_alloc(c, sizeof(*f), 8);
    if (!f)
        return NULL;
    memset(f, 0, sizeof(*f));
    f->magic = KIMI_FILE_MAGIC;
    f->kind = kind;
    f->fp = fp;
    f->ungot = -1;
    f->refs = 1;
    f->fd = (kind == KIMI_FILE_DISK) ? __atomic_fetch_add(&next_fd, 1, __ATOMIC_RELAXED) : -1;
    f->next = c->files;
    c->files = f;
    return f;
}

static kimi_file *stream_lookup(kimi_w32_ctx *c, w32_ptr stream)
{
    kimi_file *f;

    if (!c || !stream)
        return NULL;
    if (!kimi_ptr_ok((const void *)(uintptr_t)stream, sizeof(kimi_file)))
        return NULL;
    f = (kimi_file *)stream;
    if (f->magic != KIMI_FILE_MAGIC)
        return NULL;
    return f;
}

FILE *kimi_stream_fp(kimi_w32_ctx *c, w32_ptr stream)
{
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return NULL;
    switch (f->kind) {
    case KIMI_FILE_STDIN:
        return f->fp ? f->fp : stdin;
    case KIMI_FILE_STDOUT:
    case KIMI_FILE_STDERR:
        return c->out;
    default:
        return f->fp;
    }
}

int kimi_stream_write(kimi_w32_ctx *c, w32_ptr stream, const char *data, size_t len)
{
    FILE *fp = kimi_stream_fp(c, stream);
    kimi_file *f = stream_lookup(c, stream);

    if (!fp)
        return -1;
    if (len == 0)
        return 0;
    if (fwrite(data, 1, len, fp) != len) {
        if (f)
            f->err = 1;
        return -1;
    }
    if (f)
        f->eof = 0;
    return 0;
}

int kimi_stream_read(kimi_w32_ctx *c, w32_ptr stream, char *data, size_t len)
{
    FILE *fp = kimi_stream_fp(c, stream);
    kimi_file *f = stream_lookup(c, stream);
    size_t n;

    if (!fp)
        return -1;
    if (f && f->ungot >= 0 && len > 0) {
        data[0] = (char)f->ungot;
        f->ungot = -1;
        n = 1 + fread(data + 1, 1, len - 1, fp);
    } else {
        n = fread(data, 1, len, fp);
    }
    if (n < len && f) {
        if (feof(fp))
            f->eof = 1;
        if (ferror(fp))
            f->err = 1;
    }
    return (int)n;
}

void kimi_stream_close(kimi_w32_ctx *c, kimi_file *f)
{
    if (!c || !f)
        return;
    if (f->kind == KIMI_FILE_DISK && f->fp) {
        fclose(f->fp);
        f->fp = NULL;
    }
    f->magic = 0;
}

/* Initialise the three standard streams.  Safe to call more than once. */
void kimi_crt_init(kimi_w32_ctx *c)
{
    int i;

    if (!c)
        return;
    if (c->iob)
        return;
    c->iob = (kimi_file *)kimi_guest_alloc(c, sizeof(kimi_file) * 3, 8);
    if (!c->iob)
        return;
    memset(c->iob, 0, sizeof(kimi_file) * 3);
    for (i = 0; i < 3; i++) {
        kimi_file *f = &c->iob[i];

        f->magic = KIMI_FILE_MAGIC;
        f->kind = (i == 0) ? KIMI_FILE_STDIN : (i == 1 ? KIMI_FILE_STDOUT : KIMI_FILE_STDERR);
        f->fd = i;
        f->ungot = -1;
        f->refs = 1;
    }
    c->iob[0].fp = stdin;
    c->iob[1].fp = c->out;
    c->iob[2].fp = c->out;
}

void kimi_crt_term(kimi_w32_ctx *c)
{
    if (!c)
        return;
    if (c->out)
        fflush(c->out);
    kimi_ucrt_atexit_all();
    c->files = NULL;
}

/* Called after the image is mapped, mirroring what the real CRT does when
 * DllMain(DLL_PROCESS_ATTACH) runs for the C runtime. */
void kimi_msvcrt_attach(kimi_w32_ctx *c)
{
    kimi_crt_init(c);
}

/* --------------------------------------------------------- stdio shims */

KIMI_WINAPI w32_size shim_fwrite(const void *ptr, w32_size size, w32_size count, w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    size_t total;

    if (!c || size == 0 || count == 0)
        return 0;
    total = (size_t)size * (size_t)count;
    if (total / (size_t)size != (size_t)count)
        total = (size_t)-1;
    if (total && !kimi_ptr_ok((const void *)(uintptr_t)ptr, total))
        return 0;
    if (kimi_stream_write(c, stream, (const char *)ptr, total) != 0)
        return 0;
    return (w32_size)count;
}

KIMI_WINAPI w32_size shim_fread(void *ptr, w32_size size, w32_size count, w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    size_t total;
    int got;

    if (!c || size == 0 || count == 0)
        return 0;
    total = (size_t)size * (size_t)count;
    if (!kimi_ptr_ok((const void *)(uintptr_t)ptr, total))
        return 0;
    got = kimi_stream_read(c, stream, (char *)ptr, total);
    if (got <= 0)
        return 0;
    return (w32_size)((size_t)got / (size_t)size);
}

KIMI_WINAPI int32_t shim_fputc(int32_t ch, w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    char b = (char)(unsigned char)ch;

    if (!c)
        return -1;
    if (kimi_stream_write(c, stream, &b, 1) != 0)
        return -1;
    return ch;
}

KIMI_WINAPI int32_t shim_putchar(int32_t ch)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        return -1;
    return shim_fputc(ch, std_stream(c, 1));
}

KIMI_WINAPI int32_t shim_fgetc(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    char b;
    int got;

    if (!c)
        return -1;
    got = kimi_stream_read(c, stream, &b, 1);
    if (got != 1)
        return -1;
    return (unsigned char)b;
}

KIMI_WINAPI int32_t shim_getchar(void)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        return -1;
    return shim_fgetc(std_stream(c, 0));
}

KIMI_WINAPI int32_t shim_ungetc(int32_t ch, w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f || ch < 0)
        return -1;
    f->ungot = ch & 0xff;
    f->eof = 0;
    return ch;
}

KIMI_WINAPI int32_t shim_puts(const char *s)
{
    kimi_w32_ctx *c = CX();
    w32_ptr out;
    size_t n;

    if (!c || !s)
        return -1;
    n = kimi_cstr_max(s, 65535);
    if (n == (size_t)-1)
        return -1;
    out = std_stream(c, 1);
    if (kimi_stream_write(c, out, s, n) != 0)
        return -1;
    if (kimi_stream_write(c, out, "\n", 1) != 0)
        return -1;
    return 0;
}

KIMI_WINAPI int32_t shim_fputs(const char *s, w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    size_t n;

    if (!c || !s)
        return -1;
    n = kimi_cstr_max(s, 65535);
    if (n == (size_t)-1)
        return -1;
    if (kimi_stream_write(c, stream, s, n) != 0)
        return -1;
    return 0;
}

KIMI_WINAPI int32_t shim_fflush(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    if (!c)
        return -1;
    if (!stream) {
        if (c->out)
            fflush(c->out);
        return 0;
    }
    f = stream_lookup(c, stream);
    if (!f)
        return -1;
    fflush(kimi_stream_fp(c, stream));
    f->err = 0;
    return 0;
}

KIMI_WINAPI w32_ptr shim_fopen(const char *path, const char *mode)
{
    kimi_w32_ctx *c = CX();
    char host[1024];
    char m[8];
    FILE *fp;
    size_t i;

    if (!c || !path || !mode)
        return NULL;
    if (kimi_cstr_max(path, sizeof(host)) == (size_t)-1)
        return NULL;
    kimi_host_path(path, host, sizeof(host));
    for (i = 0; i < sizeof(m) - 1 && mode[i]; i++)
        m[i] = mode[i];
    m[i] = '\0';
    fp = fopen(host, m);
    if (!fp)
        return NULL;
    return (w32_ptr)kimi_stream_new(c, fp, KIMI_FILE_DISK);
}

KIMI_WINAPI int32_t shim_fclose(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return -1;
    kimi_stream_close(c, f);
    return 0;
}

KIMI_WINAPI int32_t shim_fseek(w32_ptr stream, w32_long off, int32_t whence)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);

    if (!fp)
        return -1;
    return fseek(fp, (long)off, whence) == 0 ? 0 : -1;
}

KIMI_WINAPI w32_long shim_ftell(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);

    if (!fp)
        return -1;
    return (w32_long)ftell(fp);
}

KIMI_WINAPI int32_t shim__fseeki64(w32_ptr stream, int64_t off, int32_t whence)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);

    if (!fp)
        return -1;
#if defined(_WIN32)
    return _fseeki64(fp, off, whence) == 0 ? 0 : -1;
#else
    return fseeko(fp, (off_t)off, whence) == 0 ? 0 : -1;
#endif
}

KIMI_WINAPI int64_t shim__ftelli64(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);

    if (!fp)
        return -1;
#if defined(_WIN32)
    return _ftelli64(fp);
#else
    return (int64_t)ftello(fp);
#endif
}

KIMI_WINAPI void shim_rewind(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);
    kimi_file *f = stream_lookup(c, stream);

    if (fp)
        rewind(fp);
    if (f) {
        f->eof = 0;
        f->err = 0;
    }
}

KIMI_WINAPI w32_bool shim_feof(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return 0;
    return (w32_bool)(f->eof || (f->fp && feof(f->fp)));
}

KIMI_WINAPI w32_bool shim_ferror(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return 0;
    return (w32_bool)(f->err || (f->fp && ferror(f->fp)));
}

KIMI_WINAPI void shim_clearerr(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return;
    f->eof = 0;
    f->err = 0;
    if (f->fp)
        clearerr(f->fp);
}

KIMI_WINAPI int32_t shim_setvbuf(w32_ptr stream, char *buf, int32_t mode, w32_size size)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);
    int host_mode;

    (void)buf;
    if (!fp)
        return -1;
    switch (mode) {
    case 0:
        host_mode = _IOFBF;
        break;
    case 1:
        host_mode = _IOLBF;
        break;
    default:
        host_mode = _IONBF;
        break;
    }
    return setvbuf(fp, NULL, host_mode, (size_t)size) == 0 ? 0 : -1;
}

KIMI_WINAPI void shim_setbuf(w32_ptr stream, char *buf)
{
    kimi_w32_ctx *c = CX();
    FILE *fp = kimi_stream_fp(c, stream);

    (void)buf;
    if (fp)
        setvbuf(fp, NULL, buf ? _IOFBF : _IONBF, 4096);
}

KIMI_WINAPI int32_t shim__fileno(w32_ptr stream)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f = stream_lookup(c, stream);

    if (!f)
        return -1;
    return f->fd;
}

KIMI_WINAPI int32_t shim__setmode(int32_t fd, int32_t mode)
{
    (void)fd;
    return 0x4000 | (mode & 0x8000 ? 0x8000 : 0); /* _O_TEXT | _O_BINARY */
}

KIMI_WINAPI int32_t shim__isatty(int32_t fd)
{
    return (fd >= 0 && fd <= 2) ? 1 : 0;
}

KIMI_WINAPI w32_intptr shim__get_osfhandle(int32_t fd)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    if (!c)
        return -1;
    if (fd >= 0 && fd <= 2)
        return (w32_intptr)(intptr_t)(-10 - fd);
    for (f = c->files; f; f = f->next) {
        if (f->magic == KIMI_FILE_MAGIC && f->fd == fd)
            return (w32_intptr)(intptr_t)f;
    }
    return -1;
}

KIMI_WINAPI int32_t shim__commit(int32_t fd)
{
    kimi_w32_ctx *c = CX();
    kimi_file *f;

    if (!c)
        return -1;
    if (fd >= 0 && fd <= 2)
        return (fflush(c->out) == 0) ? 0 : -1;
    for (f = c->files; f; f = f->next) {
        if (f->magic == KIMI_FILE_MAGIC && f->fd == fd) {
            fflush(kimi_stream_fp(c, (w32_ptr)f));
            return 0;
        }
    }
    return -1;
}

KIMI_WINAPI int32_t shim_remove(const char *path)
{
    char host[1024];

    if (!path || kimi_cstr_max(path, sizeof(host)) == (size_t)-1)
        return -1;
    kimi_host_path(path, host, sizeof(host));
    return unlink(host) == 0 ? 0 : -1;
}

KIMI_WINAPI int32_t shim_rename(const char *from, const char *to)
{
    char hf[1024], ht[1024];

    if (!from || !to)
        return -1;
    if (kimi_cstr_max(from, sizeof(hf)) == (size_t)-1 ||
        kimi_cstr_max(to, sizeof(ht)) == (size_t)-1)
        return -1;
    kimi_host_path(from, hf, sizeof(hf));
    kimi_host_path(to, ht, sizeof(ht));
    return rename(hf, ht) == 0 ? 0 : -1;
}

KIMI_WINAPI char *shim_tmpnam(char *buf)
{
    static char fallback[64];
    static int counter;
    char *dst = buf ? buf : fallback;

    snprintf(dst, 64, "/tmp/kimi%05d.tmp", ++counter);
    return dst;
}

KIMI_WINAPI void shim_perror(const char *s)
{
    kimi_w32_ctx *c = CX();
    w32_ptr out;
    size_t n;

    if (!c)
        return;
    out = std_stream(c, 2);
    if (s && *s) {
        n = kimi_cstr_max(s, 4096);
        if (n != (size_t)-1) {
            kimi_stream_write(c, out, s, n);
            kimi_stream_write(c, out, ": ", 2);
        }
    }
    {
        const char *m = strerror(errno);

        kimi_stream_write(c, out, m, strlen(m));
        kimi_stream_write(c, out, "\n", 1);
    }
}

/* ------------------------------------------------------- CRT startup */

static void *g_atexit[32];
static int g_natexit;

static void run_atexit(void)
{
    while (g_natexit > 0) {
        void *fn = g_atexit[--g_natexit];
        void(KIMI_WINAPI *f)(void) = NULL;

        memcpy(&f, &fn, sizeof(f));
        if (f)
            f();
    }
}

KIMI_WINAPI int32_t shim___getmainargs(int32_t *argc, char ***argv, char ***envp,
                                       int32_t wildcard, void *startinfo)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    char **av = NULL, **ev = NULL;

    (void)wildcard;
    (void)startinfo;
    if (!c)
        return -1;
    if (kimi_guest_args(c, &n, &av, &ev) != 0)
        return -1;
    if (argc) {
        if (!kimi_ptr_ok((const void *)(uintptr_t)argc, 4))
            return -1;
        *argc = (int32_t)n;
    }
    if (argv)
        *argv = av;
    if (envp)
        *envp = ev;
    return 0;
}

KIMI_WINAPI int32_t shim___wgetmainargs(int32_t *argc, uint16_t ***argv, uint16_t ***envp,
                                        int32_t wildcard, void *startinfo)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    uint16_t **av = NULL, **ev = NULL;

    (void)wildcard;
    (void)startinfo;
    if (!c)
        return -1;
    if (kimi_guest_wargs(c, &n, &av, &ev) != 0)
        return -1;
    if (argc) {
        if (!kimi_ptr_ok((const void *)(uintptr_t)argc, 4))
            return -1;
        *argc = (int32_t)n;
    }
    if (argv)
        *argv = av;
    if (envp)
        *envp = ev;
    return 0;
}

KIMI_WINAPI void shim__initterm(void *start, void *end)
{
    void **p = (void **)start;

    if (!start || !end || (uintptr_t)end < (uintptr_t)start)
        return;
    for (; (uintptr_t)p < (uintptr_t)end; p++) {
        void *fn = *p;
        void(KIMI_WINAPI *f)(void) = NULL;

        if (!fn)
            continue;
        memcpy(&f, &fn, sizeof(f));
        if (f)
            f();
    }
}

KIMI_WINAPI int32_t shim__initterm_e(void *start, void *end)
{
    shim__initterm(start, end);
    return 0;
}

KIMI_WINAPI void shim__cexit(void)
{
    kimi_w32_ctx *c = CX();

    if (c && c->out)
        fflush(c->out);
    kimi_ucrt_atexit_all();
    run_atexit();
}

KIMI_WINAPI void shim__exit(int32_t code)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        _exit(code);
    if (c->out)
        fflush(c->out);
    kimi_exit_guest(c, (uint32_t)code);
}

KIMI_WINAPI void shim_exit(int32_t code)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        _exit(code);
    if (c->out)
        fflush(c->out);
    kimi_ucrt_atexit_all();
    run_atexit();
    kimi_exit_guest(c, (uint32_t)code);
}

KIMI_WINAPI void *shim__onexit(void *fn)
{
    if (g_natexit < (int)(sizeof(g_atexit) / sizeof(g_atexit[0])))
        g_atexit[g_natexit++] = fn;
    return fn;
}

KIMI_WINAPI int32_t shim_atexit(void *fn)
{
    shim__onexit(fn);
    return 0;
}

KIMI_WINAPI void shim_abort(void)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        _exit(3);
    if (c->out)
        fflush(c->out);
    kimi_exit_guest(c, 3);
}

KIMI_WINAPI void shim___set_app_type(int32_t type)
{
    (void)type;
}

KIMI_WINAPI void shim__set_app_type(int32_t type)
{
    (void)type;
}

KIMI_WINAPI void shim___setusermatherr(void *fn)
{
    (void)fn;
}

KIMI_WINAPI int32_t shim__configthreadlocale(int32_t type)
{
    (void)type;
    return 0;
}

static int32_t g_fmode;
static int32_t g_commode;
static w32_dword g_controlfp = 0x0008001Fu;

/* Data symbols the guest imports from msvcrt.  A data import is resolved to
 * the address of storage, so these must stay non-static and are referenced
 * from the shim table by address rather than by function pointer. */
int32_t kimi_w32_fmode = 0x4000;  /* O_TEXT, the msvcrt default */
int32_t kimi_w32_commode;
char ***kimi_w32_initenv;

KIMI_WINAPI int32_t shim__set_fmode(int32_t mode)
{
    g_fmode = mode;
    kimi_w32_fmode = mode;
    return 0;
}

KIMI_WINAPI int32_t shim__get_fmode(int32_t *mode)
{
    if (mode)
        *mode = g_fmode;
    return 0;
}

KIMI_WINAPI int32_t *shim___p__fmode(void)
{
    return &g_fmode;
}

KIMI_WINAPI int32_t *shim___p__commode(void)
{
    return &g_commode;
}

/* ---- msvcrt: data symbols, locale, locks, signal ---- */

/* struct lconv as msvcrt lays it out on x86_64: nine char pointers followed by
 * eight int8 fields, then the wide variants used by modern UCRT headers. */
struct kimi_lconv {
    char *decimal_point;
    char *thousands_sep;
    char *grouping;
    char *int_curr_symbol;
    char *currency_symbol;
    char *mon_decimal_point;
    char *mon_thousands_sep;
    char *mon_grouping;
    char *positive_sign;
    char *negative_sign;
    char int_frac_digits;
    char frac_digits;
    char p_cs_precedes;
    char p_sep_by_space;
    char n_cs_precedes;
    char n_sep_by_space;
    char p_sign_posn;
    char n_sign_posn;
    uint16_t *_W_decimal_point;
    uint16_t *_W_thousands_sep;
    uint16_t *_W_int_curr_symbol;
    uint16_t *_W_currency_symbol;
    uint16_t *_W_mon_decimal_point;
    uint16_t *_W_mon_thousands_sep;
    uint16_t *_W_positive_sign;
    uint16_t *_W_negative_sign;
};

static struct kimi_lconv g_lconv = {
    ".", "", "", "USD ", "$", "", "", "", "", "",
    127, 127, 1, 0, 1, 0, 1, 1,
    (uint16_t *)L".", (uint16_t *)L"", (uint16_t *)L"USD ", (uint16_t *)L"$",
    (uint16_t *)L"", (uint16_t *)L"", (uint16_t *)L"", (uint16_t *)L"",
};

KIMI_WINAPI void *shim_localeconv(void)
{
    return &g_lconv;
}

KIMI_WINAPI w32_dword shim____lc_codepage_func(void)
{
    return 65001; /* the guest sees UTF-8 everywhere */
}

KIMI_WINAPI w32_dword shim____mb_cur_max_func(void)
{
    return 1; /* narrow strings are byte strings for the guest */
}

KIMI_WINAPI void shim__lock(void *p)
{
    (void)p;
}

KIMI_WINAPI void shim__unlock(void *p)
{
    (void)p;
}

KIMI_WINAPI w32_long shim_signal(w32_dword sig, void *handler)
{
    /* Signals raised by the guest itself are rare; record the request and
     * report the previous handler as the default. */
    static void *handlers[32];

    if (sig < 32) {
        void *old = handlers[sig];

        handlers[sig] = handler;
        return (w32_long)(w32_intptr)old;
    }
    return 0;
}

KIMI_WINAPI w32_long shim_raise(w32_dword sig)
{
    /* The only signal a console fixture is likely to raise is SIGABRT. */
    if (sig == 22)
        shim_abort();
    return 0;
}

/* SEH personality routine: the guest runs without Windows exceptions, so tell
 * the unwinder to keep searching. */
KIMI_WINAPI w32_long shim___C_specific_handler(void *info, w32_dword code,
                                               void *est, void *ctx)
{
    (void)info;
    (void)code;
    (void)est;
    (void)ctx;
    return 1; /* ExceptionContinueSearch */
}

KIMI_WINAPI w32_long shim___CxxFrameHandler3(void *info, w32_dword code, void *est, void *ctx)
{
    (void)info;
    (void)code;
    (void)est;
    (void)ctx;
    return 1;
}

/* ---- msvcrt: byte/string helpers ----
 *
 * MinGW objects import these from msvcrt rather than inlining them when the
 * compiler decides a call is cheaper, so the shim needs its own copies. */

KIMI_WINAPI void *shim_memcpy(void *dst, const void *src, w32_size n)
{
    return memcpy(dst, src, n);
}

KIMI_WINAPI void *shim_memmove(void *dst, const void *src, w32_size n)
{
    return memmove(dst, src, n);
}

KIMI_WINAPI void *shim_memset(void *dst, int32_t v, w32_size n)
{
    return memset(dst, v, n);
}

KIMI_WINAPI int32_t shim_memcmp(const void *a, const void *b, w32_size n)
{
    return memcmp(a, b, n);
}

KIMI_WINAPI w32_size shim_strlen(const char *s)
{
    return s ? (w32_size)strlen(s) : 0;
}

KIMI_WINAPI w32_size shim_wcslen(const uint16_t *s)
{
    w32_size n = 0;

    if (!s)
        return 0;
    while (s[n])
        n++;
    return n;
}

KIMI_WINAPI int32_t shim_strcmp(const char *a, const char *b)
{
    return strcmp(a, b);
}

KIMI_WINAPI int32_t shim_strncmp(const char *a, const char *b, w32_size n)
{
    return strncmp(a, b, n);
}

KIMI_WINAPI char *shim_strcpy(char *dst, const char *src)
{
    return strcpy(dst, src);
}

KIMI_WINAPI char *shim_strncpy(char *dst, const char *src, w32_size n)
{
    return strncpy(dst, src, n);
}

KIMI_WINAPI char *shim_strcat(char *dst, const char *src)
{
    return strcat(dst, src);
}

KIMI_WINAPI char *shim_strchr(const char *s, int32_t ch)
{
    return (char *)strchr(s, ch);
}

KIMI_WINAPI char *shim_strrchr(const char *s, int32_t ch)
{
    return (char *)strrchr(s, ch);
}

KIMI_WINAPI char *shim_strstr(const char *hay, const char *needle)
{
    return (char *)strstr(hay, needle);
}

KIMI_WINAPI char *shim_strdup(const char *s)
{
    return shim__strdup(s);
}

KIMI_WINAPI char *shim_strerror(int32_t err)
{
    static char buf[64];

    switch (err) {
    case 0: return "No error";
    case 2: return "No such file or directory";
    case 13: return "Permission denied";
    case 22: return "Invalid argument";
    default:
        snprintf(buf, sizeof(buf), "Unknown error %d", (int)err);
        return buf;
    }
}

KIMI_WINAPI int32_t shim_atoi(const char *s)
{
    return s ? atoi(s) : 0;
}

KIMI_WINAPI w32_long shim_atol(const char *s)
{
    return s ? (w32_long)atol(s) : 0;
}

KIMI_WINAPI int64_t shim__atoi64(const char *s)
{
    return s ? (int64_t)atoll(s) : 0;
}

KIMI_WINAPI double shim_atof(const char *s)
{
    return s ? atof(s) : 0.0;
}

KIMI_WINAPI int32_t shim_toupper(int32_t ch)
{
    return (ch >= 'a' && ch <= 'z') ? ch - 'a' + 'A' : ch;
}

KIMI_WINAPI int32_t shim_tolower(int32_t ch)
{
    return (ch >= 'A' && ch <= 'Z') ? ch - 'A' + 'a' : ch;
}

KIMI_WINAPI void shim__amsg_exit(int32_t code)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        _exit(code);
    kimi_exit_guest(c, (uint32_t)code);
}

KIMI_WINAPI w32_dword shim__controlfp(w32_dword newval, w32_dword mask)
{
    if (mask)
        g_controlfp = (g_controlfp & ~mask) | (newval & mask);
    return g_controlfp;
}

KIMI_WINAPI int32_t shim__controlfp_s(w32_dword *current, w32_dword newval, w32_dword mask)
{
    if (mask)
        g_controlfp = (g_controlfp & ~mask) | (newval & mask);
    if (current)
        *current = g_controlfp;
    return 0;
}

KIMI_WINAPI int32_t shim___control87_2(w32_dword newval, w32_dword mask,
                                       w32_dword *x87, w32_dword *sse2)
{
    if (mask)
        g_controlfp = (g_controlfp & ~mask) | (newval & mask);
    if (x87)
        *x87 = g_controlfp;
    if (sse2)
        *sse2 = g_controlfp;
    return 0;
}

static __thread int g_errno_guest;

int *kimi_guest_errno(void)
{
    return &g_errno_guest;
}

KIMI_WINAPI int32_t *shim__errno(void)
{
    return &g_errno_guest;
}

static int32_t *g_guest_argc;
static char ***g_guest_argv;
static uint16_t ***g_guest_wargv;

KIMI_WINAPI int32_t *shim___p___argc(void)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    char **av = NULL, **ev = NULL;

    if (!c)
        return NULL;
    if (!g_guest_argc)
        g_guest_argc = (int32_t *)kimi_guest_alloc(c, 4, 4);
    if (!g_guest_argc)
        return NULL;
    if (kimi_guest_args(c, &n, &av, &ev) != 0)
        return NULL;
    *g_guest_argc = (int32_t)n;
    return g_guest_argc;
}

KIMI_WINAPI char ***shim___p___argv(void)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    char **av = NULL, **ev = NULL;

    if (!c)
        return NULL;
    if (!g_guest_argv)
        g_guest_argv = (char ***)kimi_guest_alloc(c, sizeof(char **), 8);
    if (!g_guest_argv)
        return NULL;
    if (kimi_guest_args(c, &n, &av, &ev) != 0)
        return NULL;
    *g_guest_argv = av;
    return g_guest_argv;
}

KIMI_WINAPI uint16_t ***shim___p___wargv(void)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    uint16_t **av = NULL, **ev = NULL;

    if (!c)
        return NULL;
    if (!g_guest_wargv)
        g_guest_wargv = (uint16_t ***)kimi_guest_alloc(c, sizeof(uint16_t **), 8);
    if (!g_guest_wargv)
        return NULL;
    if (kimi_guest_wargs(c, &n, &av, &ev) != 0)
        return NULL;
    *g_guest_wargv = av;
    return g_guest_wargv;
}

KIMI_WINAPI char **shim__get_initial_narrow_environment(void)
{
    kimi_w32_ctx *c = CX();
    int n = 0;
    char **av = NULL, **ev = NULL;

    if (!c || kimi_guest_args(c, &n, &av, &ev) != 0)
        return NULL;
    return ev;
}

KIMI_WINAPI int32_t shim__initialize_narrow_environment(void)
{
    return 0;
}

KIMI_WINAPI int32_t shim__crt_atexit(void *fn)
{
    return kimi_onexit_register(NULL, fn);
}

KIMI_WINAPI int32_t shim__crt_at_quick_exit(void *fn)
{
    if (fn && g_natexit < (int)(sizeof(g_atexit) / sizeof(g_atexit[0])))
        g_atexit[g_natexit++] = fn;
    return 0;
}

/* ---------------------------------------------------- heap / strings */

KIMI_WINAPI void *shim_malloc(w32_size size)
{
    return kimi_heap_alloc((size_t)size, 16);
}

KIMI_WINAPI void *shim_calloc(w32_size count, w32_size size)
{
    size_t total = (size_t)count * (size_t)size;
    void *p;

    if (count && total / (size_t)count != (size_t)size)
        return NULL;
    p = kimi_heap_alloc(total, 16);
    if (p)
        memset(p, 0, total);
    return p;
}

KIMI_WINAPI void *shim_realloc(void *ptr, w32_size size)
{
    return kimi_heap_realloc(ptr, (size_t)size);
}

KIMI_WINAPI void shim_free(void *ptr)
{
    kimi_heap_free(ptr);
}

KIMI_WINAPI void *shim__aligned_malloc(w32_size size, w32_size align)
{
    return kimi_heap_alloc((size_t)size, (size_t)align);
}

KIMI_WINAPI void shim__aligned_free(void *ptr)
{
    kimi_heap_free(ptr);
}

KIMI_WINAPI char *shim_getenv(const char *name)
{
    if (!name)
        return NULL;
    return kimi_env_get(name);
}

KIMI_WINAPI int32_t shim__putenv(const char *kv)
{
    if (!kv)
        return -1;
    return kimi_env_put(kv);
}

KIMI_WINAPI char *shim__strdup(const char *s)
{
    size_t n;
    char *p;

    if (!s)
        return NULL;
    n = strlen(s) + 1;
    p = (char *)kimi_heap_alloc(n, 16);
    if (p)
        memcpy(p, s, n);
    return p;
}

KIMI_WINAPI int64_t shim_time(int64_t *out)
{
    int64_t t = (int64_t)time(NULL);

    if (out && kimi_ptr_ok((const void *)(uintptr_t)out, 8))
        *out = t;
    return t;
}

KIMI_WINAPI int64_t shim__time64(int64_t *out)
{
    return shim_time(out);
}

KIMI_WINAPI w32_long shim_clock(void)
{
    kimi_w32_ctx *c = CX();
    uint64_t now, start;
    uint64_t ms;

    if (!c)
        return (w32_long)clock();
    now = kimi_now_ns();
    start = c->start_ms ? c->start_ms * 1000000ull : now;
    ms = (now - start) / 1000000ull;
    return (w32_long)ms;
}

KIMI_WINAPI int32_t shim__getpid(void)
{
    return (int32_t)getpid();
}

KIMI_WINAPI void shim__sleep(w32_dword seconds)
{
    sleep((unsigned)seconds);
}

typedef struct {
    void *fn;
    void *arg;
} kimi_begin_pack;

static w32_dword KIMI_WINAPI begin_trampoline(void *pack_arg)
{
    kimi_begin_pack *pack = (kimi_begin_pack *)pack_arg;
    w32_dword rc = 0;
    uintptr_t fn = (uintptr_t)pack->fn;
    void *arg = pack->arg;

    kimi_heap_free(pack);
    if (fn)
        rc = ((w32_dword(KIMI_WINAPI *)(void *))fn)(arg);
    return rc;
}

KIMI_WINAPI w32_intptr shim__beginthreadex(void *sa, w32_dword stack, void *start,
                                           void *arg, w32_dword flags, w32_dword *tid)
{
    kimi_begin_pack *pack;
    w32_handle h;
    w32_dword tid_out = 0;

    (void)sa;
    pack = (kimi_begin_pack *)kimi_heap_alloc(sizeof(*pack), 8);
    if (!pack)
        return 0;
    pack->fn = start;
    pack->arg = arg;
    h = shim_CreateThread(NULL, stack, begin_trampoline, pack, flags, &tid_out);
    if (!h) {
        kimi_heap_free(pack);
        return 0;
    }
    if (tid)
        *tid = tid_out;
    return (w32_intptr)h;
}

KIMI_WINAPI void shim__endthreadex(w32_dword code)
{
    shim_ExitThread(code);
}

KIMI_WINAPI w32_intptr shim__beginthread(void *start, w32_dword stack, void *arg)
{
    return shim__beginthreadex(NULL, stack, start, arg, 0, NULL);
}

KIMI_WINAPI void shim__endthread(void)
{
    shim_ExitThread(0);
}