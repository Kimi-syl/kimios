#include <stdio.h>
#include <string.h>

int main(void)
{
    const char *msg = "written by guest\n";
    char buf[128];
    FILE *f;
    size_t n;

    f = fopen("kimi_fileio.txt", "w");
    if (!f) {
        printf("open for write failed\n");
        return 1;
    }
    fputs(msg, f);
    fclose(f);

    f = fopen("kimi_fileio.txt", "r");
    if (!f) {
        printf("open for read failed\n");
        return 2;
    }
    n = fread(buf, 1, sizeof(buf) - 1, f);
    fclose(f);
    buf[n] = '\0';

    printf("length=%d\n", (int)strlen(buf));
    printf("contents=%s", buf);

    printf("remove=%d\n", remove("kimi_fileio.txt"));
    return 0;
}