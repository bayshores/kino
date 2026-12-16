"""
Render 5 calm dark-studio Stage Theme ambient loops for kino using Blender 4.5 EEVEE Next:
  - concrete: Tadao Ando dark board-formed concrete gallery wall with slowly shifting diagonal north-window skylight
  - seascape: dead-calm nocturnal ocean swell meeting mist-softened dark indigo-slate sky with subtle moonlight reflection
  - long-shutter: dark brutalist concrete tunnel with silky horizontal silver motion-blur light streaks
  - monolith: curved dark concrete and brushed titanium courtyard wall with slowly grazing moonlight
  - horizon: wide 65mm nocturnal desert plain fading into a deep velvet night-indigo twilight sky with drifting horizon haze

Usage:
  nice -n 10 /Applications/Blender.app/Contents/MacOS/Blender --background \
    --python scripts/render-stage-themes-b.py -- --scene concrete --mode full --out-dir /tmp/kino-stage-b-frames

All loops render 144 frames at 24 fps (6.0 seconds, 1280x720) with exact 2*pi periodic motion.
"""

import argparse
import math
import os
import sys

import bmesh
import bpy
from mathutils import Vector

N_FRAMES = 144
FPS = 24
RES_X = 1280
RES_Y = 720
SCENES = ("concrete", "seascape", "long-shutter", "monolith", "horizon")


def parse_args():
    argv = sys.argv
    if "--" in argv:
        argv = argv[argv.index("--") + 1 :]
    else:
        argv = []
    parser = argparse.ArgumentParser(description="Render kino Stage Theme loops (pack B)")
    parser.add_argument("--scene", default="all", choices=list(SCENES) + ["all"])
    parser.add_argument("--mode", default="full", choices=["preview", "full"])
    parser.add_argument("--out-dir", default="/tmp/kino-stage-b-frames")
    parser.add_argument("--samples", type=int, default=40)
    return parser.parse_args(argv)


def reset_scene(
    samples=40,
    look="AgX - Medium High Contrast",
    exposure=0.0,
    use_motion_blur=False,
    shutter=1.2,
    vol_end=260.0,
):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_EEVEE_NEXT"
    scene.render.resolution_x = RES_X
    scene.render.resolution_y = RES_Y
    scene.render.resolution_percentage = 100
    scene.render.fps = FPS
    scene.render.fps_base = 1.0
    scene.frame_start = 1
    scene.frame_end = N_FRAMES
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.image_settings.color_depth = "8"
    scene.render.image_settings.compression = 15
    scene.render.dither_intensity = 1.5
    scene.render.use_motion_blur = use_motion_blur
    if use_motion_blur:
        scene.render.motion_blur_shutter = shutter

    eevee = scene.eevee
    eevee.taa_render_samples = samples
    if hasattr(eevee, "use_raytracing"):
        eevee.use_raytracing = True
    if hasattr(eevee, "use_shadows"):
        eevee.use_shadows = True
    if hasattr(eevee, "shadow_resolution_scale"):
        eevee.shadow_resolution_scale = 1.0
    if hasattr(eevee, "volumetric_tile_size"):
        eevee.volumetric_tile_size = "4"
    if hasattr(eevee, "volumetric_samples"):
        eevee.volumetric_samples = 64
    if hasattr(eevee, "use_volumetric_shadows"):
        eevee.use_volumetric_shadows = True
    if hasattr(eevee, "volumetric_start"):
        eevee.volumetric_start = 0.2
    if hasattr(eevee, "volumetric_end"):
        eevee.volumetric_end = vol_end

    scene.view_settings.view_transform = "AgX"
    try:
        scene.view_settings.look = look
    except Exception:
        scene.view_settings.look = "None"
    scene.view_settings.exposure = exposure
    scene.view_settings.gamma = 1.0

    return scene


def setup_compositor(scene, glare_threshold=0.75, glare_strength=0.20, glare_size=0.70):
    scene.use_nodes = True
    tree = scene.node_tree
    nodes = tree.nodes
    links = tree.links
    nodes.clear()

    rl = nodes.new("CompositorNodeRLayers")
    rl.location = (-360, 0)

    glare = nodes.new("CompositorNodeGlare")
    glare.location = (-80, 0)
    glare.glare_type = "FOG_GLOW"
    glare.quality = "HIGH"
    if "Threshold" in glare.inputs:
        glare.inputs["Threshold"].default_value = glare_threshold
    else:
        glare.threshold = glare_threshold
    if "Strength" in glare.inputs:
        glare.inputs["Strength"].default_value = glare_strength
    else:
        glare.mix = -1.0 + 2.0 * glare_strength
    if "Size" in glare.inputs:
        glare.inputs["Size"].default_value = glare_size
    else:
        glare.size = 7
    links.new(rl.outputs["Image"], glare.inputs["Image"])

    comp = nodes.new("CompositorNodeComposite")
    comp.location = (220, 0)
    links.new(glare.outputs["Image"], comp.inputs["Image"])


def mix_rgba(nodes, links, blend_type="MIX", fac=0.5, a=None, b=None):
    node = nodes.new("ShaderNodeMix")
    node.data_type = "RGBA"
    node.blend_type = blend_type
    if isinstance(fac, (int, float)):
        node.inputs[0].default_value = fac
    elif fac is not None:
        links.new(fac, node.inputs[0])
    if isinstance(a, tuple):
        node.inputs[6].default_value = a
    elif a is not None:
        links.new(a, node.inputs[6])
    if isinstance(b, tuple):
        node.inputs[7].default_value = b
    elif b is not None:
        links.new(b, node.inputs[7])
    return node.outputs[2]


def mix_float(nodes, links, fac=0.5, a=None, b=None):
    node = nodes.new("ShaderNodeMix")
    node.data_type = "FLOAT"
    if isinstance(fac, (int, float)):
        node.inputs[0].default_value = fac
    elif fac is not None:
        links.new(fac, node.inputs[0])
    if isinstance(a, (int, float)):
        node.inputs[2].default_value = a
    elif a is not None:
        links.new(a, node.inputs[2])
    if isinstance(b, (int, float)):
        node.inputs[3].default_value = b
    elif b is not None:
        links.new(b, node.inputs[3])
    return node.outputs[0]


def set_linear_fcurves(id_data):
    ad = getattr(id_data, "animation_data", None)
    if not ad or not ad.action:
        return
    action = ad.action
    if hasattr(action, "fcurves"):
        for fc in action.fcurves:
            for kp in fc.keyframe_points:
                kp.interpolation = "LINEAR"
    if hasattr(action, "layers"):
        for layer in action.layers:
            for strip in getattr(layer, "strips", []):
                for cb in getattr(strip, "channelbags", []):
                    for fc in getattr(cb, "fcurves", []):
                        for kp in fc.keyframe_points:
                            kp.interpolation = "LINEAR"


def add_camera(scene, location, target, lens=50.0, fstop=2.8, focus_dist=None, sensor_width=36.0):
    cam_data = bpy.data.cameras.new("Camera")
    cam_data.lens = lens
    cam_data.sensor_width = sensor_width
    cam_data.clip_start = 0.1
    cam_data.clip_end = 600.0
    cam_data.dof.use_dof = True
    cam_data.dof.aperture_fstop = fstop
    loc_v = Vector(location)
    tgt_v = Vector(target)
    cam_data.dof.focus_distance = focus_dist if focus_dist is not None else (tgt_v - loc_v).length

    cam_obj = bpy.data.objects.new("Camera", cam_data)
    cam_obj.location = loc_v
    direction = tgt_v - loc_v
    cam_obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(cam_obj)
    scene.camera = cam_obj
    return cam_obj


def add_area_light(scene, name, location, target, energy, color, size_x, size_y, spread_deg=180.0):
    ld = bpy.data.lights.new(name, "AREA")
    ld.shape = "RECTANGLE"
    ld.size = size_x
    ld.size_y = size_y
    ld.energy = energy
    ld.color = color
    ld.spread = math.radians(spread_deg)
    obj = bpy.data.objects.new(name, ld)
    obj.location = Vector(location)
    obj.rotation_euler = (Vector(target) - Vector(location)).to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(obj)
    return obj


def add_sun_light(scene, name, direction_vec, energy, color, angle_deg=4.0):
    ld = bpy.data.lights.new(name, "SUN")
    ld.energy = energy
    ld.color = color
    ld.angle = math.radians(angle_deg)
    obj = bpy.data.objects.new(name, ld)
    obj.rotation_euler = Vector(direction_vec).normalized().to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(obj)
    return obj


def set_input(node, name, value):
    if name in node.inputs:
        node.inputs[name].default_value = value


def make_volume_box(scene, name, location, scale, density=0.008, color=(0.55, 0.68, 0.86), anisotropy=0.55):
    mesh = bpy.data.meshes.new(name)
    bm = bmesh.new()
    bmesh.ops.create_cube(bm, size=1.0)
    bm.to_mesh(mesh)
    bm.free()
    obj = bpy.data.objects.new(name, mesh)
    obj.location = location
    obj.scale = scale
    scene.collection.objects.link(obj)

    mat = bpy.data.materials.new(name + "_Mat")
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    links = mat.node_tree.links
    nodes.clear()
    out = nodes.new("ShaderNodeOutputMaterial")
    vol = nodes.new("ShaderNodeVolumePrincipled")
    set_input(vol, "Color", (*color, 1.0))
    set_input(vol, "Density", density)
    set_input(vol, "Anisotropy", anisotropy)
    links.new(vol.outputs["Volume"], out.inputs["Volume"])
    obj.data.materials.append(mat)
    return obj, vol


# =============================================================================
# SCENE 1: CONCRETE
# Tadao Ando dark board-formed concrete gallery wall with a slowly shifting
# soft north-window diagonal skylight beam.
# =============================================================================
def build_concrete(samples):
    scene = reset_scene(samples=samples, look="AgX - Medium High Contrast", exposure=-0.35, vol_end=40.0)
    setup_compositor(scene, glare_threshold=0.72, glare_strength=0.16, glare_size=0.68)

    world = bpy.data.worlds.new("ConcreteWorld")
    scene.world = world
    world.use_nodes = True
    bg = world.node_tree.nodes["Background"]
    bg.inputs["Color"].default_value = (0.008, 0.011, 0.016, 1.0)
    bg.inputs["Strength"].default_value = 0.16

    # Procedural board-formed dark architectural concrete with recessed P-cones
    mat_wall = bpy.data.materials.new("AndoConcrete")
    mat_wall.use_nodes = True
    nodes = mat_wall.node_tree.nodes
    links = mat_wall.node_tree.links
    nodes.clear()

    out = nodes.new("ShaderNodeOutputMaterial")
    bsdf = nodes.new("ShaderNodeBsdfPrincipled")
    links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])

    tex_coord = nodes.new("ShaderNodeTexCoord")

    # Fine horizontal formwork board texture
    map_board = nodes.new("ShaderNodeMapping")
    map_board.inputs["Scale"].default_value = (0.55, 0.55, 9.5)
    links.new(tex_coord.outputs["Object"], map_board.inputs["Vector"])

    noise_board = nodes.new("ShaderNodeTexNoise")
    noise_board.inputs["Scale"].default_value = 2.8
    noise_board.inputs["Detail"].default_value = 9.0
    noise_board.inputs["Roughness"].default_value = 0.62
    links.new(map_board.outputs["Vector"], noise_board.inputs["Vector"])

    # Subtle concrete pour mottling
    noise_mottle = nodes.new("ShaderNodeTexNoise")
    noise_mottle.inputs["Scale"].default_value = 1.1
    noise_mottle.inputs["Detail"].default_value = 6.0
    noise_mottle.inputs["Roughness"].default_value = 0.56
    links.new(tex_coord.outputs["Object"], noise_mottle.inputs["Vector"])

    # Fine mineral aggregate grain
    noise_micro = nodes.new("ShaderNodeTexNoise")
    noise_micro.inputs["Scale"].default_value = 34.0
    noise_micro.inputs["Detail"].default_value = 8.0
    noise_micro.inputs["Roughness"].default_value = 0.72
    links.new(tex_coord.outputs["Object"], noise_micro.inputs["Vector"])

    # Subtle panel-to-panel tonal variation
    obj_info = nodes.new("ShaderNodeObjectInfo")
    ramp_panel = nodes.new("ShaderNodeValToRGB")
    ramp_panel.color_ramp.elements[0].position = 0.0
    ramp_panel.color_ramp.elements[0].color = (0.86, 0.87, 0.89, 1.0)
    ramp_panel.color_ramp.elements[1].position = 1.0
    ramp_panel.color_ramp.elements[1].color = (1.14, 1.13, 1.12, 1.0)
    links.new(obj_info.outputs["Random"], ramp_panel.inputs["Fac"])

    mix_tex_out = mix_float(nodes, links, fac=0.48, a=noise_mottle.outputs["Fac"], b=noise_board.outputs["Fac"])

    ramp_col = nodes.new("ShaderNodeValToRGB")
    ramp_col.color_ramp.elements[0].position = 0.25
    ramp_col.color_ramp.elements[0].color = (0.032, 0.036, 0.043, 1.0)
    ramp_col.color_ramp.elements[1].position = 0.78
    ramp_col.color_ramp.elements[1].color = (0.095, 0.104, 0.118, 1.0)
    links.new(mix_tex_out, ramp_col.inputs["Fac"])

    base_col = mix_rgba(nodes, links, blend_type="MULTIPLY", fac=1.0, a=ramp_col.outputs["Color"], b=ramp_panel.outputs["Color"])

    # Procedural recessed Tadao Ando P-cone tie-rod impressions (3x2 per 1.8m x 0.9m panel)
    sep_obj = nodes.new("ShaderNodeSeparateXYZ")
    links.new(tex_coord.outputs["Object"], sep_obj.inputs["Vector"])

    abs_x = nodes.new("ShaderNodeMath")
    abs_x.operation = "ABSOLUTE"
    links.new(sep_obj.outputs["X"], abs_x.inputs[0])

    sub_x1 = nodes.new("ShaderNodeMath")
    sub_x1.operation = "SUBTRACT"
    sub_x1.inputs[1].default_value = 0.58
    links.new(abs_x.outputs["Value"], sub_x1.inputs[0])
    d_x1 = nodes.new("ShaderNodeMath")
    d_x1.operation = "ABSOLUTE"
    links.new(sub_x1.outputs["Value"], d_x1.inputs[0])
    dx = nodes.new("ShaderNodeMath")
    dx.operation = "MINIMUM"
    links.new(abs_x.outputs["Value"], dx.inputs[0])
    links.new(d_x1.outputs["Value"], dx.inputs[1])

    abs_z = nodes.new("ShaderNodeMath")
    abs_z.operation = "ABSOLUTE"
    links.new(sep_obj.outputs["Z"], abs_z.inputs[0])
    sub_z = nodes.new("ShaderNodeMath")
    sub_z.operation = "SUBTRACT"
    sub_z.inputs[1].default_value = 0.22
    links.new(abs_z.outputs["Value"], sub_z.inputs[0])
    dz = nodes.new("ShaderNodeMath")
    dz.operation = "ABSOLUTE"
    links.new(sub_z.outputs["Value"], dz.inputs[0])

    dx2 = nodes.new("ShaderNodeMath")
    dx2.operation = "MULTIPLY"
    links.new(dx.outputs["Value"], dx2.inputs[0])
    links.new(dx.outputs["Value"], dx2.inputs[1])
    dz2 = nodes.new("ShaderNodeMath")
    dz2.operation = "MULTIPLY"
    links.new(dz.outputs["Value"], dz2.inputs[0])
    links.new(dz.outputs["Value"], dz2.inputs[1])
    r2 = nodes.new("ShaderNodeMath")
    r2.operation = "ADD"
    links.new(dx2.outputs["Value"], r2.inputs[0])
    links.new(dz2.outputs["Value"], r2.inputs[1])
    r = nodes.new("ShaderNodeMath")
    r.operation = "SQRT"
    links.new(r2.outputs["Value"], r.inputs[0])

    cone_height = nodes.new("ShaderNodeMapRange")
    cone_height.clamp = True
    cone_height.interpolation_type = "SMOOTHSTEP"
    cone_height.inputs["From Min"].default_value = 0.015
    cone_height.inputs["From Max"].default_value = 0.025
    cone_height.inputs["To Min"].default_value = 0.0
    cone_height.inputs["To Max"].default_value = 1.0
    links.new(r.outputs["Value"], cone_height.inputs["Value"])

    cone_ao = nodes.new("ShaderNodeMapRange")
    cone_ao.clamp = True
    cone_ao.inputs["From Min"].default_value = 0.014
    cone_ao.inputs["From Max"].default_value = 0.026
    cone_ao.inputs["To Min"].default_value = 0.25
    cone_ao.inputs["To Max"].default_value = 1.0
    links.new(r.outputs["Value"], cone_ao.inputs["Value"])

    final_col = mix_rgba(nodes, links, blend_type="MULTIPLY", fac=1.0, a=base_col, b=cone_ao.outputs["Result"])
    links.new(final_col, bsdf.inputs["Base Color"])

    map_rough = nodes.new("ShaderNodeMapRange")
    map_rough.inputs["From Min"].default_value = 0.25
    map_rough.inputs["From Max"].default_value = 0.80
    map_rough.inputs["To Min"].default_value = 0.50
    map_rough.inputs["To Max"].default_value = 0.84
    links.new(mix_tex_out, map_rough.inputs["Value"])
    links.new(map_rough.outputs["Result"], bsdf.inputs["Roughness"])
    set_input(bsdf, "Specular IOR Level", 0.44)

    bump1 = nodes.new("ShaderNodeBump")
    bump1.inputs["Strength"].default_value = 0.14
    bump1.inputs["Distance"].default_value = 0.008
    links.new(noise_board.outputs["Fac"], bump1.inputs["Height"])

    bump2 = nodes.new("ShaderNodeBump")
    bump2.inputs["Strength"].default_value = 0.10
    bump2.inputs["Distance"].default_value = 0.003
    links.new(noise_micro.outputs["Fac"], bump2.inputs["Height"])
    links.new(bump1.outputs["Normal"], bump2.inputs["Normal"])

    bump_cone = nodes.new("ShaderNodeBump")
    bump_cone.inputs["Strength"].default_value = 0.85
    bump_cone.inputs["Distance"].default_value = 0.016
    links.new(cone_height.outputs["Result"], bump_cone.inputs["Height"])
    links.new(bump2.outputs["Normal"], bump_cone.inputs["Normal"])
    links.new(bump_cone.outputs["Normal"], bsdf.inputs["Normal"])

    mat_seam = bpy.data.materials.new("RevealShadow")
    mat_seam.use_nodes = True
    set_input(mat_seam.node_tree.nodes["Principled BSDF"], "Base Color", (0.010, 0.012, 0.016, 1.0))
    set_input(mat_seam.node_tree.nodes["Principled BSDF"], "Roughness", 0.90)

    # Tadao Ando formwork panel wall (8x6 panels with recessed shadow-gap reveal above gallery floor)
    pw, ph, gap = 1.80, 0.90, 0.014
    cols, rows = 9, 6
    start_x = -(cols * pw) * 0.5 + pw * 0.5
    start_z = 0.09 + ph * 0.5

    for r_idx in range(rows):
        for c_idx in range(cols):
            cx = start_x + c_idx * pw
            cz = start_z + r_idx * ph
            mesh = bpy.data.meshes.new(f"Panel_{r_idx}_{c_idx}")
            bm = bmesh.new()
            bmesh.ops.create_cube(bm, size=1.0)
            bmesh.ops.scale(bm, vec=(pw - gap, 0.24, ph - gap), verts=bm.verts)
            bmesh.ops.bevel(bm, geom=bm.edges[:], offset=0.009, segments=2, affect="EDGES")
            bm.to_mesh(mesh)
            bm.free()
            obj = bpy.data.objects.new(f"Panel_{r_idx}_{c_idx}", mesh)
            obj.location = (cx, 0.12, cz)
            obj.data.materials.append(mat_wall)
            scene.collection.objects.link(obj)

    back_mesh = bpy.data.meshes.new("BackPlate")
    bm = bmesh.new()
    bmesh.ops.create_grid(bm, x_segments=1, y_segments=1, size=20.0)
    bm.to_mesh(back_mesh)
    bm.free()
    back_obj = bpy.data.objects.new("BackPlate", back_mesh)
    back_obj.location = (0.0, 0.05, 3.0)
    back_obj.rotation_euler = (math.radians(90), 0.0, 0.0)
    back_obj.data.materials.append(mat_seam)
    scene.collection.objects.link(back_obj)

    # Honed dark gallery floor catching soft diagonal skylight reflection
    mat_floor = bpy.data.materials.new("HonedFloor")
    mat_floor.use_nodes = True
    fn = mat_floor.node_tree.nodes
    fl = mat_floor.node_tree.links
    fbsdf = fn["Principled BSDF"]
    set_input(fbsdf, "Base Color", (0.022, 0.025, 0.031, 1.0))
    set_input(fbsdf, "Specular IOR Level", 0.58)
    fnoise = fn.new("ShaderNodeTexNoise")
    fnoise.inputs["Scale"].default_value = 3.2
    fnoise.inputs["Detail"].default_value = 6.0
    fmap = fn.new("ShaderNodeMapRange")
    fmap.inputs["From Min"].default_value = 0.2
    fmap.inputs["From Max"].default_value = 0.8
    fmap.inputs["To Min"].default_value = 0.18
    fmap.inputs["To Max"].default_value = 0.36
    fl.new(fnoise.outputs["Fac"], fmap.inputs["Value"])
    fl.new(fmap.outputs["Result"], fbsdf.inputs["Roughness"])

    floor_mesh = bpy.data.meshes.new("GalleryFloor")
    bm = bmesh.new()
    bmesh.ops.create_grid(bm, x_segments=2, y_segments=2, size=24.0)
    bm.to_mesh(floor_mesh)
    bm.free()
    floor_obj = bpy.data.objects.new("GalleryFloor", floor_mesh)
    floor_obj.location = (0.0, -4.0, 0.0)
    floor_obj.data.materials.append(mat_floor)
    scene.collection.objects.link(floor_obj)

    # Off-camera architectural skylight roof slit positioned HIGH and FAR RIGHT (100% outside camera frustum)
    # Casts a crisp-yet-soft diagonal Tadao Ando north-window light wedge across the concrete wall!
    mat_baffle = bpy.data.materials.new("RoofBaffle")
    mat_baffle.use_nodes = True
    set_input(mat_baffle.node_tree.nodes["Principled BSDF"], "Base Color", (0.01, 0.01, 0.01, 1.0))

    def add_baffle(name, loc, scale, rot_deg=(0, 0, 0)):
        m = bpy.data.meshes.new(name)
        b = bmesh.new()
        bmesh.ops.create_cube(b, size=1.0)
        b.to_mesh(m)
        b.free()
        o = bpy.data.objects.new(name, m)
        o.location = loc
        o.scale = scale
        o.rotation_euler = tuple(math.radians(a) for a in rot_deg)
        o.data.materials.append(mat_baffle)
        scene.collection.objects.link(o)
        return o

    # Ceiling overhang + angled north-window aperture high above the camera (z > 5.2, completely out of frame)
    add_baffle("CeilingLeft", (-2.6, -2.5, 5.7), (10.5, 7.0, 0.25), (0, 0, 0))
    add_baffle("CeilingRight", (6.2, -2.5, 5.7), (5.5, 7.0, 0.25), (0, 0, 0))
    add_baffle("SkylightSplay", (3.6, -4.8, 5.7), (6.0, 2.2, 0.25), (0, 0, 0))

    # Subtle volumetric museum air catching the diagonal skylight beam
    make_volume_box(
        scene,
        "GalleryAir",
        (0.0, -2.0, 2.6),
        (16.0, 5.5, 5.5),
        density=0.0045,
        color=(0.74, 0.84, 0.96),
        anisotropy=0.58,
    )

    # Focused diagonal north-window skylight (casting a sculptural diagonal parallelogram across the wall)
    key = add_area_light(
        scene,
        "NorthSkylight",
        location=(5.4, -3.6, 8.6),
        target=(-0.6, 0.0, 1.6),
        energy=3200.0,
        color=(0.82, 0.90, 1.0),
        size_x=0.95,
        size_y=2.6,
        spread_deg=26.0,
    )

    # Quiet cool gallery ambient fill so shadowed concrete panels stay deeply sculptural
    add_area_light(
        scene,
        "GalleryAmbient",
        location=(-4.8, -6.2, 2.8),
        target=(0.5, 0.0, 2.0),
        energy=225.0,
        color=(0.54, 0.66, 0.84),
        size_x=9.0,
        size_y=6.0,
        spread_deg=140.0,
    )

    # Subtle architectural perspective: angled ~10 deg across the wall, showing gallery floor shadow-reveal at bottom
    cam = add_camera(scene, location=(-1.45, -7.8, 1.85), target=(0.35, 0.0, 2.10), lens=40.0, fstop=4.0, focus_dist=7.9)

    # Seamless 2*pi animation: diagonal north-window skylight drifts slowly across the concrete panels
    for f in range(0, N_FRAMES + 2):
        theta = 2.0 * math.pi * (f - 1) / N_FRAMES
        lx = 5.4 + 1.35 * math.sin(theta)
        ly = -3.6 + 0.45 * math.cos(theta)
        lz = 8.6 + 0.55 * math.cos(theta)
        key.location = (lx, ly, lz)
        tgt = Vector((-0.6 + 0.90 * math.sin(theta), 0.0, 1.6 + 0.25 * math.cos(theta)))
        key.rotation_euler = (tgt - key.location).to_track_quat("-Z", "Y").to_euler()
        key.data.energy = 3200.0 * (1.0 + 0.10 * math.sin(theta - 0.6))
        key.keyframe_insert("location", frame=f)
        key.keyframe_insert("rotation_euler", frame=f)
        key.data.keyframe_insert("energy", frame=f)

        cam.location = (-1.45 + 0.08 * math.sin(theta), -7.8 + 0.04 * math.cos(theta), 1.85 + 0.02 * math.sin(theta))
        cam.keyframe_insert("location", frame=f)

    set_linear_fcurves(key)
    set_linear_fcurves(key.data)
    set_linear_fcurves(cam)
    return scene


# =============================================================================
# SCENE 2: SEASCAPE
# Dead-calm nocturnal ocean swell meeting mist-softened dark indigo-slate sky
# with subtle moonlight reflection.
# =============================================================================
def build_seascape(samples):
    scene = reset_scene(samples=samples, look="AgX - Medium High Contrast", exposure=-0.30, vol_end=260.0)
    setup_compositor(scene, glare_threshold=0.65, glare_strength=0.22, glare_size=0.72)

    # Deep nocturnal indigo-slate sky with subtle mist-softened horizon and veiled moon glow
    world = bpy.data.worlds.new("SeascapeWorld")
    scene.world = world
    world.use_nodes = True
    wn = world.node_tree.nodes
    wl = world.node_tree.links
    wn.clear()

    wout = wn.new("ShaderNodeOutputWorld")
    wbg = wn.new("ShaderNodeBackground")
    wbg.inputs["Strength"].default_value = 1.0
    wl.new(wbg.outputs["Background"], wout.inputs["Surface"])

    tc = wn.new("ShaderNodeTexCoord")
    sep = wn.new("ShaderNodeSeparateXYZ")
    wl.new(tc.outputs["Generated"], sep.inputs["Vector"])

    # Calm dark indigo-slate vertical gradient (horizon glows softly, upper sky is deep midnight)
    ramp_sky = wn.new("ShaderNodeValToRGB")
    ramp_sky.color_ramp.interpolation = "EASE"
    ramp_sky.color_ramp.elements[0].position = 0.0
    ramp_sky.color_ramp.elements[0].color = (0.024, 0.042, 0.072, 1.0)
    ramp_sky.color_ramp.elements[1].position = 0.44
    ramp_sky.color_ramp.elements[1].color = (0.003, 0.006, 0.014, 1.0)
    e1 = ramp_sky.color_ramp.elements.new(0.08)
    e1.color = (0.017, 0.030, 0.054, 1.0)
    e2 = ramp_sky.color_ramp.elements.new(0.20)
    e2.color = (0.008, 0.015, 0.030, 1.0)
    wl.new(sep.outputs["Z"], ramp_sky.inputs["Fac"])

    # Subtle diffused moon veil above the horizon (strictly understated, never a white blob)
    moon_dir = Vector((0.06, 0.985, 0.16)).normalized()
    dot_node = wn.new("ShaderNodeVectorMath")
    dot_node.operation = "DOT_PRODUCT"
    dot_node.inputs[1].default_value = (moon_dir.x, moon_dir.y, moon_dir.z)
    wl.new(tc.outputs["Generated"], dot_node.inputs[0])

    moon_pow = wn.new("ShaderNodeMapRange")
    moon_pow.clamp = True
    moon_pow.inputs["From Min"].default_value = 0.90
    moon_pow.inputs["From Max"].default_value = 1.0
    moon_pow.inputs["To Min"].default_value = 0.0
    moon_pow.inputs["To Max"].default_value = 1.0
    wl.new(dot_node.outputs["Value"], moon_pow.inputs["Value"])

    moon_curve = wn.new("ShaderNodeMath")
    moon_curve.operation = "POWER"
    moon_curve.inputs[1].default_value = 5.5
    wl.new(moon_pow.outputs["Result"], moon_curve.inputs[0])

    # Subtle drifting high nocturnal cloud strata (4D periodic noise)
    v_cos = wn.new("ShaderNodeValue")
    v_sin = wn.new("ShaderNodeValue")

    cloud_map = wn.new("ShaderNodeMapping")
    cloud_map.inputs["Scale"].default_value = (1.6, 1.2, 6.5)
    wl.new(tc.outputs["Generated"], cloud_map.inputs["Vector"])

    cloud_noise = wn.new("ShaderNodeTexNoise")
    cloud_noise.noise_dimensions = "4D"
    cloud_noise.inputs["Scale"].default_value = 2.6
    cloud_noise.inputs["Detail"].default_value = 5.0
    cloud_noise.inputs["Roughness"].default_value = 0.58
    wl.new(cloud_map.outputs["Vector"], cloud_noise.inputs["Vector"])
    wl.new(v_cos.outputs["Value"], cloud_noise.inputs["W"])

    cloud_tint = wn.new("ShaderNodeValToRGB")
    cloud_tint.color_ramp.elements[0].position = 0.36
    cloud_tint.color_ramp.elements[0].color = (0.0, 0.0, 0.0, 1.0)
    cloud_tint.color_ramp.elements[1].position = 0.80
    cloud_tint.color_ramp.elements[1].color = (0.028, 0.046, 0.078, 1.0)
    wl.new(cloud_noise.outputs["Fac"], cloud_tint.inputs["Fac"])

    cloud_added = mix_rgba(wn, wl, blend_type="ADD", fac=0.28, a=ramp_sky.outputs["Color"], b=cloud_tint.outputs["Color"])
    sky_final = mix_rgba(wn, wl, blend_type="ADD", fac=moon_curve.outputs["Value"], a=cloud_added, b=(0.14, 0.21, 0.32, 1.0))
    wl.new(sky_final, wbg.inputs["Color"])

    # High-res ocean plane stretching smoothly to a distant horizon (y = 220m)
    nx, ny = 170, 170
    mesh = bpy.data.meshes.new("OceanMesh")
    bm = bmesh.new()
    verts_grid = []
    for iy in range(ny):
        v = iy / (ny - 1)
        y = 1.2 + 225.0 * (v ** 2.15)
        half_w = 24.0 + y * 0.96
        row_v = []
        for ix in range(nx):
            u = ix / (nx - 1) - 0.5
            x = u * 2.0 * half_w
            row_v.append(bm.verts.new((x, y, 0.0)))
        verts_grid.append(row_v)
    for iy in range(ny - 1):
        for ix in range(nx - 1):
            bm.faces.new((
                verts_grid[iy][ix],
                verts_grid[iy][ix + 1],
                verts_grid[iy + 1][ix + 1],
                verts_grid[iy + 1][ix],
            ))
    for f in bm.faces:
        f.smooth = True
    bm.to_mesh(mesh)
    bm.free()
    ocean_obj = bpy.data.objects.new("Ocean", mesh)
    scene.collection.objects.link(ocean_obj)

    # Nocturnal obsidian-indigo ocean water catching soft broken moonlight shimmer
    mat_sea = bpy.data.materials.new("NocturnalSea")
    mat_sea.use_nodes = True
    sn = mat_sea.node_tree.nodes
    sl = mat_sea.node_tree.links
    sn.clear()

    sout = sn.new("ShaderNodeOutputMaterial")
    sbsdf = sn.new("ShaderNodeBsdfPrincipled")
    set_input(sbsdf, "Base Color", (0.003, 0.007, 0.015, 1.0))
    set_input(sbsdf, "IOR", 1.333)
    set_input(sbsdf, "Specular IOR Level", 0.42)
    set_input(sbsdf, "Coat Weight", 0.0)
    sl.new(sbsdf.outputs["BSDF"], sout.inputs["Surface"])

    stc = sn.new("ShaderNodeTexCoord")
    v_w_cos = sn.new("ShaderNodeValue")
    v_w_sin = sn.new("ShaderNodeValue")

    comb_off = sn.new("ShaderNodeCombineXYZ")
    sl.new(v_w_cos.outputs["Value"], comb_off.inputs["X"])
    sl.new(v_w_sin.outputs["Value"], comb_off.inputs["Y"])

    # Primary calm rolling swell capillary ripples
    map_r1 = sn.new("ShaderNodeMapping")
    map_r1.inputs["Scale"].default_value = (0.16, 0.62, 1.0)
    sl.new(stc.outputs["Object"], map_r1.inputs["Vector"])

    vec_add1 = sn.new("ShaderNodeVectorMath")
    vec_add1.operation = "ADD"
    sl.new(map_r1.outputs["Vector"], vec_add1.inputs[0])
    sl.new(comb_off.outputs["Vector"], vec_add1.inputs[1])

    noise_swell = sn.new("ShaderNodeTexNoise")
    noise_swell.noise_dimensions = "4D"
    noise_swell.inputs["Scale"].default_value = 0.85
    noise_swell.inputs["Detail"].default_value = 7.0
    noise_swell.inputs["Roughness"].default_value = 0.55
    sl.new(vec_add1.outputs["Vector"], noise_swell.inputs["Vector"])
    sl.new(v_w_cos.outputs["Value"], noise_swell.inputs["W"])

    # Secondary fine sea-surface micro-ripples that break moonlight into soft silver ribbons
    map_r2 = sn.new("ShaderNodeMapping")
    map_r2.inputs["Scale"].default_value = (0.55, 2.2, 1.0)
    sl.new(stc.outputs["Object"], map_r2.inputs["Vector"])

    noise_cap = sn.new("ShaderNodeTexNoise")
    noise_cap.noise_dimensions = "4D"
    noise_cap.inputs["Scale"].default_value = 1.9
    noise_cap.inputs["Detail"].default_value = 8.0
    noise_cap.inputs["Roughness"].default_value = 0.58
    sl.new(map_r2.outputs["Vector"], noise_cap.inputs["Vector"])
    sl.new(v_w_sin.outputs["Value"], noise_cap.inputs["W"])

    rough_map = sn.new("ShaderNodeMapRange")
    rough_map.inputs["From Min"].default_value = 0.25
    rough_map.inputs["From Max"].default_value = 0.78
    rough_map.inputs["To Min"].default_value = 0.085
    rough_map.inputs["To Max"].default_value = 0.175
    sl.new(noise_swell.outputs["Fac"], rough_map.inputs["Value"])
    sl.new(rough_map.outputs["Result"], sbsdf.inputs["Roughness"])

    bump_a = sn.new("ShaderNodeBump")
    bump_a.inputs["Strength"].default_value = 0.24
    bump_a.inputs["Distance"].default_value = 0.07
    sl.new(noise_swell.outputs["Fac"], bump_a.inputs["Height"])

    bump_b = sn.new("ShaderNodeBump")
    bump_b.inputs["Strength"].default_value = 0.09
    bump_b.inputs["Distance"].default_value = 0.018
    sl.new(noise_cap.outputs["Fac"], bump_b.inputs["Height"])
    sl.new(bump_a.outputs["Normal"], bump_b.inputs["Normal"])
    sl.new(bump_b.outputs["Normal"], sbsdf.inputs["Normal"])

    ocean_obj.data.materials.append(mat_sea)

    # Exact 2*pi periodic geometric ocean swells via harmonic shape keys
    ocean_obj.shape_key_add(name="Basis", from_mix=False)
    sk_c1 = ocean_obj.shape_key_add(name="WaveC1", from_mix=False)
    sk_s1 = ocean_obj.shape_key_add(name="WaveS1", from_mix=False)
    sk_c2 = ocean_obj.shape_key_add(name="WaveC2", from_mix=False)
    sk_s2 = ocean_obj.shape_key_add(name="WaveS2", from_mix=False)
    for sk in (sk_c1, sk_s1, sk_c2, sk_s2):
        sk.slider_min = -1.5
        sk.slider_max = 1.5

    waves_h1 = [
        (0.048, 0.28, 0.22),
        (-0.068, 0.21, 0.15),
        (0.022, 0.39, 0.10),
    ]
    waves_h2 = [
        (0.11, 0.48, 0.065),
        (-0.095, 0.58, 0.048),
    ]

    for idx, v in enumerate(mesh.vertices):
        x, y = v.co.x, v.co.y
        fade = max(0.0, 1.0 - max(0.0, (y - 120.0) / 100.0))
        c1 = s1 = c2 = s2 = 0.0
        for kx, ky, amp in waves_h1:
            ph = kx * x + ky * y
            c1 += amp * math.cos(ph) * fade
            s1 += amp * math.sin(ph) * fade
        for kx, ky, amp in waves_h2:
            ph = kx * x + ky * y
            c2 += amp * math.cos(ph) * fade
            s2 += amp * math.sin(ph) * fade
        sk_c1.data[idx].co = (x, y, c1)
        sk_s1.data[idx].co = (x, y, s1)
        sk_c2.data[idx].co = (x, y, c2)
        sk_s2.data[idx].co = (x, y, s2)

    # Whisper-soft sea mist hugging the far horizon so water dissolves gently into the indigo sky
    mist_box, mvol = make_volume_box(
        scene,
        "HorizonSeaMist",
        location=(0.0, 125.0, 4.5),
        scale=(360.0, 195.0, 14.0),
        density=0.004,
        color=(0.16, 0.26, 0.42),
        anisotropy=0.45,
    )
    mmat = mist_box.data.materials[0]
    mn = mmat.node_tree.nodes
    ml = mmat.node_tree.links
    mtc = mn.new("ShaderNodeTexCoord")
    msep = mn.new("ShaderNodeSeparateXYZ")
    ml.new(mtc.outputs["Generated"], msep.inputs["Vector"])

    # Smooth vertical fade to zero well below top of box (zero visible box edge!)
    mramp_z = mn.new("ShaderNodeValToRGB")
    mramp_z.color_ramp.interpolation = "EASE"
    mramp_z.color_ramp.elements[0].position = 0.0
    mramp_z.color_ramp.elements[0].color = (0.0045, 0.0045, 0.0045, 1.0)
    mramp_z.color_ramp.elements[1].position = 0.65
    mramp_z.color_ramp.elements[1].color = (0.0, 0.0, 0.0, 1.0)
    ml.new(msep.outputs["Z"], mramp_z.inputs["Fac"])

    # Smooth depth ramp so mist builds gently toward the distant horizon
    mramp_y = mn.new("ShaderNodeMapRange")
    mramp_y.clamp = True
    mramp_y.interpolation_type = "SMOOTHSTEP"
    mramp_y.inputs["From Min"].default_value = 0.05
    mramp_y.inputs["From Max"].default_value = 0.60
    mramp_y.inputs["To Min"].default_value = 0.0
    mramp_y.inputs["To Max"].default_value = 1.0
    ml.new(msep.outputs["Y"], mramp_y.inputs["Value"])

    mdens = mn.new("ShaderNodeMath")
    mdens.operation = "MULTIPLY"
    ml.new(mramp_z.outputs["Color"], mdens.inputs[0])
    ml.new(mramp_y.outputs["Result"], mdens.inputs[1])
    ml.new(mdens.outputs["Value"], mvol.inputs["Density"])

    # Physical distant moonlight SUN light (soft subtle silver shimmer across dark ocean swells)
    moon_sun = add_sun_light(
        scene,
        "MoonSun",
        direction_vec=(-0.06, -0.985, -0.16),
        energy=0.075,
        color=(0.72, 0.84, 1.0),
        angle_deg=11.0,
    )

    # Camera: low serene maritime framing, horizon ~40% from bottom, open calm dark sky above
    cam = add_camera(scene, location=(0.0, -3.5, 3.2), target=(0.0, 52.0, 5.2), lens=50.0, fstop=4.0, focus_dist=32.0)

    for f in range(0, N_FRAMES + 2):
        theta = 2.0 * math.pi * (f - 1) / N_FRAMES
        sk_c1.value = math.cos(theta)
        sk_s1.value = math.sin(theta)
        sk_c2.value = math.cos(2.0 * theta)
        sk_s2.value = math.sin(2.0 * theta)
        for sk in (sk_c1, sk_s1, sk_c2, sk_s2):
            sk.keyframe_insert("value", frame=f)

        v_w_cos.outputs[0].default_value = 0.30 * math.cos(theta)
        v_w_sin.outputs[0].default_value = 0.30 * math.sin(theta)
        v_w_cos.outputs[0].keyframe_insert("default_value", frame=f)
        v_w_sin.outputs[0].keyframe_insert("default_value", frame=f)

        v_cos.outputs[0].default_value = 0.22 * math.cos(theta)
        v_sin.outputs[0].default_value = 0.22 * math.sin(theta)
        v_cos.outputs[0].keyframe_insert("default_value", frame=f)
        v_sin.outputs[0].keyframe_insert("default_value", frame=f)

        moon_sun.data.energy = 0.075 * (1.0 + 0.08 * math.sin(theta))
        moon_sun.data.keyframe_insert("energy", frame=f)

        cam.location = (0.0, -3.5, 3.2 + 0.05 * math.sin(theta))
        cam.keyframe_insert("location", frame=f)

    set_linear_fcurves(mesh.shape_keys)
    set_linear_fcurves(mat_sea.node_tree)
    set_linear_fcurves(world.node_tree)
    set_linear_fcurves(moon_sun.data)
    set_linear_fcurves(cam)
    return scene


# =============================================================================
# SCENE 3: LONG-SHUTTER
# Dark brutalist architectural concrete tunnel with smooth silky horizontal
# silver motion-blur light streaks gliding past.
# =============================================================================
def build_long_shutter(samples):
    scene = reset_scene(
        samples=samples,
        look="AgX - Medium High Contrast",
        exposure=-0.12,
        use_motion_blur=True,
        shutter=1.5,
        vol_end=45.0,
    )
    setup_compositor(scene, glare_threshold=0.58, glare_strength=0.26, glare_size=0.76)

    world = bpy.data.worlds.new("TunnelWorld")
    scene.world = world
    world.use_nodes = True
    bg = world.node_tree.nodes["Background"]
    bg.inputs["Color"].default_value = (0.008, 0.011, 0.016, 1.0)
    bg.inputs["Strength"].default_value = 0.18

    # Brutalist ribbed concrete material
    mat_brut = bpy.data.materials.new("BrutalistConcrete")
    mat_brut.use_nodes = True
    bn = mat_brut.node_tree.nodes
    bl = mat_brut.node_tree.links
    bbsdf = bn["Principled BSDF"]
    btc = bn.new("ShaderNodeTexCoord")
    bnoise = bn.new("ShaderNodeTexNoise")
    bnoise.inputs["Scale"].default_value = 3.2
    bnoise.inputs["Detail"].default_value = 8.0
    bnoise.inputs["Roughness"].default_value = 0.65
    bl.new(btc.outputs["Object"], bnoise.inputs["Vector"])

    bramp = bn.new("ShaderNodeValToRGB")
    bramp.color_ramp.elements[0].position = 0.25
    bramp.color_ramp.elements[0].color = (0.026, 0.030, 0.038, 1.0)
    bramp.color_ramp.elements[1].position = 0.78
    bramp.color_ramp.elements[1].color = (0.075, 0.084, 0.098, 1.0)
    bl.new(bnoise.outputs["Fac"], bramp.inputs["Fac"])
    bl.new(bramp.outputs["Color"], bbsdf.inputs["Base Color"])

    brmap = bn.new("ShaderNodeMapRange")
    brmap.inputs["To Min"].default_value = 0.44
    brmap.inputs["To Max"].default_value = 0.76
    bl.new(bnoise.outputs["Fac"], brmap.inputs["Value"])
    bl.new(brmap.outputs["Result"], bbsdf.inputs["Roughness"])
    set_input(bbsdf, "Specular IOR Level", 0.48)

    bbump = bn.new("ShaderNodeBump")
    bbump.inputs["Strength"].default_value = 0.16
    bbump.inputs["Distance"].default_value = 0.008
    bl.new(bnoise.outputs["Fac"], bbump.inputs["Height"])
    bl.new(bbump.outputs["Normal"], bbsdf.inputs["Normal"])

    # Damp dark concrete floor reflecting the gliding silver streaks
    mat_floor = bpy.data.materials.new("TunnelFloor")
    mat_floor.use_nodes = True
    fn = mat_floor.node_tree.nodes
    fl = mat_floor.node_tree.links
    fbsdf = fn["Principled BSDF"]
    set_input(fbsdf, "Base Color", (0.016, 0.020, 0.026, 1.0))
    set_input(fbsdf, "Specular IOR Level", 0.64)
    set_input(fbsdf, "Coat Weight", 0.30)
    set_input(fbsdf, "Coat Roughness", 0.10)
    fnoise = fn.new("ShaderNodeTexNoise")
    fnoise.inputs["Scale"].default_value = 1.9
    fnoise.inputs["Detail"].default_value = 6.0
    fmap = fn.new("ShaderNodeMapRange")
    fmap.inputs["From Min"].default_value = 0.25
    fmap.inputs["From Max"].default_value = 0.78
    fmap.inputs["To Min"].default_value = 0.10
    fmap.inputs["To Max"].default_value = 0.32
    fl.new(fnoise.outputs["Fac"], fmap.inputs["Value"])
    fl.new(fmap.outputs["Result"], fbsdf.inputs["Roughness"])

    def add_box(name, loc, scale, mat, bevel=0.02):
        m = bpy.data.meshes.new(name)
        b = bmesh.new()
        bmesh.ops.create_cube(b, size=1.0)
        bmesh.ops.scale(b, vec=scale, verts=b.verts)
        if bevel > 0:
            bmesh.ops.bevel(b, geom=b.edges[:], offset=bevel, segments=2, affect="EDGES")
        b.to_mesh(m)
        b.free()
        o = bpy.data.objects.new(name, m)
        o.location = loc
        o.data.materials.append(mat)
        scene.collection.objects.link(o)
        return o

    add_box("BackWall", (0.0, 5.2, 2.8), (64.0, 0.6, 6.2), mat_brut, bevel=0.0)
    add_box("Ceiling", (0.0, 1.5, 5.8), (64.0, 9.0, 0.6), mat_brut, bevel=0.0)
    add_box("Floor", (0.0, 1.5, -0.15), (64.0, 9.5, 0.3), mat_floor, bevel=0.0)
    add_box("Curb", (0.0, 4.55, 0.22), (64.0, 0.85, 0.44), mat_brut, bevel=0.03)
    add_box("UpperLedge", (0.0, 4.72, 4.05), (64.0, 0.55, 0.26), mat_brut, bevel=0.025)

    rib_spacing = 2.4
    for i in range(-12, 13):
        rx = i * rib_spacing
        add_box(f"Pier_{i}", (rx, 4.65, 2.85), (0.48, 0.72, 5.7), mat_brut, bevel=0.02)
        add_box(f"Beam_{i}", (rx, 1.6, 5.25), (0.48, 7.6, 0.65), mat_brut, bevel=0.02)

    def make_streak_mat(name, color, strength):
        mat = bpy.data.materials.new(name)
        mat.use_nodes = True
        if hasattr(mat, "surface_render_method"):
            mat.surface_render_method = "BLENDED"
        ns = mat.node_tree.nodes
        ls = mat.node_tree.links
        ns.clear()

        out = ns.new("ShaderNodeOutputMaterial")
        mix = ns.new("ShaderNodeMixShader")
        transp = ns.new("ShaderNodeBsdfTransparent")
        emis = ns.new("ShaderNodeEmission")
        emis.inputs["Color"].default_value = (*color, 1.0)
        emis.inputs["Strength"].default_value = strength

        uv = ns.new("ShaderNodeTexCoord")
        sep = ns.new("ShaderNodeSeparateXYZ")
        ls.new(uv.outputs["Generated"], sep.inputs["Vector"])

        def sine_bell(sock, power):
            m1 = ns.new("ShaderNodeMath")
            m1.operation = "MULTIPLY"
            m1.inputs[1].default_value = math.pi
            ls.new(sock, m1.inputs[0])
            s1 = ns.new("ShaderNodeMath")
            s1.operation = "SINE"
            ls.new(m1.outputs["Value"], s1.inputs[0])
            c1 = ns.new("ShaderNodeMath")
            c1.operation = "MAXIMUM"
            c1.inputs[1].default_value = 0.0
            ls.new(s1.outputs["Value"], c1.inputs[0])
            p1 = ns.new("ShaderNodeMath")
            p1.operation = "POWER"
            p1.inputs[1].default_value = power
            ls.new(c1.outputs["Value"], p1.inputs[0])
            return p1.outputs["Value"]

        bell_u = sine_bell(sep.outputs["X"], 2.0)
        bell_v = sine_bell(sep.outputs["Z"], 2.6)
        prod = ns.new("ShaderNodeMath")
        prod.operation = "MULTIPLY"
        ls.new(bell_u, prod.inputs[0])
        ls.new(bell_v, prod.inputs[1])

        ls.new(prod.outputs["Value"], mix.inputs["Fac"])
        ls.new(transp.outputs["BSDF"], mix.inputs[1])
        ls.new(emis.outputs["Emission"], mix.inputs[2])
        ls.new(mix.outputs["Shader"], out.inputs["Surface"])
        return mat

    # Evenly phased silky horizontal silver light streaks around L_span=18m so EVERY frame
    # has balanced, silky horizontal silver motion-blur ribbons and never drops to empty black!
    L_span = 18.0
    streak_specs = [
        # (y_depth, z_height, length, thickness, color, strength, speed_mult, x_offset)
        (1.75, 1.05, 8.5, 0.044, (0.84, 0.90, 0.98), 4.2, 1, 0.0),
        (1.85, 0.96, 7.6, 0.026, (0.70, 0.80, 0.94), 3.4, 1, 9.0),
        (2.35, 1.38, 10.2, 0.036, (0.80, 0.88, 0.98), 3.8, 2, 4.5),
        (2.45, 1.24, 9.0, 0.022, (0.68, 0.78, 0.92), 3.0, 2, 13.5),
        (3.10, 1.72, 11.4, 0.032, (0.76, 0.85, 0.96), 3.2, 1, 3.0),
        (3.20, 1.62, 10.6, 0.024, (0.66, 0.76, 0.92), 2.8, 1, 12.0),
        (2.05, 0.74, 6.8, 0.020, (0.72, 0.82, 0.94), 2.6, 2, 7.2),
        (3.65, 2.15, 9.8, 0.022, (0.60, 0.72, 0.88), 2.2, 1, 15.2),
    ]

    movers = []
    for idx, (yd, zh, length, thick, col, strength, speed_mult, x0) in enumerate(streak_specs):
        mat_s = make_streak_mat(f"StreakMat_{idx}", col, strength)
        mover = bpy.data.objects.new(f"StreakMover_{idx}", None)
        scene.collection.objects.link(mover)

        for tile in (-2, -1, 0, 1, 2):
            m = bpy.data.meshes.new(f"Streak_{idx}_{tile}")
            b = bmesh.new()
            v0 = b.verts.new((-length * 0.5, 0.0, -thick * 0.5))
            v1 = b.verts.new((length * 0.5, 0.0, -thick * 0.5))
            v2 = b.verts.new((length * 0.5, 0.0, thick * 0.5))
            v3 = b.verts.new((-length * 0.5, 0.0, thick * 0.5))
            b.faces.new((v0, v1, v2, v3))
            b.to_mesh(m)
            b.free()
            so = bpy.data.objects.new(f"Streak_{idx}_{tile}", m)
            so.location = (x0 + tile * L_span, yd, zh)
            so.data.materials.append(mat_s)
            so.parent = mover
            so.visible_shadow = False
            scene.collection.objects.link(so)

        # Synchronized soft silver bounce lights on alternating streaks for lively grazing on concrete piers
        if idx in (0, 1, 2, 3):
            for tile in (-1, 0, 1):
                ld = bpy.data.lights.new(f"StreakLight_{idx}_{tile}", "AREA")
                ld.shape = "RECTANGLE"
                ld.size = length * 0.50
                ld.size_y = 0.25
                ld.energy = 68.0
                ld.color = col
                ld.spread = math.radians(130.0)
                lo = bpy.data.objects.new(f"StreakLight_{idx}_{tile}", ld)
                lo.location = (x0 + tile * L_span, yd + 0.2, zh)
                lo.rotation_euler = (math.radians(-78), 0.0, 0.0)
                lo.parent = mover
                scene.collection.objects.link(lo)

        movers.append((mover, speed_mult))

    # Steady calm architectural tunnel soffit lights so brutalist concrete piers always hold sculptural depth
    for rx in (-8.4, -3.6, 1.2, 6.0, 10.8):
        add_area_light(
            scene,
            f"TunnelSoffit_{rx}",
            location=(rx, 2.2, 4.9),
            target=(rx, 4.2, 1.2),
            energy=95.0,
            color=(0.60, 0.72, 0.88),
            size_x=1.5,
            size_y=2.4,
            spread_deg=92.0,
        )

    # Subtle tunnel atmosphere volume (controlled density so dark concrete stays crisp)
    make_volume_box(
        scene,
        "TunnelHaze",
        (0.0, 2.2, 2.4),
        (48.0, 9.0, 6.0),
        density=0.0055,
        color=(0.60, 0.72, 0.88),
        anisotropy=0.60,
    )

    # Camera framed with brutalist ribs receding across upper/right and silky streaks gliding smoothly across lower-mid
    add_camera(scene, location=(-2.0, -2.8, 1.48), target=(1.5, 4.2, 1.72), lens=36.0, fstop=2.8, focus_dist=5.8)

    for f in range(0, N_FRAMES + 2):
        frac = (f - 1) / float(N_FRAMES)
        for mover, speed_mult in movers:
            mover.location.x = frac * L_span * speed_mult
            mover.keyframe_insert("location", index=0, frame=f)

    for mover, _ in movers:
        set_linear_fcurves(mover)
    return scene


# =============================================================================
# SCENE 4: MONOLITH
# Curved dark concrete and brushed titanium architectural courtyard wall with
# slowly grazing moonlight.
# =============================================================================
def build_monolith(samples):
    scene = reset_scene(samples=samples, look="AgX - Medium High Contrast", exposure=-0.12, vol_end=60.0)
    setup_compositor(scene, glare_threshold=0.68, glare_strength=0.18, glare_size=0.70)

    # Calm moonlit nocturnal sky gradient behind the sculpted curved roofline
    world = bpy.data.worlds.new("MonolithWorld")
    scene.world = world
    world.use_nodes = True
    wn = world.node_tree.nodes
    wl = world.node_tree.links
    wn.clear()
    wout = wn.new("ShaderNodeOutputWorld")
    wbg = wn.new("ShaderNodeBackground")
    wbg.inputs["Strength"].default_value = 1.0
    wl.new(wbg.outputs["Background"], wout.inputs["Surface"])

    wtc = wn.new("ShaderNodeTexCoord")
    wsep = wn.new("ShaderNodeSeparateXYZ")
    wl.new(wtc.outputs["Generated"], wsep.inputs["Vector"])
    wramp = wn.new("ShaderNodeValToRGB")
    wramp.color_ramp.interpolation = "EASE"
    wramp.color_ramp.elements[0].position = 0.0
    wramp.color_ramp.elements[0].color = (0.026, 0.040, 0.066, 1.0)
    wramp.color_ramp.elements[1].position = 0.42
    wramp.color_ramp.elements[1].color = (0.005, 0.009, 0.018, 1.0)
    wl.new(wsep.outputs["Z"], wramp.inputs["Fac"])
    wl.new(wramp.outputs["Color"], wbg.inputs["Color"])

    # Refined architectural dark cast concrete (crisp fine-grain vertical cast texture, zero blotches)
    mat_conc = bpy.data.materials.new("CurvedConcrete")
    mat_conc.use_nodes = True
    cn = mat_conc.node_tree.nodes
    cl = mat_conc.node_tree.links
    cbsdf = cn["Principled BSDF"]
    ctc = cn.new("ShaderNodeTexCoord")

    cmap = cn.new("ShaderNodeMapping")
    cmap.inputs["Scale"].default_value = (1.6, 1.6, 0.45)
    cl.new(ctc.outputs["Object"], cmap.inputs["Vector"])

    cnoise = cn.new("ShaderNodeTexNoise")
    cnoise.inputs["Scale"].default_value = 3.2
    cnoise.inputs["Detail"].default_value = 9.0
    cnoise.inputs["Roughness"].default_value = 0.62
    cl.new(cmap.outputs["Vector"], cnoise.inputs["Vector"])

    cmicro = cn.new("ShaderNodeTexNoise")
    cmicro.inputs["Scale"].default_value = 28.0
    cmicro.inputs["Detail"].default_value = 8.0
    cmicro.inputs["Roughness"].default_value = 0.70
    cl.new(ctc.outputs["Object"], cmicro.inputs["Vector"])

    cramp = cn.new("ShaderNodeValToRGB")
    cramp.color_ramp.elements[0].position = 0.25
    cramp.color_ramp.elements[0].color = (0.032, 0.037, 0.044, 1.0)
    cramp.color_ramp.elements[1].position = 0.80
    cramp.color_ramp.elements[1].color = (0.072, 0.080, 0.092, 1.0)
    cl.new(cnoise.outputs["Fac"], cramp.inputs["Fac"])
    cl.new(cramp.outputs["Color"], cbsdf.inputs["Base Color"])

    crmap = cn.new("ShaderNodeMapRange")
    crmap.inputs["To Min"].default_value = 0.50
    crmap.inputs["To Max"].default_value = 0.76
    cl.new(cnoise.outputs["Fac"], crmap.inputs["Value"])
    cl.new(crmap.outputs["Result"], cbsdf.inputs["Roughness"])
    set_input(cbsdf, "Specular IOR Level", 0.46)

    cbump = cn.new("ShaderNodeBump")
    cbump.inputs["Strength"].default_value = 0.08
    cbump.inputs["Distance"].default_value = 0.004
    cl.new(cmicro.outputs["Fac"], cbump.inputs["Height"])
    cl.new(cbump.outputs["Normal"], cbsdf.inputs["Normal"])

    # Dark brushed titanium architectural cladding (signature horizontal anisotropic sheen)
    mat_ti = bpy.data.materials.new("BrushedTitanium")
    mat_ti.use_nodes = True
    tn = mat_ti.node_tree.nodes
    tl = mat_ti.node_tree.links
    tbsdf = tn["Principled BSDF"]
    set_input(tbsdf, "Metallic", 0.96)
    set_input(tbsdf, "Anisotropic", 0.76)

    ttc = tn.new("ShaderNodeTexCoord")
    tmap = tn.new("ShaderNodeMapping")
    tmap.inputs["Scale"].default_value = (0.32, 0.32, 46.0)
    tl.new(ttc.outputs["Object"], tmap.inputs["Vector"])

    tnoise = tn.new("ShaderNodeTexNoise")
    tnoise.inputs["Scale"].default_value = 4.8
    tnoise.inputs["Detail"].default_value = 10.0
    tnoise.inputs["Roughness"].default_value = 0.65
    tl.new(tmap.outputs["Vector"], tnoise.inputs["Vector"])

    tramp = tn.new("ShaderNodeValToRGB")
    tramp.color_ramp.elements[0].position = 0.25
    tramp.color_ramp.elements[0].color = (0.15, 0.17, 0.21, 1.0)
    tramp.color_ramp.elements[1].position = 0.78
    tramp.color_ramp.elements[1].color = (0.29, 0.33, 0.39, 1.0)
    tl.new(tnoise.outputs["Fac"], tramp.inputs["Fac"])
    tl.new(tramp.outputs["Color"], tbsdf.inputs["Base Color"])

    trmap = tn.new("ShaderNodeMapRange")
    trmap.inputs["From Min"].default_value = 0.25
    trmap.inputs["From Max"].default_value = 0.78
    trmap.inputs["To Min"].default_value = 0.24
    trmap.inputs["To Max"].default_value = 0.38
    tl.new(tnoise.outputs["Fac"], trmap.inputs["Value"])
    tl.new(trmap.outputs["Result"], tbsdf.inputs["Roughness"])

    tbump = tn.new("ShaderNodeBump")
    tbump.inputs["Strength"].default_value = 0.055
    tbump.inputs["Distance"].default_value = 0.002
    tl.new(tnoise.outputs["Fac"], tbump.inputs["Height"])
    tl.new(tbump.outputs["Normal"], tbsdf.inputs["Normal"])

    def make_curved_wall(name, center, radius, thickness, height, a0_deg, a1_deg, segs, mat, z_base=0.0):
        mesh = bpy.data.meshes.new(name)
        bm = bmesh.new()
        cx, cy = center
        r_in = radius
        r_out = radius + thickness
        ring_bot_in, ring_top_in = [], []
        ring_bot_out, ring_top_out = [], []
        for i in range(segs + 1):
            a = math.radians(a0_deg + (a1_deg - a0_deg) * (i / segs))
            ca, sa = math.cos(a), math.sin(a)
            ring_bot_in.append(bm.verts.new((cx + r_in * ca, cy + r_in * sa, z_base)))
            ring_top_in.append(bm.verts.new((cx + r_in * ca, cy + r_in * sa, z_base + height)))
            ring_bot_out.append(bm.verts.new((cx + r_out * ca, cy + r_out * sa, z_base)))
            ring_top_out.append(bm.verts.new((cx + r_out * ca, cy + r_out * sa, z_base + height)))
        for i in range(segs):
            bm.faces.new((ring_bot_in[i], ring_bot_in[i + 1], ring_top_in[i + 1], ring_top_in[i]))
            bm.faces.new((ring_bot_out[i + 1], ring_bot_out[i], ring_top_out[i], ring_top_out[i + 1]))
            bm.faces.new((ring_top_in[i], ring_top_in[i + 1], ring_top_out[i + 1], ring_top_out[i]))
            bm.faces.new((ring_bot_out[i], ring_bot_out[i + 1], ring_bot_in[i + 1], ring_bot_in[i]))
        bm.faces.new((ring_bot_out[0], ring_bot_in[0], ring_top_in[0], ring_top_out[0]))
        bm.faces.new((ring_bot_in[-1], ring_bot_out[-1], ring_top_out[-1], ring_top_in[-1]))
        bmesh.ops.recalc_face_normals(bm, faces=bm.faces[:])
        for f in bm.faces:
            f.smooth = True
        bm.to_mesh(mesh)
        bm.free()
        obj = bpy.data.objects.new(name, mesh)
        obj.data.materials.append(mat)
        scene.collection.objects.link(obj)
        return obj

    # Monumental curved concrete outer courtyard wall (left sweeping curve, open night sky above)
    make_curved_wall(
        "ConcreteArcLeft",
        center=(-0.8, -5.2),
        radius=10.4,
        thickness=0.55,
        height=3.95,
        a0_deg=54.0,
        a1_deg=132.0,
        segs=96,
        mat=mat_conc,
        z_base=0.05,
    )

    # Taller sweeping curved brushed-titanium monolith on the right with a crisp vertical shadow-gap reveal
    make_curved_wall(
        "TitaniumArcRight",
        center=(1.6, -5.6),
        radius=8.8,
        thickness=0.45,
        height=4.75,
        a0_deg=32.0,
        a1_deg=88.0,
        segs=96,
        mat=mat_ti,
        z_base=0.05,
    )

    # Honed dark basalt courtyard floor reflecting the curved concrete and brushed titanium
    mat_court = bpy.data.materials.new("CourtyardBasalt")
    mat_court.use_nodes = True
    fn = mat_court.node_tree.nodes
    fl = mat_court.node_tree.links
    fbsdf = fn["Principled BSDF"]
    set_input(fbsdf, "Base Color", (0.015, 0.018, 0.024, 1.0))
    set_input(fbsdf, "Specular IOR Level", 0.58)
    set_input(fbsdf, "Coat Weight", 0.22)
    set_input(fbsdf, "Coat Roughness", 0.14)
    fnoise = fn.new("ShaderNodeTexNoise")
    fnoise.inputs["Scale"].default_value = 2.4
    fnoise.inputs["Detail"].default_value = 6.0
    fmap = fn.new("ShaderNodeMapRange")
    fmap.inputs["To Min"].default_value = 0.14
    fmap.inputs["To Max"].default_value = 0.34
    fl.new(fnoise.outputs["Fac"], fmap.inputs["Value"])
    fl.new(fmap.outputs["Result"], fbsdf.inputs["Roughness"])

    floor_m = bpy.data.meshes.new("CourtyardFloor")
    bm = bmesh.new()
    bmesh.ops.create_grid(bm, x_segments=2, y_segments=2, size=40.0)
    bm.to_mesh(floor_m)
    bm.free()
    floor_o = bpy.data.objects.new("CourtyardFloor", floor_m)
    floor_o.location = (0.0, 2.0, 0.0)
    floor_o.data.materials.append(mat_court)
    scene.collection.objects.link(floor_o)

    # Slowly grazing moonlight gliding across the curved brushed titanium & concrete reveal
    moon_graze = add_area_light(
        scene,
        "GrazingMoon",
        location=(9.8, -1.8, 7.2),
        target=(0.8, 3.0, 2.2),
        energy=2900.0,
        color=(0.78, 0.88, 1.0),
        size_x=1.8,
        size_y=6.0,
        spread_deg=44.0,
    )

    # Subtle cool backlight rim defining the curved silhouette & vertical reveal gap
    rim_light = add_area_light(
        scene,
        "RevealRim",
        location=(-4.6, 8.8, 4.4),
        target=(0.4, 3.2, 2.0),
        energy=720.0,
        color=(0.54, 0.68, 0.88),
        size_x=4.0,
        size_y=4.5,
        spread_deg=68.0,
    )

    add_area_light(
        scene,
        "NightSkyFill",
        location=(-7.2, -6.5, 4.8),
        target=(0.0, 3.2, 2.0),
        energy=220.0,
        color=(0.48, 0.60, 0.78),
        size_x=8.0,
        size_y=5.5,
        spread_deg=125.0,
    )

    # Pulled back architectural composition showing sky roofline, both curved monoliths, reveal gap, and basalt floor
    cam = add_camera(scene, location=(-0.6, -7.8, 1.65), target=(0.35, 3.4, 2.38), lens=34.0, fstop=3.5, focus_dist=11.0)

    for f in range(0, N_FRAMES + 2):
        theta = 2.0 * math.pi * (f - 1) / N_FRAMES
        mx = 9.8 + 2.4 * math.sin(theta)
        my = -1.8 + 2.2 * math.cos(theta)
        mz = 7.2 + 0.65 * math.sin(theta)
        moon_graze.location = (mx, my, mz)
        tgt = Vector((0.8 + 0.65 * math.sin(theta), 3.0, 2.2 + 0.18 * math.cos(theta)))
        moon_graze.rotation_euler = (tgt - moon_graze.location).to_track_quat("-Z", "Y").to_euler()
        moon_graze.data.energy = 2900.0 * (1.0 + 0.09 * math.cos(theta))
        moon_graze.keyframe_insert("location", frame=f)
        moon_graze.keyframe_insert("rotation_euler", frame=f)
        moon_graze.data.keyframe_insert("energy", frame=f)

        rim_light.data.energy = 820.0 * (1.0 + 0.10 * math.sin(theta + 1.0))
        rim_light.data.keyframe_insert("energy", frame=f)

        cam.location = (-0.6 + 0.10 * math.sin(theta), -7.8 + 0.05 * math.cos(theta), 1.65)
        cam.keyframe_insert("location", frame=f)

    set_linear_fcurves(moon_graze)
    set_linear_fcurves(moon_graze.data)
    set_linear_fcurves(rim_light.data)
    set_linear_fcurves(cam)
    return scene


# =============================================================================
# SCENE 5: HORIZON
# Wide 65mm nocturnal desert plain fading into a deep velvet night-indigo
# twilight sky with whisper-soft drifting haze near a low horizon.
# =============================================================================
def build_horizon(samples):
    scene = reset_scene(samples=samples, look="AgX - Medium High Contrast", exposure=-0.25, vol_end=280.0)
    setup_compositor(scene, glare_threshold=0.68, glare_strength=0.18, glare_size=0.72)

    # Deep velvet night-indigo twilight sky (zero purple, zero yellow)
    world = bpy.data.worlds.new("HorizonWorld")
    scene.world = world
    world.use_nodes = True
    wn = world.node_tree.nodes
    wl = world.node_tree.links
    wn.clear()

    wout = wn.new("ShaderNodeOutputWorld")
    wbg = wn.new("ShaderNodeBackground")
    wbg.inputs["Strength"].default_value = 1.0
    wl.new(wbg.outputs["Background"], wout.inputs["Surface"])

    wtc = wn.new("ShaderNodeTexCoord")
    wsep = wn.new("ShaderNodeSeparateXYZ")
    wl.new(wtc.outputs["Generated"], wsep.inputs["Vector"])

    # Velvet night-indigo vertical twilight band
    wramp = wn.new("ShaderNodeValToRGB")
    wramp.color_ramp.interpolation = "EASE"
    wramp.color_ramp.elements[0].position = 0.0
    wramp.color_ramp.elements[0].color = (0.045, 0.078, 0.138, 1.0)
    wramp.color_ramp.elements[1].position = 0.44
    wramp.color_ramp.elements[1].color = (0.003, 0.006, 0.016, 1.0)
    em1 = wramp.color_ramp.elements.new(0.055)
    em1.color = (0.032, 0.056, 0.104, 1.0)
    em2 = wramp.color_ramp.elements.new(0.15)
    em2.color = (0.014, 0.026, 0.054, 1.0)
    em3 = wramp.color_ramp.elements.new(0.28)
    em3.color = (0.006, 0.012, 0.028, 1.0)
    wl.new(wsep.outputs["Z"], wramp.inputs["Fac"])

    # Whisper-soft high cirrus twilight veil drifting smoothly in 4D noise
    w_cos = wn.new("ShaderNodeValue")
    w_sin = wn.new("ShaderNodeValue")

    cmap = wn.new("ShaderNodeMapping")
    cmap.inputs["Scale"].default_value = (1.4, 1.1, 7.5)
    wl.new(wtc.outputs["Generated"], cmap.inputs["Vector"])

    cnoise = wn.new("ShaderNodeTexNoise")
    cnoise.noise_dimensions = "4D"
    cnoise.inputs["Scale"].default_value = 2.4
    cnoise.inputs["Detail"].default_value = 5.0
    cnoise.inputs["Roughness"].default_value = 0.56
    wl.new(cmap.outputs["Vector"], cnoise.inputs["Vector"])
    wl.new(w_cos.outputs["Value"], cnoise.inputs["W"])

    cramp = wn.new("ShaderNodeValToRGB")
    cramp.color_ramp.elements[0].position = 0.36
    cramp.color_ramp.elements[0].color = (0.0, 0.0, 0.0, 1.0)
    cramp.color_ramp.elements[1].position = 0.80
    cramp.color_ramp.elements[1].color = (0.030, 0.050, 0.088, 1.0)
    wl.new(cnoise.outputs["Fac"], cramp.inputs["Fac"])

    veil_fade = wn.new("ShaderNodeMapRange")
    veil_fade.clamp = True
    veil_fade.inputs["From Min"].default_value = 0.03
    veil_fade.inputs["From Max"].default_value = 0.34
    veil_fade.inputs["To Min"].default_value = 0.30
    veil_fade.inputs["To Max"].default_value = 0.0
    wl.new(wsep.outputs["Z"], veil_fade.inputs["Value"])

    sky_h_final = mix_rgba(wn, wl, blend_type="ADD", fac=veil_fade.outputs["Result"], a=wramp.outputs["Color"], b=cramp.outputs["Color"])
    wl.new(sky_h_final, wbg.inputs["Color"])

    # Vast nocturnal desert plain stretching to y = 230m with natural wind-carved organic undulations
    nx, ny = 160, 160
    mesh = bpy.data.meshes.new("DesertPlain")
    bm = bmesh.new()
    vgrid = []
    for iy in range(ny):
        v = iy / (ny - 1)
        y = 1.0 + 235.0 * (v ** 2.15)
        half_w = 28.0 + y * 1.20
        row = []
        for ix in range(nx):
            u = ix / (nx - 1) - 0.5
            x = u * 2.0 * half_w
            undul = (
                0.35 * math.sin(x * 0.042 + y * 0.035) * math.cos(y * 0.028 - x * 0.015)
                + 0.22 * math.sin(x * 0.095 - y * 0.062 + 1.1)
                + 0.12 * math.cos(x * 0.16 + y * 0.11)
            )
            # Subtle low distant desert dune silhouettes far on left/right edges only
            edge_dist = max(0.0, abs(u) - 0.22) / 0.28
            far_mask = max(0.0, min(1.0, (y - 75.0) / 110.0))
            ridge = (edge_dist ** 2.1) * far_mask * (3.2 + 1.3 * math.sin(x * 0.038 + 0.6))
            z = undul + ridge
            row.append(bm.verts.new((x, y, z)))
        vgrid.append(row)
    for iy in range(ny - 1):
        for ix in range(nx - 1):
            bm.faces.new((
                vgrid[iy][ix],
                vgrid[iy][ix + 1],
                vgrid[iy + 1][ix + 1],
                vgrid[iy + 1][ix],
            ))
    for f in bm.faces:
        f.smooth = True
    bm.to_mesh(mesh)
    bm.free()
    desert_obj = bpy.data.objects.new("DesertPlain", mesh)
    scene.collection.objects.link(desert_obj)

    # Dark nocturnal desert mineral plain (deep matte slate-sand with organic wind-drifted micro-relief, zero stripes!)
    mat_sand = bpy.data.materials.new("NocturnalDesert")
    mat_sand.use_nodes = True
    sn = mat_sand.node_tree.nodes
    sl = mat_sand.node_tree.links
    sbsdf = sn["Principled BSDF"]
    stc = sn.new("ShaderNodeTexCoord")

    # Organic wind-scoured desert floor variation (anisotropic noise, never regular stripes)
    smap1 = sn.new("ShaderNodeMapping")
    smap1.inputs["Scale"].default_value = (0.045, 0.16, 1.0)
    sl.new(stc.outputs["Object"], smap1.inputs["Vector"])

    snoise_broad = sn.new("ShaderNodeTexNoise")
    snoise_broad.inputs["Scale"].default_value = 1.6
    snoise_broad.inputs["Detail"].default_value = 8.0
    snoise_broad.inputs["Roughness"].default_value = 0.62
    snoise_broad.inputs["Distortion"].default_value = 0.65
    sl.new(smap1.outputs["Vector"], snoise_broad.inputs["Vector"])

    snoise_fine = sn.new("ShaderNodeTexNoise")
    snoise_fine.inputs["Scale"].default_value = 1.8
    snoise_fine.inputs["Detail"].default_value = 9.0
    snoise_fine.inputs["Roughness"].default_value = 0.72
    sl.new(stc.outputs["Object"], snoise_fine.inputs["Vector"])

    sramp = sn.new("ShaderNodeValToRGB")
    sramp.color_ramp.elements[0].position = 0.25
    sramp.color_ramp.elements[0].color = (0.018, 0.024, 0.036, 1.0)
    sramp.color_ramp.elements[1].position = 0.80
    sramp.color_ramp.elements[1].color = (0.048, 0.062, 0.088, 1.0)
    sl.new(snoise_broad.outputs["Fac"], sramp.inputs["Fac"])
    sl.new(sramp.outputs["Color"], sbsdf.inputs["Base Color"])

    srmap = sn.new("ShaderNodeMapRange")
    srmap.inputs["To Min"].default_value = 0.56
    srmap.inputs["To Max"].default_value = 0.82
    sl.new(snoise_broad.outputs["Fac"], srmap.inputs["Value"])
    sl.new(srmap.outputs["Result"], sbsdf.inputs["Roughness"])
    set_input(sbsdf, "Specular IOR Level", 0.44)

    sbump1 = sn.new("ShaderNodeBump")
    sbump1.inputs["Strength"].default_value = 0.22
    sbump1.inputs["Distance"].default_value = 0.08
    sl.new(snoise_broad.outputs["Fac"], sbump1.inputs["Height"])

    sbump2 = sn.new("ShaderNodeBump")
    sbump2.inputs["Strength"].default_value = 0.10
    sbump2.inputs["Distance"].default_value = 0.02
    sl.new(snoise_fine.outputs["Fac"], sbump2.inputs["Height"])
    sl.new(sbump1.outputs["Normal"], sbump2.inputs["Normal"])
    sl.new(sbump2.outputs["Normal"], sbsdf.inputs["Normal"])

    desert_obj.data.materials.append(mat_sand)

    # Whisper-soft drifting horizon haze volume with dual-phase continuous horizontal drift
    # Smoothly feathers to zero well inside the volume bounds so there is ZERO visible box edge!
    haze_box, _ = make_volume_box(
        scene,
        "HorizonHaze",
        location=(0.0, 128.0, 5.5),
        scale=(420.0, 220.0, 18.0),
        density=0.005,
        color=(0.24, 0.38, 0.58),
        anisotropy=0.52,
    )
    hmat = haze_box.data.materials[0]
    hn = hmat.node_tree.nodes
    hl = hmat.node_tree.links
    hn.clear()

    hout = hn.new("ShaderNodeOutputMaterial")
    hvol = hn.new("ShaderNodeVolumePrincipled")
    set_input(hvol, "Color", (0.26, 0.40, 0.62, 1.0))
    set_input(hvol, "Anisotropy", 0.52)
    hl.new(hvol.outputs["Volume"], hout.inputs["Volume"])

    htc = hn.new("ShaderNodeTexCoord")
    hsep = hn.new("ShaderNodeSeparateXYZ")
    hl.new(htc.outputs["Generated"], hsep.inputs["Vector"])

    # Smooth vertical bell: peaks low near the desert floor (z ~ 0.15) and fades to exact 0.0 by z = 0.62
    vramp = hn.new("ShaderNodeValToRGB")
    vramp.color_ramp.interpolation = "EASE"
    vramp.color_ramp.elements[0].position = 0.0
    vramp.color_ramp.elements[0].color = (0.35, 0.35, 0.35, 1.0)
    vm1 = vramp.color_ramp.elements.new(0.14)
    vm1.color = (1.0, 1.0, 1.0, 1.0)
    vramp.color_ramp.elements[1].position = 0.60
    vramp.color_ramp.elements[1].color = (0.0, 0.0, 0.0, 1.0)
    hl.new(hsep.outputs["Z"], vramp.inputs["Fac"])

    # Smooth depth envelope so haze rises gently out in the distant plain (no hard front edge!)
    yramp = hn.new("ShaderNodeMapRange")
    yramp.clamp = True
    yramp.interpolation_type = "SMOOTHSTEP"
    yramp.inputs["From Min"].default_value = 0.04
    yramp.inputs["From Max"].default_value = 0.48
    yramp.inputs["To Min"].default_value = 0.0
    yramp.inputs["To Max"].default_value = 1.0
    hl.new(hsep.outputs["Y"], yramp.inputs["Value"])

    # Dual-phase continuous unidirectional horizontal drift
    v_pA = hn.new("ShaderNodeValue")
    v_pB = hn.new("ShaderNodeValue")
    v_wA = hn.new("ShaderNodeValue")

    def make_drifting_noise(phase_node, y_seed):
        comb = hn.new("ShaderNodeCombineXYZ")
        hl.new(phase_node.outputs["Value"], comb.inputs["X"])
        comb.inputs["Y"].default_value = y_seed
        scale_v = hn.new("ShaderNodeMapping")
        scale_v.inputs["Scale"].default_value = (0.015, 0.022, 0.18)
        hl.new(htc.outputs["Object"], scale_v.inputs["Vector"])
        add_v = hn.new("ShaderNodeVectorMath")
        add_v.operation = "ADD"
        hl.new(scale_v.outputs["Vector"], add_v.inputs[0])
        hl.new(comb.outputs["Vector"], add_v.inputs[1])
        ns = hn.new("ShaderNodeTexNoise")
        ns.inputs["Scale"].default_value = 2.0
        ns.inputs["Detail"].default_value = 5.0
        ns.inputs["Roughness"].default_value = 0.58
        hl.new(add_v.outputs["Vector"], ns.inputs["Vector"])
        return ns.outputs["Fac"]

    nA = make_drifting_noise(v_pA, 0.0)
    nB = make_drifting_noise(v_pB, 7.3)
    mix_n_out = mix_float(hn, hl, fac=v_wA.outputs["Value"], a=nB, b=nA)

    hramp = hn.new("ShaderNodeMapRange")
    hramp.clamp = True
    hramp.inputs["From Min"].default_value = 0.34
    hramp.inputs["From Max"].default_value = 0.78
    hramp.inputs["To Min"].default_value = 0.0012
    hramp.inputs["To Max"].default_value = 0.0085
    hl.new(mix_n_out, hramp.inputs["Value"])

    env_mul = hn.new("ShaderNodeMath")
    env_mul.operation = "MULTIPLY"
    hl.new(vramp.outputs["Color"], env_mul.inputs[0])
    hl.new(yramp.outputs["Result"], env_mul.inputs[1])

    dens_mul = hn.new("ShaderNodeMath")
    dens_mul.operation = "MULTIPLY"
    hl.new(hramp.outputs["Result"], dens_mul.inputs[0])
    hl.new(env_mul.outputs["Value"], dens_mul.inputs[1])
    hl.new(dens_mul.outputs["Value"], hvol.inputs["Density"])

    # Gentle low nocturnal twilight SUN skimming across the dark desert undulations & grazing the drifting haze
    twilight_sun = add_sun_light(
        scene,
        "TwilightSun",
        direction_vec=(0.18, -0.95, -0.24),
        energy=0.65,
        color=(0.56, 0.74, 0.98),
        angle_deg=14.0,
    )

    # Wide 65mm cinematic framing: low horizon (~28% from bottom), immense velvet night-indigo sky above
    cam = add_camera(
        scene,
        location=(0.0, -4.0, 2.0),
        target=(0.0, 56.0, 11.4),
        lens=44.0,
        fstop=4.0,
        focus_dist=38.0,
        sensor_width=65.0,
    )

    drift_span = 2.0
    for f in range(0, N_FRAMES + 2):
        t = ((f - 1) % N_FRAMES) / float(N_FRAMES)
        theta = 2.0 * math.pi * (f - 1) / N_FRAMES

        pA = t * drift_span
        pB = ((t + 0.5) % 1.0) * drift_span
        wA = 0.5 - 0.5 * math.cos(theta)

        v_pA.outputs[0].default_value = -pA
        v_pB.outputs[0].default_value = -pB
        v_wA.outputs[0].default_value = wA
        v_pA.outputs[0].keyframe_insert("default_value", frame=f)
        v_pB.outputs[0].keyframe_insert("default_value", frame=f)
        v_wA.outputs[0].keyframe_insert("default_value", frame=f)

        w_cos.outputs[0].default_value = 0.20 * math.cos(theta)
        w_sin.outputs[0].default_value = 0.20 * math.sin(theta)
        w_cos.outputs[0].keyframe_insert("default_value", frame=f)
        w_sin.outputs[0].keyframe_insert("default_value", frame=f)

        twilight_sun.data.energy = 0.65 * (1.0 + 0.08 * math.sin(theta))
        twilight_sun.data.keyframe_insert("energy", frame=f)

        cam.location = (0.10 * math.sin(theta), -4.0, 2.0 + 0.02 * math.cos(theta))
        cam.keyframe_insert("location", frame=f)

    set_linear_fcurves(hmat.node_tree)
    set_linear_fcurves(world.node_tree)
    set_linear_fcurves(twilight_sun.data)
    set_linear_fcurves(cam)
    return scene


BUILDERS = {
    "concrete": build_concrete,
    "seascape": build_seascape,
    "long-shutter": build_long_shutter,
    "monolith": build_monolith,
    "horizon": build_horizon,
}


def render_target(scene_name, mode, out_dir, samples):
    print(f"[stage-b] Building scene: {scene_name} (mode={mode}, samples={samples})", flush=True)
    scene = BUILDERS[scene_name](samples)

    if mode == "preview":
        target_dir = os.path.join(out_dir, f"{scene_name}_preview")
        os.makedirs(target_dir, exist_ok=True)
        for frame in (1, 72, N_FRAMES):
            scene.frame_set(frame)
            scene.render.filepath = os.path.join(target_dir, f"frame_{frame:04d}.png")
            bpy.ops.render.render(write_still=True)
            print(f"[stage-b] Rendered preview {scene_name} frame {frame:04d}", flush=True)
    else:
        target_dir = os.path.join(out_dir, scene_name)
        os.makedirs(target_dir, exist_ok=True)
        scene.render.filepath = os.path.join(target_dir, "frame_")
        scene.frame_start = 1
        scene.frame_end = N_FRAMES
        bpy.ops.render.render(animation=True)
        print(f"[stage-b] Finished full render {scene_name} -> {target_dir}", flush=True)


def main():
    args = parse_args()
    targets = list(SCENES) if args.scene == "all" else [args.scene]
    for name in targets:
        render_target(name, args.mode, args.out_dir, args.samples)


if __name__ == "__main__":
    main()
