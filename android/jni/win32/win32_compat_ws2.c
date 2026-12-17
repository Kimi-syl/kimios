/* win32_compat_ws2.c - the Winsock entry points busybox-w32 resolves late.
 *
 * busybox imports a handful of socket calls that only its network applets use
 * (wget, nslookup, httpd).  They are resolved at load time like everything
 * else, so they must exist even when the applet being run never opens a
 * socket.  The real implementation lives in win32_ws2.c; these are adapters
 * between the Windows on-the-wire structures and the host's POSIX ones.
 *
 * WSAAddressToStringA and getnameinfo are pure formatting/lookup helpers over
 * the same sockaddr the layer already converts for bind/connect, so they are
 * faithful rather than stand-ins.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <netdb.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>

#include "win32_internal.h"
#include "win32_shims.h"

#define WSAEINVAL     10022
#define WSAEFAULT     10014
#define WSAHOST_NOT_FOUND 11001
#define WSATRY_AGAIN  11002
#define WSANO_RECOVERY 11003
#define WSANO_DATA    11004
#define WSAEAFNOSUPPORT 10047
#define WSAEOPNOTSUPP 10045

#define EAI_AGAIN_W   11002
#define EAI_BADFLAGS_W 10022
#define EAI_FAIL_W    11003
#define EAI_FAMILY_W  10047
#define EAI_MEMORY_W  8
#define EAI_NODATA_W  11004
#define EAI_NONAME_W  11001
#define EAI_SERVICE_W 10109
#define EAI_SOCKTYPE_W 10044

static kimi_w32_ctx *WX(void)
{
    return kimi_ctx();
}

static void wsa_set(kimi_w32_ctx *c, int code)
{
    if (c)
        c->wsa_last_error = (uint32_t)code;
}

static int eai_to_wsa(int eai)
{
    switch (eai) {
    case 0:
        return 0;
    case EAI_AGAIN:
        return EAI_AGAIN_W;
    case EAI_BADFLAGS:
        return EAI_BADFLAGS_W;
    case EAI_FAIL:
        return EAI_FAIL_W;
    case EAI_FAMILY:
        return EAI_FAMILY_W;
    case EAI_MEMORY:
        return EAI_MEMORY_W;
    case EAI_NONAME:
        return EAI_NONAME_W;
    case EAI_SERVICE:
        return EAI_SERVICE_W;
    case EAI_SOCKTYPE:
        return EAI_SOCKTYPE_W;
#ifdef EAI_NODATA
    case EAI_NODATA:
        return EAI_NODATA_W;
#endif
    default:
        return WSANO_DATA;
    }
}

/* Copy a Windows sockaddr (family, network-order port, address bytes) into the
 * host's representation.  Returns -1 for a family we cannot express. */
static int guest_to_host_sa(const void *win, int32_t len, struct sockaddr_storage *out,
                            socklen_t *out_len)
{
    const uint8_t *p = (const uint8_t *)win;
    int family;

    if (!p || len < 2)
        return -1;
    family = (int)(int16_t)(p[0] | (p[1] << 8));
    memset(out, 0, sizeof(*out));
    if (family == AF_INET) {
        struct sockaddr_in *sin = (struct sockaddr_in *)out;

        if (len < 16)
            return -1;
        sin->sin_family = AF_INET;
        memcpy(&sin->sin_port, p + 2, 2);
        memcpy(&sin->sin_addr, p + 4, 4);
        *out_len = sizeof(*sin);
        return 0;
    }
    if (family == AF_INET6) {
        struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)out;

        if (len < 28)
            return -1;
        sin6->sin6_family = AF_INET6;
        memcpy(&sin6->sin6_port, p + 2, 2);
        memcpy(&sin6->sin6_flowinfo, p + 4, 4);
        memcpy(&sin6->sin6_addr, p + 8, 16);
        memcpy(&sin6->sin6_scope_id, p + 24, 4);
        *out_len = sizeof(*sin6);
        return 0;
    }
    return -1;
}

KIMI_WINAPI w32_handle shim_WSASocketA(int32_t af, int32_t type, int32_t proto,
                                       const void *info, const void *group,
                                       w32_dword flags)
{
    w32_handle h;

    (void)group;
    (void)flags;
    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[WSASocketA] af=%d type=%d proto=%d info=%p group=%p flags=%x\n",
                (int)af, (int)type, (int)proto, info, group, (unsigned)flags);
    if (info) {
        /* WSAPROTOCOL_INFO is only meaningful for duplicated sockets, which
         * the layer does not create. */
        wsa_set(WX(), WSAEINVAL);
        return (w32_handle)(uintptr_t)-1;
    }
    h = shim_ws2_socket(af, type, proto);
    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[WSASocketA] af=%d type=%d proto=%d -> %llx err=%u\n",
                (int)af, (int)type, (int)proto, (unsigned long long)h,
                (unsigned)WX()->wsa_last_error);
    return h;
}

KIMI_WINAPI int32_t shim_getnameinfo(const void *sa, int32_t salen, char *host,
                                     w32_dword hostlen, char *serv,
                                     w32_dword servlen, int32_t flags)
{
    kimi_w32_ctx *c = WX();
    struct sockaddr_storage ss;
    socklen_t slen = 0;
    int eai;

    if (!sa || guest_to_host_sa(sa, salen, &ss, &slen) != 0) {
        wsa_set(c, WSAEAFNOSUPPORT);
        return EAI_FAMILY_W;
    }
    eai = getnameinfo((const struct sockaddr *)&ss, slen, host, hostlen, serv,
                      servlen, flags);
    if (eai != 0) {
        wsa_set(c, eai_to_wsa(eai));
        return eai_to_wsa(eai);
    }
    return 0;
}

/* HOSTENT as the guest sees it.  The storage is static because msvcrt's own
 * gethostbyaddr also returns a pointer into library-owned storage. */
static struct {
    char *h_name;
    char **h_aliases;
    int16_t h_addrtype;
    int16_t h_length;
    char **h_addr_list;
} g_hostent;
static char g_hostent_name[256];
static char *g_hostent_alias[2];
static char g_hostent_addr[16];
static char *g_hostent_addrs[2];

KIMI_WINAPI void *shim_gethostbyaddr(const void *addr, int32_t len, int32_t type)
{
    kimi_w32_ctx *c = WX();
    struct hostent *he;
    size_t n;

    if (!addr || len <= 0 || len > (int32_t)sizeof(g_hostent_addr)) {
        wsa_set(c, WSAEINVAL);
        return NULL;
    }
    he = gethostbyaddr(addr, (socklen_t)len, type);
    if (!he) {
        wsa_set(c, WSANO_DATA);
        return NULL;
    }
    memcpy(g_hostent_addr, he->h_addr_list[0], (size_t)len);
    g_hostent_addrs[0] = g_hostent_addr;
    g_hostent_addrs[1] = NULL;
    n = he->h_name ? strlen(he->h_name) : 0;
    if (n >= sizeof(g_hostent_name))
        n = sizeof(g_hostent_name) - 1;
    if (n)
        memcpy(g_hostent_name, he->h_name, n);
    g_hostent_name[n] = '\0';
    g_hostent_alias[0] = NULL;
    g_hostent_name[sizeof(g_hostent_name) - 1] = '\0';
    g_hostent.h_name = g_hostent_name;
    g_hostent.h_aliases = g_hostent_alias;
    g_hostent.h_addrtype = (int16_t)(he->h_addrtype);
    g_hostent.h_length = (int16_t)(he->h_length);
    g_hostent.h_addr_list = g_hostent_addrs;
    return &g_hostent;
}

KIMI_WINAPI int32_t shim_WSAAddressToStringA(const void *sa, w32_dword salen,
                                             const void *info, char *text,
                                             w32_dword *textlen)
{
    kimi_w32_ctx *c = WX();
    struct sockaddr_storage ss;
    socklen_t slen = 0;
    char host[128];
    char serv[32];
    char out[192];
    size_t need;

    (void)info;
    if (!sa || guest_to_host_sa(sa, (int32_t)salen, &ss, &slen) != 0) {
        wsa_set(c, WSAEAFNOSUPPORT);
        return -1;
    }
    if (getnameinfo((const struct sockaddr *)&ss, slen, host, sizeof(host), serv,
                    sizeof(serv), NI_NUMERICHOST | NI_NUMERICSERV) != 0) {
        wsa_set(c, WSAEFAULT);
        return -1;
    }
    if (ss.ss_family == AF_INET6)
        snprintf(out, sizeof(out), "[%s]:%s", host, serv);
    else
        snprintf(out, sizeof(out), "%s:%s", host, serv);
    need = strlen(out) + 1;
    if (!text || !textlen || *textlen < need) {
        if (textlen && kimi_ptr_ok(textlen, 4))
            *textlen = (w32_dword)need;
        wsa_set(c, WSAEFAULT);
        return -1;
    }
    if (!kimi_ptr_ok(text, need)) {
        wsa_set(c, WSAEFAULT);
        return -1;
    }
    memcpy(text, out, need);
    *textlen = (w32_dword)need;
    return 0;
}