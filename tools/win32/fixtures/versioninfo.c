/* Version information APIs.
 *
 * The fixture binary carries a VERSIONINFO resource (see versioninfo.rc), so
 * every query below must be served from the resource directory of the file
 * that is passed in.  argv[0] is resolved to a full path with
 * GetModuleFileNameW, which is how real Windows tools address themselves.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static void show(const char *what, const char *value)
{
    printf("%s=%s\n", what, value);
}

int main(int argc, char **argv)
{
    wchar_t path[1024];
    DWORD size, dummy;
    void *block = NULL;
    void *buf = NULL;
    UINT len = 0;
    VS_FIXEDFILEINFO *ffi;
    WORD *lang;
    wchar_t *text;
    (void)argc;
    (void)argv;

    size = GetModuleFileNameW(NULL, path, 1024);
    if (size == 0 || size >= 1024) {
        printf("module-name=fail\n");
        return 1;
    }

    size = GetFileVersionInfoSizeW(path, &dummy);
    if (size == 0) {
        printf("size=fail\n");
        return 1;
    }
    printf("size=%lu\n", (unsigned long)(size > 0 ? 1 : 0));

    block = malloc(size);
    if (!block || !GetFileVersionInfoW(path, 0, size, block)) {
        printf("info=fail\n");
        free(block);
        return 1;
    }
    show("info", "ok");

    if (!VerQueryValueW(block, L"\\", (void **)&ffi, &len) || len < sizeof(*ffi)) {
        printf("root=fail\n");
        return 1;
    }
    printf("root-signature=%08lx\n", (unsigned long)ffi->dwSignature);
    printf("root-file-version=%lu.%lu.%lu.%lu\n",
           (unsigned long)HIWORD(ffi->dwFileVersionMS),
           (unsigned long)LOWORD(ffi->dwFileVersionMS),
           (unsigned long)HIWORD(ffi->dwFileVersionLS),
           (unsigned long)LOWORD(ffi->dwFileVersionLS));

    if (!VerQueryValueW(block, L"\\VarFileInfo\\Translation", (void **)&lang, &len) ||
        len < sizeof(DWORD)) {
        printf("translation=fail\n");
        return 1;
    }
    printf("translation=%04x/%u\n", (unsigned)lang[0], (unsigned)lang[1]);

    if (!VerQueryValueW(block, L"\\StringFileInfo\\040904b0\\FileDescription",
                        (void **)&text, &len)) {
        printf("description=fail\n");
        return 1;
    }
    {
        char narrow[256];
        WideCharToMultiByte(CP_UTF8, 0, text, -1, narrow, sizeof(narrow), NULL, NULL);
        show("description", narrow);
    }

    if (!VerQueryValueW(block, L"\\StringFileInfo\\040904B0\\FileVersion",
                        (void **)&text, &len)) {
        printf("fileversion=fail\n");
        return 1;
    }
    {
        char narrow[256];
        WideCharToMultiByte(CP_UTF8, 0, text, -1, narrow, sizeof(narrow), NULL, NULL);
        show("fileversion", narrow);
    }

    /* A key that does not exist must fail and leave the outputs cleared. */
    buf = (void *)0x1;
    len = 7;
    if (VerQueryValueW(block, L"\\StringFileInfo\\040904b0\\NoSuchKey", &buf, &len))
        printf("missing=unexpected-success\n");
    else
        printf("missing=cleared-%d-%u\n", buf == NULL, (unsigned)len);

    /* Width-mismatched blocks must be rejected, not read. */
    if (VerQueryValueW(block, L"\\StringFileInfo\\040904b0", &buf, &len))
        printf("nokey=unexpected-success\n");
    else
        printf("nokey=rejected\n");

    free(block);
    return 0;
}