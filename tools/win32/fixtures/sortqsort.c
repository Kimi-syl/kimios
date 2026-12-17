/* sortqsort: exercises msvcrt qsort the way busybox's sort does - an array of
 * {char *str; int len;} records plus plain ints - and prints the sorted
 * result so the host test can compare exact text. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct line {
    char *str;
    int len;
};

static int cmp_line(const void *a, const void *b)
{
    const struct line *x = a;
    const struct line *y = b;

    return strcmp(x->str, y->str);
}

static int cmp_int(const void *a, const void *b)
{
    int x = *(const int *)a;
    int y = *(const int *)b;

    return x < y ? -1 : x > y ? 1 : 0;
}

int main(void)
{
    char *words[] = { "banana", "apple", "cherry", "apple" };
    struct line lines[4];
    int nums[6] = { 5, -3, 9, 0, -7, 2 };
    int i;

    qsort(words, 4, sizeof(words[0]), cmp_line);
    for (i = 0; i < 4; i++)
        printf("w%d=%s\n", i, words[i]);

    for (i = 0; i < 4; i++) {
        lines[i].str = words[i];
        lines[i].len = (int)strlen(words[i]);
    }
    qsort(lines, 4, sizeof(lines[0]), cmp_line);
    for (i = 0; i < 4; i++)
        printf("l%d=%.*s(%d)\n", i, lines[i].len, lines[i].str, lines[i].len);

    qsort(nums, 6, sizeof(nums[0]), cmp_int);
    for (i = 0; i < 6; i++)
        printf("n%d=%d\n", i, nums[i]);

    /* The "%s%c" shape is what busybox sort uses when it prints a line. */
    printf("sc1=[%s%c]", "banana", '\n');
    printf("sc2=[%s%c]", "cherry", '\n');
    printf("sc3=[%s]", "banana");
    printf("sc4=[%s%c]", "x", 'q');
    return 0;
}