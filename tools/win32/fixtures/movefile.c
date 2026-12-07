/* movefile.c - MoveFileExW replace semantics and ERROR_NOT_SAME_DEVICE gap. */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int write_file(const wchar_t *path, const char *text)
{
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD written = 0;
    BOOL ok;

    if (h == INVALID_HANDLE_VALUE)
        return 0;
    ok = WriteFile(h, text, (DWORD)strlen(text), &written, NULL);
    CloseHandle(h);
    return ok && written == strlen(text);
}

static int read_file(const wchar_t *path, char *buf, DWORD cap)
{
    HANDLE h = CreateFileW(path, GENERIC_READ, 0, NULL, OPEN_EXISTING,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD got = 0;

    if (h == INVALID_HANDLE_VALUE)
        return 0;
    buf[0] = 0;
    ReadFile(h, buf, cap - 1, &got, NULL);
    buf[got] = 0;
    CloseHandle(h);
    return 1;
}

int main(void)
{
    char text[32];
    DWORD err = 0;

    if (!write_file(L"move_a.txt", "first") || !write_file(L"move_b.txt", "second")) {
        printf("write=fail\n");
        return 1;
    }
    printf("replace=%d\n", MoveFileExW(L"move_a.txt", L"move_b.txt",
                                       MOVEFILE_REPLACE_EXISTING)
                               ? 1
                               : 0);
    printf("content=%s\n", read_file(L"move_b.txt", text, sizeof(text)) &&
                                   strcmp(text, "first") == 0
                               ? "ok"
                               : text);

    if (!write_file(L"move_c.txt", "third")) {
        printf("write2=fail\n");
        return 1;
    }
    SetLastError(0);
    {
        BOOL moved = MoveFileExW(L"move_c.txt", L"move_b.txt", 0);
        DWORD save_err = GetLastError();

        printf("no_replace=%d err=%lu\n", moved ? 1 : 0, (unsigned long)save_err);
    }
    DeleteFileW(L"move_b.txt");
    DeleteFileW(L"move_c.txt");
    return 0;
}