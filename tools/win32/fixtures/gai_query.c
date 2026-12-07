/* Name resolution through the winsock shim.
 *
 * The host test passes "localhost", which only needs /etc/hosts and therefore
 * behaves the same on every machine, so the check is about the ADDRINFOA
 * translation rather than about the network.  On a device the same binary is
 * handy for asking the resolver about a real name.
 *
 * Addresses are formatted by hand: inet_ntop lives in ws2_32 on Windows but
 * this layer does not have to shim it for a diagnostic fixture.
 */
#include <stdio.h>
#include <string.h>

#include <winsock2.h>
#include <ws2tcpip.h>

static void format(int family, const void *addr, char *buf, size_t len)
{
    const unsigned char *b = (const unsigned char *)addr;

    if (family == AF_INET)
        snprintf(buf, len, "%u.%u.%u.%u", b[0], b[1], b[2], b[3]);
    else if (family == AF_INET6)
        snprintf(buf, len, "[%02x%02x:%02x%02x:%02x%02x:%02x%02x:...]", b[0], b[1], b[2],
                 b[3], b[4], b[5], b[6], b[7]);
    else
        snprintf(buf, len, "?");
}

static int show(const char *what, const struct addrinfo *res)
{
    const struct addrinfo *p;
    int n = 0;

    for (p = res; p; p = p->ai_next) {
        char host[64] = "?";
        const void *addr;

        if (p->ai_family == AF_INET && p->ai_addr && p->ai_addrlen >= (int)sizeof(struct sockaddr_in))
            addr = &((struct sockaddr_in *)p->ai_addr)->sin_addr;
        else if (p->ai_family == AF_INET6 && p->ai_addr &&
                 p->ai_addrlen >= (int)sizeof(struct sockaddr_in6))
            addr = &((struct sockaddr_in6 *)p->ai_addr)->sin6_addr;
        else
            continue;
        format(p->ai_family, addr, host, sizeof(host));
        printf("gai %s family=%d %s\n", what, p->ai_family, host);
        n++;
    }
    if (n == 0)
        printf("gai %s no address\n", what);
    return n;
}

int main(int argc, char **argv)
{
    WSADATA wsa;
    struct addrinfo hints, *res = NULL;
    const char *name = argc > 1 ? argv[1] : "localhost";
    int rc, n;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("gai failed: startup\n");
        return 1;
    }
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    /* "ac" asks for AI_ADDRCONFIG, which is what real Windows clients pass:
     * it is also the one flag whose meaning differs most between the host
     * resolver and the Windows one. */
    if (argc > 2 && strcmp(argv[2], "ac") == 0)
        hints.ai_flags = AI_ADDRCONFIG;
    rc = getaddrinfo(name, "80", &hints, &res);
    if (rc != 0) {
        printf("gai failed: %s rc=%d\n", name, rc);
        WSACleanup();
        return 1;
    }
    n = show(name, res);
    freeaddrinfo(res);
    WSACleanup();
    return n > 0 ? 0 : 1;
}