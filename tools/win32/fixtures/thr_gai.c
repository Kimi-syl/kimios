/* getaddrinfo from a worker thread.
 *
 * Real Windows clients (the curl threaded resolver is the one that matters
 * here) resolve names on a CreateThread worker and read the result from the
 * main thread afterwards, so the shim has to work off the main thread too.
 */
#include <stdio.h>
#include <string.h>

#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>

static volatile LONG g_done;
static char g_first[64];

static DWORD WINAPI resolver(LPVOID param)
{
    const char *name = (const char *)param;
    struct addrinfo hints, *res = NULL;
    int rc;

    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    rc = getaddrinfo(name, "80", &hints, &res);
    if (rc == 0 && res && res->ai_family == AF_INET && res->ai_addr) {
        const unsigned char *b = (const unsigned char *)&((struct sockaddr_in *)res->ai_addr)->sin_addr;
        snprintf(g_first, sizeof(g_first), "%u.%u.%u.%u", b[0], b[1], b[2], b[3]);
    }
    if (res)
        freeaddrinfo(res);
    InterlockedExchange(&g_done, rc == 0 ? 1 : -1);
    return 0;
}

int main(int argc, char **argv)
{
    WSADATA wsa;
    const char *name = argc > 1 ? argv[1] : "localhost";
    HANDLE h;

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("thr_gai failed: startup\n");
        return 1;
    }
    h = CreateThread(NULL, 0, resolver, (LPVOID)name, 0, NULL);
    if (!h) {
        printf("thr_gai failed: create thread\n");
        return 1;
    }
    if (WaitForSingleObject(h, 10000) != WAIT_OBJECT_0) {
        printf("thr_gai failed: wait\n");
        CloseHandle(h);
        return 1;
    }
    CloseHandle(h);
    WSACleanup();
    if (g_done != 1) {
        printf("thr_gai failed: %s\n", name);
        return 1;
    }
    printf("thr_gai ok %s %s\n", name, g_first);
    return 0;
}