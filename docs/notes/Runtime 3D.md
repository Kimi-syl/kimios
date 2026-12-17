---
title: Runtime 3D
date: 2026-11-29
tags:
  - kimios
  - rendering
  - 3d
status: shipped-with-gaps
up: "[[KimiOS]]"
---

# Runtime 3D

The desktop pet can render as real 3D geometry through a CPU rasteriser written
in `no_std` Rust (`user/kimi-gui/src/k3d`). No GPU, no allocator, no `std`.

## Pipeline

```mermaid
graph LR
    A[GLB / VRM file] -->|streaming parse| B[ModelArena<br/>fixed arenas]
    B --> C[Node hierarchy<br/>→ skinning]
    C --> D[Joint matrices]
    B --> E[Camera + MVP]
    D --> F[Rasteriser<br/>384×512 RGBA + u16 depth]
    E --> F
    F --> G[Outline pass<br/>then model pass]
    G --> H[Box-filter downscale]
    H --> I[Blit 1:1 to screen]
```

1. **Load** — a 1 KiB sliding JSON window over positional reads, so a 15 MB VRM
   is never resident. Sparse accessors, morph targets, skins, materials and PNG
   textures decode straight into arenas.
2. **Pose** — procedural (breathing, sway, spring-driven follow-through), not
   authored animation.
3. **Rasterise** — near-plane clip, back-face cull by signed screen-space area,
   perspective-correct UV/normal, `u16` depth, alpha cutout/blend.
4. **Compose** — inverted-hull outline plus rim lighting and a soft contact
   shadow.
5. **Present** — box-filtered down to the pet's rect; averaging the covered source
   pixels is what gives the anti-aliased edge.

## Two details that make arbitrary rigs work

> [!note] Self-calibrating arms
> Bone local axes differ per exporter. Instead of hard-coding a sign, the runtime
> tries the arm-down rotation in both directions, evaluates which one actually
> lowers the hands, and keeps that. Rigs already authored in an A-pose are left
> alone.

> [!note] Dialect-aware facing
> VRM 0.x models face **−Z**; VRM 1.0 and plain glTF face **+Z**. The loader
> records the dialect and the renderer rotates 180° for 0.x — otherwise a raw
> VRoid export renders with its back to the camera.

## Honest performance note

CPU rendering is not the bottleneck. At the pet's on-screen size the triangle
count is small and the target is 384×512. The expensive part of the pet is the
**full-width wallpaper `memcpy`** that a dirty-rect pass cannot avoid while the
status bar spans the screen — a compositor problem, not a 3D one.

> [!note] Cheip UI polish, 2026-12-17
> The Cheip-inspired look changes the wallpaper (a fifth indigo night sky with
> cool/lime glows and stars), the home/lock clock typography and the accent colour, but
> not this repaint path: the gradient and glows are baked once into the same
> 1080×1920 cache, and the pet still blits over a full-width backdrop. See
> [[KimiOS#Cheip-inspired UI polish (2026-12-17, in progress)]] and
> [[Roadmap#Next]].

> [!warning] Memory headroom is a constraint, not a detail
> Arenas are static, so the image can collide with the user stack. After the 3D
> work the image ends near `0x61bd_0000` against a stack at `0x6200_0000` —
> about 4 MiB. Growing an arena means re-checking it.

## Related

- [[Avatars]] — the model formats this loads, and which ones still fail
- [[Architecture]] — how this fits the backend-agnostic GUI