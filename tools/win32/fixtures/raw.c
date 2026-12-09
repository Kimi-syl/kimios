#include <windows.h>

int main(void)
{
    DWORD wrote = 0;
    const char *msg = "raw writefile ok\n";
    HANDLE h = GetStdHandle(STD_OUTPUT_HANDLE);
    const char *cl = GetCommandLineA();

    WriteFile(h, "cmdline=", 8, &wrote, NULL);
    WriteFile(h, cl, (DWORD)lstrlenA(cl), &wrote, NULL);
    WriteFile(h, "\n", 1, &wrote, NULL);
    WriteFile(h, msg, (DWORD)lstrlenA(msg), &wrote, NULL);
    return 7;
}