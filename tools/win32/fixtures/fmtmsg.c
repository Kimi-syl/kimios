/* fmtmsg.c - FormatMessageA allocate-buffer path plus LocalFree. */
#include <windows.h>
#include <stdio.h>

int main(void)
{
    LPSTR buffer = NULL;
    DWORD len;
    LPSTR local;

    len = FormatMessageA(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_ALLOCATE_BUFFER |
                             FORMAT_MESSAGE_IGNORE_INSERTS,
                         NULL, ERROR_FILE_NOT_FOUND, 0, (LPSTR)&buffer, 0, NULL);
    printf("fmt=%s len=%s\n", buffer ? "ok" : "bad", len > 0 ? "ok" : "bad");
    if (buffer)
        printf("fmt_text=%s\n", buffer[0] ? "ok" : "bad");

    local = (LPSTR)LocalAlloc(LMEM_ZEROINIT, 32);
    printf("local=%s zero=%d\n", local ? "ok" : "bad",
           local && local[0] == 0 && local[31] == 0 ? 1 : 0);
    printf("localsize=%d\n", local && LocalSize(local) >= 32 ? 1 : 0);
    printf("localfree=%d,%d\n", LocalFree(local) ? 1 : 0,
           LocalFree(buffer) ? 1 : 0);
    return 0;
}