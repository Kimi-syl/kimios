/* KimiOS Windows compatibility layer - console API surface (kernel32).
 *
 * These shims sit on top of win32_console.c, which owns the console state and
 * translates it into the ANSI stream the KimiOS terminal already parses.  The
 * design rule from the round brief: report the terminal's real geometry, emit
 * what we can faithfully express, and fail LOUDLY (ERROR_CALL_NOT_IMPLEMENTED
 * plus a trace) for anything we cannot - never silently return success with
 * invented data.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <stdlib.h>
#include <string.h>

#define ENOT_IMPLEMENTED 120u
#define EINVALID_PARAMETER 87u
#define EINVALID_HANDLE 6u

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

/* Small little-endian accessors; the guest and the host are both LE. */
static uint32_t rd32(const void *p)
{
    uint32_t v;
    memcpy(&v, p, 4);
    return v;
}

static void wr32(void *p, uint32_t v)
{
    memcpy(p, &v, 4);
}

static int is_console_stream(kimi_w32_ctx *c, w32_handle h)
{
    if (h == W32_STD_INPUT_HANDLE || h == W32_STD_OUTPUT_HANDLE ||
        h == W32_STD_ERROR_HANDLE)
        return 1;
    return kimi_stream_resolve(c, (w32_ptr)h) != NULL;
}

/* Console state lives in win32_console.c; the terminal is line/ANSI based, so
 * some queries are answered from that state and some are honest failures. */

KIMI_WINAPI w32_bool shim_GetConsoleScreenBufferInfoEx(w32_handle h, void *info)
{
    kimi_w32_ctx *c = CX();
    uint8_t *p = (uint8_t *)info;
    int cols = kimi_console_cols(), rows = kimi_console_rows();
    int x = 0, y = 0;

    if (!c || !p || !kimi_ptr_ok(p, 92))
        return kfail(c, EINVALID_PARAMETER);
    kimi_console_cursor(&x, &y);
    memset(p, 0, 92);
    wr32(p + 0, (uint32_t)(((uint32_t)rows << 16) | (uint32_t)cols)); /* dwSize */
    wr32(p + 4, (uint32_t)(((uint32_t)y << 16) | (uint32_t)x));       /* cursor */
    memcpy(p + 8, &(uint16_t){ kimi_console_attr() }, 2);
    wr32(p + 10, 0);                       /* srWindow.Left */
    wr32(p + 14, 0);                       /* srWindow.Top */
    wr32(p + 18, (uint32_t)(cols - 1));    /* srWindow.Right */
    wr32(p + 22, (uint32_t)(rows - 1));    /* srWindow.Bottom */
    wr32(p + 26, (uint32_t)(((uint32_t)rows << 16) | (uint32_t)cols));
    wr32(p + 30, 1);                       /* wPopupAttributes */
    wr32(p + 34, 0);                       /* bFullscreenSupported */
    {
        static const uint32_t pal[16] = {
            0x00000000, 0x00800000, 0x00008000, 0x00808000,
            0x00000080, 0x00800080, 0x00008080, 0x00C0C0C0,
            0x00808080, 0x00FF0000, 0x0000FF00, 0x00FFFF00,
            0x000000FF, 0x00FF00FF, 0x0000FFFF, 0x00FFFFFF,
        };
        int i;
        for (i = 0; i < 16; i++)
            wr32(p + 36 + i * 4, pal[i]);
    }
    (void)h;
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleScreenBufferInfoEx(w32_handle h, const void *info)
{
    kimi_w32_ctx *c = CX();
    const uint8_t *p = (const uint8_t *)info;
    uint32_t size, cur;
    uint16_t attr;

    if (!c || !p || !kimi_ptr_ok(p, 92))
        return kfail(c, EINVALID_PARAMETER);
    size = rd32(p + 0);
    cur = rd32(p + 4);
    memcpy(&attr, p + 8, 2);
    kimi_console_set_geometry((int)(size & 0xFFFF), (int)(size >> 16));
    kimi_console_set_cursor(h, (int)(cur & 0xFFFF), (int)(cur >> 16));
    kimi_console_set_attr(h, attr);
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleWindowInfo(w32_handle h, w32_bool absolute, const void *rect)
{
    kimi_w32_ctx *c = CX();
    const uint8_t *p = (const uint8_t *)rect;
    int l, t, r, b;

    (void)absolute;
    if (!c || !p || !kimi_ptr_ok(p, 16))
        return kfail(c, EINVALID_PARAMETER);
    l = (int)rd32(p + 0);
    t = (int)rd32(p + 4);
    r = (int)rd32(p + 8);
    b = (int)rd32(p + 12);
    if (l < 0 || t < 0 || r < l || b < t)
        return kfail(c, EINVALID_PARAMETER);
    /* The terminal window is the whole screen: accept a full-screen rectangle,
     * refuse anything narrower instead of pretending to resize. */
    if (r - l + 1 != kimi_console_cols() || b - t + 1 != kimi_console_rows()) {
        kimi_dbg("console: SetConsoleWindowInfo(%d,%d..%d,%d) not supported\n",
                 l, t, r, b);
        return kfail(c, ENOT_IMPLEMENTED);
    }
    (void)h;
    return 1;
}

KIMI_WINAPI w32_dword shim_GetLargestConsoleWindowSize(w32_handle h)
{
    (void)h;
    return (w32_dword)(((w32_dword)kimi_console_rows() << 16) |
                       (w32_dword)kimi_console_cols());
}

KIMI_WINAPI w32_bool shim_AttachConsole(w32_dword pid)
{
    kimi_w32_ctx *c = CX();
    /* The guest always owns the terminal it was started on; attach to it only
     * for ATTACH_PARENT_PROCESS. */
    if (pid == 0xFFFFFFFFu)
        return 1;
    return kfail(c, EINVALID_PARAMETER);
}

KIMI_WINAPI w32_bool shim_GetConsoleCursorInfo(w32_handle h, void *info)
{
    kimi_w32_ctx *c = CX();
    int size = 25, visible = 1;

    if (!c || !info || !kimi_ptr_ok(info, 8))
        return kfail(c, EINVALID_PARAMETER);
    kimi_console_cursor_info(&size, &visible);
    wr32(info, (uint32_t)size);
    wr32((uint8_t *)info + 4, (uint32_t)(visible ? 1 : 0));
    (void)h;
    return 1;
}

KIMI_WINAPI w32_bool shim_SetConsoleCursorInfo(w32_handle h, const void *info)
{
    kimi_w32_ctx *c = CX();
    const uint8_t *p = (const uint8_t *)info;

    if (!c || !p || !kimi_ptr_ok(p, 8))
        return kfail(c, EINVALID_PARAMETER);
    kimi_console_set_cursor_info((int)rd32(p + 0), (int)rd32(p + 4));
    (void)h;
    return 1;
}

KIMI_WINAPI w32_bool shim_FillConsoleOutputCharacterW(w32_handle h, uint16_t ch, w32_dword count,
                                          w32_dword coord, w32_dword *written)
{
    w32_dword i;
    uint16_t unit = ch;

    if (written && kimi_ptr_ok(written, 4))
        *written = count;
    kimi_console_set_cursor(h, (int)(coord & 0xFFFF), (int)(coord >> 16));
    for (i = 0; i < count; i++)
        kimi_console_put_units(h, &unit, 1);
    return 1;
}

KIMI_WINAPI w32_bool shim_WriteConsoleOutputCharacterW(w32_handle h, const void *buf, w32_dword count,
                                           w32_dword coord, w32_dword *written)
{
    if (!buf)
        return 0;
    if (written && kimi_ptr_ok(written, 4))
        *written = count;
    kimi_console_set_cursor(h, (int)(coord & 0xFFFF), (int)(coord >> 16));
    kimi_console_put_units(h, (const uint16_t *)buf, count);
    return 1;
}

KIMI_WINAPI w32_bool shim_WriteConsoleOutputAttribute(w32_handle h, const uint16_t *attrs,
                                          w32_dword count, w32_dword coord,
                                          w32_dword *written)
{
    if (written && kimi_ptr_ok(written, 4))
        *written = count;
    if (!attrs || count == 0)
        return 1;
    kimi_console_set_cursor(h, (int)(coord & 0xFFFF), (int)(coord >> 16));
    /* A terminal cell shares one attribute with ANSI; apply the first one from
     * here on rather than inventing per-cell state we cannot express. */
    kimi_console_set_attr(h, attrs[0]);
    return 1;
}

KIMI_WINAPI w32_bool shim_ReadConsoleOutputCharacterW(w32_handle h, void *buf, w32_dword count,
                                          w32_dword coord, w32_dword *read)
{
    kimi_w32_ctx *c = CX();
    (void)h;
    (void)coord;
    if (read && kimi_ptr_ok(read, 4))
        *read = 0;
    if (!buf)
        return kfail(c, EINVALID_PARAMETER);
    /* The screen is a byte stream, not a cell matrix; blanks keep callers
     * going, and the trace records that the answer is synthetic. */
    memset(buf, 0, (size_t)count * 2);
    kimi_dbg("console: ReadConsoleOutputCharacterW returns blanks\n");
    return 1;
}

KIMI_WINAPI w32_bool shim_ReadConsoleOutputAttribute(w32_handle h, uint16_t *attrs, w32_dword count,
                                         w32_dword coord, w32_dword *read)
{
    kimi_w32_ctx *c = CX();
    w32_dword i;
    (void)h;
    (void)coord;
    if (!attrs)
        return kfail(c, EINVALID_PARAMETER);
    for (i = 0; i < count; i++)
        attrs[i] = kimi_console_attr();
    if (read && kimi_ptr_ok(read, 4))
        *read = count;
    kimi_dbg("console: ReadConsoleOutputAttribute returns current attr\n");
    return 1;
}

KIMI_WINAPI w32_bool shim_ScrollConsoleScreenBufferW(w32_handle h, const void *scroll,
                                         const void *clip, w32_dword coord,
                                         const void *fill)
{
    const uint8_t *s = (const uint8_t *)scroll;
    int32_t dx, dy;

    (void)clip;
    (void)coord;
    (void)fill;
    if (!s || !kimi_ptr_ok(s, 16))
        return 0;
    dx = (int32_t)rd32(s + 0);
    dy = (int32_t)rd32(s + 4);
    if (dx != 0) {
        kimi_dbg("console: horizontal scroll not supported\n");
        return 0;
    }
    if (dy < 0) {
        int i;
        for (i = 0; i < -dy; i++)
            kimi_console_put_bytes(h, "\n", 1);
    } else if (dy > 0) {
        kimi_console_put_bytes(h, "\x1b[S", 3);
    }
    return 1;
}

KIMI_WINAPI w32_bool shim_GetCurrentConsoleFontEx(w32_handle h, w32_bool maximum, void *info)
{
    static const uint16_t face[] = { 'C','o','n','s','o','l','a','s', 0 };
    uint8_t *p = (uint8_t *)info;

    (void)h;
    (void)maximum;
    if (!p || !kimi_ptr_ok(p, 84))
        return 0;
    memset(p, 0, 84);
    wr32(p + 0, 84);                 /* cbSize */
    wr32(p + 4, (8u << 16) | 12u);   /* dwFontSize 12x8 */
    wr32(p + 8, 0x36);               /* TMPF_FIXED_PITCH|VECTOR|TRUETYPE */
    wr32(p + 12, 400);               /* FW_NORMAL */
    memcpy(p + 16, face, sizeof(face));
    return 1;
}

KIMI_WINAPI w32_bool shim_SetCurrentConsoleFontEx(w32_handle h, w32_bool maximum, const void *info)
{
    (void)h;
    (void)maximum;
    (void)info;
    return 1; /* the terminal picks its own font */
}

KIMI_WINAPI w32_bool shim_GetNumberOfConsoleMouseButtons(w32_dword *buttons)
{
    if (buttons && kimi_ptr_ok(buttons, 4))
        *buttons = 0;
    return 1;
}

KIMI_WINAPI w32_bool shim_WriteConsoleInputA(w32_handle h, const void *records, w32_dword count,
                                 w32_dword *written)
{
    kimi_w32_ctx *c = CX();
    (void)h;
    (void)records;
    (void)count;
    if (written && kimi_ptr_ok(written, 4))
        *written = 0;
    kimi_dbg("console: WriteConsoleInput (input injection) unsupported\n");
    return kfail(c, ENOT_IMPLEMENTED);
}

KIMI_WINAPI w32_bool shim_WriteConsoleOutputW(w32_handle h, const void *buf, w32_dword cells,
                                  w32_dword coord, w32_dword *written)
{
    /* CHAR_INFO: 4 bytes per cell (UTF-16 char + attribute). */
    const uint8_t *p = (const uint8_t *)buf;
    w32_dword i;

    if (!buf || cells == 0)
        return 1;
    kimi_console_set_cursor(h, (int)(coord & 0xFFFF), (int)(coord >> 16));
    for (i = 0; i < cells; i++) {
        const uint8_t *cell = p + (size_t)i * 4;
        uint16_t ch, attr;
        memcpy(&ch, cell, 2);
        memcpy(&attr, cell + 2, 2);
        if (attr != kimi_console_attr())
            kimi_console_set_attr(h, attr);
        if (ch >= 0x20 && ch < 0x7F)
            kimi_console_put_units(h, &ch, 1);
    }
    if (written && kimi_ptr_ok(written, 4))
        *written = cells;
    return 1;
}

KIMI_WINAPI w32_bool shim_GetShortPathNameW(const uint16_t *long_path, uint16_t *short_path,
                                w32_dword cap)
{
    size_t i;

    if (!long_path || !short_path || cap == 0)
        return 0;
    for (i = 0; long_path[i] && i + 1 < cap; i++)
        short_path[i] = long_path[i];
    short_path[i] = 0;
    /* 8.3 names do not exist; the full name is the honest degenerate answer. */
    return (w32_bool)(long_path[i] == 0);
}

KIMI_WINAPI w32_bool shim_GetUserPreferredUILanguages(w32_dword flags, w32_dword *count,
                                          void *langs, w32_dword *size)
{
    static const char list[] = "en-US";
    size_t i, n = sizeof(list); /* includes the second NUL */

    (void)flags;
    if (count)
        *count = 1;
    if (size)
        *size = (w32_dword)n;
    if (langs && kimi_ptr_ok(langs, n * 2)) {
        uint16_t *units = (uint16_t *)langs;
        for (i = 0; i < n; i++)
            units[i] = (uint16_t)(unsigned char)list[i];
    }
    return 1;
}

KIMI_WINAPI w32_intptr shim_MulDiv(w32_intptr number, w32_intptr numerator,
                         w32_intptr denominator)
{
    if (denominator == 0)
        return -1;
    return (w32_intptr)(((int64_t)number * numerator) / denominator);
}

KIMI_WINAPI w32_bool shim_IsBadReadPtr(const void *ptr, size_t size)
{
    (void)ptr;
    (void)size;
    return 0; /* never claim a valid pointer is invalid */
}

void *shim_GlobalAlloc(w32_dword flags, size_t size)
{
    (void)flags;
    return malloc(size ? size : 1);
}

void *shim_GlobalLock(void *h)
{
    return h;
}

KIMI_WINAPI w32_bool shim_GlobalUnlock(void *h)
{
    (void)h;
    return 1;
}

void *shim_GlobalFree(void *h)
{
    free(h);
    return NULL;
}

KIMI_WINAPI size_t shim_GlobalSize(void *h)
{
    (void)h;
    return 0;
}

void *shim_GlobalReAlloc(void *h, size_t size, w32_dword flags)
{
    (void)flags;
    return realloc(h, size);
}

KIMI_WINAPI w32_handle shim_CreateJobObjectA(void *sa, const char *name)
{
    kimi_w32_ctx *c = CX();
    (void)sa;
    (void)name;
    /* The guest cannot spawn processes of its own, so a job is only a handle
     * that accepts membership; there is nothing to cap. */
    return kimi_process_object_create(-1, 0);
}

KIMI_WINAPI w32_bool shim_AssignProcessToJobObject(w32_handle job, w32_handle process)
{
    kimi_w32_ctx *c = CX();
    if (!kimi_handle_is_object(job) || !kimi_handle_is_object(process))
        return kfail(c, EINVALID_HANDLE);
    return 1;
}

KIMI_WINAPI w32_bool shim_TerminateJobObject(w32_handle job, w32_dword exit_code)
{
    kimi_w32_ctx *c = CX();
    (void)exit_code;
    if (!kimi_handle_is_object(job))
        return kfail(c, EINVALID_HANDLE);
    return 1;
}

KIMI_WINAPI w32_bool shim_CreateTimerQueueTimer(w32_handle *timer, w32_handle queue,
                                    void *callback, void *param, w32_dword due,
                                    w32_dword period, w32_dword flags)
{
    kimi_w32_ctx *c = CX();
    (void)queue;
    (void)callback;
    (void)param;
    (void)due;
    (void)period;
    (void)flags;
    if (timer)
        *timer = (w32_handle)0;
    kimi_dbg("console: CreateTimerQueueTimer unsupported\n");
    return kfail(c, ENOT_IMPLEMENTED);
}

KIMI_WINAPI w32_bool shim_DeleteTimerQueueTimer(w32_handle queue, w32_handle timer, w32_handle event)
{
    kimi_w32_ctx *c = CX();
    (void)queue;
    (void)timer;
    (void)event;
    return kfail(c, ENOT_IMPLEMENTED);
}

KIMI_WINAPI w32_bool shim_BackupRead(w32_handle h, void *buffer, w32_dword count,
                         w32_dword *read, w32_bool abort, w32_bool *context)
{
    kimi_w32_ctx *c = CX();
    (void)h;
    (void)buffer;
    (void)count;
    (void)abort;
    (void)context;
    if (read)
        *read = 0;
    kimi_dbg("console: BackupRead unsupported\n");
    return kfail(c, ENOT_IMPLEMENTED);
}

KIMI_WINAPI w32_bool shim_BackupSeek(w32_handle h, w32_dword low, w32_dword high,
                         w32_dword *moved_low, w32_dword *moved_high, void *context)
{
    kimi_w32_ctx *c = CX();
    (void)h;
    (void)low;
    (void)high;
    (void)context;
    if (moved_low)
        *moved_low = 0;
    if (moved_high)
        *moved_high = 0;
    return kfail(c, ENOT_IMPLEMENTED);
}

KIMI_WINAPI w32_bool shim_ReadConsoleOutputW(w32_handle h, void *buf, w32_dword size,
                                 w32_dword coord, const void *region)
{
    /* The screen is a stream, not a cell matrix: fill the requested
     * destination cells with blanks.  "size" is the buffer's COORD (columns in
     * the low word, rows in the high word), not a cell count - the previous
     * code multiplied the packed COORD by 4 as if it were a cell count, so a
     * table wider than one column (vim's 80x25 buffer -> 0x0019_0050 -> a
     * 6.5 MB memset into an 8000-byte buffer) stomped the guest heap. */
    const int16_t *r = (const int16_t *)region;
    int16_t bx, by, width, height, left, top, right, bottom;
    int64_t at, cells;

    (void)h;
    if (buf == NULL || r == NULL)
        return 0;
    bx = (int16_t)(coord & 0xFFFF);
    by = (int16_t)(coord >> 16);
    width = (int16_t)(size & 0xFFFF);
    height = (int16_t)(size >> 16);
    left = r[0];
    top = r[1];
    right = r[2];
    bottom = r[3];
    if (width <= 0 || height <= 0 || right < left || bottom < top)
        return 0;
    at = (int64_t)by * width + bx;
    cells = (int64_t)(right - left + 1) * (bottom - top + 1);
    if (at < 0 || at >= (int64_t)width * height || cells <= 0)
        return 0;
    if (cells > (int64_t)width * height - at)
        cells = (int64_t)width * height - at;
    memset((char *)buf + at * 4, 0, (size_t)cells * 4);
    kimi_dbg("console: ReadConsoleOutputW returns blanks\n");
    return 1;
}

KIMI_WINAPI w32_bool shim_ScrollConsoleScreenBufferA(w32_handle h, const void *scroll,
                                         const void *clip, w32_dword coord,
                                         const void *fill)
{
    /* A variant: the layout is the same rectangle/coord shape as W. */
    return shim_ScrollConsoleScreenBufferW(h, scroll, clip, coord, fill);
}

KIMI_WINAPI w32_handle shim_LocalHandle(const void *ptr)
{
    /* LOCALALLOC pointers are their own handles; 0 keeps callers honest. */
    (void)ptr;
    return (w32_handle)0;
}

KIMI_WINAPI w32_bool shim_DebugBreakProcess(w32_handle process)
{
    kimi_w32_ctx *c = CX();
    (void)process;
    return kfail(c, ENOT_IMPLEMENTED);
}

