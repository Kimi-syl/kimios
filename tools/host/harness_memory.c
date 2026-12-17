// Static memory budget of the browser engine, measured not estimated.
//
// kimi_test_mem (web/engine.rs) returns the exact `size_of` products of the
// fixed allocations, so this table cannot drift away from the code. The stated
// budget for the whole browser (DOM, cascade, layout, JS, images, page source)
// is 64 MiB; the 480x800 framebuffer itself is separate.

#include <stdio.h>
#include <stdint.h>

extern uint64_t kimi_test_mem(uint64_t *out, uint64_t cap);

static const char *LABELS[10] = {
    "Engine struct",
    "DOM nodes",
    "Text arena",
    "Computed styles",
    "Stylesheet rules",
    "Layout fragments",
    "Image store",
    "CSS parse tables",
    "JS interpreter",
    "Page source",
};

int main(void) {
    uint64_t w[16] = {0};
    uint64_t n = kimi_test_mem(w, 16);
    if (n < 14) {
        printf("[memory] FAIL kimi_test_mem returned %llu\n",
               (unsigned long long)n);
        return 1;
    }
    const uint64_t budget = 64ull * 1024 * 1024;
    printf("[memory] budget=%llu bytes (64 MiB)\n", (unsigned long long)budget);
    printf("[memory] %-18s %12s %10s %7s\n", "area", "bytes", "KiB", "%");
    uint64_t total = 0;
    for (int i = 0; i < 10; i++) {
        uint64_t b = w[i];
        total += b;
        printf("[memory] %-18s %12llu %10llu %6llu%%\n", LABELS[i],
               (unsigned long long)b, (unsigned long long)((b + 1023) / 1024),
               (unsigned long long)((b * 100) / budget));
    }
    printf("[memory] %-18s %12llu %10llu %6llu%%\n", "sum of above",
           (unsigned long long)total, (unsigned long long)((total + 1023) / 1024),
           (unsigned long long)((total * 100) / budget));
    printf("[memory] %-18s %12llu %10llu\n", "kimi_test_mem total",
           (unsigned long long)w[10], (unsigned long long)((w[10] + 1023) / 1024));
    printf("[memory] capacities: nodes=%llu rules=%llu frags=%llu\n",
           (unsigned long long)w[11], (unsigned long long)w[12],
           (unsigned long long)w[13]);
    int failures = 0;
    if (w[10] > budget) {
        printf("[memory] FAIL total exceeds the 64 MiB budget\n");
        failures++;
    }
    if (w[0] == 0 || w[1] == 0 || w[8] == 0) {
        printf("[memory] FAIL a subsystem reports zero bytes\n");
        failures++;
    }
    printf("[memory] %s\n", failures == 0 ? "PASS" : "FAIL");
    return failures == 0 ? 0 : 1;
}