/* App that imports a companion DLL (add.dll) at load time and then exercises
 * the whole module API: GetProcAddress by name and by ordinal, refcounted
 * FreeLibrary, GetModuleHandle and GetModuleHandleEx, and the missing-DLL path.
 * Ship add.dll next to this .exe: that is the only thing a real tool expects. */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) int add(int a, int b);
__declspec(dllimport) int concat(char *out, const char *first, ...);
__declspec(dllimport) int dll_attach_count(void);

int main(void)
{
    HMODULE h;
    HMODULE hm = NULL;
    FARPROC p;
    char buf[64];
    int n;
    int (*vfn)(char *, const char *, ...);

    printf("dll-add=%d\n", add(2, 3));
    printf("dll-attach=%d\n", dll_attach_count());

    h = GetModuleHandleA("add.dll");
    printf("dll-getmodule=%d\n", h != NULL);
    if (!h) {
        printf("dll import failed\n");
        return 1;
    }

    p = GetProcAddress(h, "concat");
    vfn = (int (*)(char *, const char *, ...))(void *)p;
    if (p) {
        n = vfn(buf, "ab", "cd", "ef", (const char *)NULL);
        printf("dll-varargs=%d:%s\n", n, buf);
    } else {
        printf("dll-varargs=NULL\n");
    }

    p = GetProcAddress(h, (LPCSTR)1);
    printf("dll-ordinal=%d\n", p ? ((int (*)(int, int))(void *)p)(4, 6) : -1);
    p = GetProcAddress(h, "#2");
    printf("dll-hash-ordinal=%d\n", p != NULL);
    p = GetProcAddress(h, "no_such_export");
    printf("dll-bad-name=%d\n", p == NULL);

    /* Reference count: the import table already holds one reference. */
    h = LoadLibraryA("add.dll");
    FreeLibrary(h);
    printf("dll-refcount-kept=%d\n", GetModuleHandleA("add.dll") != NULL);

    printf("dll-moduleex=%d\n",
           GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                              (LPCSTR)(void *)&add, &hm) != 0 &&
               hm != NULL);

    /* Second release drops the last reference: DllMain(DETACH) runs and the
     * handle disappears from GetModuleHandle.  The mapping is intentionally
     * kept, so the stale import below still works (documented trade-off). */
    FreeLibrary(h);
    printf("dll-unloaded=%d\n", GetModuleHandleA("add.dll") == NULL);
    printf("dll-stale-call=%d\n", add(1, 2));

    SetLastError(0);
    h = LoadLibraryA("kimi_no_such_module.dll");
    printf("dll-missing=%d err=%lu\n", h == NULL,
           h ? 0UL : (unsigned long)GetLastError());
    printf("dll import ok\n");
    return 0;
}