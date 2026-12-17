---
title: Architecture
date: 2026-11-29
tags:
  - kimios
  - architecture
status: stable
up: "[[KimiOS]]"
---

# Architecture

## The library-OS insight

The userland is `no_std`, has **no allocator**, and reaches the operating system
through exactly three `cfg`-gated primitives in libkimi:

- `svc` — syscalls
- `cntpct` — a monotonic clock
- `wfe` — wait-for-event

Everything above that line — the shell, the GUI, the apps, the filesystem, the 3D
renderer — is identical on every target. On a host those three functions route to
a `kimi_host_syscall` dispatcher written in Swift (`@_cdecl`) or C (JNI).

> [!tip] The constraint is the product
> Fixed arenas instead of a heap is not a limitation to work around later; it is
> what lets the same image run on a phone library, an iPhone library, and bare
> metal with no porting layer. Out-of-memory becomes impossible by construction —
> the trade is a hard cap on model size.

## Three ways to run it

| Mode | Display | Guest execution |
|---|---|---|
| Android library | `ANativeWindow` + dirty rects | native musl ELFs via forked-child loader |
| iOS library | Metal double framebuffer | iSH runtime (device verification pending) |
| Bare metal | ramfb / VirtIO-GPU 2D | Linux ABI (partial) |

## Rendering

The GUI is backend-agnostic: it draws into a surface and presents through
`fb_present`, so the display backend can change without touching app code.
Double-buffered at 1080×1920 (logical 480×800) with dirty-rect present.

The 3D pet bypasses none of this — it renders into its own offscreen target and
blits the result into the same surface. See [[Runtime 3D]].

## Notable constraints

- **No libm.** `f32::sqrt/sin/cos` do not exist in `no_std`, so the renderer
  supplies its own (bit-hack + Newton for `sqrt`, Taylor for `sin`/`cos`).
- **4 KiB pages**, `targetSdk 28`, and a `SIGSYS → ENOSYS` shim are what make
  native guest execution possible on Android.
- **The image must stay clear of the user stack** at `0x6200_0000`; the loader now
  rejects an image that would overlap it. This was a real bug: the stack window
  used to sit inside the GUI's own `.bss`.

## Related

- [[Avatars]] — what the 3D path loads and where models live
- [[Roadmap]] — remaining kernel and platform work