#include <windows.h>

/* d3d11.dll is outside the supported import set: the loader must reject this
 * image with a diagnostic instead of crashing.  (user32.dll used to serve as
 * this example, but the console tools need it, so it is now a linked-stub
 * module and can no longer stand for "unsupported".)  The import is bound by
 * a generated import library so no Direct3D headers are required to build. */
__declspec(dllimport) long D3D11CreateDevice(void *adapter, int driver, void *software,
                                             unsigned flags, const void *levels,
                                             unsigned count, unsigned sdk,
                                             void **device, unsigned *feature,
                                             void **context);

int main(void)
{
    void *dev = NULL;

    D3D11CreateDevice(NULL, 0, NULL, 0, NULL, 0, 0, &dev, NULL, NULL);
    return 0;
}