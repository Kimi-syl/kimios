#include <stdio.h>
#include <string.h>
#include <windows.h>

/* Directory enumeration with the path spelling the guest actually uses.
 * busybox's ls is handed "Z:/tmp/x" (forward slashes) and used to fail with
 * ERROR_INVALID_PARAMETER because the pattern was split on '\\' only. */
int main(int argc, char **argv)
{
    char pattern[MAX_PATH];
    WIN32_FIND_DATAA fd;
    HANDLE h;
    int found = 0;
    int saw_alpha = 0, saw_beta = 0;

    if (argc < 2) {
        printf("usage: dir_enum <dir>\n");
        return 2;
    }
    snprintf(pattern, sizeof(pattern), "%s/*.txt", argv[1]);
    h = FindFirstFileA(pattern, &fd);
    if (h == INVALID_HANDLE_VALUE) {
        printf("find=err %lu\n", (unsigned long)GetLastError());
        return 1;
    }
    do {
        if (strcmp(fd.cFileName, "alpha.txt") == 0)
            saw_alpha = 1;
        if (strcmp(fd.cFileName, "beta.txt") == 0)
            saw_beta = 1;
        found++;
    } while (FindNextFileA(h, &fd));
    printf("found=%d names=%s%s err=%lu\n", found, saw_alpha ? "alpha" : "-",
           saw_beta ? "+beta" : "", (unsigned long)GetLastError());
    FindClose(h);

    /* GetFileAttributesExA must answer for the same forward-slash spelling. */
    snprintf(pattern, sizeof(pattern), "%s/alpha.txt", argv[1]);
    {
        WIN32_FILE_ATTRIBUTE_DATA attrs;

        if (!GetFileAttributesExA(pattern, GetFileExInfoStandard, &attrs)) {
            printf("attrs=err %lu\n", (unsigned long)GetLastError());
            return 1;
        }
        printf("attrs=%s size=%lu\n", (attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ? "dir" : "file",
               (unsigned long)attrs.nFileSizeLow);
    }

    /* A pattern with no wildcard still has to split correctly. */
    {
        HANDLE one = FindFirstFileA(argv[1], &fd);

        if (one == INVALID_HANDLE_VALUE) {
            printf("dir-only=err %lu\n", (unsigned long)GetLastError());
            return 1;
        }
        printf("dir-only=%s\n", (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ? "dir" : "file");
        FindClose(one);
    }
    return 0;
}