#include <stdio.h>

int main(int argc, char **argv)
{
    int i;

    printf("calls: argc=%d\n", argc);
    for (i = 0; i < argc; i++)
        printf("calls: arg %d is %s\n", i, argv[i]);
    return 42;
}