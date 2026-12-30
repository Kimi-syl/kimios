/* Screen gallery: render every app screen to a PPM with no display at all.
 *
 * The emulator is a slow and blunt way to look at the UI - one screencap costs
 * a tap sequence, a wake-up and a PNG pull, and it only shows whatever the
 * device happens to be doing. This harness drives the real `draw_scene` into a
 * framebuffer instead and writes one image per screen, so a whole UI review is
 * a directory of files that can be diffed between commits.
 *
 *   harness_screens <root> [screen ...]
 *
 * `root` is the host directory that guest `/disk` maps onto (the images land in
 * `<root>/screens`). With no screen numbers it renders the whole gallery:
 * 0..18 are app indices (see AppKind). The remaining scenes cover navigation,
 * notifications and each Settings page. The exit status counts failures.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

uint64_t kimi_test_render(uint64_t app, uint64_t dst);
void kimi_fs_root(const char *root);

static const char *screen_name(int app) {
    static const char *apps[] = {
        "music", "clock", "settings", "calculator", "notes", "maps", "photos",
        "files", "weather", "terminal", "browser", "apk", "dvm", "market",
        "monitor", "plugins", "ai", "opencode", "pet",
    };
    static const char *extra[] = {
        "home1", "home2", "lock", "recents", "shade", "banner", "wallpaper",
        "appearance", "display", "home-lock", "navigation", "notices", "about",
        "wifi", "bluetooth", "search", "spring", "shortcuts", "pet-home",
        "light", "lock-empty", "shade-empty", "edit",
        "sunset", "lantern", "snowfall", "rainy",
        "agents", "command-tools", "agent-session", "agent-key",
        "theme-store", "theme-home", "theme-lock", "theme-library", "theme-import",
    };
    if (app >= 0 && app < 19) return apps[app];
    if (app >= 19 && app - 19 < (int)(sizeof extra / sizeof *extra)) return extra[app - 19];
    return "?";
}

int main(int argc, char **argv) {
    const char *root = argc > 1 ? argv[1] : "/tmp/kimiroot";
    kimi_fs_root(root);
    mkdir(root, 0755);

    char dir[512];
    snprintf(dir, sizeof dir, "%s/screens", root);
    mkdir(dir, 0755);

    int first = 1, last = 54;
    if (argc > 2) {
        first = last = -1;
    }

    int fail = 0, count = 0;
    if (argc > 2) {
        for (int i = 2; i < argc; i++) {
            int app = 0;
            if (sscanf(argv[i], "%d", &app) != 1) {
                printf("[screens] bad screen '%s'\n", argv[i]);
                fail++;
                continue;
            }
            char path[512];
            snprintf(path, sizeof path, "/disk/screens/s%02d.ppm", app);
            uint64_t rc = kimi_test_render((uint64_t)app, (uint64_t)(uintptr_t)path);
            printf("screen %02d %-10s rc=%llu\n", app, screen_name(app),
                   (unsigned long long)rc);
            if (rc) fail++;
            count++;
        }
    } else {
        (void)first;
        for (int app = 0; app <= last; app++) {
            char path[512];
            snprintf(path, sizeof path, "/disk/screens/s%02d.ppm", app);
            uint64_t rc = kimi_test_render((uint64_t)app, (uint64_t)(uintptr_t)path);
            printf("screen %02d %-10s rc=%llu\n", app, screen_name(app),
                   (unsigned long long)rc);
            if (rc) fail++;
            count++;
        }
    }

    printf("[screens] %d rendered, %d failure(s), in %s\n", count, fail, dir);
    return fail;
}
