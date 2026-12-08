/* win32_printf.c - the printf family, including the variadic entry points.
 *
 * GCC on Linux does not implement va_arg for ms_abi functions, so a variadic
 * Windows API cannot be written as a C variadic function.  Instead each one is
 * a tiny assembly stub that stores the four register arguments back into the
 * caller-provided shadow space (as Windows x64 varargs expect) and tails into
 * a plain function taking a pointer to that array of 8-byte slots.  The
 * formatter walks those slots itself and never needs a host va_list.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "win32_internal.h"
#include "win32_shims.h"

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static uint64_t slot_at(char *args, int index)
{
    uint64_t v = 0;

    memcpy(&v, args + (size_t)index * 8u, 8);
    return v;
}

/* ------------------------------------------------------- string buffer */

typedef struct {
    char *p;
    size_t len, cap;
    int oom;
} sbuf;

static void sb_init(sbuf *b)
{
    b->p = NULL;
    b->len = 0;
    b->cap = 0;
    b->oom = 0;
}

static void sb_free(sbuf *b)
{
    free(b->p);
    b->p = NULL;
    b->len = b->cap = 0;
}

static void sb_reserve(sbuf *b, size_t extra)
{
    size_t need = b->len + extra + 1;
    size_t cap;
    char *n;

    if (b->oom || need <= b->cap)
        return;
    cap = b->cap ? b->cap : 256;
    while (cap < need)
        cap *= 2;
    n = (char *)realloc(b->p, cap);
    if (!n) {
        b->oom = 1;
        return;
    }
    b->p = n;
    b->cap = cap;
}

static void sb_put(sbuf *b, const char *s, size_t n)
{
    sb_reserve(b, n);
    if (b->oom)
        return;
    memcpy(b->p + b->len, s, n);
    b->len += n;
    b->p[b->len] = '\0';
}

static void sb_putc(sbuf *b, char ch)
{
    sb_put(b, &ch, 1);
}

/* --------------------------------------------------------- formatting */

static void mk_fmt(char *out, size_t outlen, const char *flags, int width, int prec,
                   const char *lenstr, char conv)
{
    size_t i = 0;

    out[i++] = '%';
    while (*flags && i + 1 < outlen)
        out[i++] = *flags++;
    if (width > 0)
        i += (size_t)snprintf(out + i, outlen - i, "%d", width);
    if (prec >= 0)
        i += (size_t)snprintf(out + i, outlen - i, ".%d", prec);
    while (*lenstr && i + 1 < outlen)
        out[i++] = *lenstr++;
    out[i++] = conv;
    out[i] = '\0';
}

static void put_padded(sbuf *b, const char *s, size_t len, int width, int prec,
                       const char *flags)
{
    int left = flags[0] == '-' || strchr(flags, '-') != NULL;
    size_t use = len;

    if (prec >= 0 && (size_t)prec < use)
        use = (size_t)prec;
    if (width > 0 && (size_t)width > use) {
        size_t pad = (size_t)width - use;

        if (!left) {
            while (pad--)
                sb_putc(b, ' ');
        }
        sb_put(b, s, use);
        if (left) {
            while (pad--)
                sb_putc(b, ' ');
        }
    } else {
        sb_put(b, s, use);
    }
}

/* %s / %S / %ls: Windows wide strings are UTF-16, so convert to UTF-8. */
static void fmt_string(sbuf *b, const void *ptr, int wide, int width, int prec,
                       const char *flags)
{
    if (!ptr) {
        put_padded(b, "(null)", 6, width, prec, flags);
        return;
    }
    if (!wide) {
        size_t n = kimi_cstr_max((const char *)ptr, 1u << 20);

        if (n == (size_t)-1)
            n = 0;
        put_padded(b, (const char *)ptr, n, width, prec, flags);
    } else {
        const uint16_t *w = (const uint16_t *)ptr;
        char tmp[4096];
        size_t n = kimi_utf16_to_utf8(w, (size_t)-1, tmp, sizeof(tmp));

        if (n == (size_t)-1)
            n = 0;
        put_padded(b, tmp, n, width, prec, flags);
    }
}

static void fmt_wide_char_to_utf8(sbuf *b, uint32_t ch)
{
    char tmp[8];
    size_t n = 0;

    if (ch < 0x80) {
        tmp[n++] = (char)ch;
    } else if (ch < 0x800) {
        tmp[n++] = (char)(0xC0 | (ch >> 6));
        tmp[n++] = (char)(0x80 | (ch & 0x3F));
    } else if (ch < 0x10000) {
        tmp[n++] = (char)(0xE0 | (ch >> 12));
        tmp[n++] = (char)(0x80 | ((ch >> 6) & 0x3F));
        tmp[n++] = (char)(0x80 | (ch & 0x3F));
    } else {
        tmp[n++] = (char)(0xF0 | (ch >> 18));
        tmp[n++] = (char)(0x80 | ((ch >> 12) & 0x3F));
        tmp[n++] = (char)(0x80 | ((ch >> 6) & 0x3F));
        tmp[n++] = (char)(0x80 | (ch & 0x3F));
    }
    sb_put(b, tmp, n);
}

/* Convert one Windows printf directive.  `args` points at the first vararg
 * slot; returns how many slots were consumed. */
/* Converts one %-directive.  *slotp is the running argument index across the
 * whole format string: a directive with '*' consumes one argument before its
 * value, so the caller has to carry the index between conversions. */
static int convert_one(sbuf *b, const char *fmt, size_t *pos, char *args, int *slotp)
{
    size_t i = *pos + 1; /* skip '%' */
    char flags[8];
    size_t nflags = 0;
    int width = 0, prec = -1;
    int lenmod = 0;
    char conv;
    char hf[48];
    char tmp[512];
    int slots = *slotp;

    memset(flags, 0, sizeof(flags));
    if (fmt[i] == '%') {
        sb_putc(b, '%');
        *pos = i + 1;
        return 0;
    }
    while (fmt[i] && strchr("-+ 0#", fmt[i]) && nflags < sizeof(flags) - 1)
        flags[nflags++] = fmt[i++];
    if (fmt[i] == '*') {
        int w = (int)(int32_t)slot_at(args, slots++);

        if (w < 0) {
            if (nflags < sizeof(flags) - 1) {
                flags[nflags++] = '-';
                flags[nflags] = '\0';
            }
            w = -w;
        }
        width = w;
        i++;
    } else {
        while (isdigit((unsigned char)fmt[i]))
            width = width * 10 + (fmt[i++] - '0');
    }
    if (fmt[i] == '.') {
        i++;
        if (fmt[i] == '*') {
            prec = (int)(int32_t)slot_at(args, slots++);
            if (prec < 0)
                prec = 0;
            i++;
        } else {
            prec = 0;
            while (isdigit((unsigned char)fmt[i]))
                prec = prec * 10 + (fmt[i++] - '0');
        }
    }
    /* Length modifiers: h hh l ll z j t L w I64 I32. */
    if (fmt[i] == 'I' && fmt[i + 1] == '6' && fmt[i + 2] == '4') {
        lenmod = 2;
        i += 3;
    } else if (fmt[i] == 'I' && fmt[i + 1] == '3' && fmt[i + 2] == '2') {
        lenmod = 1;
        i += 3;
    } else if (fmt[i] == 'h') {
        if (fmt[i + 1] == 'h') {
            lenmod = 7;
            i += 2;
        } else {
            lenmod = 6;
            i++;
        }
    } else if (fmt[i] == 'l') {
        if (fmt[i + 1] == 'l') {
            lenmod = 2;
            i += 2;
        } else {
            lenmod = 1;
            i++;
        }
    } else if (fmt[i] == 'z' || fmt[i] == 'j' || fmt[i] == 't' || fmt[i] == 'L' ||
               fmt[i] == 'w') {
        lenmod = (fmt[i] == 'z') ? 3 : (fmt[i] == 'j') ? 5 : (fmt[i] == 't') ? 4 : 8;
        if (fmt[i] == 'w')
            lenmod = 9;
        i++;
    }
    conv = fmt[i];
    if (!conv) {
        *pos = i;
        return slots;
    }
    i++;
    *pos = i;

    switch (conv) {
    case 'd':
    case 'i': {
        long long v;
        const char *ls = "";

        switch (lenmod) {
        case 6:
            v = (int16_t)slot_at(args, slots++);
            ls = "h";
            break;
        case 7:
            v = (int8_t)slot_at(args, slots++);
            ls = "hh";
            break;
        case 2:
        case 3:
        case 4:
        case 5:
            v = (long long)slot_at(args, slots++);
            ls = "ll";
            break;
        default:
            v = (int)(int32_t)slot_at(args, slots++);
            break;
        }
        mk_fmt(hf, sizeof(hf), flags, width, prec, ls, 'd');
        snprintf(tmp, sizeof(tmp), hf, v);
        sb_put(b, tmp, strlen(tmp));
        break;
    }
    case 'u':
    case 'o':
    case 'x':
    case 'X': {
        unsigned long long v;
        const char *ls = "";

        switch (lenmod) {
        case 6:
            v = (uint16_t)slot_at(args, slots++);
            ls = "h";
            break;
        case 7:
            v = (uint8_t)slot_at(args, slots++);
            ls = "hh";
            break;
        case 2:
        case 3:
        case 4:
        case 5:
            v = slot_at(args, slots++);
            ls = "ll";
            break;
        default:
            v = (uint32_t)slot_at(args, slots++);
            break;
        }
        mk_fmt(hf, sizeof(hf), flags, width, prec, ls, conv);
        snprintf(tmp, sizeof(tmp), hf, v);
        sb_put(b, tmp, strlen(tmp));
        break;
    }
    case 'p': {
        uint64_t v = slot_at(args, slots++);

        snprintf(tmp, sizeof(tmp), "%016llX", (unsigned long long)v);
        sb_put(b, tmp, strlen(tmp));
        break;
    }
    case 'c': {
        uint32_t ch;

        if (lenmod == 1 || lenmod == 8 || lenmod == 9) {
            ch = (uint32_t)(uint16_t)slot_at(args, slots++);
            fmt_wide_char_to_utf8(b, ch);
        } else {
            ch = (uint32_t)(uint8_t)slot_at(args, slots++);
            if (getenv("KIMI_WIN32_IOTRACE"))
                fprintf(stderr, "[c] slot=%d raw=%llx ch=%x\n", slots - 1,
                        (unsigned long long)slot_at(args, slots - 1), ch);
            {
                char c1 = (char)ch;

                sb_put(b, &c1, 1);
            }
        }
        break;
    }
    case 'C': {
        uint32_t ch = (uint32_t)(uint16_t)slot_at(args, slots++);

        fmt_wide_char_to_utf8(b, ch);
        break;
    }
    case 's': {
        const void *p = (const void *)(uintptr_t)slot_at(args, slots++);
        int wide = (lenmod == 1 || lenmod == 8 || lenmod == 9);

        if (!wide && p && getenv("KIMI_WIN32_IOTRACE")) {
            const unsigned char *s = p;
            size_t q;

            fprintf(stderr, "[s] p=%p bytes:", p);
            for (q = 0; q < 24; q++)
                fprintf(stderr, " %02x", s[q]);
            fprintf(stderr, "\n");
        }
        fmt_string(b, p, wide, width, prec, flags);
        break;
    }
    case 'S': {
        const void *p = (const void *)(uintptr_t)slot_at(args, slots++);

        fmt_string(b, p, 1, width, prec, flags);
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
        uint64_t bits = slot_at(args, slots++);
        double d;

        memcpy(&d, &bits, sizeof(d));
        mk_fmt(hf, sizeof(hf), flags, width, prec, "", conv);
        snprintf(tmp, sizeof(tmp), hf, d);
        sb_put(b, tmp, strlen(tmp));
        break;
    }
    case 'n': {
        void *p = (void *)(uintptr_t)slot_at(args, slots++);

        if (p && kimi_ptr_ok((const void *)(uintptr_t)p, 4))
            *(int32_t *)p = (int32_t)b->len;
        break;
    }
    }
    *slotp = slots;
    return slots;
}

int kimi_format_run(char **out, size_t *out_len, const char *fmt, char *args)
{
    sbuf b;
    size_t i = 0;
    int slotc = 0;

    if (fmt && args && getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[fmt] \"%.90s\" args=%p %llx %llx %llx %llx %llx\n", fmt,
                (void *)args, (unsigned long long)slot_at(args, 0),
                (unsigned long long)slot_at(args, 1), (unsigned long long)slot_at(args, 2),
                (unsigned long long)slot_at(args, 3), (unsigned long long)slot_at(args, 4));
    sb_init(&b);
    sb_reserve(&b, 64);
    if (!fmt) {
        if (out)
            *out = NULL;
        if (out_len)
            *out_len = 0;
        return -1;
    }
    while (fmt[i]) {
        if (fmt[i] != '%') {
            size_t start = i;

            while (fmt[i] && fmt[i] != '%')
                i++;
            sb_put(&b, fmt + start, i - start);
            continue;
        }
        convert_one(&b, fmt, &i, args, &slotc);
        if (b.oom)
            break;
    }
    if (b.oom) {
        sb_free(&b);
        return -1;
    }
    if (!b.p)
        sb_put(&b, "", 0);
    if (out)
        *out = b.p;
    else
        sb_free(&b);
    if (out_len)
        *out_len = b.len;
    return 0;
}

/* --------------------------------------------------------- entry points */

static int32_t emit(kimi_w32_ctx *c, w32_ptr stream, const char *fmt, char *args)
{
    char *text = NULL;
    size_t len = 0;
    int rc;

    if (!c || !fmt)
        return -1;
    if (kimi_format_run(&text, &len, fmt, args) != 0)
        return -1;
    if (getenv("KIMI_WIN32_IOTRACE")) {
        size_t k;

        fprintf(stderr, "[emit] len=%zu text:", len);
        for (k = 0; k < len && k < 32; k++)
            fprintf(stderr, " %02x", (unsigned char)text[k]);
        fprintf(stderr, "\n");
    }
    if (kimi_stream_write(c, stream, text, len) != 0) {
        free(text);
        return -1;
    }
    rc = (int32_t)len;
    free(text);
    return rc;
}

int32_t kimi_do_printf(char *args)
{
    kimi_w32_ctx *c = CX();
    w32_ptr out;

    if (!c || !c->iob)
        return -1;
    out = kimi_iob_ptr(c, 1);
    return emit(c, out, (const char *)(uintptr_t)slot_at(args, 0), args + 8);
}

int32_t kimi_do_fprintf(char *args)
{
    kimi_w32_ctx *c = CX();

    if (!c)
        return -1;
    return emit(c, (w32_ptr)(uintptr_t)slot_at(args, 0),
                (const char *)(uintptr_t)slot_at(args, 1), args + 16);
}

static int32_t copy_out_string(kimi_w32_ctx *c, char *buf, size_t cap, const char *fmt,
                               char *args)
{
    char *text = NULL;
    size_t len = 0;

    if (!c || !buf || !fmt)
        return -1;
    if (kimi_format_run(&text, &len, fmt, args) != 0)
        return -1;
    if (!kimi_ptr_ok((const void *)(uintptr_t)buf, cap ? (len + 1 < cap ? len + 1 : cap) : len + 1)) {
        free(text);
        return -1;
    }
    if (cap == 0) {
        memcpy(buf, text, len + 1);
    } else {
        size_t n = len < cap - 1 ? len : cap - 1;

        memcpy(buf, text, n);
        buf[n] = '\0';
        if (len >= cap)
            len = cap - 1;
    }
    free(text);
    return (int32_t)len;
}

int32_t kimi_do_sprintf(char *args)
{
    kimi_w32_ctx *c = CX();

    return copy_out_string(c, (char *)(uintptr_t)slot_at(args, 0),
                           (size_t)-1, (const char *)(uintptr_t)slot_at(args, 1), args + 16);
}

int32_t kimi_do_snprintf(char *args)
{
    kimi_w32_ctx *c = CX();

    return copy_out_string(c, (char *)(uintptr_t)slot_at(args, 0),
                           (size_t)(uint32_t)slot_at(args, 1),
                           (const char *)(uintptr_t)slot_at(args, 2), args + 24);
}

int32_t kimi_do__snprintf(char *args)
{
    return kimi_do_snprintf(args);
}

/* ---------------------------------------------------------- assembly stubs */

#if defined(__x86_64__)
__asm__(".text\n"
        ".globl kimi_stub_printf\n"
        ".type kimi_stub_printf, @function\n"
        "kimi_stub_printf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do_printf\n"
        ".size kimi_stub_printf, .-kimi_stub_printf\n"
        ".globl kimi_stub_fprintf\n"
        ".type kimi_stub_fprintf, @function\n"
        "kimi_stub_fprintf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do_fprintf\n"
        ".size kimi_stub_fprintf, .-kimi_stub_fprintf\n"
        ".globl kimi_stub_sprintf\n"
        ".type kimi_stub_sprintf, @function\n"
        "kimi_stub_sprintf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do_sprintf\n"
        ".size kimi_stub_sprintf, .-kimi_stub_sprintf\n"
        ".globl kimi_stub_snprintf\n"
        ".type kimi_stub_snprintf, @function\n"
        "kimi_stub_snprintf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do_snprintf\n"
        ".size kimi_stub_snprintf, .-kimi_stub_snprintf\n"
        ".globl kimi_stub__snprintf\n"
        ".type kimi_stub__snprintf, @function\n"
        "kimi_stub__snprintf:\n"
        "movq %rcx, 8(%rsp)\n"
        "movq %rdx, 16(%rsp)\n"
        "movq %r8, 24(%rsp)\n"
        "movq %r9, 32(%rsp)\n"
        "leaq 8(%rsp), %rdi\n"
        "jmp kimi_do__snprintf\n"
        ".size kimi_stub__snprintf, .-kimi_stub__snprintf\n");
#endif

/* vprintf family: the va_list the guest hands us is a pointer to the first
 * vararg slot (both MSVC and MinGW represent va_list that way on x64). */
KIMI_WINAPI int32_t shim_vprintf(const char *fmt, char *va)
{
    kimi_w32_ctx *c = CX();
    w32_ptr out;

    if (!c || !c->iob)
        return -1;
    out = kimi_iob_ptr(c, 1);
    return emit(c, out, fmt, va);
}

KIMI_WINAPI int32_t shim_vfprintf(w32_ptr stream, const char *fmt, char *va)
{
    return emit(CX(), stream, fmt, va);
}

KIMI_WINAPI int32_t shim_vsprintf(char *buf, const char *fmt, char *va)
{
    return copy_out_string(CX(), buf, (size_t)-1, fmt, va);
}

KIMI_WINAPI int32_t shim_vsnprintf(char *buf, w32_size cap, const char *fmt, char *va)
{
    return copy_out_string(CX(), buf, (size_t)cap, fmt, va);
}

KIMI_WINAPI int32_t shim__vsnprintf(char *buf, w32_size cap, const char *fmt, char *va)
{
    return copy_out_string(CX(), buf, (size_t)cap, fmt, va);
}

KIMI_WINAPI int32_t shim___stdio_common_vfprintf(uint64_t options, w32_ptr stream,
                                                 const char *fmt, void *locale, char *va)
{
    (void)options;
    (void)locale;
    return emit(CX(), stream, fmt, va);
}

KIMI_WINAPI int32_t shim___stdio_common_vsprintf(uint64_t options, char *buf, w32_size cap,
                                                 const char *fmt, void *locale, char *va)
{
    (void)options;
    (void)locale;
    if (cap == 0)
        return copy_out_string(CX(), buf, (size_t)-1, fmt, va);
    return copy_out_string(CX(), buf, (size_t)cap, fmt, va);
}

KIMI_WINAPI w32_ptr shim___acrt_iob_func(uint32_t index)
{
    kimi_w32_ctx *c = CX();

    /* UCRT indexes the standard streams from zero: __acrt_iob_func(0) is
     * stdin, (1) stdout, (2) stderr.  Offsetting by one here hands a guest
     * its stdin stream when it asks for stdout, which silently swallows
     * every fputc/fwrite a program performs on "stdout". */
    if (!c || !c->iob || index > 2)
        return NULL;
    return kimi_iob_ptr(c, index);
}

KIMI_WINAPI w32_ptr shim___iob_func(void)
{
    kimi_w32_ctx *c = CX();

    return c ? kimi_iob_ptr(c, 0) : NULL;
}