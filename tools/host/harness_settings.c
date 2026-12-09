/* Settings pages: host probe + page renders, no display needed.
 *
 *   harness_settings [root]
 *
 * `root` is the host directory the guest's /disk maps onto (default
 * /tmp/settings-root). The harness points the guest filesystem bridge at it,
 * runs the two probes exported by the module, then renders the five seeded
 * page variants into PPM files under <root>/settings_V.ppm so the layout can be
 * inspected without an emulator.
 *
 * Output contract:
 *   [settings] store bits 0x..
 *   [settings] pages bits 0x..
 *   [settings] FAIL <bit name>            (one line per set probe bit)
 *   [settings] render V rc=0 path=..
 *   [settings] PASS                       (only when both bitmasks and every render are 0)
 *
 * Exit status: 0 on success, otherwise the number of failures (clamped 255).
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

/* Exported by user/kimi-gui/src/settings.rs and settings_pages.rs. */
uint64_t kimi_test_settings_store(void);
uint64_t kimi_test_settings_pages(void);
uint64_t kimi_test_settings_pages_render(uint32_t *out, uint64_t cap, uint64_t variant);

/* Provided by tools/host/kimi_host_fs.c: guest /disk -> <root>. */
void kimi_fs_root(const char *root);

#define RENDER_W 480
#define RENDER_H 800
#define RENDER_VARIANTS 5

static int failures;

static void report_bits(const char *tag, uint64_t bits, const char *const *names, int count)
{
    int i;

    printf("[settings] %s bits 0x%llx\n", tag, (unsigned long long)bits);
    for (i = 0; i < count; i++) {
        if ((bits >> i) & 1u) {
            printf("[settings] FAIL %s.%s\n", tag, names[i]);
            failures++;
        }
    }
}

static int write_ppm(const char *path, const uint32_t *fb)
{
    FILE *f = fopen(path, "wb");
    int x, y;

    if (!f)
        return -1;
    if (fprintf(f, "P6\n%d %d\n255\n", RENDER_W, RENDER_H) <= 0) {
        fclose(f);
        return -1;
    }
    for (y = 0; y < RENDER_H; y++) {
        for (x = 0; x < RENDER_W; x++) {
            uint32_t p = fb[y * RENDER_W + x];
            unsigned char rgb[3];
            rgb[0] = (unsigned char)((p >> 16) & 0xff);
            rgb[1] = (unsigned char)((p >> 8) & 0xff);
            rgb[2] = (unsigned char)(p & 0xff);
            if (fwrite(rgb, 1, 3, f) != 3) {
                fclose(f);
                return -1;
            }
        }
    }
    return fclose(f) == 0 ? 0 : -1;
}

int main(int argc, char **argv)
{
    static const char *const store_names[] = {
        "store.save_load", "store.short_blob", "store.file_shape"};
    static const char *const page_names[] = {
        "pages.open_mapping", "pages.back", "pages.wifi_off", "pages.scan",
        "pages.network_switch", "pages.pair", "pages.display", "pages.font",
        "pages.about", "pages.render_all"};
    const char *root = argc > 1 ? argv[1] : "/tmp/settings-root";
    uint32_t *fb;
    uint64_t store, pages;
    int v;

    mkdir(root, 0755);
    kimi_fs_root(root);

    store = kimi_test_settings_store();
    pages = kimi_test_settings_pages();
    report_bits("store", store, store_names, 3);
    report_bits("pages", pages, page_names, 10);

    fb = (uint32_t *)calloc((size_t)RENDER_W * RENDER_H, 4);
    if (!fb) {
        printf("[settings] FAIL out of memory\n");
        return 1;
    }
    for (v = 0; v < RENDER_VARIANTS; v++) {
        char path[512];
        uint64_t rc;

        memset(fb, 0, (size_t)RENDER_W * RENDER_H * 4);
        rc = kimi_test_settings_pages_render(fb, RENDER_W * RENDER_H, (uint64_t)v);
        snprintf(path, sizeof path, "%s/settings_%d.ppm", root, v);
        if (rc == 0)
            rc = (uint64_t)(write_ppm(path, fb) != 0);
        printf("[settings] render %d rc=%llu path=%s\n", v, (unsigned long long)rc, path);
        if (rc)
            failures++;
    }
    free(fb);

    if (failures == 0) {
        printf("[settings] PASS\n");
        return 0;
    }
    printf("[settings] %d failure(s)\n", failures);
    return failures > 255 ? 255 : failures;
}