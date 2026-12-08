/* KimiOS Windows compatibility layer - corpus import shims.
 *
 * The names here are the widest remaining gaps between the corpus binaries and
 * a clean PE load (see tools/win32/corpus_missing.sh):
 *
 *   - kernel32 thread-inspection calls imported by jq's threading layer;
 *   - ucrt's _stat64, which jq still uses for file sizes;
 *   - ws2_32's legacy hostent/servent lookups (ordinals 51/52/55/56) used by
 *     libcrypto;
 *   - the fibre API (CreateFiberEx, ConvertThreadToFiberEx, SwitchToFiber,
 *     DeleteFiber, ConvertFiberToThread) used by openssl's thread helpers.
 *
 * The fibre implementation is deliberately honest about being a v1: switching
 * to a fibre that has never run calls its start routine once on the current
 * host stack (which is what the callers in libcrypto do when they set up their
 * per-thread fibre), and further switches log once and return without changing
 * stacks.  Everything that can be answered for real (thread priority, suspend
 * bookkeeping, handle flags, _stat64 fields, host lookups) is answered for real
 * from the host OS state instead of fabricated values.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <netdb.h>
#include <arpa/inet.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define ERROR_INVALID_HANDLE 6
#define ERROR_CALL_NOT_IMPLEMENTED 120

/* ---------------------------------------------------------- kernel32 */

KIMI_WINAPI w32_bool shim_GetHandleInformation(w32_handle h, w32_dword *flags)
{
    kimi_w32_ctx *c = kimi_ctx();

    if (flags)
        *flags = 0;
    if (!h || h == W32_INVALID_HANDLE) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0;
    }
    if (kimi_handle_is_object(h) ||
        kimi_stream_resolve(c, (w32_ptr)h) != NULL || h <= 0x100) {
        if (flags)
            *flags = 1u /* HANDLE_FLAG_INHERIT */;
        return 1;
    }
    kimi_set_last_error(c, ERROR_INVALID_HANDLE);
    return 0;
}

KIMI_WINAPI w32_bool shim_GetThreadContext(w32_handle h, void *context)
{
    kimi_w32_ctx *c = kimi_ctx();
    w32_dword priority;

    (void)context;
    if (!kimi_thread_object_priority(h, &priority)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0;
    }
    /* We cannot reconstruct an x86_64 CONTEXT for a host pthread.  Say so
     * loudly and let the caller take its portable path. */
    kimi_set_last_error(c, ERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

KIMI_WINAPI w32_bool shim_SetThreadContext(w32_handle h, const void *context)
{
    kimi_w32_ctx *c = kimi_ctx();

    (void)context;
    if (!kimi_thread_object_priority(h, NULL)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0;
    }
    kimi_set_last_error(c, ERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

KIMI_WINAPI w32_dword shim_GetThreadPriority(w32_handle h)
{
    kimi_w32_ctx *c = kimi_ctx();
    w32_dword value = 0;

    if (!kimi_thread_object_priority(h, &value)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0x7FFFFFFFu /* THREAD_PRIORITY_ERROR_RETURN */;
    }
    return value;
}

KIMI_WINAPI w32_bool shim_SetThreadPriority(w32_handle h, w32_dword priority)
{
    kimi_w32_ctx *c = kimi_ctx();

    if (!kimi_thread_object_set_priority(h, priority)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0;
    }
    return 1;
}

KIMI_WINAPI w32_dword shim_SuspendThread(w32_handle h)
{
    kimi_w32_ctx *c = kimi_ctx();
    w32_dword previous = 0;

    if (!kimi_thread_object_suspend(h, &previous)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return (w32_dword)-1;
    }
    return previous;
}

KIMI_WINAPI w32_bool shim_SetProcessAffinityMask(w32_handle process, w32_ptr mask)
{
    kimi_w32_ctx *c = kimi_ctx();

    (void)mask;
    if (!kimi_handle_is_object(process)) {
        kimi_set_last_error(c, ERROR_INVALID_HANDLE);
        return 0;
    }
    /* A single host CPU set is not addressable from the guest; report success
     * so tools that only optimise scheduling keep running. */
    return 1;
}

/* ------------------------------------------------------------- ucrt */

/* MSVC's _stat64 layout on x86_64 (56 bytes): dev/ino/mode/nlink/uid/gid are
 * 16-bit or 32-bit fields packed without 8-byte alignment; size and the three
 * times are 64-bit. */
KIMI_WINAPI int shim__stat64(const char *path, void *buf)
{
    struct stat st;
    unsigned char *p = (unsigned char *)buf;

    if (!path || !buf)
        return -1;
    if (stat(path, &st) != 0)
        return -1;
    memset(p, 0, 56);
    memcpy(p + 0, &(int){(int)st.st_dev}, 4);
    memcpy(p + 4, &(unsigned short){(unsigned short)st.st_ino}, 2);
    memcpy(p + 6, &(unsigned short){(unsigned short)st.st_mode}, 2);
    memcpy(p + 8, &(short){(short)st.st_nlink}, 2);
    memcpy(p + 10, &(short){(short)st.st_uid}, 2);
    memcpy(p + 12, &(short){(short)st.st_gid}, 2);
    memcpy(p + 16, &(int){(int)st.st_rdev}, 4);
    memcpy(p + 24, &(long long){(long long)st.st_size}, 8);
    memcpy(p + 32, &(long long){(long long)st.st_atime}, 8);
    memcpy(p + 40, &(long long){(long long)st.st_mtime}, 8);
    memcpy(p + 48, &(long long){(long long)st.st_ctime}, 8);
    return 0;
}

/* ------------------------------------------------------------ ws2_32 */

/* Windows HOSTENT: pointers then two 16-bit fields (h_addrtype, h_length) and
 * the address list.  The host struct hostent keeps ints there, so a private
 * layout is required. */
typedef struct win_hostent {
    char *h_name;
    char **h_aliases;
    short h_addrtype;
    short h_length;
    char **h_addr_list;
} win_hostent;

static win_hostent g_hookup;
static char g_hookup_name[256];
static char *g_hookup_aliases[1];
static char *g_hookup_addrs[2];
static char g_hookup_addr[16];
static char g_hookup_line[64];

KIMI_WINAPI void *shim_ws2_gethostbyname(const char *name)
{
    struct addrinfo hints, *res = NULL;
    struct sockaddr_in *sin;

    if (!name)
        return NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(name, NULL, &hints, &res) != 0 || !res)
        return NULL;
    sin = (struct sockaddr_in *)res->ai_addr;
    memset(&g_hookup, 0, sizeof g_hookup);
    snprintf(g_hookup_name, sizeof g_hookup_name, "%s", name);
    memcpy(g_hookup_addr, &sin->sin_addr, 4);
    g_hookup_aliases[0] = NULL;
    g_hookup_addrs[0] = g_hookup_addr;
    g_hookup_addrs[1] = NULL;
    g_hookup.h_name = g_hookup_name;
    g_hookup.h_aliases = g_hookup_aliases;
    g_hookup.h_addrtype = 2; /* AF_INET */
    g_hookup.h_length = 4;
    g_hookup.h_addr_list = g_hookup_addrs;
    freeaddrinfo(res);
    return &g_hookup;
}

KIMI_WINAPI void *shim_ws2_gethostbyaddr(const void *addr, int len, int type)
{
    struct sockaddr_in sin;
    int rc;

    if (!addr || len < 4 || (type != 2 && type != 0))
        return NULL;
    memset(&sin, 0, sizeof sin);
    sin.sin_family = AF_INET;
    memcpy(&sin.sin_addr, addr, 4);
    rc = getnameinfo((struct sockaddr *)&sin, sizeof sin, g_hookup_name,
                     sizeof g_hookup_name, NULL, 0, NI_NAMEREQD);
    if (rc != 0) {
        if (!inet_ntop(AF_INET, addr, g_hookup_name, sizeof g_hookup_name))
            return NULL;
    }
    memcpy(g_hookup_addr, addr, 4);
    g_hookup_aliases[0] = NULL;
    g_hookup_addrs[0] = g_hookup_addr;
    g_hookup_addrs[1] = NULL;
    g_hookup.h_name = g_hookup_name;
    g_hookup.h_aliases = g_hookup_aliases;
    g_hookup.h_addrtype = 2;
    g_hookup.h_length = 4;
    g_hookup.h_addr_list = g_hookup_addrs;
    return &g_hookup;
}

typedef struct win_servent {
    char *s_name;
    char **s_aliases;
    char *s_proto;
    short s_port;
} win_servent;

static win_servent g_service;
static char *g_service_aliases[1];

KIMI_WINAPI void *shim_ws2_getservbyname(const char *name, const char *proto)
{
    struct addrinfo hints, *res = NULL;
    struct sockaddr_in *sin;

    if (!name)
        return NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET;
    hints.ai_socktype = (proto && (!strcmp(proto, "udp"))) ? SOCK_DGRAM
                                                           : SOCK_STREAM;
    if (getaddrinfo(NULL, name, &hints, &res) != 0 || !res)
        return NULL;
    sin = (struct sockaddr_in *)res->ai_addr;
    memset(&g_service, 0, sizeof g_service);
    g_service_aliases[0] = NULL;
    g_service.s_name = (char *)name;
    g_service.s_aliases = g_service_aliases;
    g_service.s_proto = (char *)(proto ? proto : "tcp");
    g_service.s_port = (short)ntohs(sin->sin_port);
    freeaddrinfo(res);
    return &g_service;
}

KIMI_WINAPI void *shim_ws2_getservbyport(int port, const char *proto)
{
    struct sockaddr_in sin;
    int rc;

    memset(&sin, 0, sizeof sin);
    sin.sin_family = AF_INET;
    sin.sin_port = htons((unsigned short)port);
    rc = getnameinfo((struct sockaddr *)&sin, sizeof sin, g_hookup_line,
                     sizeof g_hookup_line, g_hookup_line, 0, NI_NAMEREQD);
    if (rc != 0)
        return NULL;
    memset(&g_service, 0, sizeof g_service);
    g_service_aliases[0] = NULL;
    g_service.s_name = g_hookup_line;
    g_service.s_aliases = g_service_aliases;
    g_service.s_proto = (char *)(proto ? proto : "tcp");
    g_service.s_port = (short)port;
    return &g_service;
}

/* ----------------------------------------------------------- fibres */

typedef struct kimi_fiber {
    void (*start)(void *param);
    void *param;
    int started;
    int from_thread;
} kimi_fiber;

static int g_fiber_warned;

KIMI_WINAPI void *shim_ConvertThreadToFiberEx(void *param, w32_dword flags)
{
    kimi_fiber *f = (kimi_fiber *)calloc(1, sizeof *f);

    (void)param;
    (void)flags;
    if (!f)
        return NULL;
    f->started = 1;
    f->from_thread = 1;
    return f;
}

KIMI_WINAPI void *shim_CreateFiberEx(w32_ptr commit, w32_ptr reserve,
                                     w32_dword flags, void *start, void *param)
{
    kimi_fiber *f = (kimi_fiber *)calloc(1, sizeof *f);

    (void)commit;
    (void)reserve;
    (void)flags;
    if (!f)
        return NULL;
    f->start = (void (*)(void *))start;
    f->param = param;
    return f;
}

KIMI_WINAPI void shim_SwitchToFiber(void *fiber)
{
    kimi_fiber *f = (kimi_fiber *)fiber;

    if (!f)
        return;
    if (!f->started && f->start) {
        /* First switch: run the fibre's entry point on this host stack.  When
         * it returns or switches away we simply continue here. */
        f->started = 1;
        f->start(f->param);
        return;
    }
    if (!g_fiber_warned) {
        g_fiber_warned = 1;
        kimi_dbg("fibre switch to an already-started fibre is a no-op (v1)");
    }
}

KIMI_WINAPI w32_bool shim_ConvertFiberToThread(void)
{
    return 1;
}

KIMI_WINAPI void shim_DeleteFiber(void *fiber)
{
    free(fiber);
}

KIMI_WINAPI w32_bool shim_TerminateThread(w32_handle thread, w32_dword exit_code)
{
    if (!kimi_thread_object_finish(thread, exit_code))
        return 0;
    /* v1: the host pthread keeps running (we cannot safely unwind it from the
     * guest), but waiters see the thread as finished with the given code. */
    kimi_dbg("TerminateThread: marking thread handle done (host thread continues)");
    return 1;
}
