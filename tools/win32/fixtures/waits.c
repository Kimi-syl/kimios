/* waits.c - WaitForMultipleObjects ordering, WAIT_ALL and WAIT_TIMEOUT. */
#include <windows.h>
#include <stdio.h>

int main(void)
{
    HANDLE events[2];
    DWORD r;
    HANDLE auto_event;

    events[0] = CreateEventW(NULL, TRUE, FALSE, NULL);
    events[1] = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!events[0] || !events[1]) {
        printf("create=fail\n");
        return 1;
    }

    r = WaitForMultipleObjects(2, events, FALSE, 0);
    printf("none=%lu\n", (unsigned long)r);

    SetEvent(events[1]);
    r = WaitForMultipleObjects(2, events, FALSE, 0);
    printf("index=%lu\n", (unsigned long)r);

    r = WaitForMultipleObjects(2, events, TRUE, 0);
    printf("all_partial=%lu\n", (unsigned long)r);

    SetEvent(events[0]);
    r = WaitForMultipleObjects(2, events, TRUE, 0);
    printf("all=%lu\n", (unsigned long)r);

    printf("reset=%d\n", ResetEvent(events[0]) ? 1 : 0);

    auto_event = CreateEventW(NULL, FALSE, TRUE, NULL);
    r = WaitForSingleObject(auto_event, 0);
    printf("auto_first=%lu\n", (unsigned long)r);
    r = WaitForSingleObject(auto_event, 0);
    printf("auto_second=%lu\n", (unsigned long)r);

    CloseHandle(events[0]);
    CloseHandle(events[1]);
    CloseHandle(auto_event);
    return 0;
}