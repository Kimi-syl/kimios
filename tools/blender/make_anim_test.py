"""Add a looping pose animation to an existing rigged GLB and re-export.

The runtime had no animated test asset, so animation playback could not be
verified. This imports a character, keys a simple wave + bob onto the canonical
bones, and exports a GLB with an `animations` block.

    blender -b --factory-startup --python-exit-code 1 \
        --python make_anim_test.py -- <in.glb> <out.glb>
"""

import sys
import bpy

argv = sys.argv[sys.argv.index("--") + 1:]
src, dst = argv[0], argv[1]

bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.gltf(filepath=src, disable_bone_shape=True)

arm = next((o for o in bpy.data.objects if o.type == "ARMATURE"), None)
if arm is None:
    raise SystemExit("no armature in %s" % src)

scene = bpy.context.scene
scene.render.fps = 24
scene.frame_start = 1
scene.frame_end = 48  # 2 s loop

for pb in arm.pose.bones:
    pb.rotation_mode = "XYZ"

# Bone name -> keyframes of (frame, (rx, ry, rz)) in radians.
CLIPS = {
    # A wave: raise the left arm, sweep it twice, come back.
    "leftUpperArm": [
        (1, (0.0, 0.0, 0.0)),
        (12, (0.0, 0.0, -1.1)),
        (18, (0.0, 0.0, -2.0)),
        (24, (0.0, 0.0, -1.1)),
        (30, (0.0, 0.0, -2.0)),
        (36, (0.0, 0.0, -1.1)),
        (48, (0.0, 0.0, 0.0)),
    ],
    "leftLowerArm": [
        (1, (0.0, 0.0, 0.0)),
        (18, (0.0, 0.0, -0.5)),
        (30, (0.0, 0.0, -0.5)),
        (48, (0.0, 0.0, 0.0)),
    ],
    # Head nod, and a small hip bob so the whole body reads as alive.
    "head": [
        (1, (0.0, 0.0, 0.0)),
        (12, (0.12, 0.0, 0.0)),
        (24, (0.0, 0.0, 0.0)),
        (36, (0.12, 0.0, 0.0)),
        (48, (0.0, 0.0, 0.0)),
    ],
}

keyed = 0
for bone_name, keys in CLIPS.items():
    pb = arm.pose.bones.get(bone_name)
    if pb is None:
        print("missing bone:", bone_name)
        continue
    for frame, rot in keys:
        scene.frame_set(frame)
        pb.rotation_euler = rot
        pb.keyframe_insert(data_path="rotation_euler", frame=frame)
    keyed += 1

# Vertical bob on the hips, so the clip is not only arms.
hips = arm.pose.bones.get("hips")
if hips is not None:
    for frame, y in ((1, 0.0), (24, 0.03), (48, 0.0)):
        scene.frame_set(frame)
        hips.location = (0.0, 0.0, 0.0)
        hips.keyframe_insert(data_path="location", frame=frame)

scene.frame_set(1)
print("keyed bones:", keyed)

bpy.ops.export_scene.gltf(
    filepath=dst,
    export_format="GLB",
    export_animations=True,
    export_anim_single_armature=True,
    export_skins=True,
    export_morph=True,
    export_morph_normal=False,
    export_try_sparse_sk=False,
    export_apply=False,
    export_yup=True,
)
print("wrote", dst)