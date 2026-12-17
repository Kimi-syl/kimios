/* Notes: host probe for the pure logic *and* the real /disk/notes round trip.
 *
 *   harness_notes [root]
 *
 * `root` is the host directory the guest's /disk maps onto (default
 * /tmp/notes-root). The harness creates the directory, points the guest
 * filesystem bridge at it, and then drives the same code paths the app uses on
 * the device: create -> save -> list -> load -> edit -> save under a new name
 * -> delete, plus the in-memory probe bits that need no filesystem.
 *
 * Output contract:
 *   [notes] FAIL <what>                    (one line per broken check)
 *   [notes] N check(s), M failure(s)
 *   [notes] PASS                           (only when M == 0)
 *
 * Exit status: 0 on success, otherwise the number of failures (clamped 255).
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

/* Exported by user/kimi-gui/src/notes_app.rs. */
uint64_t kimi_test_notes(void);
uint64_t kimi_test_notes_fs(void);

/* Provided by tools/host/kimi_host_fs.c: guest /disk -> <root>. */
void kimi_fs_root(const char *root);

static int checks;
static int failures;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok) {
        failures++;
        printf("[notes] FAIL %s\n", what);
    }
}

static void check_mask(uint64_t mask, int bits, const char *const *names)
{
    int i;

    for (i = 0; i < bits; i++) {
        if ((mask >> i) & 1u)
            check(0, names[i]);
        else
            check(1, names[i]);
    }
}

static void rm_rf(const char *path)
{
    char cmd[1024];

    if (snprintf(cmd, sizeof cmd, "rm -rf '%s'", path) < (int)sizeof cmd)
        (void)system(cmd);
}

int main(int argc, char **argv)
{
    static const char *const probe_names[] = {
        "title/body split loses a byte without a trailing newline",
        "4 KiB buffer overflows on a 5000-byte paste",
        "backspace at position 0 underflows",
        "body preview splits a UTF-8 code point",
        "save/load round trip differs",
        "note ordering is unstable",
        "two new notes get the same file name",
    };
    static const char *const fs_names[] = {
        "create does not add a file and catalog entry",
        "loading a new note does not open an empty editor",
        "typed text does not survive save",
        "fresh catalog does not list the note with a preview",
        "second note is not unique or missing on disk",
        "editing the second note does not persist",
        "delete does not remove the file",
        "a .new staging file is left behind",
    };
    const char *root = argc > 1 ? argv[1] : "/tmp/notes-root";
    uint64_t probe;
    uint64_t fs;
    char dir[512];

    kimi_fs_root(root);
    (void)mkdir(root, 0755);
    rm_rf(root);
    (void)mkdir(root, 0755);
    if (snprintf(dir, sizeof dir, "%s/notes", root) < (int)sizeof dir)
        (void)mkdir(dir, 0755);

    probe = kimi_test_notes();
    check_mask(probe, 7, probe_names);
    fs = kimi_test_notes_fs();
    check_mask(fs, 8, fs_names);

    printf("[notes] probe bits 0x%llx, fs bits 0x%llx\n",
           (unsigned long long)probe, (unsigned long long)fs);
    printf("[notes] %d check(s), %d failure(s)\n", checks, failures);
    if (failures == 0)
        printf("[notes] PASS\n");
    return failures > 255 ? 255 : failures;
}