# Device art QA — real Hub models + the built-in character

Everything below was observed on the running app (`com.kimios.libos` on `emulator-5554`,
1080x1920 @ 420 dpi, `petsize=800` → a 347x462 px pet rect), screenshotted at 1x with
`adb shell screencap -p` + `adb pull`. No loader, renderer or web code was modified.

Screenshots live in `tools/blender/_work/qa/` (`_a` = home screen, `_b` = ~2 s later to
show motion, `_zoom` = 3x nearest crop of the pet rect, `_head5x` = 5x crop of the head).

## Measured: how white are these models on screen

Pixels inside the pet rect only (x 700..970, y 1150..1620):

| model | ink px | pure white | > 225 | mean lum | mean sat |
|---|---|---|---|---|---|
| built-in `testchar.glb` | 22,362 | 5.4 % | 16.2 % | 190 | 55.1 |
| `vroid_fem.glb` (converted by me) | 17,670 | **39.7 %** | **66.6 %** | 226 | 12.1 |
| `fem_vroid.vrm` (raw VRM, as shipped) | 17,738 | **42.9 %** | **71.8 %** | 228 | 10.7 |
| `AvatarSample_A.vrm` | 27,527 | 23.2 % | 32.5 % | 191 | 20.4 |
| `Avatar_Orion.vrm` | 17,089 | 10.5 % | 28.7 % | 197 | 4.7 |

Two thirds of a typical VRoid model's silhouette is at or beyond white. That is the single
biggest visual defect and it is systemic, not per-model.

---

## Ranked defects

### 1. Exposure blow-out — the renderer multiplies albedo by 1.19..1.73 with no roll-off
`screenshots: tools/blender/_work/qa/vroid_fem_glb_a.png, tools/blender/_work/qa/fem_vroid_vrm_a.png, tools/blender/_work/qa/models_montage.png`

`user/kimi-gui/src/k3d/raster.rs:495-512` computes
`shade = ambient + ndl*0.55 + rim*rim*0.38` with `ambient = 0.80`
(`user/kimi-gui/src/pet3d.rs:549`), and the final texel is `texel * shade * baseColorFactor`.
Front faces land at ≈1.185, lit grazing faces up to 1.73; anything above ~215 sRGB clips to
flat white. VRoid albedo is already 230–255 on skin, white shirts, white stockings and pale
hair, so all of it becomes one white blob — form, fold shading and colour are gone.
The Hub previews of the same models are saturated and well modelled.

Fix candidates (code side, in order of cheapness): divide the whole shaded result by ~1.19
(equivalently ambient 0.68 + ndl 0.46), add a soft roll-off such as `1 - exp(-1.35*x)`
before the clamp, or make the rim term proportional to `(1 - albedo lum)` so pale surfaces
do not bloom. My own asset works around this by exporting `baseColorFactor = 0.844` =
1/1.185, which is the exact reciprocal of the front-face shade.

### 2. The outline is a light-blue glow, and it explodes on thin/open garments
`screenshots: tools/blender/_work/qa/avatarsample_a_a.png (pale curtain behind the model), tools/blender/_work/qa/testchar_a.png (halo around limbs)`

Inverted hull, back faces pushed `OUTLINE_SCALE = 0.009` along normals
(`user/kimi-gui/src/k3d/raster.rs:68-120`, `user/kimi-gui/src/pet3d.rs:19-23`), drawn unlit
with base colour white so it renders at 1.15x its colour, `OUTLINE_COLOR = 0xb8c2d8`
= (184,194,216) → ≈(211,223,248) on screen. The source comment says "near-black with a hint
of the palette's blue"; the value is a light blue-grey. On the dark UI it reads as a glow
halo around every limb. On a garment made of two thin open shells (AvatarSample_A's
cardigan) the 9 mm inflation turns the shell into a 9 mm-thick pale slab sticking out
sideways — a large light-blue curtain behind the character.

Fix candidates: use a dark value (e.g. 0x2a3346) or keep the light value but only where the
model is dark; make the hull thickness view-space constant instead of model-space
(`OUTLINE_SCALE` in pixels / view depth) so it does not scale with the model; skip the hull
for faces whose normal is nearly perpendicular to the view (that is what creates the
curtain); draw the hull only where a depth/normal discontinuity exists (Sobel mask) rather
than for the whole mesh.

### 3. Realistic avatars become unreadable at pet scale — a framing rule, not a bug
`screenshots: tools/blender/_work/qa/avatarsample_a_zoom.png, tools/blender/_work/qa/fem_vroid_vrm_zoom.png`

The pet rect is 176 logical px tall; an 8-head VRoid model gives a ~26–30 px face and ~5 px
eyes, so the face reads as a white blob with two brown dots and the mouth vanishes. The
built-in character is 3.7 heads tall and its face is ~30 px wide *by design*, which is why it
still reads at 1x. This is a proportion/scale mismatch that no shading fix solves.

Fix candidates: add a per-model framing option (fit the *head* rather than the whole body —
i.e. a "bust" mode), or apply a default `head_scale` for models whose head-to-height ratio
is below ~1/6, or recommend chibi/VRoid "anime" presets in the Hub UI. Do not change the
asset side.

### 4. Texture-skip rules silently flatten a model to its base colour
`screenshots: tools/blender/_work/qa/orion_a.png (thick black edges + black wireframe overlay), plus the mechanism documented at user/kimi-gui/src/k3d/gltf.rs:34-51`

Declared limits: interlaced PNG, colour types other than RGB/RGBA, 16-bit channels,
external-URI or JPEG images, and images above 4096 px on a side are all skipped, leaving
`baseColorFactor` as flat colour. None of the six models I tested actually hit these rules —
I audited every embedded image (`tools/blender/_work/qa/tex_audit.py`, GLBs pulled to
`tools/blender/_work/qa/glb/`): all are valid non-interlaced 8-bit RGB/RGBA PNGs, up to
2048². So the pale look is *not* a skipped texture; it is defect 1. Worth logging anyway,
because a skipped texture is the most likely cause of future "everything is one flat colour"
reports, and the loader gives no feedback — it should write a line into `load_diag.txt`
(`texture_skipped=reason`).

### 5. Nothing grounds the character — no floor, no contact shadow, and the idle bob lifts it
`screenshots: tools/blender/_work/qa/testchar_a.png, tools/blender/_work/qa/vroid_fem_glb_a.png (both: feet end in mid-air over the app grid)`

The pet layer composites the model with no ground plane and no shadow, and the idle
animation changes 7.7k–17k px between frames 2 s apart, so the feet visibly slide. On a
bright wallpaper the model looks pasted on. The asset itself is correct: feet at y = 0
exactly.

Fix candidates: draw a squash-and-stretch-free soft ellipse shadow into the offscreen target
under the model (radius ∝ bbox width, alpha ∝ 1 - height/jump), and fade it while the bob is
at its apex. My `assets/models/testchar_contact.png` shows the intended look.

### 6. VRM 0.x MToon tints are ignored, so converted models read paler than their Hub page
`screenshots: tools/blender/_work/qa/fem_vroid_vrm_a.png vs the Hub portrait tools/blender/_work/qa/miku_portrait.png`

MToon's `_Color` is a multiply tint on top of the texture; standard glTF has no equivalent,
so the loader ignores it and the model reads washed out. My converter bakes `_Color` into
`baseColorFactor` when it can, but with 4 texture slots and 9+ source materials it has to
give some up. Related to defect 1 but additive: the same VRoid model is pale both from the
shade multiply and from the missing tint.

### 7. Small atlas patches sample the wrong place on device (found with my own asset)
`screenshots: tools/blender/assets/models/testchar_before_after.png (the AFTER panel's feet are white; they should be coral)`

The shoe triangles carry `TEXCOORD_0` u 0.914..0.993, v 0.858..0.977 — the shoe patch of a
256² atlas, which is coral there (207,83,70) when sampled with row = v*h. On device those
pixels come out (190,202,214): exactly the value at the v-mirrored location (row = (1-v)*h),
which happens to be the sock/leg patch. The legs themselves sample correctly (knee trim at
the right height), so it is not a global v flip. The same GLB renders coral shoes in Blender
and in my runtime-emulating preview, the device has the new file (md5 `71cb7633…`, 138,412 B)
and reloaded it (`load_diag.txt`: `err=0 loaded=1 verts=931 …`). My best guess is precision in
the runtime's texture path for very small UV regions (the shoe patch is 24x40 of 256, i.e.
12x20 texels after the 128² downsample). Needs someone who can instrument
`user/kimi-gui/src/k3d/gltf.rs` (texture upload) and `user/kimi-gui/src/k3d/raster.rs` (UV
interpolation); it is not fixable from `tools/blender/` without knowing which convention the
sampler uses. Practical workaround for asset authors: keep every atlas patch ≥ 32x32 texels
and avoid sharing an atlas edge between two very different colours.

---

## The built-in character: three cheap changes, before/after

`screenshot: assets/models/testchar_before_after.png` (before `tools/blender/_work/qa/testchar_a.png`, after `tools/blender/_work/qa/tc_new2.png`)

The character was already the most legible model of the five, so the work was to remove the
three things that made it look like a placeholder. All three cost **zero** vertices and
triangles (still 931 verts / 1,310 tris / 1 material / 256² texture).

1. **Rest pose: T-pose → 42 deg A-pose** (`ARM_PIVOT = (0.130, 1.005)`, `ARM_TILT`,
   `arm_rest()`, `_arm_pt()`). The runtime only adds an idle bob on top of the rest pose, so
   the T-pose *was* the home-screen pose and it read as an unrigged mannequin. Rotating the
   mesh stations and the six arm bones about the shoulder gives a relaxed idle, narrows the
   bbox to ±0.599 (better framing) and leaves the silhouette readable.
2. **Eyes redrawn for 11 px** (`paint_eye`). The old eye was a white ring with a big white
   rectangle in the middle, which looked like a sticker. Now the iris is large enough to be
   clipped by the eye outline (x-radius 0.520 > 0.5), with a limbal ring, a soft bounce
   crescent, one small catch-light, an upper lash line and a faint lower lid. At 1x it reads
   as a glossy anime eye instead of a white oval.
3. **Device-safe exposure + palette** (`EXPOSURE = 1/1.185` written into `baseColorFactor`
   via a `ShaderNodeMix` multiply node). Instead of pre-dimming the artwork (which turned the
   palette dull and tan) the material now divides out exactly the runtime's front-face shade,
   so the painted colours appear as painted and nothing clips. Palette cooled/separated at the
   same time: cool white blouse vs warm skin, mint-teal bob, amber irises.

Bonus fixes found while doing the above: the hair was a skullcap (the dome ellipsoid
collapsed inside the scalp at the temples, leaving the fringe edge sitting above the brows
like a crown) — now a bob with a proper hairline at 1.418 and a 16 mm sawtooth; and the leg
UVs were vertically inverted, so the white sock texture sat on the thigh and the shins were
bare — the socks now correctly run ankle to just under the knee with the coral trim at
0.425..0.460 and the coral shoes below.