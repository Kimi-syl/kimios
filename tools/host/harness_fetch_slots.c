/* Host harness: parallel async image fetch slots.
 *
 * libkimi's `fetch_async_ex`/`fetch_progress` are single-flight on the Java
 * side today; the browser needs several image downloads in flight at once.
 * This harness mocks the hosted bridge (syscalls 65..67) with FOUR independent
 * slot records and drives the real libkimi wrappers through the scenario a
 * page with many pictures produces:
 *
 *   slot 0 via the legacy entry points (must behave exactly as before),
 *   slot 1 and slot 3 overlapping, slot 2 never touched,
 *   progress words that must never cross-contaminate.
 *
 *   harness_fetch_slots
 *
 * Prints PASS/FAIL per check and exits non-zero on any failure.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define SLOTS 4

extern uint64_t kimi_test_fetch_slots(void);
extern uint64_t kimi_test_fetch_post(void);

/* Each slot has its own destination, url and progress triple, exactly like the
 * Java side after the change (LongArray/IntArray per slot). */
struct slot_state {
    int used;
    char url[256];
    char dest[256];
    char cookie[128];
    char hdr[256];
    uint64_t done, total, state;
};

static struct slot_state slot[SLOTS];
static int slot_requests[SLOTS]; /* SYS_FETCH_ASYNC_SLOT calls per slot */
static int legacy_requests;      /* SYS_FETCH_ASYNC_EX calls (slot 0) */
static int post_requests;        /* SYS_FETCH_ASYNC_POST calls */
static char post_body[256];
static char post_ctype[128];

uint64_t kimi_host_cntpct(void) { return 0; }

static void copy_str(char *dst, size_t cap, uint64_t ptr, uint64_t len) {
    if (len >= cap) len = cap - 1;
    if (ptr && len) memcpy(dst, (const void *)(uintptr_t)ptr, (size_t)len);
    dst[len] = 0;
}

static void start(int s, uint64_t up, uint64_t ul, uint64_t dp, uint64_t dl,
                  uint64_t cp, uint64_t cl, uint64_t hp, uint64_t hl) {
    if (s < 0 || s >= SLOTS) return;
    memset(&slot[s], 0, sizeof slot[s]);
    slot[s].used = 1;
    slot[s].done = 0;
    slot[s].total = 1000 + 500 * (uint64_t)s; /* distinct per slot */
    slot[s].state = 1;
    copy_str(slot[s].url, sizeof slot[s].url, up, ul);
    copy_str(slot[s].dest, sizeof slot[s].dest, dp, dl);
    copy_str(slot[s].cookie, sizeof slot[s].cookie, cp, cl);
    copy_str(slot[s].hdr, sizeof slot[s].hdr, hp, hl);
}

/* A poll advances the slot like a download in progress: slot 0 moves 100 per
 * poll, slot s moves 100*(s+1), so cross-contamination is visible in the
 * numbers rather than only in the state word. */
static void tick(int s, uint64_t *out) {
    if (s < 0 || s >= SLOTS) { out[0] = out[1] = out[2] = 0; return; }
    if (slot[s].used && slot[s].state == 1) {
        uint64_t step = 100 * (uint64_t)(s + 1);
        slot[s].done += step;
        if (slot[s].done > slot[s].total) slot[s].done = slot[s].total;
        if (slot[s].done >= slot[s].total) slot[s].state = 2;
    }
    out[0] = slot[s].done;
    out[1] = slot[s].total;
    out[2] = slot[s].state;
}

uint64_t kimi_host_syscall(uint64_t n, uint64_t a0, uint64_t a1, uint64_t a2,
                           uint64_t a3, uint64_t a4) {
    (void)a1; (void)a2; (void)a3; (void)a4;
    switch (n) {
    case 58: { /* SYS_FETCH_PROGRESS (legacy, slot 0) */
        uint64_t *o = (uint64_t *)(uintptr_t)a0;
        if (!o) return (uint64_t)-1;
        tick(0, o);
        return 0;
    }
    case 65: { /* SYS_FETCH_ASYNC_EX: flat struct, 8 words */
        uint64_t *r = (uint64_t *)(uintptr_t)a0;
        if (!r) return (uint64_t)-1;
        legacy_requests++;
        start(0, r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]);
        return 0;
    }
    case 66: { /* SYS_FETCH_ASYNC_SLOT: 9 words, slot at the end */
        uint64_t *r = (uint64_t *)(uintptr_t)a0;
        if (!r) return (uint64_t)-1;
        int s = (int)r[8];
        if (s < 0 || s >= SLOTS) return (uint64_t)-1;
        slot_requests[s]++;
        start(s, r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]);
        return 0;
    }
    case 67: { /* SYS_FETCH_PROGRESS_SLOT: a0 = out, a1 = slot */
        uint64_t *o = (uint64_t *)(uintptr_t)a0;
        if (!o || a1 >= SLOTS) return (uint64_t)-1;
        tick((int)a1, o);
        return 0;
    }
    case 68: { /* SYS_FETCH_ASYNC_POST: 13 words, slot last */
        uint64_t *r = (uint64_t *)(uintptr_t)a0;
        if (!r) return (uint64_t)-1;
        int s = (int)r[12];
        if (s < 0 || s >= SLOTS) return (uint64_t)-1;
        post_requests++;
        copy_str(post_body, sizeof post_body, r[4], r[5]);
        copy_str(post_ctype, sizeof post_ctype, r[6], r[7]);
        start(s, r[0], r[1], r[2], r[3], r[8], r[9], r[10], r[11]);
        return 0;
    }
    default:
        return (uint64_t)-1;
    }
}

static int failures;
static void check(int ok, const char *what) {
    printf("  %-52s %s\n", what, ok ? "ok" : "FAIL");
    if (!ok) failures++;
}

int main(void) {
    uint64_t err = kimi_test_fetch_slots();

    printf("--- fetch slots: wrapper scenario\n");
    check(err == 0, "libkimi slot scenario returned 0");

    printf("--- fetch slots: mock state\n");
    check(slot_requests[0] == 1, "legacy wrappers drove slot 0");
    check(slot_requests[1] == 1, "slot 1 received exactly one request");
    check(slot_requests[3] == 1, "slot 3 received exactly one request");
    check(slot_requests[2] == 0, "slot 2 never requested");
    /* The Rust wrappers are thin slot-0 forwarders now, so the old single
     * flight syscalls are no longer reached from libkimi. They stay in the
     * bridge for the Java side's legacy entry points. */
    check(legacy_requests == 0, "old single-flight syscalls unused");
    check(slot[2].used == 0, "slot 2 untouched");

    check(!strcmp(slot[0].dest, "/disk/tmp/a.bin"), "slot 0 dest");
    check(!strcmp(slot[0].url, "https://t/legacy.png"), "slot 0 url");
    check(!strcmp(slot[0].cookie, "c=1"), "slot 0 cookie preserved");
    check(!strcmp(slot[0].hdr, "/disk/tmp/a.hdr"), "slot 0 header file preserved");
    check(!strcmp(slot[1].dest, "/disk/tmp/one.bin"), "slot 1 dest");
    check(!strcmp(slot[3].dest, "/disk/tmp/three.bin"), "slot 3 dest");

    check(slot[0].total == 1000 && slot[0].done == 200 && slot[0].state == 1,
          "slot 0 progress words unchanged by other slots");
    check(slot[1].total == 1500 && slot[1].done == 400 && slot[1].state == 1,
          "slot 1 progress independent");
    check(slot[3].total == 2500 && slot[3].done == 800 && slot[3].state == 1,
          "slot 3 progress independent");

    /* Slot 2 is the only one still idle, so the POST test uses it. */
    printf("--- fetch slots: async POST\n");
    uint64_t post_err = kimi_test_fetch_post();
    check(post_err == 0, "libkimi POST wrapper returned 0");
    check(post_requests == 1, "bridge saw exactly one POST");
    check(!strcmp(post_body, "q=cat%20pics&p=2"), "body forwarded verbatim");
    check(!strcmp(post_ctype, "application/x-www-form-urlencoded"), "content type forwarded");
    check(slot[2].used == 1, "POST started its slot");
    check(!strcmp(slot[2].url, "https://t/search"), "POST url");
    check(!strcmp(slot[2].dest, "/disk/tmp/p.bin"), "POST dest");
    check(!strcmp(slot[2].cookie, "c=2"), "POST cookie");
    check(!strcmp(slot[2].hdr, "/disk/tmp/p.hdr"), "POST header file");
    check(slot[2].state == 1, "POST slot running");

    if (failures) {
        printf("FAILED: %d check(s)\n", failures);
        return 1;
    }
    printf("PASS: 4 slots, slot 0 compatible, no cross-contamination\n");
    return 0;
}
