"""Document how a user actually launches a Windows or Linux GUI-less program."""
import io
import sys

W = "docs/win32-compat.md"
with io.open(W, "r", encoding="utf-8", newline="") as f:
    win = f.read()

anchor = "## Layout"
section = """## Running a Windows program

Three ways in, all of which end in the same `kimi_win32_run` call:

| How | What to type |
| --- | --- |
| KimiOS shell (Terminal app, `kimi>`) | `win32 app.exe [args]` or `wine app.exe` |
| Shell, by name | `hello.exe two words` — any command ending in `.exe` is routed to the Win32 loader |
| Android intent (automation) | `adb shell am start -n com.kimios.libos/.MainActivity --es w32 /data/user/0/com.kimios.libos/files/disk/apps/hello.exe --es wargs "one two" --es dest files/disk/tmp/win32_out.txt` |

The shell resolves a bare name against `/disk/apps/`, `/disk/`, and the Alpine
sysroot's `/usr/bin`; an absolute `/disk/...` path is used as it stands. Program
output arrives in `/disk/tmp/win32_out.txt` (the `dest` extra or `WIN32_OUT`
constant), which the shell then prints; a negative exit code is a
`KIMI_W32_ERR_*` loader error, so `[win32 error 8]` means "the guest crashed"
rather than "the program returned 8".

Staging a binary: `adb push app.exe /data/local/tmp/` then
`adb shell "run-as com.kimios.libos cp /data/local/tmp/app.exe files/disk/apps/"`
— the app's own `files/` directory is the only place it may read from.

## Layout"""
if "## Running a Windows program" in win:
    print("win32 doc already has the launch section")
else:
    if anchor not in win:
        sys.exit("win32 anchor not found")
    win = win.replace(anchor, section, 1)
    with io.open(W, "w", encoding="utf-8", newline="") as f:
        f.write(win)
    print("win32 doc updated")

D = "docs/desktop-lite-native.md"
with io.open(D, "r", encoding="utf-8", newline="") as f:
    desk = f.read()
if "## Running a Linux binary" in desk:
    print("desktop doc already has the launch section")
else:
    # Append at the end: the file is a long design record.
    desk = desk.rstrip() + """

## Running a Linux binary

| How | What to type |
| --- | --- |
| KimiOS shell | `alpine usr/bin/hello [args]` or just `hello` when it is on the sysroot PATH |
| Shell, resolved | `node`, `npm`, `python3` are looked up in the Alpine sysroot like any other command |
| Android intent (automation) | `adb shell am start -n com.kimios.libos/.MainActivity --es linux usr/bin/hello --es arg "one two"` |

The intent path runs the request on a background thread and logs
`linux_run <path> exit=<code>`; the shell path streams the guest's stdout back
into the Terminal.

Two device-level caveats are worth knowing. The x86_64 loader refuses an aarch64
image with `kimi-elf: cannot run <path>: guest ELF is aarch64, but this build can
only run x86_64 Linux binaries`. And on Android, glibc's `pthread_create` dies
because the seccomp policy traps `clone3` — a program that needs threads should
be an Alpine/musl build, which uses `clone`.
"""
    with io.open(D, "w", encoding="utf-8", newline="") as f:
        f.write(desk)
    print("desktop doc updated")