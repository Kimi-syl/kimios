#include <windows.h>

/* user32.dll is outside the supported import set: the loader must reject this
 * image with a diagnostic instead of crashing. */
int main(void)
{
    MessageBoxA(NULL, "hi", "kimi", 0);
    return 0;
}