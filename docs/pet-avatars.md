---
title: Desktop pet and avatar models
description: How the KimiOS desktop pet renders, where models live, and how the Marketplace avatar catalog installs them.
---

# Desktop pet and avatar models

The pet is a resident character on the home screen. It can render two ways:

| Mode | Renderer | Assets | Toggle |
|---|---|---|---|
| Sprite (default) | 2D frame blitter | `.json` + `.png` pet pack | Settings ??Desktop pet |
| 3D | `kimi-gui/src/k3d` software renderer | `.glb` / `.vrm` model | Settings ??3D pet |

Both share the same placement rect, tap target, state machine and size slider, so
switching modes does not move the pet or lose its state.

## 1. Where things live on disk

```
/disk/pet/
  model.glb        the active 3D model (copied from the library on activation)
  active.txt       name of the active library model, for the Pet app label
  catalog/         prebundled avatars extracted from the APK (read-only source)
    catalog.json
    testchar.glb
    vroid_fem.glb
    orion.glb
  models/          the user's installed library ??what the Pet app cycles
  catalog.remote.json   cached copy of the remote catalog
  import/          staging directory for the system file picker
```

There is deliberately no database: the file names *are* the library, and
`active.txt` is a single line of plain text. `pet3d::list_models` enumerates a
directory, so dropping a `.glb` into `/disk/pet/models/` by hand makes it appear
in the Pet app immediately.

## 2. The 3D pipeline

```
GLB/VRM file ??streaming parse????ModelArena (fixed arenas, no allocator)
                                   ??              node hierarchy ????skinning ????joint matrices
                                   ??              camera + MVP ????rasteriser ????384?512 RGBA + u16 depth
                                   ??                        outline pass, then model pass
                                   ??                    box-filter downscale ????screen blit 1:1
```

Everything is fixed-capacity: there is no allocator in the userland, so geometry
lives in compile-time arenas (`MAX_VERTS` 49,152, `MAX_TRIS` 196,608 indices,
`MAX_JOINTS` 256, `MAX_MATERIALS` 32, `MAX_TEXTURES` 24).

The loader never holds the whole file: it reads through a positional
`ReadAt`-style interface. Even PNG textures are decoded *streaming* ??a resumable
DEFLATE reader pulls compressed bytes on demand, keeps a 32 KiB LZ77 window,
unfilters one scanline at a time and box-downsamples into the 128 px destination
as it goes. Any source size works (1024/2048/4096 px) in ~72 KiB of state.

See [graphics-architecture.md](graphics-architecture.md#7-software-3d-renderer-k3d)
for the renderer internals.

### Posing

Skinned models get a procedural pose (breathing, head sway, spring-driven
follow-through) rather than an authored animation. Two details make this work on
arbitrary rigs:

- **Self-calibrating arms.** Bone local axes differ per exporter, so the runtime
  tries an arm-down rotation in both directions, evaluates which one actually
  lowers the hands, and keeps that sign. A rig already authored in a relaxed
  A-pose is left alone.
- **Dialect-aware facing.** VRM 0.x models face ? while VRM 1.0 and plain glTF
  face +Z. The loader records which dialect it saw and the renderer rotates 180簞
  for 0.x.

### Expressions

Morph targets are applied per vertex before skinning. The Pet app maps VRM
expression presets (and glTF shape-key names) onto three behaviours: automatic
blink every four seconds, a happy reaction for ~0.7 s after a tap, and whatever
the state machine asks for.

### Interaction

The GUI reduces touch input to taps and horizontal drags, so every interaction is
one of those two:

| Input | Reaction |
|---|---|
| Tap the pet | state machine reacts, happy expression, hop (bounce) |
| Tap left / right half | reaction biased to that side |
| **Double tap** (two taps < 350 ms) | one full eased 360簞 spin |
| Size slider | rescales the pet, persisted to `/disk/config.cfg` |
| **Drag** the pet horizontally | rotates it: 0.02 rad per logical pixel, wrapped |

The spin is time-driven, not frame-driven: `pet3d::spin` records a start time and
`spin_yaw` returns an ease-out-cubic revolution, so it stays correct regardless of
the repaint rate.

Pressing inside the pet's rect starts a rotation drag and consumes the gesture, so
a drag never turns into a launcher page swipe; a release with under 6 px of travel
is still treated as a tap. `pet3d_rect` decides both the hit test and the drag
region, so they cannot drift apart.

### Animation

When the file carries a glTF `animations` block, the clip drives the rig instead
of the procedural pose:

- Channels and keyframes are copied into the arena at load, so playback never
  touches the file again.
- Each channel targets one node property (translation / rotation / scale);
  `LINEAR` interpolates, `STEP` holds. Rotations use normalised lerp along the
  shorter arc.
- Animated nodes are reset to their bind pose **once per frame, before any channel
  writes** ??resetting inside the write loop lets a node's `scale` channel erase
  its own `rotation`, which is exactly the bug that made the first implementation
  appear to do nothing.
- The clip loops on `anim_duration`. Only the first animation is kept.

Assets without a clip keep the procedural pose, so nothing regresses.

## 3. Installing models

Three routes, all ending in `/disk/pet/models`:

1. **Marketplace ??Avatars tab.** The remote catalog is fetched over HTTPS and
   lists real third-party VRM files; **Install** streams the download (async, with
   a live percentage) and activates it when it lands. When the catalog cannot be
   reached the tab falls back to the prebundled avatars.
2. **Pet app ??Pick 3D model.** Opens the system document picker; the first
   `.glb`/`.vrm` in the staging directory is promoted and reloaded.
3. **By hand** (`adb push` into the sandbox, or any shell `cp`).

### Remote catalog format

[`assets/catalog/models.json`](../assets/catalog/models.json) is fetched by
`pet3d::fetch_catalog` and cached at `/disk/pet/catalog.remote.json`:

```json
{
  "models": [
    {
      "name": "Avatar A",
      "url": "https://example.com/avatar.vrm",
      "size": 15100000
    }
  ]
}
```

`name` is shown in the tab and `url` supplies both the download and the library
file name (its basename). To publish more avatars, add entries here ??nothing in
the app needs to change.

The prebundled set ships as `android/assets/petmodels.tar.gz` and is extracted on
first launch by `Models.java`, mirroring the toolbox extractor, with a marker file
so it runs once.

## 4. Which models work

`tools/blender/vrm_to_kimios.py` converts *any* VRM/GLB/FBX into the subset the
runtime renders reliably: it rebuilds the canonical 17-bone rig from the VRM
humanoid extension, merges and joins skinned meshes, decides the front axis
geometrically, decimates into budget with morph-delta transfer, and re-encodes
textures. Use it when a raw model misbehaves.

| Feature | Status |
|---|---|
| glTF 2.0 / GLB, VRM 0.x and 1.0 humanoid maps | supported |
| Sparse accessors, morph targets, 4-weight LBS | supported |
| PNG textures (any size, non-interlaced, 8-bit RGB/RGBA) | supported, downsampled to 128 px |
| **Multiple skins per file** | **supported** (up to 8) ??each primitive uses its own skin |
| Draco / meshopt compressed geometry | not supported |
| JPEG / WebP / KTX2 textures; 16-bit, palette, interlaced PNG | skipped (material base colour kept) |
| glTF animations (translation / rotation / scale, LINEAR + STEP) | supported, first clip only |
| MToon shading | not parsed (unlit fallback) |

VRoid Studio exports split face, body and hair into three skins; that is handled ??the skin comes from the node that references the mesh, and each primitive carries
its own joint base.

Arena caps are a budget, not a wall: a file that overruns them (a 90-primitive
avatar that references 664k vertices because every material split repeats the same
POSITION accessor) loads with the primitives that fit instead of failing. Expect a
*partial* character rather than an error ??run such models through
`tools/blender/vrm_to_kimios.py`, which merges and decimates them properly.

## 5. Verifying a model without a device

`ios/host-harness/` builds the userland for the host and renders a GLB through
the real pipeline:

```sh
bash ios/host-harness/build_pet3d.sh path/to/model.vrm
```

It reports a bitmask; `0x1fff` means every check passed:

| Bit | Check |
|---|---|
| 0-2 | loaded, vertices, triangles |
| 3 | skin / joints present |
| 4 | morph targets present |
| 5-7 | rasteriser emitted triangles, drew, covered pixels |
| 8 | framebuffer is not blank |
| 9 | a morph actually changed the image |
| 10 | the file has an animation clip |
| 11 | sampling the clip moves the rig |
| 12 | sampling the clip changes the image |
| 16-19 | number of skins parsed |

Bits 10-12 only apply to animated files; assets without a clip pass on 0-9.
`assets/models/testchar_anim.glb` (generated by `tools/blender/make_anim_test.py`)
is the animated fixture and returns `0x11fff`.

A load failure returns `0x100 \| code`: 1 bad container, 2 bad JSON, 3 bad
accessor, 4 arena full, 5 unsupported, 6 I/O.