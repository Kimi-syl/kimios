//
//  KimiISH.h
//  KimiOS
//
//  Headless iSH embedding: boots an Alpine fakefs guest and executes commands
//  through the emulated Linux ARM64 userland. Backs SYS_LINUX_RUN / SYS_RUN_PATH
//  and SYS_PROC on iOS (real Linux binaries, no fork/exec of guest ELF, no JIT).
//

#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

@interface KimiISH : NSObject

/// YES if this build was compiled with the iSH libraries available.
+ (BOOL)available;

/// Prepare the guest once (copy the bundled rootfs to a writable location and
/// boot the iSH kernel). Safe to call repeatedly. Returns YES on success.
+ (BOOL)prepare:(NSString *_Nullable *_Nullable)error;

/// Run a shell command (`/bin/sh -c <command>`) in the guest, synchronously.
/// Captures combined stdout+stderr into `out` (up to `capacity`). Returns the
/// guest exit status (>=0), or a negative error code on failure/timeout.
+ (int)runCommand:(NSString *)command
           output:(uint8_t *)out
         capacity:(size_t)capacity
           length:(size_t *)length
          timeout:(double)timeout;

@end

/// PTY-backed guest sessions used by SYS_PROC. `command` is passed to
/// /bin/sh -c; `cwd` should be a guest path such as /disk/home.
int kimi_pty_spawn(const char *command, const char *cwd, int rows, int cols,
                   uint64_t *slot);

/// PTY-backed guest session with explicit argv (no shell interpolation of user
/// prompts) and optional extra environment entries (`KEY=VALUE`).
int kimi_pty_spawn_argv(const char * _Nonnull const * _Nonnull argv, int argc,
                        const char * _Nullable cwd,
                        const char * _Nonnull const * _Nullable extra_env,
                        int extra_env_count, int rows, int cols,
                        uint64_t *slot);

long kimi_pty_read(uint64_t slot, void *buf, size_t cap);
long kimi_pty_write(uint64_t slot, const void *buf, size_t len);
int kimi_pty_resize(uint64_t slot, int rows, int cols);
/// 0 = running, >0 = exit code + 1, -1 = invalid slot.
int kimi_pty_status(uint64_t slot);
int kimi_pty_close(uint64_t slot);

/// Synchronise `/disk/alpine/root/` presence markers with the real binaries
/// installed inside the iSH fakefs rootfs.
void kimi_sync_guest_markers(void);

/// Create a symlink inside the iSH guest rootfs (e.g. `/usr/local/bin/claude`).
int kimi_ish_symlink(const char *target, const char *guest_path);

/// Extract a sanitized POSIX tar file located at `disk_tar_path` (guest path
/// under `/disk/...`) into `/` inside iSH so fakefs tracks permissions/links.
int kimi_ish_extract_tar(const char *disk_tar_path);

/// Create busybox applet links and verify all required command tools inside iSH.
int kimi_ish_finalize_tools(void);

NS_ASSUME_NONNULL_END
