/* Redirection primitives: the descriptor moves busybox's shell performs
 * before it starts a command (<file, >file, 2>file, 2>&1). */
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

/* mingw's <fcntl.h> only exposes the _O_* flags, so name the fcntl commands
 * the way msvcrt numbers them. */
#ifndef F_DUPFD
#define F_DUPFD 0
#define F_GETFD 1
#define F_SETFD 2
#define F_GETFL 3
#define F_SETFL 4
#endif

/* msvcrt's import library does not export _fcntl, so reach it the way a
 * dynamic loader would: resolve it from the DLL at run time. */
typedef int (*fcntl_fn)(int, int, int);

static int fails;

static void expect(const char *what, int cond)
{
    fprintf(stderr, "redir %-22s %s\n", what, cond ? "ok" : "FAIL");
    if (!cond)
        fails++;
}

int main(int argc, char **argv)
{
    const char *path = argc > 1 ? argv[1] : "redir-out.txt";
    FILE *f;
    int fd, saved, dupfd, rc;
    fcntl_fn fcntl_p = (fcntl_fn)(void *)GetProcAddress(GetModuleHandleA("msvcrt.dll"), "_fcntl");

    if (!fcntl_p)
        fcntl_p = (fcntl_fn)(void *)GetProcAddress(GetModuleHandleA("ucrtbase.dll"), "_fcntl");
    expect("resolve _fcntl", fcntl_p != NULL);

    /* 1. fcntl(F_DUPFD, n) must give a descriptor at or above n. */
    dupfd = fcntl_p ? fcntl_p(1, F_DUPFD, 10) : -1;
    expect("fcntl(F_DUPFD,10)>=10", dupfd >= 10);
    if (dupfd >= 0)
        _close(dupfd);

    /* 2. _dup2 onto stdout, write through printf, then restore. */
    saved = _dup(1);
    expect("_dup(1)>2", saved > 2);
    f = fopen(path, "w");
    expect("fopen out", f != NULL);
    if (!f || saved < 0)
        return 1;
    fd = _fileno(f);
    {
        int r1 = _dup2(fd, 1);

        fprintf(stderr, "dup2ret file->1 = %d (filefd=%d)\n", r1, fd);
        expect("dup2(file,1)", r1 == 1);
    }
    printf("redirected-line\n");
    fflush(stdout);
    {
        int r2 = _dup2(saved, 1);

        fprintf(stderr, "dup2ret saved->1 = %d\n", r2);
        expect("dup2(saved,1)", r2 == 1);
    }
    fclose(f);

    /* 3. append mode: reopen with "a" and check the file grew. */
    f = fopen(path, "a");
    if (f) {
        _dup2(_fileno(f), 1);
        printf("appended-line\n");
        fflush(stdout);
        _dup2(saved, 1);
        fclose(f);
    }

    /* 4. 2>&1: point stderr at the same file, write, then put it back. */
    {
        int saved_err = _dup(2);
        int tmp = _open(path, _O_WRONLY | _O_APPEND | _O_BINARY);

        expect("save stderr", saved_err > 2);
        if (tmp >= 0) {
            expect("dup2(file,2)", _dup2(tmp, 2) == 2);
            fflush(stderr);
            _close(tmp);
        }
        if (saved_err > 2) {
            expect("restore stderr", _dup2(saved_err, 2) == 2);
            _close(saved_err);
        }
    }

    /* 5. read the file back through the CRT. */
    f = fopen(path, "r");
    if (f) {
        char line[64];
        int lines = 0;

        while (fgets(line, sizeof(line), f))
            lines++;
        fclose(f);
        expect("file has 2 lines", lines >= 2);
    }

    /* 6. restoring stdout must still work after all the moves. */
    _dup2(saved, 1);
    _close(saved);
    rc = fcntl_p ? fcntl_p(1, F_GETFD, 0) : -1;
    expect("F_GETFD(stdout)==0", rc == 0);

    fprintf(stderr, "redir %s\n", fails ? "FAILED" : "all ok");
    return fails ? 1 : 0;
}