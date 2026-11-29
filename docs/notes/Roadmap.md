---
title: Roadmap
date: 2026-11-29
tags:
  - kimios
  - roadmap
status: active
up: "[[KimiOS]]"
---

# Roadmap

## Done

- [x] Library-OS userland: filesystem, DNS/TCP, shell, all apps
- [x] Android port verified on real hardware (Andarium, SDK 37)
- [x] Desktop Lite on Android — native musl ELFs (CPython 3.14, Node 24)
- [x] Marketplace with runtime themes and fonts
- [x] Desktop pet: sprite packs **and** runtime 3D
- [x] Avatar marketplace tab with a remote catalog and model switching

## Next

1. **Multi-skin support** — [[Avatars#Known limits|the blocker]] for many VRoid
   avatars (face/body/hair as three skins). Per-primitive skin index plus joint
   matrices composed per skin.
2. **Per-model orientation override** — the converter's geometric facing guess is
   wrong for at least one asset; a persisted flip toggle is the cheap fix.
3. **Compositor dirty rects** — the pet repaint cost is the wallpaper `memcpy`,
   not the 3D. See [[Runtime 3D#Honest performance note]].
4. **Draco / meshopt geometry, JPEG textures** — real coverage gaps in the loader.
5. **iOS on-device verification** — needs hardware.

## Blocked

> [!warning] Bare metal on real silicon
> Redmi Note 11 (`spes`): locked bootloader, boot chain not dumped. QEMU `virt` is
> the working kernel target.

## Related

- [[KimiOS]] — project index
- [[Avatars]], [[Runtime 3D]] — the feature areas above