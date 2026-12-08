/* Pipes: CreatePipe must hand back two handles that WriteFile/ReadFile and
 * _open_osfhandle+write/read can both use.  busybox's `sh` builds every
 * `a | b` from this primitive, so it has to work even though this layer cannot
 * spawn a second guest yet (see docs: CreateProcessA is unsupported). */
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>

int main(void)
{
    HANDLE rd = NULL, wr = NULL;
    DWORD got = 0;
    char buf[16];
    int wfd, rfd;

    if (!CreatePipe(&rd, &wr, NULL, 4096)) {
        printf("createpipe=failed %lu\n", (unsigned long)GetLastError());
        return 1;
    }
    if (!WriteFile(wr, "hello", 5, &got, NULL) || got != 5) {
        printf("writefile=failed\n");
        return 1;
    }
    memset(buf, 0, sizeof(buf));
    if (!ReadFile(rd, buf, 5, &got, NULL) || got != 5) {
        printf("readfile=failed\n");
        return 1;
    }
    printf("handle=%s\n", buf);

    /* The same pipe through CRT descriptors. */
    wfd = _open_osfhandle((intptr_t)wr, _O_WRONLY | _O_BINARY);
    rfd = _open_osfhandle((intptr_t)rd, _O_RDONLY | _O_BINARY);
    if (wfd < 0 || rfd < 0) {
        printf("osfhandle=failed\n");
        return 1;
    }
    if (write(wfd, "12345", 5) != 5) {
        printf("write=failed\n");
        return 1;
    }
    memset(buf, 0, sizeof(buf));
    if (read(rfd, buf, 5) != 5) {
        printf("read=failed\n");
        return 1;
    }
    printf("descriptor=%s\n", buf);

    /* PeekNamedPipe must report the queued byte count. */
    if (!WriteFile(wr, "abc", 3, &got, NULL))
        return 1;
    {
        DWORD avail = 0;

        if (!PeekNamedPipe(rd, NULL, 0, NULL, &avail, NULL) || avail != 3) {
            printf("peek=err %lu\n", (unsigned long)GetLastError());
            return 1;
        }
        printf("peek=%lu\n", (unsigned long)avail);
    }
    /* A pipe is a blocking handle: reading zero bytes must not spin forever. */
    CloseHandle(wr);
    memset(buf, 0, sizeof(buf));
    if (ReadFile(rd, buf, 3, &got, NULL) && got == 3)
        printf("drain=%s\n", buf);
    CloseHandle(rd);
    return 0;
}