//! glTF animation playback.
//!
//! Keyframes are already in the arena (see `gltf::parse_animations`); this module
//! samples them at a time and writes the result into a node array that
//! `skin::compute_world` then consumes. Nothing here touches the file.

use super::model::{
    AnimKey, ModelArena, Node, ANIM_ROTATION, ANIM_SCALE, ANIM_TRANSLATION, MAX_NODES,
};

/// Sample keyframe run `keys` at `time`, returning the two bracketing keys and
/// the blend factor between them.
fn bracket(keys: &[AnimKey], time: f32, step: bool) -> (AnimKey, AnimKey, f32) {
    let n = keys.len();
    if n == 0 {
        return (AnimKey::default(), AnimKey::default(), 0.0);
    }
    // Keyframes are sorted by time; a linear walk beats a binary search at the
    // sizes involved (tens of keys) and keeps the code simple.
    let mut i = 0usize;
    while i + 1 < n && keys[i + 1].time <= time {
        i += 1;
    }
    let a = keys[i];
    let b = if i + 1 < n { keys[i + 1] } else { a };
    if step || b.time <= a.time {
        return (a, b, 0.0);
    }
    let span = b.time - a.time;
    let alpha = ((time - a.time) / span).clamp(0.0, 1.0);
    (a, b, alpha)
}

/// Normalised lerp between two quaternions. Cheaper than slerp and visually
/// identical for the small per-frame steps an idle clip produces.
fn nlerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    // Take the shorter arc, or the rotation spins the long way round.
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let s = if dot < 0.0 { -1.0 } else { 1.0 };
    let mut out = [0.0f32; 4];
    for k in 0..4 {
        out[k] = a[k] * (1.0 - t) + b[k] * s * t;
    }
    let len = super::sqrt(out[0] * out[0] + out[1] * out[1] + out[2] * out[2] + out[3] * out[3]);
    if len > 1e-6 {
        for v in out.iter_mut() {
            *v /= len;
        }
    } else {
        return a;
    }
    out
}

/// Apply the clip at time `t` (seconds) to `nodes`.
///
/// `nodes` should start as a copy of `arena.nodes`; channels overwrite only the
/// properties they animate. Returns false when the model has no animation.
pub fn apply(arena: &ModelArena, t: f32, nodes: &mut [Node; MAX_NODES]) -> bool {
    if arena.anim_channel_count == 0 {
        return false;
    }
    // Loop within the clip.
    let dur = arena.anim_duration;
    let time = if dur > 0.0 {
        let mut m = t % dur;
        if m < 0.0 {
            m += dur;
        }
        m
    } else {
        0.0
    };

    // Reset every animated node to its bind pose *before* writing anything.
    // A node commonly has translation, rotation and scale channels; resetting
    // inside the write loop would let a later channel erase an earlier one.
    for c in 0..arena.anim_channel_count {
        let ni = arena.anim_channels[c].node as usize;
        if ni < MAX_NODES {
            nodes[ni] = arena.nodes[ni];
        }
    }

    for c in 0..arena.anim_channel_count {
        let ch = arena.anim_channels[c];
        let ni = ch.node as usize;
        if ni >= MAX_NODES {
            continue;
        }
        let first = ch.first_key as usize;
        let count = ch.key_count as usize;
        if count == 0 || first.saturating_add(count) > arena.anim_key_count {
            continue;
        }
        let (a, b, alpha) = bracket(&arena.anim_keys[first..first + count], time, ch.step != 0);
        let node = &mut nodes[ni];
        match ch.path {
            ANIM_TRANSLATION => {
                for k in 0..3 {
                    node.translation[k] = a.value[k] * (1.0 - alpha) + b.value[k] * alpha;
                }
            }
            ANIM_SCALE => {
                for k in 0..3 {
                    node.scale[k] = a.value[k] * (1.0 - alpha) + b.value[k] * alpha;
                }
            }
            ANIM_ROTATION => {
                let q = nlerp(a.value, b.value, alpha);
                node.rotation = q;
            }
            _ => {}
        }
    }
    true
}

/// True when the model carries a playable clip.
pub fn has_clip(arena: &ModelArena) -> bool {
    arena.anim_channel_count > 0 && arena.anim_duration > 0.0
}

/// Clip length in seconds (0 when none).
pub fn duration(arena: &ModelArena) -> f32 {
    arena.anim_duration
}
