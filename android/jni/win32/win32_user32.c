/* win32_user32.c - the sliver of user32 the console tools really use.
 *
 * choice.exe and where.exe are console programs, but they import user32 for
 * character case conversion (the /c option keys), for CharNext/CharPrev when
 * scanning wide strings, and for LoadString when a message is looked up.  The
 * window, dialog and drawing entry points are not implemented: they resolve
 * to the linked honest-failure stub like every other export user32 has.
 *
 * MessageBoxW cannot show a dialog on a headless host, so it writes the
 * caption and text to stderr and returns IDOK.  That is the closest faithful
 * behaviour: the user sees the same information and the program continues as
 * if the box was dismissed.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wctype.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define KERROR_CALL_NOT_IMPLEMENTED  120
#define KERROR_RESOURCE_TYPE_NOT_FOUND 1813

#define IDOK 1

static kimi_w32_ctx *UX(void)
{
    return kimi_ctx();
}

static w32_dword ufail(kimi_w32_ctx *c, w32_dword err)
{
    kimi_set_last_error(c, err);
    return err;
}

/* Windows case mapping is locale independent for the characters these tools
 * process; the host C locale covers ASCII plus Latin-1, and anything outside
 * the BMP range is left untouched rather than guessed. */
static uint16_t up(uint16_t ch)
{
    if (ch < 0x80)
        return (ch >= 'a' && ch <= 'z') ? (uint16_t)(ch - 32) : ch;
    return (uint16_t)towupper((wint_t)ch);
}

static uint16_t down(uint16_t ch)
{
    if (ch < 0x80)
        return (ch >= 'A' && ch <= 'Z') ? (uint16_t)(ch + 32) : ch;
    return (uint16_t)towlower((wint_t)ch);
}

/* CharUpper/Lower treat a value whose high word is zero as a single
 * character (the character is returned, not a pointer to it). */
KIMI_WINAPI uint16_t *shim_CharUpperW(uint16_t *s)
{
    size_t i;

    if (!s)
        return NULL;
    if (((uintptr_t)s >> 16) == 0)
        return (uint16_t *)(uintptr_t)up((uint16_t)(uintptr_t)s);
    for (i = 0; s[i]; i++)
        s[i] = up(s[i]);
    return s;
}

KIMI_WINAPI uint16_t *shim_CharLowerW(uint16_t *s)
{
    size_t i;

    if (!s)
        return NULL;
    if (((uintptr_t)s >> 16) == 0)
        return (uint16_t *)(uintptr_t)down((uint16_t)(uintptr_t)s);
    for (i = 0; s[i]; i++)
        s[i] = down(s[i]);
    return s;
}

KIMI_WINAPI w32_dword shim_CharUpperBuffW(uint16_t *s, w32_dword n)
{
    w32_dword i;

    if (!s || !kimi_ptr_ok(s, (size_t)n * 2))
        return 0;
    for (i = 0; i < n; i++)
        s[i] = up(s[i]);
    return n;
}

KIMI_WINAPI w32_dword shim_CharLowerBuffW(uint16_t *s, w32_dword n)
{
    w32_dword i;

    if (!s || !kimi_ptr_ok(s, (size_t)n * 2))
        return 0;
    for (i = 0; i < n; i++)
        s[i] = down(s[i]);
    return n;
}

KIMI_WINAPI char *shim_CharUpperA(char *s)
{
    size_t i;

    if (!s)
        return NULL;
    if (((uintptr_t)s >> 16) == 0) {
        unsigned char ch = (unsigned char)(uintptr_t)s;

        ch = (ch >= 'a' && ch <= 'z') ? (unsigned char)(ch - 32) : ch;
        return (char *)(uintptr_t)ch;
    }
    for (i = 0; s[i]; i++) {
        unsigned char ch = (unsigned char)s[i];

        s[i] = (ch >= 'a' && ch <= 'z') ? (char)(ch - 32) : s[i];
    }
    return s;
}

KIMI_WINAPI char *shim_CharLowerA(char *s)
{
    size_t i;

    if (!s)
        return NULL;
    if (((uintptr_t)s >> 16) == 0) {
        unsigned char ch = (unsigned char)(uintptr_t)s;

        ch = (ch >= 'A' && ch <= 'Z') ? (unsigned char)(ch + 32) : ch;
        return (char *)(uintptr_t)ch;
    }
    for (i = 0; s[i]; i++) {
        unsigned char ch = (unsigned char)s[i];

        s[i] = (ch >= 'A' && ch <= 'Z') ? (char)(ch + 32) : s[i];
    }
    return s;
}

KIMI_WINAPI w32_dword shim_CharUpperBuffA(char *s, w32_dword n)
{
    w32_dword i;

    if (!s || !kimi_ptr_ok(s, n))
        return 0;
    for (i = 0; i < n; i++) {
        unsigned char ch = (unsigned char)s[i];

        s[i] = (ch >= 'a' && ch <= 'z') ? (char)(ch - 32) : s[i];
    }
    return n;
}

KIMI_WINAPI w32_dword shim_CharLowerBuffA(char *s, w32_dword n)
{
    w32_dword i;

    if (!s || !kimi_ptr_ok(s, n))
        return 0;
    for (i = 0; i < n; i++) {
        unsigned char ch = (unsigned char)s[i];

        s[i] = (ch >= 'A' && ch <= 'Z') ? (char)(ch + 32) : s[i];
    }
    return n;
}

/* CharNext advances over one character; a lone surrogate pair counts as one
 * character in Windows, and both units survive the step. */
static uint16_t *next_w(uint16_t *s)
{
    if (!s || !s[0])
        return s;
    if (s[0] >= 0xD800 && s[0] <= 0xDBFF && s[1] >= 0xDC00 && s[1] <= 0xDFFF)
        return s + 2;
    return s + 1;
}

static uint16_t *prev_w(uint16_t *start, uint16_t *cur)
{
    if (!cur || !start || cur <= start)
        return start;
    cur--;
    if (cur > start && cur[0] >= 0xDC00 && cur[0] <= 0xDFFF &&
        cur[-1] >= 0xD800 && cur[-1] <= 0xDBFF)
        cur--;
    return cur;
}

KIMI_WINAPI uint16_t *shim_CharNextW(uint16_t *s)
{
    return next_w(s);
}

KIMI_WINAPI uint16_t *shim_CharPrevW(uint16_t *start, uint16_t *cur)
{
    return prev_w(start, cur);
}

KIMI_WINAPI char *shim_CharNextA(char *s)
{
    if (!s || !s[0])
        return s;
    return s + 1;
}

KIMI_WINAPI char *shim_CharPrevA(char *start, char *cur)
{
    if (!cur || !start || cur <= start)
        return start;
    return cur - 1;
}

/* LoadStringW / LoadStringA live in win32_res.c: they read the real
 * RT_STRING table of the loaded image. */

/* See the file comment: the text goes to stderr, the box is "OK". */
KIMI_WINAPI int32_t shim_MessageBoxW(w32_handle owner, const uint16_t *text,
                                     const uint16_t *caption, w32_dword type)
{
    kimi_w32_ctx *c = UX();
    char narrow[4096];

    (void)owner;
    (void)type;
    if (caption && kimi_utf16_to_utf8(caption, -1, narrow, sizeof(narrow)) != (size_t)-1) {
        if (c->out)
            fprintf(c->out, "%s: ", narrow);
    }
    if (text && kimi_utf16_to_utf8(text, -1, narrow, sizeof(narrow)) != (size_t)-1) {
        if (c->out)
            fprintf(c->out, "%s\n", narrow);
        fflush(c->out);
    }
    return IDOK;
}

KIMI_WINAPI int32_t shim_MessageBoxA(w32_handle owner, const char *text,
                                     const char *caption, w32_dword type)
{
    kimi_w32_ctx *c = UX();

    (void)owner;
    (void)type;
    if (c->out) {
        if (caption && kimi_ptr_ok(caption, 1))
            fprintf(c->out, "%s: ", caption);
        if (text && kimi_ptr_ok(text, 1))
            fprintf(c->out, "%s\n", text);
        fflush(c->out);
    }
    return IDOK;
}

KIMI_WINAPI w32_bool shim_MessageBeep(w32_dword type)
{
    (void)type;
    return 1; /* nothing audible exists on the host; nothing failed either */
}

/* A desktop window handle is meaningless without a windowing system. */
KIMI_WINAPI w32_ptr shim_GetDesktopWindow(void)
{
    ufail(UX(), KERROR_CALL_NOT_IMPLEMENTED);
    return NULL;
}

KIMI_WINAPI int32_t shim_GetSystemMetrics(int32_t index)
{
    (void)index;
    return 0;
}

int kimi_user32_attach(kimi_w32_ctx *c)
{
    (void)c;
    return 0;
}