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

## Cheip-inspired UI polish (2026-12-17, in progress)

> [!info] Status
> Implemented and host-verified on 2026-12-17; awaiting on-device visual review.
> Direction chosen from the user's repos — primarily
> [cheip-os](https://github.com/cheipstudio-cmyk/cheip-os). Builds on the earlier
> fullscreen/font/typography direction in the GUI.

- **Palette / tokens** (`theme.rs`): new default "Cheip" theme — pure black,
  `#1a1a1a` surfaces, `#2a2a2a` outlines, white text, and a lime interactive
  accent (`ACCENT` / `ACCENT_DIM` / `ON_ACCENT`, plus a `DOCK` plate colour).
  `RED()` stays the brand/destructive colour; other presets keep the blue accent.
- **Wallpaper** (`wallpaper.rs`, `settings.rs`, `main.rs`): added a fifth "cheip"
  style (index 4) and made it the default: an indigo night sky with cool/lime
  glows and a sparse star field, baked into the existing wallpaper cache. Settings
  picker now shows five styles; its row mapping was fixed so all five swatches and
  the Desktop pet row are selectable. Existing aurora/dusk/graphite styles remain.
- **Lock / home clock and typography** (`main.rs`): lock clock is two stacked
  display-size lines — white hours, lime minutes — with the date below; home
  clock is large, left-aligned, directly on the backdrop (no card). Weather and
  notification cards use a tighter reading hierarchy with truncation.
- **Outlined cards** (`draw.rs`, `main.rs`): new `Screen::card` / `card_fill`
  helpers draw a 1 px `OUTLINE()` border with an inset fill; applied to
  notifications, the home music widget, Settings rows, quick-settings tiles and
  recents rows.
- **App accent consistency** (`apps.rs`, `main.rs`): active buttons, switches,
  progress bars and selection pills across Music, Notes, AI, Browser, Plugins,
  Market, Calculator and Settings now use the lime accent; app tiles are dark
  circles with white line glyphs instead of individually coloured slabs.
- **Shell layout**: recents is a stack of outlined rows with per-row close marks
  and a centred clear-all circle; quick settings and the dock use the new
  outlined/plate language.

See [[Roadmap#Next]] for the tracking item and [[Runtime 3D#Honest performance note]]
for the wallpaper-repaint cost this look still carries.

## Open questions

- [ ] iOS on-device verification (needs hardware)
- [ ] [[Avatars#Known limits|multi-skin support]] for VRoid-style avatars
- [ ] Bare metal on real silicon (blocked: locked bootloader)

## Notes at a glance

![[Project notes.base]]