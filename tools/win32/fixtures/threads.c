/* threads.c - real guest threads, contended interlocked counter, exit codes. */
#include <windows.h>
#include <stdio.h>

static volatile LONG g_counter;

static DWORD WINAPI worker(LPVOID param)
{
    int i;

    for (i = 0; i < 20000; i++)
        InterlockedIncrement(&g_counter);
    return (DWORD)(ULONG_PTR)param;
}

int main(void)
{
    DWORD tid1 = 0, tid2 = 0;
    DWORD code1 = 0, code2 = 0;
    HANDLE h1, h2;

    h1 = CreateThread(NULL, 0, worker, (LPVOID)(ULONG_PTR)11, 0, &tid1);
    h2 = CreateThread(NULL, 0, worker, (LPVOID)(ULONG_PTR)22, 0, &tid2);
    if (!h1 || !h2) {
        printf("create=fail\n");
        return 1;
    }
    printf("threads=%s tids=%s\n", (tid1 && tid2 && tid1 != tid2) ? "ok" : "bad",
           (tid1 && tid2) ? "ok" : "bad");
    printf("wait=%lu,%lu\n", (unsigned long)WaitForSingleObject(h1, 5000),
           (unsigned long)WaitForSingleObject(h2, 5000));
    printf("exit=%s,%s\n",
           GetExitCodeThread(h1, &code1) && code1 == 11 ? "ok" : "bad",
           GetExitCodeThread(h2, &code2) && code2 == 22 ? "ok" : "bad");
    printf("counter=%ld\n", (long)g_counter);
    printf("close=%d,%d\n", CloseHandle(h1) ? 1 : 0, CloseHandle(h2) ? 1 : 0);
    return 0;
}