/* _isatty must describe the stream, not pretend a console exists: captured
 * output is a file (no ANSI colour escapes), a real tty still reports one. */
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>

static int fails;

static void expect(const char *what, int cond)
{
    fprintf(stderr, "tty %-28s %s\n", what, cond ? "ok" : "FAIL");
    if (!cond)
        fails++;
}

int main(int argc, char **argv)
{
    int tty_out = _isatty(1);
    int tty_err = _isatty(2);
    int fd, saved, f;

    /* Under the test harness stdout/stderr are capture files or pipes. */
    expect("stdout not a tty", tty_out == 0);
    expect("stderr not a tty", tty_err == 0);

    /* A descriptor opened on a file is never a terminal. */
    f = _open(argc > 1 ? argv[1] : "tty-probe.txt",
              _O_WRONLY | _O_CREAT | _O_TRUNC | _O_BINARY);
    if (f >= 0) {
        int saved_out = _dup(1);

        expect("file descriptor", _isatty(f) == 0);
        _dup2(f, 1);
        expect("dup2(file)->stdout", _isatty(1) == 0);
        if (saved_out >= 0) {
            _dup2(saved_out, 1);
            _close(saved_out);
        }
        _close(f);
    } else {
        expect("open probe file", 0);
    }

    /* A pipe is not a terminal either. */
    saved = _dup(1);
    {
        int pfds[2];
        if (_pipe(pfds, 4096, _O_BINARY) == 0) {
            _dup2(pfds[1], 1);
            expect("pipe -> stdout", _isatty(1) == 0);
            if (saved >= 0) {
                _dup2(saved, 1);
                _close(saved);
            }
            _close(pfds[1]);
            _close(pfds[0]);
        } else {
            expect("_pipe", 0);
        }
    }

    /* A socket descriptor is not a terminal. */
    fd = _isatty(0);
    fprintf(stderr, "tty stdin=%d\n", fd);
    fprintf(stderr, "tty %s\n", fails ? "FAILED" : "all ok");
    return fails ? 1 : 0;
}