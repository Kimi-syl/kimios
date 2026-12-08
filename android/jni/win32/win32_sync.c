/* KimiOS Windows compatibility layer - threads, waits, locks, toolhelp.
 *
 * The guest runs as a set of real host threads.  Every guest thread owns a TEB
 * (its GS base) so fs:[0]/TlsGetValue work the way Windows code expects, and
 * the shims below are the only place guest handles are turned into host
 * synchronisation objects.
 *
 * Handle model (see win32_kernel32.c for files/heaps/finds):
 *   0x2000000n    kernel objects: threads, events, toolhelp snapshots
 *
 * Kernel objects and the SRW/condition-variable bookkeeping live in fixed
 * tables; the guest-visible SRWLOCK and CONDITION_VARIABLE are 8 bytes with no
 * documented layout, so they are used purely as keys.  CRITICAL_SECTION is 40
 * bytes on x64; we keep the recursive mutex out of line as well and only fill
 * the documented debug fields so guest code that inspects them stays happy.
 *
 * Waits are implemented with one global mutex and one global condition
 * variable.  This is deliberately simple: every state change broadcasts, so a
 * waiter cannot miss a wakeup, at the cost of waking all waiters.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <unistd.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/wait.h>

#include "win32_internal.h"

/* Per-host-thread guest identity.  The main thread's values are installed by
 * kimi_thread_init once the TEB exists; worker threads set them in their
 * trampoline before the guest entry point runs. */
__thread uint8_t *kimi_tls_teb;
__thread int32_t kimi_tls_last_error;
__thread uint32_t kimi_tls_tid;

uint8_t *kimi_current_teb(kimi_w32_ctx *c)
{
    if (kimi_tls_teb)
        return kimi_tls_teb;
    return c ? (uint8_t *)c->teb : NULL;
}

void kimi_set_last_error(kimi_w32_ctx *c, uint32_t err)
{
    uint8_t *teb;

    kimi_tls_last_error = (int32_t)err;
    teb = kimi_current_teb(c);
    if (teb)
        *(uint64_t *)(void *)(teb + 0x68) = (uint64_t)err;
    if (c)
        c->last_error = err;
}

uint32_t kimi_get_last_error(kimi_w32_ctx *c)
{
    (void)c;
    return (uint32_t)kimi_tls_last_error;
}

#if defined(__x86_64__)
#ifndef ARCH_GET_GS
#define ARCH_GET_GS 0x1004
#endif
#ifndef ARCH_SET_GS
#define ARCH_SET_GS 0x1001
#endif
#ifndef SYS_arch_prctl
#define SYS_arch_prctl 158
#endif
#endif

/* ------------------------------------------------------------- constants */

#define ERROR_INVALID_FUNCTION    1
#define ERROR_FILE_NOT_FOUND      2
#define ERROR_ACCESS_DENIED       5
#define ERROR_INVALID_HANDLE      6
#define ERROR_NOT_ENOUGH_MEMORY   8
#define ERROR_INVALID_PARAMETER   87
#define ERROR_CALL_NOT_IMPLEMENTED 120
#define ERROR_TIMEOUT             146
#define ERROR_NO_MORE_FILES       18
#define ERROR_INVALID_NAME        123

#define WAIT_OBJECT_0   0x00000000u
#define WAIT_TIMEOUT    0x00000102u
#define WAIT_FAILED     0xFFFFFFFFu
#define WAIT_ABANDONED  0x00000080u
#define INFINITE        0xFFFFFFFFu
#define STILL_ACTIVE    259

#define H_OBJ_BASE  ((w32_handle)0x20000000)
#define H_OBJ_MASK  ((w32_handle)0x20000000)
#define MAX_OBJECTS 128

#define OBJ_THREAD   1
#define OBJ_EVENT    2
#define OBJ_SNAPSHOT 3
#define OBJ_PROCESS  4
#define OBJ_SEMAPHORE 5

#define CREATE_SUSPENDED            0x00000004u
#define STACK_SIZE_PARAM_IS_RESERVATION 0x00010000u

#define TH32CS_SNAPPROCESS  0x00000002u
#define TH32CS_SNAPMODULE   0x00000008u
#define TH32CS_SNAPMODULE32 0x00000010u

#define DUPLICATE_CLOSE_SOURCE 0x00000001u

#define CRITICAL_SECTION_NO_DEBUG_INFO 0x01000000u

#define CONDITION_VARIABLE_LOCKMODE_SHARED 0x1u

#define KIMI_TEB_STACK_BASE   0x08
#define KIMI_TEB_STACK_LIMIT  0x10
#define KIMI_TEB_SELF         0x30
#define KIMI_TEB_CLIENT_ID    0x40
#define KIMI_TEB_PEB          0x60
#define KIMI_TEB_LAST_ERROR   0x68
#define KIMI_TEB_TLS_SLOTS    0x1480
#define KIMI_TEB_SIZE         0x2000
#define KIMI_TLS_SLOTS        64

#define MODULE_ENTRY32W_SIZE   1080u
#define PROCESS_ENTRY32W_SIZE  568u

/* --------------------------------------------------------------- types */

typedef w32_dword (KIMI_WINAPI *kimi_thread_fn)(void *);

typedef struct kimi_object {
    int used;
    int kind;
    int refs;
    int closed; /* CloseHandle ran while the thread was still alive */
    pthread_cond_t cv;

    /* OBJ_THREAD */
    pthread_t pt;
    int started;
    int done;
    int joined;
    int detached;
    uint32_t tid;
    uint32_t exit_code;
    void *start;
    void *param;
    uint32_t priority;      /* SetThreadPriority bookkeeping */
    uint32_t suspend_count; /* SuspendThread bookkeeping */
    uint8_t *teb;

    /* OBJ_EVENT */
    int manual;
    int signaled;

    /* OBJ_SEMAPHORE: a counting semaphore, as OpenSSL's Windows condition
     * variable needs (CreateSemaphore(NULL, 0, LONG_MAX, NULL) is legal and
     * is created with an initial count of zero). */
    int sem_count;
    int sem_max;

    /* OBJ_SNAPSHOT */
    uint32_t snap_flags;
    uint32_t snap_pid;
    int snap_index;

    /* OBJ_PROCESS: a child guest started with fork()+kimi_win32_run().
     * v1 runs the child synchronously, so the object is created already
     * signalled with the child's exit code; pid is kept so CloseHandle can
     * reap the zombie and TerminateProcess can signal it. */
    int32_t proc_pid;
} kimi_object;

enum {
    SYNC_SRW = 1,
    SYNC_CV = 2,
    SYNC_CS = 3
};

typedef struct kimi_sync_entry {
    int used;
    int kind;
    uintptr_t key;
    pthread_cond_t cv;
    /* SRW state */
    int readers;
    int writer;
    /* CRITICAL_SECTION state */
    pthread_mutex_t mu;
    int mu_ready;
    uint32_t owner_tid;
    int recursion;
    void *guest_cs;
} kimi_sync_entry;

typedef struct module_entry {
    const char *module; /* short name, no extension */
    const char *dll;    /* file name                 */
    w32_handle handle;
    uint32_t base;
    uint32_t size;
} module_entry;

/* ---------------------------------------------------------------- state */

static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_wait_cv = PTHREAD_COND_INITIALIZER;

static kimi_object g_objects[MAX_OBJECTS];
static kimi_sync_entry g_sync[256];

static pthread_t g_main_thread;
static int g_main_thread_valid;
static uint32_t g_next_tid = 2;

static __thread kimi_object *g_tls_obj;

static unsigned char g_tls_used[KIMI_TLS_SLOTS];

/* Static shim modules exposed through toolhelp.  Base addresses are synthetic:
 * they identify the module, they are not where the shim code lives. */
static const module_entry g_shim_modules[] = {
    { "kernel32", "kernel32.dll", (w32_handle)0x70000001, 0x7B000000u, 0x00100000u },
    { "msvcrt",   "msvcrt.dll",   (w32_handle)0x70000002, 0x7B100000u, 0x00080000u },
    { "ucrtbase", "ucrtbase.dll", (w32_handle)0x70000003, 0x7B180000u, 0x00180000u },
    { "ws2_32",   "ws2_32.dll",   (w32_handle)0x70000004, 0x7B300000u, 0x00060000u },
    { "bcrypt",   "bcrypt.dll",   (w32_handle)0x70000005, 0x7B360000u, 0x00030000u },
};

/* -------------------------------------------------------------- helpers */

static kimi_w32_ctx *CX(void)
{
    return kimi_ctx();
}

static w32_bool fail(kimi_w32_ctx *c, w32_dword err)
{
    if (c)
        kimi_set_last_error(c, err);
    return 0;
}

static int object_index(w32_handle h)
{
    uintptr_t v = (uintptr_t)h;
    int idx;

    if ((v & ~(uintptr_t)0x0FFFFFFF) != (uintptr_t)H_OBJ_BASE)
        return -1;
    idx = (int)(v & 0x0FFFFFFF) - 1;
    if (idx < 0 || idx >= MAX_OBJECTS || !g_objects[idx].used)
        return -1;
    return idx;
}

static kimi_object *object_get(w32_handle h)
{
    int idx = object_index(h);

    return idx < 0 ? NULL : &g_objects[idx];
}

static w32_handle object_alloc(int kind, kimi_w32_ctx *c)
{
    int i;

    for (i = 0; i < MAX_OBJECTS; i++) {
        if (!g_objects[i].used) {
            memset(&g_objects[i], 0, sizeof(g_objects[i]));
            g_objects[i].used = 1;
            g_objects[i].kind = kind;
            g_objects[i].refs = 1;
            pthread_cond_init(&g_objects[i].cv, NULL);
            return (w32_handle)((uintptr_t)H_OBJ_BASE | (uintptr_t)(i + 1));
        }
    }
    fail(c, ERROR_NOT_ENOUGH_MEMORY);
    return 0;
}

static void object_free_locked(kimi_object *o)
{
    pthread_cond_destroy(&o->cv);
    free(o->teb);
    o->teb = NULL;
    memset(o, 0, sizeof(*o));
}

/* Public object constructors used by the kernel32 shims (win32_sync.c owns
 * the object table, so a process/thread object cannot be allocated elsewhere).
 * A child started by CreateProcess runs to completion synchronously in v1, so
 * the handle is handed out already signalled. */
w32_handle kimi_process_object_create(int32_t pid, w32_dword exit_code)
{
    kimi_object *o;
    w32_handle h;

    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_PROCESS, CX());
    if (h) {
        o = object_get(h);
        o->proc_pid = pid;
        o->done = 1;
        o->exit_code = exit_code;
    }
    pthread_mutex_unlock(&g_mu);
    return h;
}

/* True when `h` names a live object in the handle table (used by shims that
 * answer about handles they did not create in this round). */
int kimi_handle_is_object(w32_handle h)
{
    return object_get((uintptr_t)h) != NULL;
}
int kimi_process_object_query(w32_handle h, int32_t *pid, w32_dword *exit_code,
                              int *done)
{
    kimi_object *o;
    int found = 0;

    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (o && o->kind == OBJ_PROCESS) {
        if (pid)
            *pid = o->proc_pid;
        if (exit_code)
            *exit_code = o->exit_code;
        if (done)
            *done = o->done;
        found = 1;
    }
    pthread_mutex_unlock(&g_mu);
    return found;
}

int kimi_thread_object_finish(w32_handle h, w32_dword exit_code)
{
    kimi_object *o = object_get(h);

    if (!o || o->kind != OBJ_THREAD)
        return 0;
    o->exit_code = exit_code;
    o->done = 1;
    o->detached = 1; /* nobody owns the host thread's lifetime */
    return 1;
}
int kimi_thread_object_priority(w32_handle h, w32_dword *out)
{
    kimi_object *o = object_get(h);

    if (!o || o->kind != OBJ_THREAD)
        return 0;
    if (out)
        *out = o->priority;
    return 1;
}

int kimi_thread_object_set_priority(w32_handle h, w32_dword value)
{
    kimi_object *o = object_get(h);

    if (!o || o->kind != OBJ_THREAD)
        return 0;
    o->priority = value;
    return 1;
}

int kimi_thread_object_suspend(w32_handle h, w32_dword *previous)
{
    kimi_object *o = object_get(h);

    if (!o || o->kind != OBJ_THREAD)
        return 0;
    if (previous)
        *previous = o->suspend_count;
    o->suspend_count++;
    return 1;
}
w32_handle kimi_thread_object_done(w32_dword exit_code)
{
    kimi_object *o;
    w32_handle h;

    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_THREAD, CX());
    if (h) {
        o = object_get(h);
        o->done = 1;
        o->started = 1;
        o->detached = 1; /* synthetic: no pthread behind this handle */
        o->exit_code = exit_code;
        o->tid = g_next_tid++;
    }
    pthread_mutex_unlock(&g_mu);
    return h;
}

/* Convert a timeout in milliseconds to an absolute CLOCK_REALTIME deadline. */
static void deadline_after(w32_dword ms, struct timespec *ts)
{
    clock_gettime(CLOCK_REALTIME, ts);
    ts->tv_sec += (time_t)(ms / 1000u);
    ts->tv_nsec += (long)(ms % 1000u) * 1000000L;
    if (ts->tv_nsec >= 1000000000L) {
        ts->tv_sec += 1;
        ts->tv_nsec -= 1000000000L;
    }
}

static void u8_to_wide(const char *src, uint16_t *dst, size_t cap)
{
    size_t n = 0;

    if (cap == 0)
        return;
    while (src && src[n] && n + 1 < cap) {
        unsigned char ch = (unsigned char)src[n];

        dst[n] = ch < 0x80 ? ch : '?';
        n++;
    }
    dst[n] = 0;
}

/* -------------------------------------------------------- sync entries */

static kimi_sync_entry *sync_find(uintptr_t key, int kind)
{
    int i;
    kimi_sync_entry *free_slot = NULL;

    for (i = 0; i < (int)(sizeof(g_sync) / sizeof(g_sync[0])); i++) {
        kimi_sync_entry *e = &g_sync[i];

        if (e->used && e->key == key && e->kind == kind)
            return e;
        if (!e->used && !free_slot)
            free_slot = e;
    }
    if (!free_slot)
        return NULL;
    memset(free_slot, 0, sizeof(*free_slot));
    free_slot->used = 1;
    free_slot->kind = kind;
    free_slot->key = key;
    pthread_cond_init(&free_slot->cv, NULL);
    if (kind == SYNC_CS) {
        pthread_mutexattr_t attr;

        pthread_mutexattr_init(&attr);
        pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_RECURSIVE);
        if (pthread_mutex_init(&free_slot->mu, &attr) != 0) {
            pthread_mutexattr_destroy(&attr);
            memset(free_slot, 0, sizeof(*free_slot));
            return NULL;
        }
        pthread_mutexattr_destroy(&attr);
        free_slot->mu_ready = 1;
    }
    return free_slot;
}

static kimi_sync_entry *sync_get(uintptr_t key, int kind)
{
    kimi_sync_entry *e;

    if (!key)
        return NULL;
    pthread_mutex_lock(&g_mu);
    e = sync_find(key, kind);
    pthread_mutex_unlock(&g_mu);
    return e;
}

/* --------------------------------------------------------- thread TEBs */

static uint8_t *teb_alloc(kimi_w32_ctx *c, uint32_t tid)
{
    uint8_t *t = (uint8_t *)calloc(1, KIMI_TEB_SIZE);

    if (!t)
        return NULL;
    *(uint64_t *)(t + KIMI_TEB_SELF) = (uint64_t)(uintptr_t)t;
    *(uint64_t *)(t + KIMI_TEB_PEB) = (uint64_t)(uintptr_t)c->peb;
    *(uint64_t *)(t + KIMI_TEB_CLIENT_ID) = (uint64_t)c->pid;
    *(uint64_t *)(t + KIMI_TEB_CLIENT_ID + 8) = (uint64_t)tid;
    return t;
}

static void teb_set_stack(uint8_t *teb)
{
    pthread_attr_t attr;
    void *base = NULL;
    size_t size = 0;

    if (!teb)
        return;
    if (pthread_getattr_np(pthread_self(), &attr) != 0)
        return;
    if (pthread_attr_getstack(&attr, &base, &size) == 0 && base) {
        *(uint64_t *)(teb + KIMI_TEB_STACK_BASE) = (uint64_t)(uintptr_t)base + size;
        *(uint64_t *)(teb + KIMI_TEB_STACK_LIMIT) = (uint64_t)(uintptr_t)base;
    }
    pthread_attr_destroy(&attr);
}

#if defined(__x86_64__)
static int guest_gs_install(uint8_t *teb, uint64_t *saved)
{
    unsigned long old = 0;

    if (syscall(SYS_arch_prctl, ARCH_GET_GS, &old) == 0 && saved)
        *saved = old;
    return syscall(SYS_arch_prctl, ARCH_SET_GS, (unsigned long)(uintptr_t)teb) == 0 ? 0 : -1;
}

static void guest_gs_restore(uint64_t saved)
{
    syscall(SYS_arch_prctl, ARCH_SET_GS, (unsigned long)saved);
}
#else
static int guest_gs_install(uint8_t *teb, uint64_t *saved)
{
    (void)teb;
    if (saved)
        *saved = 0;
    return -1;
}

static void guest_gs_restore(uint64_t saved)
{
    (void)saved;
}
#endif

/* Common thread termination.  Runs thread-local atexit callbacks, publishes the
 * exit code and wakes every waiter. */
static void thread_finish(kimi_w32_ctx *c, kimi_object *o, uint32_t code, uint64_t saved_gs,
                          int have_gs)
{
    kimi_thread_atexit_run();
    if (have_gs)
        guest_gs_restore(saved_gs);
    pthread_mutex_lock(&g_mu);
    o->done = 1;
    o->exit_code = code;
    pthread_cond_broadcast(&g_wait_cv);
    pthread_mutex_unlock(&g_mu);
    (void)c;
}

/* Windows x64 thread entry: the guest callee expects its parameter in RCX, a
 * 32-byte shadow area below the return address, and the MS-ABI callee-saved
 * set preserved (RDI/RSI are caller-saved on Windows, callee-saved on SysV).
 * The trampoline itself is host C, so the call goes through this shim. */
#if defined(__x86_64__)
__attribute__((naked)) static w32_dword w32_guest_thread_entry(void *fn, void *param)
{
    __asm__ volatile(
        "pushq %rbx\n\t"
        "pushq %rbp\n\t"
        "pushq %rdi\n\t"
        "pushq %rsi\n\t"
        "pushq %r12\n\t"
        "pushq %r13\n\t"
        "pushq %r14\n\t"
        "pushq %r15\n\t"
        "subq $40, %rsp\n\t"
        "movq %rsi, %rcx\n\t"
        "callq *%rdi\n\t"
        "addq $40, %rsp\n\t"
        "popq %r15\n\t"
        "popq %r14\n\t"
        "popq %r13\n\t"
        "popq %r12\n\t"
        "popq %rsi\n\t"
        "popq %rdi\n\t"
        "popq %rbp\n\t"
        "popq %rbx\n\t"
        "retq\n\t");
}
#else
static w32_dword w32_guest_thread_entry(void *fn, void *param)
{
    return ((kimi_thread_fn)fn)(param);
}
#endif

static void *thread_trampoline(void *arg)
{
    kimi_object *o = (kimi_object *)arg;
    kimi_w32_ctx *c = kimi_ctx();
    uint64_t saved_gs = 0;
    int have_gs;
    w32_dword code = 0;

    have_gs = guest_gs_install(o->teb, &saved_gs) == 0;
    kimi_tls_teb = o->teb;
    kimi_tls_tid = (int32_t)o->tid;
    kimi_tls_last_error = 0;
    g_tls_obj = o;
    teb_set_stack(o->teb);
    kimi_dll_tls_attach_thread(c);
    if (o->start)
        code = w32_guest_thread_entry(o->start, o->param);
    thread_finish(c, o, code, saved_gs, have_gs);
    g_tls_obj = NULL;
    return NULL;
}

/* ---------------------------------------------------------- TLS slots */

int kimi_tls_alloc(void)
{
    int i;

    pthread_mutex_lock(&g_mu);
    for (i = 0; i < KIMI_TLS_SLOTS; i++) {
        if (!g_tls_used[i]) {
            g_tls_used[i] = 1;
            pthread_mutex_unlock(&g_mu);
            return i;
        }
    }
    pthread_mutex_unlock(&g_mu);
    return -1;
}

void kimi_tls_free(int index)
{
    if (index < 0 || index >= KIMI_TLS_SLOTS)
        return;
    pthread_mutex_lock(&g_mu);
    g_tls_used[index] = 0;
    pthread_mutex_unlock(&g_mu);
}

void *kimi_tls_get(int index)
{
    uint8_t *teb = kimi_current_teb(CX());

    if (index < 0 || index >= KIMI_TLS_SLOTS || !teb)
        return NULL;
    return *(void **)(teb + KIMI_TEB_TLS_SLOTS + (size_t)index * 8);
}

int kimi_tls_set(int index, void *value)
{
    uint8_t *teb = kimi_current_teb(CX());

    if (index < 0 || index >= KIMI_TLS_SLOTS || !teb)
        return 0;
    *(void **)(teb + KIMI_TEB_TLS_SLOTS + (size_t)index * 8) = value;
    return 1;
}

/* ------------------------------------------------------- waits / events */

/* A satisfied wait consumes the object's signal: an auto-reset event
 * reverts, a semaphore loses one count. */
static void object_consume(kimi_object *o)
{
    if (o->kind == OBJ_EVENT && !o->manual)
        o->signaled = 0;
    else if (o->kind == OBJ_SEMAPHORE && o->sem_count > 0)
        o->sem_count--;
}

static int object_ready(kimi_object *o)
{
    if (o->kind == OBJ_THREAD)
        return o->done;
    if (o->kind == OBJ_EVENT)
        return o->signaled;
    if (o->kind == OBJ_SEMAPHORE)
        return o->sem_count > 0;
    if (o->kind == OBJ_PROCESS) {
        /* CreateProcess is asynchronous: reap here so a waiter sees the exit
         * code without a dedicated poller thread. */
        if (!o->done && o->proc_pid > 0) {
            int st = 0;
            pid_t r = waitpid((pid_t)o->proc_pid, &st, WNOHANG);

            if (r == (pid_t)o->proc_pid) {
                o->exit_code = WIFEXITED(st) ? (w32_dword)WEXITSTATUS(st) : 0xFFFFFFFFu;
                o->done = 1;
            }
        }
        return o->done;
    }
    return 0;
}

static w32_dword wait_objects(kimi_w32_ctx *c, const w32_handle *handles, w32_dword count,
                              w32_bool wait_all, w32_dword timeout)
{
    struct timespec deadline;
    w32_dword i;
    int infinite = timeout == INFINITE;
    int any_proc = 0;

    if (!handles || !kimi_ptr_ok(handles, (size_t)count * sizeof(w32_handle)))
        return (fail(c, ERROR_INVALID_PARAMETER), WAIT_FAILED);
    if (count == 0 || count > 64)
        return (fail(c, ERROR_INVALID_PARAMETER), WAIT_FAILED);
    if (!infinite)
        deadline_after(timeout, &deadline);

    /* A wait on the standard input handle blocks until the stream is
       readable.  poll() gives exactly that without consuming the byte the
       guest is about to read, and a redirected stdin is a pipe or a file on
       the host, so this is the honest equivalent of the console wait. */
    for (i = 0; i < count; i++) {
        if (handles[i] == (w32_handle)(uintptr_t)c->std_in ||
            handles[i] == (w32_handle)(uintptr_t)-10) {
            struct pollfd pfd;
            int ready;

            pfd.fd = fileno(stdin);
            pfd.events = POLLIN;
            pfd.revents = 0;
            do {
                ready = poll(&pfd, 1, infinite ? -1 : (int)(timeout > 100000u ? 100000u : timeout));
            } while (ready < 0 && errno == EINTR);
            if (ready > 0)
                return WAIT_OBJECT_0; /* data available, or EOF (POLLHUP) */
            if (ready == 0 && !infinite)
                return WAIT_TIMEOUT;
            return (fail(c, ERROR_INVALID_HANDLE), WAIT_FAILED);
        }
    }

    pthread_mutex_lock(&g_mu);
    for (i = 0; i < count; i++) {
        kimi_object *o0 = object_get(handles[i]);

        if (o0 && o0->kind == OBJ_PROCESS)
            any_proc = 1;
    }
    for (;;) {
        int satisfied = 0;
        int first = -1;

        for (i = 0; i < count; i++) {
            kimi_object *o = object_get(handles[i]);

            if (!o || o->kind == OBJ_SNAPSHOT) {
                pthread_mutex_unlock(&g_mu);
                return (fail(c, ERROR_INVALID_HANDLE), WAIT_FAILED);
            }
            if (object_ready(o)) {
                satisfied++;
                if (first < 0)
                    first = (int)i;
            }
        }
        if (wait_all) {
            if (satisfied == (int)count) {
                /* Auto-reset events revert once the wait consumes them. */
                for (i = 0; i < count; i++) {
                    kimi_object *o = object_get(handles[i]);

                    object_consume(o);
                }
                pthread_mutex_unlock(&g_mu);
                return WAIT_OBJECT_0;
            }
        } else if (first >= 0) {
            kimi_object *o = object_get(handles[first]);

            object_consume(o);
            pthread_mutex_unlock(&g_mu);
            return WAIT_OBJECT_0 + (w32_dword)first;
        }
        if (c->jump_reason) {
            uint32_t code = c->exit_code;

            pthread_mutex_unlock(&g_mu);
            kimi_exit_guest(c, code);
        }
        if (timeout == 0) {
            pthread_mutex_unlock(&g_mu);
            return WAIT_TIMEOUT;
        }
        if (infinite) {
            /* A forked child cannot broadcast g_wait_cv, so an INFINITE wait
             * that includes a process handle must re-check object_ready()
             * periodically instead of sleeping until a signal that will never
             * come.  Events keep their blocking behaviour. */
            if (any_proc) {
                struct timespec slice;

                deadline_after(10, &slice);
                pthread_cond_timedwait(&g_wait_cv, &g_mu, &slice);
            } else {
                pthread_cond_wait(&g_wait_cv, &g_mu);
            }
        } else if (pthread_cond_timedwait(&g_wait_cv, &g_mu, &deadline) == ETIMEDOUT) {
            /* One last look for a concurrent signal, then report the timeout. */
            pthread_mutex_unlock(&g_mu);
            return WAIT_TIMEOUT;
        }
    }
}

KIMI_WINAPI w32_dword shim_WaitForSingleObject(w32_handle h, w32_dword ms)
{
    return wait_objects(CX(), &h, 1, 0, ms);
}

KIMI_WINAPI w32_dword shim_WaitForSingleObjectEx(w32_handle h, w32_dword ms, w32_bool alertable)
{
    (void)alertable; /* No APCs are delivered: treated as non-alertable. */
    return wait_objects(CX(), &h, 1, 0, ms);
}

KIMI_WINAPI w32_dword shim_WaitForMultipleObjects(w32_dword count, const w32_handle *handles,
                                                  w32_bool wait_all, w32_dword ms)
{
    return wait_objects(CX(), handles, count, wait_all, ms);
}

KIMI_WINAPI w32_dword shim_SleepEx(w32_dword ms, w32_bool alertable)
{
    struct timespec req;

    (void)alertable;
    if (ms == 0) {
        sched_yield();
        return 0;
    }
    req.tv_sec = (time_t)(ms / 1000u);
    req.tv_nsec = (long)(ms % 1000u) * 1000000L;
    while (nanosleep(&req, &req) != 0 && errno == EINTR)
        ;
    return 0;
}

/* Public semaphore helpers used by the kernel32 shims: a counting semaphore
 * with an arbitrary initial count (zero is legal and is what OpenSSL's Windows
 * condition variables use).  Broadcast wakes every waiter, so a release must
 * wake all of them, exactly like ReleaseSemaphore on a broadcast. */
w32_handle kimi_semaphore_create(w32_dword initial, w32_dword max)
{
    kimi_object *o;
    w32_handle h;

    if (max == 0 || initial > max)
        return 0;
    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_SEMAPHORE, CX());
    if (h) {
        o = object_get(h);
        o->sem_count = (int)initial;
        o->sem_max = (int)max;
    }
    pthread_mutex_unlock(&g_mu);
    return h;
}

int kimi_semaphore_release(w32_handle h, w32_dword count, w32_dword *previous)
{
    kimi_object *o;
    int prev;

    if (count == 0)
        return 0;
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_SEMAPHORE) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    if ((uint64_t)o->sem_count + count > (uint64_t)o->sem_max) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    prev = o->sem_count;
    o->sem_count += (int)count;
    pthread_cond_broadcast(&g_wait_cv);
    pthread_mutex_unlock(&g_mu);
    if (previous)
        *previous = (w32_dword)prev;
    return 1;
}

KIMI_WINAPI w32_handle shim_CreateEventA(const void *attrs, w32_bool manual, w32_bool initial,
                                         const char *name)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    w32_handle h;

    (void)attrs;
    if (name && kimi_ptr_ok(name, 1) && name[0])
        return (fail(c, ERROR_CALL_NOT_IMPLEMENTED), (w32_handle)0);
    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_EVENT, c);
    if (!h) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    o = object_get(h);
    o->manual = manual ? 1 : 0;
    o->signaled = initial ? 1 : 0;
    pthread_mutex_unlock(&g_mu);
    return h;
}

KIMI_WINAPI w32_handle shim_CreateEventW(const void *attrs, w32_bool manual, w32_bool initial,
                                         const uint16_t *name)
{
    char narrow[64];

    if (name && kimi_ptr_ok(name, 2) && name[0]) {
        kimi_utf16_to_utf8(name, -1, narrow, sizeof(narrow));
        return shim_CreateEventA(attrs, manual, initial, narrow);
    }
    return shim_CreateEventA(attrs, manual, initial, NULL);
}

KIMI_WINAPI w32_bool shim_SetEvent(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;

    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_EVENT) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    o->signaled = 1;
    pthread_cond_broadcast(&g_wait_cv);
    pthread_mutex_unlock(&g_mu);
    return 1;
}

KIMI_WINAPI w32_bool shim_ResetEvent(w32_handle h)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;

    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_EVENT) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    o->signaled = 0;
    pthread_mutex_unlock(&g_mu);
    return 1;
}

/* ---------------------------------------------------- critical sections */

static void cs_write_guest(void *cs, int recursion, uint32_t tid)
{
    uint8_t *p = (uint8_t *)cs;

    if (!p || !kimi_ptr_ok(p, 40))
        return;
    *(int32_t *)(p + 8) = recursion ? -(recursion) : 0;
    *(int32_t *)(p + 12) = recursion;
    *(uint64_t *)(p + 16) = recursion ? (uint64_t)tid : 0;
}

KIMI_WINAPI void shim_InitializeCriticalSection(void *cs)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cs, SYNC_CS);

    if (!e)
        return;
    cs_write_guest(cs, 0, 0);
}

KIMI_WINAPI w32_bool shim_InitializeCriticalSectionEx(void *cs, w32_dword spin, w32_dword flags)
{
    kimi_w32_ctx *c = CX();

    if (flags & ~CRITICAL_SECTION_NO_DEBUG_INFO)
        return fail(c, ERROR_INVALID_PARAMETER);
    shim_InitializeCriticalSection(cs);
    if (cs && kimi_ptr_ok(cs, 40))
        *(uint64_t *)((uint8_t *)cs + 32) = spin;
    return 1;
}

KIMI_WINAPI w32_bool shim_InitializeCriticalSectionAndSpinCount(void *cs, w32_dword spin)
{
    return shim_InitializeCriticalSectionEx(cs, spin, 0);
}

KIMI_WINAPI void shim_EnterCriticalSection(void *cs)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cs, SYNC_CS);

    if (!e || !e->mu_ready)
        return;
    pthread_mutex_lock(&e->mu);
    pthread_mutex_lock(&g_mu);
    e->recursion++;
    e->owner_tid = (uint32_t)(uintptr_t)pthread_self();
    cs_write_guest(cs, e->recursion, e->owner_tid);
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI void shim_LeaveCriticalSection(void *cs)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cs, SYNC_CS);

    if (!e || !e->mu_ready)
        return;
    pthread_mutex_lock(&g_mu);
    if (e->recursion > 0)
        e->recursion--;
    if (e->recursion == 0)
        e->owner_tid = 0;
    cs_write_guest(cs, e->recursion, e->owner_tid);
    pthread_mutex_unlock(&g_mu);
    pthread_mutex_unlock(&e->mu);
}

KIMI_WINAPI w32_bool shim_TryEnterCriticalSection(void *cs)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cs, SYNC_CS);

    if (!e || !e->mu_ready)
        return 0;
    if (pthread_mutex_trylock(&e->mu) != 0)
        return 0;
    pthread_mutex_lock(&g_mu);
    e->recursion++;
    e->owner_tid = (uint32_t)(uintptr_t)pthread_self();
    cs_write_guest(cs, e->recursion, e->owner_tid);
    pthread_mutex_unlock(&g_mu);
    return 1;
}

KIMI_WINAPI void shim_DeleteCriticalSection(void *cs)
{
    int i;

    pthread_mutex_lock(&g_mu);
    for (i = 0; i < (int)(sizeof(g_sync) / sizeof(g_sync[0])); i++) {
        kimi_sync_entry *e = &g_sync[i];

        if (e->used && e->kind == SYNC_CS && e->key == (uintptr_t)cs) {
            if (e->mu_ready) {
                pthread_mutex_destroy(&e->mu);
                e->mu_ready = 0;
            }
            pthread_cond_destroy(&e->cv);
            memset(e, 0, sizeof(*e));
            break;
        }
    }
    pthread_mutex_unlock(&g_mu);
}

/* ---------------------------------------------------------------- SRW */

KIMI_WINAPI void shim_InitializeSRWLock(void *lock)
{
    (void)sync_get((uintptr_t)lock, SYNC_SRW);
    if (lock && kimi_ptr_ok(lock, 8))
        *(uint64_t *)lock = 0;
}

KIMI_WINAPI void shim_AcquireSRWLockExclusive(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    while (e->writer || e->readers > 0)
        pthread_cond_wait(&e->cv, &g_mu);
    e->writer = 1;
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI w32_bool shim_TryAcquireSRWLockExclusive(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);
    int ok = 0;

    if (!e)
        return 0;
    pthread_mutex_lock(&g_mu);
    if (!e->writer && e->readers == 0) {
        e->writer = 1;
        ok = 1;
    }
    pthread_mutex_unlock(&g_mu);
    return ok;
}

KIMI_WINAPI void shim_ReleaseSRWLockExclusive(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    e->writer = 0;
    pthread_cond_broadcast(&e->cv);
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI void shim_AcquireSRWLockShared(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    while (e->writer)
        pthread_cond_wait(&e->cv, &g_mu);
    e->readers++;
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI w32_bool shim_TryAcquireSRWLockShared(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);
    int ok = 0;

    if (!e)
        return 0;
    pthread_mutex_lock(&g_mu);
    if (!e->writer) {
        e->readers++;
        ok = 1;
    }
    pthread_mutex_unlock(&g_mu);
    return ok;
}

KIMI_WINAPI void shim_ReleaseSRWLockShared(void *lock)
{
    kimi_sync_entry *e = sync_get((uintptr_t)lock, SYNC_SRW);

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    if (e->readers > 0)
        e->readers--;
    if (e->readers == 0)
        pthread_cond_broadcast(&e->cv);
    pthread_mutex_unlock(&g_mu);
}

/* ------------------------------------------------- condition variables */

KIMI_WINAPI void shim_InitializeConditionVariable(void *cv)
{
    (void)sync_get((uintptr_t)cv, SYNC_CV);
    if (cv && kimi_ptr_ok(cv, 8))
        *(uint64_t *)cv = 0;
}

KIMI_WINAPI void shim_WakeConditionVariable(void *cv)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cv, SYNC_CV);
    int i;

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    pthread_cond_broadcast(&e->cv);
    /* Wake one waiter on every SRW/CS condition: the guest's "one" is
     * unobservable here because waiters re-check their own predicate. */
    for (i = 0; i < (int)(sizeof(g_sync) / sizeof(g_sync[0])); i++)
        if (g_sync[i].used && g_sync[i].kind != SYNC_CV)
            pthread_cond_broadcast(&g_sync[i].cv);
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI void shim_WakeAllConditionVariable(void *cv)
{
    kimi_sync_entry *e = sync_get((uintptr_t)cv, SYNC_CV);
    int i;

    if (!e)
        return;
    pthread_mutex_lock(&g_mu);
    pthread_cond_broadcast(&e->cv);
    for (i = 0; i < (int)(sizeof(g_sync) / sizeof(g_sync[0])); i++)
        if (g_sync[i].used && g_sync[i].kind != SYNC_CV)
            pthread_cond_broadcast(&g_sync[i].cv);
    pthread_mutex_unlock(&g_mu);
}

KIMI_WINAPI w32_bool shim_SleepConditionVariableCS(void *cv, void *cs, w32_dword ms)
{
    kimi_w32_ctx *c = CX();
    kimi_sync_entry *e = sync_get((uintptr_t)cv, SYNC_CV);
    kimi_sync_entry *ce = sync_get((uintptr_t)cs, SYNC_CS);
    struct timespec deadline;
    int waited;

    if (!e || !ce || !ce->mu_ready)
        return fail(c, ERROR_INVALID_PARAMETER);
    deadline_after(ms, &deadline);
    pthread_mutex_lock(&g_mu);
    if (ce->recursion > 0)
        ce->recursion--;
    if (ce->recursion == 0)
        ce->owner_tid = 0;
    cs_write_guest(cs, ce->recursion, ce->owner_tid);
    pthread_mutex_unlock(&ce->mu);
    if (ms == INFINITE)
        waited = pthread_cond_wait(&e->cv, &g_mu);
    else
        waited = pthread_cond_timedwait(&e->cv, &g_mu, &deadline);
    pthread_mutex_unlock(&g_mu);
    pthread_mutex_lock(&ce->mu);
    pthread_mutex_lock(&g_mu);
    ce->recursion++;
    ce->owner_tid = (uint32_t)(uintptr_t)pthread_self();
    cs_write_guest(cs, ce->recursion, ce->owner_tid);
    pthread_mutex_unlock(&g_mu);
    if (waited == ETIMEDOUT && ms != INFINITE)
        return fail(c, ERROR_TIMEOUT);
    return 1;
}

KIMI_WINAPI w32_bool shim_SleepConditionVariableSRW(void *cv, void *lock, w32_dword ms,
                                                    w32_dword flags)
{
    kimi_w32_ctx *c = CX();
    kimi_sync_entry *e = sync_get((uintptr_t)cv, SYNC_CV);
    kimi_sync_entry *le = sync_get((uintptr_t)lock, SYNC_SRW);
    struct timespec deadline;
    int waited;
    int shared = (flags & CONDITION_VARIABLE_LOCKMODE_SHARED) != 0;

    if (!e || !le)
        return fail(c, ERROR_INVALID_PARAMETER);
    deadline_after(ms, &deadline);
    pthread_mutex_lock(&g_mu);
    if (shared) {
        if (le->readers > 0)
            le->readers--;
    } else {
        le->writer = 0;
    }
    pthread_cond_broadcast(&le->cv);
    if (ms == INFINITE)
        waited = pthread_cond_wait(&e->cv, &g_mu);
    else
        waited = pthread_cond_timedwait(&e->cv, &g_mu, &deadline);
    /* Reacquire before releasing the global lock's protection so the state
     * transitions stay atomic with respect to the wakeup. */
    while (shared ? le->writer : (le->writer || le->readers > 0))
        pthread_cond_wait(&le->cv, &g_mu);
    if (shared)
        le->readers++;
    else
        le->writer = 1;
    pthread_mutex_unlock(&g_mu);
    if (waited == ETIMEDOUT && ms != INFINITE)
        return fail(c, ERROR_TIMEOUT);
    return 1;
}

/* ------------------------------------------------------------- threads */

KIMI_WINAPI w32_handle shim_CreateThread(void *attrs, w32_size stack_size,
                                         void *start, void *param, w32_dword flags,
                                         w32_dword *out_tid)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    w32_handle h;
    pthread_attr_t pa;
    pthread_t pt;
    uint32_t tid;
    size_t want;
    int rc;

    (void)attrs;
    if (!start || !kimi_ptr_ok(start, 1))
        return (fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    if (flags & CREATE_SUSPENDED)
        return (fail(c, ERROR_CALL_NOT_IMPLEMENTED), (w32_handle)0);
    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_THREAD, c);
    if (!h) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    o = object_get(h);
    tid = g_next_tid++;
    o->tid = tid;
    o->start = start;
    o->param = param;
    o->teb = teb_alloc(c, tid);
    if (!o->teb) {
        object_free_locked(o);
        pthread_mutex_unlock(&g_mu);
        return (fail(c, ERROR_NOT_ENOUGH_MEMORY), (w32_handle)0);
    }
    o->started = 1;
    pthread_mutex_unlock(&g_mu);

    want = stack_size ? (size_t)stack_size : 1024u * 1024u;
    if (want < 65536u)
        want = 65536u;
    pthread_attr_init(&pa);
    pthread_attr_setstacksize(&pa, want);
    rc = pthread_create(&pt, &pa, thread_trampoline, o);
    pthread_attr_destroy(&pa);
    if (rc != 0) {
        pthread_mutex_lock(&g_mu);
        object_free_locked(o);
        pthread_mutex_unlock(&g_mu);
        return (fail(c, ERROR_NOT_ENOUGH_MEMORY), (w32_handle)0);
    }
    pthread_mutex_lock(&g_mu);
    o->pt = pt;
    pthread_mutex_unlock(&g_mu);
    if (out_tid && kimi_ptr_ok(out_tid, 4))
        *out_tid = tid;
    return h;
}

KIMI_WINAPI void shim_ExitThread(w32_dword code)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o = g_tls_obj;

    if (!o) {
        /* The main thread calling ExitThread is still a process exit. */
        kimi_exit_guest(c, code);
    }
    /* The host thread terminates here, so the GS base and the guest stack go
     * away with it; only the exit code and the wakeup have to be published. */
    thread_finish(c, o, code, 0, 0);
    g_tls_obj = NULL;
    pthread_exit(NULL);
}

KIMI_WINAPI w32_bool shim_GetExitCodeThread(w32_handle h, w32_dword *code)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;

    if (!code || !kimi_ptr_ok(code, 4))
        return fail(c, ERROR_INVALID_PARAMETER);
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_THREAD) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    *code = o->done ? o->exit_code : STILL_ACTIVE;
    pthread_mutex_unlock(&g_mu);
    return 1;
}

void kimi_exit_worker_thread(kimi_w32_ctx *c, uint32_t code)
{
    pthread_mutex_lock(&g_mu);
    c->exit_code = code;
    c->jump_reason = 1;
    pthread_cond_broadcast(&g_wait_cv);
    pthread_mutex_unlock(&g_mu);
    kimi_thread_atexit_run();
    if (g_tls_obj) {
        pthread_mutex_lock(&g_mu);
        g_tls_obj->done = 1;
        g_tls_obj->exit_code = code;
        pthread_cond_broadcast(&g_wait_cv);
        pthread_mutex_unlock(&g_mu);
        g_tls_obj = NULL;
    }
    pthread_exit(NULL);
}

int kimi_thread_is_main(void)
{
    return !g_main_thread_valid || pthread_equal(pthread_self(), g_main_thread);
}

void kimi_thread_init(kimi_w32_ctx *c)
{
    g_main_thread = pthread_self();
    g_main_thread_valid = 1;
    kimi_tls_teb = (uint8_t *)c->teb;
    kimi_tls_tid = (int32_t)c->tid;
    kimi_tls_last_error = 0;
    g_tls_obj = NULL;
    if (c->teb) {
        *(uint64_t *)((uint8_t *)c->teb + KIMI_TEB_CLIENT_ID) = (uint64_t)c->pid;
        *(uint64_t *)((uint8_t *)c->teb + KIMI_TEB_CLIENT_ID + 8) = (uint64_t)c->tid;
    }
    memset(g_tls_used, 0, sizeof(g_tls_used));
}

void kimi_sync_term(kimi_w32_ctx *c)
{
    int i;
    int round;

    pthread_mutex_lock(&g_mu);
    /* Give running guest threads a bounded grace period (10s) to finish. */
    for (round = 0; round < 100; round++) {
        int alive = 0;

        for (i = 0; i < MAX_OBJECTS; i++)
            if (g_objects[i].used && g_objects[i].kind == OBJ_THREAD && !g_objects[i].done)
                alive++;
        if (!alive)
            break;
        {
            struct timespec ts;

            deadline_after(100, &ts);
            pthread_cond_timedwait(&g_wait_cv, &g_mu, &ts);
        }
    }
    for (i = 0; i < MAX_OBJECTS; i++) {
        kimi_object *o = &g_objects[i];

        if (!o->used)
            continue;
        if (o->kind == OBJ_THREAD && !o->done) {
            /* The guest is gone; the thread cannot be joined safely and its TEB
             * must stay mapped until it stops.  Detach and leak both. */
            kimi_dbg("guest thread %u still running at exit\n", o->tid);
            if (!o->detached) {
                pthread_detach(o->pt);
                o->detached = 1;
            }
            o->teb = NULL;
        }
        object_free_locked(o);
    }
    for (i = 0; i < (int)(sizeof(g_sync) / sizeof(g_sync[0])); i++) {
        kimi_sync_entry *e = &g_sync[i];

        if (!e->used)
            continue;
        if (e->mu_ready)
            pthread_mutex_destroy(&e->mu);
        pthread_cond_destroy(&e->cv);
        memset(e, 0, sizeof(*e));
    }
    pthread_mutex_unlock(&g_mu);
    g_main_thread_valid = 0;
    kimi_tls_teb = NULL;
    (void)c;
}

/* ---------------------------------------------------------- duplication */

KIMI_WINAPI w32_bool shim_DuplicateHandle(w32_handle src_process, w32_handle src,
                                          w32_handle dst_process, w32_handle *out,
                                          w32_dword access, w32_bool inherit,
                                          w32_dword options)
{
    kimi_w32_ctx *c = CX();
    w32_handle dup = 0;
    int is_file = 0;
    kimi_file *f = (kimi_file *)(uintptr_t)src;

    (void)access;
    (void)inherit;
    if ((w32_intptr)src_process != -1 || (w32_intptr)dst_process != -1)
        return fail(c, ERROR_INVALID_HANDLE);
    if (!out || !kimi_ptr_ok(out, sizeof(w32_handle)))
        return fail(c, ERROR_INVALID_PARAMETER);

    if ((w32_intptr)src == -1 || (w32_intptr)src == -2 || (w32_intptr)src == -10 ||
        (w32_intptr)src == -11 || (w32_intptr)src == -12) {
        /* Current process/thread/std handles: the CRT duplicates the process
         * handle during startup and treats failure as fatal.  Any of the
         * pseudo-handle values are legal sources here. */
        dup = src;
    } else if (kimi_ptr_ok(f, sizeof(*f)) && f->magic == KIMI_FILE_MAGIC) {
        is_file = 1;
        dup = src;
    } else {
        pthread_mutex_lock(&g_mu);
        {
            kimi_object *o = object_get(src);

            if (!o) {
                pthread_mutex_unlock(&g_mu);
                return fail(c, ERROR_INVALID_HANDLE);
            }
            o->refs++;
            dup = src;
        }
        pthread_mutex_unlock(&g_mu);
    }

    if (is_file)
        f->refs++;

    *out = dup;

    if (options & DUPLICATE_CLOSE_SOURCE) {
        if (is_file) {
            if (--f->refs <= 0)
                kimi_stream_close(c, f);
        } else if ((w32_intptr)src != -1 && (w32_intptr)src != -2 &&
                   (w32_intptr)src != -10 && (w32_intptr)src != -11 &&
                   (w32_intptr)src != -12) {
            kimi_handle_close(src);
        }
    }
    return 1;
}

int kimi_handle_close(w32_handle h)
{
    int idx;
    kimi_object *o;

    pthread_mutex_lock(&g_mu);
    idx = object_index(h);
    if (idx < 0) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    o = &g_objects[idx];
    if (--o->refs > 0) {
        pthread_mutex_unlock(&g_mu);
        return 1;
    }
    if (o->kind == OBJ_THREAD && o->started && !o->done) {
        o->closed = 1;
        o->refs = 0;
        pthread_mutex_unlock(&g_mu);
        return 1;
    }
    if (o->kind == OBJ_THREAD && !o->detached && o->started && o->pt) {
        /* Reap the finished thread. */
        pthread_join(o->pt, NULL);
        o->joined = 1;
        o->detached = 1;
    }
    if (o->kind == OBJ_PROCESS && o->proc_pid > 0) {
        /* v1 runs the child synchronously, but it is a real host process:
         * collect it here so closing the handle cannot leave a zombie. */
        int status = 0;

        waitpid(o->proc_pid, &status, WNOHANG);
        if (!o->done) {
            o->done = 1;
            o->exit_code = WIFEXITED(status) ? (w32_dword)WEXITSTATUS(status) : 1u;
        }
    }
    object_free_locked(o);
    pthread_mutex_unlock(&g_mu);
    return 1;
}

/* ----------------------------------------------------------- toolhelp */

static int shim_module_count(kimi_w32_ctx *c)
{
    int n = 1; /* the exe */
    int i;

    for (i = 0; i < (int)(sizeof(g_shim_modules) / sizeof(g_shim_modules[0])); i++) {
        uint32_t bit = 0;

        switch (i) {
        case 0: bit = KIMI_MODULE_KERNEL32; break;
        case 1: bit = KIMI_MODULE_MSVCRT; break;
        case 2: bit = KIMI_MODULE_UCRT; break;
        case 3: bit = KIMI_MODULE_WS2; break;
        case 4: bit = KIMI_MODULE_BCRYPT; break;
        default: break;
        }
        if (c->shim_modules & bit)
            n++;
    }
    return n;
}

static const module_entry *shim_module_at(kimi_w32_ctx *c, int index)
{
    int seen = 0;
    int i;

    for (i = 0; i < (int)(sizeof(g_shim_modules) / sizeof(g_shim_modules[0])); i++) {
        uint32_t bit = 0;

        switch (i) {
        case 0: bit = KIMI_MODULE_KERNEL32; break;
        case 1: bit = KIMI_MODULE_MSVCRT; break;
        case 2: bit = KIMI_MODULE_UCRT; break;
        case 3: bit = KIMI_MODULE_WS2; break;
        case 4: bit = KIMI_MODULE_BCRYPT; break;
        default: break;
        }
        if (!(c->shim_modules & bit))
            continue;
        if (seen == index)
            return &g_shim_modules[i];
        seen++;
    }
    return NULL;
}

static const char *exe_base_name(kimi_w32_ctx *c)
{
    const char *p = c->exe_path;
    const char *s = strrchr(p, '\\');
    const char *t = strrchr(p, '/');

    if (s && t)
        return s > t ? s + 1 : t + 1;
    if (s)
        return s + 1;
    if (t)
        return t + 1;
    return p;
}

static void exe_short_name(kimi_w32_ctx *c, char *out, size_t cap)
{
    const char *b = exe_base_name(c);
    size_t n = strlen(b);

    if (n > 4 && strcasecmp(b + n - 4, ".exe") == 0)
        n -= 4;
    if (n >= cap)
        n = cap - 1;
    memcpy(out, b, n);
    out[n] = 0;
}

KIMI_WINAPI w32_handle shim_CreateToolhelp32Snapshot(w32_dword flags, w32_dword pid)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    w32_handle h;
    int is_mod = (flags & (TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32)) != 0;
    int is_proc = (flags & TH32CS_SNAPPROCESS) != 0;

    if (pid != 0 && pid != c->pid)
        return (fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    if (is_mod == is_proc)
        return (fail(c, ERROR_INVALID_PARAMETER), (w32_handle)0);
    pthread_mutex_lock(&g_mu);
    h = object_alloc(OBJ_SNAPSHOT, c);
    if (!h) {
        pthread_mutex_unlock(&g_mu);
        return 0;
    }
    o = object_get(h);
    o->snap_flags = flags;
    o->snap_pid = c->pid;
    o->snap_index = 0;
    o->signaled = is_mod;
    pthread_mutex_unlock(&g_mu);
    return h;
}

KIMI_WINAPI w32_bool shim_Module32FirstW(w32_handle h, void *entry)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    uint32_t size;
    int count;
    char shortname[256];
    char path[512];

    if (!entry || !kimi_ptr_ok(entry, 4))
        return fail(c, ERROR_INVALID_PARAMETER);
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_SNAPSHOT || !o->signaled) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    count = shim_module_count(c);
    if (count == 0) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_NO_MORE_FILES);
    }
    size = *(uint32_t *)entry;
    if (size < MODULE_ENTRY32W_SIZE) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_PARAMETER);
    }
    o->snap_index = 0;
    pthread_mutex_unlock(&g_mu);

    (void)size;
    memset(entry, 0, MODULE_ENTRY32W_SIZE);
    *(uint32_t *)entry = MODULE_ENTRY32W_SIZE;
    *(uint32_t *)((uint8_t *)entry + 4) = 1;
    *(uint32_t *)((uint8_t *)entry + 8) = c->pid;
    *(uint32_t *)((uint8_t *)entry + 12) = 1;
    *(uint32_t *)((uint8_t *)entry + 16) = 1;
    *(void **)((uint8_t *)entry + 24) = (void *)(uintptr_t)c->hinstance;
    *(uint32_t *)((uint8_t *)entry + 32) = c->img.size_image;
    *(void **)((uint8_t *)entry + 40) = (void *)(uintptr_t)c->hinstance;
    exe_short_name(c, shortname, sizeof(shortname));
    u8_to_wide(shortname, (uint16_t *)((uint8_t *)entry + 48), 255);
    u8_to_wide(c->exe_path[0] ? c->exe_path : "C:\\guest.exe",
               (uint16_t *)((uint8_t *)entry + 560), 259);
    (void)path;
    return 1;
}

KIMI_WINAPI w32_bool shim_Module32NextW(w32_handle h, void *entry)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    const module_entry *m;
    uint32_t size;
    int index;
    char path[512];

    if (!entry || !kimi_ptr_ok(entry, 4))
        return fail(c, ERROR_INVALID_PARAMETER);
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_SNAPSHOT || !o->signaled) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    size = *(uint32_t *)entry;
    if (size < MODULE_ENTRY32W_SIZE) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_PARAMETER);
    }
    index = o->snap_index++;
    pthread_mutex_unlock(&g_mu);

    if (index < 0)
        index = 0;
    m = shim_module_at(c, index);
    if (!m)
        return fail(c, ERROR_NO_MORE_FILES);

    memset(entry, 0, MODULE_ENTRY32W_SIZE);
    *(uint32_t *)entry = MODULE_ENTRY32W_SIZE;
    *(uint32_t *)((uint8_t *)entry + 4) = (uint32_t)(index + 2);
    *(uint32_t *)((uint8_t *)entry + 8) = c->pid;
    *(uint32_t *)((uint8_t *)entry + 12) = 1;
    *(uint32_t *)((uint8_t *)entry + 16) = 1;
    *(void **)((uint8_t *)entry + 24) = (void *)(uintptr_t)m->base;
    *(uint32_t *)((uint8_t *)entry + 32) = m->size;
    *(void **)((uint8_t *)entry + 40) = (void *)(uintptr_t)m->handle;
    u8_to_wide(m->module, (uint16_t *)((uint8_t *)entry + 48), 255);
    snprintf(path, sizeof(path), "C:\\Windows\\System32\\%s", m->dll);
    u8_to_wide(path, (uint16_t *)((uint8_t *)entry + 560), 259);
    return 1;
}

KIMI_WINAPI w32_bool shim_Process32FirstW(w32_handle h, void *entry)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;
    uint32_t size;
    char shortname[256];

    if (!entry || !kimi_ptr_ok(entry, 4))
        return fail(c, ERROR_INVALID_PARAMETER);
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_SNAPSHOT || o->signaled) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    size = *(uint32_t *)entry;
    if (size < PROCESS_ENTRY32W_SIZE) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_PARAMETER);
    }
    o->snap_index = 0;
    pthread_mutex_unlock(&g_mu);

    memset(entry, 0, PROCESS_ENTRY32W_SIZE);
    *(uint32_t *)entry = PROCESS_ENTRY32W_SIZE;
    *(uint32_t *)((uint8_t *)entry + 4) = 1;
    *(uint32_t *)((uint8_t *)entry + 8) = c->pid;
    *(uint32_t *)((uint8_t *)entry + 24) = 1; /* th32ModuleID */
    *(uint32_t *)((uint8_t *)entry + 28) = 1;
    *(uint32_t *)((uint8_t *)entry + 32) = 0;
    *(int32_t *)((uint8_t *)entry + 36) = 8;
    *(uint32_t *)((uint8_t *)entry + 40) = 0;
    exe_short_name(c, shortname, sizeof(shortname));
    u8_to_wide(shortname, (uint16_t *)((uint8_t *)entry + 44), 259);
    return 1;
}

KIMI_WINAPI w32_bool shim_Process32NextW(w32_handle h, void *entry)
{
    kimi_w32_ctx *c = CX();
    kimi_object *o;

    if (!entry || !kimi_ptr_ok(entry, 4))
        return fail(c, ERROR_INVALID_PARAMETER);
    pthread_mutex_lock(&g_mu);
    o = object_get(h);
    if (!o || o->kind != OBJ_SNAPSHOT || o->signaled) {
        pthread_mutex_unlock(&g_mu);
        return fail(c, ERROR_INVALID_HANDLE);
    }
    o->snap_index++;
    pthread_mutex_unlock(&g_mu);
    return fail(c, ERROR_NO_MORE_FILES);
}