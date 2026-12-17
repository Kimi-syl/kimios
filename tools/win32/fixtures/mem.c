/* mem.c - kernel32 memory, time and directory surface. */
#include <windows.h>
#include <stdio.h>
#include <string.h>

int main(void)
{
    char *va = (char *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                    PAGE_READWRITE);
    char *heap = (char *)HeapAlloc(GetProcessHeap(), 0, 64);
    char cwd[512];
    DWORD got;
    FILETIME ft;
    LARGE_INTEGER qpc, freq;
    DWORD attrs;

    if (!va || !heap) {
        printf("alloc failed\n");
        return 1;
    }
    strcpy(va, "virtual memory");
    strcpy(heap, "heap memory");
    printf("va=%s heap=%s\n", va, heap);

    got = GetCurrentDirectoryA(sizeof(cwd), cwd);
    printf("cwd=%s (len %lu)\n", got > 0 ? "ok" : "bad", (unsigned long)got);

    CreateDirectoryA("kimi_dir", NULL);
    attrs = GetFileAttributesA("kimi_dir");
    printf("dir=%s\n", (attrs & FILE_ATTRIBUTE_DIRECTORY) ? "ok" : "bad");
    printf("rmdir=%d\n", RemoveDirectoryA("kimi_dir") ? 1 : 0);

    Sleep(1);
    GetSystemTimeAsFileTime(&ft);
    printf("tick=%s time=%s\n",
           GetTickCount() > 0 ? "ok" : "bad",
           (ft.dwHighDateTime | ft.dwLowDateTime) ? "ok" : "bad");
    printf("qpc=%s\n",
           QueryPerformanceCounter(&qpc) && QueryPerformanceFrequency(&freq) &&
                   freq.QuadPart > 0
               ? "ok"
               : "bad");

    printf("free=%d\n", VirtualFree(va, 0, MEM_RELEASE) ? 1 : 0);
    printf("heapfree=%d\n", HeapFree(GetProcessHeap(), 0, heap) ? 1 : 0);
    return 0;
}