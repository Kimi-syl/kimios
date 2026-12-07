/* kimi_win32.c - JNI glue for the KimiOS Windows compatibility layer.
 *
 * This file is deliberately thin: everything interesting lives in
 * android/jni/win32/, which is portable C11 with no Android or JNI
 * dependencies.  The wrapper only converts Java strings, splits the argument
 * string with the same quoting rules Windows uses, opens the capture file and
 * forwards to kimi_win32_run().
 *
 * Java side (android/java/com/kimios/libos/KimiWin32.java):
 *
 *     public static native int run(String exe, String args, String outFile);
 *
 * Return value: the guest's exit code when it ran to completion, or one of the
 * negative KIMI_W32_ERR_* codes from win32.h on a loader error.  This call
 * never throws and never lets guest faults reach the JVM: the portable core
 * installs SIGSEGV/SIGBUS/SIGILL/SIGFPE handlers around the guest call.
 */
#define _GNU_SOURCE 1 /* sigjmp_buf via win32_internal.h */
#include <jni.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "win32/win32.h"
#include "win32/win32_internal.h"

#ifdef __ANDROID__
#include <android/log.h>
#define KIMI_LOG_TAG "KimiWin32"
#define KIMI_LOGE(...) __android_log_print(ANDROID_LOG_ERROR, KIMI_LOG_TAG, __VA_ARGS__)
#else
#define KIMI_LOGE(...) ((void)0)
#endif

/* Split the Java argument string into argv the way the Windows CRT would.
 * Quoted arguments and backslash escapes are handled by the core helper. */
static int split_args(const char *args, char ***argv_out)
{
    int argc = 0;
    char **argv = NULL;

    if (!args || !*args) {
        *argv_out = NULL;
        return 0;
    }
    if (kimi_split_cmdline(args, &argv, &argc) != 0) {
        *argv_out = NULL;
        return 0;
    }
    *argv_out = argv;
    return argc;
}

JNIEXPORT jint JNICALL
Java_com_kimios_libos_KimiWin32_run(JNIEnv *env, jclass cls, jstring jexe, jstring jargs,
                                    jstring joutFile)
{
    const char *exe;
    const char *args = NULL;
    const char *out_path = NULL;
    char **argv = NULL;
    int argc = 0;
    char err[2048];
    FILE *out = NULL;
    int rc;

    (void)cls;
    if (!jexe)
        return KIMI_W32_ERR_ARG;
    exe = (*env)->GetStringUTFChars(env, jexe, NULL);
    if (!exe)
        return KIMI_W32_ERR_ARG;
    if (jargs)
        args = (*env)->GetStringUTFChars(env, jargs, NULL);
    if (joutFile)
        out_path = (*env)->GetStringUTFChars(env, joutFile, NULL);

    if (out_path && *out_path) {
        out = fopen(out_path, "wb");
        if (!out) {
            KIMI_LOGE("cannot open guest output file '%s'", out_path);
            rc = KIMI_W32_ERR_IO;
            goto done;
        }
    } else {
        /* No capture file: discard guest output instead of mixing it with the
         * Android log. */
        out = fopen("/dev/null", "wb");
    }

    argc = split_args(args, &argv);
    err[0] = '\0';
    rc = kimi_win32_run(exe, argc, argv, out, err, sizeof(err));
    if (rc < 0)
        KIMI_LOGE("kimi_win32_run(%s) failed: %d (%s) %s", exe, rc,
                  kimi_win32_strerror(rc), err);

done:
    if (out)
        fclose(out);
    kimi_free_argv(argv, argc);
    if (out_path)
        (*env)->ReleaseStringUTFChars(env, joutFile, out_path);
    if (args)
        (*env)->ReleaseStringUTFChars(env, jargs, args);
    (*env)->ReleaseStringUTFChars(env, jexe, exe);
    return (jint)rc;
}