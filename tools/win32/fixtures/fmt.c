#include <stdio.h>

int main(void)
{
    printf("d=%d\n", -42);
    printf("u=%u\n", 42u);
    printf("x=%x X=%08X\n", 0xbeef, 0x1234);
    printf("s=[%s] [%5s] [%-5s] [%.3s]\n", "str", "ab", "cd", "abcdef");
    printf("c=%c %c\n", 'A', 'z');
    printf("f=%.2f %8.3f %e\n", 3.14159, 2.5, 1234.5);
    printf("ld=%ld zu=%zu\n", (long)123456, (size_t)987654321);
    printf("lld=%lld\n", (long long)-1234567890123LL);
    printf("pct=100%%\n");
    return 0;
}