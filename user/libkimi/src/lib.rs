//! libkimi: user-space syscall wrappers for KimiOS.
//!
//! Syscall ABI: `x8` = number, `x0..x3` = arguments, result in `x0`.
//! All pointers passed in arguments must refer to memory mapped in the
//! calling process.

#![no_std]

pub mod apk;
pub mod alpine;
pub mod dvm;
pub mod kimport;
pub mod kpkg;
pub mod kplugin;
pub mod shell;
pub mod zip;

#[cfg(target_os = "none")]
use core::arch::asm;

/// Library-OS host backend. When libkimi is compiled for a hosted target
/// (iOS / Linux / macOS) instead of bare metal, every syscall is routed to a
/// C-ABI dispatcher supplied by the embedding runtime rather than trapping to
/// EL1 via `svc #0`. The dispatcher implements the same syscall numbers using
/// host primitives (Metal/UIKit framebuffer, touches, mach time, sandboxed
/// filesystem, BSD sockets). The entire userland above this line is unchanged.
#[cfg(not(target_os = "none"))]
extern "C" {
    fn kimi_host_syscall(number: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64;
    fn kimi_host_cntpct() -> u64;
}

pub const SYS_WRITE: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_READ: u64 = 3;
pub const SYS_OPEN: u64 = 4;
pub const SYS_READ_FILE: u64 = 5;
pub const SYS_CLOSE: u64 = 6;
pub const SYS_EXEC: u64 = 7;
pub const SYS_LIST: u64 = 8;
pub const SYS_SPAWN: u64 = 9;
pub const SYS_WAIT: u64 = 10;
pub const SYS_GETPID: u64 = 11;
pub const SYS_STATS: u64 = 12;
pub const SYS_CREATE: u64 = 13;
pub const SYS_WRITE_FILE: u64 = 14;
pub const SYS_DISKINFO: u64 = 15;
pub const SYS_FB_INFO: u64 = 16;
pub const SYS_FB_FILL: u64 = 17;
pub const SYS_UNLINK: u64 = 18;
pub const SYS_FREEBLOCKS: u64 = 19;
pub const SYS_UPTIME: u64 = 20;
pub const SYS_SLEEP: u64 = 21;
pub const SYS_BRK: u64 = 22;
pub const SYS_PS: u64 = 23;
pub const SYS_KILL: u64 = 24;
pub const SYS_RENAME: u64 = 25;
pub const SYS_RTC: u64 = 26;
pub const SYS_STAT: u64 = 27;
pub const SYS_LISTDIR: u64 = 28;
pub const SYS_MKDIR: u64 = 29;
pub const SYS_RMDIR: u64 = 30;
pub const SYS_FB_MAP: u64 = 31;
pub const SYS_INPUT_POLL: u64 = 32;
pub const SYS_INPUT_WAIT: u64 = 33;
pub const SYS_NET: u64 = 34;
pub const SYS_SPAWN_ARGS: u64 = 35;
pub const SYS_FB_BACK: u64 = 36;
pub const SYS_FB_PRESENT: u64 = 37;
pub const SYS_GFX_BENCH: u64 = 38;
pub const SYS_INSTR_MAP: u64 = 39;
pub const SYS_SYMLINK: u64 = 40;
pub const SYS_LINUX_RUN: u64 = 41;
pub const SYS_FETCH_URL: u64 = 42;
pub const SYS_LOCAL_TIME: u64 = 43;
pub const SYS_LOCATION: u64 = 44;
pub const SYS_OPEN_URL: u64 = 45;
pub const SYS_AUDIO: u64 = 46;
pub const SYS_IMPORT_FILE: u64 = 47;

/// Latency-mailbox slot indices (shared with the kernel `instr` module and the
/// Android shared-memory reader).
pub const IBOX_MAGIC: usize = 0;
pub const IBOX_SEQ: usize = 1;
pub const IBOX_CNTFRQ: usize = 2;
pub const IBOX_HB: usize = 3;
pub const IBOX_INPUT: usize = 4;
pub const IBOX_HANDLER: usize = 5;
pub const IBOX_DRAWN: usize = 6;
pub const IBOX_PRESENT: usize = 7;
pub const IBOX_RECT: usize = 8;
pub const IBOX_IVAL: usize = 9;
pub const IBOX_ACCUM: usize = 10;
pub const IBOX_ACK: usize = 11;
pub const IBOX_FRAME: usize = 12;

pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
/// Multi-touch: the second finger's position, and the finger count.
pub const ABS_MT_X: u16 = 0x35;
pub const ABS_MT_Y: u16 = 0x36;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_TOUCH: u16 = 0x14a;

pub const KEY_ESC: u16 = 1;
pub const KEY_ENTER: u16 = 28;
pub const KEY_SPACE: u16 = 57;
pub const KEY_UP: u16 = 103;

#[derive(Clone, Copy)]
pub struct InputEvent {
    pub kind: u16,
    pub code: u16,
    pub value: u32,
}

fn unpack(raw: u64) -> InputEvent {
    InputEvent {
        kind: (raw >> 48) as u16,
        code: ((raw >> 32) & 0xffff) as u16,
        value: raw as u32,
    }
}

/// Non-blocking event fetch; `None` when the queue is empty.
pub fn input_poll() -> Option<InputEvent> {
    let raw = syscall3(SYS_INPUT_POLL, 0, 0, 0);
    (raw != ERROR).then(|| unpack(raw))
}

/// Block until an input event is available.
pub fn input_wait() -> Option<InputEvent> {
    let raw = syscall3(SYS_INPUT_WAIT, 0, 0, 0);
    (raw != ERROR).then(|| unpack(raw))
}

pub const STDIN: u64 = 0;
pub const STDOUT: u64 = 1;

const ERROR: u64 = u64::MAX;

#[cfg(target_os = "none")]
#[inline(always)]
fn syscall3(number: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    let result;
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arg0 => result,
            in("x1") arg1,
            in("x2") arg2,
        );
    }
    result
}

#[cfg(not(target_os = "none"))]
#[inline(always)]
fn syscall3(number: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    unsafe { kimi_host_syscall(number, arg0, arg1, arg2, 0, 0) }
}

#[cfg(target_os = "none")]
#[inline(always)]
fn syscall4(number: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    let result;
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arg0 => result,
            in("x1") arg1,
            in("x2") arg2,
            in("x3") arg3,
        );
    }
    result
}

#[cfg(not(target_os = "none"))]
#[inline(always)]
fn syscall4(number: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    unsafe { kimi_host_syscall(number, arg0, arg1, arg2, arg3, 0) }
}

#[cfg(target_os = "none")]
#[inline(always)]
fn syscall5(number: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64, arg4: u64) -> u64 {
    let result;
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arg0 => result,
            in("x1") arg1,
            in("x2") arg2,
            in("x3") arg3,
            in("x4") arg4,
        );
    }
    result
}

#[cfg(not(target_os = "none"))]
#[inline(always)]
fn syscall5(number: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64, arg4: u64) -> u64 {
    unsafe { kimi_host_syscall(number, arg0, arg1, arg2, arg3, arg4) }
}

pub fn write(fd: u64, buffer: &[u8]) -> u64 {
    syscall3(SYS_WRITE, fd, buffer.as_ptr() as u64, buffer.len() as u64)
}

pub fn print(text: &str) {
    print_bytes(text.as_bytes());
}

pub fn print_bytes(bytes: &[u8]) {
    if CAP_ACTIVE.load(core::sync::atomic::Ordering::SeqCst) {
        capture_push(bytes);
    } else {
        write(STDOUT, bytes);
    }
}

/// Console capture: while active, `print*` output is appended to an internal
/// buffer instead of the console, so a GUI can run a command and display its
/// output itself. Single-threaded per process; not re-entrant.
const CAP_SIZE: usize = 8192;
static CAP_ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static mut CAP_LEN: usize = 0;
static mut CAP_BUF: [u8; CAP_SIZE] = [0; CAP_SIZE];

/// Start redirecting `print*` output into the capture buffer (clears it).
pub fn capture_begin() {
    unsafe {
        CAP_LEN = 0;
    }
    CAP_ACTIVE.store(true, core::sync::atomic::Ordering::SeqCst);
}

/// Stop redirecting; subsequent `print*` output goes to the console again.
pub fn capture_end() {
    CAP_ACTIVE.store(false, core::sync::atomic::Ordering::SeqCst);
}

/// Drain up to `out.len()` captured bytes, resetting the buffer. Returns the
/// number of bytes copied. Call repeatedly until it returns 0.
pub fn capture_take(out: &mut [u8]) -> usize {
    unsafe {
        let len = CAP_LEN;
        let n = len.min(out.len());
        core::ptr::copy_nonoverlapping(CAP_BUF.as_ptr(), out.as_mut_ptr(), n);
        CAP_LEN = 0;
        n
    }
}

fn capture_push(bytes: &[u8]) {
    unsafe {
        let len = CAP_LEN;
        let n = bytes.len().min(CAP_SIZE - len);
        let buf = core::ptr::addr_of_mut!(CAP_BUF) as *mut u8;
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.add(len), n);
        CAP_LEN = len + n;
    }
}

/// Read a line (or up to `buffer.len()` bytes) from stdin.
pub fn read_line(buffer: &mut [u8]) -> usize {
    let result = syscall3(
        SYS_READ,
        STDIN,
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
    );
    if result == ERROR {
        0
    } else {
        result as usize
    }
}

/// Open a RamFS path. Returns a handle on success.
pub fn open(path: &str) -> Option<u64> {
    let result = syscall3(
        SYS_OPEN,
        path.as_ptr() as u64,
        path.len() as u64,
        0,
    );
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

pub fn read_file(handle: u64, offset: usize, buffer: &mut [u8]) -> usize {
    let result = syscall4(
        SYS_READ_FILE,
        handle,
        offset as u64,
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
    );
    if result == ERROR {
        0
    } else {
        result as usize
    }
}

pub fn close(handle: u64) {
    syscall3(SYS_CLOSE, handle, 0, 0);
}

/// Replace the current program with the ELF at `path`.
/// Only returns if loading failed (`u64::MAX`).
pub fn exec(path: &str) -> u64 {
    syscall3(SYS_EXEC, path.as_ptr() as u64, path.len() as u64, 0)
}

/// Write NUL-separated file names into `buffer`, returns bytes written.
pub fn list(buffer: &mut [u8]) -> usize {
    let result = syscall3(
        SYS_LIST,
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
        0,
    );
    if result == ERROR {
        0
    } else {
        result as usize
    }
}

/// Create a child process from an ELF or PE at `path`.
pub fn spawn(path: &str) -> Option<u64> {
    let result = syscall3(
        SYS_SPAWN,
        path.as_ptr() as u64,
        path.len() as u64,
        0,
    );
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Create a child process with command-line arguments (Linux argv[1..]).
pub fn spawn_args(path: &str, args: &[&str]) -> Option<u64> {
    let mut blob = [0u8; 256];
    let mut n = 0usize;
    let mut count = 0u64;
    for a in args {
        if n + a.len() + 1 > blob.len() {
            break;
        }
        blob[n..n + a.len()].copy_from_slice(a.as_bytes());
        n += a.len();
        blob[n] = 0;
        n += 1;
        count += 1;
    }
    let result = syscall5(
        SYS_SPAWN_ARGS,
        path.as_ptr() as u64,
        path.len() as u64,
        blob.as_ptr() as u64,
        n as u64,
        count,
    );
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Wait for `pid` (0 = any child); returns its exit status.
pub fn wait(pid: u64) -> Option<u64> {
    let result = syscall3(SYS_WAIT, pid, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

pub fn getpid() -> u64 {
    syscall3(SYS_GETPID, 0, 0, 0)
}

/// Create or truncate `/disk/<name>`; returns a descriptor.
pub fn create(path: &str) -> Option<u64> {
    let result = syscall3(
        SYS_CREATE,
        path.as_ptr() as u64,
        path.len() as u64,
        0,
    );
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

pub fn write_file(handle: u64, offset: usize, data: &[u8]) -> usize {
    let result = syscall4(
        SYS_WRITE_FILE,
        handle,
        offset as u64,
        data.as_ptr() as u64,
        data.len() as u64,
    );
    if result == ERROR {
        0
    } else {
        result as usize
    }
}

/// Packed `(total_sectors << 32) | file_count`; `None` without a disk.
pub fn diskinfo() -> Option<u64> {
    let result = syscall3(SYS_DISKINFO, 0, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Milliseconds since boot.
pub fn uptime_ms() -> u64 {
    syscall3(SYS_UPTIME, 0, 0, 0)
}

/// Bring up networking (DHCP) and print status. Returns 0 if configured.
pub fn net_status(timeout_ms: u64) -> u64 {
    syscall5(SYS_NET, 0, timeout_ms, 0, 0, 0)
}

/// Resolve a hostname to a big-endian IPv4 address.
pub fn net_resolve(name: &str) -> Option<u32> {
    let mut out = [0u8; 4];
    let result = syscall5(
        SYS_NET, 1,
        name.as_ptr() as u64, name.len() as u64,
        out.as_mut_ptr() as u64, 5000,
    );
    if result == ERROR { None } else { Some(u32::from_be_bytes(out)) }
}

/// Open a TCP connection; returns a slot index.
pub fn net_tcp_connect(ip: u32, port: u16, timeout_ms: u64) -> Option<u64> {
    let result = syscall5(SYS_NET, 2, ip as u64, port as u64, timeout_ms, 0);
    if result == ERROR { None } else { Some(result) }
}

pub fn net_tcp_send(slot: u64, data: &[u8]) -> usize {
    syscall5(SYS_NET, 3, slot, data.as_ptr() as u64, data.len() as u64, 0) as usize
}

pub fn net_tcp_recv(slot: u64, buffer: &mut [u8], timeout_ms: u64) -> usize {
    syscall5(SYS_NET, 4, slot, buffer.as_mut_ptr() as u64, buffer.len() as u64, timeout_ms) as usize
}

pub fn net_tcp_close(slot: u64) {
    syscall5(SYS_NET, 5, slot, 0, 0, 0);
}

/// Sleep for at least `ms` milliseconds (other processes keep running).
pub fn sleep_ms(ms: u64) {
    syscall3(SYS_SLEEP, ms, 0, 0);
}

/// Remove a `/disk/...` file.
pub fn unlink(path: &str) -> bool {
    syscall3(SYS_UNLINK, path.as_ptr() as u64, path.len() as u64, 0) == 0
}

/// Free data blocks, or `None` without a mounted disk.
pub fn free_blocks() -> Option<u64> {
    let result = syscall3(SYS_FREEBLOCKS, 0, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Fill `out` with `[pid, parent, state, exit_status]` records; returns the
/// number of processes written.
pub fn ps(out: &mut [u64]) -> usize {
    let result = syscall3(SYS_PS, out.as_mut_ptr() as u64, out.len() as u64, 0);
    if result == ERROR {
        0
    } else {
        result as usize
    }
}

/// Terminate `pid`; returns true when it was marked a zombie.
pub fn kill(pid: u64) -> bool {
    syscall3(SYS_KILL, pid, 0, 0) == 0
}

/// Rename a `/disk/...` file.
pub fn rename(old: &str, new: &str) -> bool {
    syscall4(
        SYS_RENAME,
        old.as_ptr() as u64,
        old.len() as u64,
        new.as_ptr() as u64,
        new.len() as u64,
    ) == 0
}

/// List a `/disk/...` directory into `buffer` (NUL-separated, dirs end in
/// `/`). Returns the number of bytes written.
pub fn listdir(path: &str, buffer: &mut [u8]) -> Option<usize> {
    let result = syscall4(
        SYS_LISTDIR,
        path.as_ptr() as u64,
        path.len() as u64,
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
    );
    if result == ERROR {
        None
    } else {
        Some(result as usize)
    }
}

/// Create a `/disk/...` directory.
pub fn mkdir(path: &str) -> bool {
    syscall3(SYS_MKDIR, path.as_ptr() as u64, path.len() as u64, 0) == 0
}

/// Remove an empty `/disk/...` directory.
pub fn rmdir(path: &str) -> bool {
    syscall3(SYS_RMDIR, path.as_ptr() as u64, path.len() as u64, 0) == 0
}

/// Create a symlink `link -> target` (host FS only; bare-metal KimiFS has no
/// symlink inode type and returns ERROR). `target` is stored verbatim.
pub fn symlink(target: &str, link: &str) -> bool {
    syscall4(
        SYS_SYMLINK,
        target.as_ptr() as u64,
        target.len() as u64,
        link.as_ptr() as u64,
        link.len() as u64,
    ) == 0
}

/// Request/response block for SYS_LINUX_RUN (host-native Alpine guest execution).
#[repr(C)]
pub struct LinuxRunReq {
    pub bin_ptr: u64,
    pub bin_len: u64,
    pub arg_ptr: u64,
    pub arg_len: u64,
    pub out_ptr: u64,
    pub out_cap: u64,
    pub out_len: u64,
    pub code: u64,
}

/// Run an Alpine sysroot binary natively on the host kernel (libOS only).
/// `bin` is a sysroot-relative path ("usr/bin/node") or a bare name ("node",
/// resolved under usr/bin). `arg` is the code/script payload. Captured stdout
/// is written to `out`; returns `(exit_code, out_len)`. Bare metal: ERROR.
pub fn linux_run(bin: &str, arg: &str, out: &mut [u8]) -> Option<(u64, usize)> {
    let mut req = LinuxRunReq {
        bin_ptr: bin.as_ptr() as u64,
        bin_len: bin.len() as u64,
        arg_ptr: arg.as_ptr() as u64,
        arg_len: arg.len() as u64,
        out_ptr: out.as_mut_ptr() as u64,
        out_cap: out.len() as u64,
        out_len: 0,
        code: 0,
    };
    let r = syscall3(SYS_LINUX_RUN, &mut req as *mut _ as u64, 0, 0);
    if r == ERROR {
        None
    } else {
        Some((req.code, req.out_len as usize))
    }
}

/// Request block for SYS_WIN32_RUN (run a Windows PE32+ image natively).
#[repr(C)]
pub struct Win32RunReq {
    pub exe_ptr: u64,
    pub exe_len: u64,
    pub args_ptr: u64,
    pub args_len: u64,
    pub out_ptr: u64,
    pub out_len: u64,
    pub code: u64,
}

/// Run a Windows PE32+ executable with the built-in kernel32/msvcrt layer.
///
/// `exe` is a `/disk/...` path (or a sysroot-relative name), `args` is a
/// Windows-style command line fragment and `out_file` is a `/disk/...` file
/// that receives the guest's combined stdout/stderr. Returns the guest exit
/// code, a negative shim error code on a loader failure, or None where the
/// host has no Win32 layer (bare metal).
pub fn win32_run(exe: &str, args: &str, out_file: &str) -> Option<i64> {
    let mut req = Win32RunReq {
        exe_ptr: exe.as_ptr() as u64,
        exe_len: exe.len() as u64,
        args_ptr: args.as_ptr() as u64,
        args_len: args.len() as u64,
        out_ptr: out_file.as_ptr() as u64,
        out_len: out_file.len() as u64,
        code: 0,
    };
    let r = syscall3(SYS_WIN32_RUN, &mut req as *mut _ as u64, 0, 0);
    if r == ERROR {
        None
    } else {
        Some(req.code as i64)
    }
}

/// High-level URL fetch (libOS host): GET `url` (HTTP or HTTPS) and write the
/// response body to the `/disk/...` file `dest`. Returns bytes written, or None
/// if the host cannot fetch (bare metal falls back to raw-socket HTTP). This is
/// how kpkg reaches HTTPS repos (e.g. GitHub raw) without a TLS stack in the
/// userland.
pub fn fetch_url(url: &str, dest: &str) -> Option<u64> {
    let r = syscall4(
        SYS_FETCH_URL,
        url.as_ptr() as u64,
        url.len() as u64,
        dest.as_ptr() as u64,
        dest.len() as u64,
    );
    if r == ERROR { None } else { Some(r) }
}

/// Start an async HTTP(S) GET to a `/disk/...` file (progress via
/// `fetch_progress`). Non-blocking; returns true on accept.
pub fn fetch_async(url: &str, dest: &str) -> bool {
    syscall4(
        SYS_FETCH_ASYNC,
        url.as_ptr() as u64,
        url.len() as u64,
        dest.as_ptr() as u64,
        dest.len() as u64,
    ) != ERROR
}

/// `[done, total, state]` for the async fetch (state: 0 idle,1 run,2 done,3 err).
pub fn fetch_progress(out: &mut [u64; 3]) -> bool {
    fetch_progress_slot(0, out)
}

/// `[done, total, state]` for one parallel async fetch slot (0..=3).
pub fn fetch_progress_slot(slot: u64, out: &mut [u64; 3]) -> bool {
    syscall3(SYS_FETCH_PROGRESS_SLOT, out.as_mut_ptr() as u64, slot, 0) != ERROR
}

/// Async HTTP(S) GET with a `Cookie` request header and a response-header
/// capture file. `hdrs_out` (a `/disk/...` path, or "" for none) receives
/// `STATUS <code>` plus every response header, which is how the browser keeps
/// a cookie jar for pages it navigated to.
pub fn fetch_async_ex(url: &str, dest: &str, cookie: &str, hdrs_out: &str) -> bool {
    fetch_async_slot(url, dest, cookie, hdrs_out, 0)
}

/// Async HTTP(S) GET into one of the parallel download slots (0..=3). Each
/// slot has its own destination file and progress triple, so several images
/// can be in flight at once. Same cookie/header-capture semantics as
/// `fetch_async_ex`.
pub fn fetch_async_slot(url: &str, dest: &str, cookie: &str, hdrs_out: &str, slot: u64) -> bool {
    fetch_async_slot_h(url, dest, cookie, hdrs_out, "", slot)
}

/// Async HTTP(S) GET with an extra request-header file. `req_hdrs` is a
/// `/disk/...` path holding up to eight `Name: value` lines; the host forwards
/// only its own whitelist of safe headers (`Content-Type`, `Accept`,
/// `Accept-Language`, `Authorization`, `X-Requested-With`, `Cache-Control`),
/// and only on the first hop. An empty string means "no extra headers".
pub fn fetch_async_slot_h(
    url: &str,
    dest: &str,
    cookie: &str,
    hdrs_out: &str,
    req_hdrs: &str,
    slot: u64,
) -> bool {
    #[repr(C)]
    struct Req {
        up: u64, ul: u64,
        dp: u64, dl: u64,
        cp: u64, cl: u64,
        hp: u64, hl: u64,
        slot: u64,
        rp: u64, rl: u64,
    }
    let req = Req {
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        cp: cookie.as_ptr() as u64, cl: cookie.len() as u64,
        hp: hdrs_out.as_ptr() as u64, hl: hdrs_out.len() as u64,
        slot,
        rp: req_hdrs.as_ptr() as u64, rl: req_hdrs.len() as u64,
    };
    syscall3(SYS_FETCH_ASYNC_SLOT, &req as *const _ as u64, 0, 0) != ERROR
}

/// Async HTTP(S) POST into one of the parallel download slots. `body` is UTF-8
/// text (form or JSON); `ctype` defaults to `application/x-www-form-urlencoded`
/// on the host when empty. Progress and the response-header capture work
/// exactly like `fetch_async_slot`, so the caller polls the same slot triple.
pub fn fetch_async_post_slot(
    url: &str,
    dest: &str,
    body: &str,
    ctype: &str,
    cookie: &str,
    hdrs_out: &str,
    slot: u64,
) -> bool {
    fetch_async_post_slot_h(url, dest, body, ctype, cookie, hdrs_out, "", slot)
}

/// Async HTTP(S) POST with an extra request-header file (see
/// `fetch_async_slot_h`). `Content-Type` travels as `ctype`; putting it in the
/// header file as well is harmless because the host does not duplicate it.
pub fn fetch_async_post_slot_h(
    url: &str,
    dest: &str,
    body: &str,
    ctype: &str,
    cookie: &str,
    hdrs_out: &str,
    req_hdrs: &str,
    slot: u64,
) -> bool {
    #[repr(C)]
    struct Req {
        up: u64, ul: u64,
        dp: u64, dl: u64,
        bp: u64, bl: u64,
        tp: u64, tl: u64,
        cp: u64, cl: u64,
        hp: u64, hl: u64,
        slot: u64,
        rp: u64, rl: u64,
    }
    let req = Req {
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        bp: body.as_ptr() as u64, bl: body.len() as u64,
        tp: ctype.as_ptr() as u64, tl: ctype.len() as u64,
        cp: cookie.as_ptr() as u64, cl: cookie.len() as u64,
        hp: hdrs_out.as_ptr() as u64, hl: hdrs_out.len() as u64,
        slot,
        rp: req_hdrs.as_ptr() as u64, rl: req_hdrs.len() as u64,
    };
    syscall3(SYS_FETCH_ASYNC_POST, &req as *const _ as u64, 0, 0) != ERROR
}

/// Authenticated HTTPS GET of `url` -> `/disk/...` dest with a Bearer token.
/// Returns bytes written or None. Host-only (Java does the TLS + header).
pub fn fetch_auth(url: &str, dest: &str, key: &str) -> Option<u64> {
    #[repr(C)]
    struct Req {
        up: u64, ul: u64, dp: u64, dl: u64, kp: u64, kl: u64,
    }
    let req = Req {
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        kp: key.as_ptr() as u64, kl: key.len() as u64,
    };
    let r = syscall3(SYS_FETCH_AUTH, &req as *const _ as u64, 0, 0);
    if r == ERROR { None } else { Some(r) }
}

/// GET `url` -> `/disk/...` dest, adding one request header (`name: value`).
///
/// Needed by APIs that require a custom header, e.g. VRoid Hub's mandatory
/// `X-Api-Version`. Returns bytes written, or None. Host-only.
pub fn fetch_hdr(url: &str, dest: &str, name: &str, value: &str) -> Option<u64> {
    #[repr(C)]
    struct Req {
        up: u64, ul: u64,
        dp: u64, dl: u64,
        np: u64, nl: u64,
        vp: u64, vl: u64,
    }
    let req = Req {
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        np: name.as_ptr() as u64, nl: name.len() as u64,
        vp: value.as_ptr() as u64, vl: value.len() as u64,
    };
    let r = syscall3(SYS_FETCH_HDR, &req as *const _ as u64, 0, 0);
    if r == ERROR { None } else { Some(r) }
}

/// POST `body` to `url`, writing the response to `/disk/...` dest.
///
/// `content_type` defaults to `application/x-www-form-urlencoded` when empty,
/// which is what an OAuth token endpoint expects. `name`/`value` add one extra
/// request header (empty name = none). Returns bytes written, or None.
///
/// On a non-2xx status the response body is still written to `dest` so the
/// caller can read the server's error JSON, but this returns None so the
/// failure cannot be mistaken for success. Host-only.
pub fn fetch_post(
    url: &str,
    dest: &str,
    body: &str,
    content_type: &str,
    name: &str,
    value: &str,
) -> Option<u64> {
    #[repr(C)]
    struct Req {
        up: u64, ul: u64,
        dp: u64, dl: u64,
        bp: u64, bl: u64,
        cp: u64, cl: u64,
        np: u64, nl: u64,
        vp: u64, vl: u64,
    }
    let req = Req {
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        bp: body.as_ptr() as u64, bl: body.len() as u64,
        cp: content_type.as_ptr() as u64, cl: content_type.len() as u64,
        np: name.as_ptr() as u64, nl: name.len() as u64,
        vp: value.as_ptr() as u64, vl: value.len() as u64,
    };
    let r = syscall3(SYS_FETCH_POST, &req as *const _ as u64, 0, 0);
    if r == ERROR { None } else { Some(r) }
}

/// General HTTP(S) request used by the VRoid Hub license flow.
///
/// `method` is `GET`, `POST` or `DELETE`; `body` is only meaningful for POST.
/// Up to four `(name, value)` request headers may be supplied — the license
/// POST needs `Authorization`, `X-Api-Version` **and** `Content-Type` at once,
/// which the single-header `fetch_hdr`/`fetch_post` helpers cannot express.
///
/// `follow=false` is mandatory when fetching a presigned redirect: the bearer
/// token must never be forwarded to the CDN. When `headers_out` names a
/// `/disk/...` path, the response status and headers (notably `Location`) are
/// written there as `STATUS <code>\n` followed by `Name: value\n` lines — even
/// for non-2xx replies, which is the only way to see a 302.
///
/// Returns bytes written on 2xx, None otherwise. Host-only.
pub fn fetch_ex(
    method: &str,
    url: &str,
    dest: &str,
    body: &str,
    headers: &[(&str, &str)],
    follow: bool,
    headers_out: &str,
) -> Option<u64> {
    let mut n = [0u64; 4];
    let mut v = [0u64; 4];
    let mut nl = [0u64; 4];
    let mut vl = [0u64; 4];
    for (i, (name, value)) in headers.iter().take(4).enumerate() {
        if name.is_empty() { continue; }
        n[i] = name.as_ptr() as u64; nl[i] = name.len() as u64;
        v[i] = value.as_ptr() as u64; vl[i] = value.len() as u64;
    }
    #[repr(C)]
    struct Req {
        mp: u64, ml: u64,
        up: u64, ul: u64,
        dp: u64, dl: u64,
        bp: u64, bl: u64,
        n0p: u64, n0l: u64, v0p: u64, v0l: u64,
        n1p: u64, n1l: u64, v1p: u64, v1l: u64,
        n2p: u64, n2l: u64, v2p: u64, v2l: u64,
        n3p: u64, n3l: u64, v3p: u64, v3l: u64,
        follow: u64,
        hp: u64, hl: u64,
    }
    let req = Req {
        mp: method.as_ptr() as u64, ml: method.len() as u64,
        up: url.as_ptr() as u64, ul: url.len() as u64,
        dp: dest.as_ptr() as u64, dl: dest.len() as u64,
        bp: body.as_ptr() as u64, bl: body.len() as u64,
        n0p: n[0], n0l: nl[0], v0p: v[0], v0l: vl[0],
        n1p: n[1], n1l: nl[1], v1p: v[1], v1l: vl[1],
        n2p: n[2], n2l: nl[2], v2p: v[2], v2l: vl[2],
        n3p: n[3], n3l: nl[3], v3p: v[3], v3l: vl[3],
        follow: if follow { 1 } else { 0 },
        hp: headers_out.as_ptr() as u64, hl: headers_out.len() as u64,
    };
    let r = syscall3(SYS_FETCH_EX, &req as *const _ as u64, 0, 0);
    if r == ERROR { None } else { Some(r) }
}

/// Local device time: `[epoch, year, month, day, hour, minute, second,
/// weekday (0=Sunday), tz_offset_minutes]`. Host-only (None on bare metal).
pub fn local_time() -> Option<[u64; 9]> {
    let mut f = [0u64; 9];
    if syscall3(SYS_LOCAL_TIME, f.as_mut_ptr() as u64, 0, 0) == ERROR { None } else { Some(f) }
}

/// Device location: `[lat_f64_bits, lon_f64_bits, accuracy_meters, has_fix]`.
/// Decode lat/lon with `f64::from_bits`. Host-only.
pub fn location() -> Option<[u64; 4]> {
    let mut f = [0u64; 4];
    if syscall3(SYS_LOCATION, f.as_mut_ptr() as u64, 0, 0) == ERROR { None } else { Some(f) }
}

/// Open `url` in the platform WebView (real browser / search / map). Host-only.
pub fn open_url(url: &str) -> bool {
    syscall3(SYS_OPEN_URL, url.as_ptr() as u64, url.len() as u64, 0) == 0
}

/// Play the audio file at `path` (platform MediaPlayer). Host-only.
pub fn audio_play(path: &str) -> bool {
    syscall4(SYS_AUDIO, path.as_ptr() as u64, path.len() as u64, 0, 0) == 0
}
pub fn audio_pause() -> bool { syscall3(SYS_AUDIO, 0, 0, 1) == 0 }
pub fn audio_stop() -> bool { syscall3(SYS_AUDIO, 0, 0, 2) == 0 }
pub fn audio_resume() -> bool { syscall3(SYS_AUDIO, 0, 0, 3) == 0 }
/// Audio status: `[position_ms, duration_ms, is_playing]`. Host-only.
pub fn audio_query() -> Option<[u64; 3]> {
    let mut f = [0u64; 3];
    if syscall4(SYS_AUDIO, f.as_mut_ptr() as u64, 0, 4, 0) == ERROR { None } else { Some(f) }
}

/// Launch the platform file picker to import a file into the `/disk/...` dir
/// `dir`. Returns true if the picker was launched (the copy completes async;
/// refresh the listing afterwards). Host-only.
pub fn import_file(dir: &str) -> bool {
    syscall3(SYS_IMPORT_FILE, dir.as_ptr() as u64, dir.len() as u64, 0) == 0
}

/// Theme picker extension. 1 selects a ZIP, 2 exports /disk/themes/KimiOS.zip,
/// 3 polls. No arbitrary guest-supplied path is shared with the host.
pub fn theme_picker(action: u64) -> Option<u64> {
    let r = syscall3(SYS_IMPORT_FILE, 0, 0, action);
    if r == ERROR { None } else { Some(r) }
}

/// Embedded browser (SYS_WEB=48, multiplexed sub-op in a0). The host renders a
/// WebView offscreen into an RGBA buffer that KimiOS blits into its own
/// framebuffer content rect — KimiOS keeps the chrome. Host-only.
pub const SYS_WEB: u64 = 48;
/// Create the offscreen WebView at device-pixel content size w×h.
pub fn web_init(w: u32, h: u32) -> bool { syscall4(SYS_WEB, 0, w as u64, h as u64, 0) == 0 }
/// Pointer to the RGBA pixel buffer (w*h*4 bytes), like fb_back.
pub fn web_buf() -> Option<*mut u8> {
    let p = syscall3(SYS_WEB, 1, 0, 0);
    if p == ERROR || p == 0 { None } else { Some(p as *mut u8) }
}
/// Pull a rendered frame; returns a sequence number (even = stable frame,
/// odd = writing). `force` requests a redraw even if not dirty (JS animation).
pub fn web_render(force: bool) -> u64 { syscall3(SYS_WEB, 2, force as u64, 0) }
/// Forward a touch (view-local device px) to the WebView. action: 0=down,1=up,2=move,3=cancel.
pub fn web_touch(x: u32, y: u32, action: u32) -> bool {
    syscall5(SYS_WEB, 3, x as u64, y as u64, action as u64, 0) == 0
}
pub fn web_load(url: &str) -> bool { syscall4(SYS_WEB, 4, url.as_ptr() as u64, url.len() as u64, 0) == 0 }
pub fn web_back() -> bool { syscall3(SYS_WEB, 5, 0, 0) == 0 }
pub fn web_forward() -> bool { syscall3(SYS_WEB, 6, 0, 0) == 0 }
pub fn web_reload() -> bool { syscall3(SYS_WEB, 7, 0, 0) == 0 }
/// Current URL into buf; returns length.
pub fn web_url(buf: &mut [u8]) -> usize {
    let n = syscall4(SYS_WEB, 8, buf.as_mut_ptr() as u64, buf.len() as u64, 0);
    if n == ERROR { 0 } else { n as usize }
}
/// Page title into buf; returns length.
pub fn web_title(buf: &mut [u8]) -> usize {
    let n = syscall4(SYS_WEB, 9, buf.as_mut_ptr() as u64, buf.len() as u64, 0);
    if n == ERROR { 0 } else { n as usize }
}
pub fn web_can_back() -> bool { syscall3(SYS_WEB, 10, 0, 0) == 1 }
pub fn web_can_forward() -> bool { syscall3(SYS_WEB, 11, 0, 0) == 1 }
pub fn web_viewport(w: u32, h: u32) -> bool { syscall4(SYS_WEB, 12, w as u64, h as u64, 0) == 0 }
pub fn web_pause() -> bool { syscall3(SYS_WEB, 13, 0, 0) == 0 }
pub fn web_resume() -> bool { syscall3(SYS_WEB, 14, 0, 0) == 0 }

/// System monitor (P2). Host-only real stats from /proc + statvfs.
pub const SYS_SYSINFO: u64 = 49;
/// Apply a 0..100 brightness to the current window (SYS_SET_WINDOW_BRIGHTNESS).
/// Backed by Java `KimiBridge.nativeSetWindowBrightness` -> Window.setAttributes.
pub const SYS_SET_WINDOW_BRIGHTNESS: u64 = 69;
/// Query the active Wi-Fi transport, or ask the mobile host for its radio panel.
pub const SYS_DEVICE_CONNECTIONS: u64 = 70;
pub const SYS_PROCLIST: u64 = 50;
pub const SYS_RUN_PATH: u64 = 51;
pub const SYS_COPY: u64 = 52;
pub const SYS_PLUGIN_API: u64 = 53;
pub const SYS_PLUGIN_RUN: u64 = 54;
pub const SYS_PLUGIN_RUN_OUT: u64 = 55;
pub const SYS_PROC: u64 = 56;
pub const SYS_FETCH_ASYNC: u64 = 57;
pub const SYS_FETCH_PROGRESS: u64 = 58;
pub const SYS_FETCH_AUTH: u64 = 59;
pub const SYS_UI_READ: u64 = 60;
/// GET a URL to a file with one extra request header (name, value).
pub const SYS_FETCH_HDR: u64 = 61;
/// POST a form body to a URL with one extra request header (name, value).
pub const SYS_FETCH_POST: u64 = 62;
/// General-purpose HTTP(S) request with up to four headers, a method, and
/// optional redirect following (used by the VRoid Hub license flow).
pub const SYS_FETCH_EX: u64 = 63;
pub const SYS_WIN32_RUN: u64 = 64;
/// Async GET with a cookie header and response-header capture. Host-only.
pub const SYS_FETCH_ASYNC_EX: u64 = 65;
/// Same request plus a download slot index; lets several fetches overlap.
pub const SYS_FETCH_ASYNC_SLOT: u64 = 66;
/// Progress triple for one download slot (arg1 = slot).
pub const SYS_FETCH_PROGRESS_SLOT: u64 = 67;
/// Async POST into a download slot: `fetch(url, {method:"POST", body})`.
pub const SYS_FETCH_ASYNC_POST: u64 = 68;

/// Instant UI-element snapshot from the host accessibility layer (Android
/// AccessibilityService). Writes a text snapshot into `out`; returns the byte
/// count, or None when unavailable (service disabled / non-Android host).
pub fn ui_read(out: &mut [u8]) -> Option<usize> {
    let n = syscall3(SYS_UI_READ, out.as_mut_ptr() as u64, out.len() as u64, 0);
    if n == ERROR { None } else { Some(n as usize) }
}

/// `[cpu_pct_x10, ram_total_kb, ram_used_kb, storage_total_kb, storage_used_kb,
/// uptime_s, proc_count, battery_pct, battery_charging, battery_block]`.
///
/// `battery_block` packs the battery/ETA state so a missing battery never
/// reads as 0 %: `bit0` = a battery is reported, `bits 8..15` = level 0..100,
/// `bit16` = charging, `bits 32..47` = rough minutes to empty (0 = unknown,
/// only meaningful while discharging).
pub fn sysinfo() -> Option<[u64; 10]> {
    let mut f = [0u64; 10];
    if syscall3(SYS_SYSINFO, f.as_mut_ptr() as u64, 0, 0) == ERROR { None } else { Some(f) }
}

/// Battery level percent (0..100), or `None` when the platform does not
/// report one. Prefer this over `sysinfo()[7]`, which cannot distinguish an
/// absent battery from a real 0 %.
pub fn battery_level() -> Option<u8> {
    let f = sysinfo()?;
    if f[9] & 1 == 0 { None } else { Some(((f[9] >> 8) & 0xff) as u8) }
}

/// `Some(true)` while charging, `Some(false)` while on battery, `None` when
/// the platform does not report a battery state.
pub fn charging() -> Option<bool> {
    let f = sysinfo()?;
    if f[9] & 1 == 0 { None } else { Some((f[9] >> 16) & 1 == 1) }
}

/// Rough minutes until empty, when discharging and the platform can estimate
/// it. `None` while charging, when the battery is absent, or when the estimate
/// is unknown.
pub fn battery_time_left_min() -> Option<u64> {
    let f = sysinfo()?;
    if f[9] & 1 == 0 || (f[9] >> 16) & 1 == 1 {
        return None;
    }
    let m = (f[9] >> 32) & 0xffff;
    if m == 0 { None } else { Some(m) }
}

/// `(total_kb, used_kb)` of the storage that holds `/disk`, or `None` when the
/// platform cannot stat it (the host harness can also force this).
pub fn storage_kb() -> Option<(u64, u64)> {
    let f = sysinfo()?;
    if f[3] == 0 { None } else { Some((f[3], f[4])) }
}

/// Free storage in KiB (`total - used`), or `None` like [`storage_kb`].
pub fn storage_free_kb() -> Option<u64> {
    match storage_kb() {
        Some((total, used)) => Some(total.saturating_sub(used)),
        None => None,
    }
}

/// `(total_kb, used_kb)` of physical RAM, or `None` when unknown.
pub fn ram_kb() -> Option<(u64, u64)> {
    let f = sysinfo()?;
    if f[1] == 0 { None } else { Some((f[1], f[2])) }
}

/// Apply a 0..100 brightness to the current window (the activity's window, not
/// the system setting; no WRITE_SETTINGS permission needed). Returns `true`
/// only when the platform confirmed it: the Java side posts to the UI thread
/// and reports 0 on failure, so a guest can tell "not applied" from "applied".
/// 0 maps to the darkest non-system value (0.01) so "0" never means "follow
/// the system".
pub fn set_window_brightness(percent: u8) -> bool {
    let v = if percent > 100 { 100 } else { percent };
    syscall3(SYS_SET_WINDOW_BRIGHTNESS, v as u64, 0, 0) == 1
}

pub fn follow_window_brightness() -> bool {
    syscall3(SYS_SET_WINDOW_BRIGHTNESS, 101, 0, 0) == 1
}

pub fn wifi_connected() -> Option<bool> {
    match syscall3(SYS_DEVICE_CONNECTIONS, 0, 0, 0) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn open_connection_settings(bluetooth: bool) -> bool {
    syscall3(SYS_DEVICE_CONNECTIONS, if bluetooth { 2 } else { 1 }, 0, 0) == 1
}

/// Process list: `out` holds N records of 8 u64 each:
/// `[pid, ppid, ram_kb, cpu_x10, state, name[0..8], name[8..16], name[16..24]]`
/// (name = 24 bytes NUL-padded in the last 3 u64; state 0=run,1=sleep,2=zombie).
/// Returns record count.
pub fn proclist(out: &mut [u64]) -> usize {
    let cap = (out.len() / 8) as u64;
    let n = syscall3(SYS_PROCLIST, out.as_mut_ptr() as u64, cap, 0);
    if n == ERROR { 0 } else { n as usize }
}

/// Run an executable at an absolute `/disk/...` path (Files "execute program").
/// `arg` is passed as a single argument string. Returns the exit code.
pub fn run_path(path: &str, arg: &str) -> Option<u64> {
    let r = syscall5(
        SYS_RUN_PATH,
        path.as_ptr() as u64, path.len() as u64,
        arg.as_ptr() as u64, arg.len() as u64, 0,
    );
    if r == ERROR { None } else { Some(r) }
}

/// Copy file `src` -> `dst` (both `/disk/...` paths).
pub fn copy_file(src: &str, dst: &str) -> bool {
    syscall5(
        SYS_COPY,
        src.as_ptr() as u64, src.len() as u64,
        dst.as_ptr() as u64, dst.len() as u64, 0,
    ) == 0
}

/// Start/query the localhost Plugin API server; returns its port (0 if unavailable).
pub fn plugin_api_port() -> u16 {
    let r = syscall3(SYS_PLUGIN_API, 0, 0, 0);
    if r == ERROR { 0 } else { r as u16 }
}

/// Run an installed plugin by id (host builds argv from the manifest runtime/entry
/// and injects KIMI_API_PORT/KIMI_PLUGIN_ID/KIMI_PLUGIN_DIR). Returns exit code.
pub fn plugin_run(id: &str) -> Option<u64> {
    let r = syscall3(SYS_PLUGIN_RUN, id.as_ptr() as u64, id.len() as u64, 0);
    if r == ERROR { None } else { Some(r) }
}

/// Run a plugin in the background (fork without waiting) — for services.
pub fn plugin_run_bg(id: &str) -> bool {
    syscall3(SYS_PLUGIN_RUN, id.as_ptr() as u64, id.len() as u64, 1) == 0
}

/// Run a plugin in the foreground and capture its stdout into `out`. Returns
/// `(exit_code, captured_len)`; None on failure or bare metal. This works for
/// every runtime (native / python / node), so console tools can show their
/// output in the UI.
pub fn plugin_run_out(id: &str, out: &mut [u8]) -> Option<(u64, usize)> {
    #[repr(C)]
    struct Req {
        id_ptr: u64, id_len: u64,
        out_ptr: u64, out_cap: u64,
        out_len: u64, code: u64,
    }
    let mut req = Req {
        id_ptr: id.as_ptr() as u64,
        id_len: id.len() as u64,
        out_ptr: out.as_mut_ptr() as u64,
        out_cap: out.len() as u64,
        out_len: 0,
        code: 0,
    };
    let r = syscall3(SYS_PLUGIN_RUN_OUT, &mut req as *mut _ as u64, 0, 0);
    if r == ERROR { None } else { Some((req.code, req.out_len as usize)) }
}

// ---- interactive PTY process sessions (SYS_PROC=56) -----------------------
// Host-only (bare metal returns None/ERROR). A session is a guest child with a
// real controlling terminal, so TUI apps (sh -i, top, vi, htop) work.

/// Spawn an interactive session. `bin` is sysroot-relative or a bare name;
/// `arg` is a tokenized argument string (empty + bin "sh" => interactive shell).
/// Whether the host has a working PTY/remote-terminal backend.
pub fn proc_supported() -> bool {
    syscall3(SYS_PROC, 7, 0, 0) == 1
}

/// Configure the Android guest runtime on a worker. Action 0 polls, 1 starts,
/// and 2 requests cancellation. Hosts without a guest return None.
pub fn guest_tools(action: u64) -> Option<u64> {
    let r = syscall3(SYS_PROC, 9, action, 0);
    if r == ERROR { None } else { Some(r) }
}

/// Returns a session slot id.
pub fn proc_spawn(bin: &str, arg: &str, rows: u64, cols: u64) -> Option<u64> {
    proc_spawn_agent(bin, arg, rows, cols, &[])
}

/// A session-only provider token travels separately from argv, only to this
/// process. Hosts without the scoped-key extension never receive a key.
pub fn proc_spawn_agent(bin: &str, arg: &str, rows: u64, cols: u64, key: &[u8]) -> Option<u64> {
    #[repr(C)]
    struct Req {
        bin_ptr: u64, bin_len: u64,
        arg_ptr: u64, arg_len: u64,
        rows: u64, cols: u64,
        key_ptr: u64, key_len: u64,
    }
    let req = Req {
        bin_ptr: bin.as_ptr() as u64, bin_len: bin.len() as u64,
        arg_ptr: arg.as_ptr() as u64, arg_len: arg.len() as u64,
        rows, cols, key_ptr: key.as_ptr() as u64, key_len: key.len() as u64,
    };
    let r = syscall3(SYS_PROC, if key.is_empty() { 0 } else { 8 }, &req as *const _ as u64, 0);
    if r == ERROR { None } else { Some(r) }
}

/// Non-blocking drain of the session's output into `buf`. Returns bytes read
/// (0 when nothing is available yet).
pub fn proc_read(slot: u64, buf: &mut [u8]) -> Option<usize> {
    let r = syscall4(SYS_PROC, 1, slot, buf.as_mut_ptr() as u64, buf.len() as u64);
    if r == ERROR { None } else { Some(r as usize) }
}

/// Write bytes to the session's stdin (keystrokes). Returns bytes written.
pub fn proc_write(slot: u64, data: &[u8]) -> Option<usize> {
    let r = syscall4(SYS_PROC, 2, slot, data.as_ptr() as u64, data.len() as u64);
    if r == ERROR { None } else { Some(r as usize) }
}

/// Send SIGHUP to the session's child (hang up the terminal).
pub fn proc_kill(slot: u64) -> bool {
    syscall3(SYS_PROC, 3, slot, 0) != ERROR
}

/// Resize the session's PTY (notifies the child via SIGWINCH).
pub fn proc_resize(slot: u64, rows: u64, cols: u64) -> bool {
    syscall4(SYS_PROC, 4, slot, rows, cols) != ERROR
}

/// Session status: `None` = invalid slot, `Some(None)` = still running,
/// `Some(Some(code))` = exited with `code`.
pub fn proc_status(slot: u64) -> Option<Option<u64>> {
    let r = syscall3(SYS_PROC, 5, slot, 0);
    if r == ERROR { None } else if r == 0 { Some(None) } else { Some(Some(r - 1)) }
}

/// Close + reap a session, freeing its slot.
pub fn proc_close(slot: u64) -> bool {
    syscall3(SYS_PROC, 6, slot, 0) != ERROR
}

/// File metadata: `(kind, size)` where kind 0 is RamFS and 1 is a disk file.
pub fn stat(path: &str) -> Option<(u64, u64)> {
    let mut fields = [0u64; 3];
    let result = syscall4(
        SYS_STAT,
        path.as_ptr() as u64,
        path.len() as u64,
        fields.as_mut_ptr() as u64,
        0,
    );
    if result == ERROR {
        None
    } else {
        Some((fields[0], fields[1]))
    }
}

static mut DEXFILE: [u8; 65536] = [0; 65536];

/// Load a DEX file from the filesystem and execute its `main` with the
/// mini-Dalvik VM. Output is retrieved with `dvm::take_output`.
pub fn dvm_run_file(path: &str) -> bool {
    let Some((_, size)) = stat(path) else {
        return false;
    };
    let Some(handle) = open(path) else {
        return false;
    };
    let want = (size as usize).min(65536);
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(DEXFILE) };
    let got = read_file(handle, 0, &mut buf[..want]);
    close(handle);
    if got < want {
        return false;
    }
    dvm::run(&buf[..got])
}

/// Read the UTC clock: `[epoch, year, month, day, hour, minute, second]`.
pub fn rtc() -> Option<[u64; 7]> {
    let mut fields = [0u64; 7];
    if syscall3(SYS_RTC, fields.as_mut_ptr() as u64, 0, 0) == ERROR {
        None
    } else {
        Some(fields)
    }
}

/// Map the framebuffer read/write at a fixed address and return it. The text
/// console stops drawing once a process takes over the display.
pub fn fb_map() -> Option<u64> {
    let result = syscall3(SYS_FB_MAP, 0, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Map the offscreen back buffer for double-buffered rendering. Render here,
/// then call `fb_present()` to publish the finished frame without tearing.
pub fn fb_back() -> Option<u64> {
    let result = syscall3(SYS_FB_BACK, 0, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Publish a rectangle of the back buffer to the display (dirty-rect copy).
pub fn fb_present(x0: u64, y0: u64, x1: u64, y1: u64) {
    syscall4(SYS_FB_PRESENT, x0, y0, x1, y1);
}

/// Map the latency-instrumentation mailbox; returns its user virtual address.
pub fn instr_map() -> Option<u64> {
    let result = syscall3(SYS_INSTR_MAP, 0, 0, 0);
    if result == ERROR {
        None
    } else {
        Some(result)
    }
}

/// Read the ARM generic counter (EL0-accessible), for fine-grained timestamps.
pub fn cntpct() -> u64 {
    #[cfg(target_os = "none")]
    {
        let v: u64;
        unsafe { core::arch::asm!("mrs {}, cntpct_el0", out(reg) v, options(nomem, nostack)) };
        v
    }
    #[cfg(not(target_os = "none"))]
    {
        unsafe { kimi_host_cntpct() }
    }
}

/// Run the display-path benchmark; results are printed to the console.
pub fn gfx_bench() {
    syscall3(SYS_GFX_BENCH, 0, 0, 0);
}

/// Current program break (one past the last heap byte).
pub fn brk() -> u64 {
    syscall3(SYS_BRK, 0, 0, 0)
}

/// Grow the heap to at least `address`; returns the new break.
pub fn sbrk(address: u64) -> u64 {
    syscall3(SYS_BRK, address, 0, 0)
}

/// Framebuffer geometry `(width, height, stride, format)`, if a display exists.
pub fn fb_info() -> Option<(u64, u64, u64, u64)> {
    let mut info = [0u64; 4];
    if syscall3(SYS_FB_INFO, info.as_mut_ptr() as u64, 0, 0) == ERROR {
        return None;
    }
    Some((info[0], info[1], info[2], info[3]))
}

/// Fill a rectangle with an `0x00RRGGBB` colour. Returns false without a display.
pub fn fb_fill(x: u64, y: u64, width: u64, height: u64, color: u32) -> bool {
    syscall5(SYS_FB_FILL, x, y, width, height, color as u64) == 0
}

/// Free physical frames (debug aid).
pub fn free_frames() -> u64 {
    syscall3(SYS_STATS, 0, 0, 0)
}

/// Print an unsigned decimal number.
pub fn print_u64(mut value: u64) {
    let mut buffer = [0u8; 20];
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    print_bytes(&buffer[index..]);
}

pub fn print_i64(value: i64) {
    if value < 0 {
        print("-");
    }
    print_u64(value.unsigned_abs());
}

pub fn exit(status: u64) -> ! {
    syscall3(SYS_EXIT, status, 0, 0);
    #[cfg(target_os = "none")]
    loop {
        unsafe { asm!("wfe") };
    }
    #[cfg(not(target_os = "none"))]
    loop {
        // The host dispatcher normally terminates this thread inside SYS_EXIT;
        // if it returns, park instead of executing the bare-metal `wfe`.
        syscall3(SYS_SLEEP, 1000, 0, 0);
    }
}

/// A minimal global allocator backed by `brk`.
///
/// Freed blocks are kept in a singly linked first-fit list; new memory is
/// carved from a bump pointer that grows the program break a page at a time.
/// Blocks are 16-byte aligned (larger alignments are served from the bump
/// path), which is enough for `alloc` collections and typical user code.
///
/// Processes are single-threaded and the kernel never preempts inside this
/// crate's bookkeeping, so no lock is needed: the free list is private to the
/// process's address space.
pub struct Heap;

const HEADER: usize = 16;
const ALIGN: usize = 16;

#[repr(C)]
struct Block {
    size: usize,
    next: *mut Block,
}

static mut FREE: *mut Block = core::ptr::null_mut();
static NEXT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static END: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// First address returned by `brk`, i.e. the low bound of the heap.
static HEAP_BASE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// True when `[address, address + size)` lies inside the heap we grew.
///
/// Free-list links live in-band, so a stale or corrupt link would otherwise be
/// followed into an arbitrary address. Every node is range-checked before use.
fn heap_range_ok(address: usize, size: usize) -> bool {
    let base = HEAP_BASE.load(core::sync::atomic::Ordering::Relaxed);
    let end = END.load(core::sync::atomic::Ordering::Relaxed);
    base != 0
        && end > base
        && address >= base
        && address
            .checked_add(size)
            .map_or(false, |last| last <= end)
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    value.checked_add(align - 1).map(|sum| sum & !(align - 1))
}

impl Heap {
    unsafe fn take_free(&self, size: usize) -> Option<*mut u8> {
        let mut previous: *mut Block = core::ptr::null_mut();
        let mut current = FREE;
        while !current.is_null() {
            // Reject a free-list link that is not a header inside the heap
            // before reading it.
            if !heap_range_ok(current as usize, HEADER) {
                return None;
            }
            let block_size = (*current).size;
            let block_next = (*current).next;
            if block_size >= size + HEADER {
                if previous.is_null() {
                    FREE = block_next;
                } else {
                    if !heap_range_ok(previous as usize, HEADER) {
                        return None;
                    }
                    (*previous).next = block_next;
                }
                let used = align_up(size + HEADER, ALIGN).unwrap_or(block_size);
                if block_size >= used + HEADER + ALIGN {
                    let rest = (current as usize + used) as *mut Block;
                    if !heap_range_ok(rest as usize, HEADER) {
                        return None;
                    }
                    (*rest).size = block_size - used;
                    (*rest).next = FREE;
                    FREE = rest;
                    (*current).size = used;
                }
                return Some((current as usize + HEADER) as *mut u8);
            }
            previous = current;
            current = block_next;
        }
        None
    }

    unsafe fn bump(&self, size: usize, align: usize) -> Option<*mut u8> {
        let mut start = NEXT.load(core::sync::atomic::Ordering::Relaxed);
        if start == 0 {
            start = brk() as usize;
            // Record the heap origin so `heap_range_ok` can validate links.
            HEAP_BASE.store(start, core::sync::atomic::Ordering::Relaxed);
        }
        let payload = align_up(start + HEADER, align)?;
        let wanted = payload.checked_add(size)?;
        let mut end = END.load(core::sync::atomic::Ordering::Relaxed);
        if wanted > end {
            let rounded = align_up(wanted, 4096)?;
            let grown = sbrk(rounded as u64) as usize;
            if grown < wanted {
                return None;
            }
            end = grown;
            END.store(end, core::sync::atomic::Ordering::Relaxed);
        }
        NEXT.store(wanted, core::sync::atomic::Ordering::Relaxed);
        let block = (payload - HEADER) as *mut Block;
        (*block).size = size + HEADER;
        (*block).next = core::ptr::null_mut();
        Some(payload as *mut u8)
    }
}

unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        let size = layout.size().max(1);
        let align = layout.align().max(ALIGN);
        if align > ALIGN {
            return self.bump(size, align).unwrap_or(core::ptr::null_mut());
        }
        match self.take_free(size) {
            Some(pointer) => pointer,
            None => self.bump(size, align).unwrap_or(core::ptr::null_mut()),
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: core::alloc::Layout) {
        if pointer.is_null() {
            return;
        }
        let block = (pointer as usize - HEADER) as *mut Block;
        // Ignore frees of memory we never handed out: linking a bogus block
        // would corrupt the free list for every later allocation.
        if !heap_range_ok(block as usize, HEADER) {
            return;
        }
        (*block).next = FREE;
        FREE = block;
    }
}
