/* SPDX-License-Identifier: Unlicense */
/* Shared host syscall bridge for the KimiOS host harnesses.
 *
 * libkimi compiled for a hosted target routes every syscall to
 * kimi_host_syscall(number, a0..a4). Paths arrive as (ptr, len) pairs, not
 * NUL-terminated C strings, and "/disk/..." is the guest's user area, which we
 * map onto a host directory so fixtures can be served.
 *
 * Syscall numbers (user/libkimi/src/lib.rs):
 *   1 write, 2 exit, 3 read, 4 open, 5 read_file, 6 close, 13 create,
 *   14 write_file, 18 unlink, 20 uptime, 25 rename, 26 rtc, 27 stat, 28 listdir,
 *   29 mkdir, 63 fetch_ex.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include <dirent.h>
#include <sys/stat.h>
#include <time.h>

#define ERR ((uint64_t)-1)

static char g_root[512] = "/tmp/kimiroot";

static const char *map_path(const void *ptr, uint64_t len, char *tmp, size_t cap);

/* -- mocked download slots 0..3 (JS `fetch` uses slot 3) -------------------
 *
 * There is no network in host tests: a slot transfer copies a file out of the
 * mapped root and reports completion through the same progress triple the
 * device kernel fills. A path that does not exist answers 404 through the
 * header-capture file and progress state 3, which is exactly what the Java
 * bridge does on a non-2xx response.
 */
static uint64_t g_fetch_done[4];
static uint64_t g_fetch_total[4];
static uint64_t g_fetch_state[4];
static char g_fetch_url[512];
static char g_fetch_body[2048];
static char g_fetch_ctype[128];
static char g_fetch_reqhdr[2048];
static char g_fetch_cookie[2048];
static int g_fetch_body_len;
static int g_fetch_ctype_len;
static int g_fetch_count;

/* Accessors for the harness: the last request a slot received. */
const char *kimi_host_fetch_url(void) { return g_fetch_url; }
const char *kimi_host_fetch_body(void) { return g_fetch_body; }
const char *kimi_host_fetch_ctype(void) { return g_fetch_ctype; }
const char *kimi_host_fetch_reqhdr(void) { return g_fetch_reqhdr; }
const char *kimi_host_fetch_cookie(void) { return g_fetch_cookie; }
int kimi_host_fetch_body_len(void) { return g_fetch_body_len; }
int kimi_host_fetch_count(void) { return g_fetch_count; }

static void copy_field(char *dst, size_t cap, const void *src, uint64_t len)
{
    if (!dst || cap == 0) return;
    size_t n = (size_t)len;
    if (n >= cap) n = cap - 1;
    if (src) memcpy(dst, src, n);
    dst[n] = '\0';
}

/* URL -> path under the mapped root ("https://host/a/b" -> "/a/b"). */
static void url_path(const char *url, char *out, size_t cap)
{
    const char *p = strstr(url, "://");
    p = p ? strchr(p + 3, '/') : NULL;
    if (!p) {
        snprintf(out, cap, "/index.html");
        return;
    }
    snprintf(out, cap, "%s", p);
}

static uint64_t host_fetch(const void *req, int post)
{
    const uint64_t *r = (const uint64_t *)req;
    if (!r) return ERR;
    const void *up;
    uint64_t ul;
    const void *dp;
    uint64_t dl;
    const void *hp;
    uint64_t hl;
    uint64_t slot;
    const void *bp = NULL;
    uint64_t bl = 0;
    const void *tp = NULL;
    uint64_t tl = 0;
    const void *rp = NULL;
    uint64_t rl = 0;
    const void *cp = NULL;
    uint64_t cl = 0;
    if (post) {
        up = (const void *)r[0]; ul = r[1];
        dp = (const void *)r[2]; dl = r[3];
        bp = (const void *)r[4]; bl = r[5];
        tp = (const void *)r[6]; tl = r[7];
        cp = (const void *)r[8]; cl = r[9];
        hp = (const void *)r[10]; hl = r[11];
        slot = r[12];
        rp = (const void *)r[13]; rl = r[14];
    } else {
        up = (const void *)r[0]; ul = r[1];
        dp = (const void *)r[2]; dl = r[3];
        cp = (const void *)r[4]; cl = r[5];
        hp = (const void *)r[6]; hl = r[7];
        slot = r[8];
        rp = (const void *)r[9]; rl = r[10];
    }
    if (slot >= 4) return ERR;

    char url[512];
    copy_field(url, sizeof url, up, ul);
    copy_field(g_fetch_url, sizeof g_fetch_url, up, ul);
    /* The Cookie header is a harness-visible part of the request too. */
    copy_field(g_fetch_cookie, sizeof g_fetch_cookie, cp, cl);
    /* The request-header file is part of the request: keep its text so a
     * harness can assert exactly what the engine asked the transport to send. */
    g_fetch_reqhdr[0] = '\0';
    if (rl) {
        char rhp[1024];
        const char *rf = map_path(rp, rl, rhp, sizeof rhp);
        if (rf) {
            FILE *rh = fopen(rf, "rb");
            if (rh) {
                size_t n = fread(g_fetch_reqhdr, 1, sizeof g_fetch_reqhdr - 1, rh);
                g_fetch_reqhdr[n] = '\0';
                fclose(rh);
            }
        }
    }
    /* Keep the last POST payload: a later GET must not erase the body/ctype
     * the harness wants to inspect. */
    if (post) {
        copy_field(g_fetch_body, sizeof g_fetch_body, bp, bl);
        copy_field(g_fetch_ctype, sizeof g_fetch_ctype, tp, tl);
        g_fetch_body_len = (int)strlen(g_fetch_body);
        g_fetch_ctype_len = (int)strlen(g_fetch_ctype);
    }
    g_fetch_count++;

    char pbuf[1024];
    const char *dest = map_path(dp, dl, pbuf, sizeof pbuf);
    if (!dest) return ERR;
    char hbuf[1024];
    const char *hdr = hl ? map_path(hp, hl, hbuf, sizeof hbuf) : NULL;

    char tmpdir[600];
    snprintf(tmpdir, sizeof tmpdir, "%s/tmp", g_root);
    mkdir(tmpdir, 0755);

    char rel[1024];
    url_path(url, rel, sizeof rel);
    char src[1600];
    snprintf(src, sizeof src, "%s%s", g_root, rel);

    g_fetch_state[slot] = 1;
    FILE *f = fopen(src, "rb");
    int exists = f != NULL;
    FILE *out = fopen(dest, "wb");
    uint64_t got = 0;
    if (f && out) {
        char buf[4096];
        size_t n;
        while ((n = fread(buf, 1, sizeof buf, f)) > 0) {
            fwrite(buf, 1, n, out);
            got += (uint64_t)n;
        }
    }
    if (f) fclose(f);
    if (out) fclose(out);

    if (exists && got > 0) {
        if (hdr) {
            FILE *h = fopen(hdr, "wb");
            if (h) {
                fprintf(h, "STATUS 200\r\nContent-Type: application/json\r\n\r\n");
                fclose(h);
            }
        }
        g_fetch_done[slot] = got;
        g_fetch_total[slot] = got;
        g_fetch_state[slot] = 2;
    } else {
        /* Empty file still counts as served; only a missing file is 404. */
        if (exists) {
            if (hdr) {
                FILE *h = fopen(hdr, "wb");
                if (h) {
                    fprintf(h, "STATUS 200\r\nContent-Type: text/plain\r\n\r\n");
                    fclose(h);
                }
            }
            g_fetch_done[slot] = 0;
            g_fetch_total[slot] = 0;
            g_fetch_state[slot] = 2;
        } else {
            if (hdr) {
                FILE *h = fopen(hdr, "wb");
                if (h) {
                    fprintf(h, "STATUS 404\r\nContent-Type: text/plain\r\n\r\n");
                    fclose(h);
                }
            }
            g_fetch_done[slot] = 0;
            g_fetch_total[slot] = 404;
            g_fetch_state[slot] = 3;
        }
    }
    return 0;
}

uint64_t kimi_host_cntpct(void) { return 1; }

void kimi_fs_root(const char *root)
{
    if (root && *root) {
        snprintf(g_root, sizeof(g_root), "%s", root);
    }
    mkdir(g_root, 0755);
}

/* Copy (ptr,len) into `tmp` and map /disk/... onto the host root. */
static const char *map_path(const void *ptr, uint64_t len, char *tmp, size_t cap)
{
    if (len + 1 > cap) {
        return NULL;
    }
    memcpy(tmp, ptr, (size_t)len);
    tmp[len] = '\0';
    /* "/disk" is the mount ROOT: it has an empty tail, which names g_root
     * itself. Only "/disk" or "/disk/..." belong to the mount ("/diskx" is a
     * different path), and ".." is refused so the fixture cannot be escaped. */
    if (strcmp(tmp, "/disk") == 0 || strncmp(tmp, "/disk/", 6) == 0) {
        /* Normalise the tail the way the guest loader does: "." and duplicate
         * slashes are dropped and ".." pops a segment but is clamped at the
         * mount root, so no fixture path can escape the mapped directory. */
        char out[1024];
        size_t o = strlen(g_root);
        if (o + 1 > sizeof out) return NULL;
        memcpy(out, g_root, o);
        out[o] = '\0';
        const size_t base = o; // ".." never climbs above the mount root
        const char *rest = tmp + 5;
        while (*rest) {
            while (*rest == '/') rest++;
            if (!*rest) break;
            const char *seg = rest;
            size_t sl = 0;
            while (seg[sl] && seg[sl] != '/') sl++;
            rest = seg + sl;
            if (sl == 1 && seg[0] == '.') continue;
            if (sl == 2 && seg[0] == '.' && seg[1] == '.') {
                while (o > base && out[o - 1] != '/') o--;
                if (o > base) o--;
                out[o] = '\0';
                continue;
            }
            if (o + 1 + sl + 1 > sizeof out) return NULL;
            out[o++] = '/';
            memcpy(out + o, seg, sl);
            o += sl;
            out[o] = '\0';
        }
        if (o == 0) out[o++] = '/';
        snprintf(tmp, cap, "%s", out);
    }
    return tmp;
}

uint64_t kimi_host_syscall(uint64_t n, uint64_t a0, uint64_t a1, uint64_t a2,
                           uint64_t a3, uint64_t a4)
{
    char p[1024];
    (void)a4;
    switch (n) {
    case 1: /* write(fd, buf, len) -> console */
        if ((int)a0 == 1 || (int)a0 == 2) {
            fwrite((const void *)a1, 1, (size_t)a2, stdout);
            fflush(stdout);
        }
        return a2;
    case 2: /* exit */
        exit((int)a0);
        return 0;
    case 3: /* read */
        return (uint64_t)read((int)a0, (void *)a1, (size_t)a2);
    case 4: { /* open(path, len) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        int fd = open(f, O_RDONLY);
        return fd < 0 ? ERR : (uint64_t)fd;
    }
    case 5: /* read_file(handle, offset, buf, len) */
        return (uint64_t)pread((int)a0, (void *)a2, (size_t)a3, (off_t)a1);
    case 6: /* close */
        close((int)a0);
        return 0;
    case 13: { /* create(path, len) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        int fd = open(f, O_RDWR | O_CREAT | O_TRUNC, 0644);
        return fd < 0 ? ERR : (uint64_t)fd;
    }
    case 14: /* write_file(handle, offset, buf, len) */
        return (uint64_t)pwrite((int)a0, (void *)a2, (size_t)a3, (off_t)a1);
    case 18: { /* unlink(path, len) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        return unlink(f) == 0 ? 0 : ERR;
    }
    case 25: { /* rename(old, oldlen, new, newlen) */
        char q[1024];
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        const char *t = map_path((const void *)a2, a3, q, sizeof(q));
        if (!f || !t) return ERR;
        return rename(f, t) == 0 ? 0 : ERR;
    }
    case 20: { /* uptime() -> milliseconds since the guest started */
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        static uint64_t t0_ms = 0;
        uint64_t now = (uint64_t)ts.tv_sec * 1000ull + (uint64_t)ts.tv_nsec / 1000000ull;
        if (t0_ms == 0) t0_ms = now;
        return now - t0_ms;
    }
    case 21: { /* sleep(ms): host tests wait for real, so time-based gestures work */
        struct timespec ts;
        ts.tv_sec = (time_t)(a0 / 1000);
        ts.tv_nsec = (long)((a0 % 1000) * 1000000);
        while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {
        }
        return 0;
    }
    case 26: { /* rtc(fields[7]) */
        uint64_t *f = (uint64_t *)a0;
        if (!f) return ERR;
        f[0] = 2026; f[1] = 1; f[2] = 1; f[3] = 0; f[4] = 0; f[5] = 0; f[6] = 0;
        return 0;
    }
    case 27: { /* stat(path, len, fields[3]) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        struct stat st;
        if (stat(f, &st) != 0) return ERR;
        ((uint64_t *)a2)[0] = (uint64_t)(S_ISDIR(st.st_mode) ? 2 : 1);
        ((uint64_t *)a2)[1] = (uint64_t)st.st_size;
        ((uint64_t *)a2)[2] = (uint64_t)((st.st_size + 511) / 512);
        return 0;
    }
    case 28: { /* listdir(path, len, buf, buflen) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        DIR *d = opendir(f);
        if (!d) return ERR;
        char *out = (char *)a2;
        size_t used = 0;
        struct dirent *e;
        while ((e = readdir(d)) != NULL) {
            if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
            size_t need = strlen(e->d_name) + 1;
            if (used + need > a3) break;
            memcpy(out + used, e->d_name, need);
            used += need;
        }
        closedir(d);
        return used;
    }
    case 29: { /* mkdir(path, len) */
        const char *f = map_path((const void *)a0, a1, p, sizeof(p));
        if (!f) return ERR;
        if (mkdir(f, 0755) == 0) return 0;
        return errno == EEXIST ? 0 : ERR;
    }
    case 49: { /* sysinfo(f[10]): deterministic fixture for reproducible tests */
        uint64_t *f = (uint64_t *)a0;
        if (!f) return ERR;
        const char *mode = getenv("KIMI_HOST_SYSINFO");
        if (mode && strcmp(mode, "none") == 0) return ERR;
        /* [cpu_x10, ram_total_kb, ram_used_kb, total_kb, used_kb, uptime_s,
         *  procs, battery_pct, charging, battery_block]
         * Fixture shape: 32 GiB disk with 10 GiB used, 4 GiB RAM half used,
         * a 73 % battery that is charging (so no ETA), 12.5 % cpu. */
        long level = 73, charging = 1, mins = 0;
        const char *b = getenv("KIMI_HOST_BATTERY"); /* "level,charging,minutes" */
        if (b) {
            long l = level, c = charging, m = mins;
            if (sscanf(b, "%ld,%ld,%ld", &l, &c, &m) == 3) {
                level = l;
                charging = c ? 1 : 0;
                mins = m;
            }
        }
        f[0] = 125;
        f[1] = 4ull * 1024 * 1024;
        f[2] = 2ull * 1024 * 1024;
        f[3] = 32ull * 1024 * 1024;
        f[4] = 10ull * 1024 * 1024;
        f[5] = 93784;
        f[6] = 42;
        f[7] = (uint64_t) level;
        f[8] = (uint64_t) charging;
        f[9] = 1 | (((uint64_t) level & 0xff) << 8) | (((uint64_t) charging & 1) << 16) |
               (((uint64_t) mins & 0xffff) << 32);
        return 0;
    }
    case 63: /* fetch_ex: no network in host tests */
        return ERR;
    case 66: /* fetch_async_slot(req) */
        return host_fetch((const void *)a0, 0);
    case 67: { /* fetch_progress_slot(out, slot) */
        uint64_t *o = (uint64_t *)a0;
        uint64_t slot = a1;
        if (!o || slot >= 4) return ERR;
        o[0] = g_fetch_done[slot];
        o[1] = g_fetch_total[slot];
        o[2] = g_fetch_state[slot];
        return 0;
    }
    case 68: /* fetch_async_post_slot(req) */
        return host_fetch((const void *)a0, 1);
    default:
        return 0;
    }
}