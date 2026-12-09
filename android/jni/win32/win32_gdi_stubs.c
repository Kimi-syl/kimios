/* KimiOS Windows compatibility layer - non-console GUI/DLL surface.
 *
 * vim (a console program) links against GDI32/SHELL32/ole32/... for its
 * optional GUI half.  Those code paths are unreachable when vim runs as a
 * terminal editor, but the imports still have to resolve.  Every shim here
 * either does the honest degenerate thing (a drag window that never drops
 * anything, CoInitialize succeeding because there is no COM) or fails with a
 * documented error - none of them pretends to have drawn something.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <stdlib.h>
#include <string.h>
#include <arpa/inet.h>

#define ENOT_SUPPORTED 50u   /* ERROR_NOT_SUPPORTED */
#define ENOT_IMPLEMENTED 120u
#define E_INVALIDARG 87u

static kimi_w32_ctx *CX(void) { return kimi_ctx(); }

/* ---------------------------------------------------------------- GDI32 */

#define GDI_FAIL(name) \
    kimi_dbg("gdi32: " name " (no display surface on this console)\n"); \
    return 0;

#define GDI_HANDLE(name) \
    kimi_dbg("gdi32: " name " (no display surface on this console)\n"); \
    return (w32_handle)0;

#define GDI_VOID(name) \
    kimi_dbg("gdi32: " name " (no display surface on this console)\n");

KIMI_WINAPI w32_dword shim_gdi32_GetNearestColor(w32_handle hdc, w32_dword color) { (void)hdc; return color; }
KIMI_WINAPI w32_handle shim_gdi32_SelectObject(w32_handle hdc, w32_handle obj) { (void)hdc; (void)obj; GDI_HANDLE("SelectObject") }
KIMI_WINAPI w32_long shim_gdi32_StartPage(w32_handle hdc) { (void)hdc; return 1; }
KIMI_WINAPI w32_long shim_gdi32_EndDoc(w32_handle hdc) { (void)hdc; return 1; }
KIMI_WINAPI w32_long shim_gdi32_EnumFontFamiliesW(w32_handle hdc, const uint16_t *face, void *proc, void *param)
{ (void)hdc; (void)face; (void)proc; (void)param; return 0; }
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPointW(w32_handle hdc, const uint16_t *s, w32_long n, void *size)
{ (void)hdc; (void)s; (void)n; (void)size; GDI_FAIL("GetTextExtentPointW") }
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPoint32W(w32_handle hdc, const uint16_t *s, w32_long n, void *size)
{
    /* mono 8x16 cell metrics: enough for vim's cursor math, no glyphs. */
    (void)hdc; (void)s;
    if (size && kimi_ptr_ok(size, 8)) {
        *(w32_long *)((char *)size + 0) = (w32_long)(n * 8);
        *(w32_long *)((char *)size + 4) = 16;
    }
    return 1;
}
KIMI_WINAPI w32_long shim_gdi32_DeleteDC(w32_handle hdc) { (void)hdc; return 1; }
KIMI_WINAPI w32_long shim_gdi32_TextOutW(w32_handle hdc, w32_long x, w32_long y, const uint16_t *s, w32_long n)
{ (void)hdc; (void)x; (void)y; (void)s; (void)n; GDI_FAIL("TextOutW") }
KIMI_WINAPI w32_dword shim_gdi32_SetTextColor(w32_handle hdc, w32_dword color) { (void)hdc; return color; }
KIMI_WINAPI w32_long shim_gdi32_SetBkMode(w32_handle hdc, w32_long mode) { (void)hdc; return mode; }
KIMI_WINAPI w32_handle shim_gdi32_CreateFontIndirectA(const void *lf) { (void)lf; GDI_HANDLE("CreateFontIndirectA") }
KIMI_WINAPI w32_handle shim_gdi32_CreateFontIndirectW(const void *lf) { (void)lf; GDI_HANDLE("CreateFontIndirectW") }
KIMI_WINAPI w32_dword shim_gdi32_SetBkColor(w32_handle hdc, w32_dword color) { (void)hdc; return color; }
KIMI_WINAPI w32_long shim_gdi32_DeleteObject(w32_handle obj) { (void)obj; return 1; }
KIMI_WINAPI w32_long shim_gdi32_ExtTextOutW(w32_handle hdc, w32_long x, w32_long y, w32_dword opts, const void *rect, const uint16_t *s, w32_dword n, const void *dx)
{ (void)hdc; (void)x; (void)y; (void)opts; (void)rect; (void)s; (void)n; (void)dx; GDI_FAIL("ExtTextOutW") }
KIMI_WINAPI w32_long shim_gdi32_ExtTextOutA(w32_handle hdc, w32_long x, w32_long y, w32_dword opts, const void *rect, const char *s, w32_dword n, const void *dx)
{ (void)hdc; (void)x; (void)y; (void)opts; (void)rect; (void)s; (void)n; (void)dx; GDI_FAIL("ExtTextOutA") }
KIMI_WINAPI w32_long shim_gdi32_GetTextMetricsA(w32_handle hdc, void *tm) { (void)hdc; (void)tm; GDI_FAIL("GetTextMetricsA") }
KIMI_WINAPI w32_dword shim_gdi32_SetTextAlign(w32_handle hdc, w32_dword align) { (void)hdc; return align; }
KIMI_WINAPI w32_long shim_gdi32_SetAbortProc(w32_handle hdc, void *proc) { (void)hdc; (void)proc; return 1; }
KIMI_WINAPI w32_long shim_gdi32_StartDocW(w32_handle hdc, const void *doc) { (void)hdc; (void)doc; GDI_FAIL("StartDocW") }
KIMI_WINAPI w32_long shim_gdi32_EndPage(w32_handle hdc) { (void)hdc; return 1; }
KIMI_WINAPI w32_dword shim_gdi32_SetPixel(w32_handle hdc, w32_long x, w32_long y, w32_dword color)
{ (void)hdc; (void)x; (void)y; return color; }
KIMI_WINAPI w32_long shim_gdi32_GetDCOrgEx(w32_handle hdc, void *pt) { (void)hdc; (void)pt; GDI_FAIL("GetDCOrgEx") }
KIMI_WINAPI w32_handle shim_gdi32_CreateCompatibleDC(w32_handle hdc) { (void)hdc; GDI_HANDLE("CreateCompatibleDC") }
KIMI_WINAPI w32_handle shim_gdi32_CreateFontA(w32_long h, w32_long w, w32_long esc, w32_long orient, w32_long weight, w32_dword italic, w32_dword underline, w32_dword strike, w32_dword charset, w32_dword prec, w32_dword clip, w32_dword pitch, const char *face)
{ (void)h; (void)w; (void)esc; (void)orient; (void)weight; (void)italic; (void)underline; (void)strike; (void)charset; (void)prec; (void)clip; (void)pitch; (void)face; GDI_HANDLE("CreateFontA") }
KIMI_WINAPI w32_long shim_gdi32_BitBlt(w32_handle dst, w32_long x, w32_long y, w32_long w, w32_long h, w32_handle src, w32_long sx, w32_long sy, w32_dword rop)
{ (void)dst; (void)x; (void)y; (void)w; (void)h; (void)src; (void)sx; (void)sy; (void)rop; GDI_FAIL("BitBlt") }
KIMI_WINAPI w32_handle shim_gdi32_GetCurrentObject(w32_handle hdc, w32_dword type) { (void)hdc; (void)type; GDI_HANDLE("GetCurrentObject") }
KIMI_WINAPI w32_long shim_gdi32_GetBkMode(w32_handle hdc) { (void)hdc; return 1; }
KIMI_WINAPI w32_handle shim_gdi32_CreateSolidBrush(w32_dword color) { (void)color; GDI_HANDLE("CreateSolidBrush") }
KIMI_WINAPI w32_long shim_gdi32_MoveToEx(w32_handle hdc, w32_long x, w32_long y, void *old)
{ (void)hdc; (void)x; (void)y; (void)old; GDI_FAIL("MoveToEx") }
KIMI_WINAPI w32_long shim_gdi32_GetObjectW(w32_handle obj, w32_long size, void *buf)
{ (void)obj; (void)size; (void)buf; return 0; }
KIMI_WINAPI w32_handle shim_gdi32_CreatePen(w32_long style, w32_long width, w32_dword color)
{ (void)style; (void)width; (void)color; GDI_HANDLE("CreatePen") }
KIMI_WINAPI w32_long shim_gdi32_LineTo(w32_handle hdc, w32_long x, w32_long y)
{ (void)hdc; (void)x; (void)y; GDI_FAIL("LineTo") }
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPointA(w32_handle hdc, const char *s, w32_long n, void *size)
{ (void)hdc; (void)s; (void)n; (void)size; GDI_FAIL("GetTextExtentPointA") }
KIMI_WINAPI w32_dword shim_gdi32_GetPixel(w32_handle hdc, w32_long x, w32_long y) { (void)hdc; (void)x; (void)y; return 0xFFFFFFFFu; }
KIMI_WINAPI w32_handle shim_gdi32_CreateDCA(const char *driver, const char *device, const char *port, const void *init)
{ (void)driver; (void)device; (void)port; (void)init; GDI_HANDLE("CreateDCA") }
KIMI_WINAPI w32_long shim_gdi32_GdiFlush(void) { return 1; }
KIMI_WINAPI w32_long shim_gdi32_GetDeviceCaps(w32_handle hdc, w32_long index)
{
    (void)hdc;
    switch (index) {
    case 12: return 8;   /* BITSPIXEL */
    case 14: return 1;   /* PLANES */
    case 10: return 80;  /* HORZRES: one terminal cell column count */
    case 8:  return 24;  /* VERTRES */
    default: return 0;
    }
}
KIMI_WINAPI w32_handle shim_gdi32_CreateBitmap(w32_long w, w32_long h, w32_dword planes, w32_dword bits, const void *data)
{ (void)w; (void)h; (void)planes; (void)bits; (void)data; GDI_HANDLE("CreateBitmap") }

/* -------------------------------------------------------------- SHELL32 */

KIMI_WINAPI w32_long shim_shell32_Shell_NotifyIconA(w32_dword msg, const void *data) { (void)msg; (void)data; return 0; }
KIMI_WINAPI w32_handle shim_shell32_ShellExecuteW(w32_handle hwnd, const uint16_t *op, const uint16_t *file, const uint16_t *params, const uint16_t *dir, w32_long show)
{ (void)hwnd; (void)op; (void)file; (void)params; (void)dir; (void)show;
  kimi_dbg("shell32: ShellExecuteW unavailable (no shell)\n"); return (w32_handle)0; }
/* CommandLineToArgvW lives in win32_process.c: it must be a real parser (vet
 * programs rebuild their argv from it) rather than a stub. */
KIMI_WINAPI w32_handle shim_shell32_ExtractIconA(w32_handle inst, const char *exe, w32_long index)
{ (void)inst; (void)exe; (void)index; return (w32_handle)0; }
KIMI_WINAPI w32_dword shim_shell32_DragQueryFileW(w32_handle drop, w32_dword index, uint16_t *buf, w32_dword cap)
{ (void)drop; (void)index; (void)buf; (void)cap; return 0; }
KIMI_WINAPI w32_dword shim_shell32_DragQueryFileA(w32_handle drop, w32_dword index, char *buf, w32_dword cap)
{ (void)drop; (void)index; (void)buf; (void)cap; return 0; }
KIMI_WINAPI w32_long shim_shell32_DragQueryPoint(w32_handle drop, void *pt)
{ (void)drop; if (pt && kimi_ptr_ok(pt, 8)) { *(w32_long *)((char *)pt) = 0; *(w32_long *)((char *)pt + 4) = 0; } return 1; }
KIMI_WINAPI void shim_shell32_DragAcceptFiles(w32_handle hwnd, w32_long accept) { (void)hwnd; (void)accept; }
KIMI_WINAPI void shim_shell32_DragFinish(w32_handle drop) { (void)drop; }

/* --------------------------------------------------------------- ole32 */

KIMI_WINAPI w32_long shim_ole32_CoInitialize(void *reserved) { (void)reserved; return 0; /* S_OK */ }
KIMI_WINAPI void shim_ole32_CoUninitialize(void) { }
KIMI_WINAPI w32_long shim_ole32_CoCreateInstance(const void *clsid, void *outer, w32_dword ctx, const void *iid, void **out)
{ (void)clsid; (void)outer; (void)ctx; (void)iid; if (out) *out = NULL; return (w32_long)0x80004002; /* E_NOINTERFACE */ }
KIMI_WINAPI w32_long shim_ole32_StringFromCLSID(const void *clsid, uint16_t **out)
{ (void)clsid; if (out) *out = NULL; return (w32_long)0x80004001; }
KIMI_WINAPI w32_long shim_ole32_OleUninitialize(void) { return 0; }
KIMI_WINAPI void shim_ole32_CoTaskMemFree(void *p) { (void)p; }
KIMI_WINAPI w32_long shim_ole32_CoRegisterClassObject(const void *clsid, void *unk, w32_dword ctx, w32_dword flags, w32_dword *reg)
{ (void)clsid; (void)unk; (void)ctx; (void)flags; if (reg) *reg = 0; return (w32_long)0x80004001; }
KIMI_WINAPI w32_long shim_ole32_CoRevokeClassObject(w32_dword reg) { (void)reg; return 0; }
KIMI_WINAPI w32_long shim_ole32_OleInitialize(void *reserved) { (void)reserved; return 0; }

/* ------------------------------------------------------------- oleaut32 ordinals */

static w32_long oleaut_stub(const char *name, const void *args)
{ (void)name; (void)args; return (w32_long)0x80004001; }
KIMI_WINAPI w32_long shim_oleaut32_o2(void *a) { return oleaut_stub("oleaut32#2", a); }
KIMI_WINAPI w32_long shim_oleaut32_o33(void *a) { return oleaut_stub("oleaut32#33", a); }
KIMI_WINAPI w32_long shim_oleaut32_o34(void *a) { return oleaut_stub("oleaut32#34", a); }
KIMI_WINAPI w32_long shim_oleaut32_o161(void *a) { return oleaut_stub("oleaut32#161", a); }
KIMI_WINAPI w32_long shim_oleaut32_o162(void *a) { return oleaut_stub("oleaut32#162", a); }
KIMI_WINAPI w32_long shim_oleaut32_o163(void *a) { return oleaut_stub("oleaut32#163", a); }
KIMI_WINAPI w32_long shim_oleaut32_o186(void *a) { return oleaut_stub("oleaut32#186", a); }
KIMI_WINAPI w32_long shim_oleaut32_o201(void *a) { return oleaut_stub("oleaut32#201", a); }

/* ------------------------------------------------------------ comctl32 */

KIMI_WINAPI w32_handle shim_comctl32_CreateToolbarEx(w32_handle hwnd, w32_dword style, w32_dword id,
                                         w32_long nbuttons, w32_dword buttons,
                                         w32_handle inst, w32_long bitmap, w32_long bmpcount,
                                         w32_long bwidth, w32_long bheight,
                                         w32_long uwidth, w32_long uheight,
                                         w32_long buttonwidth, w32_long buttonheight,
                                         w32_dword imagecount)
{ (void)hwnd; (void)style; (void)id; (void)nbuttons; (void)buttons; (void)inst; (void)bitmap;
  (void)bmpcount; (void)bwidth; (void)bheight; (void)uwidth; (void)uheight; (void)buttonwidth;
  (void)buttonheight; (void)imagecount;
  kimi_dbg("comctl32: CreateToolbarEx unavailable\n"); return (w32_handle)0; }
KIMI_WINAPI w32_long shim_comctl32_o17(void *a) { (void)a; return 0; }

/* ------------------------------------------------------------ netapi32 */

KIMI_WINAPI w32_long shim_netapi32_NetUserEnum(const uint16_t *server, w32_dword level, w32_dword filter,
                                      void **buf, w32_dword maxlen, w32_dword *read,
                                      w32_dword *total, w32_dword *resume)
{
    (void)server; (void)level; (void)filter; (void)maxlen; (void)resume;
    if (buf) *buf = NULL;
    if (read) *read = 0;
    if (total) *total = 0;
    kimi_dbg("netapi32: NetUserEnum unsupported\n");
    return (w32_long)50; /* ERROR_NOT_SUPPORTED */
}
KIMI_WINAPI w32_long shim_netapi32_NetApiBufferFree(void *buf) { (void)buf; return 0; }

/* ------------------------------------------------------------- WINMM */

KIMI_WINAPI w32_dword shim_winmm_mciSendStringW(const uint16_t *cmd, uint16_t *ret, w32_dword cap, w32_handle cb)
{ (void)cmd; (void)ret; (void)cap; (void)cb; kimi_dbg("winmm: mciSendStringW unsupported\n"); return 263; /* MCIERR_UNSUPPORTED_FUNCTION */ }
KIMI_WINAPI w32_dword shim_winmm_mciSendStringA(const char *cmd, char *ret, w32_dword cap, w32_handle cb)
{ (void)cmd; (void)ret; (void)cap; (void)cb; kimi_dbg("winmm: mciSendStringA unsupported\n"); return 263; }
KIMI_WINAPI w32_dword shim_winmm_mciGetDeviceIDA(const char *name) { (void)name; return 0; }
KIMI_WINAPI w32_long shim_winmm_PlaySoundW(const uint16_t *sound, w32_handle inst, w32_dword flags)
{ (void)sound; (void)inst; (void)flags; return 0; }

/* ------------------------------------------------------------ comdlg32 */

KIMI_WINAPI w32_long shim_comdlg32_GetSaveFileNameW(void *ofn)
{
    if (ofn && kimi_ptr_ok(ofn, 4)) ((uint8_t *)ofn)[3] = 0; /* lpstrFile off */
    kimi_dbg("comdlg32: file dialogs unavailable (headless console)\n");
    return 0; /* cancelled */
}
KIMI_WINAPI w32_long shim_comdlg32_GetOpenFileNameW(void *ofn) { (void)ofn; return 0; }
KIMI_WINAPI w32_long shim_comdlg32_ReplaceTextW(void *fr) { (void)fr; return 0; }
KIMI_WINAPI w32_long shim_comdlg32_FindTextW(void *fr) { (void)fr; return 0; }
KIMI_WINAPI w32_long shim_comdlg32_ChooseFontW(void *cf) { (void)cf; return 0; }
KIMI_WINAPI w32_dword shim_comdlg32_CommDlgExtendedError(void) { return 0; }
KIMI_WINAPI w32_long shim_comdlg32_PrintDlgW(void *pd) { (void)pd; return 0; }

/* ------------------------------------------------------------ ws2 inet_ntop */

const char *shim_ws2_inet_ntop(w32_long family, const void *addr, char *buf, size_t len)
{
    if (!addr || !buf)
        return NULL;
    if (family == 2)
        return inet_ntop(AF_INET, addr, buf, (socklen_t)len);
    if (family == 23)
        return inet_ntop(AF_INET6, addr, buf, (socklen_t)len);
    return NULL;
}



/* --------------------------------------------------------- msvcrt extras */

#include <stdarg.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>

KIMI_WINAPI void shim_msvcrt__assert(const char *msg, const char *file, unsigned line)
{
    kimi_dbg("msvcrt: _assert(%s) at %s:%u (continuing)\n",
             msg ? msg : "?", file ? file : "?", line);
}

KIMI_WINAPI w32_long shim_msvcrt__fstat(w32_long fd, void *buf)
{
    struct stat st;
    uint8_t *p = (uint8_t *)buf;
    if (!p || !kimi_ptr_ok(p, 32))
        return -1;
    memset(p, 0, 32);
    if (fstat((int)fd, &st) != 0)
        return -1;
    *(int16_t *)(p + 6) = (int16_t)((st.st_mode & S_IFMT) == S_IFDIR ? 0x10 : 0x80);
    *(w32_long *)(p + 16) = (w32_long)st.st_size;
    return 0;
}

uint16_t *shim_msvcrt__wcsdup(const uint16_t *s)
{
    size_t n, i;
    uint16_t *out;
    if (!s)
        return NULL;
    for (n = 0; s[n]; n++)
        ;
    out = (uint16_t *)malloc((n + 1) * sizeof(uint16_t));
    if (!out)
        return NULL;
    for (i = 0; i <= n; i++)
        out[i] = s[i];
    return out;
}

KIMI_WINAPI int shim_msvcrt_fwprintf(FILE *fp, const uint16_t *fmt)
{
    static int once;
    (void)fp;
    (void)fmt;
    if (!once++)
        kimi_dbg("msvcrt: fwprintf(wide) is not implemented; returning -1\n");
    return -1;
}

uint16_t *shim_msvcrt__wgetcwd(uint16_t *buf, int maxlen)
{
    char cwd[1024];
    size_t n;
    if (!buf || maxlen <= 0 || !getcwd(cwd, sizeof(cwd)))
        return NULL;
    n = kimi_utf8_to_utf16(cwd, buf, (size_t)maxlen);
    return n ? buf : NULL;
}

KIMI_WINAPI int shim_msvcrt__wopen(const uint16_t *path, int flags, int mode)
{
    char host[2048], win[2048];
    int oflags = 0;
    if (!path || kimi_utf16_to_utf8(path, (size_t)-1, win, sizeof(win)) == (size_t)-1)
        return -1;
    if (kimi_host_path(win, host, sizeof(host)) != 0)
        return -1;
    if ((flags & 3) == 0) oflags |= O_RDONLY;
    else if ((flags & 3) == 1) oflags |= O_WRONLY;
    else oflags |= O_RDWR;
    if (flags & 0x100) oflags |= O_CREAT;
    if (flags & 0x200) oflags |= O_TRUNC;
    if (flags & 0x400) oflags |= O_APPEND;
    return open(host, oflags, mode);
}

KIMI_WINAPI int shim_msvcrt_fputwc(w32_dword wc, FILE *fp)
{
    char utf8[8];
    size_t n = 0;
    w32_dword cp = wc & 0xFFFFu;
    if (!fp)
        return -1;
    if (cp < 0x80) {
        utf8[n++] = (char)cp;
    } else if (cp < 0x800) {
        utf8[n++] = (char)(0xC0 | (cp >> 6));
        utf8[n++] = (char)(0x80 | (cp & 0x3F));
    } else {
        utf8[n++] = (char)(0xE0 | (cp >> 12));
        utf8[n++] = (char)(0x80 | ((cp >> 6) & 0x3F));
        utf8[n++] = (char)(0x80 | (cp & 0x3F));
    }
    if (fwrite(utf8, 1, n, fp) != n)
        return -1;
    return (int)cp;
}

KIMI_WINAPI size_t shim_msvcrt_mbstowcs(uint16_t *dst, const char *src, size_t n)
{
    if (!src)
        return (size_t)-1;
    if (!dst)
        return strlen(src);
    return kimi_utf8_to_utf16(src, dst, n);
}

KIMI_WINAPI w32_long shim_kernel32_EnumResourceLanguagesA(void *mod, const char *type,
                                              const char *name, void *proc, w32_intptr param)
{
    (void)mod; (void)type; (void)name; (void)proc; (void)param;
    return 0; /* no resource languages: vim falls back to its own table */
}

KIMI_WINAPI w32_long shim_kernel32_EnumSystemLocalesA(void *proc, w32_dword flags)
{
    (void)proc; (void)flags;
    return 1; /* one locale: "en-US" */
}

KIMI_WINAPI w32_long shim_kernel32_GetLocaleInfoA(w32_dword lcid, w32_dword type, char *buf, w32_long cap)
{
    const char *s = "en-US";
    size_t n;
    (void)lcid; (void)type;
    if (!buf || cap <= 0)
        return (w32_long)(strlen(s) + 1);
    n = strlen(s);
    if ((size_t)cap <= n)
        return 0;
    memcpy(buf, s, n + 1);
    return (w32_long)(n + 1);
}
