/*
 * Notification shade: pushing notices fills the newest-first stack and a
 * sideways swipe over a card dismisses exactly that card. Pure logic, no
 * filesystem bridge and no display; the kernel hooks the library needs are
 * stubbed here.
 */
#include <stdint.h>
#include <stdio.h>

uint64_t kimi_test_notice_swipe(void);

/* libkimi routes hosted syscalls through these; this check needs no real I/O. */
uint64_t kimi_host_cntpct(void) { return 0; }
uint64_t kimi_host_syscall(uint64_t number, uint64_t a0, uint64_t a1,
                           uint64_t a2, uint64_t a3) {
    (void)number; (void)a0; (void)a1; (void)a2; (void)a3;
    return (uint64_t)-1;
}

int main(void) {
    uint64_t bits = kimi_test_notice_swipe();
    printf("[notice] swipe bits=0x%llx %s\n",
           (unsigned long long)bits, bits == 0 ? "PASS" : "FAIL");
    return bits == 0 ? 0 : 1;
}