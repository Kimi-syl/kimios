/* Imports three ws2_32 functions by ordinal (see ws2_ordinal.def): proves the
 * registry's ordinal table, not just name lookup.  No winsock headers here so
 * the linker cannot turn these into name imports. */
#include <stdio.h>
#include <string.h>

typedef unsigned long long K_SOCKET;

__declspec(dllimport) K_SOCKET socket(int af, int type, int proto);
__declspec(dllimport) int bind(K_SOCKET s, const void *addr, int len);
__declspec(dllimport) int closesocket(K_SOCKET s);
__declspec(dllimport) int WSAStartup(unsigned short version, void *data);
__declspec(dllimport) int WSACleanup(void);

struct k_sockaddr_in {
    unsigned short family;
    unsigned short port;
    unsigned char addr[4];
    unsigned char zero[8];
};

int main(void)
{
    K_SOCKET s;
    struct k_sockaddr_in a;
    char wsa[408];

    if (WSAStartup(0x0202, wsa) != 0) {
        printf("ordinal failed: startup\n");
        return 1;
    }
    s = socket(2 /* AF_INET */, 1 /* SOCK_STREAM */, 6 /* IPPROTO_TCP */);
    if (s == (K_SOCKET)-1) {
        printf("ordinal failed: socket\n");
        return 1;
    }
    memset(&a, 0, sizeof(a));
    a.family = 2;
    a.port = 0;
    a.addr[0] = 127;
    a.addr[3] = 1;
    if (bind(s, &a, sizeof(a)) != 0) {
        closesocket(s);
        printf("ordinal failed: bind\n");
        return 1;
    }
    closesocket(s);
    WSACleanup();
    printf("ordinal ok #2 #3 #23\n");
    return 0;
}