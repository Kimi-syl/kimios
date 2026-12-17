---
title: Avatars
date: 2026-11-29
tags:
  - kimios
  - 3d
  - vrm
status: active
up: "[[KimiOS]]"
---

# Avatars

The pet's characters: where they live, how they get installed, and which files
actually work.

## Library layout

```
/disk/pet/
  model.glb        active model (copied from the library on activation)
  active.txt       one line: name of the active library model
  catalog/         prebundled avatars extracted from the APK
  models/          the user's installed library ??what the Pet app cycles
  catalog.remote.json   cached remote catalog
```

There is deliberately no database: **the file names are the library**. Drop a
`.glb` into `models/` and it appears in the Pet app.

## Three ways to install

1. **Marketplace ??Avatars tab** ??a remote catalog of real third-party `.vrm`
   files, fetched over HTTPS. Installing streams the download async with a live
   percentage, then activates it.
2. **Pet app ??Pick 3D model** ??system document picker; the first `.glb`/`.vrm`
   in the staging folder is promoted.
3. **By hand** ??`adb push` or any shell `cp`.

## Remote catalog format

```json
{
  "models": [
    { "name": "Avatar A", "url": "https://example.com/avatar.vrm", "size": 15100000 }
  ]
}
```

`name` is displayed; `url` supplies both the download and the library file name
(its basename). Adding avatars needs no app change.

## Known limits

> [!success] Multi-skin models now work
> Earlier only the first skin was used, so VRoid avatars that split **face, body
> and hair into three skins** rendered incorrectly. Fixed: the skin comes from the
> node that references the mesh and each primitive carries its own joint base.
> Verified on a three-skin VRoid avatar that previously drew as garbage.

> [!warning] Arena caps degrade, they do not fail
> A file that overruns the arenas (one avatar emits 90 primitives and references
> 664k vertices, because every material split repeats the same POSITION accessor)
> loads with the primitives that *fit*. Expect a partial character, not an error.
> Run such models through the converter.

| Feature | Status |
|---|---|
| glTF 2.0 / GLB, VRM 0.x and 1.0 humanoid maps | supported |
| Sparse accessors, morph targets, 4-weight LBS | supported |
| PNG textures, any size (downsampled to 128 px) | supported |
| Multiple skins (up to 8) | **supported** |
| Draco / meshopt geometry | not supported |
| JPEG / WebP / KTX2; 16-bit, palette, interlaced PNG | skipped |
| glTF animations (translation / rotation / scale, LINEAR + STEP) | supported, first clip only |
| MToon shading | not parsed (unlit fallback) |

## Converting a stubborn model

`tools/blender/vrm_to_kimios.py` normalises any `.vrm` / `.glb` / `.fbx` into the
subset the runtime handles: rebuilds the canonical 17-bone rig, merges skinned
meshes, decides the front axis geometrically, decimates with morph transfer, and
re-encodes textures.

## Verifying without a device

```sh
bash ios/host-harness/build_pet3d.sh path/to/model.vrm
```

`0x3ff` = all ten checks pass (loaded, geometry, skin, morphs, rasterised, pixels,
non-blank, morph changes image). A failure returns `0x100 | code`.

## Related

- [[Runtime 3D]] ??the renderer these files go through
- [[Roadmap]] ??multi-skin is the next item