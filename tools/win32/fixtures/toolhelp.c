/* toolhelp.c - snapshot module enumeration of the current process. */
#include <windows.h>
#include <tlhelp32.h>
#include <stdio.h>
#include <wchar.h>

int main(void)
{
    HANDLE snap;
    MODULEENTRY32W entry;
    int count = 0;
    int saw_exe = 0;
    int saw_kernel32 = 0;

    snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, GetCurrentProcessId());
    if (snap == INVALID_HANDLE_VALUE) {
        printf("snapshot=fail\n");
        return 1;
    }
    memset(&entry, 0, sizeof(entry));
    entry.dwSize = sizeof(entry);
    if (Module32FirstW(snap, &entry)) {
        do {
            count++;
            if (entry.szModule[0] && !saw_exe) {
                if (entry.hModule != NULL && entry.modBaseAddr != NULL)
                    saw_exe = 1;
            }
            if (wcscmp(entry.szModule, L"kernel32") == 0)
                saw_kernel32 = 1;
        } while (Module32NextW(snap, &entry));
    }
    CloseHandle(snap);
    printf("modules=%d\n", count);
    printf("exe=%d kernel32=%d err=%lu\n", saw_exe, saw_kernel32,
           (unsigned long)GetLastError());
    return 0;
}