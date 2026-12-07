#include <windows.h>

/* CreateProcessA is a kernel32 export we deliberately do not provide: the
 * loader must list it as an unresolved import. */
int main(void)
{
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;

    si.cb = sizeof(si);
    CreateProcessA(NULL, "x", NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi);
    return 0;
}