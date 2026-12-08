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
    case 63: /* fetch_ex: no network in host tests */
        return ERR;
    default:
        return 0;
    }
}