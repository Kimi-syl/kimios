#include <windows.h>
#include <stdio.h>

int main(void)
{
    HANDLE f;
    DWORD wrote = 0, read_back = 0, size;
    char buf[64];
    const char *text = "kernel32 file\n";

    f = CreateFileA("kimi_k32.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        printf("create failed: %lu\n", (unsigned long)GetLastError());
        return 1;
    }
    WriteFile(f, text, (DWORD)lstrlenA(text), &wrote, NULL);
    CloseHandle(f);

    f = CreateFileA("kimi_k32.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        printf("open failed: %lu\n", (unsigned long)GetLastError());
        return 2;
    }
    size = GetFileSize(f, NULL);
    ReadFile(f, buf, sizeof(buf) - 1, &read_back, NULL);
    CloseHandle(f);
    buf[read_back] = '\0';

    printf("size=%lu read=%lu data=%s", (unsigned long)size,
           (unsigned long)read_back, buf);
    DeleteFileA("kimi_k32.txt");
    printf("deleted\n");
    return 0;
}