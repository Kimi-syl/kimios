//! Software triangle rasteriser: transform, near-plane clip, setup, fill, depth
//! test, texture sample, alpha test/blend.
//!
//! Draws into an offscreen [`Target`] sized to the pet's display rect, so cost
//! scales with the character's on-screen size rather than the framebuffer.
//!
//! Pipeline per triangle:
//!   skinned vertex -> clip space -> near clip -> project -> cull -> fill
//! Depth is u16 fixed point. Textures are nearest-neighbour, matching the GUI.
//! Interpolated attributes are perspective-correct (they carry `1/w`).

use super::model::{AlphaMode, Material, ModelArena, Primitive, Texture, NO_TEXTURE};
use super::{Mat4, Target, Vec3, Vec4};

/// Near plane epsilon in clip space.
const NEAR_EPS: f32 = 1e-4;

/// Roll-off for the light sum. The raw sum is
/// `ambient + ndl*0.55 + rim*rim*0.38`, which spans 0.80 (grazing, no key light)
/// to 1.73 (fully lit, edge-on), so pale albedo clipped to flat white: a VRoid
/// skin texel of 240 landed at 284. `1 - exp(-k*x)` with `k = ln 5 / 0.80` fixes
/// that at the two ends that matter:
///   * `x = 0.80` maps to exactly 0.80 (identity), so the ambient floor and every
///     shadow keep the value they had ??nothing goes muddy;
///   * `x = 1.73` maps to 0.969, so the brightest texel of any albedo peaks at
///     247 and *cannot* clip;
///   * the curve is strictly increasing, so shade ordering is preserved (a
///     dimmer face is still dimmer), unlike a hard clamp.
/// Chosen over dividing by 1.19 because a fixed divisor still clips 255/1.19+rim
/// and would darken the shadows along with the highlights.
const LIGHT_ROLLOFF_K: f32 = 2.011_797_2; // ln 5 / 0.80

/// `e^-x` for `x >= 0`, without libm (`no_std` target). Halve the argument eight
/// times, use the 5th-order series where it is exact to ~1e-7, square back.
#[inline]
fn exp_neg(x: f32) -> f32 {
    let t = x * (1.0 / 256.0);
    let mut y = 1.0
        - t * (1.0
            - t * (0.5 - t * (0.166_666_67 - t * (0.041_666_668 - t * 0.008_333_334))));
    y *= y;
    y *= y;
    y *= y;
    y *= y;
    y *= y;
    y *= y;
    y *= y;
    y *= y;
    y
}

/// Map the raw light sum onto `[0, 0.969]`. See [`LIGHT_ROLLOFF_K`].
/// 0 where the shaded MToon colour wins, 1 where the lit colour does, with a
/// smoothstep between so the terminator follows the light instead of an edge.
#[inline]
fn toon_ramp(ndl: f32) -> f32 {
    let t = (ndl - MTOON_TOON_LOW) / (MTOON_TOON_HIGH - MTOON_TOON_LOW);
    let t = if t < 0.0 {
        0.0
    } else if t > 1.0 {
        1.0
    } else {
        t
    };
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn light_rolloff(x: f32) -> f32 {
    1.0 - exp_neg(LIGHT_ROLLOFF_K * x)
}

/// Faces whose normal is within this much of perpendicular to the view are
/// dropped by the outline pass: inflating an edge-on face does not widen the
/// silhouette, it pushes a sliver of the back surface towards the lens, and a
/// garment built from thin open shells then paints as the wide pale slab that
/// read as a "curtain".
const OUTLINE_MIN_SLOPE: f32 = 0.139_173; // sin 8°

/// Between [`OUTLINE_MIN_SLOPE`] and this, the inflation ramps up instead of
/// switching on. A hard cut left the rim dotted wherever a sleeve curved away
/// from the lens (the faces straddling the threshold alternated between "full
/// hull" and "gone"); a ramp keeps the ring continuous.
const OUTLINE_FULL_SLOPE: f32 = 0.342_020; // sin 20°

/// Faces smaller than this many pixels are skipped by the outline pass.
///
/// A ruffle, a sleeve seam or a pleat fold on a 176-pixel-tall avatar covers a
/// handful of pixels; its inverted hull is bigger than the feature itself, so the
/// outline turns the garment into a grey blob. Dropping those faces keeps the
/// silhouette line and lets the small folds read as the shading they are.
const OUTLINE_AREA_MIN: f32 = 3.0;

/// How much of the outline tint is given back on bright albedo.
///
/// One flat `darken` factor cannot serve both ends: at 0.58 a white cardigan rim
/// stays at ~150 (a pale curtain behind the model), while a dark skirt rim falls to
/// near-black. Fading the factor by the *local* albedo makes the rim track a
/// roughly constant target value instead — dark hair keeps a dim rim
/// (`darken`, ~0.58), white cloth gets a much subtler one (0.58 x 0.58 = 0.34).
const OUTLINE_BRIGHT_FALLOFF: f32 = 0.42;

/// VRM MToon two-tone: N.L where the shaded colour has fully taken over and
/// where the lit colour has.  The band between the two is smooth (see
/// [`toon_ramp`]) rather than a threshold, because a hard terminator on a
/// 176-pixel avatar reads as a seam rather than as shading.
const MTOON_TOON_LOW: f32 = 0.15;
const MTOON_TOON_HIGH: f32 = 0.45;

/// Post-transform vertex in screen space.
#[derive(Clone, Copy, Default)]
pub struct ScreenVert {
    pub x: f32,
    pub y: f32,
    /// Normalised depth in [0, 1] (0 = near).
    pub z: f32,
    /// Reciprocal clip-space w.
    pub inv_w: f32,
    /// `uv * inv_w`.
    pub uv: [f32; 2],
    /// `normal * inv_w` (world space).
    pub normal: Vec3,
}

#[derive(Clone, Copy)]
struct ClipVert {
    pos: Vec4,
    uv: [f32; 2],
    normal: Vec3,
}

/// Per-frame draw parameters.
pub struct DrawParams<'a> {
    pub target: &'a mut Target<'a>,
    pub arena: &'a ModelArena,
    /// model -> clip.
    pub mvp: Mat4,
    /// Skinning matrices per joint, or `None` for a rigid mesh.
    pub skin: Option<&'a [Mat4]>,
    /// Normalised direction towards the key light.
    pub light: Vec3,
    /// Ambient term (floor for lit materials, base for unlit ones).
    pub ambient: f32,
    /// Camera forward direction, used for the rim term.
    pub view_dir: Vec3,
    /// Overrides material colour, for flat debug shading.
    pub flat_color: Option<u32>,
    /// Per-vertex morph deltas for this frame (expressions), indexed by vertex.
    pub morph: Option<&'a [Vec3]>,
}

#[derive(Clone, Copy, Default)]
pub struct DrawStats {
    pub triangles: u32,
    pub drawn: u32,
    pub pixels: u32,
    pub clipped: u32,
}

/// Inverted-hull outline pass: draws only back faces, expanded along their
/// normals, in a flat colour. The model then draws over it, leaving a crisp
/// silhouette ring ??the classic cel-shading look, at one extra pass.
///
/// Call this *before* [`draw`] on the same target.
///
/// `darken` scales the primitive's own albedo (texture ? base colour), so the rim
/// is a darker version of the local colour rather than one flat tone; `view_dir`
/// is the camera forward direction, used to drop edge-on faces that would smear.
#[allow(clippy::too_many_arguments)]
pub fn draw_outline(
    target: &mut Target<'_>,
    arena: &ModelArena,
    mvp: Mat4,
    skin: Option<&[Mat4]>,
    morph: Option<&[Vec3]>,
    expand: f32,
    view_dir: Vec3,
    darken: f32,
) {
    if expand <= 0.0 {
        return;
    }
    let light = Vec3::new(0.0, 1.0, 0.0);
    let mut stats = DrawStats::default();

    for p in 0..arena.primitive_count {
        let prim = arena.primitives[p];
        // The hull carries the model's own albedo, darkened, so a white garment
        // gets a grey rim and a dark skirt gets a darker one.
        let mut mat = Material {
            base_color: [1.0, 1.0, 1.0, 1.0],
            texture: NO_TEXTURE,
            alpha_mode: AlphaMode::Mask,
            alpha_cutoff: 0.5,
            double_sided: true,
            unlit: true,
            ..Material::default()
        };
        if arena.material_count > 0 {
            let src = arena.materials[(prim.material as usize).min(arena.material_count - 1)];
            mat.base_color = src.base_color;
            mat.texture = src.texture;
        }
        let tex = if mat.texture != NO_TEXTURE {
            arena.textures.get(mat.texture as usize).filter(|t| t.loaded)
        } else {
            None
        };
        let first = prim.first_index as usize;
        let count = prim.index_count as usize;
        let mut i = 0usize;
        while i + 2 < count {
            let ia = arena.indices[first + i] as usize;
            let ib = arena.indices[first + i + 1] as usize;
            let ic = arena.indices[first + i + 2] as usize;
            i += 3;
            let (Some(va), Some(vb), Some(vc)) = (
                arena.vertices.get(ia),
                arena.vertices.get(ib),
                arena.vertices.get(ic),
            ) else {
                continue;
            };
            let base = primitive_joint_base(arena, &prim);
            let (pa, na) = skinned(morphed(va.pos, ia, morph), va.normal, va.joints, va.weights, skin, base);
            let (pb, nb) = skinned(morphed(vb.pos, ib, morph), vb.normal, vb.joints, vb.weights, skin, base);
            let (pc, nc) = skinned(morphed(vc.pos, ic, morph), vc.normal, vc.joints, vc.weights, skin, base);
            // Drop faces that are edge-on to the camera, and ramp the inflation
            // back in as the face turns towards the lens.
            let face_n = pb.sub(pa).cross(pc.sub(pa)).normalised();
            let slope = crate::k3d::abs(face_n.dot(view_dir));
            if slope < OUTLINE_MIN_SLOPE {
                continue;
            }
            let t = (slope - OUTLINE_MIN_SLOPE) / (OUTLINE_FULL_SLOPE - OUTLINE_MIN_SLOPE);
            let ramp = if t > 1.0 {
                1.0
            } else if t < 0.0 {
                0.0
            } else {
                t
            };
            let expand = expand * (0.65 + 0.35 * ramp);
            // Push each vertex out along its own normal.
            let pa = pa.add(na.normalised().scale(expand));
            let pb = pb.add(nb.normalised().scale(expand));
            let pc = pc.add(nc.normalised().scale(expand));

            let tri = [clip(mvp, pa, na, va.uv), clip(mvp, pb, nb, vb.uv), clip(mvp, pc, nc, vc.uv)];
            let mut poly = [ClipVert {
                pos: Vec4::new(0.0, 0.0, 0.0, 0.0),
                uv: [0.0; 2],
                normal: Vec3::ZERO,
            }; 4];
            let n = clip_near(&tri, &mut poly);
            if n < 3 {
                continue;
            }
            let mut sv = [ScreenVert::default(); 4];
            let mut visible = true;
            for k in 0..n {
                match project(&poly[k], target.w, target.h) {
                    Some(s) => sv[k] = s,
                    None => {
                        visible = false;
                        break;
                    }
                }
            }
            if !visible {
                continue;
            }
            for k in 1..n - 1 {
                let a = sv[0];
                let b = sv[k];
                let c = sv[k + 1];
                let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
                if area == 0.0 || area.is_nan() {
                    continue;
                }
                // Keep back faces only (`draw` keeps the opposite winding).
                if area < 0.0 {
                    continue;
                }
                // Sub-pixel faces get no hull: their ruffle/seam expansion is
                // wider than the feature and would read as a blob.
                if area < OUTLINE_AREA_MIN {
                    continue;
                }
                fill(
                    target,
                    &a,
                    &b,
                    &c,
                    area,
                    light,
                    1.0,
                    view_dir,
                    &mat,
                    tex,
                    None,
                    None,
                    darken,
                    true,
                    &mut stats,
                );
            }
        }
    }
}
/// Project one world-space point into target pixel space, for effects that need
/// to know where a body part landed without a second render pass (the contact
/// shadow needs the feet). `None` when the point is behind the near plane.
pub fn project_point(mvp: Mat4, p: Vec3, w: usize, h: usize) -> Option<(f32, f32)> {
    let c = clip(mvp, p, Vec3::new(0.0, 0.0, 1.0), [0.0, 0.0]);
    let s = project(&c, w, h)?;
    Some((s.x, s.y))
}

/// Rasterise every primitive in the model.
pub fn draw(params: DrawParams<'_>) -> DrawStats {
    let DrawParams {
        target,
        arena,
        mvp,
        skin,
        light,
        ambient,
        view_dir,
        flat_color,
        morph,
    } = params;

    let mut stats = DrawStats::default();

    for p in 0..arena.primitive_count {
        let prim = arena.primitives[p];
        if arena.material_count == 0 {
            break;
        }
        let mat = arena.materials[(prim.material as usize).min(arena.material_count - 1)];
        let tex = if mat.texture != NO_TEXTURE {
            arena.textures.get(mat.texture as usize).filter(|t| t.loaded)
        } else {
            None
        };
        // MToon's shade multiply texture, when the file carries one. It tints
        // the shaded side of the two-tone split, so it lives with the albedo.
        let shade_tex = if mat.shade_texture != NO_TEXTURE {
            arena
                .textures
                .get(mat.shade_texture as usize)
                .filter(|t| t.loaded)
        } else {
            None
        };

        let first = prim.first_index as usize;
        let count = prim.index_count as usize;
        let mut i = 0usize;
        while i + 2 < count {
            let ia = arena.indices[first + i] as usize;
            let ib = arena.indices[first + i + 1] as usize;
            let ic = arena.indices[first + i + 2] as usize;
            i += 3;
            stats.triangles += 1;

            let (Some(va), Some(vb), Some(vc)) = (
                arena.vertices.get(ia),
                arena.vertices.get(ib),
                arena.vertices.get(ic),
            ) else {
                continue;
            };

            let base = primitive_joint_base(arena, &prim);
            let (pa, na) = skinned(morphed(va.pos, ia, morph), va.normal, va.joints, va.weights, skin, base);
            let (pb, nb) = skinned(morphed(vb.pos, ib, morph), vb.normal, vb.joints, vb.weights, skin, base);
            let (pc, nc) = skinned(morphed(vc.pos, ic, morph), vc.normal, vc.joints, vc.weights, skin, base);

            let tri = [
                clip(mvp, pa, na, va.uv),
                clip(mvp, pb, nb, vb.uv),
                clip(mvp, pc, nc, vc.uv),
            ];

            // Near-plane clip, then project.
            let mut poly = [ClipVert {
                pos: Vec4::new(0.0, 0.0, 0.0, 0.0),
                uv: [0.0; 2],
                normal: Vec3::ZERO,
            }; 4];
            let n = clip_near(&tri, &mut poly);
            if n < 3 {
                stats.clipped += 1;
                continue;
            }
            let mut sv = [ScreenVert::default(); 4];
            let mut visible = true;
            for k in 0..n {
                match project(&poly[k], target.w, target.h) {
                    Some(s) => sv[k] = s,
                    None => {
                        visible = false;
                        break;
                    }
                }
            }
            if !visible {
                stats.clipped += 1;
                continue;
            }

            for k in 1..n - 1 {
                let a = sv[0];
                let b = sv[k];
                let c = sv[k + 1];
                // Screen-space area. Clip-space Y-up is flipped into Y-down screen
                // space, so front faces (CCW in model space) come out negative.
                let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
                if area == 0.0 || area.is_nan() {
                    continue;
                }
                if !mat.double_sided && area > 0.0 {
                    continue;
                }
                if fill(
                    target,
                    &a,
                    &b,
                    &c,
                    area,
                    light,
                    ambient,
                    view_dir,
                    &mat,
                    tex,
                    shade_tex,
                    flat_color,
                    1.0,
                    false,
                    &mut stats,
                ) {
                    stats.drawn += 1;
                }
            }
        }
    }
    stats
}


/// Apply this frame's morph deltas (facial expressions) to a base position.
#[inline]
fn morphed(pos: [f32; 3], vertex: usize, morph: Option<&[Vec3]>) -> [f32; 3] {
    match morph {
        Some(deltas) => match deltas.get(vertex) {
            Some(d) => [pos[0] + d.x, pos[1] + d.y, pos[2] + d.z],
            None => pos,
        },
        None => pos,
    }
}

#[inline]
fn skinned(
    pos: [f32; 3],
    normal: [f32; 3],
    joints: [u16; 4],
    weights: [f32; 4],
    skin: Option<&[Mat4]>,
    // First joint matrix of this primitive's skin: vertex joint indices are
    // relative to their own skin, not the global joint table.
    joint_base: usize,
) -> (Vec3, Vec3) {
    let p = Vec3::new(pos[0], pos[1], pos[2]);
    let n = Vec3::new(normal[0], normal[1], normal[2]);
    let Some(mats) = skin else {
        return (p, n);
    };
    let mut out_p = Vec3::ZERO;
    let mut out_n = Vec3::ZERO;
    let mut total = 0.0f32;
    for k in 0..4 {
        let w = weights[k];
        if w <= 0.0 {
            continue;
        }
        let Some(m) = mats.get(joint_base + joints[k] as usize) else {
            continue;
        };
        out_p = out_p.add(m.transform_point(p).scale(w));
        out_n = out_n.add(m.transform_vec(n).scale(w));
        total += w;
    }
    if total <= 0.0 {
        (p, n)
    } else {
        (out_p, out_n)
    }
}

/// First joint matrix for a primitive: its skin's offset, or 0 when rigid.
#[inline]
fn primitive_joint_base(arena: &ModelArena, prim: &Primitive) -> usize {
    if prim.skin >= 0 && (prim.skin as usize) < arena.skin_count {
        arena.skins[prim.skin as usize].first_joint as usize
    } else {
        0
    }
}

#[inline]
fn clip(mvp: Mat4, p: Vec3, n: Vec3, uv: [f32; 2]) -> ClipVert {
    ClipVert {
        pos: mvp.transform_vec4(Vec4::new(p.x, p.y, p.z, 1.0)),
        uv,
        normal: n,
    }
}

/// Sutherland-Hodgman against `w >= NEAR_EPS`, writing at most 4 vertices.
fn clip_near(input: &[ClipVert; 3], out: &mut [ClipVert; 4]) -> usize {
    let mut count = 0usize;
    for i in 0..3 {
        let a = input[i];
        let b = input[(i + 1) % 3];
        let da = a.pos.w - NEAR_EPS;
        let db = b.pos.w - NEAR_EPS;
        if da >= 0.0 && count < 4 {
            out[count] = a;
            count += 1;
        }
        if (da >= 0.0) != (db >= 0.0) && count < 4 {
            let t = da / (da - db);
            out[count] = ClipVert {
                pos: lerp4(a.pos, b.pos, t),
                uv: [
                    a.uv[0] + (b.uv[0] - a.uv[0]) * t,
                    a.uv[1] + (b.uv[1] - a.uv[1]) * t,
                ],
                normal: lerp3(a.normal, b.normal, t),
            };
            count += 1;
        }
    }
    count
}

#[inline]
fn lerp4(a: Vec4, b: Vec4, t: f32) -> Vec4 {
    a.add(b.sub(a).scale(t))
}

#[inline]
fn lerp3(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a.add(b.sub(a).scale(t))
}

#[inline]
fn project(c: &ClipVert, w: usize, h: usize) -> Option<ScreenVert> {
    if c.pos.w <= NEAR_EPS {
        return None;
    }
    let inv_w = 1.0 / c.pos.w;
    Some(ScreenVert {
        x: (c.pos.x * inv_w * 0.5 + 0.5) * w as f32,
        // Clip space is Y-up; the GUI's screen space is Y-down.
        y: (0.5 - c.pos.y * inv_w * 0.5) * h as f32,
        z: c.pos.z * inv_w,
        inv_w,
        // Pre-multiply by 1/w so plain screen-space barycentrics give the
        // perspective-correct attribute after dividing by the interpolated 1/w.
        uv: [c.uv[0] * inv_w, c.uv[1] * inv_w],
        normal: c.normal.scale(inv_w),
    })
}

#[allow(clippy::too_many_arguments)]
fn fill(
    target: &mut Target<'_>,
    a: &ScreenVert,
    b: &ScreenVert,
    c: &ScreenVert,
    area: f32,
    light: Vec3,
    ambient: f32,
    view_dir: Vec3,
    mat: &Material,
    tex: Option<&Texture>,
    shade_tex: Option<&Texture>,
    flat_color: Option<u32>,
    albedo_scale: f32,
    outline: bool,
    stats: &mut DrawStats,
) -> bool {
    let inv_area = 1.0 / area;

    let min_x = a.x.min(b.x).min(c.x).max(0.0) as i32;
    let max_x = a.x.max(b.x).max(c.x).min(target.w as f32 - 1.0) as i32;
    let min_y = a.y.min(b.y).min(c.y).max(0.0) as i32;
    let max_y = a.y.max(b.y).max(c.y).min(target.h as f32 - 1.0) as i32;
    if min_x > max_x || min_y > max_y {
        return false;
    }

    let w = target.w;
    let mut pixels = 0u32;
    for py in min_y..=max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;

            // Edge functions. For triangle (a,b,c) the barycentric weight of `a`
            // is E(b,c,p)/area and of `c` is E(a,b,p)/area.
            let wc = ((b.x - a.x) * (fy - a.y) - (fx - a.x) * (b.y - a.y)) * inv_area;
            let wa = ((c.x - b.x) * (fy - b.y) - (fx - b.x) * (c.y - b.y)) * inv_area;
            let wb = 1.0 - wa - wc;
            if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                continue;
            }

            let z = a.z * wa + b.z * wb + c.z * wc;
            if !(0.0..=1.0).contains(&z) {
                continue;
            }
            let di = py as usize * w + px as usize;
            let depth = (z * 65535.0) as u16;
            if depth >= target.depth[di] {
                continue;
            }

            let inv_w = a.inv_w * wa + b.inv_w * wb + c.inv_w * wc;
            if inv_w <= 0.0 {
                continue;
            }
            let iw = 1.0 / inv_w;
            let u = (a.uv[0] * wa + b.uv[0] * wb + c.uv[0] * wc) * iw;
            let v = (a.uv[1] * wa + b.uv[1] * wb + c.uv[1] * wc) * iw;

            let texel = match tex {
                Some(t) => t.sample(u, v),
                None => [255, 255, 255, 255],
            };
            let alpha = (texel[3] as f32 / 255.0) * mat.base_color[3];
            match mat.alpha_mode {
                AlphaMode::Opaque | AlphaMode::Mask => {
                    if alpha < mat.alpha_cutoff {
                        continue;
                    }
                }
                AlphaMode::Blend => {
                    if alpha <= 0.004 {
                        continue;
                    }
                }
            }

            let (r, g, bl) = if let Some(flat) = flat_color {
                (
                    ((flat >> 16) & 0xff) as f32,
                    ((flat >> 8) & 0xff) as f32,
                    (flat & 0xff) as f32,
                )
            } else {
                let mut albedo = [
                    texel[0] as f32 * mat.base_color[0],
                    texel[1] as f32 * mat.base_color[1],
                    texel[2] as f32 * mat.base_color[2],
                ];
                let shade = if mat.unlit {
                    // Unlit means *no* shading: exact albedo, no ambient gain.
                    1.0
                } else {
                    let nx = (a.normal.x * wa + b.normal.x * wb + c.normal.x * wc) * iw;
                    let ny = (a.normal.y * wa + b.normal.y * wb + c.normal.y * wc) * iw;
                    let nz = (a.normal.z * wa + b.normal.z * wb + c.normal.z * wc) * iw;
                    let n = Vec3::new(nx, ny, nz).normalised();
                    let ndl = n.dot(light).max(0.0);
                    // MToon two-tone: the shaded side is the same albedo tinted by
                    // `shade_color` (and the shade texture, when the file has one),
                    // blended in on the shadow side of the N.L band.  Anime models
                    // are authored against this term - without it every VRoid
                    // avatar renders flat and pale, because the loader used to send
                    // all of them down the unlit path.
                    if mat.shade_color[0] < 1.0
                        || mat.shade_color[1] < 1.0
                        || mat.shade_color[2] < 1.0
                        || shade_tex.is_some()
                    {
                        let toon = toon_ramp(ndl);
                        let stex = match shade_tex {
                            Some(t) => t.sample(u, v),
                            None => [255, 255, 255, 255],
                        };
                        for c in 0..3 {
                            // MToon authors `shade_color` as a *linear-light*
                            // multiply, but the sampler hands back the sRGB
                            // bytes the PNG stored, so multiplying the two
                            // directly double-darkens the shadow side: 0.81
                            // authored reads as ~0.66 once re-encoded, which
                            // turned VRoid skin into flat mauve.  sqrt() is the
                            // 1/2.2 re-encode folded into a single multiply.
                            let sc = super::sqrt(mat.shade_color[c]);
                            let shaded = albedo[c] * sc * (stex[c] as f32 / 255.0);
                            albedo[c] = shaded + (albedo[c] - shaded) * toon;
                        }
                    }
                    // Rim/fresnel term: lifts the silhouette, which reads as a
                    // stylised outline without a second render pass.
                    let ndv = super::abs(n.dot(view_dir));
                    let rim = (1.0 - ndv).max(0.0);
                    // One curve over the whole sum, so the ordering of faces is
                    // preserved and nothing can clip. See [`LIGHT_ROLLOFF_K`].
                    light_rolloff(ambient + ndl * 0.55 + rim * rim * 0.38)
                };
                // The inverted hull carries the model's own albedo, so the rim
                // colour has to be chosen per texel: a flat factor leaves white
                // cloth pale enough to read as a slab behind thin garments, while
                // dark hair needs all of its factor to stay visible at all.
                let tint = if outline {
                    let al = (0.299 * albedo[0] + 0.587 * albedo[1] + 0.114 * albedo[2]) / 255.0;
                    albedo_scale * (1.0 - OUTLINE_BRIGHT_FALLOFF * al.min(1.0))
                } else {
                    albedo_scale
                };
                (
                    albedo[0] * shade * tint,
                    albedo[1] * shade * tint,
                    albedo[2] * shade * tint,
                )
            };

            let src = (clamp_u8(r) << 16) | (clamp_u8(g) << 8) | clamp_u8(bl);
            if mat.alpha_mode == AlphaMode::Blend && alpha < 0.996 {
                let dst = target.color[di];
                let dr = ((dst >> 16) & 0xff) as f32;
                let dg = ((dst >> 8) & 0xff) as f32;
                let db = (dst & 0xff) as f32;
                let sr = ((src >> 16) & 0xff) as f32;
                let sg = ((src >> 8) & 0xff) as f32;
                let sb = (src & 0xff) as f32;
                target.color[di] = (clamp_u8(dr + (sr - dr) * alpha) << 16)
                    | (clamp_u8(dg + (sg - dg) * alpha) << 8)
                    | clamp_u8(db + (sb - db) * alpha);
            } else {
                target.color[di] = src;
            }
            target.depth[di] = depth;
            pixels += 1;
        }
    }
    stats.pixels += pixels;
    pixels > 0
}

#[inline]
fn clamp_u8(x: f32) -> u32 {
    if x <= 0.0 {
        0
    } else if x >= 255.0 {
        255
    } else {
        x as u32
    }
}
