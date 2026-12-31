# Tinydroid as a KimiOS library

Goal: Android apps inside KimiOS through Tinydroid's compatibility layer,
embedded as native code — not by launching the upstream `.zip` app.

## What upstream actually is

Tinydroid (`zhinea/tinydroid`, pinned `ea993ef`) is already split as a
library plus front ends:

| Piece | What it is |
|---|---|
| `core/` (`tinydroid-core`) | The device: DEX interpreter + x86-64 JIT (`dj/`), rewritten Android 11 framework (`fw/`, `natives/`), ARM64 app-library translation (`a64/`: interpreter + x86-64 JIT), software gfx/GL (`gfx/`, `gl/`), audio/video codecs, ADB. Pure Rust, `std`-based. |
| `host/` | Windows/Linux front end: window, `--serve` browser UI, real filesystem (`unix/fs.rs`, `win/`), sockets, GL driver, executable-memory provider for the JITs (`unix/code.rs` mmap RW/RX pairs). |
| `web/` | wasm front end: same core, JavaScript supplies clock/random/file bytes. Proof the core is embeddable. |
| `java/` | Sources for `tinydroid.dex` (the `tinydroid/Boot` home/launcher) and framework patches; the boot classpath also needs Android 11 framework dexes. |

The embedding seam is two traits:

- `tinydroid_core::vm::Host` — clock, wall time, log, random are required;
  pixels (`show`), audio, fonts, GL, network, subprocesses, vault all have
  "not available" defaults.
- `tinydroid_core::vfs::Fs` — guest filesystem plus `map`/`mmap`/`mprotect`
  for native code. Defaults return `ENOSYS` for the memory calls.

## What this crate does

`kimios-tinydroid` is the KimiOS front end, mirroring `web/`:

- `KimiHost: Host` — monotonic/wall clock, log capture, xorshift random,
  framebuffer capture (`show` → RGBA buffer the GUI can blit), audio counted.
- `MemFs: Fs` — in-memory guest filesystem with copy-out `map`.
- `AndroidLayer` — `new(config, boot_dexes, fs)`, `open(apk)`, `step(ns)`,
  `touch`, `key`, `events`, `framebuffer`.
- C ABI `kimi_android_*` (`abi_version`, `create`, `destroy`, `step`,
  `open`, `touch`), null-safe, for the GUI/kernel side.
- `crate-type = ["rlib", "staticlib", "cdylib"]`: it is a library, not a
  launcher.

Build/test on a host (the repo-root `.cargo/config.toml` forces
`aarch64-unknown-none`, so name the host target explicitly):

```sh
cd tools/tinydroid-lib
cargo +1.92.0 test --target x86_64-unknown-linux-gnu
```

Toolchain note: `tinydroid-core` needs `slice_as_chunks` (rustc ≥ ~1.88),
while its transitive `arrayvec 0.7.9` no longer compiles on rustc 1.101.
1.92 is the verified middle ground; upstream should bump `arrayvec`.

## What this does NOT do yet

No Android app runs on bare-metal KimiOS from this change. Blockers, in
the order they will bite:

1. **`std`**: core uses threads/fibers (`hands.rs`, x86-64 only; aarch64
   gets the single-threaded `onehand.rs`), `HashMap`, `Rc`, env vars, and
   page-reclaim that assumes an OS VM. Bare metal needs either a
   `std`-shim over KimiOS syscalls (the linux.rs translation layer is the
   obvious base) or running this crate in a KimiOS user process with a
   much bigger heap than the kernel's current 8 MiB.
2. **Executable memory**: DEX JIT (`dj/`) and ARM64 JIT (`a64/jit/`) are
   x86-64-only and need RW/RX mmap pairs + signal handling. On aarch64
   KimiOS the interpreter paths are used — slower, but no W^X problem.
   Native ARM64 `.so` code could in principle run natively on aarch64
   instead of through `a64` translation; upstream does not do that today.
3. **Boot image**: `Machine::new` needs `tinydroid.dex` + Android 11
   framework dexes (tens of MB) and ICU data, seeded into the guest fs.
   `kimi_android_create` without them fails cleanly with the reason.
4. **RAM**: upstream budget defaults to 50 MB, device RAM 512 MB
   (`Config::default`). KimiOS kernel heap is 8 MiB today.
5. **Platform services**: GL driver (software rendering works without),
   network sockets (KimiOS has smoltcp — map `Host::net_*` onto it),
   audio out (virtio-sound), fonts, persistent `/data` (diskfs),
   subprocesses for ADB shell.
6. **One device per process**: upstream enforces a single `Machine`.

## Licence

Tinydroid is PolyForm Noncommercial 1.0.0. Required Notice: Copyright
The Tinydroid Authors (https://github.com/zhinea/tinydroid). Tinydroid is
free for noncommercial use; business use needs a paid licence. Personal /
hobby KimiOS use is fine; shipping KimiOS as a product with this layer
inside would need that licence. This crate itself is MIT like KimiOS, but
it links `tinydroid-core`, so the combined binary carries PolyForm terms.
