/* loadlib.c - LoadLibraryExW resolves shimmed modules and rejects unknown ones. */
#include <windows.h>
#include <stdio.h>

int main(void)
{
    HMODULE kernel32_mod, ucrt_mod, ws2_mod, bad_mod;
    HMODULE ex_mod = NULL;
    DWORD err;

    kernel32_mod = LoadLibraryExW(L"kernel32.dll", NULL, 0);
    ucrt_mod = LoadLibraryExW(L"ucrtbase.dll", NULL, 0);
    ws2_mod = LoadLibraryExW(L"ws2_32.dll", NULL, 0);
    printf("known=%d,%d,%d\n", kernel32_mod ? 1 : 0, ucrt_mod ? 1 : 0,
           ws2_mod ? 1 : 0);

    SetLastError(0);
    bad_mod = LoadLibraryExW(L"kimi_no_such_module.dll", NULL, 0);
    err = GetLastError();
    printf("unknown=%s err=%lu\n", bad_mod == NULL ? "ok" : "bad",
           (unsigned long)err);

    printf("ex=%s\n",
           GetModuleHandleExW(0, L"kernel32.dll", &ex_mod) && ex_mod == kernel32_mod
               ? "ok"
               : "bad");
    return 0;
}