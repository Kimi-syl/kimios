/* busybox (and any Unix-shaped program) wraps a SOCKET in a CRT descriptor:
 *   fd = _open_osfhandle((intptr_t)s, _O_RDWR|_O_BINARY);
 * then uses write()/read()/fdopen() on it.  The layer has to keep one
 * descriptor space for files and sockets and translate in both directions.
 * This fixture pins that contract. */
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>

#include <winsock2.h>

int main(void)
{
    WSADATA wsa;
    SOCKET srv, cli, acc;
    struct sockaddr_in addr;
    int alen = sizeof(addr);
    unsigned short port;
    char in[8];
    int fd, n;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("startup failed\n");
        return 1;
    }
    srv = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons(0);
    addr.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0)
        return 1;
    if (getsockname(srv, (struct sockaddr *)&addr, &alen) != 0)
        return 1;
    port = ntohs(addr.sin_port);
    if (listen(srv, 2) != 0)
        return 1;
    cli = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    addr.sin_port = htons(port);
    if (connect(cli, (struct sockaddr *)&addr, sizeof(addr)) != 0)
        return 1;
    acc = accept(srv, NULL, NULL);
    if (acc == INVALID_SOCKET)
        return 1;

    fd = _open_osfhandle((intptr_t)cli, _O_RDWR | _O_BINARY);
    if (fd < 0) {
        printf("osfhandle failed\n");
        return 1;
    }
    printf("fd>=3=%d handle-kept=%d\n", fd >= 3,
           (SOCKET)_get_osfhandle(fd) == cli);

    if (write(fd, "ping", 4) != 4) {
        printf("write failed\n");
        return 1;
    }
    memset(in, 0, sizeof(in));
    n = recv(acc, in, 4, 0);
    printf("recv=%d %s\n", n, in);

    if (send(acc, "pong", 4, 0) != 4) {
        printf("send failed\n");
        return 1;
    }
    memset(in, 0, sizeof(in));
    n = read(fd, in, 4);
    printf("read=%d %s\n", n, in);

    /* fdopen() on a socket descriptor must give a stream that reads too. */
    {
        FILE *f;

        if (send(acc, "line\n", 5, 0) != 5)
            return 1;
        f = fdopen(fd, "rb");
        if (!f || fgets(in, sizeof(in), f) == NULL) {
            printf("fdopen failed\n");
            return 1;
        }
        printf("fdopen=%s\n", in);
        fclose(f);
    }
    closesocket(acc);
    closesocket(srv);
    WSACleanup();
    return 0;
}