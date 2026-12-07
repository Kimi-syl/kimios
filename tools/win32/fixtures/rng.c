/* rng.c - BCryptGenRandom returns fresh CSPRNG bytes on every call. */
#include <windows.h>
#include <bcrypt.h>
#include <stdio.h>
#include <string.h>

int main(void)
{
    unsigned char a[32], b[32];
    NTSTATUS s1, s2;

    memset(a, 0, sizeof(a));
    memset(b, 0, sizeof(b));
    s1 = BCryptGenRandom(NULL, a, sizeof(a), BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    s2 = BCryptGenRandom(NULL, b, sizeof(b), BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    printf("rng=%s distinct=%s nonzero=%s\n",
           s1 == 0 && s2 == 0 ? "ok" : "bad",
           memcmp(a, b, sizeof(a)) != 0 ? "ok" : "bad",
           (a[0] | a[31] | b[0] | b[31]) != 0 ? "ok" : "bad");
    return 0;
}