#include <windows.h>

/* WaitForDebugEvent is a real kernel32 export that this layer deliberately
 * does not provide, so the loader must report it as an unresolved import.
 * (CreateProcessA used to be the example here; it now has a shim, which is
 * the point of the busybox work, so the fixture moved to a name that stays
 * honest - if this test ever fails, a shim was added for it.) */
int main(void)
{
    DEBUG_EVENT ev;

    WaitForDebugEvent(&ev, 0);
    return 0;
}