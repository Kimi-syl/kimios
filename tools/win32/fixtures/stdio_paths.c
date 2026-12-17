#include <io.h>
#include <stdio.h>
#include <string.h>

/* A guest reaches stdout two ways: by name (`stdout`, which the MinGW headers
 * define as __acrt_iob_func(1)) and by index (`__iob_func() + 1`).  Both must
 * land on a real 48-byte _iobuf whose counters the layer controls.  When the
 * guest-visible array was the wrong stride, every stdio write silently
 * vanished and only printf() worked - this fixture pins the whole surface. */
int main(void)
{
    char buf[16];

    fprintf(stdout, "%s%c", "banana", '\n');
    fputs("fputs-line\n", stdout);
    fwrite("fwrite-line\n", 1, 12, stdout);
    fprintf(stdout, "%d%s|", 4, "x");
    printf("%s|%c|", "y", 'z');
    fflush(stdout);

    /* Redirect-style round trip through an explicit FILE* opened on a pipe
     * descriptor would need fork(); a temporary file covers the same code. */
    {
        FILE *f = fopen("stdio_probe.tmp", "wb+");

        if (!f) {
            printf("tmp=failed\n");
            return 1;
        }
        fputs("round", f);
        rewind(f);
        memset(buf, 0, sizeof(buf));
        if (fgets(buf, sizeof(buf), f) == NULL) {
            fclose(f);
            printf("read=failed\n");
            return 1;
        }
        fclose(f);
        remove("stdio_probe.tmp");
        printf("tmp=%s\n", buf);
    }
    printf("fileno(stdout)=%d\n", _fileno(stdout) >= 0 ? 1 : 0);
    return 0;
}