---
title: KimiOS
date: 2026-11-29
tags:
  - kimios
  - project
  - moc
status: active
---

# KimiOS

A phone OS built as a **library-OS**: a `no_std` Rust userland that draws its own
GUI and reaches the host through three primitives, so the *same* userland runs
three ways — as an Android library, as an iOS library, and as a bare-metal kernel.

> [!info] Why this shape
> The GUI is not a normal Android/iOS app. There is no allocator, no `std`, and no
> JVM in the loop: the shell, apps, filesystem and renderer are all compiled Rust
> running ahead-of-time at native speed.

## Map

| Note | What it covers |
|---|---|
| [[Architecture]] | One userland, three hosts; the library-OS insight |
| [[Runtime 3D]] | Software rasteriser, glTF/VRM loader, posing |
| [[Avatars]] | Pet model library, Marketplace catalog, converter |
| [[Roadmap]] | What's done, what's next, what's blocked |

## Current state

- **Library-OS ports build and are functionally complete** — filesystem, DNS/TCP,
  all apps, verified natively and in CI.
- **Android is verified on real hardware** (Andarium, SDK 37).
- **Desktop Lite achieved on Android**: real dynamic musl ELFs (CPython 3.14,
  Node 24) execute natively via a forked-child loader — no QEMU, no ABI emulation.
- **Runtime 3D** renders on device and in a host harness; arbitrary `.vrm` files
  load, with one known gap (multi-skin models).

## Open questions

- [ ] iOS on-device verification (needs hardware)
- [ ] [[Avatars#Known limits|multi-skin support]] for VRoid-style avatars
- [ ] Bare metal on real silicon (blocked: locked bootloader)

## Notes at a glance

![[Project notes.base]]