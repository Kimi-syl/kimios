/* KimiOS Windows compatibility layer - internal shared definitions.
 *
 * Only the portable C11 core includes this file.  Nothing here depends on JNI,
 * Android or any libc extension beyond POSIX.
 *
 * ABI note: guest images are Windows x86_64 code.  Every function the guest can
 * call is compiled with GCC's ms_abi attribute (rcx/rdx/r8/r9 argument passing,
 * 32-byte shadow space, xmm6-xmm15 callee saved).  Functions prefixed with
 * shim_* are guest-facing and therefore ms_abi; every other function in this
 * layer is a normal host (SysV) function.
 *
 * Variadic Windows entry points cannot use C varargs here: GCC's ms_abi
 * implementation does not produce a usable va_list for them.  They are small
 * assembly stubs (win32_printf.c) that spill rcx..r9 into the caller's shadow
 * space and pass the resulting flat argument window to a fixed-arity C
 * function, which is exactly how the Windows x64 variadic ABI is laid out.
 */
#ifndef KIMI_WIN32_INTERNAL_H
#define KIMI_WIN32_INTERNAL_H

/* sigjmp_buf/sigsetjmp are POSIX; ask glibc for them before any libc header.
 * Every core translation unit sets this first, and so must anything else that
 * includes this header. */
#if !defined(_GNU_SOURCE) && !defined(_POSIX_C_SOURCE) && !defined(__ANDROID__)
#define _GNU_SOURCE 1
#endif

#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <setjmp.h>

#include "win32.h"

/* Temporary termination-order probe (round: exit path).  Set to 0 to strip:
 * every call site is compiled out, not just silent. */
#ifndef KIMI_W32_EXIT_TRACE
#define KIMI_W32_EXIT_TRACE 0
#endif
void kimi_exit_log(const char *event, unsigned long arg);
#if KIMI_W32_EXIT_TRACE
#define KIMI_EXIT_LOG(ev) kimi_exit_log((ev), 0)
#define KIMI_EXIT_LOG1(ev, a) kimi_exit_log((ev), (unsigned long)(a))
#else
#define KIMI_EXIT_LOG(ev) ((void)0)
#define KIMI_EXIT_LOG1(ev, a) ((void)0)
#endif

#if defined(__x86_64__)
#define KIMI_WINAPI __attribute__((ms_abi))
#define KIMI_HOST_X86_64 1
#else
#define KIMI_WINAPI
#define KIMI_HOST_X86_64 0
#endif

#define KIMI_HIDDEN __attribute__((visibility("hidden")))

/* ------------------------------------------------------------------ types */

/* Win32 scalar types.  They are fixed width on purpose: the host is LP64, so
 * the Windows `long` (32-bit) must never be spelled `long` in a shim. */
typedef int32_t w32_bool;
typedef uint8_t w32_byte;
typedef uint16_t w32_word;
typedef uint32_t w32_dword;
typedef int32_t w32_long;  /* Windows LONG (always 32-bit) */
typedef uint32_t w32_ulong;
typedef uint64_t w32_qword;
typedef uint64_t w32_size; /* SIZE_T / ULONG_PTR */
typedef intptr_t w32_intptr;
typedef uint64_t w32_handle; /* HANDLE, HMODULE, HINSTANCE, DWORD_PTR */
typedef void *w32_ptr;

#define W32_TRUE ((w32_bool)1)
#define W32_FALSE ((w32_bool)0)
#define W32_INVALID_HANDLE ((w32_handle)(w32_intptr)-1)
#define W32_STD_INPUT_HANDLE ((w32_handle)(w32_intptr)-10)
#define W32_STD_OUTPUT_HANDLE ((w32_handle)(w32_intptr)-11)
#define W32_STD_ERROR_HANDLE ((w32_handle)(w32_intptr)-12)

/* ------------------------------------------------------------------- PE */

#define KIMI_PE_MAX_SECTIONS 96
#define KIMI_PE_MAX_DIRS 16

typedef struct kimi_pe_section {
    char name[9];
    uint32_t va;         /* VirtualAddress (rva) */
    uint32_t vsize;      /* VirtualSize */
    uint32_t raw_size;   /* SizeOfRawData */
    uint32_t raw_off;    /* PointerToRawData */
    uint32_t chars;      /* Characteristics */
} kimi_pe_section;

typedef struct kimi_pe_dir {
    uint32_t rva;
    uint32_t size;
} kimi_pe_dir;

typedef struct kimi_pe_image {
    uint8_t *base;      /* first byte of the mapped image (ImageBase) */
    uint8_t *map;       /* mmap base (page aligned, may be < base)     */
    size_t map_len;
    uint64_t preferred; /* ImageBase from the optional header          */
    uint64_t delta;     /* base - preferred, applied by relocations    */
    uint32_t size_image;
    uint32_t size_headers;
    uint32_t entry_rva;
    uint16_t subsystem;
    uint16_t dll_chars;
    uint32_t file_chars;
    int has_relocs;
    int rebased;

    kimi_pe_dir dirs[KIMI_PE_MAX_DIRS];
    uint32_t dir_count;

    int nsec;
    kimi_pe_section sec[KIMI_PE_MAX_SECTIONS];

    /* TLS directory, when present (PE32+ layout). */
    int has_tls;
    uint64_t tls_raw_start, tls_raw_end, tls_index_addr, tls_callbacks;
    uint32_t tls_zero_fill, tls_chars;
} kimi_pe_image;

/* ---------------------------------------------------------------- context */

typedef struct kimi_region {
    uint64_t lo, hi;
} kimi_region;

#define KIMI_MAX_REGIONS 256

/* FILE* emulation handed to the guest (see win32_msvcrt.c).
 *
 * The first eight fields mirror the MSVC/mingw x64 `struct _iobuf`, because
 * the guest's inlined stdio helpers read the buffer through them directly:
 *   _fgetc_nolock(f) == (--f->_cnt >= 0 ? *f->_ptr++ : _filbuf(f))
 * so `_ptr` must sit at offset 0 and `_cnt` at offset 8 or a plain getc()
 * inside the guest dereferences our bookkeeping as a pointer and faults.
 * `_cnt` is the number of unread bytes currently held in `_base`.
 *
 * The size of this prefix is load-bearing too: a guest reaches stdout with
 * `__iob_func() + 1`, i.e. it advances by ITS `struct _iobuf` size.  On x64
 * that is 48 bytes, so the array __iob_func() returns must be an array of
 * 48-byte elements - a `kimi_file` (which carries a layer-private tail) is
 * too big to be that array's element type.  Hence two types: kimi_guest_file
 * is exactly what the guest indexes, kimi_file is the full internal object
 * whose first 48 bytes are the same layout. */
#define KIMI_FILE_MAGIC 0x4B494D46u /* "KIMF" */
#define KIMI_STREAM_BUFSIZ 4096

#define KIMI_FILE_PREFIX_FIELDS                                                \
    char *ptr;      /* _ptr: next unread buffered byte              */         \
    int32_t cnt;    /* _cnt: unread bytes in base, 0 when empty     */         \
    char *base;     /* _base: buffer owned by the layer             */         \
    int32_t flag;   /* _flag: 0x0001 read, 0x0002 write, _IOEOF ... */         \
    int32_t file;   /* _file: CRT descriptor (mirrors fd)           */         \
    int32_t charbuf;                                                         \
    int32_t bufsiz; /* _bufsiz                                      */         \
    char *tmpfname;

typedef struct {
    KIMI_FILE_PREFIX_FIELDS
} kimi_guest_file;

typedef struct kimi_file {
    KIMI_FILE_PREFIX_FIELDS
    /* Layer-private tail (invisible to the guest). */
    uint32_t magic;
    int kind; /* KIMI_FILE_STDIN / STDOUT / STDERR / DISK */
    FILE *fp; /* host stream for DISK, NULL otherwise            */
    int eof;
    int err;
    int ungot; /* pushed-back byte or -1                          */
    int append;
    int fd;    /* small CRT file descriptor, -1 when not one     */
    int refs;  /* handle duplication count (DuplicateHandle)     */
    w32_handle sock; /* socket handle when kind == KIMI_FILE_SOCKET */
    struct kimi_file *next;
} kimi_file;

typedef char kimi_file_prefix_size_check
    [(sizeof(kimi_guest_file) == 48) ? 1 : -1];

enum {
    KIMI_FILE_STDIN = 1,
    KIMI_FILE_STDOUT = 2,
    KIMI_FILE_STDERR = 3,
    KIMI_FILE_DISK = 4,
    /* A Winsock handle that a guest turned into a CRT descriptor with
     * _open_osfhandle().  busybox-w32 does exactly this for every socket it
     * opens, so descriptor-shaped socket access has to work. */
    KIMI_FILE_SOCKET = 5,
    KIMI_FILE_PIPE = 6 /* named-pipe endpoint: byte-stream, no stdio buffering */
};

typedef struct kimi_w32_ctx {
    FILE *out;        /* guest stdout + stderr sink */
    char *err;        /* diagnostic buffer          */
    size_t errlen;

    kimi_pe_image img;

    /* Guest process image: stack, TEB, PEB, parameters. */
    void *stack_map;
    size_t stack_map_len;
    uint64_t stack_top;   /* TEB.StackBase (highest usable address + 1) */
    uint64_t stack_limit; /* TEB.StackLimit (lowest usable address)     */
    void *teb;
    void *peb;
    void *params;
    size_t params_len;
    void *ldr;
    void *tls_block;
    size_t tls_block_len;
    w32_dword tls_index;

    int argc;
    char **argv;   /* host-owned copies, also handed to the guest */
    char **envp;
    char *cmdline; /* Windows style command line (ANSI)           */

    w32_handle hinstance;
    w32_handle std_in, std_out, std_err;
    w32_handle process_heap;
    w32_handle console_out;
    uint32_t last_error;
    uint32_t wsa_last_error; /* Winsock error state, set by ws2 shims */
    uint32_t pid;
    uint32_t tid;
    int tty; /* out is a terminal (affects nothing today, kept for shims) */

    /* Guest-allocated CRT streams (fopen results).  Guest code indexes the
     * standard streams itself (`__iob_func() + 1`), so iob must be an array
     * of exactly the 48-byte guest-visible type; std_files holds the layer's
     * real state for the same three streams. */
    kimi_file *files;
    kimi_guest_file *iob; /* array of 3, guest-visible */
    kimi_file *std_files; /* array of 3, layer state   */

    /* Termination plumbing. */
    sigjmp_buf jb;
    volatile int jump_reason; /* 0 = none, 1 = ExitProcess/exit, 2 = fatal signal */
    volatile int fatal_sig;
    volatile uint64_t fatal_addr;
    volatile uint64_t fatal_pc;
    volatile uint32_t exit_code;

    /* Runtime bookkeeping. */
    uint64_t start_ms;
    uint64_t qpc_freq;
    uint64_t qpc_base;
    int gs_installed;
    int in_guest; /* 1 while guest code may be executing */
    uint64_t gs_saved;
    kimi_region regions[KIMI_MAX_REGIONS];
    int nregions;

    /* Guest data arena: argv arrays, environment blocks, ANSI/wide command
     * lines.  Mapped, never freed until the process is torn down. */
    void *arena;
    size_t arena_len;
    size_t arena_used;
    int g_argc;
    int g_envc;
    char **g_argv;
    char **g_envp;
    int gw_argc;
    uint16_t **gw_argv;
    uint16_t **gw_envp;
    char *cmdline_a;
    uint16_t *cmdline_w;
    char exe_path[1024]; /* Windows form of the image path */
    uint32_t shim_modules; /* bitmask of attached shim modules (toolhelp) */
} kimi_w32_ctx;

/* Bit values for kimi_w32_ctx.shim_modules. */
#define KIMI_MODULE_KERNEL32 0x1u
#define KIMI_MODULE_MSVCRT   0x2u
#define KIMI_MODULE_UCRT     0x4u
#define KIMI_MODULE_WS2      0x8u
#define KIMI_MODULE_BCRYPT   0x10u
#define KIMI_MODULE_CRYPT32  0x20u
#define KIMI_MODULE_CRYPTOAPI 0x40u
#define KIMI_MODULE_IPHLPAPI 0x80u
#define KIMI_MODULE_SSPICLI  0x100u

/* Active context.  The guest is single threaded by construction, so a single
 * global is enough; it is saved/restored around nested runs. */
kimi_w32_ctx *kimi_ctx(void);
void kimi_ctx_set(kimi_w32_ctx *c);

/* ------------------------------------------------------------- utilities */

/* Format into the context diagnostic buffer; returns `code` so callers can
 * write `return kimi_err(c, KIMI_W32_ERR_x, "...");`. */
int kimi_err(kimi_w32_ctx *c, int code, const char *fmt, ...);

/* Debug tracing, enabled with KIMI_WIN32_DEBUG=1 in the host environment. */
void kimi_dbg(const char *fmt, ...);
int kimi_dbg_enabled(void);

void kimi_debug_init(void);

/* Translate a Windows path ("C:\\a\\b", "a\\b") to a host path.  Returns 0 on
 * success.  Only drive letters are stripped; UNC paths are passed through. */
int kimi_host_path(const char *win, char *out, size_t cap);

/* Translate a host path to a Windows path (host root becomes Z:). */
int kimi_win_path(const char *host, char *out, size_t cap);

/* Parse a Windows command line into argv (CommandLineToArgvW quoting rules).
 * The returned array and strings are malloc'ed; free with kimi_free_argv(). */
int kimi_split_cmdline(const char *cmd, char ***argv_out, int *argc_out);
void kimi_free_argv(char **argv, int argc);

/* Build a Windows command line from argv[0..argc-1]. */
char *kimi_build_cmdline(int argc, char **argv);

/* Minimal guest pointer validation.  Returns 1 when `len` bytes at `ptr` look
 * dereferenceable: non-NULL and inside a registered region (or, for unknown
 * regions, at least a low canonical address).  Not a security boundary. */
int kimi_ptr_ok(const void *ptr, size_t len);
size_t kimi_cstr_max(const char *s, size_t limit);

void kimi_region_add(uint64_t lo, uint64_t len);
void kimi_region_del(uint64_t lo);

/* Find the registered region containing `lo`.  Returns 1 and fills base/len. */
int kimi_region_query(uint64_t lo, uint64_t *base, uint64_t *len);

/* 64-bit monotonically increasing nanosecond clock (host). */
uint64_t kimi_now_ns(void);

/* UTF-8 -> UTF-16LE.  Returns number of code units written (no terminator). */
size_t kimi_utf8_to_utf16(const char *in, uint16_t *out, size_t out_cap);

/* Blocks until a line of console input is available (or EOF) and returns 1
   when at least one character can be consumed, 0 at end of input.  Used by
   WaitForSingleObject on the standard input handle, which is how Windows
   programs wait for console input. */
int kimi_console_wait_stdin(void);

/* win32_console.c: the ANSI-backed console surface (geometry, colours,
 * cursor and UTF-16 output).  The terminal owns the real size. */
void kimi_console_init(void);
int kimi_console_cols(void);
int kimi_console_rows(void);
void kimi_console_set_attr(w32_handle h, uint16_t attr);
void kimi_console_set_cursor(w32_handle h, int x, int y);
void kimi_console_put_units(w32_handle h, const uint16_t *units, size_t n);
void kimi_console_put_bytes(w32_handle h, const char *s, size_t n);
uint16_t kimi_console_attr(void);
int kimi_console_cursor(int *x, int *y);
void kimi_console_set_mode_in(uint32_t mode);
void kimi_console_set_mode_out(uint32_t mode);
uint32_t kimi_console_mode_in(void);
uint32_t kimi_console_mode_out(void);
void kimi_console_set_cursor_info(int size, int visible);
int kimi_console_cursor_info(int *size, int *visible);
void kimi_console_set_geometry(int cols, int rows);

/* UTF-16LE -> UTF-8.  Returns number of bytes written (no terminator). */
size_t kimi_utf16_to_utf8(const uint16_t *in, size_t in_len, char *out, size_t out_cap);

/* Environment table with Windows semantics, initialized from the host
 * environ block when a guest process starts. */
void kimi_env_init(void);
void kimi_env_free(void);
char *kimi_env_get(const char *name);
int kimi_env_put(const char *kv);
/* NULL-terminated array of "NAME=value" strings; do not free. */
char **kimi_env_table(int *count);

/* ----------------------------------------------------------- PE loading */

/* Read, validate and map `path`.  Fills *img.  Returns 0 or a negative error
 * code with a diagnostic in c->err. */
int kimi_pe_load(kimi_w32_ctx *c, const char *path, kimi_pe_image *img);

/* Same, but a DLL image is allowed (`allow_dll`): companion DLLs are mapped by
 * the import resolver and must pass the DLL/subsystem checks instead of the
 * "console executable" ones. */
int kimi_pe_load_module(kimi_w32_ctx *c, const char *path, kimi_pe_image *img,
                        int allow_dll);

/* Companion DLL loading (win32_dll.c).  `kimi_dll_lookup` returns 0 when the
 * import was bound, 1 when no such DLL/export exists, and a negative loader
 * error when the DLL exists but cannot be loaded (the caller must report that
 * message instead of an "unresolved import" summary). */
void kimi_dll_set_exe(const char *exe);
void kimi_dll_reset(void);
int kimi_dll_lookup(kimi_w32_ctx *c, const char *dll_name, const char *symbol,
                    unsigned ordinal, void **addr);
int kimi_dll_init_all(kimi_w32_ctx *c);
/* Copy every loaded module's static TLS template into the calling thread's TEB
 * TLS slots (the __declspec(thread) path). */
void kimi_dll_tls_attach_thread(kimi_w32_ctx *c);
int kimi_dll_count(void);

/* Module API used by LoadLibrary, GetProcAddress, FreeLibrary and
 * GetModuleHandle.  Handles are the mapped image base, exactly what Windows
 * exposes. */
w32_handle kimi_dll_load_ex(kimi_w32_ctx *c, const char *name, w32_dword flags);
void *kimi_dll_get_proc(kimi_w32_ctx *c, w32_handle mod, const char *symbol);
w32_handle kimi_dll_module_by_name(const char *name);
w32_handle kimi_dll_from_address(const void *addr);
int kimi_dll_release(kimi_w32_ctx *c, w32_handle mod);
int kimi_dll_is_handle(w32_handle h);

/* Unmap everything kimi_pe_load mapped. */
void kimi_pe_unload(kimi_pe_image *img);

/* Apply base relocations for the chosen load address. */
int kimi_pe_relocate(kimi_w32_ctx *c, kimi_pe_image *img);

/* Set final page protections after relocations and IAT patching. */
int kimi_pe_protect(kimi_w32_ctx *c, kimi_pe_image *img);

/* ------------------------------------------------------------- imports */

/* Walk the import directory, patch the IAT with shim addresses.  On failure
 * the error text lists every unresolved import. */
int kimi_import_resolve(kimi_w32_ctx *c, kimi_pe_image *img);

/* Invoke the per-DLL attach hook for every imported shim DLL, in import order.
 * This models DllMain(DLL_PROCESS_ATTACH) for the DLLs we substitute. */
int kimi_import_attach(kimi_w32_ctx *c, kimi_pe_image *img);

/* ------------------------------------------------------------- process */

int kimi_process_setup(kimi_w32_ctx *c, int argc, char **argv);
void kimi_process_teardown(kimi_w32_ctx *c);

/* Allocate from the guest data arena (zeroed, 16-byte aligned when align <= 16). */
void *kimi_guest_alloc(kimi_w32_ctx *c, size_t size, size_t align);

/* Guest argv/envp tables, built on first use.  The arrays and strings live in
 * the guest data arena, so they are valid pointers for guest code. */
int kimi_guest_args(kimi_w32_ctx *c, int *argc, char ***argv, char ***envp);
int kimi_guest_wargs(kimi_w32_ctx *c, int *argc, uint16_t ***argv, uint16_t ***envp);
char *kimi_guest_cmdline(kimi_w32_ctx *c);
uint16_t *kimi_guest_cmdline_w(kimi_w32_ctx *c);

/* Per-DLL attach hooks, the moral equivalent of DllMain(DLL_PROCESS_ATTACH). */
void kimi_kernel32_attach(kimi_w32_ctx *c);
void kimi_msvcrt_attach(kimi_w32_ctx *c);
void kimi_ws2_attach(kimi_w32_ctx *c);

/* Close every host socket/event the ws2 shim still owns.  Called when the
 * guest process is torn down; winsock objects must not outlive a run. */
void kimi_ws2_term(kimi_w32_ctx *c);

/* Enter the image at its entry point on the guest stack.  Returns the value
 * left in rax, or -1 after a longjmp (check c->jump_reason). */
long kimi_process_enter(kimi_w32_ctx *c);

/* Switch the host GS base to the guest TEB (x86_64 Linux/Android only). */
int kimi_gs_install(kimi_w32_ctx *c);
void kimi_gs_restore(kimi_w32_ctx *c);

/* Init/term for the FILE* emulation layer. */
void kimi_crt_init(kimi_w32_ctx *c);
void kimi_crt_term(kimi_w32_ctx *c);
/* Run the guest's atexit/_onexit handlers while the guest GS/TEB are still
 * installed (guest code).  Called from the exit path before gs_restore. */
void kimi_crt_run_atexit_guest(kimi_w32_ctx *c);
/* DLL_PROCESS_DETACH for every loaded companion DLL, reverse load order. */
void kimi_dll_detach_all(kimi_w32_ctx *c);

/* Allocate a guest-visible kimi_file, or resolve a guest FILE* to its host
 * stream.  kimi_stream_fp returns NULL for an invalid guest pointer. */
kimi_file *kimi_stream_new(kimi_w32_ctx *c, FILE *fp, int kind);

/* win32_compat_kernel.c: named pipes rendezvous inside this process. */
int kimi_named_pipe_is_name(const char *name);
w32_handle kimi_named_pipe_connect(const char *name);
w32_bool kimi_named_pipe_wait(const char *name, w32_dword timeout_ms);
void kimi_stream_bind(kimi_file *f, FILE *fp, int kind, int fd);
int kimi_stream_fill(kimi_file *f);
int kimi_stream_filbuf(kimi_file *f);
FILE *kimi_stream_fp(kimi_w32_ctx *c, w32_ptr stream);
/* Guest-visible pointer to standard stream `idx` (0 stdin, 1 stdout, 2 stderr)
 * and the reverse mapping: -1 when p is not one of those three pointers. */
w32_ptr kimi_iob_ptr(kimi_w32_ctx *c, int idx);
int kimi_iob_index(kimi_w32_ctx *c, w32_ptr p);
/* Resolve any guest FILE* (standard or fopened) to the layer's record, or
 * NULL when the pointer is not a stream this layer handed out. */
kimi_file *kimi_stream_resolve(kimi_w32_ctx *c, w32_ptr stream);
void kimi_stream_close(kimi_w32_ctx *c, kimi_file *f);
/* Socket handles that a guest converted to CRT descriptors (_open_osfhandle).
 * kimi_stream_socket returns the (creating if needed) record for a socket
 * handle; kimi_stream_socket_handle maps a descriptor back to its handle,
 * returning 0 when fd is not a socket descriptor. */
kimi_file *kimi_stream_socket(kimi_w32_ctx *c, w32_handle h);
w32_handle kimi_stream_socket_handle(kimi_w32_ctx *c, int fd);
/* Non-zero when `h` is a Winsock handle this layer handed out. */
int kimi_ws2_is_socket(w32_handle h);
/* Host descriptor behind a SOCKET handle, or -1 when it is not a live socket. */
int kimi_ws2_host_fd(w32_handle h);
int kimi_stream_write(kimi_w32_ctx *c, w32_ptr stream, const char *data, size_t len);
int kimi_stream_read(kimi_w32_ctx *c, w32_ptr stream, char *data, size_t len);

/* Formatted output.  The variadic entry points are hand written assembly
 * stubs that marshal the Windows register slots into an array of 8-byte
 * arguments, so the formatter never touches a host va_list. */
int32_t kimi_do_printf(char *args);
int32_t kimi_do_fprintf(char *args);
int32_t kimi_do_sprintf(char *args);
int32_t kimi_do_snprintf(char *args);
int32_t kimi_do__snprintf(char *args);
int kimi_format_run(char **out, size_t *out_len, const char *fmt, char *args);

/* Shared heap used by both the kernel32 heap APIs and the CRT malloc. */
void *kimi_heap_alloc(size_t size, size_t align);
void *kimi_heap_realloc(void *ptr, size_t size);
void kimi_heap_free(void *ptr);
size_t kimi_heap_size(const void *ptr);
int kimi_heap_owns(const void *ptr, size_t len);

/* Terminate the guest like ExitProcess: unwinds back to kimi_process_enter. */
void kimi_exit_guest(kimi_w32_ctx *c, uint32_t code) __attribute__((noreturn));

/* --------------------------------------------------------------- shims */

typedef struct kimi_shim {
    const char *module;
    const char *name;
    void *fn;
    uint16_t ordinal; /* 0 when the export is name-only */
} kimi_shim;

extern const kimi_shim kimi_shims[];
extern const size_t kimi_shim_count;

/* Look up a name or ordinal in the shim tables for a module key.  module_key is
 * the normalized (lowercase, no path, no .dll) module name. */
const kimi_shim *kimi_shim_find(const char *module_key, const char *name);
const kimi_shim *kimi_shim_find_ordinal(const char *module_key, unsigned ord);

/* Modules whose every import resolves to `kimi_linked_stub`: the guest links
 * against them but the feature is never used on this OS (wldap32 today). */
int kimi_module_linked_stub(const char *module_key);
KIMI_WINAPI uintptr_t kimi_linked_stub(void);

/* Normalize an imported DLL name to a table key ("C:\\x\\KERNEL32.dll" ->
 * "kernel32").  api-ms-win-crt-* and ucrtbase collapse to "ucrt"; kernelbase
 * collapses to "kernel32".  Returns 0 on success, -1 when the module is not
 * one we substitute. */
int kimi_module_key(const char *dll_name, char *out, size_t cap);

/* --------------------------------------------------- per-thread state */
/* The loader supports real guest threads (CreateThread).  The main thread
 * reuses the TEB built by kimi_process_setup; every additional thread gets its
 * own TEB and GS base.  Last-error is per thread, like Windows. */
extern __thread uint8_t *kimi_tls_teb;
extern __thread int32_t kimi_tls_last_error;
extern __thread uint32_t kimi_tls_tid;

uint8_t *kimi_current_teb(kimi_w32_ctx *c);
void kimi_set_last_error(kimi_w32_ctx *c, uint32_t err);
uint32_t kimi_get_last_error(kimi_w32_ctx *c);

/* Initialize per-thread bookkeeping for the main thread; called once the guest
 * process (TEB, pid, tid) exists.  Tears down every remaining guest thread. */
void kimi_thread_init(kimi_w32_ctx *c);
void kimi_sync_term(kimi_w32_ctx *c);

/* TRUE when running on the thread that entered the guest image. */
int kimi_thread_is_main(void);
/* Called by ExitProcess/ExitThread from a non-main thread: records the exit
 * request and terminates only that thread.  Never returns. */
void kimi_exit_worker_thread(kimi_w32_ctx *c, uint32_t code) __attribute__((noreturn));

/* Kernel-object handle table: threads, events and toolhelp snapshots. */
int kimi_handle_close(w32_handle h); /* 1 when h was an object handle */

/* Child guest processes (win32_sync.c owns the kernel object table).  v1
 * starts a child with fork() and runs it to completion synchronously, so the
 * handle is created already signalled with the exit code. */
w32_handle kimi_process_object_create(int32_t pid, w32_dword exit_code);

/* Counting semaphore object (win32_sync.c owns the handle table).  Used for
 * the kernel32 semaphore API; an initial count of zero is legal. */
w32_handle kimi_semaphore_create(w32_dword initial, w32_dword max);
int kimi_semaphore_release(w32_handle h, w32_dword count, w32_dword *previous);
int kimi_process_object_query(w32_handle h, int32_t *pid, w32_dword *exit_code,
                              int *done);
w32_handle kimi_thread_object_done(w32_dword exit_code);
int kimi_thread_object_priority(w32_handle h, w32_dword *out);
int kimi_thread_object_finish(w32_handle h, w32_dword exit_code);
int kimi_thread_object_set_priority(w32_handle h, w32_dword value);
int kimi_thread_object_suspend(w32_handle h, w32_dword *previous);
int kimi_handle_is_object(w32_handle h);

/* win32_run.c: run a child image in the current (already forked) process.
 * Does not take g_run_lock and does not restore the cwd; the caller owns the
 * process. */
int kimi_win32_run_child(const char *exe, int argc, char **argv, FILE *out,
                         char *err, size_t errlen);
/* fork()+exec-the-guest helper used by CreateProcess: returns 0 and the pid on
 * success; the child dup2()s in_fd/out_fd/err_fd, applies env_block (UTF-16
 * K=V block, NULL = inherit) and cwd_host, runs the image and _exit()s. */
int kimi_win32_spawn_child(const char *exe, int argc, char **argv,
                           const uint16_t *env_block, const char *cwd_host,
                           int in_fd, int out_fd, int err_fd, int32_t *pid_out);
/* Shared CreateProcess core (win32_kernel_ext5.c), also used by CreateProcessA
 * and _spawnve after widening/quoting. */
w32_bool kimi_create_process_w(const uint16_t *app, uint16_t *cmdline,
                               w32_bool inherit, w32_dword flags,
                               const void *env, const uint16_t *cwd,
                               const void *si, void *pi);
/* Serialize argv into a Windows command line (MS quoting). 0 on success. */
int kimi_w32_build_cmdline(char *const *argv, char *out, size_t cap);
int kimi_duplicate_handle(kimi_w32_ctx *c, w32_handle src_process,
                          w32_handle src, w32_handle dst_process,
                          w32_handle *out, w32_dword options, w32_dword flags);

/* TLS slot table shared by every guest thread. */
int kimi_tls_alloc(void);
void kimi_tls_free(int index);
void *kimi_tls_get(int index);
int kimi_tls_set(int index, void *value);

/* Run the process-exit callbacks registered through _crt_atexit/atexit. */
int kimi_atexit_add(void (*fn)(void));
/* Run the per-thread exe atexit callbacks (ucrt); idempotent per thread. */
void kimi_thread_atexit_run(void);
/* Run any onexit tables that were not executed explicitly, newest first. */
int kimi_onexit_register(void *table, void *fn);
void kimi_ucrt_atexit_all(void);

/* Invalid-parameter handler installed by _set_invalid_parameter_handler. */
typedef void (KIMI_WINAPI *kimi_invalid_param_handler)(const uint16_t *expression,
                                                       const uint16_t *function,
                                                       const uint16_t *file,
                                                       unsigned line, uintptr_t reserved);
/* Pointer to the guest errno variable. */
int *kimi_guest_errno(void);

#endif /* KIMI_WIN32_INTERNAL_H */
