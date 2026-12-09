#include <stdio.h>
#include <stdint.h>

extern unsigned long long kimi_test_xform(void);

int main(void) {
    unsigned long long bits = kimi_test_xform();
    printf("[xform] identity=%d translate=%d scale=%d order=%d rot90=%d rot-90=%d "
           "inverse=%d degenerate=%d rect=%d\n",
           (int)((bits >> 0) & 1), (int)((bits >> 1) & 1), (int)((bits >> 2) & 1),
           (int)((bits >> 3) & 1), (int)((bits >> 4) & 1), (int)((bits >> 5) & 1),
           (int)((bits >> 6) & 1), (int)((bits >> 7) & 1), (int)((bits >> 8) & 1));
    printf("[xform] checks=%d/9 bits=0x%02llx\n", (int)__builtin_popcountll(bits), bits);
    printf("[xform] %s\n", bits == 0x1ffULL ? "PASS" : "FAIL");
    return bits == 0x1ffULL ? 0 : 1;
}