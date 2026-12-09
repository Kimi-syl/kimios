/* getaddrinfo over "localhost": checks the Windows ADDRINFOA layout our shim
 * returns (family, socktype, port in network order, sockaddr length). */
#include <stdio.h>
#include <string.h>

#include <winsock2.h>
#include <ws2tcpip.h>

int main(void)
{
    WSADATA wsa;
    struct addrinfo hints, *res = NULL, *p;
    int found = 0, rc;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("gai failed: startup\n");
        return 1;
    }
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    rc = getaddrinfo("localhost", "80", &hints, &res);
    if (rc != 0) {
        WSACleanup();
        printf("gai failed: %d\n", rc);
        return 1;
    }
    for (p = res; p; p = p->ai_next) {
        struct sockaddr_in *a;

        if (p->ai_family != AF_INET || p->ai_socktype != SOCK_STREAM ||
            p->ai_addr == NULL || p->ai_addrlen < (int)sizeof(struct sockaddr_in))
            continue;
        a = (struct sockaddr_in *)p->ai_addr;
        if (ntohs(a->sin_port) != 80)
            continue;
        if (a->sin_addr.s_addr == 0)
            continue;
        found++;
    }
    freeaddrinfo(res);
    WSACleanup();
    if (found < 1) {
        printf("gai failed: no address\n");
        return 1;
    }
    printf("gai ok family=2 port=80 count=%d\n", found);
    return 0;
}