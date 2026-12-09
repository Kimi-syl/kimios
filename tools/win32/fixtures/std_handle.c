/* SetStdHandle/GetStdHandle round trip: replace stdout with a real file
 * handle, observe GetStdHandle returning it, then restore the default. */
#include <stdio.h>
#include <string.h>

#include <windows.h>

int main(void)
{
    HANDLE orig = GetStdHandle(STD_OUTPUT_HANDLE);
    HANDLE file, seen;
    DWORD wrote = 0;
    char buf[64] = "";
    DWORD got = 0;
    int ok = 1;

    if (orig == INVALID_HANDLE_VALUE)
        ok = 0;
    file = CreateFileA("fx_stdhandle.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                       FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE)
        ok = 0;
    else {
        if (!SetStdHandle(STD_OUTPUT_HANDLE, file))
            ok = 0;
        seen = GetStdHandle(STD_OUTPUT_HANDLE);
        if (seen != file)
            ok = 0;
        if (!WriteFile(seen, "std", 3, &wrote, NULL) || wrote != 3)
            ok = 0;
    }
    if (!SetStdHandle(STD_OUTPUT_HANDLE, orig))
        ok = 0;
    if (GetStdHandle(STD_OUTPUT_HANDLE) != orig)
        ok = 0;
    if (file != INVALID_HANDLE_VALUE) {
        CloseHandle(file);
        file = CreateFileA("fx_stdhandle.txt", GENERIC_READ, FILE_SHARE_READ, NULL,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        if (file == INVALID_HANDLE_VALUE || !ReadFile(file, buf, 3, &got, NULL) ||
            got != 3 || memcmp(buf, "std", 3) != 0)
            ok = 0;
        else
            buf[got] = '\0';
        if (file != INVALID_HANDLE_VALUE)
            CloseHandle(file);
    }
    DeleteFileA("fx_stdhandle.txt");
    if (!ok) {
        printf("stdhandle failed\n");
        return 1;
    }
    printf("stdhandle ok\n");
    return 0;
}