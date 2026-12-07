/* Name resolution through the winsock shim.
 *
 * The host test passes "localhost", which only needs /etc/hosts and therefore
 * behaves the same on every machine, so the check is about the ADDRINFOA
 * translation rather than about the network.  On a device the same binary is
 * handy for asking the resolver about a real name.
 */
#include <stdio.h>
#include <string.h>

#include <winsock2.h>
#include <ws2tcpip.h>

static void show(const char *what, const struct addrinfo *res)
{
    const struct addrinfo *p;
    int n = 0;

    for (p = res; p; p = p->ai_next) {
        char host[64] = "?";
        void *addr;

        if (p->ai_family == AF_INET && p->ai_addr && p->ai_addrlen >= (int)sizeof(struct sockaddr_in))
            addr = &((struct sockaddr_in *)p->ai_addr)->sin_addr;
        else if (p->ai_family == AF_INET6 && p->ai_addr &&
                 p->ai_addrlen >= (int)sizeof(struct sockaddr_in6))
            addr = &((struct sockaddr_in6 *)p->ai_addr)->sin6_addr;
        else
            continue;
        if (!inet_ntop(p->ai_family, addr, host, sizeof(host)))
            strcpy(host, "?");
        printf("gai %s family=%d %s\n", what, p->ai_family, host);
        n++;
    }
    if (n == 0)
        printf("gai %s no address\n", what);
}

int main(int argc, char **argv)
{
    WSADATA wsa;
    struct addrinfo hints, *res = NULL;
    const char *name = argc > 1 ? argv[1] : "localhost";
    int rc;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("gai failed: startup\n");
        return 1;
    }
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    rc = getaddrinfo(name, "80", &hints, &res);
    if (rc != 0) {
        printf("gai failed: %s rc=%d\n", name, rc);
        WSACleanup();
        return 1;
    }
    show(name, res);
    freeaddrinfo(res);
    WSACleanup();
    return 0;
}