/* KimiOS Windows compatibility layer - public entry point.
 *
 * kimi_win32_run() maps a real PE32+ (x86_64) Windows console image into the
 * current process, resolves its imports against the shim tables in this
 * directory, builds a TEB/PEB and a Windows command line, and calls the image
 * entry point (the MinGW/MSVC CRT startup).  Guest stdout and stderr are both
 * redirected to `out`.
 *
 * The call never lets a guest fault escape: SIGSEGV/SIGBUS/SIGILL/SIGFPE are
 * caught around the guest call and turned into KIMI_W32_ERR_CRASH.
 *
 * This is a compatibility layer, not a security boundary: guest code runs with
 * the host process' privileges and shares its address space.
 */
#ifndef KIMI_WIN32_H
#define KIMI_WIN32_H

#include <stddef.h>
#include <stdio.h>

/* Return value of a successful run is the guest exit code (0..0xffffffff).
 * Negative values are layer errors, never guest exit codes. */
enum {
    KIMI_W32_OK = 0,
    KIMI_W32_ERR_ARG = -1,    /* bad arguments from the host/JNI caller        */
    KIMI_W32_ERR_IO = -2,     /* image could not be read                       */
    KIMI_W32_ERR_FORMAT = -3, /* not a valid PE32+ x86_64 image                */
    KIMI_W32_ERR_MAP = -4,    /* could not reserve/map image or process memory  */
    KIMI_W32_ERR_RELOC = -5,  /* relocations missing or unsupported            */
    KIMI_W32_ERR_IMPORT = -6, /* imports could not be resolved (see err text)  */
    KIMI_W32_ERR_SETUP = -7,  /* TEB/PEB/stack setup failed                    */
    KIMI_W32_ERR_CRASH = -8,  /* guest raised a CPU fault, see err text        */
    KIMI_W32_ERR_UNSUP = -9   /* unsupported image feature (e.g. another arch) */
};

/* Run `exe` with the given argument vector.  `argv[0..argc-1]` are the guest's
 * arguments (its argv[1..]); the guest's argv[0] and the program path in
 * GetCommandLineA are always `exe`.  On failure a human readable message is written to err
 * (always NUL terminated when errlen > 0) and a negative KIMI_W32_ERR_* code is
 * returned.  On success the guest exit code is returned. */
int kimi_win32_run(const char *exe, int argc, char **argv, FILE *out,
                   char *err, size_t errlen);

/* Stable name for a KIMI_W32_ERR_* code (never NULL). */
const char *kimi_win32_strerror(int code);

#endif /* KIMI_WIN32_H */