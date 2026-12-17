/* Entry-point stack headroom.
 *
 * Windows x64 hands a function a shadow space: the 0x20 bytes at [rsp+8],
 * [rsp+10h], [rsp+18h] and [rsp+20h] belong to the caller and a normal CRT
 * prologue stores there before anything else runs (Windows sort.exe does it at
 * +0x114a).  The layer therefore has to start the guest on a stack pointer
 * that still has that area mapped above it.  Starting flush against the top of
 * the stack mapping faults before main runs where the page above is unmapped
 * and silently corrupts the next mapping where it is not.
 *
 * This fixture is its own PE entry point, so the stores happen exactly at the
 * %rsp the layer provided, and it reports the distance to TEB.StackBase.
 */
#include <stdio.h>
#include <stdint.h>

uint64_t g_entry_rsp;

int guest_main(void);

/* -nostartfiles drops the CRT that libmingwex expects for its dtoa lock. */
int atexit(void (*fn)(void))
{
    (void)fn;
    return 0;
}

/* The PE entry point: record %rsp, write the caller shadow space the way a
 * real prologue does, then call a normal C function and return to the layer
 * (its %eax becomes the exit code). */
__attribute__((naked, used)) void entry(void)
{
    __asm__ __volatile__("movq %rsp, %rax\n\t"
                         "movq %rax, g_entry_rsp(%rip)\n\t"
                         "movq $0x1122334455667788, %rax\n\t"
                         "movq %rax, 0x08(%rsp)\n\t"
                         "movq %rax, 0x10(%rsp)\n\t"
                         "movq %rax, 0x18(%rsp)\n\t"
                         "movq %rax, 0x20(%rsp)\n\t"
                         "subq $8, %rsp\n\t"
                         "call guest_main\n\t"
                         "addq $8, %rsp\n\t"
                         "retq");
}

int guest_main(void)
{
    uint64_t stack_base = 0;
    uint64_t gap;

    /* TEB.StackBase, the address just past the top of the guest stack. */
    __asm__ __volatile__("movq %%gs:0x08, %0" : "=r"(stack_base));
    gap = stack_base - g_entry_rsp;
    printf("entry rsp gap=0x%llx\n", (unsigned long long)gap);
    if (gap < 0x28) {
        printf("entry stack too small: no shadow space above the first %%rsp\n");
        return 1;
    }
    printf("entry headroom ok\n");
    return 0;
}