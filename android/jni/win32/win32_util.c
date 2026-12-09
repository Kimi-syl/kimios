/* KimiOS Windows compatibility layer - host utilities.
 *
 * Everything in this file is a host (SysV ABI) function: path translation,
 * command line parsing, minimal pointer validation, UTF conversion, the
 * environment table and debug tracing.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <ctype.h>
#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <sys/stat.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

kimi_w32_ctx g_kimi_ctx;

kimi_w32_ctx *kimi_ctx(void)
{
    return &g_kimi_ctx;
}

void kimi_ctx_set(kimi_w32_ctx *c)
{
    if (c)
        g_kimi_ctx = *c;
}

/* ------------------------------------------------------------------ errors */

int kimi_err(kimi_w32_ctx *c, int code, const char *fmt, ...)
{
    va_list ap;

    if (!c)
        c = &g_kimi_ctx;
    if (c->err && c->errlen) {
        size_t used = strlen(c->err);
        if (used + 1 < c->errlen) {
            va_start(ap, fmt);
            vsnprintf(c->err + used, c->errlen - used, fmt, ap);
            va_end(ap);
        }
    }
    return code;
}

/* ------------------------------------------------------------------ debug */

static int g_dbg;

void kimi_debug_init(void)
{
    const char *e = getenv("KIMI_WIN32_DEBUG");

    g_dbg = e && *e && *e != '0';
}

int kimi_dbg_enabled(void)
{
    return g_dbg;
}

void kimi_dbg(const char *fmt, ...)
{
    va_list ap;

    if (!g_dbg)
        return;
    va_start(ap, fmt);
    fputs("[win32] ", stderr);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
}

/* ------------------------------------------------------------------ paths */

/* Map a drive letter onto a host root.  Z: is always the host root (that is
 * how WSL exposes Linux paths); C:, D:, ... become /mnt/c, /mnt/d, ... when
 * that directory exists, which is where WSL mounts those drives.  On Android
 * no /mnt/<letter> exists, so the path falls back to the host root and a
 * Windows path simply loses its drive prefix. */
static int drive_root(char letter, char *out, size_t cap)
{
    char probe[32];
    struct stat st;

    if (letter == 'z' || letter == 'Z') {
        if (cap < 2)
            return -1;
        out[0] = '/';
        out[1] = '\0';
        return 0;
    }
    snprintf(probe, sizeof(probe), "/mnt/%c", (char)tolower((unsigned char)letter));
    if (stat(probe, &st) == 0 && S_ISDIR(st.st_mode)) {
        snprintf(out, cap, "%s", probe);
        return 0;
    }
    if (cap < 2)
        return -1;
    out[0] = '/';
    out[1] = '\0';
    return 0;
}

int kimi_host_path(const char *win, char *out, size_t cap)
{
    const char *p = win ? win : "";
    size_t j = 0;

    if (!out || cap == 0)
        return -1;

    /* Extended-length prefixes: \\?\C:\x and \\.\x both mean the plain path. */
    if (p[0] == '\\' && p[1] == '\\' && (p[2] == '?' || p[2] == '.') && p[3] == '\\')
        p += 4;
    else if (p[0] == '\\' && p[1] == '\\' && (p[2] == '?' || p[2] == '.') &&
             (p[3] == 'C' || p[3] == 'c') && p[4] == ':')
        p += 4; /* \\?\C:\... */

    if (p[0] && p[1] == ':') {
        char root[16];

        if (drive_root(p[0], root, sizeof(root)) == 0) {
            size_t rl = strlen(root);

            if (rl >= cap)
                return -1;
            memcpy(out, root, rl);
            j = rl;
            /* "C:relative" has no separator after the drive. */
            if (*p && *p != '\\' && *p != '/' && j + 1 < cap) {
                if (j && out[j - 1] != '/')
                    out[j++] = '/';
            }
        }
        p += 2;
    }

    for (; *p && j + 1 < cap; p++)
        out[j++] = (*p == '\\') ? '/' : *p;
    /* "/mnt/c" + "Users" would otherwise glue together. */
    if (j && out[j - 1] == '/' && j + 1 >= cap)
        j--;
    out[j] = '\0';
    if (j == 0) {
        out[0] = '.';
        out[1] = '\0';
    }
    return 0;
}

int kimi_win_path(const char *host, char *out, size_t cap)
{
    const char *p = host ? host : "";
    size_t j = 0;

    if (!out || cap < 4)
        return -1;
    if (p[0] == '/') {
        out[j++] = 'Z';
        out[j++] = ':';
    } else if (p[0] && p[1] == ':') {
        out[j++] = (char)(p[0] >= 'a' && p[0] <= 'z' ? p[0] - 32 : p[0]);
        out[j++] = ':';
        p += 2;
    } else {
        out[j++] = 'Z';
        out[j++] = ':';
    }
    for (; *p && j + 1 < cap; p++)
        out[j++] = (*p == '/') ? '\\' : *p;
    out[j] = '\0';
    return 0;
}

/* --------------------------------------------------------------- pointers */

static const kimi_region *find_region(uint64_t a)
{
    kimi_w32_ctx *c = &g_kimi_ctx;
    int i;

    for (i = 0; i < c->nregions; i++) {
        if (a >= c->regions[i].lo && a < c->regions[i].hi)
            return &c->regions[i];
    }
    return NULL;
}

void kimi_region_add(uint64_t lo, uint64_t len)
{
    kimi_w32_ctx *c = &g_kimi_ctx;

    if (!lo || !len)
        return;
    if (c->nregions >= KIMI_MAX_REGIONS) {
        kimi_dbg("region table full, %llu bytes not tracked\n",
                 (unsigned long long)len);
        return;
    }
    c->regions[c->nregions].lo = lo;
    c->regions[c->nregions].hi = lo + len;
    c->nregions++;
}

void kimi_region_del(uint64_t lo)
{
    kimi_w32_ctx *c = &g_kimi_ctx;
    int i;

    for (i = 0; i < c->nregions; i++) {
        if (lo >= c->regions[i].lo && lo < c->regions[i].hi) {
            c->regions[i] = c->regions[c->nregions - 1];
            c->nregions--;
            return;
        }
    }
}

int kimi_region_query(uint64_t lo, uint64_t *base, uint64_t *len)
{
    const kimi_region *r = find_region(lo);

    if (!r)
        return 0;
    if (base)
        *base = r->lo;
    if (len)
        *len = r->hi - r->lo;
    return 1;
}

int kimi_ptr_ok(const void *ptr, size_t len)
{
    uint64_t a = (uint64_t)(uintptr_t)ptr;
    const kimi_region *r;

    if (!ptr)
        return 0;
    if (len == 0)
        len = 1;
    if (a + len < a)
        return 0;
    /* Non-canonical and kernel-space addresses are never guest pointers. */
    if (a >= 0x0000800000000000ull)
        return 0;
    r = find_region(a);
    if (r && a + len <= r->hi)
        return 1;
    /* Guest heap blocks are host malloc()ed, hence outside every region. */
    if (kimi_heap_owns(ptr, len))
        return 1;
    if (!r)
        return g_kimi_ctx.nregions == 0; /* before any mapping exists */
    return 0;
}

size_t kimi_cstr_max(const char *s, size_t limit)
{
    size_t n = 0;

    if (!s)
        return 0;
    while (n < limit && s[n])
        n++;
    return n;
}

/* --------------------------------------------------------------- utf misc */

size_t kimi_utf8_to_utf16(const char *in, uint16_t *out, size_t cap)
{
    const unsigned char *s = (const unsigned char *)(in ? in : "");
    size_t n = 0;

    while (*s) {
        uint32_t cp = 0;
        int adv = 1;
        unsigned char b = s[0];

        if (b < 0x80) {
            cp = b;
        } else if ((b & 0xE0) == 0xC0 && (s[1] & 0xC0) == 0x80) {
            cp = (uint32_t)((b & 0x1Fu) << 6) | (s[1] & 0x3Fu);
            adv = 2;
        } else if ((b & 0xF0) == 0xE0 && (s[1] & 0xC0) == 0x80 &&
                   (s[2] & 0xC0) == 0x80) {
            cp = (uint32_t)((b & 0x0Fu) << 12) | (uint32_t)((s[1] & 0x3Fu) << 6) |
                 (s[2] & 0x3Fu);
            adv = 3;
        } else if ((b & 0xF8) == 0xF0 && (s[1] & 0xC0) == 0x80 &&
                   (s[2] & 0xC0) == 0x80 && (s[3] & 0xC0) == 0x80) {
            cp = (uint32_t)((b & 0x07u) << 18) | (uint32_t)((s[1] & 0x3Fu) << 12) |
                 (uint32_t)((s[2] & 0x3Fu) << 6) | (s[3] & 0x3Fu);
            adv = 4;
        } else {
            /* Not UTF-8: treat the byte as Latin-1, which keeps byte values
             * intact for the ANSI APIs. */
            cp = b;
        }

        if (cp >= 0x10000u) {
            if (out && n + 1 < cap) {
                cp -= 0x10000u;
                out[n] = (uint16_t)(0xD800u + (cp >> 10));
                out[n + 1] = (uint16_t)(0xDC00u + (cp & 0x3FFu));
            }
            n += 2;
        } else {
            if (out && n < cap)
                out[n] = (uint16_t)cp;
            n++;
        }
        s += adv;
    }
    /* Only add a terminator when there is room for it.  MultiByteToWideChar
     * with an explicit length writes exactly the requested characters and no
     * terminator, so clamping at "cap - 1" used to clobber the last unit:
     * sqlite3 converts one character at a time into a one-unit buffer, and the
     * clobber turned every printed character into 0x0000 (the "sqlite3 prints
     * NULs" bug). */
    if (out && cap && n < cap)
        out[n] = 0;
    return n;
}

size_t kimi_utf16_to_utf8(const uint16_t *in, size_t in_len, char *out, size_t cap)
{
    size_t i = 0, n = 0;

    if (!in)
        return 0;
    while (i < in_len && in[i]) {
        uint32_t cp = in[i++];

        if (cp >= 0xD800 && cp <= 0xDBFF && i < in_len && in[i] >= 0xDC00 &&
            in[i] <= 0xDFFF) {
            cp = 0x10000u + ((cp - 0xD800u) << 10) + (in[i] - 0xDC00u);
            i++;
        } else if (cp >= 0xD800 && cp <= 0xDFFF) {
            cp = '?';
        }

        if (cp < 0x80) {
            if (out && n < cap)
                out[n] = (char)cp;
            n++;
        } else if (cp < 0x800) {
            if (out && n + 1 < cap) {
                out[n] = (char)(0xC0 | (cp >> 6));
                out[n + 1] = (char)(0x80 | (cp & 0x3F));
            }
            n += 2;
        } else if (cp < 0x10000) {
            if (out && n + 2 < cap) {
                out[n] = (char)(0xE0 | (cp >> 12));
                out[n + 1] = (char)(0x80 | ((cp >> 6) & 0x3F));
                out[n + 2] = (char)(0x80 | (cp & 0x3F));
            }
            n += 3;
        } else {
            if (out && n + 3 < cap) {
                out[n] = (char)(0xF0 | (cp >> 18));
                out[n + 1] = (char)(0x80 | ((cp >> 12) & 0x3F));
                out[n + 2] = (char)(0x80 | ((cp >> 6) & 0x3F));
                out[n + 3] = (char)(0x80 | (cp & 0x3F));
            }
            n += 4;
        }
    }
    if (out && cap)
        out[n < cap ? n : cap - 1] = '\0';
    return n;
}

/* --------------------------------------------------------- command lines */

static int arg_put(char **buf, size_t *len, size_t *cap, char ch)
{
    if (*len + 2 > *cap) {
        size_t ncap = *cap ? *cap * 2 : 64;
        char *nb = (char *)realloc(*buf, ncap);

        if (!nb)
            return -1;
        *buf = nb;
        *cap = ncap;
    }
    (*buf)[(*len)++] = ch;
    return 0;
}

void kimi_free_argv(char **argv, int argc)
{
    int i;

    if (!argv)
        return;
    for (i = 0; i < argc; i++)
        free(argv[i]);
    free(argv);
}

int kimi_split_cmdline(const char *cmd, char ***argv_out, int *argc_out)
{
    const char *p = cmd ? cmd : "";
    int argc = 0, cap = 8;
    char **argv;
    char *buf = NULL;

    argv = (char **)malloc(sizeof(char *) * (size_t)(cap + 1));
    if (!argv)
        return -1;

    for (;;) {
        size_t len = 0, bcap = 32;
        int quotes = 0;

        while (*p == ' ' || *p == '\t')
            p++;
        if (!*p)
            break;

        buf = (char *)malloc(bcap);
        if (!buf)
            goto oom_argv;

        for (;;) {
            if (*p == '\\') {
                int nb = 0, i;

                while (*p == '\\') {
                    nb++;
                    p++;
                }
                if (*p == '"') {
                    for (i = 0; i < nb / 2; i++) {
                        if (arg_put(&buf, &len, &bcap, '\\'))
                            goto oom;
                    }
                    if (nb & 1) {
                        if (arg_put(&buf, &len, &bcap, '"'))
                            goto oom;
                        p++;
                    }
                    continue;
                }
                for (i = 0; i < nb; i++) {
                    if (arg_put(&buf, &len, &bcap, '\\'))
                        goto oom;
                }
                continue;
            }
            if (*p == '"') {
                quotes = !quotes;
                p++;
                continue;
            }
            if (!*p)
                break;
            if (!quotes && (*p == ' ' || *p == '\t'))
                break;
            if (arg_put(&buf, &len, &bcap, *p++))
                goto oom;
        }

        buf[len] = '\0';
        if (argc == cap) {
            char **na;

            cap *= 2;
            na = (char **)realloc(argv, sizeof(char *) * (size_t)(cap + 1));
            if (!na) {
                free(buf);
                goto oom_argv;
            }
            argv = na;
        }
        argv[argc++] = buf;
        argv[argc] = NULL;
    }

    if (!argv[0]) {
        /* No argument at all: report an empty vector rather than a stray
         * NULL entry. */
        *argv_out = argv;
        *argc_out = 0;
        return 0;
    }
    *argv_out = argv;
    *argc_out = argc;
    return 0;

oom:
    free(buf);
oom_argv:
    kimi_free_argv(argv, argc);
    return -1;
}

static int arg_needs_quotes(const char *s)
{
    if (!*s)
        return 1;
    for (; *s; s++) {
        if (*s == ' ' || *s == '\t' || *s == '"')
            return 1;
    }
    return 0;
}

char *kimi_build_cmdline(int argc, char **argv)
{
    size_t cap = 64, len = 0;
    char *out = (char *)malloc(cap);
    int i;

    if (!out)
        return NULL;
    out[0] = '\0';

    for (i = 0; i < argc; i++) {
        const char *a = argv[i] ? argv[i] : "";
        const char *s = a;
        int q = arg_needs_quotes(a);

        if (i) {
            if (len + 2 > cap) {
                char *nb = (char *)realloc(out, cap * 2);

                if (!nb) {
                    free(out);
                    return NULL;
                }
                out = nb;
                cap *= 2;
            }
            out[len++] = ' ';
        }
        if (q) {
            if (arg_put(&out, &len, &cap, '"')) {
                free(out);
                return NULL;
            }
        }
        while (*s) {
            if (*s == '\\') {
                int nb = 0, k;

                while (*s == '\\') {
                    nb++;
                    s++;
                }
                if (*s == '"') {
                    for (k = 0; k < nb * 2 + 1; k++) {
                        if (arg_put(&out, &len, &cap, '\\'))
                            goto oom;
                    }
                    if (arg_put(&out, &len, &cap, '"'))
                        goto oom;
                    s++;
                } else if (!*s) {
                    for (k = 0; k < (q ? nb * 2 : nb); k++) {
                        if (arg_put(&out, &len, &cap, '\\'))
                            goto oom;
                    }
                } else {
                    for (k = 0; k < nb; k++) {
                        if (arg_put(&out, &len, &cap, '\\'))
                            goto oom;
                    }
                }
            } else if (*s == '"') {
                if (arg_put(&out, &len, &cap, '\\'))
                    goto oom;
                if (arg_put(&out, &len, &cap, '"'))
                    goto oom;
                s++;
            } else {
                if (arg_put(&out, &len, &cap, *s++))
                    goto oom;
            }
        }
        if (q) {
            if (arg_put(&out, &len, &cap, '"'))
                goto oom;
        }
    }
    out[len] = '\0';
    return out;

oom:
    free(out);
    return NULL;
}

/* ----------------------------------------------------------- environment */

static char **g_env;
static int g_env_count;

extern char **environ;

void kimi_env_free(void)
{
    int i;

    if (!g_env)
        return;
    for (i = 0; i < g_env_count; i++)
        free(g_env[i]);
    free(g_env);
    g_env = NULL;
    g_env_count = 0;
}

static void env_add_defaults(void);

void kimi_env_init(void)
{
    int i;

    kimi_env_free();
    while (environ && environ[g_env_count])
        g_env_count++;
    g_env = (char **)malloc(sizeof(char *) * (size_t)(g_env_count + 1));
    if (!g_env) {
        g_env_count = 0;
        return;
    }
    for (i = 0; i < g_env_count; i++) {
        const char *e = environ[i];

        /* Windows keeps "=C:" style drive variables out of the environment
         * block; they are meaningless here. */
        if (e[0] == '=') {
            g_env[i] = strdup("");
            continue;
        }
        g_env[i] = strdup(e);
        if (!g_env[i])
            g_env[i] = strdup("");
        /* Windows separates PATH entries with ';' and most guest programs
         * split on that only.  Translate the host's ':' separators, leaving
         * "C:\" style drive prefixes alone. */
        if (g_env[i] && strncasecmp(g_env[i], "PATH=", 5) == 0) {
            char *v = g_env[i] + 5;
            size_t k;

            for (k = 0; v[k]; k++) {
                size_t start;

                if (v[k] != ':')
                    continue;
                start = 0;
                if (k >= 1) {
                    size_t b = k;

                    while (b > 0 && v[b - 1] != ';')
                        b--;
                    start = b;
                }
                if (k == start + 1 && isalpha((unsigned char)v[start]))
                    continue; /* drive letter */
                v[k] = ';';
            }
        }
    }
    g_env[g_env_count] = NULL;
    /* Drop the placeholders created above. */
    {
        int w = 0;

        for (i = 0; i < g_env_count; i++) {
            if (g_env[i] && g_env[i][0] == '\0' && environ[i][0] == '=') {
                free(g_env[i]);
                continue;
            }
            g_env[w++] = g_env[i];
        }
        g_env_count = w;
        g_env[w] = NULL;
    }
    env_add_defaults();
}

/* Variables Windows guarantees and guests expect.  They are only added when
 * the host does not already provide them. */
static const struct {
    const char *name;
    const char *value;
} g_env_defaults[] = {
    { "SystemRoot", "C:\\Windows" },
    { "windir", "C:\\Windows" },
    { "SystemDrive", "C:" },
    { "ProgramData", "C:\\ProgramData" },
    { "ALLUSERSPROFILE", "C:\\ProgramData" },
    { "PUBLIC", "C:\\Users\\Public" },
    { "TEMP", "C:\\Windows\\Temp" },
    { "TMP", "C:\\Windows\\Temp" },
    { "PATHEXT", ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC" },
    { "OS", "Windows_NT" },
    { "COMPUTERNAME", "KIMI" },
    { "USERNAME", "kimi" },
    { "USERDOMAIN", "KIMI" },
    { "HOMEDRIVE", "C:" },
    { "HOMEPATH", "\\Users\\kimi" },
    { "PROCESSOR_ARCHITECTURE", "AMD64" },
    { "PROCESSOR_IDENTIFIER", "AMD64 Family 25 Model 1 Stepping 1, AuthenticAMD" },
    { "PROCESSOR_LEVEL", "25" },
    { "PROCESSOR_REVISION", "0101" },
    { "NUMBER_OF_PROCESSORS", "1" },
    { "COMSPEC", "C:\\Windows\\System32\\cmd.exe" },
    { "LOGONSERVER", "\\\\KIMI" },
    { "USERPROFILE", "" }, /* filled in from HOME below */
};

static void env_add_defaults(void)
{
    const char *home;
    char profile[1024];
    char entry[2048];
    char **grown;
    size_t i;

    home = getenv("HOME");
    if (home && *home) {
        if (kimi_win_path(home, profile, sizeof(profile)) != 0)
            snprintf(profile, sizeof(profile), "%s", home);
    } else {
        snprintf(profile, sizeof(profile), "C:\\Users\\kimi");
    }
    for (i = 0; i < sizeof(g_env_defaults) / sizeof(g_env_defaults[0]); i++) {
        const char *value = g_env_defaults[i].value;

        if (kimi_env_get(g_env_defaults[i].name))
            continue;
        if (!*value)
            value = profile;
        snprintf(entry, sizeof(entry), "%s=%s", g_env_defaults[i].name, value);
        grown = (char **)realloc(g_env, sizeof(char *) * (size_t)(g_env_count + 2));
        if (!grown)
            return;
        g_env = grown;
        g_env[g_env_count] = strdup(entry);
        if (!g_env[g_env_count])
            return;
        g_env_count++;
        g_env[g_env_count] = NULL;
    }
    /* APPDATA and LOCALAPPDATA live under the profile. */
    if (!kimi_env_get("APPDATA")) {
        snprintf(entry, sizeof(entry), "APPDATA=%s\\AppData\\Roaming", profile);
        grown = (char **)realloc(g_env, sizeof(char *) * (size_t)(g_env_count + 2));
        if (grown) {
            g_env = grown;
            g_env[g_env_count] = strdup(entry);
            if (g_env[g_env_count])
                g_env[++g_env_count] = NULL;
        }
    }
    if (!kimi_env_get("LOCALAPPDATA")) {
        snprintf(entry, sizeof(entry), "LOCALAPPDATA=%s\\AppData\\Local", profile);
        grown = (char **)realloc(g_env, sizeof(char *) * (size_t)(g_env_count + 2));
        if (grown) {
            g_env = grown;
            g_env[g_env_count] = strdup(entry);
            if (g_env[g_env_count])
                g_env[++g_env_count] = NULL;
        }
    }
}

char *kimi_env_get(const char *name)
{
    size_t n;
    int i;

    if (!name || !*name)
        return NULL;
    n = strlen(name);
    for (i = 0; i < g_env_count; i++) {
        if (strncmp(g_env[i], name, n) == 0 && g_env[i][n] == '=')
            return g_env[i] + n + 1;
    }
    return NULL;
}

int kimi_env_put(const char *kv)
{
    const char *eq;
    size_t n;
    int i;

    if (!kv)
        return -1;
    eq = strchr(kv, '=');
    if (!eq || eq[1] == '\0') {
        /* "NAME" or "NAME=" removes the variable, which is the msvcrt
           convention (`_putenv("NAME=")` deletes).  busybox's shell relies on
           it: its unsetenv walks the environment removing one entry per pass,
           so treating "NAME=" as "set to empty" makes it loop forever. */
        n = eq ? (size_t)(eq - kv) : strlen(kv);
        for (i = 0; i < g_env_count; i++) {
            if (strncmp(g_env[i], kv, n) == 0 && g_env[i][n] == '=') {
                free(g_env[i]);
                g_env[i] = g_env[g_env_count - 1];
                g_env_count--;
                g_env[g_env_count] = NULL;
                return 0;
            }
        }
        return 0;
    }
    n = (size_t)(eq - kv);
    for (i = 0; i < g_env_count; i++) {
        if (strncmp(g_env[i], kv, n) == 0 && g_env[i][n] == '=') {
            char *copy = strdup(kv);

            if (!copy)
                return -1;
            free(g_env[i]);
            g_env[i] = copy;
            return 0;
        }
    }
    {
        char **na = (char **)realloc(g_env, sizeof(char *) * (size_t)(g_env_count + 2));
        char *copy = strdup(kv);

        if (!na || !copy) {
            free(copy);
            return -1;
        }
        g_env = na;
        g_env[g_env_count++] = copy;
        g_env[g_env_count] = NULL;
    }
    return 0;
}

char **kimi_env_table(int *count)
{
    if (count)
        *count = g_env_count;
    return g_env;
}

/* ------------------------------------------------------------------- time */

uint64_t kimi_now_ns(void)
{
    struct timespec ts;

    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
        return 0;
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}