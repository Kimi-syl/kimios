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
- `BootImage::load(dir)` — validates a real system image (below),
  collects the boot classpath in upstream order, seeds `MemFs` with the
  whole tree, and accounts size against the 100 MB base cap.
  `AndroidLayer::boot_image(config, image)` boots from it.
- `examples/boot_proof.rs` — host proof harness: load image, boot
  `Machine`, open home/APK, step, report frames/log/exit.
- `BootPack` (`.tdpack`, `src/pack.rs`) — on-demand pack format: the
  image lives outside the base (base_bytes = 0 against the 100 MiB cap),
  entries classified essential/optional (fonts/ICU/extra native libs),
  boot materialises essential only, `seed_optional(prefix)` loads the
  rest on demand. CRC32 per entry, path-escape rejected.
  `examples/make_pack.rs` builds one from an unpacked `image/` tree and
  prints trim accounting.
- Boot dex dedupe: classpath dexes are no longer also seeded into the
  guest fs — that was duplicating ~45 MiB of RAM.
- `low_ram_config(w,h,dpi,budget_mb)` — clamps guest budget (upstream
  50 MB / 512 MB device) and uses rgb565 framebuffer.
- C ABI `kimi_android_*` v2 (`abi_version`, `create`,
  `create_from_image_dir`, `create_from_pack`, `destroy`, `step`,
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

## Boot image: where it comes from, what it costs

The boot classpath is not in this repo or upstream's. Measured from the
upstream v0.11.5 Linux release package (2026-12-29, personal use):

| Asset | Size |
|---|---|
| Whole `image/` tree | 105,811,610 bytes (100.9 MiB, 336 files) |
| `system/framework/tinydroid.dex` | 1.1 MB |
| Framework `classes.dex` … `classes5.dex` + tinydroid.dex | 47,580,720 bytes (45.4 MiB) |
| `system/app/home.apk` (smallest real app, default open) | 41 KB |
| Release `.tar.xz` (program + image, compressed) | 37.5 MB |

Required layout: `system/framework/tinydroid.dex`, contiguous
`classes*.dex`, `system/app/home.apk`, `NOTICE.txt`, plus the rest of the
tree (ICU data, fonts, native libraries) seeded into the guest fs.
Two lawful ways to get it, neither committed here:

1. Upstream release package: take `image/` out of the `.tar.xz`/`.zip`.
   Tinydroid is PolyForm Noncommercial; image parts are Apache-2.0 /
   GPL-Classpath / Unicode (see `image/NOTICE.txt`).
2. Build it: upstream `tools/dev/setup.sh` (fetches 570 MB from Google,
   asks you to accept the Android SDK licence — your call, not done for
   you) then `tools/dev/java.sh`.

**100 MB cap impact:** the image alone is 100.9 MiB, i.e. over
entire KimiOS base budget before KimiOS itself (kernel ELF is already
~100 MB with embedded user programs). Embedding it in the base is not
viable. It must be an on-demand download / user-supplied pack outside
the base, or trimmed hard (dex set alone is 45.7 MB; ICU/fonts/native
libs are most of the rest). Compressed it is ~37 MB, which is the
download size to plan around.

Verified on host 2026-12-31 with the v0.11.5 image: `Machine::new` ok,
`open("")` and `open("/system/app/home.apk")` both start
`id.tinydroid.home/.Home`, framebuffer 720x1280, 10 frames drawn, no
exit. That is a host proof only — no Android app runs on bare-metal
KimiOS yet.

Run the proof (image path is yours, nothing is downloaded for you):

```sh
cd tools/tinydroid-lib
cargo +1.92.0 run --target x86_64-unknown-linux-gnu \
  --example boot_proof -- /path/to/image "" 20
```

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
3. **Boot image**: on-demand `.tdpack` implemented (`pack.rs` +
   `make_pack` + C ABI `create_from_pack`/`create_from_image_dir`).
   Base carries loader only. Still needs: download/hosting decision for
   the pack (~37.5 MB compressed), and a real-image trim measurement
   (run `make_pack` on the v0.11.5 tree) to confirm essential bytes.
4. **RAM**: `low_ram_config` clamps budget + rgb565; boot dex dedupe
   saves ~45 MiB duplicate. KimiOS kernel heap is 8 MiB today, so this
   still runs as a user process, not in-kernel.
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
