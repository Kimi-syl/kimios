/* Winsock loopback echo over TCP: exercises WSAStartup, socket/bind/listen/
 * accept/connect, send/recv, select, ioctlsocket(FIONBIO/FIONREAD) and
 * closesocket.  Prints one deterministic line on success. */
#include <stdio.h>
#include <string.h>

#include <winsock2.h>
#include <ws2tcpip.h>

#define CHUNK 4096
#define CHUNKS 16

static int wait_fd(SOCKET s, int for_write)
{
    fd_set set;
    struct timeval tv;

    FD_ZERO(&set);
    FD_SET(s, &set);
    tv.tv_sec = 2;
    tv.tv_usec = 0;
    return select(0, for_write ? NULL : &set, for_write ? &set : NULL, NULL, &tv);
}

static int send_all(SOCKET s, const char *buf, int len)
{
    int done = 0;
    u_long nb = 1;

    if (ioctlsocket(s, FIONBIO, &nb) != 0)
        return -1;
    while (done < len) {
        int n = send(s, buf + done, len - done, 0);

        if (n > 0) {
            done += n;
            continue;
        }
        if (n == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK) {
            if (wait_fd(s, 1) <= 0)
                return -1;
            continue;
        }
        return -1;
    }
    return 0;
}

int main(void)
{
    WSADATA wsa;
    SOCKET srv = INVALID_SOCKET, cli = INVALID_SOCKET, acc = INVALID_SOCKET;
    struct sockaddr_in addr;
    int alen = sizeof(addr);
    unsigned short port;
    char out[CHUNK], in[CHUNK];
    int total = 0, c;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("ws2 echo failed: startup\n");
        return 1;
    }
    srv = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (srv == INVALID_SOCKET)
        goto bad;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons(0);
    addr.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0)
        goto bad;
    if (getsockname(srv, (struct sockaddr *)&addr, &alen) != 0)
        goto bad;
    port = ntohs(addr.sin_port);
    if (listen(srv, 4) != 0)
        goto bad;

    cli = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (cli == INVALID_SOCKET)
        goto bad;
    addr.sin_port = htons(port);
    if (connect(cli, (struct sockaddr *)&addr, sizeof(addr)) != 0)
        goto bad;
    if (wait_fd(cli, 1) != 1)
        goto bad;
    acc = accept(srv, NULL, NULL);
    if (acc == INVALID_SOCKET)
        goto bad;

    for (c = 0; c < CHUNKS; c++) {
        u_long avail = 0;
        int got = 0, sent = 0, i;

        for (i = 0; i < CHUNK; i++)
            out[i] = (char)((c * CHUNK + i) & 0xFF);
        if (send_all(cli, out, CHUNK) != 0)
            goto bad;
        while (got < CHUNK) {
            int n = recv(acc, in + got, CHUNK - got, 0);

            if (n <= 0)
                goto bad;
            if (memcmp(in + got, out + got, (size_t)n) != 0)
                goto bad;
            got += n;
        }
        if (send(acc, in, CHUNK, 0) != CHUNK)
            goto bad;
        if (wait_fd(cli, 0) != 1)
            goto bad;
        if (ioctlsocket(cli, FIONREAD, &avail) != 0 || avail < (u_long)CHUNK)
            goto bad;
        while (sent < CHUNK) {
            int n = recv(cli, out + sent, CHUNK - sent, 0);

            if (n <= 0)
                goto bad;
            sent += n;
        }
        if (memcmp(in, out, CHUNK) != 0)
            goto bad;
        total += CHUNK;
    }

    closesocket(acc);
    closesocket(cli);
    closesocket(srv);
    WSACleanup();
    printf("ws2 echo ok %d\n", total);
    return 0;

bad:
    if (acc != INVALID_SOCKET)
        closesocket(acc);
    if (cli != INVALID_SOCKET)
        closesocket(cli);
    if (srv != INVALID_SOCKET)
        closesocket(srv);
    WSACleanup();
    printf("ws2 echo failed %d\n", WSAGetLastError());
    return 1;
}