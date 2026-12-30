/* Theme Store pack roundtrip harness: verifies built-in apply + persistence,
 * dual KimiOS+Lively ZIP export & overwrite, inbox roundtrip preview/install,
 * standalone Lively Type-11 picture import, non-picture Lively rejection, and
 * procedural wallpaper PNG snapshot export.
 */
#include <stdint.h>
#include <stdio.h>
#include <sys/stat.h>

uint64_t kimi_test_packs(void);
void kimi_fs_root(const char *root);

int main(int argc, char **argv) {
    static const char *const NAMES[] = {
        "builtin_apply_persist",
        "export_dual_zip_overwrite",
        "inbox_roundtrip_install",
        "lively_picture_import",
        "lively_non_picture_reject",
        "procedural_png_export",
    };
    const char *root = argc > 1 ? argv[1] : "/tmp/packs-root";
    mkdir(root, 0755);
    kimi_fs_root(root);

    uint64_t bits = kimi_test_packs();
    int fail = 0;
    for (int i = 0; i < 6; i++) {
        int bad = (int)((bits >> i) & 1u);
        printf("[packs] %d %-28s %s\n", i + 1, NAMES[i], bad ? "FAIL" : "ok");
        fail |= bad;
    }
    printf("[packs] bits=0x%llx %s\n", (unsigned long long)bits, fail ? "FAIL" : "PASS");
    return fail ? 1 : 0;
}
