//! VRM secondary animation: verlet spring-bone chains.
//!
//! VRM 0.x (`VRM.secondaryAnimation.boneGroups`) and VRM 1.0
//! (`VRMC_springBone.springs`) both describe hair/skirt/sleeve chains as a list
//! of joints (glTF nodes) plus per-chain tuning. The loader flattens them into
//! [`ModelArena::springs`]/[`ModelArena::spring_joints`] with per-joint physics
//! values, so this module does not care which extension produced them.
//!
//! Each simulated joint owns the *tail* of the chain segment that starts at the
//! joint: a particle in world space is integrated with verlet, pulled back
//! toward the authored rest direction (stiffness), pulled down (gravity),
//! damped (drag) and pushed out of the collider spheres. The joint's local
//! rotation is then set to the smallest rotation (in its parent space) that
//! points the authored bone axis at the particle. Positions are re-clamped to
//! the authored bone length every step, so a chain can never stretch, and the
//! timestep is capped (`MAX_STEP`, at most two substeps) so a stalled frame
//! cannot explode it.
//!
//! Limitations (deliberate, documented in the loader too):
//! - the last joint of a chain has no tail and keeps its authored rotation;
//! - VRM 1.0 capsule colliders are treated as a sphere at the capsule's offset;
//! - every collider applies to every chain (VRM 0.x collider-group membership is
//!   not tracked), which is a conservative superset;
//! - scale is approximated by the parent matrix's largest axis scale.

use core::cell::UnsafeCell;

use super::model::{ModelArena, Node, MAX_NODES, MAX_SPRING_JOINTS, MAX_SPRINGS};
use super::skin::{self, Pose};
use super::{abs, Mat4, Quat, Vec3};

/// One particle per joint slot of the arena.
pub const MAX_PARTICLES: usize = MAX_SPRINGS * MAX_SPRING_JOINTS;

/// Longest integration step. A frame longer than this is treated as this long,
/// so a stalled or suspended process cannot blow the chains apart.
const MAX_STEP: f32 = 1.0 / 30.0;
/// Size of one substep; steps longer than this run two substeps.
const SUBSTEP: f32 = 1.0 / 60.0;
const MAX_SUBSTEPS: usize = 2;
/// A particle further than this many bone lengths from its joint is snapped back
/// onto the rest direction instead of being pulled in.
const MAX_STRETCH: f32 = 4.0;

struct Sim {
    init: bool,
    pos: [[f32; 3]; MAX_PARTICLES],
    prev: [[f32; 3]; MAX_PARTICLES],
    /// Diagnostics from the last step: non-finite values seen.
    nan: u32,
    /// Largest deviation of a chain joint from its authored rotation, as
    /// 1 - |cos(angle/2)| (0 = authored, 0.5 = 90 deg, 1 = flipped).
    max_dev: f32,
    /// Largest per-step particle speed, in bone lengths per step.
    max_speed: f32,
}

impl Sim {
    const fn empty() -> Self {
        Sim {
            init: false,
            pos: [[0.0; 3]; MAX_PARTICLES],
            prev: [[0.0; 3]; MAX_PARTICLES],
            nan: 0,
            max_dev: 0.0,
            max_speed: 0.0,
        }
    }
}

struct SimStore(UnsafeCell<Sim>);

// SAFETY: the renderer runs on the single GUI thread; `step` is the only writer.
unsafe impl Sync for SimStore {}

static SIM: SimStore = SimStore(UnsafeCell::new(Sim::empty()));

fn sim() -> &'static mut Sim {
    // SAFETY: see `SimStore`.
    unsafe { &mut *SIM.0.get() }
}

/// Scratch world matrices. A static because 512 ? 64 bytes does not belong on
/// the 64 KiB user stack.
struct WorldStore(UnsafeCell<[Mat4; MAX_NODES]>);

// SAFETY: same single-thread contract as `SimStore`.
unsafe impl Sync for WorldStore {}

static SWORLD: WorldStore = WorldStore(UnsafeCell::new([Mat4::IDENTITY; MAX_NODES]));

fn world_scratch() -> &'static mut [Mat4; MAX_NODES] {
    // SAFETY: see `WorldStore`.
    unsafe { &mut *SWORLD.0.get() }
}

/// Forget all particle state. Called by the loader after every load (a new
/// model must start from its bind pose) and by the host hook.
pub fn reset() {
    *sim() = Sim::empty();
}

/// Number of staged chains, for logging/gating.
pub fn chain_count(arena: &ModelArena) -> usize {
    arena.spring_count
}

/// Total simulated joints across every chain.
pub fn joint_count(arena: &ModelArena) -> usize {
    arena.spring_joint_count
}

fn finite3(p: [f32; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

/// Rotation columns of `m`, normalised (scale removed), used to map world
/// vectors back into a parent's local frame.
fn rot_basis(m: &Mat4) -> [Vec3; 3] {
    [
        Vec3::new(m.m[0], m.m[1], m.m[2]).normalised(),
        Vec3::new(m.m[4], m.m[5], m.m[6]).normalised(),
        Vec3::new(m.m[8], m.m[9], m.m[10]).normalised(),
    ]
}

fn inv_rot_vec(m: &Mat4, v: Vec3) -> Vec3 {
    let b = rot_basis(m);
    Vec3::new(b[0].dot(v), b[1].dot(v), b[2].dot(v))
}

fn mat_scale(m: &Mat4) -> f32 {
    let x = Vec3::new(m.m[0], m.m[1], m.m[2]).length();
    let y = Vec3::new(m.m[4], m.m[5], m.m[6]).length();
    let z = Vec3::new(m.m[8], m.m[9], m.m[10]).length();
    x.max(y).max(z)
}

/// Smallest quaternion rotating unit-ish `a` onto `b`. Both are normalised
/// inside; a degenerate input yields the identity.
fn quat_between(a: Vec3, b: Vec3) -> Quat {
    let a = a.normalised();
    let b = b.normalised();
    let d = a.dot(b);
    if d > 0.99999 {
        return Quat::IDENTITY;
    }
    if d < -0.99999 {
        // Anti-parallel: rotate 180° about any axis perpendicular to `a`.
        let axis = if abs(a.x) < 0.9 {
            Vec3::new(1.0, 0.0, 0.0).cross(a)
        } else {
            Vec3::new(0.0, 1.0, 0.0).cross(a)
        };
        let n = axis.normalised();
        return Quat::new(n.x, n.y, n.z, 0.0);
    }
    let c = a.cross(b);
    Quat::new(c.x, c.y, c.z, 1.0 + d).normalised()
}

fn node_trs(arena: &ModelArena, node: usize) -> Mat4 {
    let n = arena.nodes[node];
    Mat4::from_trs(
        Vec3::new(n.translation[0], n.translation[1], n.translation[2]),
        Quat::new(n.rotation[0], n.rotation[1], n.rotation[2], n.rotation[3]),
        Vec3::new(n.scale[0], n.scale[1], n.scale[2]),
    )
}

/// Restore the authored local rotation of every chain joint, so the solver
/// always starts from the pose the animation system produced this frame.
fn restore_base(arena: &ModelArena, nodes: &mut [Node; MAX_NODES]) {
    for j in arena.spring_joints[..arena.spring_joint_count].iter() {
        let node = j.node as usize;
        if node < MAX_NODES {
            nodes[node].rotation = arena.nodes[node].rotation;
        }
    }
}

/// Push `p` out of every collider sphere. Returns the corrected position.
fn collide(arena: &ModelArena, world: &[Mat4; MAX_NODES], p: Vec3, joint_radius: f32) -> Vec3 {
    let mut out = p;
    for c in arena.spring_colliders[..arena.spring_collider_count].iter() {
        let node = c.node as usize;
        if node >= arena.node_count || node >= MAX_NODES {
            continue;
        }
        let m = world[node];
        let centre = m.transform_point(Vec3::new(c.offset[0], c.offset[1], c.offset[2]));
        let r = c.radius * mat_scale(&m) + joint_radius;
        let d = out.sub(centre);
        let l = d.length();
        if l < r {
            if l > 1e-5 {
                out = centre.add(d.scale(r / l));
            } else {
                // Degenerate: push along +Y rather than divide by zero.
                out = centre.add(Vec3::new(0.0, r, 0.0));
            }
        }
    }
    out
}

fn tail_of(arena: &ModelArena, base: usize, i: usize, count: usize) -> usize {
    if i + 1 < count {
        arena.spring_joints[base + i + 1].node as usize
    } else {
        usize::MAX
    }
}

/// Advance every spring chain by `dt` seconds and write the resulting rotations
/// into `nodes`. Returns the number of simulated particles (0 = nothing to do,
/// so a model without spring data costs a single branch).
pub fn spring_step(
    arena: &ModelArena,
    nodes: &mut [Node; MAX_NODES],
    pose: &Pose,
    dt: f32,
) -> usize {
    step(arena, nodes, pose, dt)
}

/// Advance every spring chain by `dt` seconds and write the resulting rotations
/// into `nodes`. Returns the number of simulated particles (0 = nothing to do,
/// so a model without spring data costs a single branch).
pub fn step(
    arena: &ModelArena,
    nodes: &mut [Node; MAX_NODES],
    pose: &Pose,
    dt: f32,
) -> usize {
    if arena.spring_count == 0 || arena.spring_joint_count == 0 {
        return 0;
    }
    let dt = dt.clamp(0.0, MAX_STEP);
    if !(dt > 0.0) {
        return 0;
    }
    let substeps = if dt > SUBSTEP { MAX_SUBSTEPS } else { 1 };
    let h = dt / substeps as f32;
    let s = sim();
    s.nan = 0;
    s.max_dev = 0.0;
    s.max_speed = 0.0;
    let world = world_scratch();
    let mut simulated = 0usize;

    // The body pose is fixed for this frame, so the world matrices only need to
    // be built once; each chain refreshes its own joints as it is simulated.
    skin::compute_world_with(arena, nodes, pose, world);
    for _ in 0..substeps {
        restore_base(arena, nodes);

        for chain in arena.springs[..arena.spring_count].iter() {
            let base = chain.first_joint as usize;
            let count = chain.joint_count as usize;
            if count < 2 || base + count > arena.spring_joint_count {
                continue;
            }
            for i in 0..count - 1 {
                let jt = &arena.spring_joints[base + i];
                let node = jt.node as usize;
                let tail = tail_of(arena, base, i, count);
                if node >= arena.node_count || tail >= MAX_NODES {
                    continue;
                }
                let parent = nodes[node].parent;
                let pw = if parent >= 0 {
                    world[parent as usize]
                } else {
                    Mat4::IDENTITY
                };
                // Refresh the joint's world matrix from its (updated) parent, so
                // a chain follows the joints that were already simulated.
                world[node] = pw.mul(node_trs(arena, node));
                // The tail node hangs off this joint; refresh its world too.
                let tail_base = node_trs(arena, tail);
                world[tail] = world[node].mul(tail_base);

                let origin = world[node].transform_point(Vec3::ZERO);
                let rest_tail = world[tail].transform_point(Vec3::ZERO);
                let rest_off = rest_tail.sub(origin);
                let len = rest_off.length();
                if !(len > 1e-4) {
                    continue;
                }
                let p = base + i;
                let gravity = Vec3::new(jt.gravity_dir[0], jt.gravity_dir[1], jt.gravity_dir[2])
                    .normalised()
                    .scale(jt.gravity);
                let target = rest_tail;
                if s.init && finite3(s.pos[p]) && finite3(s.prev[p]) {
                    // Verlet step in world space.
                    let cur = Vec3::new(s.pos[p][0], s.pos[p][1], s.pos[p][2]);
                    let prev = Vec3::new(s.prev[p][0], s.prev[p][1], s.prev[p][2]);
                    let velocity = cur.sub(prev).scale(1.0 - jt.drag.clamp(0.0, 1.0));
                    let acc = gravity.add(target.sub(cur).scale(jt.stiffness.max(0.0)));
                    let mut next = cur.add(velocity).add(acc.scale(h * h));
                    // Collision, then rigid-length clamp around the joint.
                    next = collide(arena, world, next, jt.radius);
                    let d = next.sub(origin);
                    let dl = d.length();
                    let clamped = if !(dl > 1e-6) || dl > len * MAX_STRETCH {
                        // Corrupt or far outside the cone: snap onto the rest rod.
                        rest_tail
                    } else {
                        origin.add(d.scale(len / dl))
                    };
                    s.prev[p] = s.pos[p];
                    s.pos[p] = [clamped.x, clamped.y, clamped.z];
                } else {
                    s.pos[p] = [rest_tail.x, rest_tail.y, rest_tail.z];
                    s.prev[p] = s.pos[p];
                }

                // Rotation in the joint's parent space that points the authored
                // bone axis at the particle.
                let particle = Vec3::new(s.pos[p][0], s.pos[p][1], s.pos[p][2]);
                let rest_local = inv_rot_vec(&pw, rest_off);
                let sim_local = inv_rot_vec(&pw, particle.sub(origin));
                let q = quat_between(rest_local, sim_local);
                let base_rot = Quat::new(
                    arena.nodes[node].rotation[0],
                    arena.nodes[node].rotation[1],
                    arena.nodes[node].rotation[2],
                    arena.nodes[node].rotation[3],
                );
                let r = q.mul(base_rot).normalised();
                nodes[node].rotation = [r.x, r.y, r.z, r.w];
                // Diagnostics for the host harness: how far the joint moved from
                // its authored rotation and how fast the particle is travelling.
                let dev = 1.0
                    - (r.x * base_rot.x + r.y * base_rot.y + r.z * base_rot.z
                        + r.w * base_rot.w)
                        .abs();
                if dev > s.max_dev {
                    s.max_dev = dev;
                }
                if !finite3([r.x, r.y, r.z]) || !r.w.is_finite() || !finite3(s.pos[p]) {
                    s.nan += 1;
                }
                let moved = particle
                    .sub(Vec3::new(s.prev[p][0], s.prev[p][1], s.prev[p][2]))
                    .length()
                    / len;
                if moved > s.max_speed {
                    s.max_speed = moved;
                }
                world[node] = pw.mul(node_trs(arena, node));
                world[tail] = world[node].mul(tail_base);
                simulated += 1;
            }
        }
        s.init = true;
    }
    simulated
}
/// Diagnostics from the most recent [`step`]: (non-finite count, largest
/// rotation deviation, largest particle speed in bone lengths per step).
pub fn diagnostics() -> (u32, f32, f32) {
    let s = sim();
    (s.nan, s.max_dev, s.max_speed)
}