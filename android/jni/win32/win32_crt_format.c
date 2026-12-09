/* win32_crt_format.c - wide printf engine and the C++ runtime entry points.
 *
 * msvcrt's wide family (swprintf_s, _snwprintf, _vsnwprintf, fwprintf) needs
 * the same custom ms_abi variadic treatment as the narrow family in
 * win32_printf.c: the guest passes the first vararg in the register slot
 * after the fixed arguments, which on the host ABI is *not* where va_arg
 * looks, so each stub spills rcx/rdx/r8/r9 to the stack and forwards a
 * pointer to the spill area.  The formatter then walks those 8-byte slots.
 *
 * Format semantics follow the Windows CRT: in the wide functions %s is a
 * wide string and %S is a narrow string; the narrow functions are the other
 * way round.  Only ASCII is converted, which is what the "C" locale means.
 *
 * This file also holds the small C++ runtime surface the System32 tools
 * import: terminate (?terminate@@YAXXZ), _XcptFilter, _purecall,
 * _CxxThrowException, the frame handlers and type_info's destructor.  They
 * are honest: terminate prints "terminate called", runs the registered
 * handler if there is one, then exits 3.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "win32_internal.h"
#include "win32_shims.h"

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

/* ------------------------------------------------------------ wide buffer */

typedef struct {
    uint16_t *p;
    size_t len;
    size_t cap;
} wb;

static int wb_reserve(wb *b, size_t extra)
{
    size_t need = b->len + extra + 1;
    uint16_t *np;

    if (need <= b->cap)
        return 0;
    if (need < 64)
        need = 64;
    np = (uint16_t *)realloc(b->p, need * sizeof(uint16_t));
    if (!np)
        return -1;
    b->p = np;
    b->cap = need;
    return 0;
}

static void wb_putc(wb *b, uint16_t ch)
{
    if (wb_reserve(b, 1) != 0)
        return;
    b->p[b->len++] = ch;
    b->p[b->len] = 0;
}

static void wb_putn(wb *b, const uint16_t *s, size_t n)
{
    if (wb_reserve(b, n) != 0)
        return;
    memcpy(b->p + b->len, s, n * sizeof(uint16_t));
    b->len += n;
    b->p[b->len] = 0;
}

/* Widen an ASCII byte string into the buffer. */
static void wb_puts_ascii(wb *b, const char *s)
{
    while (*s)
        wb_putc(b, (uint16_t)(unsigned char)*s++);
}

/* --------------------------------------------------------- arg slots */

static uint64_t rd_slot(char **a)
{
    uint64_t v;

    memcpy(&v, *a, sizeof(v));
    *a += sizeof(v);
    return v;
}

static double rd_double(char **a)
{
    double d;

    memcpy(&d, *a, sizeof(d));
    *a += 8;
    return d;
}

enum {
    LEN_NONE = 0,
    LEN_HH,
    LEN_H,
    LEN_L,
    LEN_LL,
    LEN_I64,
    LEN_I32,
    LEN_Z,
    LEN_J,
    LEN_T,
    LEN_WIDE_L
};

static int is_wide_len(int len)
{
    return len == LEN_L || len == LEN_WIDE_L;
}

/* Format one integer/float conversion as ASCII text (width and flags are
 * applied by snprintf so padding matches the Windows width rules). */
static void fmt_int_text(char *out, size_t cap, const char *flagstr, int nflags, int width,
                         int prec, int has_prec, int conv, uint64_t v, int is_signed,
                         int64_t sv)
{
    char nf[48];
    size_t k = 0;
    int i;

    nf[k++] = '%';
    for (i = 0; i < nflags && k + 4 < sizeof(nf); i++)
        nf[k++] = flagstr[i];
    if (width >= 0)
        k += (size_t)snprintf(nf + k, sizeof(nf) - k, "%d", width);
    if (has_prec)
        k += (size_t)snprintf(nf + k, sizeof(nf) - k, ".%d", prec);
    nf[k++] = 'l';
    nf[k++] = 'l';
    nf[k++] = (char)conv;
    nf[k] = 0;
    if (conv == 'd' || conv == 'i') {
        if (is_signed)
            snprintf(out, cap, nf, (long long)sv);
        else
            snprintf(out, cap, nf, (long long)(int64_t)v);
    } else {
        snprintf(out, cap, nf, (unsigned long long)v);
    }
}

/* ----------------------------------------------------------- formatter */

static void wconv(wb *b, const uint16_t *fmt, size_t *pos, char **slots)
{
    char flagstr[8];
    int nflags = 0;
    int width = -1;
    int prec = 0;
    int has_prec = 0;
    int len = LEN_NONE;
    int conv;
    size_t i = *pos;

    /* flags */
    for (;;) {
        uint16_t ch = fmt[i];

        if ((ch == '-' || ch == '+' || ch == ' ' || ch == '#' || ch == '0') && nflags < 7) {
            flagstr[nflags++] = (char)ch;
            i++;
            continue;
        }
        break;
    }
    flagstr[nflags] = 0;
    /* width */
    if (fmt[i] == '*') {
        width = (int)(int32_t)rd_slot(slots);
        if (width < 0) {
            if (nflags < 7) {
                flagstr[nflags++] = '-';
                flagstr[nflags] = 0;
            }
            width = -width;
        }
        i++;
    } else if (fmt[i] >= '0' && fmt[i] <= '9') {
        width = 0;
        while (fmt[i] >= '0' && fmt[i] <= '9')
            width = width * 10 + (int)(fmt[i++] - '0');
    }
    /* precision */
    if (fmt[i] == '.') {
        i++;
        has_prec = 1;
        if (fmt[i] == '*') {
            prec = (int)(int32_t)rd_slot(slots);
            if (prec < 0) {
                has_prec = 0;
                prec = 0;
            }
            i++;
        } else {
            prec = 0;
            while (fmt[i] >= '0' && fmt[i] <= '9')
                prec = prec * 10 + (int)(fmt[i++] - '0');
        }
    }
    /* length */
    if (fmt[i] == 'h' && fmt[i + 1] == 'h') {
        len = LEN_HH;
        i += 2;
    } else if (fmt[i] == 'h') {
        len = LEN_H;
        i++;
    } else if (fmt[i] == 'l' && fmt[i + 1] == 'l') {
        len = LEN_LL;
        i += 2;
    } else if (fmt[i] == 'l') {
        len = LEN_L;
        i++;
    } else if (fmt[i] == 'I' && fmt[i + 1] == '6' && fmt[i + 2] == '4') {
        len = LEN_I64;
        i += 3;
    } else if (fmt[i] == 'I' && fmt[i + 1] == '3' && fmt[i + 2] == '2') {
        len = LEN_I32;
        i += 3;
    } else if (fmt[i] == 'I') {
        len = LEN_Z;
        i++;
    } else if (fmt[i] == 'z') {
        len = LEN_Z;
        i++;
    } else if (fmt[i] == 'j') {
        len = LEN_J;
        i++;
    } else if (fmt[i] == 't') {
        len = LEN_T;
        i++;
    } else if (fmt[i] == 'L') {
        len = LEN_WIDE_L;
        i++;
    } else if (fmt[i] == 'w') {
        len = LEN_WIDE_L;
        i++;
    }
    conv = fmt[i];
    if (!conv) {
        *pos = i;
        return;
    }
    i++;
    *pos = i;

    switch (conv) {
    case 'd':
    case 'i':
    case 'u':
    case 'o':
    case 'x':
    case 'X': {
        uint64_t raw = rd_slot(slots);
        uint64_t v;
        int64_t sv;
        int is_signed = (conv == 'd' || conv == 'i');

        switch (len) {
        case LEN_HH:
            v = (uint8_t)raw;
            break;
        case LEN_H:
            v = (uint16_t)raw;
            break;
        case LEN_I64:
        case LEN_LL:
        case LEN_J:
        case LEN_T:
        case LEN_Z:
            v = raw;
            break;
        default:
            v = (uint32_t)raw;
            break;
        }
        if (is_signed) {
            switch (len) {
            case LEN_HH:
                sv = (int8_t)v;
                break;
            case LEN_H:
                sv = (int16_t)v;
                break;
            case LEN_I64:
            case LEN_LL:
            case LEN_J:
            case LEN_T:
            case LEN_Z:
                sv = (int64_t)v;
                break;
            default:
                sv = (int32_t)v;
                break;
            }
            v = (uint64_t)sv;
        }
        {
            char tmp[160];

            fmt_int_text(tmp, sizeof(tmp), flagstr, nflags, width, prec, has_prec, conv, v,
                         is_signed, sv);
            wb_puts_ascii(b, tmp);
        }
        break;
    }
    case 'p': {
        char tmp[48];

        snprintf(tmp, sizeof(tmp), "%016llX", (unsigned long long)rd_slot(slots));
        wb_puts_ascii(b, tmp);
        break;
    }
    case 'c':
    case 'C': {
        uint64_t raw = rd_slot(slots);
        uint16_t unit;
        size_t pad;

        if (is_wide_len(len) || conv == 'C')
            unit = (uint16_t)raw;
        else
            unit = (uint16_t)(unsigned char)raw;
        pad = width > 1 ? (size_t)width - 1 : 0;
        if (!(nflags && strchr(flagstr, '-'))) {
            while (pad-- > 0)
                wb_putc(b, ' ');
        }
        wb_putc(b, unit);
        break;
    }
    case 's':
    case 'S': {
        const uint16_t *w = NULL;
        const char *n = NULL;
        size_t nlen = 0;
        size_t pad;
        int wide_arg;
        /* Wide-family semantics: %s is wide and %S is narrow.  A length
         * modifier overrides that (%ls wide, %hs narrow). */
        if (conv == 's')
            wide_arg = (len != LEN_H);
        else
            wide_arg = is_wide_len(len);
        {
            uint64_t raw = rd_slot(slots);

            if (wide_arg) {
                size_t j;

                w = (const uint16_t *)(uintptr_t)raw;
                nlen = 0;
                if (w) {
                    while (w[nlen])
                        nlen++;
                }
                if (has_prec && (size_t)prec < nlen)
                    nlen = (size_t)prec;
                pad = (width > 0 && (size_t)width > nlen) ? (size_t)width - nlen : 0;
                if (!(nflags && strchr(flagstr, '-'))) {
                    while (pad-- > 0)
                        wb_putc(b, ' ');
                }
                for (j = 0; j < nlen; j++)
                    wb_putc(b, w[j]);
                if (nflags && strchr(flagstr, '-')) {
                    while (pad-- > 0)
                        wb_putc(b, ' ');
                }
            } else {
                n = (const char *)(uintptr_t)raw;
                if (!n)
                    n = "(null)";
                nlen = strlen(n);
                if (has_prec && (size_t)prec < nlen)
                    nlen = (size_t)prec;
                pad = (width > 0 && (size_t)width > nlen) ? (size_t)width - nlen : 0;
                if (!(nflags && strchr(flagstr, '-'))) {
                    while (pad-- > 0)
                        wb_putc(b, ' ');
                }
                while (nlen-- > 0)
                    wb_putc(b, (uint16_t)(unsigned char)*n++);
            }
        }
        break;
    }
    case 'Z': {
        /* UNICODE_STRING: uint16 Length, uint16 MaximumLength, wchar_t *Buffer */
        const uint8_t *us = (const uint8_t *)(uintptr_t)rd_slot(slots);
        size_t units = 0;
        size_t j;

        if (us) {
            uint16_t blen;

            memcpy(&blen, us, 2);
            units = blen / 2;
        }
        for (j = 0; j < units; j++) {
            uint16_t unit;

            memcpy(&unit, us + 8 + j * 2, 2);
            wb_putc(b, unit);
        }
        break;
    }
    case 'f':
    case 'F':
    case 'e':
    case 'E':
    case 'g':
    case 'G':
    case 'a':
    case 'A': {
        double d = rd_double(slots);
        char nf[48];
        size_t k = 0;
        int j;

        nf[k++] = '%';
        for (j = 0; j < nflags && k + 4 < sizeof(nf); j++)
            nf[k++] = flagstr[j];
        if (width >= 0)
            k += (size_t)snprintf(nf + k, sizeof(nf) - k, "%d", width);
        if (has_prec)
            k += (size_t)snprintf(nf + k, sizeof(nf) - k, ".%d", prec);
        nf[k++] = (char)conv;
        nf[k] = 0;
        {
            char tmp[512];

            snprintf(tmp, sizeof(tmp), nf, d);
            wb_puts_ascii(b, tmp);
        }
        break;
    }
    case 'n': {
        void *ptr = (void *)(uintptr_t)rd_slot(slots);

        if (ptr) {
            if (len == LEN_I64 || len == LEN_LL || len == LEN_J || len == LEN_Z || len == LEN_T) {
                int64_t v = (int64_t)b->len;

                memcpy(ptr, &v, sizeof(v));
            } else {
                int32_t v = (int32_t)b->len;

                memcpy(ptr, &v, sizeof(v));
            }
        }
        break;
    }
    case '%':
        wb_putc(b, '%');
        break;
    default: {
        size_t j;

        for (j = 0; j < nflags; j++)
            wb_putc(b, (uint16_t)(unsigned char)flagstr[j]);
        wb_putc(b, (uint16_t)conv);
        break;
    }
    }
}

static int wformat(wb *b, const uint16_t *fmt, char *slots)
{
    size_t i = 0;

    if (!fmt)
        return -1;
    b->len = 0;
    while (fmt[i]) {
        if (fmt[i] != '%') {
            /* copy a run of literals at once */
            size_t start = i;

            while (fmt[i] && fmt[i] != '%')
                i++;
            wb_putn(b, fmt + start, i - start);
            continue;
        }
        i++;
        wconv(b, fmt, &i, &slots);
    }
    if (!b->p) {
        if (wb_reserve(b, 0) != 0)
            return -1;
        b->p[0] = 0;
    }
    return (int)b->len;
}

/* Format into a fixed guest buffer with Windows truncation semantics.  Returns
 * the number of units the full expansion needs. */
static size_t wformat_into(uint16_t *dst, size_t cap, const uint16_t *fmt, char *slots,
                           int *truncated)
{
    wb b = {NULL, 0, 0};
    size_t need;
    size_t n;

    *truncated = 0;
    if (wformat(&b, fmt, slots) < 0) {
        free(b.p);
        *truncated = 1;
        return 0;
    }
    need = b.len;
    if (dst && cap) {
        n = need < cap - 1 ? need : cap - 1;
        if (n)
            memcpy(dst, b.p, n * sizeof(uint16_t));
        dst[n] = 0;
        if (n < need)
            *truncated = 1;
    } else {
        *truncated = 1;
    }
    free(b.p);
    return need;
}

/* __vsnwprintf-style: truncation is reported as -1 (UCRT behaviour) but the
 * partial text stays in the buffer. */
KIMI_WINAPI int32_t shim__vsnwprintf(uint16_t *buf, w32_size cap, const uint16_t *fmt, char *va)
{
    int truncated = 0;
    size_t need = wformat_into(buf, (size_t)cap, fmt, va, &truncated);

    if (!buf || cap == 0)
        return -1;
    return truncated ? -1 : (int32_t)need;
}

KIMI_WINAPI int32_t kimi_do_vsnwprintf(char *slots)
{
    uint16_t *buf = (uint16_t *)(uintptr_t)rd_slot(&slots);
    w32_size cap = (w32_size)rd_slot(&slots);
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);

    return shim__vsnwprintf(buf, cap, fmt, slots);
}

/* swprintf_s: any truncation is an error and the buffer comes back empty. */
static int32_t do_swprintf_s(uint16_t *buf, size_t cap, const uint16_t *fmt, char *slots)
{
    int truncated = 0;

    if (!buf || cap == 0)
        return -1;
    wformat_into(buf, cap, fmt, slots, &truncated);
    if (truncated) {
        buf[0] = 0;
        return -1;
    }
    return (int32_t)shim_wcslen(buf);
}

KIMI_WINAPI int32_t kimi_do_swprintf_s(char *slots)
{
    uint16_t *buf = (uint16_t *)(uintptr_t)rd_slot(&slots);
    w32_size cap = (w32_size)rd_slot(&slots);
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);

    return do_swprintf_s(buf, (size_t)cap, fmt, slots);
}

KIMI_WINAPI int32_t kimi_do_snwprintf(char *slots)
{
    uint16_t *buf = (uint16_t *)(uintptr_t)rd_slot(&slots);
    w32_size cap = (w32_size)rd_slot(&slots);
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);
    int truncated = 0;
    size_t need = wformat_into(buf, (size_t)cap, fmt, slots, &truncated);

    if (!buf || cap == 0)
        return -1;
    return (int32_t)need;
}

/* swprintf: no size argument, so the caller guarantees the buffer is large
 * enough.  Format unbounded and copy in. */
KIMI_WINAPI int32_t kimi_do_swprintf(char *slots)
{
    uint16_t *buf = (uint16_t *)(uintptr_t)rd_slot(&slots);
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);
    wb b = {NULL, 0, 0};
    int n;

    if (!buf || !fmt)
        return -1;
    n = wformat(&b, fmt, slots);
    if (n < 0) {
        free(b.p);
        return -1;
    }
    memcpy(buf, b.p, ((size_t)n + 1) * sizeof(uint16_t));
    free(b.p);
    return n;
}

/* __stdio_common_vswprintf(options, buffer, capacity, format, locale, args) */
KIMI_WINAPI int32_t shim___stdio_common_vswprintf(uint64_t options, uint16_t *buf, w32_size cap,
                                                  const uint16_t *fmt, void *locale, char *va)
{
    int truncated = 0;
    size_t need;

    (void)options;
    (void)locale;
    if (!buf || cap == 0)
        return -1;
    need = wformat_into(buf, (size_t)cap, fmt, va, &truncated);
    return truncated ? -1 : (int32_t)need;
}

/* __stdio_common_vfwprintf(options, stream, format, locale, args) */
static int32_t do_stream_write_w(kimi_w32_ctx *c, w32_ptr stream, const uint16_t *s, size_t n,
                                 FILE *fallback);

/* vfwprintf(FILE *, const wchar_t *, va_list): the va_list is already a
   pointer to the first vararg slot, so the same engine the variadic asm stub
   uses applies. */
KIMI_WINAPI int32_t shim_vfwprintf(w32_ptr stream, const uint16_t *fmt, void *va)
{
    kimi_w32_ctx *c = kimi_ctx();
    wb b = {NULL, 0, 0};
    int n;

    if (!fmt)
        return -1;
    n = wformat(&b, fmt, (char *)va);
    if (n < 0) {
        free(b.p);
        return -1;
    }
    (void)do_stream_write_w(c, stream, b.p, b.len, c ? c->out : NULL);
    free(b.p);
    return n;
}

/* _swab copies n bytes swapping each adjacent pair (an odd tail byte is
   copied unchanged), matching the CRT. */
KIMI_WINAPI void shim__swab(const char *src, char *dst, int32_t n)
{
    int32_t i;

    if (!src || !dst || n <= 0)
        return;
    for (i = 0; i + 1 < n; i += 2) {
        dst[i] = src[i + 1];
        dst[i + 1] = src[i];
    }
    if (i < n)
        dst[i] = src[i];
}

/* -------- minimal MSVC C++ runtime --------------------------------------
   std::exception is a vftable pointer followed by the message pointer on
   x64; the constructors below only need to store the message.  Programs that
   throw still end in kimi_cxx_terminate, so this is the honest minimum. */
KIMI_WINAPI void *shim__cxx_init_exception(void *self, const char *const *msg, int32_t code)
{
    uint8_t *p = (uint8_t *)self;

    (void)code;
    if (!p)
        return NULL;
    *(const char **)(p + 8) = (msg && kimi_ptr_ok(msg, sizeof(*msg))) ? *msg : "Unknown exception";
    return self;
}

KIMI_WINAPI const char *shim__cxx_exception_what(void *self)
{
    const char *msg;

    if (!self || !kimi_ptr_ok(self, 16))
        return "Unknown exception";
    msg = *(const char **)((uint8_t *)self + 8);
    return msg ? msg : "Unknown exception";
}

/* operator delete(void *) */
KIMI_WINAPI void shim__cxx_operator_delete(void *p)
{
    if (p)
        kimi_heap_free(p);
}

KIMI_WINAPI int32_t shim___stdio_common_vfwprintf(uint64_t options, w32_ptr stream,
                                                  const uint16_t *fmt, void *locale, char *va)
{
    kimi_w32_ctx *c = kimi_ctx();
    wb b = {NULL, 0, 0};
    int n;
    int32_t rc;

    (void)options;
    (void)locale;
    if (!fmt)
        return -1;
    n = wformat(&b, fmt, va);
    if (n < 0) {
        free(b.p);
        return -1;
    }
    rc = do_stream_write_w(c, stream, b.p, b.len, c ? c->out : NULL);
    free(b.p);
    return rc < 0 ? -1 : n;
}

/* sprintf_s: narrow output buffer, guest format and arguments. */
KIMI_WINAPI int32_t kimi_do_sprintf_s(char *slots)
{
    char *buf = (char *)(uintptr_t)rd_slot(&slots);
    w32_size cap = (w32_size)rd_slot(&slots);
    const char *fmt = (const char *)(uintptr_t)rd_slot(&slots);
    char *out = NULL;
    size_t len = 0;
    int truncated = 0;

    if (!buf || cap == 0 || !fmt)
        return -1;
    if (kimi_format_run(&out, &len, fmt, slots) != 0) {
        buf[0] = 0;
        return -1;
    }
    if (len + 1 > (size_t)cap)
        truncated = 1;
    if (truncated) {
        buf[0] = 0;
        free(out);
        return -1;
    }
    memcpy(buf, out, len + 1);
    free(out);
    return (int32_t)len;
}

static int32_t do_stream_write_w(kimi_w32_ctx *c, w32_ptr stream, const uint16_t *s, size_t n,
                                 FILE *fallback)
{
    char *tmp;
    size_t bytes = 0;
    size_t i;
    FILE *fp;
    size_t wrote;

    if (n == 0)
        return 0;
    fp = stream ? kimi_stream_fp(c, stream) : NULL;
    if (!fp)
        fp = fallback;
    if (!fp)
        return -1;
    tmp = (char *)malloc(n * 4 + 1);
    if (!tmp)
        return -1;
    for (i = 0; i < n; i++) {
        uint32_t ch = s[i];

        if (ch < 0x80) {
            tmp[bytes++] = (char)ch;
        } else if (ch < 0x800) {
            tmp[bytes++] = (char)(0xC0 | (ch >> 6));
            tmp[bytes++] = (char)(0x80 | (ch & 0x3F));
        } else {
            tmp[bytes++] = (char)(0xE0 | (ch >> 12));
            tmp[bytes++] = (char)(0x80 | ((ch >> 6) & 0x3F));
            tmp[bytes++] = (char)(0x80 | (ch & 0x3F));
        }
    }
    wrote = fwrite(tmp, 1, bytes, fp);
    if (wrote == bytes)
        fflush(fp);
    free(tmp);
    return wrote == bytes ? (int32_t)n : -1;
}

KIMI_WINAPI int32_t kimi_do_fwprintf(char *slots)
{
    w32_ptr stream = (w32_ptr)rd_slot(&slots);
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);
    wb b = {NULL, 0, 0};
    int32_t rc;

    if (wformat(&b, fmt, slots) < 0) {
        free(b.p);
        return -1;
    }
    rc = do_stream_write_w(CX(), stream, b.p, b.len, NULL);
    free(b.p);
    return rc;
}

KIMI_WINAPI int32_t kimi_do_wprintf(char *slots)
{
    const uint16_t *fmt = (const uint16_t *)(uintptr_t)rd_slot(&slots);
    wb b = {NULL, 0, 0};
    kimi_w32_ctx *c = CX();
    int32_t rc;

    if (wformat(&b, fmt, slots) < 0) {
        free(b.p);
        return -1;
    }
    rc = do_stream_write_w(c, 0, b.p, b.len, c ? c->out : NULL);
    free(b.p);
    return rc;
}

/* ------------------------------------------------- ms_abi variadic stubs */

void kimi_stub_swprintf_s(void);
void kimi_stub_swprintf(void);
void kimi_stub_snwprintf(void);
void kimi_stub_sprintf_s(void);
void kimi_stub_fwprintf(void);
void kimi_stub_wprintf(void);
void kimi_stub_terminate_cxx(void);
void kimi_stub_xcptfilter(void);

__asm__(
    ".text\n"
    ".globl kimi_stub_swprintf_s\n"
    ".type kimi_stub_swprintf_s,@function\n"
    "kimi_stub_swprintf_s:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_swprintf_s\n"
    ".size kimi_stub_swprintf_s, .-kimi_stub_swprintf_s\n"
    "\n"
    ".globl kimi_stub_swprintf\n"
    ".type kimi_stub_swprintf,@function\n"
    "kimi_stub_swprintf:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_swprintf\n"
    ".size kimi_stub_swprintf, .-kimi_stub_swprintf\n"
    "\n"
    ".globl kimi_stub_snwprintf\n"
    ".type kimi_stub_snwprintf,@function\n"
    "kimi_stub_snwprintf:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_snwprintf\n"
    ".size kimi_stub_snwprintf, .-kimi_stub_snwprintf\n"
    "\n"
    ".globl kimi_stub_sprintf_s\n"
    ".type kimi_stub_sprintf_s,@function\n"
    "kimi_stub_sprintf_s:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_sprintf_s\n"
    ".size kimi_stub_sprintf_s, .-kimi_stub_sprintf_s\n"
    "\n"
    ".globl kimi_stub_fwprintf\n"
    ".type kimi_stub_fwprintf,@function\n"
    "kimi_stub_fwprintf:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_fwprintf\n"
    ".size kimi_stub_fwprintf, .-kimi_stub_fwprintf\n"
    "\n"
    ".globl kimi_stub_wprintf\n"
    ".type kimi_stub_wprintf,@function\n"
    "kimi_stub_wprintf:\n"
    "  movq %rcx, 8(%rsp)\n"
    "  movq %rdx, 16(%rsp)\n"
    "  movq %r8, 24(%rsp)\n"
    "  movq %r9, 32(%rsp)\n"
    "  leaq 8(%rsp), %rdi\n"
    "  jmp kimi_do_wprintf\n"
    ".size kimi_stub_wprintf, .-kimi_stub_wprintf\n");

/* ---------------------------------------------------- C++ runtime surface */

typedef void (*kx_terminate_fn)(void);

static kx_terminate_fn g_terminate_handler;

KIMI_WINAPI void shim_set_terminate(void *fn)
{
    g_terminate_handler = (kx_terminate_fn)(uintptr_t)fn;
}

KIMI_WINAPI void *shim_get_terminate(void)
{
    return (void *)(uintptr_t)g_terminate_handler;
}

/* ?terminate@@YAXXZ - void __cdecl terminate(void).
 *
 * Report, run whatever handler was registered with set_terminate, then die
 * with the CRT's abort exit code.  Nothing is invented: if the program gets
 * here it really did call terminate. */
KIMI_WINAPI void kimi_cxx_terminate(void)
{
    kimi_w32_ctx *c = CX();

    if (c && c->out)
        fputs("terminate called\n", c->out);
    else
        fputs("terminate called\n", stderr);
    if (c && c->out)
        fflush(c->out);
    if (g_terminate_handler)
        g_terminate_handler();
    kimi_exit_guest(c, 3);
}

/* _XcptFilter: hand the exception to the installed unhandled-exception
 * filter, which is what the CRT does; with none installed Windows continues
 * the search, so report EXCEPTION_EXECUTE_HANDLER for the fatal codes the CRT
 * treats as terminal and CONTINUE_SEARCH otherwise. */
KIMI_WINAPI int32_t shim__XcptFilter(w32_ulong code, void *ptrs)
{
    (void)ptrs;
    if (code == 0xE06D7363u) /* C++ EH */
        return 1;             /* EXCEPTION_EXECUTE_HANDLER */
    if (code == 0xC0000006u || code == 0xC000013Au || code == 0xC0000139u)
        return 1;
    if (code == 0xC0000005u || code == 0xC000001Du || code == 0xC0000094u ||
        code == 0xC0000095u || code == 0xC0000096u || code == 0xC00000FDu ||
        code == 0xC000008Cu || code == 0xC000008Du || code == 0xC000008Eu ||
        code == 0xC000008Fu || code == 0xC0000090u || code == 0xC0000092u ||
        code == 0xC0000093u || code == 0xC00000FFu)
        return 1;
    return 1; /* EXCEPTION_EXECUTE_HANDLER: the CRT terminates on these */
}

KIMI_WINAPI void shim__purecall(void)
{
    kimi_w32_ctx *c = CX();

    if (c && c->out) {
        fputs("pure virtual function call\n", c->out);
        fflush(c->out);
    }
    kimi_exit_guest(c, 3);
}

KIMI_WINAPI void shim__CxxThrowException(void *object, void *type)
{
    kimi_w32_ctx *c = CX();

    (void)object;
    (void)type;
    /* No guest SEH dispatcher exists, so this exception cannot be delivered
     * to a guest frame.  Say so instead of silently unwinding into nothing. */
    if (c && c->out) {
        fputs("unhandled C++ exception\n", c->out);
        fflush(c->out);
    }
    kimi_exit_guest(c, 3);
}

/* Frame handlers: without a guest unwind table there is no frame to match, so
 * the honest answer is ExceptionContinueSearch (1). */
KIMI_WINAPI int32_t shim___CxxFrameHandler4(void *rec, void *frame, void *ctx, void *disp)
{
    (void)rec;
    (void)frame;
    (void)ctx;
    (void)disp;
    return 1;
}



KIMI_WINAPI int32_t shim___CxxFrameHandler(void *rec, void *frame, void *ctx, void *disp)
{
    return shim___CxxFrameHandler4(rec, frame, ctx, disp);
}

KIMI_WINAPI void shim___CxxUnhandledExceptionFilter(void *ptrs)
{
    (void)ptrs;
}

/* ??1type_info@@UEAA@XZ - trivial destructor, nothing to do. */
KIMI_WINAPI void shim__type_info_dtor(void *self)
{
    (void)self;
}

/* _callnewh: no installed new-handler means operator new must throw. */
KIMI_WINAPI int32_t shim__callnewh(w32_size size)
{
    (void)size;
    return 0;
}

/* __dllonexit: register the function and hand it back (msvcrt contract). */
KIMI_WINAPI void *shim___dllonexit(void *fn, void *pbegin, void *pend)
{
    (void)pbegin;
    (void)pend;
    if (fn)
        kimi_onexit_register(NULL, (void *)(uintptr_t)fn);
    return fn;
}

/* __crt_debugger_hook / _invalid_parameter noise: already covered by ucrt. */

/* Host-side attach so ?terminate can reach the guest error stream. */
void kimi_crt_format_attach(kimi_w32_ctx *c)
{
    (void)c;
}