package com.kimios.libos;

/**
 * Runs a real Windows PE32+ (x86_64) console executable inside the KimiOS
 * process through the kernel32/msvcrt compatibility shim.
 *
 * <p>The guest only ever sees a Windows console: it writes to its standard
 * handles, and every byte it produces (stdout and stderr together) is captured
 * into {@code outFile}. Guest crashes are contained by the native layer, so a
 * malformed or hostile .exe can fail but cannot take the app down.
 *
 * <p>Supported today: MinGW/UCRT built console programs that use the C runtime
 * and the kernel32 subset documented in docs/win32-compat.md. Programs built
 * against the full Win32 GUI surface, or images for anything other than
 * x86_64, are rejected with a diagnostic instead of crashing.
 */
public final class KimiWin32 {
    private KimiWin32() {}

    /* Error codes returned by run(); they mirror KIMI_W32_ERR_* in win32.h. */
    public static final int OK = 0;
    public static final int ERR_ARG = -1;
    public static final int ERR_IO = -2;
    public static final int ERR_FORMAT = -3;
    public static final int ERR_MAP = -4;
    public static final int ERR_RELOC = -5;
    public static final int ERR_IMPORT = -6;
    public static final int ERR_SETUP = -7;
    public static final int ERR_CRASH = -8;
    public static final int ERR_UNSUP = -9;

    /**
     * Runs {@code exe} with {@code args} and captures its console output.
     *
     * @param exe     absolute path to the .exe image
     * @param args    argument string, parsed with Windows command line quoting
     *                rules; may be null or empty
     * @param outFile path of the file that receives guest stdout and stderr;
     *                when null the output is discarded
     * @return the guest exit code (>= 0) or a negative ERR_* code
     */
    public static native int run(String exe, String args, String outFile);
}