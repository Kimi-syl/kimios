//! 3D pet renderer: owns the offscreen target and the model arena, renders the
//! character into a small buffer and blits it 1:1 into the GUI back buffer.
//!
//! Rendering offscreen at the display size is what makes software 3D affordable
//! here: a 192x256 target is ~49k pixels, versus 2.07M for the full framebuffer.

use crate::draw::Screen;
use crate::k;
use crate::k3d::model::{
    AlphaMode, LoadError, Material, ModelArena, Primitive, ReadAt, Vertex, MAX_NODES, NO_TEXTURE,
    TEX_MAX_DIM,
};
use crate::k3d::raster::{self, DrawParams, DrawStats};
use crate::k3d::anim;
use crate::k3d::model::{Node, BONE_NONE};
use crate::k3d::skin::{self, Pose, BONE_COUNT};
use crate::k3d::{Camera, Mat4, Quat, Target, Vec3, MAX_JOINTS, MAX_TRIS, MAX_VERTS};

/// Outline expansion as a fraction of the model's height. Because the camera
/// distance is proportional to the model's bounding sphere, a fixed fraction of
/// the height projects to a fixed *screen* width, whatever the model's scale: a
/// 1.63 m VRoid and a 0.9 m chibi get the same apparent rim (0.55 % of the height
/// is 8.9 mm at 1.63 m, the value the old fixed 9 mm constant was tuned for).
const OUTLINE_FRACTION: f32 = 0.0055;
/// The hull keeps this fraction of the model's own albedo, so the rim is a darker
/// version of the local colour (a white garment gets a grey rim) instead of one
/// flat pale blue that read as a glow.
const OUTLINE_DARKEN: f32 = 0.58;
/// Contact shadow: width as a fraction of the pet rect, semi-axis height in
/// *logical* pixels, and peak opacity at rest.
const SHADOW_WIDTH_FRAC: f32 = 0.66;
const SHADOW_RY_LOGICAL: f32 = 6.5;
const SHADOW_ALPHA: f32 = 0.35;
/// Hop height (metres) that fades the shadow out completely; matches the peak of
/// `bounce_offset()`.
const SHADOW_LIFT_FULL: f32 = 0.16;
/// Offscreen render target size. Fixed: the blit scales it to the pet's rect.
pub const RT_W: usize = 384;
pub const RT_H: usize = 512;

/// Target-space y of the model's feet in the last `render_frame`, or -1 when the
/// projection failed. The contact shadow anchors to it instead of guessing a
/// fraction of the rect, so it stays under the feet whatever the model's height.
static mut FEET_SY: f32 = -1.0;

static mut COLOR: [u32; RT_W * RT_H] = [0; RT_W * RT_H];
static mut DEPTH: [u16; RT_W * RT_H] = [0; RT_W * RT_H];
static mut MODEL: ModelArena = ModelArena::new();
static mut WORLD: [Mat4; MAX_NODES] = [Mat4::IDENTITY; MAX_NODES];
static mut JOINTS: [Mat4; MAX_JOINTS] = [Mat4::IDENTITY; MAX_JOINTS];
static mut TEXTURE_DATA: [[u8; TEX_MAX_DIM * TEX_MAX_DIM * 4]; 1] =
    [[0; TEX_MAX_DIM * TEX_MAX_DIM * 4]; 1];
static mut POSE: Pose = Pose {
    rotation: [Quat::IDENTITY; BONE_COUNT],
    root_y: 0.0,
    lean: 0.0,
    arm_lift: 0.0,
};
/// Per-vertex morph deltas for the current frame.
const MAX_VERTS_USIZE: usize = crate::k3d::MAX_VERTS;
static mut MORPH_DELTA: [Vec3; MAX_VERTS_USIZE] = [Vec3::ZERO; MAX_VERTS_USIZE];
static mut MORPH_ACTIVE: bool = false;

/// Set a morph target weight (0..1), e.g. a facial expression.
pub fn set_morph(index: usize, weight: f32) {
    let arena = model();
    if index < arena.morph_weights.len() {
        arena.morph_weights[index] = crate::k3d::clamp(weight, 0.0, 1.0);
    }
}

/// Clear every expression weight.
pub fn clear_morphs() {
    for w in model().morph_weights.iter_mut() {
        *w = 0.0;
    }
}

/// Recompute the per-vertex morph delta buffer from the current weights.
/// Cheap when nothing is active: one flag check.
fn update_morphs() -> Option<&'static [Vec3]> {
    let arena = model();
    if arena.morph_target_count == 0 {
        unsafe { MORPH_ACTIVE = false };
        return None;
    }
    let any = arena.morph_weights[..arena.morph_target_count]
        .iter()
        .any(|w| *w > 0.001);
    if !any {
        unsafe { MORPH_ACTIVE = false };
        return None;
    }
    unsafe {
        let deltas = &mut *core::ptr::addr_of_mut!(MORPH_DELTA);
        for d in deltas.iter_mut() {
            *d = Vec3::ZERO;
        }
        for t in 0..arena.morph_target_count {
            let weight = arena.morph_weights[t];
            if weight <= 0.001 {
                continue;
            }
            let target = arena.morph_targets[t];
            let start = target.first as usize;
            let end = (start + target.count as usize).min(arena.morph_entry_count);
            for e in &arena.morph_entries[start..end] {
                let vi = e.vertex as usize;
                if vi < deltas.len() {
                    deltas[vi] = deltas[vi].add(Vec3::new(
                        e.delta[0] * weight,
                        e.delta[1] * weight,
                        e.delta[2] * weight,
                    ));
                }
            }
        }
        MORPH_ACTIVE = true;
        Some(&(&*core::ptr::addr_of!(MORPH_DELTA))[..arena.vertex_count.min(MAX_VERTS_USIZE)])
    }
}
/// Guards the one-shot model load so a missing file is not retried every frame.
static mut LOAD_ATTEMPTED: bool = false;
/// Timestamp of the last tap, used for the hop animation.
static mut BOUNCE_START: u64 = 0;
static mut ARM_LIFT: f32 = 0.0;
/// Start time of the double-tap spin, or 0 when idle.
static mut SPIN_START: u64 = 0;
/// Yaw the user set by dragging the pet, added to the idle sway.
static mut USER_YAW: f32 = 0.0;
/// Node transforms for the current frame: the bind pose, or the sampled clip.
static mut ANIM_NODES: [Node; MAX_NODES] = [Node {
    translation: [0.0; 3],
    rotation: [0.0, 0.0, 0.0, 1.0],
    scale: [1.0; 3],
    parent: -1,
    mesh: -1,
    skin: -1,
    bone: BONE_NONE,
}; MAX_NODES];
/// Seconds since the clip started, advanced per frame while a clip plays.
static mut ANIM_TIME: f32 = 0.0;

/// Set the drag-controlled yaw (radians, wrapped to +/- PI).
pub fn set_user_yaw(yaw: f32) {
    let mut y = yaw;
    let tau = core::f32::consts::PI * 2.0;
    while y > core::f32::consts::PI {
        y -= tau;
    }
    while y < -core::f32::consts::PI {
        y += tau;
    }
    unsafe {
        USER_YAW = y;
    }
}

/// Current drag-controlled yaw.
pub fn user_yaw() -> f32 {
    unsafe { USER_YAW }
}

/// Begin a full-turn spin (double tap on the pet).
pub fn spin() {
    unsafe {
        SPIN_START = k::uptime_ms();
    }
}

/// Extra yaw contributed by an in-progress spin: one eased revolution.
pub fn spin_yaw(now_ms: u64) -> f32 {
    let start = unsafe { SPIN_START };
    if start == 0 {
        return 0.0;
    }
    const DUR_MS: f32 = 900.0;
    let dt = now_ms.saturating_sub(start) as f32;
    if dt >= DUR_MS {
        unsafe {
            SPIN_START = 0;
        }
        return 0.0;
    }
    let p = dt / DUR_MS;
    // Ease-out cubic, so it settles rather than stopping dead.
    let inv = 1.0 - p;
    let eased = 1.0 - inv * inv * inv;
    core::f32::consts::PI * 2.0 * eased
}

/// Trigger a short hop so tapping the 3D pet visibly responds.
pub fn bounce() {
    unsafe {
        BOUNCE_START = k::uptime_ms();
    }
    // Kick the secondary motion so limbs swing from the tap.
    skin::spring_impulse(2.5, -1.5);
}

/// Vertical offset (metres) of the current hop, 0 when idle.
fn bounce_offset() -> f32 {
    const DURATION: f32 = 0.42;
    let start = unsafe { BOUNCE_START };
    if start == 0 {
        return 0.0;
    }
    let age = k::uptime_ms().saturating_sub(start) as f32 / 1000.0;
    if age >= DURATION {
        return 0.0;
    }
    let t = age / DURATION;
    // One decaying arc.
    crate::k3d::sin(t * 3.141_592_7) * (1.0 - t) * 0.16
}

/// Load the model once: prefer `/disk/pet/model.glb`, else the placeholder cube.
fn ensure_model() {
    if model().loaded || unsafe { LOAD_ATTEMPTED } {
        return;
    }
    unsafe {
        LOAD_ATTEMPTED = true;
    }
    let err = match load_from_disk("/disk/pet/model.glb") {
        Ok(()) => 0,
        Err(e) => {
            build_cube(1.0, Vec3::new(0.0, 1.0, 0.0));
            e as u32
        }
    };
    // A model can load "successfully" with most of its primitives dropped (the
    // loader skips geometry that would exceed a budget), which renders as an
    // empty pet with no other symptom. Record what actually landed.
    write_load_diag(err);
    // Measure this rig's arm orientation once, so the pose correction works for
    // any exporter's bone axes instead of assuming one.
    unsafe {
        ARM_LIFT = skin::calibrate_arm_lift(model());
        // Bind pose for nodes the clip does not animate.
        *core::ptr::addr_of_mut!(ANIM_NODES) = model().nodes;
        ANIM_TIME = 0.0;
    }
}

/// Dump the arena counters after a load to `/disk/pet/load_diag.txt`.
///
/// Read it with
/// `adb shell run-as com.kimios.libos cat files/disk/pet/load_diag.txt`.
/// `err` is the `LoadError` discriminant (0 = the file parsed).
fn write_load_diag(err: u32) {
    const PATH: &str = "/disk/pet/load_diag.txt";
    let m = model();
    let mut buf = [0u8; 512];
    let mut n = 0usize;
    for (label, value) in [
        ("err", err),
        ("loaded", m.loaded as u32),
        ("verts", m.vertex_count as u32),
        ("indices", m.index_count as u32),
        ("prims", m.primitive_count as u32),
        ("nodes", m.node_count as u32),
        ("joints", m.joint_count as u32),
        ("skins", m.skin_count as u32),
        ("materials", m.material_count as u32),
        ("textures", m.textures.iter().filter(|t| t.loaded).count() as u32),
        ("morphs", m.morph_target_count as u32),
        ("morph_entries", m.morph_entry_count as u32),
        ("springs", m.spring_count as u32),
        ("spring_joints", m.spring_joint_count as u32),
        ("spring_colliders", m.spring_collider_count as u32),
    ] {
        for &b in label.as_bytes() {
            if n < buf.len() {
                buf[n] = b;
                n += 1;
            }
        }
        if n < buf.len() {
            buf[n] = b'=';
            n += 1;
        }
        n = push_u32(&mut buf, n, value);
        if n < buf.len() {
            buf[n] = b'\n';
            n += 1;
        }
    }
    // Texture drops are silent in the counters above (a model whose images were
    // all skipped still reports the same material count but renders flat), so
    // name the reason the first time it happens.
    let skip_count = unsafe { crate::k3d::gltf::TEX_SKIP_COUNT };
    if skip_count > 0 {
        // One `texture_skipped=<reason>` line per distinct cause, then the total.
        let n_reasons = unsafe { crate::k3d::gltf::TEX_SKIP_N };
        for k in 0..n_reasons {
            let reason = unsafe { crate::k3d::gltf::TEX_SKIP_LIST[k] };
            for &b in b"texture_skipped=" {
                if n < buf.len() {
                    buf[n] = b;
                    n += 1;
                }
            }
            for &b in reason.as_bytes() {
                if n < buf.len() {
                    buf[n] = b;
                    n += 1;
                }
            }
            if n < buf.len() {
                buf[n] = b'\n';
                n += 1;
            }
        }
        for &b in b"texture_skipped_count=" {
            if n < buf.len() {
                buf[n] = b;
                n += 1;
            }
        }
        n = push_u32(&mut buf, n, skip_count);
        if n < buf.len() {
            buf[n] = b'\n';
            n += 1;
        }
    }
    if let Some(h) = k::create(PATH) {
        k::write_file(h, 0, &buf[..n]);
        k::close(h);
    }
}

/// Append `value` as decimal digits; returns the new write position.
fn push_u32(buf: &mut [u8], mut n: usize, mut value: u32) -> usize {
    let mut digits = [0u8; 10];
    let mut d = 0usize;
    loop {
        digits[d] = b'0' + (value % 10) as u8;
        value /= 10;
        d += 1;
        if value == 0 || d == digits.len() {
            break;
        }
    }
    while d > 0 {
        d -= 1;
        if n < buf.len() {
            buf[n] = digits[d];
            n += 1;
        }
    }
    n
}

/// Host-harness entry point: load `path` and report what landed in the arena.
///
/// Returns `(error << 56) | (primitives << 32) | vertices`, so a harness can
/// assert the deduplicated vertex count without needing a device.
pub fn test_load(path: &str) -> u64 {
    let err = match load_from_disk(path) {
        Ok(()) => 0u64,
        Err(e) => e as u64,
    };
    write_load_diag(err as u32);
    let m = model();
    (err << 56) | ((m.primitive_count as u64) << 32) | (m.vertex_count as u64)
}

/// Last frame's counters, for the FPS overlay.
pub static mut LAST_STATS: DrawStats = DrawStats {
    triangles: 0,
    drawn: 0,
    pixels: 0,
    clipped: 0,
};

fn model() -> &'static mut ModelArena {
    unsafe { &mut *core::ptr::addr_of_mut!(MODEL) }
}

/// Positional reader over a KimiOS file handle, so a GLB is streamed rather than
/// read into RAM (a real VRM buffer is far larger than the user heap).
struct FileReadAt {
    handle: u64,
}

impl ReadAt for FileReadAt {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> usize {
        k::read_file(self.handle, offset as usize, buf)
    }
}

/// Load a `.glb`/`.vrm` from disk into the model arena.
///
/// Returns the loader's error so the UI can report *why* a model was rejected
/// instead of silently falling back.
pub fn load_from_disk(path: &str) -> Result<(), LoadError> {
    let Some((_, size)) = k::stat(path) else {
        return Err(LoadError::Io);
    };
    let Some(handle) = k::open(path) else {
        return Err(LoadError::Io);
    };
    let mut reader = FileReadAt { handle };
    let arena = model();
    let result = crate::k3d::gltf::load(&mut reader, size, arena);
    k::close(handle);
    result
}

/// True when a loaded model carries a skin (i.e. is a character, not a prop).
pub fn has_skin() -> bool {
    let m = model();
    m.joint_count > 0 && m.skin_count > 0
}

/// Build a procedurally textured cube of `size` metres centred at `centre`.
///
/// This exists so the whole pipeline (raster, depth, texturing, blit) can be
/// exercised before a real GLB is available.
pub fn build_cube(size: f32, centre: Vec3) -> bool {
    let m = model();
    m.reset();
    let h = size * 0.5;

    // Texture: 8x8 checker with a coloured border.
    unsafe {
        let tex = &mut TEXTURE_DATA[0];
        let dim = 64usize;
        for y in 0..dim {
            for x in 0..dim {
                let checker = ((x / 8) + (y / 8)) % 2 == 0;
                let border = x < 2 || y < 2 || x >= dim - 2 || y >= dim - 2;
                let (r, g, b) = if border {
                    (240u8, 210u8, 90u8)
                } else if checker {
                    (200, 120, 90)
                } else {
                    (70, 100, 150)
                };
                let o = (y * dim + x) * 4;
                tex[o] = r;
                tex[o + 1] = g;
                tex[o + 2] = b;
                tex[o + 3] = 255;
            }
        }
        m.textures[0].w = dim as u16;
        m.textures[0].h = dim as u16;
        m.textures[0].loaded = true;
        // Copy the generated pixels into the texture arena.
        let src = &*(core::ptr::addr_of!(TEXTURE_DATA[0]));
        for i in 0..(TEX_MAX_DIM * TEX_MAX_DIM * 4) {
            m.textures[0].rgba[i] = src[i];
        }
    }

    // Six faces, four vertices each, so normals and UVs stay per-face.
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        // +X
        ([1.0, 0.0, 0.0], [[h, -h, -h], [h, -h, h], [h, h, h], [h, h, -h]]),
        // -X
        ([-1.0, 0.0, 0.0], [[-h, -h, h], [-h, -h, -h], [-h, h, -h], [-h, h, h]]),
        // +Y
        ([0.0, 1.0, 0.0], [[-h, h, -h], [h, h, -h], [h, h, h], [-h, h, h]]),
        // -Y
        ([0.0, -1.0, 0.0], [[-h, -h, h], [h, -h, h], [h, -h, -h], [-h, -h, -h]]),
        // +Z
        ([0.0, 0.0, 1.0], [[-h, -h, h], [h, -h, h], [h, h, h], [-h, h, h]]),
        // -Z
        ([0.0, 0.0, -1.0], [[h, -h, -h], [-h, -h, -h], [-h, h, -h], [h, h, -h]]),
    ];
    let uvs: [[f32; 2]; 4] = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];

    let mut v = 0usize;
    let mut i = 0usize;
    for (normal, corners) in faces.iter() {
        for (k, corner) in corners.iter().enumerate() {
            if v >= MAX_VERTS {
                return false;
            }
            m.vertices[v] = Vertex {
                pos: [
                    corner[0] + centre.x,
                    corner[1] + centre.y,
                    corner[2] + centre.z,
                ],
                normal: *normal,
                uv: uvs[k],
                joints: [0; 4],
                weights: [0.0; 4],
            };
            v += 1;
        }
        // Two triangles per face.
        let b = (v - 4) as u32;
        for idx in [b, b + 1, b + 2, b, b + 2, b + 3] {
            if i >= MAX_TRIS {
                return false;
            }
            m.indices[i] = idx;
            i += 1;
        }
    }

    m.vertex_count = v;
    m.index_count = i;
    m.materials[0] = Material {
        base_color: [1.0, 1.0, 1.0, 1.0],
        texture: 0,
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        double_sided: true,
        unlit: false,
    };
    m.material_count = 1;
    m.primitives[0] = Primitive {
        first_index: 0,
        index_count: i as u32,
        material: 0,
        skin: -1,
    };
    m.primitive_count = 1;
    m.node_count = 0;
    m.joint_count = 0;
    m.loaded = true;
    m.recompute_bounds();
    true
}

/// Read-only view of the loaded model (for UI status text).
pub fn model_stats() -> (usize, usize, bool) {
    let m = model();
    (m.vertex_count, m.triangle_count(), m.loaded)
}

/// Render the model and blit it into the screen rectangle `(x, y, w, h)` in
/// logical coordinates. Pixels the rasteriser did not touch stay transparent.
/// Render one frame of the loaded model into the offscreen target.
///
/// Shared by the on-screen path and the host test hook, so both exercise exactly
/// the same camera, skinning, morph and raster code.
fn render_frame(arena: &ModelArena, yaw: f32, pitch: f32, bounce: f32) -> DrawStats {
    let color = unsafe { &mut *core::ptr::addr_of_mut!(COLOR) };
    let depth = unsafe { &mut *core::ptr::addr_of_mut!(DEPTH) };

    // Frame the model: fit its bounding sphere into the target's vertical FOV.
    let centre = arena.min.add(arena.max).scale(0.5);
    let extent = arena.max.sub(arena.min).scale(0.5).length().max(0.5);
    let fov = 0.62f32; // ~35 degrees
    let mut cam = Camera::new(fov, RT_W as f32 / RT_H as f32);
    cam.target = centre;
    cam.target.y -= bounce;
    cam.distance = extent * 2.2;
    cam.yaw = yaw + arena.yaw_offset;
    cam.pitch = pitch;
    cam.update(RT_W as f32 / RT_H as f32);

    let mvp = cam.proj.mul(cam.view);
    // Camera forward, for rim lighting.
    let camera_dir = Vec3::new(
        -crate::k3d::sin(cam.yaw) * crate::k3d::cos(cam.pitch),
        -crate::k3d::sin(cam.pitch),
        -crate::k3d::cos(cam.yaw) * crate::k3d::cos(cam.pitch),
    )
    .normalised();

    // Skinned models: joint matrices carry the pose, so the model matrix stays
    // identity and the vertex shader only applies `world * inverse_bind`.
    let joint_count = arena.joint_count.min(MAX_JOINTS);
    let skin_slice: Option<&[Mat4]> = if joint_count > 0 {
        unsafe {
            let world = &mut *core::ptr::addr_of_mut!(WORLD);
            let pose = &*core::ptr::addr_of!(POSE);
            let nodes = &*core::ptr::addr_of!(ANIM_NODES);
            skin::compute_world_with(arena, nodes, pose, world);
            let joints = &mut *core::ptr::addr_of_mut!(JOINTS);
            let n = skin::compute_joint_matrices(arena, world, joints);
            Some(&(&*core::ptr::addr_of!(JOINTS))[..n])
        }
    } else {
        None
    };

    let mut target = match Target::new(color, depth, RT_W, RT_H) {
        Some(t) => t,
        None => return DrawStats::default(),
    };
    target.clear(0);
    let morph = update_morphs();
    // Where the feet land on screen, for the contact shadow in `draw`.
    let feet = raster::project_point(
        mvp,
        Vec3::new(centre.x, arena.min.y, centre.z),
        RT_W,
        RT_H,
    );
    unsafe {
        FEET_SY = feet.map(|(_, y)| y).unwrap_or(-1.0);
    }
    // Cel outline first: back faces pushed out along their normals, then the
    // model draws over them and leaves a crisp silhouette ring.
    raster::draw_outline(
        &mut target,
        arena,
        mvp,
        skin_slice,
        morph,
        OUTLINE_FRACTION * (arena.max.y - arena.min.y).max(0.001),
        camera_dir,
        OUTLINE_DARKEN,
    );
    let stats = raster::draw(DrawParams {
        target: &mut target,
        arena,
        mvp,
        skin: skin_slice,
        light: Vec3::new(0.35, 0.62, 0.70).normalised(),
        view_dir: camera_dir,
        ambient: 0.80,
        flat_color: None,
        morph,
    });
    unsafe {
        LAST_STATS = stats;
    }
    stats
}

/// Host-harness hook: load a GLB from a byte slice, render one frame, and report
/// what the pipeline actually produced as a bitmask.
///
/// Bits: 0 loaded, 1 vertices, 2 triangles, 3 skin/joints, 4 morph targets,
/// 5 rasteriser saw triangles, 6 something was drawn, 7 pixels covered,
/// 8 the framebuffer is not blank, 9 a morph actually changed the image.
#[cfg(not(target_os = "none"))]
pub fn test_render(bytes: &[u8]) -> u64 {
    let arena = model();
    if let Err(e) = arena.load_from_slice(bytes) {
        // 0x100 | code, so the harness can report the exact failure.
        let code = match e {
            LoadError::BadContainer => 1u64,
            LoadError::BadJson => 2,
            LoadError::BadAccessor => 3,
            LoadError::ArenaFull => 4,
            LoadError::Unsupported => 5,
            LoadError::Io => 6,
        };
        return 0x100 | code;
    }
    let mut bits = 1u64;
    if arena.vertex_count > 0 {
        bits |= 1 << 1;
    }
    if arena.triangle_count() > 0 {
        bits |= 1 << 2;
    }
    if arena.joint_count > 0 {
        bits |= 1 << 3;
    }
    if arena.morph_target_count > 0 {
        bits |= 1 << 4;
    }
    // Skins parsed, so the harness can prove multi-skin support.
    bits |= (arena.skin_count.min(15) as u64) << 16;
    // Animation: a clip exists, and sampling it actually moves the rig.
    if anim::has_clip(arena) {
        bits |= 1 << 10;
        let mut nodes = arena.nodes;
        anim::apply(arena, 0.0, &mut nodes);
        let start = nodes;
        anim::apply(arena, anim::duration(arena) * 0.5, &mut nodes);
        let mut moved = false;
        for i in 0..arena.node_count.min(nodes.len()) {
            if nodes[i].rotation != start[i].rotation
                || nodes[i].translation != start[i].translation
                || nodes[i].scale != start[i].scale
            {
                moved = true;
                break;
            }
        }
        if moved {
            bits |= 1 << 11;
        }
        // The clip must also reach pixels, not just the node array.
        unsafe {
            ANIM_TIME = 0.0;
            let nodes = &mut *core::ptr::addr_of_mut!(ANIM_NODES);
            anim::apply(arena, 0.0, nodes);
        }
        render_frame(arena, 0.0, 0.02, 0.0);
        let h_anim0 = framebuffer_hash();
        unsafe {
            let nodes = &mut *core::ptr::addr_of_mut!(ANIM_NODES);
            anim::apply(arena, anim::duration(arena) * 0.5, nodes);
        }
        render_frame(arena, 0.0, 0.02, 0.0);
        if framebuffer_hash() != h_anim0 {
            bits |= 1 << 12;
        }
        unsafe {
            *core::ptr::addr_of_mut!(ANIM_NODES) = arena.nodes;
        }
    }

    let stats = render_frame(arena, 0.0, 0.02, 0.0);
    if stats.triangles > 0 {
        bits |= 1 << 5;
    }
    if stats.drawn > 0 {
        bits |= 1 << 6;
    }
    if stats.pixels > 0 {
        bits |= 1 << 7;
    }

    let hash = framebuffer_hash();
    if hash != 0 {
        bits |= 1 << 8;
    }

    // Prove the morph path reaches the framebuffer: set every expression to full
    // weight, re-render, and require the image to change.
    if arena.morph_target_count > 0 {
        for i in 0..arena.morph_target_count.min(arena.morph_weights.len()) {
            set_morph(i, 1.0);
        }
        render_frame(arena, 0.0, 0.02, 0.0);
        if framebuffer_hash() != hash {
            bits |= 1 << 9;
        }
        clear_morphs();
    }
    bits
}

/// Cheap FNV-ish hash of the colour target, used to detect a changed frame.
fn framebuffer_hash() -> u64 {
    unsafe {
        let colour = &*core::ptr::addr_of!(COLOR);
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut i = 0usize;
        while i < colour.len() {
            h ^= colour[i] as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
            i += 16;
        }
        h
    }
}

/// Blit the offscreen target into a screen rectangle.
pub fn draw(screen: &Screen, x: i64, y: i64, w: i64, h: i64, yaw: f32, pitch: f32) -> bool {
    ensure_model();
    let arena = model();
    if !arena.loaded || w <= 0 || h <= 0 {
        return false;
    }

    let bounce = bounce_offset();
    render_frame(arena, yaw, pitch, bounce);

    // Blit with a box filter: the render target is larger than the display rect,
    // so averaging the covered source pixels gives anti-aliased edges instead of
    // the stair-stepping a nearest-neighbour copy would produce.
    let dst = screen.back_ptr();
    let stride = screen.stride_pixels();
    let (pw, ph) = screen.physical_size();
    let px0 = screen.map_x(x);
    let py0 = screen.map_y(y);
    let px1 = screen.map_x(x + w);
    let py1 = screen.map_y(y + h);
    let dw = (px1 - px0).max(1);
    let dh = (py1 - py0).max(1);
    if dw <= 0 || dh <= 0 {
        return false;
    }

    let color = unsafe { &*core::ptr::addr_of!(COLOR) };
    let depth = unsafe { &*core::ptr::addr_of!(DEPTH) };

    // Contact shadow, composited *before* the model so the character occludes it
    // and the ellipse reads as ground rather than a sticker. Anchored to the
    // projected feet, faded by the idle hop, and restricted to its own bounding
    // box so the cost is a few hundred pixels.
    let feet_sy = unsafe { FEET_SY };
    let shadow_cy = if feet_sy >= 0.0 {
        feet_sy / RT_H as f32 * dh as f32
    } else {
        dh as f32 * 0.9
    };
    let lift = (bounce / SHADOW_LIFT_FULL).clamp(0.0, 1.0);
    let peak = SHADOW_ALPHA * (1.0 - 0.85 * lift);
    if peak > 0.004 {
        let rx = (dw as f32 * SHADOW_WIDTH_FRAC * 0.5).max(2.0);
        let ry = (SHADOW_RY_LOGICAL * (dw as f32 / w.max(1) as f32) * (1.0 - 0.35 * lift)).max(1.0);
        let oy0 = ((shadow_cy - ry) as i64).max(0);
        let oy1 = ((shadow_cy + ry) as i64 + 1).min(dh);
        let ox0 = ((dw as f32 * 0.5 - rx) as i64).max(0);
        let ox1 = ((dw as f32 * 0.5 + rx) as i64 + 1).min(dw);
        for oy in oy0..oy1 {
            let dy = py0 + oy;
            if dy < 0 || dy >= ph {
                continue;
            }
            let ny = (oy as f32 - shadow_cy) / ry;
            for ox in ox0..ox1 {
                let dx = px0 + ox;
                if dx < 0 || dx >= pw {
                    continue;
                }
                let nx = (ox as f32 - dw as f32 * 0.5) / rx;
                let rr = nx * nx + ny * ny;
                if rr >= 1.0 {
                    continue;
                }
                let a = (1.0 - rr) * crate::k3d::sqrt(1.0 - rr) * peak;
                let idx = (dy as i64 * stride + dx as i64) as isize;
                unsafe {
                    let base = *dst.offset(idx);
                    let k = 1.0 - a;
                    let r = (((base >> 16) & 0xff) as f32 * k) as u32;
                    let g = (((base >> 8) & 0xff) as f32 * k) as u32;
                    let b = ((base & 0xff) as f32 * k) as u32;
                    *dst.offset(idx) = (r << 16) | (g << 8) | b;
                }
            }
        }
    }

    for oy in 0..dh {
        let dy = py0 + oy;
        if dy < 0 || dy >= ph {
            continue;
        }
        let sy0 = (oy as u64 * RT_H as u64 / dh as u64) as usize;
        let sy1 = (((oy as u64 + 1) * RT_H as u64 / dh as u64) as usize).max(sy0 + 1);
        for ox in 0..dw {
            let dx = px0 + ox;
            if dx < 0 || dx >= pw {
                continue;
            }
            let sx0 = (ox as u64 * RT_W as u64 / dw as u64) as usize;
            let sx1 = (((ox as u64 + 1) * RT_W as u64 / dw as u64) as usize).max(sx0 + 1);

            // Average only the samples the rasteriser actually wrote.
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut n = 0u32;
            for sy in sy0..sy1.min(RT_H) {
                let row = sy * RT_W;
                for sx in sx0..sx1.min(RT_W) {
                    let si = row + sx;
                    if depth[si] == crate::k3d::DEPTH_FAR {
                        continue;
                    }
                    let c = color[si];
                    r += (c >> 16) & 0xff;
                    g += (c >> 8) & 0xff;
                    b += c & 0xff;
                    n += 1;
                }
            }

            let mut out_rgb: Option<u32> = None;
            if n > 0 {
                out_rgb = Some(((r / n) << 16) | ((g / n) << 8) | (b / n));
            }

            if let Some(rgb) = out_rgb {
                unsafe {
                    let p = dst.offset((dy * stride + dx) as isize);
                    *p = rgb & 0x00ff_ffff;
                }
            }
        }
    }
    true
}

/// Re-load the model from disk, discarding whatever is in the arena.
pub fn reload() -> bool {
    unsafe {
        LOAD_ATTEMPTED = false;
    }
    model().reset();
    ensure_model();
    model().loaded
}

/// Stream a picked `.glb`/`.vrm` into `/disk/pet/model.glb`, then reload.
///
/// Copies in 64 KiB chunks using positional reads and writes, so the file size is
/// limited by disk rather than by a RAM buffer ??real VRM models are 5-15 MB.
pub fn install_model_from(dir: &str) -> bool {
    let mut listing = [0u8; 1024];
    let Some(n) = k::listdir(dir, &mut listing) else {
        return false;
    };
    let listing = &listing[..n];
    let mut found: Option<&[u8]> = None;
    let mut off = 0usize;
    while off < listing.len() {
        let rest = &listing[off..];
        let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let name = &rest[..len];
        if name.ends_with(b".glb") || name.ends_with(b".vrm") {
            found = Some(name);
            break;
        }
        off += len + 1;
    }
    let Some(name) = found else {
        return false;
    };
    let Ok(name) = core::str::from_utf8(name) else {
        return false;
    };
    // Build "<dir>/<name>".
    let mut path = [0u8; 160];
    let mut plen = 0usize;
    for &b in dir.as_bytes() {
        if plen < path.len() {
            path[plen] = b;
            plen += 1;
        }
    }
    if plen > 0 && path[plen - 1] != b'/' && plen < path.len() {
        path[plen] = b'/';
        plen += 1;
    }
    for &b in name.as_bytes() {
        if plen < path.len() {
            path[plen] = b;
            plen += 1;
        }
    }
    let Ok(src_path) = core::str::from_utf8(&path[..plen]) else {
        return false;
    };

    let Some(handle) = k::open(src_path) else {
        return false;
    };
    k::mkdir("/disk/pet");
    let Some(out) = k::create("/disk/pet/model.glb") else {
        k::close(handle);
        return false;
    };

    // Stream in 64 KiB chunks: no size cap beyond disk.
    let mut chunk = [0u8; 65536];
    let mut offset = 0usize;
    let mut ok = true;
    loop {
        let got = k::read_file(handle, offset, &mut chunk);
        if got == 0 {
            break;
        }
        let written = k::write_file(out, offset, &chunk[..got]);
        if written != got {
            ok = false;
            break;
        }
        offset += got;
        // Sanity bound: refuse absurd files rather than filling the disk.
        if offset > 64 * 1024 * 1024 {
            ok = false;
            break;
        }
    }
    k::close(handle);
    k::close(out);
    if !ok || offset == 0 {
        return false;
    }
    reload()
}

/// Directory holding the prebundled model catalog (extracted from the APK).
pub const CATALOG_DIR: &str = "/disk/pet/catalog";
/// Directory holding models the user has installed.
pub const MODELS_DIR: &str = "/disk/pet/models";
/// Name of the currently active model, recorded as plain text.
const ACTIVE_FILE: &str = "/disk/pet/active.txt";

/// Copy a file in 64 KiB chunks (no RAM-sized buffer).
fn copy_file(src: &str, dst: &str) -> bool {
    let Some(ih) = k::open(src) else {
        return false;
    };
    if let Some(parent) = dst.rfind('/') {
        k::mkdir(&dst[..parent]);
    }
    let Some(oh) = k::create(dst) else {
        k::close(ih);
        return false;
    };
    let mut chunk = [0u8; 65536];
    let mut offset = 0usize;
    let mut ok = true;
    loop {
        let got = k::read_file(ih, offset, &mut chunk);
        if got == 0 {
            break;
        }
        if k::write_file(oh, offset, &chunk[..got]) != got {
            ok = false;
            break;
        }
        offset += got;
        if offset > 64 * 1024 * 1024 {
            ok = false;
            break;
        }
    }
    k::close(ih);
    k::close(oh);
    ok && offset > 0
}

/// List `*.glb` files in `dir` into `out` as NUL-separated names. Returns bytes written.
pub fn list_models(dir: &str, out: &mut [u8]) -> usize {
    let mut listing = [0u8; 1024];
    let Some(n) = k::listdir(dir, &mut listing) else {
        return 0;
    };
    let listing = &listing[..n];
    let mut w = 0usize;
    let mut off = 0usize;
    while off < listing.len() {
        let rest = &listing[off..];
        let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let name = &rest[..len];
        off += len + 1;
        if !name.ends_with(b".glb") && !name.ends_with(b".vrm") {
            continue;
        }
        for &b in name {
            if w < out.len() {
                out[w] = b;
                w += 1;
            }
        }
        if w < out.len() {
            out[w] = 0;
            w += 1;
        }
    }
    w
}

/// True when a model with this name is already installed.
pub fn is_installed(name: &str) -> bool {
    let mut path = [0u8; 160];
    let Some(p) = dir_path(MODELS_DIR, name, &mut path) else {
        return false;
    };
    k::stat(p).is_some()
}

fn dir_path<'a>(dir: &str, name: &str, out: &'a mut [u8; 160]) -> Option<&'a str> {
    let mut n = 0usize;
    for &b in dir.as_bytes() {
        if n >= out.len() {
            return None;
        }
        out[n] = b;
        n += 1;
    }
    if n > 0 && out[n - 1] != b'/' && n < out.len() {
        out[n] = b'/';
        n += 1;
    }
    for &b in name.as_bytes() {
        if n >= out.len() {
            return None;
        }
        out[n] = b;
        n += 1;
    }
    core::str::from_utf8(&out[..n]).ok()
}

/// Install a model from the prebundled catalog into the user library.
pub fn install_catalog_model(name: &str) -> bool {
    let mut src_buf = [0u8; 160];
    let mut dst_buf = [0u8; 160];
    let (Some(src), Some(dst)) = (
        dir_path(CATALOG_DIR, name, &mut src_buf),
        dir_path(MODELS_DIR, name, &mut dst_buf),
    ) else {
        return false;
    };
    k::mkdir(MODELS_DIR);
    copy_file(src, dst)
}

/// Read the name of the active model into `out` (empty when unset).
pub fn active_name(out: &mut [u8]) -> usize {
    let Some(h) = k::open(ACTIVE_FILE) else {
        return 0;
    };
    let n = k::read_file(h, 0, out);
    k::close(h);
    let mut end = 0usize;
    while end < n && out[end] != b'\n' && out[end] != 0 {
        end += 1;
    }
    end
}

/// Activate an installed model: copy it to the renderer path, remember the name,
/// and reload.
pub fn set_active(name: &str) -> bool {
    let mut src_buf = [0u8; 160];
    let Some(src) = dir_path(MODELS_DIR, name, &mut src_buf) else {
        return false;
    };
    if !copy_file(src, "/disk/pet/model.glb") {
        return false;
    }
    if let Some(h) = k::create(ACTIVE_FILE) {
        k::write_file(h, 0, name.as_bytes());
        k::close(h);
    }
    reload()
}

/// Activate the next (step = +1) or previous (step = -1) installed model.
///
/// Returns the byte length of the newly active name written to `out`, or 0 when
/// the library holds fewer than two models.
pub fn cycle_active(step: i32, out: &mut [u8]) -> usize {
    let mut buf = [0u8; 512];
    let n = list_models(MODELS_DIR, &mut buf);
    if n == 0 {
        return 0;
    }
    // Collect the names first so we can index them.
    let mut starts = [0usize; 16];
    let mut lens = [0usize; 16];
    let mut count = 0usize;
    let mut off = 0usize;
    while off < n && count < 16 {
        let len = buf[off..n].iter().position(|&b| b == 0).unwrap_or(n - off);
        if len > 0 {
            starts[count] = off;
            lens[count] = len;
            count += 1;
        }
        off += len + 1;
    }
    if count < 2 {
        return 0;
    }
    let mut active = [0u8; 96];
    let alen = active_name(&mut active);
    let mut current = 0usize;
    for i in 0..count {
        if lens[i] == alen && &buf[starts[i]..starts[i] + lens[i]] == &active[..alen] {
            current = i;
            break;
        }
    }
    let next = if step >= 0 {
        (current + 1) % count
    } else {
        (current + count - 1) % count
    };
    let name = &buf[starts[next]..starts[next] + lens[next]];
    let Ok(name_str) = core::str::from_utf8(name) else {
        return 0;
    };
    if !set_active(name_str) {
        return 0;
    }
    let w = name.len().min(out.len());
    out[..w].copy_from_slice(&name[..w]);
    w
}

/// Remote catalog of downloadable avatars.
///
/// Fetched over HTTPS by the host (the userland has no TLS stack) and cached in
/// `/disk/pet/catalog.remote.json`. Entries are real third-party VRM files.
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/Kimi-syl/kimios/feat/runtime-3d/assets/catalog/models.json";
const REMOTE_CACHE: &str = "/disk/pet/catalog.remote.json";
const MAX_REMOTE: usize = 64;

#[derive(Clone, Copy)]
pub struct RemoteEntry {
    pub name: [u8; 64],
    pub name_len: usize,
    pub url: [u8; 256],
    pub url_len: usize,
    pub size: u32,
}

const EMPTY_REMOTE: RemoteEntry = RemoteEntry {
    name: [0; 64],
    name_len: 0,
    url: [0; 256],
    url_len: 0,
    size: 0,
};

static mut REMOTE: [RemoteEntry; MAX_REMOTE] = [EMPTY_REMOTE; MAX_REMOTE];
static mut REMOTE_COUNT: usize = 0;
/// Index of the entry currently downloading, or -1.
static mut PENDING: i32 = -1;

/// Copy the string value that follows `key` in a JSON blob.
fn json_str(buf: &[u8], mut i: usize, out: &mut [u8]) -> (usize, usize) {
    // Skip whitespace and the colon.
    while i < buf.len() && buf[i] != b':' {
        i += 1;
    }
    if i >= buf.len() {
        return (i, 0);
    }
    i += 1;
    while i < buf.len() && (buf[i] == b' ' || buf[i] == b'\n' || buf[i] == b'\t' || buf[i] == b'\r') {
        i += 1;
    }
    if i >= buf.len() || buf[i] != b'"' {
        return (i, 0);
    }
    i += 1;
    let mut n = 0usize;
    while i < buf.len() && buf[i] != b'"' {
        if n < out.len() {
            out[n] = buf[i];
            n += 1;
        }
        i += 1;
    }
    (i, n)
}

/// Download the remote catalog and parse it. Blocking, but the file is small.
pub fn fetch_catalog() -> bool {
    if k::fetch_url(CATALOG_URL, REMOTE_CACHE).is_none() {
        return false;
    }
    parse_cached_catalog()
}

/// Parse the cached catalog file into the entry table.
pub fn parse_cached_catalog() -> bool {
    let Some(h) = k::open(REMOTE_CACHE) else {
        return false;
    };
    let mut buf = [0u8; 8192];
    let n = k::read_file(h, 0, &mut buf);
    k::close(h);
    if n == 0 {
        return false;
    }
    let buf = &buf[..n];
    let mut count = 0usize;
    let mut i = 0usize;
    while i + 6 < buf.len() && count < MAX_REMOTE {
        // Find "name" then "url" in order.
        if &buf[i..i + 6] == b"\"name\"" {
            let (mut j, name_len) = json_str(buf, i + 6, &mut [0u8; 0]);
            let _ = j;
            let mut name = [0u8; 64];
            let (j2, nl) = json_str(buf, i + 6, &mut name);
            j = j2;
            // Find the following "url" key.
            let mut k2 = j;
            let mut found_url = false;
            while k2 + 5 < buf.len() {
                if &buf[k2..k2 + 5] == b"\"url\"" {
                    found_url = true;
                    break;
                }
                if buf[k2] == b'}' {
                    break;
                }
                k2 += 1;
            }
            if found_url {
                let mut url = [0u8; 256];
                let (j3, ul) = json_str(buf, k2 + 5, &mut url);
                if nl > 0 && ul > 0 {
                    unsafe {
                        REMOTE[count] = RemoteEntry {
                            name,
                            name_len: nl,
                            url,
                            url_len: ul,
                            size: 0,
                        };
                    }
                    count += 1;
                }
                i = j3;
                let _ = name_len;
                continue;
            }
            i = j;
        }
        i += 1;
    }
    unsafe {
        REMOTE_COUNT = count;
        PENDING = -1;
    }
    count > 0
}

/// Number of parsed remote entries.
pub fn remote_count() -> usize {
    unsafe { REMOTE_COUNT }
}

/// Name and URL of a remote entry.
pub fn remote_entry(i: usize) -> Option<(&'static str, &'static str)> {
    unsafe {
        if i >= REMOTE_COUNT {
            return None;
        }
        let e = &REMOTE[i];
        let name = core::str::from_utf8(&e.name[..e.name_len]).ok()?;
        let url = core::str::from_utf8(&e.url[..e.url_len]).ok()?;
        Some((name, url))
    }
}

/// File name an entry installs to (basename of its URL).
fn remote_file_name(i: usize, out: &mut [u8; 80]) -> usize {
    let Some((_, url)) = remote_entry(i) else {
        return 0;
    };
    let base = url.rsplit('/').next().unwrap_or("model.vrm");
    let b = base.as_bytes();
    let n = b.len().min(out.len());
    out[..n].copy_from_slice(&b[..n]);
    n
}

/// True when the entry's model is already in the library.
pub fn remote_installed(i: usize) -> bool {
    let mut name = [0u8; 80];
    let n = remote_file_name(i, &mut name);
    if n == 0 {
        return false;
    }
    let Ok(s) = core::str::from_utf8(&name[..n]) else {
        return false;
    };
    is_installed(s)
}

/// Start downloading entry `i` into the library.
pub fn start_remote_install(i: usize) -> bool {
    let Some((_, url)) = remote_entry(i) else {
        return false;
    };
    let mut name = [0u8; 80];
    let n = remote_file_name(i, &mut name);
    if n == 0 {
        return false;
    }
    let Ok(file) = core::str::from_utf8(&name[..n]) else {
        return false;
    };
    let mut dest = [0u8; 160];
    let Some(path) = dir_path(MODELS_DIR, file, &mut dest) else {
        return false;
    };
    k::mkdir(MODELS_DIR);
    if k::fetch_async(url, path) {
        unsafe {
            PENDING = i as i32;
        }
        true
    } else {
        false
    }
}

/// Poll the pending download. Returns Some(true) when it completed and the model
/// was activated, Some(false) on error, None while still running.
pub fn poll_remote_install() -> Option<bool> {
    let idx = unsafe { PENDING };
    if idx < 0 {
        return None;
    }
    let mut p = [0u64; 3];
    if !k::fetch_progress(&mut p) {
        return None;
    }
    match p[2] {
        2 => {
            unsafe { PENDING = -1 };
            let i = idx as usize;
            let mut name = [0u8; 80];
            let n = remote_file_name(i, &mut name);
            if n == 0 {
                return Some(false);
            }
            let Ok(file) = core::str::from_utf8(&name[..n]) else {
                return Some(false);
            };
            Some(set_active(file))
        }
        3 => {
            unsafe { PENDING = -1 };
            Some(false)
        }
        0 => {
            // Idle again: the host clears its state once finished, so treat a
            // non-empty destination file as success.
            let i = idx as usize;
            let mut name = [0u8; 80];
            let n = remote_file_name(i, &mut name);
            if n == 0 {
                unsafe { PENDING = -1 };
                return Some(false);
            }
            let Ok(file) = core::str::from_utf8(&name[..n]) else {
                unsafe { PENDING = -1 };
                return Some(false);
            };
            if is_installed(file) {
                unsafe { PENDING = -1 };
                Some(set_active(file))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Download progress of the pending entry as (done, total), or None.
pub fn remote_progress() -> Option<(u64, u64)> {
    if unsafe { PENDING } < 0 {
        return None;
    }
    let mut p = [0u64; 3];
    if !k::fetch_progress(&mut p) {
        return None;
    }
    Some((p[0], p[1]))
}

/// True while a remote model is downloading.
pub fn remote_busy() -> bool {
    unsafe { PENDING >= 0 }
}

/// True when a model was loaded from `/disk/pet/model.glb` (not the placeholder).
pub fn model_is_loaded() -> bool {
    model().loaded
}

/// Drive the standard facial expressions: automatic blink plus a happy reaction
/// after a tap. Uses the loader's preset lookup, so it works for VRM assets and
/// for plain GLB exports that name their shape keys.
pub fn update_expressions(t_seconds: f32) {
    use crate::k3d::gltf::{morph_preset_index, MORPH_PRESET_BLINK, MORPH_PRESET_HAPPY};
    if let Some(i) = morph_preset_index(MORPH_PRESET_BLINK) {
        // Blink once every four seconds, for about 120 ms.
        let phase = t_seconds % 4.0;
        set_morph(i, if phase > 3.88 { 1.0 } else { 0.0 });
    }
    if let Some(i) = morph_preset_index(MORPH_PRESET_HAPPY) {
        let start = unsafe { BOUNCE_START };
        let w = if start == 0 {
            0.0
        } else {
            let age = k::uptime_ms().saturating_sub(start) as f32 / 1000.0;
            if age < 0.7 {
                crate::k3d::clamp(1.0 - age / 0.7, 0.0, 1.0)
            } else {
                0.0
            }
        };
        set_morph(i, w);
    }
}

/// Advance the procedural pose for the given pet state and time, then run the
/// secondary-motion spring so limbs and head follow through.
pub fn update_pose(state: usize, t_seconds: f32) {
    static mut LAST_MS: u64 = 0;
    let now = k::uptime_ms();
    let last = unsafe { LAST_MS };
    unsafe { LAST_MS = now };
    let dt = if last == 0 {
        0.016
    } else {
        (now.saturating_sub(last) as f32 / 1000.0).clamp(0.0, 0.1)
    };
    let arena = model();
    unsafe {
        let pose = &mut *core::ptr::addr_of_mut!(POSE);
        if anim::has_clip(arena) {
            // The clip drives every animated bone, so the procedural pose would
            // only fight it: leave the pose neutral and sample the clip.
            *pose = Pose::default();
            ANIM_TIME += dt;
            let nodes = &mut *core::ptr::addr_of_mut!(ANIM_NODES);
            anim::apply(arena, ANIM_TIME, nodes);
        } else {
            skin::procedural_pose(state, t_seconds, ARM_LIFT, pose);
            let sprung = skin::apply_springs(pose, dt);
            *pose = sprung;
        }
        // VRM secondary animation: hair/skirt/sleeve chains driven by the
        // model's own spring data. One branch when the asset carries none.
        if arena.spring_count > 0 {
            let nodes = &mut *core::ptr::addr_of_mut!(ANIM_NODES);
            let pose_ref = &*core::ptr::addr_of!(POSE);
            crate::k3d::spring::step(&*arena, nodes, pose_ref, dt);
        }
    }
}

/// Stats from the last rendered frame.
pub fn last_stats() -> DrawStats {
    unsafe { *core::ptr::addr_of!(LAST_STATS) }
}

/// Number of draw calls the current model needs.
pub fn primitive_count() -> usize {
    model().primitive_count
}

#[allow(dead_code)]
fn _keep_no_texture_import() -> u16 {
    NO_TEXTURE
}

// ---------------------------------------------------------------------------
// Host harness: VRM secondary animation (spring bones)
// ---------------------------------------------------------------------------

/// Append s at n; returns the new length.
#[cfg(not(target_os = "none"))]
fn push_str(buf: &mut [u8], mut n: usize, s: &[u8]) -> usize {
    for &b in s {
        if n < buf.len() {
            buf[n] = b;
            n += 1;
        }
    }
    n
}

/// Append a non-negative float with three decimals (no libm, no formatting machinery).
#[cfg(not(target_os = "none"))]
fn push_f3(buf: &mut [u8], mut n: usize, v: f32) -> usize {
    let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
    let scaled = (v * 1000.0 + 0.5) as u32;
    n = push_u32(buf, n, scaled / 1000);
    n = push_str(buf, n, b".");
    let frac = scaled % 1000;
    let d = [b'0' + (frac / 100) as u8, b'0' + ((frac / 10) % 10) as u8, b'0' + (frac % 10) as u8];
    push_str(buf, n, &d)
}

/// Load a VRM/GLB, step its spring chains `frames` times at 60 Hz with the idle
/// bob disabled, and report the outcome.
///
/// Bits: 0 loaded, 1 spring chains parsed, 2 joints parsed, 3 colliders parsed,
/// 4 no NaN across the run, 5 chains stayed inside the cone (rotation deviation
/// from the authored pose < 90 deg), 6 the chains actually moved, 7 report written.
#[cfg(not(target_os = "none"))]
#[no_mangle]
pub extern "C" fn kimi_test_springs(
    gp: u64,
    gl: u64,
    frames: u32,
    report: *mut u8,
    cap: usize,
) -> u64 {
    let bytes = unsafe { core::slice::from_raw_parts(gp as *const u8, gl as usize) };
    let arena = model();
    if arena.load_from_slice(bytes).is_err() {
        return 0x100;
    }
    let arm_lift = skin::calibrate_arm_lift(arena);
    let mut bits = 1u64;
    if arena.spring_count > 0 {
        bits |= 1 << 1;
    }
    if arena.spring_joint_count > 0 {
        bits |= 1 << 2;
    }
    if arena.spring_collider_count > 0 {
        bits |= 1 << 3;
    }
    // Body sway without the idle bob: the head/arm motion is what makes the
    // springs lag, while `root_y` (the bob) stays zero so the frames differ
    // only because the chains moved.
    let mut pose = Pose::default();
    let nodes = unsafe { &mut *core::ptr::addr_of_mut!(ANIM_NODES) };
    *nodes = arena.nodes;
    let total = frames.max(1);
    let mut nans = 0u32;
    let mut max_dev: f32 = 0.0;
    let mut max_speed: f32 = 0.0;
    let mut f = 0u32;
    while f < total {
        skin::procedural_pose(0, f as f32 * (1.0 / 60.0), arm_lift, &mut pose);
        pose.root_y = 0.0;
        crate::k3d::spring::step(&*arena, nodes, &pose, 1.0 / 60.0);
        let (nan, dev, speed) = crate::k3d::spring::diagnostics();
        nans = nans.saturating_add(nan);
        if dev > max_dev {
            max_dev = dev;
        }
        if speed > max_speed {
            max_speed = speed;
        }
        f += 1;
    }
    if nans == 0 {
        bits |= 1 << 4;
    }
    if max_dev < 0.5 {
        bits |= 1 << 5;
    }
    if max_speed > 1e-4 {
        bits |= 1 << 6;
    }
    if !report.is_null() && cap > 0 {
        let buf = unsafe { core::slice::from_raw_parts_mut(report, cap) };
        let mut n = 0usize;
        n = push_str(buf, n, b"springs=");
        n = push_u32(buf, n, arena.spring_count as u32);
        n = push_str(buf, n, b" joints=");
        n = push_u32(buf, n, arena.spring_joint_count as u32);
        n = push_str(buf, n, b" colliders=");
        n = push_u32(buf, n, arena.spring_collider_count as u32);
        n = push_str(buf, n, b" frames=");
        n = push_u32(buf, n, total);
        n = push_str(buf, n, b" maxdev=");
        n = push_f3(buf, n, max_dev);
        n = push_str(buf, n, b" maxspeed=");
        n = push_f3(buf, n, max_speed);
        n = push_str(buf, n, b" nans=");
        n = push_u32(buf, n, nans);
        n = push_str(buf, n, b"\n");
        bits |= 1 << 7;
        let _ = n;
    }
    bits
}

/// Load a VRM/GLB, step `frames` at 60 Hz, render one frame with a fixed camera
/// (no idle bob) and copy the RGBA-ish 0xAARRGGBB pixels into out.
/// Returns the pixel count written, or the LoadError code in the top byte.
#[cfg(not(target_os = "none"))]
#[no_mangle]
pub extern "C" fn kimi_test_springs_shot(
    gp: u64,
    gl: u64,
    frames: u32,
    out: *mut u32,
    cap: usize,
) -> u64 {
    let bytes = unsafe { core::slice::from_raw_parts(gp as *const u8, gl as usize) };
    let arena = model();
    if arena.load_from_slice(bytes).is_err() {
        return 0;
    }
    let arm_lift = skin::calibrate_arm_lift(arena);
    let mut pose = Pose::default();
    let nodes = unsafe { &mut *core::ptr::addr_of_mut!(ANIM_NODES) };
    *nodes = arena.nodes;
    let mut f = 0u32;
    while f < frames {
        skin::procedural_pose(0, f as f32 * (1.0 / 60.0), arm_lift, &mut pose);
        pose.root_y = 0.0;
        crate::k3d::spring::step(&*arena, nodes, &pose, 1.0 / 60.0);
        f += 1;
    }
    render_frame(arena, 0.0, 0.02, 0.0);
    let color = unsafe { &*core::ptr::addr_of!(COLOR) };
    let n = (RT_W * RT_H).min(cap / 4);
    if !out.is_null() {
        let dst = unsafe { core::slice::from_raw_parts_mut(out, n) };
        dst.copy_from_slice(&color[..n]);
    }
    n as u64
}