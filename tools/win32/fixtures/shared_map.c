/* shared_map.c - a named file mapping must be shared, not a private copy.
 *
 * busybox-w32's fork protocol hands its image and state to a child through a
 * named section ("Local\\..."): the parent writes, the child reads, through
 * two independent CreateFileMappingA handles.  A heap copy per handle looks
 * fine inside one process but the two sides never see each other's bytes.
 *
 * This fixture writes in the main thread and reads in a second thread through
 * its own CreateFileMappingA + MapViewOfFile handle, then does the reverse
 * (thread writes a second field, main thread reads it back).  It also checks
 * OpenFileMappingA attaches to the same bytes.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

#define MAP_NAME "Local\\kimi_shared_map_probe"
#define MAP_SIZE 4096

static HANDLE g_reader_done;
static char g_reader_saw[64];
static int g_reader_ok;

static DWORD WINAPI reader_thread(LPVOID unused)
{
    HANDLE m;
    char *view;

    (void)unused;
    m = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, MAP_SIZE, MAP_NAME);
    if (!m) {
        g_reader_ok = -1;
        SetEvent(g_reader_done);
        return 0;
    }
    view = (char *)MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    if (!view) {
        g_reader_ok = -2;
        SetEvent(g_reader_done);
        return 0;
    }
    snprintf(g_reader_saw, sizeof(g_reader_saw), "%s", view);
    g_reader_ok = strcmp(view, "written-by-main") == 0 ? 1 : 0;
    /* Write back through this thread's own view for the main thread to see. */
    memcpy(view + 64, "written-by-thread", 18);
    FlushViewOfFile(view, 0);
    UnmapViewOfFile(view);
    CloseHandle(m);
    SetEvent(g_reader_done);
    return 0;
}

int main(void)
{
    HANDLE map, open_map;
    char *view;
    HANDLE thread;
    DWORD wait_rc;
    int bad = 0;

    map = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, MAP_SIZE, MAP_NAME);
    if (!map) {
        printf("create failed\n");
        return 1;
    }
    view = (char *)MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    if (!view) {
        printf("map failed\n");
        return 1;
    }
    memcpy(view, "written-by-main", 16);

    g_reader_done = CreateEventA(NULL, 1, 0, NULL);
    thread = CreateThread(NULL, 0, reader_thread, NULL, 0, NULL);
    if (!thread) {
        printf("thread spawn failed\n");
        return 1;
    }
    wait_rc = WaitForSingleObject(g_reader_done, 20000);
    if (wait_rc != 0) {
        printf("reader did not finish (wait=%lu)\n", (unsigned long)wait_rc);
        return 1;
    }
    CloseHandle(thread);
    CloseHandle(g_reader_done);

    printf("reader_ok=%d reader_saw=%s main_saw=%s\n",
           g_reader_ok, g_reader_saw[0] ? g_reader_saw : "(nothing)",
           (char *)view + 64);
    if (g_reader_ok != 1)
        bad = 1;
    if (strcmp(view + 64, "written-by-thread") != 0) {
        printf("thread write not visible in main view\n");
        bad = 1;
    }

    /* A separate handle opened by name must attach to the same object. */
    open_map = OpenFileMappingA(FILE_MAP_ALL_ACCESS, 0, MAP_NAME);
    if (!open_map) {
        printf("open by name failed\n");
        bad = 1;
    } else {
        char *other = (char *)MapViewOfFile(open_map, FILE_MAP_ALL_ACCESS, 0, 0, 0);

        if (!other || strcmp(other, "written-by-main") != 0) {
            printf("open-by-name view does not share the bytes\n");
            bad = 1;
        }
        if (other)
            UnmapViewOfFile(other);
        CloseHandle(open_map);
    }

    UnmapViewOfFile(view);
    CloseHandle(map);
    printf("shared_map %s\n", bad ? "FAILED" : "ok");
    return bad ? 1 : 0;
}