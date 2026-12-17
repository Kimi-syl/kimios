/* KimiOS Windows compatibility layer - interactive console surface.
 *
 * The guest's "console" is the terminal the KimiOS UI already provides: the
 * VT screen the shell and editors draw into.  Emulating a Windows screen
 * buffer would be wrong here (and expensive); instead every console API is
 * translated to the ANSI stream the terminal already parses:
 *
 *   SetConsoleTextAttribute    -> SGR colour
 *   SetConsoleCursorPosition   -> CSI row;col H
 *   Fill/WriteConsoleOutput*   -> cursor move + characters
 *   WriteConsoleW/A            -> UTF-8 text (existing shim)
 *   ReadConsoleA/W             -> stdin bytes/line honouring ENABLE_LINE_INPUT
 *
 * Geometry is NOT invented: it is taken from the terminal (ioctl TIOCGWINSZ
 * when stdout is a tty), then COLUMNS/LINES, then the KIMIOS_CONSOLE_COLS/
 * ROWS overrides the UI sets, and only then a conservative 80x24.  The
 * emulator reports its real rows/cols this way.
 *
 * Anything that cannot be honoured faithfully fails loudly with
 * ERROR_CALL_NOT_IMPLEMENTED and a KIMI_W32_EXIT_TRACE-style trace: a silent
 * success with wrong data is the one outcome that is never acceptable.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>

#define ENABLE_PROCESSED_INPUT      0x0001u
#define ENABLE_LINE_INPUT           0x0002u
#define ENABLE_ECHO_INPUT           0x0004u
#define ENABLE_VIRTUAL_TERMINAL_INPUT 0x0200u
#define ENABLE_PROCESSED_OUTPUT     0x0001u
#define ENABLE_WRAP_AT_EOL_OUTPUT   0x0002u
#define ENABLE_VIRTUAL_TERMINAL_PROCESSING 0x0004u

/* WriteFile is the one sink that already knows about capture files and
 * the terminal; console output goes through it. */
KIMI_WINAPI w32_bool shim_WriteFile(w32_handle h, const void *buf, w32_dword len,
                                    w32_dword *written, void *ov);

#define DEFAULT_COLS 80
#define DEFAULT_ROWS 24

typedef struct kimi_console {
    int cols;
    int rows;
    int cur_x;              /* 0-based, like the guest COORD */
    int cur_y;
    uint16_t attr;          /* FOREGROUND_* | BACKGROUND_* */
    uint32_t in_mode;
    uint32_t out_mode;
    int cursor_size;        /* percentage, 1..100 */
    int cursor_visible;
    int inited;
    uint16_t last_attr;     /* attribute last emitted, to avoid SGR noise */
    int attr_dirty;
} kimi_console;

static kimi_console g_con;

/* ----------------------------------------------------------------- state */

static int con_env_int(const char *name, int lo, int hi, int dflt)
{
    const char *v = getenv(name);
    char *end = NULL;
    long n;

    if (!v || !*v)
        return dflt;
    n = strtol(v, &end, 10);
    if (!end || *end || n < lo || n > hi)
        return dflt;
    return (int)n;
}

void kimi_console_init(void)
{
    struct winsize ws;

    if (g_con.inited)
        return;
    g_con.cols = 0;
    g_con.rows = 0;
    g_con.cur_x = 0;
    g_con.cur_y = 0;
    g_con.attr = 7; /* FOREGROUND_RED|GREEN|BLUE (grey on black) */
    g_con.in_mode = ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;
    g_con.out_mode = ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT |
                     ENABLE_VIRTUAL_TERMINAL_PROCESSING;
    g_con.cursor_size = 25;
    g_con.cursor_visible = 1;
    g_con.attr_dirty = 0;

    /* The UI and the shell export the real terminal geometry; ioctl is the
     * truthful source when stdout is the terminal itself. */
    if (isatty(1) && ioctl(1, TIOCGWINSZ, &ws) == 0) {
        g_con.cols = (int)ws.ws_col;
        g_con.rows = (int)ws.ws_row;
    }
    if (g_con.cols <= 0 || g_con.rows <= 0) {
        g_con.cols = con_env_int("KIMIOS_CONSOLE_COLS", 1, 1000, 0);
        if (g_con.cols <= 0)
            g_con.cols = con_env_int("KIMI_CONSOLE_COLS", 1, 1000, 0);
        if (g_con.cols <= 0)
            g_con.cols = con_env_int("COLUMNS", 1, 1000, DEFAULT_COLS);
        g_con.rows = con_env_int("KIMIOS_CONSOLE_ROWS", 1, 1000, 0);
        if (g_con.rows <= 0)
            g_con.rows = con_env_int("KIMI_CONSOLE_ROWS", 1, 1000, 0);
        if (g_con.rows <= 0)
            g_con.rows = con_env_int("LINES", 1, 1000, DEFAULT_ROWS);
    }
    g_con.inited = 1;
    kimi_dbg("console: geometry %dx%d (tty=%d)\n", g_con.cols, g_con.rows,
             isatty(1) ? 1 : 0);
}

/* Accessors used by the pre-existing shims in win32_kernel32.c/ext2.c. */
int kimi_console_cols(void)
{
    kimi_console_init();
    return g_con.cols;
}

int kimi_console_rows(void)
{
    kimi_console_init();
    return g_con.rows;
}

/* ------------------------------------------------------------- emissions */

/* Write raw bytes to the console.  Console handles are resolved by the
 * existing WriteFile shim, so the bytes reach the same stream the program
 * itself writes to (the terminal, or the capture file during a run). */
static int con_write(w32_handle h, const char *s, size_t n)
{
    w32_dword wrote = 0;
    if (!n)
        return 1;
    return (int)shim_WriteFile(h, s, (w32_dword)n, &wrote, NULL);
}

static int con_puts(w32_handle h, const char *s)
{
    return con_write(h, s, strlen(s));
}

static void con_emit_attr(w32_handle h)
{
    char sgr[32];
    int fg, bg, bright_fg, bright_bg;

    kimi_console_init();
    if (!g_con.attr_dirty || g_con.last_attr == g_con.attr)
        return;
    fg = g_con.attr & 7;
    bright_fg = (g_con.attr & 8) ? 1 : 0;
    bg = (g_con.attr >> 4) & 7;
    bright_bg = (g_con.attr & 0x80) ? 1 : 0;
    /* Windows colour bits are BGR, ANSI is RGB: map each bit. */
    {
        int ansi_fg = 30 + ((fg & 4) ? 1 : 0) + ((fg & 2) ? 2 : 0) + ((fg & 1) ? 4 : 0);
        int ansi_bg = 40 + ((bg & 4) ? 1 : 0) + ((bg & 2) ? 2 : 0) + ((bg & 1) ? 4 : 0);
        snprintf(sgr, sizeof(sgr), "\x1b[%d;%d;%dm",
                 bright_fg ? 1 : 0, ansi_fg + (bright_fg ? 60 : 0),
                 ansi_bg + (bright_bg ? 60 : 0));
        /* The above encodes brightness twice; use clean SGR instead. */
        snprintf(sgr, sizeof(sgr), "\x1b[%d;%d;%dm",
                 (bright_fg || bright_bg) ? 1 : 0, ansi_fg, ansi_bg);
    }
    con_puts(h, sgr);
    g_con.last_attr = g_con.attr;
    g_con.attr_dirty = 0;
}

void kimi_console_set_attr(w32_handle h, uint16_t attr)
{
    kimi_console_init();
    g_con.attr = attr;
    g_con.attr_dirty = 1;
    con_emit_attr(h);
}

void kimi_console_set_cursor(w32_handle h, int x, int y)
{
    char s[32];
    kimi_console_init();
    if (x < 0)
        x = 0;
    if (y < 0)
        y = 0;
    if (x >= g_con.cols)
        x = g_con.cols - 1;
    if (y >= g_con.rows)
        y = g_con.rows - 1;
    g_con.cur_x = x;
    g_con.cur_y = y;
    snprintf(s, sizeof(s), "\x1b[%d;%dH", y + 1, x + 1);
    con_puts(h, s);
}

/* Console text: UTF-16 units -> UTF-8, at the current attribute. */
void kimi_console_put_units(w32_handle h, const uint16_t *units, size_t n)
{
    char utf8[8192];
    size_t o = 0, i;

    kimi_console_init();
    con_emit_attr(h);
    for (i = 0; i < n; i++) {
        uint32_t cp = units[i];
        if (cp >= 0xD800 && cp <= 0xDBFF && i + 1 < n) {
            uint32_t lo = units[i + 1];
            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                i++;
            }
        }
        if (o + 4 >= sizeof(utf8)) {
            con_write(h, utf8, o);
            o = 0;
        }
        if (cp < 0x80) {
            utf8[o++] = (char)cp;
        } else if (cp < 0x800) {
            utf8[o++] = (char)(0xC0 | (cp >> 6));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        } else if (cp < 0x10000) {
            utf8[o++] = (char)(0xE0 | (cp >> 12));
            utf8[o++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        } else {
            utf8[o++] = (char)(0xF0 | (cp >> 18));
            utf8[o++] = (char)(0x80 | ((cp >> 12) & 0x3F));
            utf8[o++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            utf8[o++] = (char)(0x80 | (cp & 0x3F));
        }
    }
    if (o)
        con_write(h, utf8, o);
}

void kimi_console_put_bytes(w32_handle h, const char *s, size_t n)
{
    kimi_console_init();
    con_emit_attr(h);
    con_write(h, s, n);
}

uint16_t kimi_console_attr(void)
{
    kimi_console_init();
    return g_con.attr;
}

int kimi_console_cursor(int *x, int *y)
{
    kimi_console_init();
    if (x)
        *x = g_con.cur_x;
    if (y)
        *y = g_con.cur_y;
    return 0;
}

void kimi_console_set_mode_in(uint32_t mode)
{
    kimi_console_init();
    g_con.in_mode = mode;
}

void kimi_console_set_mode_out(uint32_t mode)
{
    kimi_console_init();
    g_con.out_mode = mode;
}

uint32_t kimi_console_mode_in(void)
{
    kimi_console_init();
    return g_con.in_mode;
}

uint32_t kimi_console_mode_out(void)
{
    kimi_console_init();
    return g_con.out_mode;
}

void kimi_console_set_cursor_info(int size, int visible)
{
    kimi_console_init();
    g_con.cursor_size = size;
    g_con.cursor_visible = visible;
}

int kimi_console_cursor_info(int *size, int *visible)
{
    kimi_console_init();
    if (size)
        *size = g_con.cursor_size;
    if (visible)
        *visible = g_con.cursor_visible;
    return 0;
}

void kimi_console_set_geometry(int cols, int rows)
{
    kimi_console_init();
    if (cols > 0)
        g_con.cols = cols;
    if (rows > 0)
        g_con.rows = rows;
}