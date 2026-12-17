/* FindFirstFileW/FindNextFileW/FindClose over a real directory, plus
 * GetFileTime, SearchPathW and GetFullPathNameW.  Creates its own files in
 * the current directory because the host test runs fixtures in a temp cwd. */
#include <stdio.h>
#include <string.h>

#include <windows.h>

static int make_file(const char *name, const char *data)
{
    HANDLE h = CreateFileA(name, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD wrote = 0;

    if (h == INVALID_HANDLE_VALUE)
        return -1;
    if (!WriteFile(h, data, (DWORD)strlen(data), &wrote, NULL) || wrote != strlen(data)) {
        CloseHandle(h);
        return -1;
    }
    CloseHandle(h);
    return 0;
}

static void wide_to_ascii(const WCHAR *w, char *out, int cap)
{
    int i = 0;

    while (w[i] && i + 1 < cap) {
        out[i] = (char)w[i];
        i++;
    }
    out[i] = '\0';
}

int main(void)
{
    WIN32_FIND_DATAW fd;
    HANDLE h;
    int count = 0, alpha = 0, beta = 0, bad = 0;
    char name[300];
    WCHAR buf[1024];
    WCHAR *part = NULL;
    DWORD n;
    FILETIME ft;

    if (make_file("fx_alpha.exe", "abc") != 0 ||
        make_file("fx_beta.exe", "de") != 0 || make_file("fx_note.txt", "x") != 0) {
        printf("find failed: create\n");
        return 1;
    }

    h = FindFirstFileW(L"*.exe", &fd);
    if (h == INVALID_HANDLE_VALUE) {
        printf("find failed: first\n");
        return 1;
    }
    do {
        wide_to_ascii(fd.cFileName, name, sizeof(name));
        if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
            bad = 1;
            continue;
        }
        if (strcmp(name, "fx_alpha.exe") == 0) {
            alpha = 1;
            if (fd.nFileSizeLow != 3 || fd.nFileSizeHigh != 0)
                bad = 1;
        } else if (strcmp(name, "fx_beta.exe") == 0) {
            beta = 1;
            if (fd.nFileSizeLow != 2)
                bad = 1;
        } else if (strcmp(name, "fx_note.txt") == 0) {
            bad = 1; /* "*.exe" must not return a .txt */
        }
        if (!fd.ftLastWriteTime.dwLowDateTime && !fd.ftLastWriteTime.dwHighDateTime)
            bad = 1;
        count++;
    } while (FindNextFileW(h, &fd));
    if (GetLastError() != ERROR_NO_MORE_FILES)
        bad = 1;
    if (!FindClose(h))
        bad = 1;

    h = FindFirstFileW(L"*.none", &fd);
    if (h != INVALID_HANDLE_VALUE || GetLastError() != ERROR_FILE_NOT_FOUND)
        bad = 1;
    else
        FindClose(h);

    h = CreateFileA("fx_alpha.exe", GENERIC_READ, FILE_SHARE_READ, NULL,
                    OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        bad = 1;
    } else {
        if (!GetFileTime(h, NULL, NULL, &ft) ||
            (!ft.dwLowDateTime && !ft.dwHighDateTime))
            bad = 1;
        CloseHandle(h);
    }

    n = SearchPathW(NULL, L"fx_alpha.exe", NULL, 1024, buf, &part);
    if (n == 0 || part == NULL)
        bad = 1;
    n = GetFullPathNameW(L"fx_alpha.exe", 1024, buf, &part);
    if (n == 0 || part == NULL)
        bad = 1;

    DeleteFileA("fx_alpha.exe");
    DeleteFileA("fx_beta.exe");
    DeleteFileA("fx_note.txt");
    if (bad || count != 2 || !alpha || !beta) {
        printf("find failed count=%d alpha=%d beta=%d bad=%d\n", count, alpha,
               beta, bad);
        return 1;
    }
    printf("find ok exe=%d\n", count);
    return 0;
}