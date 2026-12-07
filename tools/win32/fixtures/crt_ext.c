/* Exercises the CRT surface added for the System32 console tools:
   wide/narrow string helpers, the strtol/wcstol families, character
   classification, safe string functions, path splitting, integer to text,
   locale and message lookup, the read-only registry, IsTextUnicode, the
   shlwapi trim helper and LoadStringW out of this module's own resources.

   Every line is a verdict so the host test can assert on them. */
#include <windows.h>
#include <shlwapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <wctype.h>
#include <locale.h>
#include <time.h>

static int failures;

static void report(const char *name, int ok)
{
    if (!ok)
        failures++;
    printf("%s=%s\n", name, ok ? "ok" : "FAIL");
}

int main(void)
{
    wchar_t wtmp[128];
    wchar_t *wend = NULL;
    char buf[256];
    char *end = NULL;
    char *p;
    int err = 0;

    /* 1. wcstol / wcstoul / wcstod with the Windows base handling. */
    errno = 0;
    printf("wcstol=%ld ", wcstol(L"-42abc", &wend, 10));
    printf("wcstol_end=%s ", (wend && *wend == L'a') ? "ok" : "FAIL");
    if (!wend || *wend != L'a')
        failures++;
    printf("wcstoul=%lu ", wcstoul(L"4294967295", NULL, 10));
    printf("wcstod=%.1f\n", wcstod(L"3.5xyz", NULL));

    /* 2. Narrow strtol / strtoul with errno on overflow. */
    errno = 0;
    printf("strtol=%ld ", strtol("1234", &end, 10));
    printf("strtoul=%lu ", strtoul("77", NULL, 10));
    errno = 0;
    (void)strtoul("99999999999999999999999", NULL, 10);
    printf("overflow_erange=%d\n", errno == ERANGE);

    /* 3. Wide searching helpers. */
    wcscpy(wtmp, L"alpha/beta/gamma");
    report("wcschr", wcschr(wtmp, L'/') == wtmp + 5);
    report("wcsrchr", wcsrchr(wtmp, L'/') == wtmp + 10);
    report("wcsstr", wcsstr(wtmp, L"beta") == wtmp + 6);
    report("wcspbrk", wcspbrk(wtmp, L"/") == wtmp + 5);
    {
        wchar_t tok[64];
        wchar_t *ctx = NULL;
        wchar_t *t;

        wcscpy(tok, L"a,b,c");
        t = wcstok(tok, L",", &ctx);
        report("wcstok", t && wcscmp(t, L"a") == 0);
    }

    /* 4. Case mapping and classification. */
    {
        char low[16] = "MiXeD";
        wchar_t wlow[16];

        _strlwr(low);
        wcscpy(wlow, L"MiXeD");
        _wcslwr(wlow);
        report("strlwr", strcmp(low, "mixed") == 0);
        report("wcslwr", wcscmp(wlow, L"mixed") == 0);
        report("stricmp", _stricmp("AbC", "abc") == 0);
        report("classify",
               isalpha('a') && isdigit('7') && isspace(' ') && !isalpha('1') &&
               iswupper(L'A') && iswdigit(L'5') && iswspace(L'\t') &&
               towupper(L'a') == L'A' && towlower(L'Q') == L'q');
    }

    /* 5. Safe string helpers: append, then a truncating _s call. */
    strcpy(buf, "abc");
    err = strcat_s(buf, sizeof(buf), "def");
    report("strcat_s", err == 0 && strcmp(buf, "abcdef") == 0);
    err = strncpy_s(buf, 16, "abcdefgh", 8);
    report("strncpy_s", err == 0 && strcmp(buf, "abcdefgh") == 0);

    /* 6. _splitpath_s. */
    {
        char drive[8], dir[128], name[64], ext[32];

        err = _splitpath_s("C:\\Windows\\System32\\cmd.exe", drive, sizeof(drive),
                           dir, sizeof(dir), name, sizeof(name), ext, sizeof(ext));
        report("splitpath", err == 0 && strcmp(drive, "C:") == 0 &&
                                strcmp(name, "cmd") == 0 && strcmp(ext, ".exe") == 0);
    }

    /* 7. _itoa_s and friends. */
    _itoa_s(-255, buf, sizeof(buf), 10);
    report("itoa", strcmp(buf, "-255") == 0);
    _ultoa(255, buf, 16);
    report("ultoa_hex", _stricmp(buf, "ff") == 0);

    /* 8. locale and message text. */
    {
        wchar_t dec[8];
        int n = GetLocaleInfoW(0x0409, LOCALE_SDECIMAL, dec, 8);

        report("locale_decimal", n == 2 && dec[0] == L'.');
    }
    {
        wchar_t *msg = NULL;
        DWORD n = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM,
                                 NULL, 2, 0, (wchar_t *)&msg, 0, NULL);
        report("format_message", n > 0 && msg && wcsstr(msg, L"cannot find") != NULL);
        if (msg)
            LocalFree(msg);
    }

    /* 9. The read-only registry view. */
    {
        HKEY key = NULL;
        LONG rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE,
                                L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                                0, KEY_READ, &key);

        if (rc == 0) {
            wchar_t value[128];
            DWORD type = 0, size = sizeof(value);

            rc = RegQueryValueExW(key, L"ProductName", NULL, &type,
                                  (BYTE *)value, &size);
            report("registry", rc == 0 && type == REG_SZ &&
                                   wcscmp(value, L"Windows 10 Pro") == 0);
            RegCloseKey(key);
        } else {
            report("registry", 0);
        }
    }

    /* 10. IsTextUnicode: an ASCII16 buffer is text, a random blob is not. */
    {
        wchar_t text[8];
        char blob[8] = {1, 2, 3, 4, 5, 6, 7, 8};
        int flags = 0;

        wcscpy(text, L"Hello");
        report("is_text_unicode", IsTextUnicode(text, 10, &flags) != 0);
        report("is_text_unicode_blob", IsTextUnicode(blob, 8, NULL) == 0);
    }

    /* 11. shlwapi trimming. */
    {
        wchar_t s[32];

        wcscpy(s, L"  padded\t ");
        StrTrimW(s, L" \t");
        report("strtrim", wcscmp(s, L"padded") == 0);
    }

    /* 12. LoadStringW out of this module's STRINGTABLE (id 101). */
    {
        wchar_t s[64];
        int n = LoadStringW(NULL, 101, s, 64);

        report("load_string", n > 0 && wcscmp(s, L"Hello from resources") == 0);
    }

    /* 13. File time conversion round trip. */
    {
        FILETIME ft;
        SYSTEMTIME st, back;

        GetSystemTime(&st);
        if (SystemTimeToFileTime(&st, &ft) && FileTimeToSystemTime(&ft, &back) &&
            FileTimeToLocalFileTime(&ft, &ft) && LocalFileTimeToFileTime(&ft, &ft)) {
            report("filetime", back.wYear == st.wYear && back.wDay == st.wDay);
        } else {
            report("filetime", 0);
        }
    }

    (void)p;
    printf("failures=%d\n", failures);
    return failures == 0 ? 0 : 1;
}