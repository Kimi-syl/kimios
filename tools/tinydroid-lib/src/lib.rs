//! Tinydroid as a native library inside KimiOS.
//!
//! Upstream Tinydroid is not only a `.zip` app: `core/` is already the
//! library crate `tinydroid-core` (DEX VM + JIT, rewritten Android 11
//! framework, ARM64-to-host translation for app `.so` files, natives).
//! `host/` (Windows/Linux window + `--serve`) and `web/` (wasm page) are
//! front ends that only supply two traits:
//!
//! * [`tinydroid_core::vm::Host`] — clock, log, random, pixels out
//!   (`show`), audio out, fonts, GL driver, network sockets, subprocesses.
//!   Almost every method has a default ("no network", "no GL", ...); the
//!   required ones are `now`, `wall_ms`, `log`, `random`.
//! * [`tinydroid_core::vfs::Fs`] — the guest filesystem: open/read/write/
//!   stat/list/mkdir/remove/rename plus `map`/`mmap` for native code.
//!
//! This crate is the KimiOS front end: [`KimiHost`] (framebuffer capture
//! instead of a window), [`MemFs`] (in-memory guest filesystem), and
//! [`AndroidLayer`], a small Rust API plus a C ABI (`kimi_android_*`) so
//! the KimiOS GUI/kernel side can drive it without knowing Rust types.
//!
//! Scope honesty: this compiles and tests on a host with `std`. It does
//! NOT yet run Android apps on bare-metal KimiOS. `tinydroid-core` needs
//! `std` (threads/fibers, `HashMap`, file-backed page reclaim), executable
//! memory for its x86-64 DEX/ARM64 JITs (on aarch64 it falls back to the
//! interpreter/`onehand` path), a boot classpath (`tinydroid.dex` +
//! framework dexes, built from upstream `java/`), and far more RAM than
//! the kernel's current 8 MiB heap. See README.md for the porting list.

use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tinydroid_core::gfx::geom::IRect;
use tinydroid_core::machine::{Config, Event, Machine};
use tinydroid_core::vfs::{Fs, Stat, EEXIST, EISDIR, ENOENT, ENOTDIR, O_APPEND, O_CREAT, O_TRUNC, S_DIR, S_REG};
use tinydroid_core::vm::Host;

pub use tinydroid_core::machine::Config as AndroidConfig;
pub use tinydroid_core::machine::Event as AndroidEvent;

/// Pixels the guest has drawn, shared between [`KimiHost`] (writer, called
/// from inside `Machine::step`) and [`AndroidLayer`] (reader for the GUI).
#[derive(Default)]
pub struct Framebuffer {
    pub width: i32,
    pub height: i32,
    /// RGBA8888, row-major, `width * 4` bytes per row.
    pub rgba: Vec<u8>,
    /// Frames completed (`show` calls with `more == false`).
    pub frames: u64,
}

/// The KimiOS implementation of Tinydroid's `Host` trait.
///
/// Everything optional stays at the trait default for now: no network,
/// no GL driver (software rendering), no subprocesses, no web engine.
/// Those are the exact seams a bare-metal port has to fill.
pub struct KimiHost {
    start: Instant,
    pub framebuffer: Arc<Mutex<Framebuffer>>,
    pub log_lines: Arc<Mutex<Vec<String>>>,
    pub audio_samples: Arc<Mutex<u64>>,
    rng_state: u64,
}

impl KimiHost {
    pub fn new(framebuffer: Arc<Mutex<Framebuffer>>) -> Self {
        KimiHost {
            start: Instant::now(),
            framebuffer,
            log_lines: Arc::new(Mutex::new(Vec::new())),
            audio_samples: Arc::new(Mutex::new(0)),
            // xorshift64*; seeded from the clock. Not cryptographic: the
            // guest only needs getrandom-shaped bytes. TODO(bare-metal):
            // seed from virtio-rng / timer jitter.
            rng_state: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9e37_79b9_7f4a_7c15)
                | 1,
        }
    }
}

impl Host for KimiHost {
    fn now(&self) -> u64 {
        // Tinydroid expects monotonic ns with a non-zero base.
        self.start.elapsed().as_nanos() as u64 + 1_000_000_000
    }
    fn wall_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
    fn log(&mut self, prio: i32, tag: &str, msg: &str) {
        if let Ok(mut lines) = self.log_lines.lock() {
            if lines.len() < 4096 {
                lines.push(format!("{prio} {tag}: {msg}"));
            }
        }
    }
    fn random(&mut self, b: &mut [u8]) {
        for byte in b.iter_mut() {
            let mut x = self.rng_state;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.rng_state = x;
            *byte = (x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 56) as u8;
        }
    }
    fn show(&mut self, all: &IRect, part: &IRect, px: &[u8], stride: usize, more: bool) {
        if let Ok(mut fb) = self.framebuffer.lock() {
            if fb.width != all.w() || fb.height != all.h() {
                fb.width = all.w();
                fb.height = all.h();
                fb.rgba = vec![0u8; (all.w().max(0) * all.h().max(0) * 4) as usize];
            }
            let row = (part.w().max(0) * 4) as usize;
            for y in 0..part.h().max(0) {
                let src = (y as usize) * stride;
                let dst = (((part.t - all.t + y) * fb.width + (part.l - all.l)) * 4) as usize;
                if src + row <= px.len() && dst + row <= fb.rgba.len() {
                    fb.rgba[dst..dst + row].copy_from_slice(&px[src..src + row]);
                }
            }
            if !more {
                fb.frames += 1;
            }
        }
    }
    fn turned(&mut self, w: i32, h: i32) {
        if let Ok(mut fb) = self.framebuffer.lock() {
            fb.width = w;
            fb.height = h;
            fb.rgba = vec![0u8; (w.max(0) * h.max(0) * 4) as usize];
        }
    }
    fn listening(&self) -> bool {
        true
    }
    fn audio(&mut self, pcm: &[i16]) {
        // TODO(bare-metal): forward 48 kHz stereo PCM to virtio-sound.
        if let Ok(mut n) = self.audio_samples.lock() {
            *n += pcm.len() as u64;
        }
    }
}

/// In-memory guest filesystem implementing Tinydroid's `Fs` trait.
///
/// Enough for the library proof and for seeding `/system/framework/*.dex`
/// plus APKs from bytes the caller already has. A real port backs this
/// with KimiOS diskfs/ramfs and a persistent `/data`.
#[derive(Default)]
pub struct MemFs {
    files: HashMap<String, Vec<u8>>,
    dirs: Vec<String>,
    open: HashMap<u32, String>,
    next_handle: u32,
}

impl MemFs {
    pub fn new() -> Self {
        let mut fs = MemFs::default();
        for d in ["/", "/system", "/system/framework", "/data", "/data/cache", "/sdcard"] {
            fs.dirs.push(d.to_string());
        }
        fs
    }
    /// Seed a file before boot (boot dex, APK, ICU data, ...).
    pub fn seed(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.insert(normalise(path), bytes);
    }
    pub fn read_file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(&normalise(path)).map(|v| v.as_slice())
    }
}

fn normalise(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    format!("/{}", out.join("/"))
}

fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => path[..i].to_string(),
    }
}

impl Fs for MemFs {
    fn open(&mut self, path: &str, flags: i32, _mode: u32) -> Result<u32, i32> {
        let path = normalise(path);
        if self.dirs.contains(&path) {
            return Err(EISDIR);
        }
        if !self.files.contains_key(&path) {
            if flags & O_CREAT == 0 {
                return Err(ENOENT);
            }
            if !self.dirs.contains(&parent_of(&path)) {
                return Err(ENOENT);
            }
            self.files.insert(path.clone(), Vec::new());
        }
        if flags & O_TRUNC != 0 {
            if let Some(f) = self.files.get_mut(&path) {
                f.clear();
            }
        }
        self.next_handle += 1;
        let h = self.next_handle;
        self.open.insert(h, path);
        Ok(h)
    }
    fn close(&mut self, h: u32) {
        self.open.remove(&h);
    }
    fn read(&mut self, h: u32, off: u64, b: &mut [u8]) -> Result<usize, i32> {
        let path = self.open.get(&h).ok_or(9)?.clone();
        let data = self.files.get(&path).ok_or(ENOENT)?;
        let off = off as usize;
        if off >= data.len() {
            return Ok(0);
        }
        let n = b.len().min(data.len() - off);
        b[..n].copy_from_slice(&data[off..off + n]);
        Ok(n)
    }
    fn write(&mut self, h: u32, off: u64, b: &[u8]) -> Result<usize, i32> {
        let path = self.open.get(&h).ok_or(9)?.clone();
        let data = self.files.get_mut(&path).ok_or(ENOENT)?;
        // The trait gives absolute offsets; O_APPEND is resolved by the
        // caller passing off == size. Keep a guard for append-at-end.
        let _ = O_APPEND;
        let off = off as usize;
        if off + b.len() > data.len() {
            data.resize(off + b.len(), 0);
        }
        data[off..off + b.len()].copy_from_slice(b);
        Ok(b.len())
    }
    fn fstat(&mut self, h: u32) -> Result<Stat, i32> {
        let path = self.open.get(&h).ok_or(9)?.clone();
        self.stat(&path, true)
    }
    fn stat(&mut self, path: &str, _follow: bool) -> Result<Stat, i32> {
        let path = normalise(path);
        if self.dirs.contains(&path) {
            return Ok(Stat { mode: S_DIR | 0o755, size: 0, mtime: 0, ino: 1, nlink: 2 });
        }
        match self.files.get(&path) {
            Some(f) => Ok(Stat { mode: S_REG | 0o644, size: f.len() as u64, mtime: 0, ino: 2, nlink: 1 }),
            None => Err(ENOENT),
        }
    }
    fn truncate(&mut self, h: u32, len: u64) -> Result<(), i32> {
        let path = self.open.get(&h).ok_or(9)?.clone();
        let data = self.files.get_mut(&path).ok_or(ENOENT)?;
        data.resize(len as usize, 0);
        Ok(())
    }
    fn list(&mut self, path: &str) -> Result<Vec<String>, i32> {
        let path = normalise(path);
        if !self.dirs.contains(&path) {
            return Err(ENOTDIR);
        }
        let prefix = if path == "/" { "/".to_string() } else { format!("{path}/") };
        let mut names: Vec<String> = Vec::new();
        for p in self.files.keys().chain(self.dirs.iter()) {
            if let Some(rest) = p.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') && !names.contains(&rest.to_string()) {
                    names.push(rest.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }
    fn mkdir(&mut self, path: &str) -> Result<(), i32> {
        let path = normalise(path);
        if self.dirs.contains(&path) || self.files.contains_key(&path) {
            return Err(EEXIST);
        }
        if !self.dirs.contains(&parent_of(&path)) {
            return Err(ENOENT);
        }
        self.dirs.push(path);
        Ok(())
    }
    fn remove(&mut self, path: &str, _dir: Option<bool>) -> Result<(), i32> {
        let path = normalise(path);
        if self.files.remove(&path).is_some() {
            return Ok(());
        }
        if let Some(i) = self.dirs.iter().position(|d| *d == path && path != "/") {
            self.dirs.remove(i);
            return Ok(());
        }
        Err(ENOENT)
    }
    fn rename(&mut self, a: &str, b: &str) -> Result<(), i32> {
        let (a, b) = (normalise(a), normalise(b));
        match self.files.remove(&a) {
            Some(data) => {
                self.files.insert(b, data);
                Ok(())
            }
            None => Err(ENOENT),
        }
    }
    fn map(&mut self, h: u32, off: u64, len: usize, _write: bool, _shared: bool) -> Result<*mut u8, i32> {
        // Copy-out mapping: the guest reads dex/APK bytes through this
        // pointer. Leaked on purpose; `unmap` reclaims it. A bare-metal
        // port maps ramfs pages directly instead.
        let path = self.open.get(&h).ok_or(9)?.clone();
        let data = self.files.get(&path).ok_or(ENOENT)?;
        let off = off as usize;
        let mut buf = vec![0u8; len];
        if off < data.len() {
            let n = len.min(data.len() - off);
            buf[..n].copy_from_slice(&data[off..off + n]);
        }
        Ok(Box::leak(buf.into_boxed_slice()).as_mut_ptr())
    }
    fn unmap(&mut self, p: *mut u8, len: usize) {
        if !p.is_null() && len > 0 {
            unsafe {
                drop(Box::from_raw(std::slice::from_raw_parts_mut(p, len)));
            }
        }
    }
}

/// One embedded Android device. Drive it from the KimiOS event loop:
/// call [`AndroidLayer::step`] every frame, forward touch/key, then blit
/// [`AndroidLayer::framebuffer`].
pub struct AndroidLayer {
    machine: Machine,
    framebuffer: Arc<Mutex<Framebuffer>>,
}

impl AndroidLayer {
    /// Boot with an explicit boot classpath: `(guest name, dex bytes)`
    /// pairs, e.g. `("/system/framework/tinydroid.jar", tinydroid_dex)`
    /// followed by the framework dexes. Bytes are leaked to `'static`,
    /// matching upstream's mmap-the-image model.
    pub fn new(config: Config, boot: Vec<(String, Vec<u8>)>, mut fs: MemFs) -> Result<Self, String> {
        // Upstream panics (class.rs) on an empty/invalid boot classpath
        // instead of returning Err, so validate at our boundary: a library
        // must never abort its host process.
        if boot.is_empty() {
            return Err("no boot classpath: tinydroid.dex + framework dexes required".into());
        }
        for (name, bytes) in &boot {
            if bytes.len() < 8 || &bytes[..4] != b"dex\n" {
                return Err(format!("boot entry {name} is not a dex file"));
            }
        }
        let framebuffer = Arc::new(Mutex::new(Framebuffer::default()));
        let host = KimiHost::new(framebuffer.clone());
        let boot_refs: Vec<(String, &'static [u8])> = boot
            .into_iter()
            .map(|(name, bytes)| {
                fs.seed(&name, bytes.clone());
                (name, &*Box::leak(bytes.into_boxed_slice()))
            })
            .collect();
        let machine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Machine::new(Box::new(host), Box::new(fs), &boot_refs, &config)
        }))
        .map_err(|_| "tinydroid-core panicked during boot (bad boot image?)".to_string())??;
        Ok(AndroidLayer { machine, framebuffer })
    }

    /// Open an APK by guest path, or `""` for the home screen.
    pub fn open(&mut self, apk_guest_path: &str) -> Result<(), String> {
        self.machine.open(apk_guest_path)
    }

    /// Run the device for up to `budget_ns`. Returns ns until it next
    /// needs to run (`0` = immediately, `u64::MAX` = idle).
    pub fn step(&mut self, budget_ns: u64) -> u64 {
        self.machine.step(budget_ns)
    }

    /// action: 0 down, 1 up, 2 move, 3 cancel (upstream convention).
    pub fn touch(&mut self, action: i32, x: f32, y: f32) {
        self.machine.touch(action, x, y);
    }

    pub fn key(&mut self, action: i32, code: i32, meta: i32) {
        self.machine.key(action, code, meta);
    }

    pub fn events(&mut self) -> Vec<Event> {
        self.machine.events()
    }

    pub fn framebuffer(&self) -> Arc<Mutex<Framebuffer>> {
        self.framebuffer.clone()
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.machine.vm.exit_code
    }
}

// ---------------------------------------------------------------------------
// C ABI for the KimiOS GUI/kernel side. All functions are null-safe.
// Boot dex/APK seeding over C is intentionally not exposed yet: the Rust
// API owns image loading until the bare-metal image format is decided.
// ---------------------------------------------------------------------------

/// ABI version of the `kimi_android_*` surface.
#[no_mangle]
pub extern "C" fn kimi_android_abi_version() -> u32 {
    1
}

/// Create a device with no boot classpath. This proves the native library
/// links and the core starts; without `tinydroid.dex` + framework dexes
/// it returns null and writes the reason to `err` (if given).
///
/// # Safety
/// `err` must be null or point to `err_len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn kimi_android_create(
    width: i32,
    height: i32,
    dpi: i32,
    err: *mut c_char,
    err_len: usize,
) -> *mut AndroidLayer {
    let config = Config { w: width, h: height, dpi, cache: "/data/cache".into(), ..Config::default() };
    match AndroidLayer::new(config, Vec::new(), MemFs::new()) {
        Ok(layer) => Box::into_raw(Box::new(layer)),
        Err(e) => {
            if !err.is_null() && err_len > 0 {
                let bytes = e.as_bytes();
                let n = bytes.len().min(err_len - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), err as *mut u8, n);
                *err.add(n) = 0;
            }
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `layer` must come from `kimi_android_create` and not be used after.
#[no_mangle]
pub unsafe extern "C" fn kimi_android_destroy(layer: *mut AndroidLayer) {
    if !layer.is_null() {
        drop(Box::from_raw(layer));
    }
}

/// Run for up to `budget_ms`; returns ms until the next step is due,
/// `-1` on a null layer.
///
/// # Safety
/// `layer` must come from `kimi_android_create`.
#[no_mangle]
pub unsafe extern "C" fn kimi_android_step(layer: *mut AndroidLayer, budget_ms: u64) -> i64 {
    if layer.is_null() {
        return -1;
    }
    let due = (*layer).step(budget_ms.saturating_mul(1_000_000));
    if due == u64::MAX {
        i64::MAX
    } else {
        (due / 1_000_000) as i64
    }
}

/// # Safety
/// `layer` must come from `kimi_android_create`; `apk` a C string or null.
#[no_mangle]
pub unsafe extern "C" fn kimi_android_open(layer: *mut AndroidLayer, apk: *const c_char) -> i32 {
    if layer.is_null() {
        return -1;
    }
    let path = if apk.is_null() {
        ""
    } else {
        CStr::from_ptr(apk).to_str().unwrap_or("")
    };
    match (*layer).open(path) {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

/// # Safety
/// `layer` must come from `kimi_android_create`.
#[no_mangle]
pub unsafe extern "C" fn kimi_android_touch(layer: *mut AndroidLayer, action: i32, x: f32, y: f32) {
    if !layer.is_null() {
        (*layer).touch(action, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_clock_log_random_and_framebuffer() {
        let fb = Arc::new(Mutex::new(Framebuffer::default()));
        let mut host = KimiHost::new(fb.clone());
        assert!(host.now() >= 1_000_000_000);
        assert!(host.wall_ms() > 0);
        host.log(4, "test", "hello");
        assert_eq!(host.log_lines.lock().unwrap().len(), 1);
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        host.random(&mut a);
        host.random(&mut b);
        assert_ne!(a, b);
        let all = IRect::new(0, 0, 2, 2);
        let px: Vec<u8> = (0..16).collect();
        host.show(&all, &all, &px, 8, false);
        let fb = fb.lock().unwrap();
        assert_eq!((fb.width, fb.height, fb.frames), (2, 2, 1));
        assert_eq!(fb.rgba, px);
    }

    #[test]
    fn memfs_crud_and_map() {
        let mut fs = MemFs::new();
        fs.seed("/system/framework/tinydroid.dex", b"dex\n035\0".to_vec());
        assert_eq!(fs.read_file("/system/framework/tinydroid.dex"), Some(&b"dex\n035\0"[..]));
        let h = fs.open("/data/hello.txt", O_CREAT | 2, 0o644).unwrap();
        assert_eq!(fs.write(h, 0, b"hello").unwrap(), 5);
        let mut buf = [0u8; 5];
        assert_eq!(fs.read(h, 0, &mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        assert_eq!(fs.fstat(h).unwrap().size, 5);
        let p = fs.map(h, 0, 5, false, false).unwrap();
        assert_eq!(unsafe { std::slice::from_raw_parts(p, 5) }, b"hello");
        fs.unmap(p, 5);
        fs.close(h);
        fs.rename("/data/hello.txt", "/data/world.txt").unwrap();
        assert_eq!(fs.list("/data").unwrap(), vec!["cache".to_string(), "world.txt".to_string()]);
        fs.remove("/data/world.txt", None).unwrap();
        assert!(fs.stat("/data/world.txt", true).is_err());
        assert!(fs.open("/nope.txt", 0, 0).is_err());
    }

    #[test]
    fn core_links_and_config_defaults() {
        // Proves tinydroid-core is linked as a library, not launched.
        let c = Config::default();
        assert_eq!((c.w, c.h, c.dpi), (720, 1280, 320));
        assert_eq!(kimi_android_abi_version(), 1);
    }

    #[test]
    fn boot_without_framework_dex_fails_cleanly() {
        // No boot classpath: Machine::new must error (or, if upstream
        // ever boots bare, succeed) — never crash the host process.
        let mut err = [0 as c_char; 256];
        let layer = unsafe { kimi_android_create(720, 1280, 320, err.as_mut_ptr(), err.len()) };
        if layer.is_null() {
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            assert!(!msg.is_empty(), "error message should explain the missing boot dex");
        } else {
            unsafe {
                assert!(kimi_android_step(layer, 1) >= 0);
                kimi_android_destroy(layer);
            }
        }
        // Null-safety of the whole C surface.
        unsafe {
            assert_eq!(kimi_android_step(std::ptr::null_mut(), 1), -1);
            assert_eq!(kimi_android_open(std::ptr::null_mut(), std::ptr::null()), -1);
            kimi_android_touch(std::ptr::null_mut(), 0, 0.0, 0.0);
            kimi_android_destroy(std::ptr::null_mut());
        }
    }
}
