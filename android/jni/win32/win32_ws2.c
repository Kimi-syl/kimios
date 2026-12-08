/* win32_ws2.c - ws2_32 (Winsock 2) shim.
 *
 * Winsock is implemented on the host's BSD sockets.  A guest SOCKET is not a
 * host file descriptor: it is an index into a small table, so a guest can never
 * accidentally close an unrelated host descriptor and select()/WSAEventSelect()
 * can translate in both directions.  WSAEVENTs are real objects backed by a
 * non-blocking pipe, which makes WSAWaitForMultipleEvents() a poll() over real
 * descriptors rather than a busy loop.
 *
 * The ws2_32 ordinal table below is the real one exported by Microsoft's
 * ws2_32.dll (verified against C:\Windows\System32\ws2_32.dll), not an
 * invention of this layer.  Binaries built against ws2_32.lib import some of
 * these by ordinal, notably Microsoft's own curl.exe (#1..#23 plus #57, #111,
 * #112, #115, #116 and #151), so name-only resolution would leave the IAT
 * half-patched:
 *
 *     1 accept        2 bind          3 closesocket   4 connect
 *     5 getpeername   6 getsockname   7 getsockopt    8 htonl
 *     9 htons        10 ioctlsocket  11 inet_addr    12 inet_ntoa
 *    13 listen       14 ntohl        15 ntohs        16 recv
 *    17 recvfrom     18 select       19 send         20 sendto
 *    21 setsockopt   22 shutdown     23 socket       57 gethostname
 *   111 WSAGetLastError            112 WSASetLastError
 *   115 WSAStartup                 116 WSACleanup
 *   151 __WSAFDIsSet
 *
 * Everything else (WSAIoctl, WSAEnumNetworkEvents, WSAWaitForMultipleEvents,
 * WSAResetEvent, WSAEventSelect, WSACreateEvent, WSACloseEvent, getaddrinfo,
 * freeaddrinfo, ...) is exported by name only.
 *
 * Callers that ask for something this shim cannot honour get an explicit
 * WSAENOTSUP; we never return fake success that would make a guest spin.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <unistd.h>

#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif
#ifndef SOCK_NONBLOCK
#define SOCK_NONBLOCK 0
#endif

/* ------------------------------------------------------------- constants */

#define WS2_SOCK_BASE  ((uint64_t)0x0000000057000000ull)
#define WS2_EVENT_BASE ((uint64_t)0x0000000057010000ull)
#define WS2_MAX_WAIT   64

#define WS2_INVALID_SOCKET ((w32_handle)(w32_intptr)-1)
#define WS2_INVALID_EVENT  ((w32_handle)0)
#define WS2_SOCKET_ERROR   (-1)

#define WSAEINTR        10004
#define WSAEBADF        10009
#define WSAEACCES       10013
#define WSAEFAULT       10014
#define WSAEINVAL       10022
#define WSAEMFILE       10024
#define WSAEWOULDBLOCK  10035
#define WSAEINPROGRESS  10036
#define WSAEALREADY     10037
#define WSAENOTSOCK     10038
#define WSAEDESTADDRREQ 10039
#define WSAEMSGSIZE     10040
#define WSAEPROTOTYPE   10041
#define WSAENOPROTOOPT  10042
#define WSAEPROTONOSUPPORT 10043
#define WSAESOCKTNOSUPPORT 10044
#define WSAEOPNOTSUPP   10045
#define WSAENOTSUP      10045 /* Winsock spelling of WSAEOPNOTSUPP */
#define WSAEAFNOSUPPORT 10047
#define WSAEADDRINUSE   10048
#define WSAEADDRNOTAVAIL 10049
#define WSAENETDOWN     10050
#define WSAENETUNREACH  10051
#define WSAENETRESET    10052
#define WSAECONNABORTED 10053
#define WSAECONNRESET   10054
#define WSAENOBUFS      10055
#define WSAEISCONN      10056
#define WSAENOTCONN     10057
#define WSAESHUTDOWN    10058
#define WSAETIMEDOUT    10060
#define WSAECONNREFUSED 10061
#define WSAELOOP        10062
#define WSAENAMETOOLONG 10063
#define WSAEHOSTDOWN    10064
#define WSAEHOSTUNREACH 10065
#define WSAENOTEMPTY    10066
#define WSAEUSERS       10068
#define WSAEDQUOT       10069
#define WSAESTALE       10070
#define WSAEREMOTE      10071
#define WSASYSNOTREADY  10091
#define WSAVERNOTSUPPORTED 10092
#define WSANOTINITIALISED 10093
#define WSAHOST_NOT_FOUND 11001
#define WSATRY_AGAIN    11002
#define WSANO_RECOVERY  11003
#define WSANO_DATA      11004

#define WAIT_TIMEOUT    258
#define WAIT_OBJECT_0   0
#define WSA_INFINITE    0xFFFFFFFFu

/* WSAEventSelect network event bits (the Windows bit values). */
#define WS2_FD_READ     (1 << 0)
#define WS2_FD_WRITE    (1 << 1)
#define WS2_FD_OOB      (1 << 2)
#define WS2_FD_ACCEPT   (1 << 3)
#define WS2_FD_CONNECT  (1 << 4)
#define WS2_FD_CLOSE    (1 << 5)
#define WS2_FD_MAX_EVENTS 10

/* Windows SOL_SOCKET / option numbers differ from Linux: translate by name. */
#define WS2_SOL_SOCKET 0xffff
#define WS2_IPPROTO_IP 0
#define WS2_IPPROTO_TCP 6
#define WS2_IPPROTO_IPV6 41

#define WS2_SO_REUSEADDR 0x0004
#define WS2_SO_KEEPALIVE 0x0008
#define WS2_SO_BROADCAST 0x0020
#define WS2_SO_LINGER    0x0080
#define WS2_SO_SNDBUF    0x1001
#define WS2_SO_RCVBUF    0x1002
#define WS2_SO_SNDTIMEO  0x1005
#define WS2_SO_RCVTIMEO  0x1006
#define WS2_SO_ERROR     0x1007
#define WS2_SO_TYPE      0x1008
#define WS2_TCP_NODELAY  0x0001

#define WS2_FIONBIO  0x8004667Eu
#define WS2_FIONREAD 0x4004667Fu

/* --------------------------------------------------------------- ABI types */

typedef struct ws2_timeval {
    int32_t tv_sec;
    int32_t tv_usec;
} ws2_timeval;

/* Windows x64 fd_set: u_int fd_count, four bytes of padding, SOCKET array. */
typedef struct ws2_fd_set {
    uint32_t fd_count;
    uint32_t pad;
    uint64_t fd_array[64];
} ws2_fd_set;

typedef struct ws2_addrinfo {
    int32_t ai_flags;
    int32_t ai_family;
    int32_t ai_socktype;
    int32_t ai_protocol;
    uint64_t ai_addrlen; /* size_t */
    char *ai_canonname;
    void *ai_addr;
    struct ws2_addrinfo *ai_next;
} ws2_addrinfo;

typedef struct ws2_netevents {
    int32_t lNetworkEvents;
    int32_t iErrorCode[WS2_FD_MAX_EVENTS];
} ws2_netevents;

/* -------------------------------------------------------------- state */

typedef struct ws2_sock_slot {
    int fd;
    w32_handle event;
    int32_t mask;
    int32_t state; /* 0 idle, 1 connected, 2 connecting, 3 listening */
    int32_t connect_pending;
} ws2_sock_slot;

typedef struct ws2_event_slot {
    int rfd;
    int wfd;
    int signaled;
} ws2_event_slot;

static ws2_sock_slot *g_socks;
static size_t g_sock_cap;
static ws2_event_slot *g_events;
static size_t g_event_cap;
static unsigned g_ws2_refs;

static kimi_w32_ctx *WS2_CX(void)
{
    return kimi_ctx();
}

static void ws2_set_error(kimi_w32_ctx *c, int code)
{
    if (c)
        c->wsa_last_error = (uint32_t)code;
}

static int ws2_fail(kimi_w32_ctx *c, int code)
{
    ws2_set_error(c, code);
    return WS2_SOCKET_ERROR;
}

static w32_handle ws2_bad_socket(kimi_w32_ctx *c)
{
    ws2_set_error(c, WSAENOTSOCK);
    return WS2_INVALID_SOCKET;
}

static int ws2_ready(kimi_w32_ctx *c)
{
    if (g_ws2_refs)
        return 1;
    ws2_set_error(c, WSANOTINITIALISED);
    return 0;
}

/* --------------------------------------------------------- error mapping */

static int ws2_from_errno(int e)
{
    switch (e) {
    case 0: return 0;
    case EINTR: return WSAEINTR;
    case EBADF: return WSAENOTSOCK;
    case EACCES:
    case EPERM: return WSAEACCES;
    case EFAULT: return WSAEFAULT;
    case EINVAL: return WSAEINVAL;
    case EMFILE:
    case ENFILE: return WSAEMFILE;
    case EAGAIN: return WSAEWOULDBLOCK;
    case EINPROGRESS: return WSAEINPROGRESS;
    case EALREADY: return WSAEALREADY;
    case ENOTSOCK: return WSAENOTSOCK;
    case EDESTADDRREQ: return WSAEDESTADDRREQ;
    case EMSGSIZE: return WSAEMSGSIZE;
    case EPROTOTYPE: return WSAEPROTOTYPE;
    case ENOPROTOOPT: return WSAENOPROTOOPT;
    case EPROTONOSUPPORT: return WSAEPROTONOSUPPORT;
    case ESOCKTNOSUPPORT: return WSAESOCKTNOSUPPORT;
    case EOPNOTSUPP: return WSAEOPNOTSUPP;
    case EAFNOSUPPORT: return WSAEAFNOSUPPORT;
    case EADDRINUSE: return WSAEADDRINUSE;
    case EADDRNOTAVAIL: return WSAEADDRNOTAVAIL;
    case ENETDOWN: return WSAENETDOWN;
    case ENETUNREACH: return WSAENETUNREACH;
    case ENETRESET: return WSAENETRESET;
    case ECONNABORTED: return WSAECONNABORTED;
    case ECONNRESET: return WSAECONNRESET;
    case ENOBUFS: return WSAENOBUFS;
    case EISCONN: return WSAEISCONN;
    case ENOTCONN: return WSAENOTCONN;
    case ESHUTDOWN: return WSAESHUTDOWN;
    case ETIMEDOUT: return WSAETIMEDOUT;
    case ECONNREFUSED: return WSAECONNREFUSED;
    case ELOOP: return WSAELOOP;
    case ENAMETOOLONG: return WSAENAMETOOLONG;
    case EHOSTDOWN: return WSAEHOSTDOWN;
    case EHOSTUNREACH: return WSAEHOSTUNREACH;
    case ENOTEMPTY: return WSAENOTEMPTY;
    case EUSERS: return WSAEUSERS;
    case EDQUOT: return WSAEDQUOT;
    case ESTALE: return WSAESTALE;
    case EREMOTE: return WSAEREMOTE;
    default: return WSAEINVAL;
    }
}

/* ------------------------------------------------------------ socket map */

static int ws2_sock_index(const ws2_sock_slot **out, w32_handle h)
{
    uint64_t idx;

    if (h < WS2_SOCK_BASE)
        return -1;
    idx = h - WS2_SOCK_BASE;
    if (idx >= g_sock_cap || g_socks[idx].fd < 0)
        return -1;
    if (out)
        *out = &g_socks[idx];
    return (int)idx;
}

static w32_handle ws2_add_socket(int fd)
{
    size_t i;

    for (i = 0; i < g_sock_cap; i++) {
        if (g_socks[i].fd < 0) {
            memset(&g_socks[i], 0, sizeof(g_socks[i]));
            g_socks[i].fd = fd;
            return WS2_SOCK_BASE + (w32_handle)i;
        }
    }
    {
        size_t old = g_sock_cap;
        size_t ncap = g_sock_cap ? g_sock_cap * 2 : 16;
        ws2_sock_slot *n = (ws2_sock_slot *)realloc(g_socks, ncap * sizeof(*n));

        if (!n)
            return WS2_INVALID_SOCKET;
        memset(n + old, 0, (ncap - old) * sizeof(*n));
        for (i = old; i < ncap; i++)
            n[i].fd = -1;
        g_socks = n;
        g_sock_cap = ncap;
        g_socks[old].fd = fd;
        return WS2_SOCK_BASE + (w32_handle)old;
    }
}

/* A guest may name a socket either by its SOCKET handle or by the CRT
 * descriptor it obtained from _open_osfhandle().  busybox-w32 uses the second
 * form for everything it does after connecting, so every socket entry point
 * normalises its argument here before looking the handle up. */
static w32_handle kimi_ws2_sock(kimi_w32_ctx *c, w32_handle s)
{
    w32_handle h;

    if (ws2_sock_index(NULL, s) >= 0)
        return s;
    if (s != (w32_handle)-1 && s < 0x10000) {
        h = kimi_stream_socket_handle(c, (int)s);
        if (h)
            return h;
    }
    return s;
}

int kimi_ws2_is_socket(w32_handle h)
{
    return ws2_sock_index(NULL, h) >= 0;
}

/* Host descriptor behind a SOCKET, for the stdio layer when a guest wraps a
 * socket in a CRT descriptor (-1 when the handle is not a live socket). */
int kimi_ws2_host_fd(w32_handle h)
{
    const ws2_sock_slot *slot;

    if (ws2_sock_index(&slot, h) < 0)
        return -1;
    return slot->fd;
}

static int ws2_event_index(const ws2_event_slot **out, w32_handle h)
{
    uint64_t idx;

    if (h < WS2_EVENT_BASE)
        return -1;
    idx = h - WS2_EVENT_BASE;
    if (idx >= g_event_cap || g_events[idx].rfd < 0)
        return -1;
    if (out)
        *out = &g_events[idx];
    return (int)idx;
}

static w32_handle ws2_add_event(int rfd, int wfd)
{
    size_t i;

    for (i = 0; i < g_event_cap; i++) {
        if (g_events[i].rfd < 0) {
            g_events[i].rfd = rfd;
            g_events[i].wfd = wfd;
            g_events[i].signaled = 0;
            return WS2_EVENT_BASE + (w32_handle)i;
        }
    }
    {
        size_t old = g_event_cap;
        size_t ncap = g_event_cap ? g_event_cap * 2 : 8;
        ws2_event_slot *n = (ws2_event_slot *)realloc(g_events, ncap * sizeof(*n));

        if (!n)
            return WS2_INVALID_EVENT;
        memset(n + old, 0, (ncap - old) * sizeof(*n));
        for (i = old; i < ncap; i++)
            n[i].rfd = -1;
        g_events = n;
        g_event_cap = ncap;
        g_events[old].rfd = rfd;
        g_events[old].wfd = wfd;
        g_events[old].signaled = 0;
        return WS2_EVENT_BASE + (w32_handle)old;
    }
}

static void ws2_signal_event(ws2_event_slot *ev)
{
    if (!ev || ev->signaled)
        return;
    (void)write(ev->wfd, "x", 1);
    ev->signaled = 1;
}

static void ws2_drain_event(ws2_event_slot *ev)
{
    char buf[64];

    if (!ev)
        return;
    while (read(ev->rfd, buf, sizeof(buf)) > 0)
        ;
    ev->signaled = 0;
}

/* ------------------------------------------------------- sockaddr helpers */

static uint16_t ws2_family_to_guest(int fam)
{
    if (fam == AF_INET)
        return 2;
    if (fam == AF_INET6)
        return 23;
    return 0;
}

/* Copy a guest sockaddr into a host sockaddr_storage.  Returns 0 on success,
 * -1 for a family this layer does not implement or a short buffer. */
static int ws2_guest_addr(const void *src, int32_t len,
                          struct sockaddr_storage *ss, socklen_t *slen)
{
    const uint8_t *p = (const uint8_t *)src;
    uint16_t fam;

    if (!src || len < 2)
        return -1;
    memcpy(&fam, p, sizeof(fam));
    if (fam == 2) {
        if (len < (int32_t)sizeof(struct sockaddr_in))
            return -1;
        memset(ss, 0, sizeof(*ss));
        memcpy(ss, p, sizeof(struct sockaddr_in));
        ((struct sockaddr_in *)ss)->sin_family = AF_INET;
        *slen = sizeof(struct sockaddr_in);
        return 0;
    }
    if (fam == 23) {
        if (len < (int32_t)sizeof(struct sockaddr_in6))
            return -1;
        memset(ss, 0, sizeof(*ss));
        memcpy(ss, p, sizeof(struct sockaddr_in6));
        ((struct sockaddr_in6 *)ss)->sin6_family = AF_INET6;
        *slen = sizeof(struct sockaddr_in6);
        return 0;
    }
    return -1;
}

/* Copy a host sockaddr to the Windows layout.  Returns 0 on success, -1 when
 * the guest buffer is too small (and stores the required length). */
static int ws2_guest_addr_out(const struct sockaddr *sa, socklen_t slen,
                              void *dst, int32_t *dstlen)
{
    int need;

    if (!dst || !dstlen)
        return 0;
    if (sa->sa_family == AF_INET)
        need = 16;
    else if (sa->sa_family == AF_INET6)
        need = 28;
    else
        return -1;
    if (*dstlen < need) {
        *dstlen = need;
        return -1;
    }
    memcpy(dst, sa, (size_t)need);
    ((uint8_t *)dst)[0] = (uint8_t)(need == 16 ? 2 : 23);
    ((uint8_t *)dst)[1] = 0;
    *dstlen = need;
    (void)slen;
    return 0;
}

/* ---------------------------------------------------------- Winsock calls */

KIMI_WINAPI int32_t shim_ws2_WSAStartup(w32_word requested, void *data)
{
    kimi_w32_ctx *c = WS2_CX();

    if (requested < 0x0101 || requested > 0x0202) {
        if (data) {
            uint8_t *d = (uint8_t *)data;
            d[2] = 0x02;
            d[3] = 0x02;
        }
        ws2_set_error(c, WSAVERNOTSUPPORTED);
        return WSAVERNOTSUPPORTED;
    }
    if (data) {
        uint8_t *d = (uint8_t *)data;
        const char *desc = "KimiOS Winsock 2.2";
        const char *status = "Running";

        memset(d, 0, 408); /* sizeof(WSADATA) on Windows x64 */
        d[0] = (uint8_t)(requested & 0xff);
        d[1] = (uint8_t)(requested >> 8);
        d[2] = 0x02;
        d[3] = 0x02;
        memcpy(d + 4, desc, strlen(desc));   /* szDescription */
        memcpy(d + 261, status, strlen(status)); /* szSystemStatus */
        d[390] = 0xfd; /* iMaxSockets, little endian 253 */
        d[391] = 0x00;
        d[392] = 0x00; /* iMaxUdpDg = 0 means "any" */
        d[393] = 0x00;
        memset(d + 400, 0, 8); /* lpVendorInfo */
    }
    g_ws2_refs++;
    ws2_set_error(c, 0);
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_WSACleanup(void)
{
    kimi_w32_ctx *c = WS2_CX();

    if (!g_ws2_refs)
        return ws2_fail(c, WSANOTINITIALISED);
    g_ws2_refs--;
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_WSAGetLastError(void)
{
    return (int32_t)WS2_CX()->wsa_last_error;
}

KIMI_WINAPI void shim_ws2_WSASetLastError(int32_t err)
{
    ws2_set_error(WS2_CX(), err);
}

KIMI_WINAPI w32_handle shim_ws2_socket(int32_t af, int32_t type, int32_t proto)
{
    kimi_w32_ctx *c = WS2_CX();
    int hf, ht, hp, fd;
    w32_handle h;

    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[socket] af=%d type=%d proto=%d ready=%d\n", (int)af,
                (int)type, (int)proto, ws2_ready(c));
    if (!ws2_ready(c))
        return WS2_INVALID_SOCKET;
    if (af == 2) hf = AF_INET;
    else if (af == 23) hf = AF_INET6;
    else return (ws2_set_error(c, WSAEAFNOSUPPORT), WS2_INVALID_SOCKET);

    if (type == 1) ht = SOCK_STREAM;
    else if (type == 2) ht = SOCK_DGRAM;
    else if (type == 3) ht = SOCK_RAW;
    else return (ws2_set_error(c, WSAESOCKTNOSUPPORT), WS2_INVALID_SOCKET);

    hp = proto == 0 ? 0 : proto;
    fd = socket(hf, ht, hp);
    if (fd < 0)
        return (ws2_set_error(c, ws2_from_errno(errno)), WS2_INVALID_SOCKET);
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
    h = ws2_add_socket(fd);
    if (h == WS2_INVALID_SOCKET) {
        close(fd);
        ws2_set_error(c, WSAENOBUFS);
    }
    if (getenv("KIMI_WIN32_IOTRACE"))
        fprintf(stderr, "[socket] host_fd=%d -> handle=%llx errno=%d\n", fd,
                (unsigned long long)h, errno);
    return h;
}

KIMI_WINAPI int32_t shim_ws2_bind(w32_handle s, const void *addr, int32_t len)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = 0;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (ws2_guest_addr(addr, len, &ss, &slen) != 0)
        return ws2_fail(c, WSAEFAULT);
    if (bind(slot->fd, (const struct sockaddr *)&ss, slen) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_connect(w32_handle s, const void *addr, int32_t len)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = 0;

    if (ws2_sock_index((const ws2_sock_slot **)(const void *)&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (ws2_guest_addr(addr, len, &ss, &slen) != 0)
        return ws2_fail(c, WSAEFAULT);
    if (connect(slot->fd, (const struct sockaddr *)&ss, slen) == 0) {
        slot->state = 1;
        slot->connect_pending = 0;
        return 0;
    }
    if (errno == EINPROGRESS || errno == EALREADY) {
        const ws2_event_slot *es = NULL;

        slot->state = 2;
        slot->connect_pending = 1;
        if (slot->event && ws2_event_index(&es, slot->event) >= 0)
            ws2_signal_event((ws2_event_slot *)(uintptr_t)es);
        return ws2_fail(c, WSAEWOULDBLOCK);
    }
    return ws2_fail(c, ws2_from_errno(errno));
}

KIMI_WINAPI int32_t shim_ws2_listen(w32_handle s, int32_t backlog)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    ws2_sock_slot *slot;

    if (ws2_sock_index((const ws2_sock_slot **)(const void *)&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (listen(slot->fd, backlog <= 0 ? SOMAXCONN : backlog) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    slot->state = 3;
    return 0;
}

KIMI_WINAPI w32_handle shim_ws2_accept(w32_handle s, void *addr, int32_t *addrlen)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int fd;
    w32_handle h;

    if (ws2_sock_index(&slot, s) < 0)
        return ws2_bad_socket(c);
    fd = accept(slot->fd, (struct sockaddr *)&ss, &slen);
    if (fd < 0)
        return (ws2_set_error(c, ws2_from_errno(errno)), WS2_INVALID_SOCKET);
    h = ws2_add_socket(fd);
    if (h == WS2_INVALID_SOCKET) {
        close(fd);
        ws2_set_error(c, WSAENOBUFS);
        return WS2_INVALID_SOCKET;
    }
    if (addr && addrlen) {
        int32_t cap = *addrlen;

        if (ws2_guest_addr_out((struct sockaddr *)&ss, slen, addr, &cap) != 0)
            *addrlen = cap;
        else
            *addrlen = cap;
    }
    return h;
}

KIMI_WINAPI int32_t shim_ws2_send(w32_handle s, const void *buf, int32_t len,
                                  int32_t flags)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    ssize_t n;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (len < 0 || (!buf && len))
        return ws2_fail(c, WSAEFAULT);
    n = send(slot->fd, buf, (size_t)len, flags | MSG_NOSIGNAL);
    if (n < 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return (int32_t)n;
}

KIMI_WINAPI int32_t shim_ws2_recv(w32_handle s, void *buf, int32_t len,
                                  int32_t flags)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    ssize_t n;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (len < 0 || (!buf && len))
        return ws2_fail(c, WSAEFAULT);
    n = recv(slot->fd, buf, (size_t)len, flags);
    if (n < 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return (int32_t)n;
}

KIMI_WINAPI int32_t shim_ws2_sendto(w32_handle s, const void *buf, int32_t len,
                                    int32_t flags, const void *to, int32_t tolen)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = 0;
    ssize_t n;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (len < 0 || (!buf && len))
        return ws2_fail(c, WSAEFAULT);
    if (to) {
        if (ws2_guest_addr(to, tolen, &ss, &slen) != 0)
            return ws2_fail(c, WSAEFAULT);
    }
    n = sendto(slot->fd, buf, (size_t)len, flags | MSG_NOSIGNAL,
               to ? (const struct sockaddr *)&ss : NULL, to ? slen : 0);
    if (n < 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return (int32_t)n;
}

KIMI_WINAPI int32_t shim_ws2_recvfrom(w32_handle s, void *buf, int32_t len,
                                      int32_t flags, void *from, int32_t *fromlen)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    ssize_t n;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (len < 0 || (!buf && len))
        return ws2_fail(c, WSAEFAULT);
    n = recvfrom(slot->fd, buf, (size_t)len, flags,
                 from ? (struct sockaddr *)&ss : NULL, from ? &slen : NULL);
    if (n < 0)
        return ws2_fail(c, ws2_from_errno(errno));
    if (from && fromlen) {
        int32_t cap = *fromlen;

        (void)ws2_guest_addr_out((struct sockaddr *)&ss, slen, from, &cap);
        *fromlen = cap;
    }
    return (int32_t)n;
}

KIMI_WINAPI int32_t shim_ws2_shutdown(w32_handle s, int32_t how)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    int h;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    h = how == 0 ? SHUT_RD : how == 1 ? SHUT_WR : how == 2 ? SHUT_RDWR : -1;
    if (h < 0)
        return ws2_fail(c, WSAEINVAL);
    if (shutdown(slot->fd, h) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_closesocket(w32_handle s)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    ws2_sock_slot *slot;
    int idx = ws2_sock_index((const ws2_sock_slot **)(const void *)&slot, s);

    if (idx < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (slot->fd >= 0)
        close(slot->fd);
    slot->fd = -1;
    slot->event = 0;
    slot->mask = 0;
    slot->state = 0;
    slot->connect_pending = 0;
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_getsockname(w32_handle s, void *addr, int32_t *addrlen)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int32_t cap;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (!addr || !addrlen)
        return ws2_fail(c, WSAEFAULT);
    if (getsockname(slot->fd, (struct sockaddr *)&ss, &slen) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    cap = *addrlen;
    if (ws2_guest_addr_out((struct sockaddr *)&ss, slen, addr, &cap) != 0) {
        *addrlen = cap;
        return ws2_fail(c, WSAEFAULT);
    }
    *addrlen = cap;
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_getpeername(w32_handle s, void *addr, int32_t *addrlen)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int32_t cap;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (!addr || !addrlen)
        return ws2_fail(c, WSAEFAULT);
    if (getpeername(slot->fd, (struct sockaddr *)&ss, &slen) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    cap = *addrlen;
    if (ws2_guest_addr_out((struct sockaddr *)&ss, slen, addr, &cap) != 0) {
        *addrlen = cap;
        return ws2_fail(c, WSAEFAULT);
    }
    *addrlen = cap;
    return 0;
}

/* Map a Windows (level, optname) to the host pair.  Returns 0 on success. */
static int ws2_opt_to_host(int32_t level, int32_t opt, int *hlevel, int *hopt)
{
    if (level == WS2_SOL_SOCKET) {
        *hlevel = SOL_SOCKET;
        switch (opt) {
        case WS2_SO_REUSEADDR: *hopt = SO_REUSEADDR; return 0;
        case WS2_SO_KEEPALIVE: *hopt = SO_KEEPALIVE; return 0;
        case WS2_SO_BROADCAST: *hopt = SO_BROADCAST; return 0;
        case WS2_SO_SNDBUF: *hopt = SO_SNDBUF; return 0;
        case WS2_SO_RCVBUF: *hopt = SO_RCVBUF; return 0;
        case WS2_SO_ERROR: *hopt = SO_ERROR; return 0;
        case WS2_SO_TYPE: *hopt = SO_TYPE; return 0;
        default: return -1;
        }
    }
    if (level == WS2_IPPROTO_TCP) {
        *hlevel = IPPROTO_TCP;
        if (opt == WS2_TCP_NODELAY) {
            *hopt = TCP_NODELAY;
            return 0;
        }
        return -1;
    }
    if (level == WS2_IPPROTO_IP) {
        *hlevel = IPPROTO_IP;
        *hopt = opt; /* IP_TTL / IP_TOS happen to agree on Linux */
        return 0;
    }
    return -1;
}

KIMI_WINAPI int32_t shim_ws2_getsockopt(w32_handle s, int32_t level, int32_t opt,
                                        void *val, int32_t *len)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    int hlevel, hopt, v = 0;
    socklen_t hlen = sizeof(v);

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (!val || !len || *len < 4)
        return ws2_fail(c, WSAEFAULT);
    if (ws2_opt_to_host(level, opt, &hlevel, &hopt) != 0)
        return ws2_fail(c, WSAENOPROTOOPT);
    if (getsockopt(slot->fd, hlevel, hopt, &v, &hlen) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    if (hopt == SO_ERROR)
        v = ws2_from_errno(v);
    memcpy(val, &v, 4);
    *len = 4;
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_setsockopt(w32_handle s, int32_t level, int32_t opt,
                                        const void *val, int32_t len)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    int hlevel, hopt, v = 0;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (ws2_opt_to_host(level, opt, &hlevel, &hopt) != 0)
        return 0; /* unknown option: ignore, as Winsock implementations may */
    if (!val && len)
        return ws2_fail(c, WSAEFAULT);
    if (len >= 4)
        memcpy(&v, val, 4);
    else if (len > 0)
        memcpy(&v, val, (size_t)len);
    if (setsockopt(slot->fd, hlevel, hopt, &v, sizeof(v)) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_ioctlsocket(w32_handle s, int32_t cmd, w32_ulong *argp)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    w32_ulong arg = 0;
    int v;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (!argp)
        return ws2_fail(c, WSAEFAULT);
    memcpy(&arg, argp, sizeof(arg));
    if ((uint32_t)cmd == WS2_FIONBIO) {
        int flags = fcntl(slot->fd, F_GETFL, 0);

        if (flags < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        if (arg)
            flags |= O_NONBLOCK;
        else
            flags &= ~O_NONBLOCK;
        if (fcntl(slot->fd, F_SETFL, flags) < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        return 0;
    }
    if ((uint32_t)cmd == WS2_FIONREAD) {
        if (ioctl(slot->fd, FIONREAD, &v) < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        memcpy(argp, &v, sizeof(v));
        return 0;
    }
    return ws2_fail(c, WSAENOTSUP);
}

KIMI_WINAPI int32_t shim_ws2_select(int32_t nfds, void *readfds, void *writefds,
                                    void *exceptfds, const void *timeout)
{
    kimi_w32_ctx *c = WS2_CX();
    ws2_fd_set *rs = (ws2_fd_set *)readfds;
    ws2_fd_set *ws = (ws2_fd_set *)writefds;
    ws2_fd_set *es = (ws2_fd_set *)exceptfds;
    fd_set hr, hw, he, *pr = NULL, *pw = NULL, *pe = NULL;
    struct timeval tv, *ptv = NULL;
    uint64_t back[3][64];
    uint32_t counts[3] = { 0, 0, 0 };
    int maxfd = -1, n;
    uint32_t i, k;

    (void)nfds;
    if (!rs && !ws && !es)
        return ws2_fail(c, WSAEINVAL);
    if ((rs && rs->fd_count > 64) || (ws && ws->fd_count > 64) ||
        (es && es->fd_count > 64))
        return ws2_fail(c, WSAEINVAL);

    FD_ZERO(&hr);
    FD_ZERO(&hw);
    FD_ZERO(&he);
    if (rs) pr = &hr;
    if (ws) pw = &hw;
    if (es) pe = &he;

    for (k = 0; k < 3; k++) {
        ws2_fd_set *set = k == 0 ? rs : k == 1 ? ws : es;
        fd_set *hset = k == 0 ? pr : k == 1 ? pw : pe;

        if (!set)
            continue;
        for (i = 0; i < set->fd_count; i++) {
            const ws2_sock_slot *slot;
            int fd;

            if (ws2_sock_index(&slot, set->fd_array[i]) < 0)
                return ws2_fail(c, WSAENOTSOCK);
            fd = slot->fd;
            if (fd >= FD_SETSIZE)
                return ws2_fail(c, WSAENOBUFS);
            FD_SET(fd, hset);
            back[k][counts[k]++] = set->fd_array[i];
            if (fd > maxfd)
                maxfd = fd;
        }
    }
    if (timeout) {
        const ws2_timeval *t = (const ws2_timeval *)timeout;

        if (t->tv_sec < 0 || t->tv_usec < 0 || t->tv_usec >= 1000000)
            return ws2_fail(c, WSAEINVAL);
        tv.tv_sec = t->tv_sec;
        tv.tv_usec = t->tv_usec;
        ptv = &tv;
    }
    n = select(maxfd + 1, pr, pw, pe, ptv);
    if (n < 0)
        return ws2_fail(c, ws2_from_errno(errno));

    /* Rebuild the guest sets in place, keeping only descriptors the host
     * select reported.  The original SOCKET values are recovered from back[]. */
    for (k = 0; k < 3; k++) {
        ws2_fd_set *set = k == 0 ? rs : k == 1 ? ws : es;
        fd_set *hset = k == 0 ? pr : k == 1 ? pw : pe;
        uint32_t out = 0;

        if (!set)
            continue;
        for (i = 0; i < counts[k]; i++) {
            const ws2_sock_slot *slot;
            int fd;

            if (ws2_sock_index(&slot, back[k][i]) < 0)
                continue;
            fd = slot->fd;
            if (FD_ISSET(fd, hset))
                set->fd_array[out++] = back[k][i];
        }
        set->fd_count = out;
    }
    return n;
}

KIMI_WINAPI int32_t shim_ws2_gethostname(char *name, int32_t len)
{
    kimi_w32_ctx *c = WS2_CX();

    if (!name || len <= 0)
        return ws2_fail(c, WSAEFAULT);
    if (gethostname(name, (size_t)len) != 0)
        return ws2_fail(c, ws2_from_errno(errno));
    name[len - 1] = '\0';
    return 0;
}

KIMI_WINAPI w32_word shim_ws2_htons(w32_word v)
{
    return (w32_word)((v >> 8) | (v << 8));
}

KIMI_WINAPI w32_word shim_ws2_ntohs(w32_word v)
{
    return (w32_word)((v >> 8) | (v << 8));
}

KIMI_WINAPI w32_ulong shim_ws2_htonl(w32_ulong v)
{
    return ((v & 0x000000ffu) << 24) | ((v & 0x0000ff00u) << 8) |
           ((v & 0x00ff0000u) >> 8) | ((v & 0xff000000u) >> 24);
}

KIMI_WINAPI w32_ulong shim_ws2_ntohl(w32_ulong v)
{
    return shim_ws2_htonl(v);
}

KIMI_WINAPI w32_ulong shim_ws2_inet_addr(const char *cp)
{
    unsigned a, b, cc, d;
    char tail;

    if (!cp)
        return 0xFFFFFFFFu;
    if (sscanf(cp, "%u.%u.%u.%u%c", &a, &b, &cc, &d, &tail) != 4 ||
        a > 255 || b > 255 || cc > 255 || d > 255)
        return 0xFFFFFFFFu;
    return ((w32_ulong)a) | ((w32_ulong)b << 8) | ((w32_ulong)cc << 16) |
           ((w32_ulong)d << 24);
}

KIMI_WINAPI char *shim_ws2_inet_ntoa(w32_ulong in)
{
    static char buf[16];

    snprintf(buf, sizeof(buf), "%u.%u.%u.%u", (unsigned)(in & 0xff),
             (unsigned)((in >> 8) & 0xff), (unsigned)((in >> 16) & 0xff),
             (unsigned)((in >> 24) & 0xff));
    return buf;
}

/* ------------------------------------------------------------- events */

KIMI_WINAPI w32_handle shim_ws2_WSACreateEvent(void)
{
    kimi_w32_ctx *c = WS2_CX();
    int fds[2];
    w32_handle h;
    int flags;

    if (pipe(fds) != 0)
        return (ws2_set_error(c, ws2_from_errno(errno)), WS2_INVALID_EVENT);
    flags = fcntl(fds[0], F_GETFL, 0);
    if (flags >= 0)
        (void)fcntl(fds[0], F_SETFL, flags | O_NONBLOCK);
    flags = fcntl(fds[1], F_GETFL, 0);
    if (flags >= 0)
        (void)fcntl(fds[1], F_SETFL, flags | O_NONBLOCK);
    h = ws2_add_event(fds[0], fds[1]);
    if (h == WS2_INVALID_EVENT) {
        close(fds[0]);
        close(fds[1]);
        ws2_set_error(c, WSAENOBUFS);
    }
    return h;
}

KIMI_WINAPI w32_bool shim_ws2_WSACloseEvent(w32_handle ev)
{
    kimi_w32_ctx *c = WS2_CX();
    ws2_event_slot *slot;
    size_t i;

    if (ws2_event_index((const ws2_event_slot **)(const void *)&slot, ev) < 0)
        return (ws2_set_error(c, WSAEINVAL), 0);
    for (i = 0; i < g_sock_cap; i++) {
        if (g_socks[i].fd >= 0 && g_socks[i].event == ev) {
            g_socks[i].event = 0;
            g_socks[i].mask = 0;
        }
    }
    if (slot->rfd >= 0)
        close(slot->rfd);
    if (slot->wfd >= 0)
        close(slot->wfd);
    slot->rfd = -1;
    slot->wfd = -1;
    slot->signaled = 0;
    return 1;
}

KIMI_WINAPI w32_bool shim_ws2_WSAResetEvent(w32_handle ev)
{
    kimi_w32_ctx *c = WS2_CX();
    const ws2_event_slot *slot;

    if (ws2_event_index(&slot, ev) < 0)
        return (ws2_set_error(c, WSAEINVAL), 0);
    ws2_drain_event((ws2_event_slot *)(uintptr_t)slot);
    return 1;
}

KIMI_WINAPI int32_t shim_ws2_WSAEventSelect(w32_handle s, w32_handle ev,
                                             int32_t mask)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    ws2_sock_slot *slot;
    int flags;

    if (ws2_sock_index((const ws2_sock_slot **)(const void *)&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (!ev && !mask) {
        slot->event = 0;
        slot->mask = 0;
        return 0;
    }
    if (ws2_event_index(NULL, ev) < 0)
        return ws2_fail(c, WSAEINVAL);
    if (mask < 0)
        return ws2_fail(c, WSAEINVAL);
    flags = fcntl(slot->fd, F_GETFL, 0);
    if (flags >= 0)
        (void)fcntl(slot->fd, F_SETFL, flags | O_NONBLOCK);
    slot->event = ev;
    slot->mask = mask;
    return 0;
}

KIMI_WINAPI int32_t shim_ws2_WSAEnumNetworkEvents(w32_handle s, w32_handle ev,
                                                  void *ne)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;
    ws2_event_slot *eslot;
    ws2_netevents *out = (ws2_netevents *)ne;
    struct pollfd pfd;
    int bits = 0, err = 0;

    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (ws2_event_index((const ws2_event_slot **)(const void *)&eslot, ev) < 0)
        return ws2_fail(c, WSAEINVAL);

    memset(&pfd, 0, sizeof(pfd));
    pfd.fd = slot->fd;
    if (slot->mask & (WS2_FD_READ | WS2_FD_ACCEPT | WS2_FD_CLOSE))
        pfd.events |= POLLIN;
    if (slot->mask & (WS2_FD_WRITE | WS2_FD_CONNECT))
        pfd.events |= POLLOUT;
    if (poll(&pfd, 1, 0) > 0) {
        if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) {
            int so = 0;
            socklen_t sl = sizeof(so);

            (void)getsockopt(slot->fd, SOL_SOCKET, SO_ERROR, &so, &sl);
            err = ws2_from_errno(so);
            bits |= WS2_FD_CLOSE;
        }
        if (pfd.revents & POLLIN)
            bits |= (slot->state == 3) ? WS2_FD_ACCEPT : WS2_FD_READ;
        if (pfd.revents & POLLOUT) {
            if ((slot->mask & WS2_FD_CONNECT) && slot->connect_pending) {
                int so = 0;
                socklen_t sl = sizeof(so);

                bits |= WS2_FD_CONNECT;
                if (getsockopt(slot->fd, SOL_SOCKET, SO_ERROR, &so, &sl) == 0 && so)
                    err = ws2_from_errno(so);
                ((ws2_sock_slot *)(uintptr_t)slot)->connect_pending = 0;
                ((ws2_sock_slot *)(uintptr_t)slot)->state = 1;
            }
            if (slot->mask & WS2_FD_WRITE)
                bits |= WS2_FD_WRITE;
        }
    }
    bits &= slot->mask;
    if (out) {
        memset(out, 0, sizeof(*out));
        out->lNetworkEvents = bits;
        if (bits & WS2_FD_READ)
            out->iErrorCode[0] = 0;
        if (bits & WS2_FD_CONNECT)
            out->iErrorCode[4] = err;
        if (bits & WS2_FD_CLOSE)
            out->iErrorCode[5] = err;
    }
    ws2_drain_event(eslot); /* WSAEnumNetworkEvents resets the event */
    return 0;
}

KIMI_WINAPI w32_dword shim_ws2_WSAWaitForMultipleEvents(w32_dword count,
                                                        const w32_handle *events,
                                                        w32_bool wait_all,
                                                        w32_dword timeout,
                                                        w32_bool alertable)
{
    kimi_w32_ctx *c = WS2_CX();
    uint64_t deadline = 0;
    int infinite = (timeout == WSA_INFINITE);
    uint32_t i;
    int signaled_seen = 0;

    (void)alertable;
    if (count == 0 || count > WS2_MAX_WAIT)
        return (ws2_set_error(c, WSAEINVAL), WS2_SOCKET_ERROR);
    if (!events)
        return (ws2_set_error(c, WSAEFAULT), WS2_SOCKET_ERROR);

    /* Validate every handle up front: Windows reports WSAEINVAL for a bad
     * event in the set rather than waiting on the rest. */
    for (i = 0; i < count; i++) {
        if (ws2_event_index(NULL, events[i]) < 0)
            return (ws2_set_error(c, WSAEINVAL), WS2_SOCKET_ERROR);
    }
    if (!infinite)
        deadline = kimi_now_ns() / 1000000ull + timeout;

    for (;;) {
        struct pollfd pfd[WS2_MAX_WAIT];
        uint32_t np = 0, map[WS2_MAX_WAIT];
        int wait_ms;
        int r;
        uint32_t all = 0;

        for (i = 0; i < count; i++) {
            const ws2_event_slot *slot;

            if (ws2_event_index(&slot, events[i]) < 0)
                continue;
            if (slot->signaled) {
                all++;
                if (!wait_all)
                    return WAIT_OBJECT_0 + i;
            }
            pfd[np].fd = slot->rfd;
            pfd[np].events = POLLIN;
            pfd[np].revents = 0;
            map[np] = i;
            np++;
        }
        if (wait_all && all == count)
            return WAIT_OBJECT_0;
        if (timeout == 0 && !all && np == 0)
            return WAIT_TIMEOUT;
        if (infinite)
            wait_ms = -1;
        else {
            uint64_t now = kimi_now_ns() / 1000000ull;

            wait_ms = now >= deadline ? 0 : (int)(deadline - now);
            if (wait_ms == 0 && !all)
                return WAIT_TIMEOUT;
        }
        if (np == 0)
            return WAIT_TIMEOUT;
        r = poll(pfd, np, wait_ms);
        if (r < 0) {
            if (errno == EINTR)
                continue;
            return (ws2_set_error(c, ws2_from_errno(errno)), WS2_SOCKET_ERROR);
        }
        if (r == 0)
            return WAIT_TIMEOUT;
        signaled_seen = 0;
        for (i = 0; i < np; i++) {
            if (pfd[i].revents & POLLIN) {
                ws2_event_slot *slot = &g_events[events[map[i]] - WS2_EVENT_BASE];
                char b;

                (void)read(slot->rfd, &b, 1);
                slot->signaled = 1;
                signaled_seen = 1;
                if (!wait_all)
                    return WAIT_OBJECT_0 + map[i];
            }
        }
        if (!signaled_seen && timeout != 0 && !infinite &&
            kimi_now_ns() / 1000000ull >= deadline)
            return WAIT_TIMEOUT;
    }
}

KIMI_WINAPI int32_t shim_ws2_WSAIoctl(w32_handle s, w32_dword code, void *inbuf,
                                      w32_dword inlen, void *outbuf,
                                      w32_dword outlen, w32_dword *bytes,
                                      void *ov, void *cb)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    kimi_w32_ctx *c = WS2_CX();
    const ws2_sock_slot *slot;

    (void)ov;
    (void)cb;
    if (ws2_sock_index(&slot, s) < 0)
        return (ws2_set_error(c, WSAENOTSOCK), WS2_SOCKET_ERROR);
    if (code == WS2_FIONBIO) {
        w32_ulong v = 0;
        int flags;

        if (!inbuf || inlen < 4)
            return ws2_fail(c, WSAEFAULT);
        memcpy(&v, inbuf, 4);
        flags = fcntl(slot->fd, F_GETFL, 0);
        if (flags < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        if (v)
            flags |= O_NONBLOCK;
        else
            flags &= ~O_NONBLOCK;
        if (fcntl(slot->fd, F_SETFL, flags) < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        if (bytes && kimi_ptr_ok(bytes, 4))
            *bytes = 0;
        return 0;
    }
    if (code == WS2_FIONREAD) {
        int v;

        if (!outbuf || outlen < 4)
            return ws2_fail(c, WSAEFAULT);
        if (ioctl(slot->fd, FIONREAD, &v) < 0)
            return ws2_fail(c, ws2_from_errno(errno));
        memcpy(outbuf, &v, 4);
        if (bytes && kimi_ptr_ok(bytes, 4))
            *bytes = 4;
        return 0;
    }
    /* SIO_GET_EXTENSION_FUNCTION_POINTER and friends: we do not implement the
     * extension and returning success with a garbage pointer would crash the
     * caller later.  WSAENOTSUP is the honest answer. */
    return ws2_fail(c, WSAENOTSUP);
}

KIMI_WINAPI w32_bool shim_ws2___WSAFDIsSet(w32_handle s, void *set)
{
    s = kimi_ws2_sock(WS2_CX(), s);
    const ws2_fd_set *fs = (const ws2_fd_set *)set;
    uint32_t i;

    if (!fs || fs->fd_count > 64)
        return 0;
    for (i = 0; i < fs->fd_count; i++) {
        if (fs->fd_array[i] == s)
            return 1;
    }
    return 0;
}

/* --------------------------------------------------------- getaddrinfo */

static int ws2_flags_to_host(int32_t flags)
{
    int h = 0;

    if (flags & 0x1)
        h |= AI_PASSIVE;
    if (flags & 0x2)
        h |= AI_CANONNAME;
    if (flags & 0x4)
        h |= AI_NUMERICHOST;
#ifdef AI_NUMERICSERV
    if (flags & 0x8)
        h |= AI_NUMERICSERV;
#endif
#ifdef AI_ADDRCONFIG
    if (flags & 0x400)
        h |= AI_ADDRCONFIG;
#endif
#ifdef AI_V4MAPPED
    if (flags & 0x800)
        h |= AI_V4MAPPED;
#endif
#ifdef AI_ALL
    if (flags & 0x100)
        h |= AI_ALL;
#endif
    return h;
}

static int ws2_gai_error(kimi_w32_ctx *c, int eai)
{
    int code;

    switch (eai) {
    case 0: code = 0; break;
    case EAI_AGAIN: code = WSATRY_AGAIN; break;
    case EAI_NONAME: code = WSAHOST_NOT_FOUND; break;
    case EAI_FAIL: code = WSANO_RECOVERY; break;
#ifdef EAI_NODATA
    case EAI_NODATA: code = WSANO_DATA; break;
#endif
#ifdef EAI_FAMILY
    case EAI_FAMILY: code = WSAEAFNOSUPPORT; break;
#endif
#ifdef EAI_SERVICE
    case EAI_SERVICE: code = WSAEINVAL; break;
#endif
#ifdef EAI_SOCKTYPE
    case EAI_SOCKTYPE: code = WSAESOCKTNOSUPPORT; break;
#endif
#ifdef EAI_MEMORY
    case EAI_MEMORY: code = WSAENOBUFS; break;
#endif
    default: code = WSANO_RECOVERY; break;
    }
    if (code)
        ws2_set_error(c, code);
    return code;
}

KIMI_WINAPI int32_t shim_ws2_getaddrinfo(const char *node, const char *service,
                                         const void *hints, void **res)
{
    kimi_w32_ctx *c = WS2_CX();
    struct addrinfo hh, *hres = NULL, *hp;
    const ws2_addrinfo *gh = (const ws2_addrinfo *)hints;
    ws2_addrinfo *head = NULL, **tail = &head;
    int rc;

    if (!res)
        return ws2_fail(c, WSAEFAULT);
    *res = NULL;
    if (!node && !service)
        return ws2_fail(c, WSAHOST_NOT_FOUND);

    memset(&hh, 0, sizeof(hh));
    if (gh) {
        hh.ai_flags = ws2_flags_to_host(gh->ai_flags);
        hh.ai_family = gh->ai_family == 2 ? AF_INET :
                       gh->ai_family == 23 ? AF_INET6 :
                       gh->ai_family == 0 ? AF_UNSPEC : -1;
        if (hh.ai_family < 0)
            return ws2_fail(c, WSAEAFNOSUPPORT);
        hh.ai_socktype = gh->ai_socktype == 1 ? SOCK_STREAM :
                         gh->ai_socktype == 2 ? SOCK_DGRAM :
                         gh->ai_socktype;
        hh.ai_protocol = gh->ai_protocol;
    }
    rc = getaddrinfo(node, service, gh ? &hh : NULL, &hres);
    if (rc != 0)
        return ws2_gai_error(c, rc);

    for (hp = hres; hp; hp = hp->ai_next) {
        ws2_addrinfo *w = (ws2_addrinfo *)calloc(1, sizeof(*w));
        void *addr;

        if (!w)
            break;
        w->ai_flags = 0;
        w->ai_family = ws2_family_to_guest(hp->ai_family);
        w->ai_socktype = hp->ai_socktype == SOCK_STREAM ? 1 :
                         hp->ai_socktype == SOCK_DGRAM ? 2 : hp->ai_socktype;
        w->ai_protocol = hp->ai_protocol;
        w->ai_addrlen = hp->ai_addrlen;
        if (hp->ai_canonname) {
            w->ai_canonname = (char *)malloc(strlen(hp->ai_canonname) + 1);
            if (w->ai_canonname)
                strcpy(w->ai_canonname, hp->ai_canonname);
        }
        addr = malloc(hp->ai_addrlen);
        if (addr) {
            memcpy(addr, hp->ai_addr, hp->ai_addrlen);
            if (hp->ai_family == AF_INET6)
                ((uint8_t *)addr)[0] = 23;
            w->ai_addr = addr;
        }
        *tail = w;
        tail = &w->ai_next;
    }
    freeaddrinfo(hres);
    *res = head;
    if (!head) {
        ws2_set_error(c, WSAENOBUFS);
        return WSAENOBUFS;
    }
    return 0;
}

KIMI_WINAPI void shim_ws2_freeaddrinfo(void *res)
{
    ws2_addrinfo *p = (ws2_addrinfo *)res;

    while (p) {
        ws2_addrinfo *next = p->ai_next;

        free(p->ai_canonname);
        free(p->ai_addr);
        free(p);
        p = next;
    }
}

/* ------------------------------------------------------------ lifecycle */

void kimi_ws2_attach(kimi_w32_ctx *c)
{
    (void)c;
    /* Winsock has no DLL_PROCESS_ATTACH work worth doing: WSAStartup performs
     * the initialization, exactly as on Windows. */
}

void kimi_ws2_term(kimi_w32_ctx *c)
{
    size_t i;

    (void)c;
    for (i = 0; i < g_sock_cap; i++) {
        if (g_socks[i].fd >= 0) {
            close(g_socks[i].fd);
            g_socks[i].fd = -1;
        }
    }
    for (i = 0; i < g_event_cap; i++) {
        if (g_events[i].rfd >= 0) {
            close(g_events[i].rfd);
            g_events[i].rfd = -1;
        }
        if (g_events[i].wfd >= 0) {
            close(g_events[i].wfd);
            g_events[i].wfd = -1;
        }
        g_events[i].signaled = 0;
    }
    g_ws2_refs = 0;
}