#!/usr/bin/env python3
"""
Reproducible Blender 4.5 (EEVEE Next / Metal GPU) generator for Stage Theme
ambient loops (Batch A):
  - rain-glass
  - still-water
  - mist-pine
  - silk-shadow
  - studio-glass

Usage:
  nice -n 10 /Applications/Blender.app/Contents/MacOS/Blender --background \
    --python scripts/render-stage-themes-a.py -- --scene rain-glass \
    --out-dir /tmp/kino-stage-a

Optional flags:
  --scene <id|all>       Scene id or 'all' (default: all)
  --out-dir <path>       Root folder for per-scene PNG frame directories
  --frames 1,72,144      Render only specific 1-based frames (for look-dev check)
  --samples 56           EEVEE Next TAA render samples (default: 56)
"""

import argparse
import math
import os
import random
import sys

import bmesh
import bpy
import numpy as np
from mathutils import Euler, Vector

FPS = 24
TOTAL_FRAMES = 144
RES_X = 1280
RES_Y = 720
TWO_PI = 2.0 * math.pi


def parse_args():
    argv = sys.argv
    if "--" in argv:
        argv = argv[argv.index("--") + 1 :]
    else:
        argv = []
    parser = argparse.ArgumentParser(description="Render Stage Theme Batch A loops")
    parser.add_argument(
        "--scene",
        default="all",
        choices=["all", "rain-glass", "still-water", "mist-pine", "silk-shadow", "studio-glass"],
    )
    parser.add_argument("--out-dir", default="/tmp/kino-stage-a")
    parser.add_argument("--frames", default="")
    parser.add_argument("--samples", type=int, default=56)
    return parser.parse_args(argv)


def clear_scene():
    bpy.app.handlers.frame_change_pre.clear()
    bpy.ops.wm.read_factory_settings(use_empty=True)


def look_at(obj, target, up="Y"):
    direction = Vector(target) - obj.location
    if direction.length < 1e-6:
        return
    obj.rotation_euler = direction.to_track_quat("-Z", up).to_euler()


def setup_render_engine(
    samples=56,
    exposure=0.0,
    use_volumetrics=False,
    glare_strength=0.10,
    glare_threshold=0.85,
    vignette_strength=0.35,
    grain_strength=0.014,
):
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_EEVEE_NEXT"
    scene.render.resolution_x = RES_X
    scene.render.resolution_y = RES_Y
    scene.render.resolution_percentage = 100
    scene.render.fps = FPS
    scene.frame_start = 1
    scene.frame_end = TOTAL_FRAMES
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.image_settings.color_depth = "8"
    scene.render.image_settings.compression = 15
    scene.render.dither_intensity = 1.5

    eevee = scene.eevee
    eevee.taa_render_samples = samples
    eevee.use_gtao = True
    eevee.gtao_distance = 0.8
    eevee.use_raytracing = True
    rto = eevee.ray_tracing_options
    rto.resolution_scale = "2"
    rto.use_denoise = True
    rto.denoise_spatial = True
    rto.denoise_temporal = False
    rto.denoise_bilateral = True
    rto.trace_max_roughness = 0.78

    if use_volumetrics:
        eevee.volumetric_start = 0.2
        eevee.volumetric_end = 55.0
        eevee.volumetric_tile_size = "4"
        eevee.volumetric_samples = 96
        eevee.use_volumetric_shadows = True
        eevee.volumetric_shadow_samples = 24
        eevee.volumetric_ray_depth = 8

    scene.view_settings.view_transform = "AgX"
    try:
        scene.view_settings.look = "AgX - Medium High Contrast"
    except Exception:
        try:
            scene.view_settings.look = "None"
        except Exception:
            pass
    scene.view_settings.exposure = exposure
    scene.view_settings.gamma = 1.0

    # Compositor: subtle optical halation, buttery radial vignette, fine film grain
    scene.use_nodes = True
    nt = scene.node_tree
    nt.nodes.clear()

    rl = nt.nodes.new("CompositorNodeRLayers")
    comp = nt.nodes.new("CompositorNodeComposite")

    glare = nt.nodes.new("CompositorNodeGlare")
    glare.glare_type = "FOG_GLOW"
    glare.quality = "HIGH"
    glare.inputs["Threshold"].default_value = glare_threshold
    glare.inputs["Strength"].default_value = glare_strength
    glare.inputs["Size"].default_value = 0.72
    nt.links.new(rl.outputs["Image"], glare.inputs["Image"])

    current_out = glare.outputs["Image"]

    if vignette_strength > 0.0:
        ellipse = nt.nodes.new("CompositorNodeEllipseMask")
        ellipse.x = 0.5
        ellipse.y = 0.5
        ellipse.width = 0.92
        ellipse.height = 0.88
        blur = nt.nodes.new("CompositorNodeBlur")
        blur.filter_type = "FAST_GAUSS"
        blur.inputs["Size"].default_value = (380.0, 270.0)
        blur.inputs["Extend Bounds"].default_value = False
        nt.links.new(ellipse.outputs["Mask"], blur.inputs["Image"])

        vig_mix = nt.nodes.new("CompositorNodeMixRGB")
        vig_mix.blend_type = "MULTIPLY"
        vig_mix.inputs["Fac"].default_value = vignette_strength
        nt.links.new(current_out, vig_mix.inputs[1])
        nt.links.new(blur.outputs["Image"], vig_mix.inputs[2])
        current_out = vig_mix.outputs["Image"]

    if grain_strength > 0.0:
        tex = bpy.data.textures.new("FilmGrainTex", type="NOISE")
        tex_node = nt.nodes.new("CompositorNodeTexture")
        tex_node.texture = tex
        grain_mix = nt.nodes.new("CompositorNodeMixRGB")
        grain_mix.blend_type = "OVERLAY"
        grain_mix.inputs["Fac"].default_value = grain_strength
        nt.links.new(current_out, grain_mix.inputs[1])
        nt.links.new(tex_node.outputs["Color"], grain_mix.inputs[2])
        current_out = grain_mix.outputs["Image"]

    nt.links.new(current_out, comp.inputs["Image"])
    return scene


def setup_world(color=(0.01, 0.014, 0.02), strength=0.4):
    world = bpy.data.worlds.new("StudioWorld")
    bpy.context.scene.world = world
    world.use_nodes = True
    nt = world.node_tree
    nt.nodes.clear()
    bg = nt.nodes.new("ShaderNodeBackground")
    bg.inputs["Color"].default_value = (*color, 1.0)
    bg.inputs["Strength"].default_value = strength
    out = nt.nodes.new("ShaderNodeOutputWorld")
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])
    return world


def make_camera(location, target=None, rotation_deg=None, lens=50.0, fstop=2.0, focus_dist=5.0, dof=True):
    cam_data = bpy.data.cameras.new("StageCam")
    cam_data.lens = lens
    cam_data.sensor_width = 36.0
    cam_data.clip_start = 0.05
    cam_data.clip_end = 180.0
    if dof:
        cam_data.dof.use_dof = True
        cam_data.dof.focus_distance = focus_dist
        cam_data.dof.aperture_fstop = fstop
    cam_obj = bpy.data.objects.new("StageCam", cam_data)
    bpy.context.collection.objects.link(cam_obj)
    cam_obj.location = Vector(location)
    if target is not None:
        look_at(cam_obj, target)
    elif rotation_deg is not None:
        cam_obj.rotation_euler = Euler([math.radians(a) for a in rotation_deg], "XYZ")
    bpy.context.scene.camera = cam_obj
    return cam_obj


def make_area_light(name, location, target, energy, color, size=2.0, size_y=None, shape="RECTANGLE", spread_deg=110.0):
    ld = bpy.data.lights.new(name, type="AREA")
    ld.energy = energy
    ld.color = color
    ld.shape = shape
    ld.size = size
    if shape == "RECTANGLE" and size_y is not None:
        ld.size_y = size_y
    if hasattr(ld, "spread"):
        ld.spread = math.radians(spread_deg)
    obj = bpy.data.objects.new(name, ld)
    bpy.context.collection.objects.link(obj)
    obj.location = Vector(location)
    look_at(obj, target)
    return obj


def make_spot_light(name, location, target, energy, color, spot_deg=45.0, blend=0.8, radius=0.45):
    ld = bpy.data.lights.new(name, type="SPOT")
    ld.energy = energy
    ld.color = color
    ld.spot_size = math.radians(spot_deg)
    ld.spot_blend = blend
    ld.shadow_soft_size = radius
    obj = bpy.data.objects.new(name, ld)
    bpy.context.collection.objects.link(obj)
    obj.location = Vector(location)
    look_at(obj, target)
    return obj


def make_plane(name, width, height, seg_x=1, seg_y=1, location=(0, 0, 0), rotation_deg=(0, 0, 0)):
    mesh = bpy.data.meshes.new(name)
    bm = bmesh.new()
    bmesh.ops.create_grid(
        bm,
        x_segments=seg_x,
        y_segments=seg_y,
        size=1.0,
    )
    for v in bm.verts:
        v.co.x *= width * 0.5
        v.co.y *= height * 0.5
    bm.to_mesh(mesh)
    bm.free()
    mesh.polygons.foreach_set("use_smooth", [True] * len(mesh.polygons))
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.collection.objects.link(obj)
    obj.location = Vector(location)
    obj.rotation_euler = Euler([math.radians(a) for a in rotation_deg], "XYZ")
    return obj


# ============================================================================
# SCENE 1: rain-glass
# Dark smoked studio glass with slow sliding refractive raindrops over soft
# distant cool midnight bokeh.
# ============================================================================

def build_rain_glass(samples=56):
    clear_scene()
    scene = setup_render_engine(
        samples=samples,
        exposure=-0.10,
        use_volumetrics=False,
        glare_strength=0.18,
        glare_threshold=0.58,
        vignette_strength=0.42,
        grain_strength=0.012,
    )
    scene.eevee.ray_tracing_options.resolution_scale = "1"
    setup_world(color=(0.008, 0.015, 0.026), strength=0.40)

    cam = make_camera(
        location=(0.0, 3.15, 0.0),
        target=(0.0, 0.0, 0.0),
        lens=52.0,
        fstop=1.35,
        focus_dist=3.15,
        dof=True,
    )

    # Rich midnight rainy architectural backdrop far behind the smoked glass
    bg_plane = make_plane("MidnightBackdrop", 48.0, 30.0, 4, 4, location=(0.0, -18.5, 0.0), rotation_deg=(90.0, 0.0, 0.0))
    bg_mat = bpy.data.materials.new("MidnightBackdropMat")
    bg_mat.use_nodes = True
    nt = bg_mat.node_tree
    nt.nodes.clear()
    tc = nt.nodes.new("ShaderNodeTexCoord")
    sep = nt.nodes.new("ShaderNodeSeparateXYZ")
    ramp = nt.nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].position = 0.04
    ramp.color_ramp.elements[0].color = (0.009, 0.018, 0.032, 1.0)
    e_mid = ramp.color_ramp.elements.new(0.45)
    e_mid.color = (0.024, 0.048, 0.082, 1.0)
    ramp.color_ramp.elements[1].position = 0.94
    ramp.color_ramp.elements[1].color = (0.008, 0.017, 0.032, 1.0)

    noise = nt.nodes.new("ShaderNodeTexNoise")
    noise.inputs["Scale"].default_value = 3.2
    noise.inputs["Detail"].default_value = 4.0
    noise.inputs["Roughness"].default_value = 0.62

    fac_mul = nt.nodes.new("ShaderNodeMath")
    fac_mul.operation = "MULTIPLY"
    fac_mul.inputs[1].default_value = 0.35

    mix_col = nt.nodes.new("ShaderNodeMix")
    mix_col.data_type = "RGBA"
    mix_col.inputs["B"].default_value = (0.042, 0.082, 0.138, 1.0)

    emit = nt.nodes.new("ShaderNodeEmission")
    emit.inputs["Strength"].default_value = 0.95
    out = nt.nodes.new("ShaderNodeOutputMaterial")

    nt.links.new(tc.outputs["Generated"], sep.inputs["Vector"])
    nt.links.new(sep.outputs["Y"], ramp.inputs["Fac"])
    nt.links.new(tc.outputs["Generated"], noise.inputs["Vector"])
    nt.links.new(noise.outputs["Fac"], fac_mul.inputs[0])
    nt.links.new(fac_mul.outputs["Value"], mix_col.inputs["Factor"])
    nt.links.new(ramp.outputs["Color"], mix_col.inputs["A"])
    nt.links.new(mix_col.outputs["Result"], emit.inputs["Color"])
    nt.links.new(emit.outputs["Emission"], out.inputs["Surface"])
    bg_plane.data.materials.append(bg_mat)

    # Distant dark rainy architectural facades
    rng = random.Random(202601)
    pillar_mat = bpy.data.materials.new("DistantPillarMat")
    pillar_mat.use_nodes = True
    pb = pillar_mat.node_tree.nodes["Principled BSDF"]
    pb.inputs["Base Color"].default_value = (0.005, 0.009, 0.016, 1.0)
    pb.inputs["Roughness"].default_value = 0.90
    for idx in range(10):
        px = -13.0 + idx * 2.9 + rng.uniform(-0.6, 0.6)
        py = rng.uniform(-16.0, -10.5)
        pw = rng.uniform(0.9, 2.1)
        ph = rng.uniform(10.0, 18.0)
        p = make_plane(f"Pillar_{idx}", pw, ph, 1, 1, location=(px, py, rng.uniform(-2.5, 2.5)), rotation_deg=(90.0, 0.0, 0.0))
        p.data.materials.append(pillar_mat)

    # Distant soft midnight bokeh orbs (deeply out of focus -> silky balanced bokeh discs)
    bokeh_palette = [
        (0.28, 0.54, 0.88),
        (0.45, 0.70, 0.96),
        (0.22, 0.44, 0.74),
        (0.62, 0.80, 0.98),
        (0.84, 0.68, 0.48),  # subtle distant warm amber accent
    ]
    bokeh_items = []
    for i in range(64):
        bx = rng.uniform(-11.5, 11.5)
        bz = rng.uniform(-5.4, 5.4)
        # Keep dead center calmer so centered hero lettering stays crisp
        if abs(bx) < 2.6 and abs(bz) < 1.1:
            bz += 1.9 if bz >= 0 else -1.9
        by = rng.uniform(-16.5, -9.8)
        rad = rng.uniform(0.14, 0.28)
        bpy.ops.mesh.primitive_uv_sphere_add(segments=16, ring_count=10, radius=rad, location=(bx, by, bz))
        orb = bpy.context.active_object
        orb.name = f"BokehOrb_{i}"
        col = bokeh_palette[4] if (i % 9 == 0) else bokeh_palette[i % 4]
        base_strength = rng.uniform(1.4, 3.4) * (0.62 if abs(bx) < 3.6 else 1.0)
        mat = bpy.data.materials.new(f"BokehMat_{i}")
        mat.use_nodes = True
        nt = mat.node_tree
        nt.nodes.clear()
        em = nt.nodes.new("ShaderNodeEmission")
        em.inputs["Color"].default_value = (*col, 1.0)
        em.inputs["Strength"].default_value = base_strength
        out = nt.nodes.new("ShaderNodeOutputMaterial")
        nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
        orb.data.materials.append(mat)
        bokeh_items.append(
            (
                orb,
                Vector((bx, by, bz)),
                rng.uniform(0.08, 0.22),
                rng.uniform(0.05, 0.14),
                rng.uniform(0.0, TWO_PI),
                em.inputs["Strength"],
                base_strength,
                rng.uniform(0.05, 0.12),
            )
        )

    # Smoked Architectural Studio Glass Pane at Y = 0
    # Alpha = 1.0 + clean raytraced refraction eliminates dither stipple over bokeh!
    glass = make_plane("SmokedGlass", 6.4, 3.8, 8, 8, location=(0.0, 0.0, 0.0), rotation_deg=(90.0, 0.0, 0.0))
    gmat = bpy.data.materials.new("SmokedGlassMat")
    gmat.use_nodes = True
    gmat.use_raytrace_refraction = True
    gmat.refraction_depth = 0.015
    gmat.surface_render_method = "DITHERED"
    gnt = gmat.node_tree
    gnt.nodes.clear()

    gtc = gnt.nodes.new("ShaderNodeTexCoord")
    gmap = gnt.nodes.new("ShaderNodeMapping")
    gmap.inputs["Scale"].default_value = (2.8, 0.40, 1.0)
    gnoise = gnt.nodes.new("ShaderNodeTexNoise")
    gnoise.inputs["Scale"].default_value = 3.2
    gnoise.inputs["Detail"].default_value = 5.0
    gnoise.inputs["Roughness"].default_value = 0.60

    gmap_r = gnt.nodes.new("ShaderNodeMapRange")
    gmap_r.inputs["From Min"].default_value = 0.25
    gmap_r.inputs["From Max"].default_value = 0.78
    gmap_r.inputs["To Min"].default_value = 0.04
    gmap_r.inputs["To Max"].default_value = 0.16

    gbump = gnt.nodes.new("ShaderNodeBump")
    gbump.inputs["Strength"].default_value = 0.025
    gbump.inputs["Distance"].default_value = 0.004

    gbsdf = gnt.nodes.new("ShaderNodeBsdfPrincipled")
    gbsdf.inputs["Base Color"].default_value = (0.36, 0.48, 0.62, 1.0)
    gbsdf.inputs["IOR"].default_value = 1.50
    gbsdf.inputs["Transmission Weight"].default_value = 0.94
    gbsdf.inputs["Specular IOR Level"].default_value = 0.55
    gbsdf.inputs["Coat Weight"].default_value = 0.50
    gbsdf.inputs["Coat Roughness"].default_value = 0.05
    gbsdf.inputs["Alpha"].default_value = 1.0

    gout = gnt.nodes.new("ShaderNodeOutputMaterial")
    gnt.links.new(gtc.outputs["Object"], gmap.inputs["Vector"])
    gnt.links.new(gmap.outputs["Vector"], gnoise.inputs["Vector"])
    gnt.links.new(gnoise.outputs["Fac"], gmap_r.inputs["Value"])
    gnt.links.new(gmap_r.outputs["Result"], gbsdf.inputs["Roughness"])
    gnt.links.new(gnoise.outputs["Fac"], gbump.inputs["Height"])
    gnt.links.new(gbump.outputs["Normal"], gbsdf.inputs["Normal"])
    gnt.links.new(gbsdf.outputs["BSDF"], gout.inputs["Surface"])
    glass.data.materials.append(gmat)

    # Crystal-clear refractive water material (Alpha = 1.0, pure refraction)
    wmat = bpy.data.materials.new("RaindropWaterMat")
    wmat.use_nodes = True
    wmat.use_raytrace_refraction = True
    wmat.refraction_depth = 0.02
    wmat.surface_render_method = "DITHERED"
    wbsdf = wmat.node_tree.nodes["Principled BSDF"]
    wbsdf.inputs["Base Color"].default_value = (0.90, 0.96, 1.0, 1.0)
    wbsdf.inputs["Roughness"].default_value = 0.012
    wbsdf.inputs["IOR"].default_value = 1.333
    wbsdf.inputs["Transmission Weight"].default_value = 1.0
    wbsdf.inputs["Specular IOR Level"].default_value = 0.98
    wbsdf.inputs["Coat Weight"].default_value = 1.0
    wbsdf.inputs["Coat Roughness"].default_value = 0.008
    wbsdf.inputs["Alpha"].default_value = 1.0

    # Organic rounded liquid raindrop geometry (soft upper meniscus, plump lower lobe)
    def create_organic_drop_mesh(name, stretch_z=1.35, flatten_y=0.52):
        mesh = bpy.data.meshes.new(name)
        bm = bmesh.new()
        bmesh.ops.create_uvsphere(bm, u_segments=20, v_segments=14, radius=1.0)
        for v in bm.verts:
            z = v.co.z
            if z > 0.0:
                # Smoothly rounded liquid elongation, never a sharp cone tip
                taper = 0.62 + 0.38 * math.cos(z * math.pi * 0.5)
                v.co.x *= taper
                v.co.y *= taper
                v.co.z *= stretch_z
            else:
                # Heavier gravity-rounded bottom meniscus
                bulge = 1.0 + 0.14 * math.sin((-z) * math.pi * 0.65)
                v.co.x *= bulge
                v.co.z *= 0.92
            if v.co.y < 0.0:
                v.co.y *= 0.06
            else:
                v.co.y *= flatten_y
        bm.to_mesh(mesh)
        bm.free()
        mesh.polygons.foreach_set("use_smooth", [True] * len(mesh.polygons))
        return mesh

    hero_drop_mesh = create_organic_drop_mesh("HeroDropMesh", stretch_z=1.42, flatten_y=0.58)
    hero_drop_mesh.materials.append(wmat)

    # Fine static condensation micro-beads across the smoked window
    bead_bm = bmesh.new()
    for _ in range(540):
        bx = rng.uniform(-2.28, 2.28)
        bz = rng.uniform(-1.32, 1.32)
        in_center = (abs(bx) < 1.15 and abs(bz) < 0.44)
        scale = rng.uniform(0.0055, 0.015) if in_center else rng.uniform(0.007, 0.024)
        sx = scale * rng.uniform(0.88, 1.22)
        sy = scale * rng.uniform(0.42, 0.62)
        sz = scale * rng.uniform(0.95, 1.32)
        ret = bmesh.ops.create_icosphere(bead_bm, subdivisions=2, radius=1.0)
        for v in ret["verts"]:
            if v.co.y < 0.0:
                v.co.y *= 0.06
            v.co.x = v.co.x * sx + bx
            v.co.y = v.co.y * sy + 0.003
            v.co.z = v.co.z * sz + bz
    static_mesh = bpy.data.meshes.new("StaticRainBeads")
    bead_bm.to_mesh(static_mesh)
    bead_bm.free()
    static_mesh.polygons.foreach_set("use_smooth", [True] * len(static_mesh.polygons))
    static_mesh.materials.append(wmat)
    static_obj = bpy.data.objects.new("StaticRainBeads", static_mesh)
    bpy.context.collection.objects.link(static_obj)

    # Slow sliding hero raindrops with trailing tiny residual beads along exact vertical wrap
    WRAP_H = 3.0
    sliding_drops = []
    for i in range(42):
        x0 = rng.uniform(-2.08, 2.08)
        z0 = rng.uniform(-WRAP_H * 0.5, WRAP_H * 0.5)
        rad = rng.uniform(0.018, 0.036)
        if abs(x0) < 0.95:
            rad *= 0.85
        obj = bpy.data.objects.new(f"SlidingDrop_{i}", hero_drop_mesh)
        bpy.context.collection.objects.link(obj)
        obj.scale = (rad, rad, rad * rng.uniform(1.02, 1.22))
        # Tiny companion satellite droplet trailing behind some sliding drops
        sat = None
        if i % 2 == 0:
            sat = bpy.data.objects.new(f"DropSat_{i}", hero_drop_mesh)
            bpy.context.collection.objects.link(sat)
            sat.scale = (rad * 0.34, rad * 0.30, rad * 0.42)
        sliding_drops.append(
            (obj, sat, x0, z0, 1, rng.uniform(0.006, 0.016), rng.uniform(0.0, TWO_PI), rad)
        )

    # Crisp grazing studio rim lights so every droplet catches a silver-blue crescent highlight
    key_rim = make_area_light(
        "RainKeyRim",
        location=(-2.8, 1.45, 2.1),
        target=(0.0, 0.0, 0.0),
        energy=145.0,
        color=(0.76, 0.88, 1.0),
        size=2.6,
        size_y=1.2,
        spread_deg=70.0,
    )
    make_area_light(
        "RainFillRim",
        location=(3.0, 1.35, -1.6),
        target=(0.0, 0.0, 0.0),
        energy=62.0,
        color=(0.40, 0.62, 0.88),
        size=2.8,
        size_y=1.5,
        spread_deg=85.0,
    )
    make_area_light(
        "RainTopGrazing",
        location=(0.0, 0.50, 2.35),
        target=(0.0, 0.0, -0.3),
        energy=80.0,
        color=(0.84, 0.92, 1.0),
        size=4.6,
        size_y=0.45,
        spread_deg=65.0,
    )

    def update_rain(scene_obj, depsgraph=None):
        t = (scene_obj.frame_current - 1) / float(TOTAL_FRAMES)
        theta = TWO_PI * t

        cam.location.x = 0.025 * math.sin(theta)
        cam.location.z = 0.015 * math.cos(theta)
        look_at(cam, (0.0, 0.0, 0.0))

        key_rim.location.x = -2.8 + 0.35 * math.sin(theta)
        look_at(key_rim, (0.0, 0.0, 0.0))

        for orb, base_pos, ax, az, ph, strength_sock, base_s, pulse in bokeh_items:
            orb.location.x = base_pos.x + ax * math.sin(theta + ph)
            orb.location.z = base_pos.z + az * math.cos(theta + ph)
            strength_sock.default_value = base_s * (1.0 + pulse * math.sin(theta + ph))

        for obj, sat, x0, z0, cycles, sway, ph, rad in sliding_drops:
            progress = t * cycles + 0.012 * math.sin(2.0 * theta + ph)
            z = ((z0 - progress * WRAP_H + WRAP_H * 0.5) % WRAP_H) - WRAP_H * 0.5
            x = x0 + sway * math.sin(2.0 * theta + ph)
            obj.location = (x, 0.005, z)
            if sat is not None:
                z_sat = ((z + rad * 3.8 + WRAP_H * 0.5) % WRAP_H) - WRAP_H * 0.5
                sat.location = (x - sway * 0.3 * math.cos(2.0 * theta + ph), 0.003, z_sat)

    bpy.app.handlers.frame_change_pre.append(update_rain)
    update_rain(scene)
    return scene


# ============================================================================
# SCENE 2: still-water
# Overhead black basalt reflecting pool with seamless periodic concentric dark
# water ripples catching soft cool skylight.
# ============================================================================

def build_still_water(samples=56):
    clear_scene()
    scene = setup_render_engine(
        samples=samples,
        exposure=-0.10,
        use_volumetrics=False,
        glare_strength=0.14,
        glare_threshold=0.72,
        vignette_strength=0.45,
        grain_strength=0.013,
    )
    scene.eevee.ray_tracing_options.resolution_scale = "1"

    # Silky, completely smooth continuous twilight architectural skylight dome
    # (no sharp color-ramp edges -> smooth gossamer liquid reflections!)
    world = bpy.data.worlds.new("BasaltSkylightWorld")
    scene.world = world
    world.use_nodes = True
    wnt = world.node_tree
    wnt.nodes.clear()

    wtc = wnt.nodes.new("ShaderNodeTexCoord")
    wsep = wnt.nodes.new("ShaderNodeSeparateXYZ")
    # Smooth gradient from deep obsidian slate to soft cool twilight zenith
    wrange = wnt.nodes.new("ShaderNodeMapRange")
    wrange.interpolation_type = "SMOOTHSTEP"
    wrange.inputs["From Min"].default_value = -0.25
    wrange.inputs["From Max"].default_value = 0.85
    wrange.inputs["To Min"].default_value = 0.0
    wrange.inputs["To Max"].default_value = 1.0

    wmix = wnt.nodes.new("ShaderNodeMix")
    wmix.data_type = "RGBA"
    wmix.inputs["A"].default_value = (0.008, 0.013, 0.022, 1.0)
    wmix.inputs["B"].default_value = (0.065, 0.105, 0.165, 1.0)

    wbg = wnt.nodes.new("ShaderNodeBackground")
    wbg.inputs["Strength"].default_value = 0.85
    wout = wnt.nodes.new("ShaderNodeOutputWorld")

    wnt.links.new(wtc.outputs["Generated"], wsep.inputs["Vector"])
    wnt.links.new(wsep.outputs["Y"], wrange.inputs["Value"])
    wnt.links.new(wrange.outputs["Result"], wmix.inputs["Factor"])
    wnt.links.new(wmix.outputs["Result"], wbg.inputs["Color"])
    wnt.links.new(wbg.outputs["Background"], wout.inputs["Surface"])

    # Slightly tilted architectural overhead camera (78 deg down) for crisp specular grazing
    cam = make_camera(
        location=(0.0, -0.85, 4.55),
        target=(0.0, 0.0, 0.0),
        lens=48.0,
        fstop=2.8,
        focus_dist=4.63,
        dof=True,
    )

    # Analytic shader-node concentric ripples on high-res black basalt water mirror!
    # Shader-evaluated radial sine rings give pixel-perfect razor-smooth concentric
    # dark water ripples with ZERO polygon faceting or blob artifacts!
    water = make_plane("BasaltWaterSurface", 8.0, 5.2, 64, 40, location=(0.0, 0.0, 0.0))
    wmat = bpy.data.materials.new("DarkReflectiveWaterMat")
    wmat.use_nodes = True
    wnt = wmat.node_tree
    wnt.nodes.clear()

    tc = wnt.nodes.new("ShaderNodeTexCoord")

    # Phase driver Value node updated seamlessly per frame: theta = 2*pi*(f-1)/144
    phase_node = wnt.nodes.new("ShaderNodeValue")
    phase_node.name = "LoopTheta"
    phase_node.outputs[0].default_value = 0.0

    def build_concentric_wave(center_xy, freq, decay, amp, time_mult, phase_off):
        # vec = Object - center
        sub = wnt.nodes.new("ShaderNodeVectorMath")
        sub.operation = "SUBTRACT"
        sub.inputs[1].default_value = (center_xy[0], center_xy[1], 0.0)
        wnt.links.new(tc.outputs["Object"], sub.inputs[0])

        # r = length(vec)
        length = wnt.nodes.new("ShaderNodeVectorMath")
        length.operation = "LENGTH"
        wnt.links.new(sub.outputs["Vector"], length.inputs[0])

        # k * r
        kr = wnt.nodes.new("ShaderNodeMath")
        kr.operation = "MULTIPLY"
        kr.inputs[1].default_value = freq
        wnt.links.new(length.outputs["Value"], kr.inputs[0])

        # tm * theta + phase_off
        tm = wnt.nodes.new("ShaderNodeMath")
        tm.operation = "MULTIPLY_ADD"
        tm.inputs[1].default_value = time_mult
        tm.inputs[2].default_value = phase_off
        wnt.links.new(phase_node.outputs[0], tm.inputs[0])

        # arg = k * r - (tm * theta + phase_off)
        arg = wnt.nodes.new("ShaderNodeMath")
        arg.operation = "SUBTRACT"
        wnt.links.new(kr.outputs["Value"], arg.inputs[0])
        wnt.links.new(tm.outputs["Value"], arg.inputs[1])

        # sin(arg)
        s = wnt.nodes.new("ShaderNodeMath")
        s.operation = "SINE"
        wnt.links.new(arg.outputs["Value"], s.inputs[0])

        # Smooth exponential decay: 1 / (1 + (r / decay)^1.4) * smooth center ease-in
        r_norm = wnt.nodes.new("ShaderNodeMath")
        r_norm.operation = "DIVIDE"
        r_norm.inputs[1].default_value = decay
        wnt.links.new(length.outputs["Value"], r_norm.inputs[0])

        r_pow = wnt.nodes.new("ShaderNodeMath")
        r_pow.operation = "POWER"
        r_pow.inputs[1].default_value = 1.45
        wnt.links.new(r_norm.outputs["Value"], r_pow.inputs[0])

        denom = wnt.nodes.new("ShaderNodeMath")
        denom.operation = "ADD"
        denom.inputs[1].default_value = 1.0
        wnt.links.new(r_pow.outputs["Value"], denom.inputs[0])

        env = wnt.nodes.new("ShaderNodeMath")
        env.operation = "DIVIDE"
        env.inputs[0].default_value = amp
        wnt.links.new(denom.outputs["Value"], env.inputs[1])

        out_wave = wnt.nodes.new("ShaderNodeMath")
        out_wave.operation = "MULTIPLY"
        wnt.links.new(s.outputs["Value"], out_wave.inputs[0])
        wnt.links.new(env.outputs["Value"], out_wave.inputs[1])
        return out_wave.outputs["Value"]

    # Primary off-center calm concentric ripple + subtle secondary & micro-harmonics
    w1 = build_concentric_wave((0.95, 0.35), freq=16.5, decay=3.1, amp=0.58, time_mult=2.0, phase_off=0.0)
    w2 = build_concentric_wave((-1.40, -0.40), freq=13.5, decay=3.4, amp=0.44, time_mult=1.0, phase_off=2.1)
    w3 = build_concentric_wave((-0.15, 0.95), freq=19.5, decay=2.5, amp=0.25, time_mult=2.0, phase_off=4.2)

    add12 = wnt.nodes.new("ShaderNodeMath")
    add12.operation = "ADD"
    wnt.links.new(w1, add12.inputs[0])
    wnt.links.new(w2, add12.inputs[1])

    add123 = wnt.nodes.new("ShaderNodeMath")
    add123.operation = "ADD"
    wnt.links.new(add12.outputs["Value"], add123.inputs[0])
    wnt.links.new(w3, add123.inputs[1])

    # Subtle dark basalt mineral micro-texture seen faintly through dark water
    stone_noise = wnt.nodes.new("ShaderNodeTexNoise")
    stone_noise.inputs["Scale"].default_value = 14.0
    stone_noise.inputs["Detail"].default_value = 6.0
    stone_noise.inputs["Roughness"].default_value = 0.65
    wnt.links.new(tc.outputs["Object"], stone_noise.inputs["Vector"])

    rough_map = wnt.nodes.new("ShaderNodeMapRange")
    rough_map.inputs["From Min"].default_value = 0.25
    rough_map.inputs["From Max"].default_value = 0.78
    rough_map.inputs["To Min"].default_value = 0.08
    rough_map.inputs["To Max"].default_value = 0.16
    wnt.links.new(stone_noise.outputs["Fac"], rough_map.inputs["Value"])

    bump = wnt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.58
    bump.inputs["Distance"].default_value = 0.028
    wnt.links.new(add123.outputs["Value"], bump.inputs["Height"])

    bsdf = wnt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Base Color"].default_value = (0.008, 0.013, 0.020, 1.0)
    bsdf.inputs["Metallic"].default_value = 0.14
    bsdf.inputs["IOR"].default_value = 1.333
    bsdf.inputs["Specular IOR Level"].default_value = 0.90
    bsdf.inputs["Coat Weight"].default_value = 1.0
    bsdf.inputs["Coat Roughness"].default_value = 0.065

    out = wnt.nodes.new("ShaderNodeOutputMaterial")
    wnt.links.new(rough_map.outputs["Result"], bsdf.inputs["Roughness"])
    wnt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
    wnt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    water.data.materials.append(wmat)

    # Sculpted soft overhead cool skylight strip area lights catching every ripple ring
    sky_key = make_area_light(
        "PoolSkylightKey",
        location=(0.5, 3.6, 4.0),
        target=(0.0, 0.0, 0.0),
        energy=540.0,
        color=(0.66, 0.80, 0.96),
        size=10.5,
        size_y=3.2,
        spread_deg=78.0,
    )
    sky_fill = make_area_light(
        "PoolSkylightFill",
        location=(-2.8, 1.8, 3.8),
        target=(-0.8, -0.3, 0.0),
        energy=290.0,
        color=(0.44, 0.62, 0.86),
        size=7.5,
        size_y=3.4,
        spread_deg=85.0,
    )
    make_area_light(
        "PoolSkylightRim",
        location=(2.8, -2.4, 3.4),
        target=(0.0, -0.4, 0.0),
        energy=210.0,
        color=(0.48, 0.66, 0.88),
        size=8.2,
        size_y=2.6,
        spread_deg=85.0,
    )

    def update_water(scene_obj, depsgraph=None):
        t = (scene_obj.frame_current - 1) / float(TOTAL_FRAMES)
        theta = TWO_PI * t
        phase_node.outputs[0].default_value = theta

        sky_key.location.x = 0.6 + 0.75 * math.sin(theta)
        sky_key.location.y = 3.8 + 0.35 * math.cos(theta)
        look_at(sky_key, (0.0, 0.0, 0.0))

        sky_fill.location.x = -3.8 + 0.45 * math.cos(theta)
        look_at(sky_fill, (0.0, 0.0, 0.0))

    bpy.app.handlers.frame_change_pre.append(update_water)
    update_water(scene)
    return scene


# ============================================================================
# SCENE 3: mist-pine
# Layered dark Pacific Northwest cedar silhouettes in slowly drifting
# volumetric emerald-jade mist, open calm dark sky on the left for left-aligned
# lettering.
# ============================================================================

def build_mist_pine(samples=56):
    clear_scene()
    scene = setup_render_engine(
        samples=samples,
        exposure=-0.42,
        use_volumetrics=True,
        glare_strength=0.12,
        glare_threshold=0.72,
        vignette_strength=0.36,
        grain_strength=0.014,
    )

    # Deep nocturnal Pacific Northwest emerald-indigo twilight sky
    world = bpy.data.worlds.new("MistPineWorld")
    scene.world = world
    world.use_nodes = True
    nt = world.node_tree
    nt.nodes.clear()
    tc = nt.nodes.new("ShaderNodeTexCoord")
    sep = nt.nodes.new("ShaderNodeSeparateXYZ")

    sky_range = nt.nodes.new("ShaderNodeMapRange")
    sky_range.interpolation_type = "SMOOTHSTEP"
    sky_range.inputs["From Min"].default_value = -0.04
    sky_range.inputs["From Max"].default_value = 0.26
    sky_range.inputs["To Min"].default_value = 0.0
    sky_range.inputs["To Max"].default_value = 1.0

    ramp = nt.nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].position = 0.0
    ramp.color_ramp.elements[0].color = (0.022, 0.070, 0.064, 1.0)
    e1 = ramp.color_ramp.elements.new(0.28)
    e1.color = (0.012, 0.042, 0.044, 1.0)
    e2 = ramp.color_ramp.elements.new(0.65)
    e2.color = (0.005, 0.017, 0.024, 1.0)
    ramp.color_ramp.elements[1].position = 1.0
    ramp.color_ramp.elements[1].color = (0.002, 0.007, 0.013, 1.0)

    # Subtle twilight lift toward the misty right horizon (screen right = -X)
    map_x = nt.nodes.new("ShaderNodeMapRange")
    map_x.inputs["From Min"].default_value = -0.35
    map_x.inputs["From Max"].default_value = 0.35
    map_x.inputs["To Min"].default_value = 1.35
    map_x.inputs["To Max"].default_value = 0.65

    bg = nt.nodes.new("ShaderNodeBackground")
    out = nt.nodes.new("ShaderNodeOutputWorld")
    nt.links.new(tc.outputs["Generated"], sep.inputs["Vector"])
    nt.links.new(sep.outputs["Z"], sky_range.inputs["Value"])
    nt.links.new(sky_range.outputs["Result"], ramp.inputs["Fac"])
    nt.links.new(sep.outputs["X"], map_x.inputs["Value"])
    nt.links.new(ramp.outputs["Color"], bg.inputs["Color"])
    nt.links.new(map_x.outputs["Result"], bg.inputs["Strength"])
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])

    # Telephoto 85mm cinema lens focused on mid-ground ridge -> foreground cedars softly dreamy
    cam = make_camera(
        location=(-0.3, 13.5, 2.45),
        target=(-0.3, -10.0, 1.95),
        lens=82.0,
        fstop=2.2,
        focus_dist=21.5,
        dof=True,
    )

    # Build 6 reusable organic Western Red Cedar / Douglas Fir prototype meshes
    # and GPU-instance them across the ridges (builds in <0.1s, renders fast!).
    def make_cedar_prototype(idx, mat, rng):
        bm = bmesh.new()
        height = 1.0
        radius = 0.24
        trunk_h = 0.94
        ret = bmesh.ops.create_cone(
            bm,
            cap_ends=False,
            cap_tris=False,
            segments=5,
            radius1=radius * 0.08,
            radius2=radius * 0.012,
            depth=trunk_h,
        )
        lean_top_x = rng.uniform(-0.04, 0.04)
        for v in ret["verts"]:
            frac_z = (v.co.z + trunk_h * 0.5) / trunk_h
            v.co.x += lean_top_x * frac_z
            v.co.z += trunk_h * 0.5

        n_whorls = rng.randint(18, 23)
        for w_idx in range(n_whorls):
            frac = w_idx / float(n_whorls - 1)
            wz = 0.08 + 0.89 * frac
            whorl_r = radius * (1.0 - 0.88 * (frac ** 1.05)) * rng.uniform(0.76, 1.24)
            n_branches = 3 if frac > 0.86 else rng.randint(4, 6)
            base_ang = rng.uniform(0.0, TWO_PI)
            for b_idx in range(n_branches):
                ang = base_ang + (b_idx / float(n_branches)) * TWO_PI + rng.uniform(-0.38, 0.38)
                b_len = whorl_r * rng.uniform(0.65, 1.22)
                droop = -b_len * rng.uniform(0.16, 0.34) * (1.0 - frac * 0.75)
                for seg_t in (0.42, 0.88):
                    px = lean_top_x * frac + math.cos(ang) * b_len * seg_t
                    py = math.sin(ang) * b_len * seg_t
                    pz = wz + droop * (seg_t ** 1.3) + rng.uniform(-0.012, 0.012)
                    frond_r = max(0.014, b_len * (0.42 if seg_t < 0.7 else 0.30) * rng.uniform(0.8, 1.25))
                    ico = bmesh.ops.create_icosphere(bm, subdivisions=1, radius=frond_r)
                    z_squash = rng.uniform(0.62, 0.95) if frac > 0.78 else rng.uniform(0.45, 0.72)
                    for v in ico["verts"]:
                        v.co.x = px + v.co.x * rng.uniform(0.85, 1.25)
                        v.co.y = py + v.co.y * rng.uniform(0.85, 1.25)
                        v.co.z = pz + v.co.z * z_squash

        mesh = bpy.data.meshes.new(f"CedarProto_{idx}")
        bm.to_mesh(mesh)
        bm.free()
        mesh.polygons.foreach_set("use_smooth", [True] * len(mesh.polygons))
        mesh.materials.append(mat)
        return mesh

    rng = random.Random(202603)
    # Camera at Y=+13.5 looking toward -Y -> screen LEFT is +X, screen RIGHT is -X!
    ridge_configs = [
        (
            "RidgeFar",
            -23.0,
            (0.008, 0.024, 0.025),
            -13.5,
            13.5,
            lambda x: -1.3 + 3.4 * max(0.0, (-x + 2.4) / 14.0) ** 1.2 + 0.45 * math.sin(x * 0.45),
            92,
            (2.2, 4.2),
        ),
        (
            "RidgeMidFar",
            -14.5,
            (0.005, 0.017, 0.019),
            -11.0,
            10.5,
            lambda x: -1.7 + 2.9 * max(0.0, (-x + 0.4) / 10.5) ** 1.25 + 0.35 * math.cos(x * 0.65),
            76,
            (2.3, 4.4),
        ),
        (
            "RidgeMidNear",
            -7.0,
            (0.003, 0.011, 0.013),
            -8.8,
            6.5,
            lambda x: -2.1 + 2.7 * max(0.0, (-x - 0.3) / 7.8) ** 1.2 + 0.22 * math.sin(x * 0.9),
            56,
            (2.2, 4.0),
        ),
        (
            "RidgeFore",
            -1.0,
            (0.002, 0.006, 0.008),
            -7.2,
            -0.2,
            lambda x: -2.4 + 2.1 * max(0.0, (-x - 0.5) / 5.5),
            28,
            (2.1, 3.8),
        ),
    ]

    for r_idx, (name, y_d, col, xmin, xmax, h_fn, n_trees, h_rng) in enumerate(ridge_configs):
        mat = bpy.data.materials.new(name + "Mat")
        mat.use_nodes = True
        bsdf = mat.node_tree.nodes["Principled BSDF"]
        bsdf.inputs["Base Color"].default_value = (*col, 1.0)
        bsdf.inputs["Roughness"].default_value = 0.92
        bsdf.inputs["Specular IOR Level"].default_value = 0.08

        # Terrain ridge silhouette wall
        bm = bmesh.new()
        steps = 48
        verts_top = []
        verts_bot = []
        for i in range(steps + 1):
            x = xmin + (xmax - xmin) * (i / float(steps))
            z = h_fn(x)
            verts_top.append(bm.verts.new((x, y_d, z)))
            verts_bot.append(bm.verts.new((x, y_d, -7.5)))
        for i in range(steps):
            bm.faces.new((verts_bot[i], verts_bot[i + 1], verts_top[i + 1], verts_top[i]))
        mesh = bpy.data.meshes.new(name + "Mesh")
        bm.to_mesh(mesh)
        bm.free()
        obj = bpy.data.objects.new(name, mesh)
        bpy.context.collection.objects.link(obj)
        obj.data.materials.append(mat)

        protos = [make_cedar_prototype(r_idx * 10 + k, mat, rng) for k in range(5)]

        for t_i in range(n_trees):
            tx = rng.uniform(xmin, xmax)
            # Keep screen-left (+X) open & calm for left-aligned hero lettering!
            if tx > 0.5 and y_d > -16.0:
                if rng.random() < 0.80:
                    continue
            ty = y_d + rng.uniform(-1.4, 1.4)
            tz = h_fn(tx) - 0.40
            th = rng.uniform(*h_rng)
            if tx > 0.4:
                th *= 0.48
            tw = th * rng.uniform(0.85, 1.18)
            tree = bpy.data.objects.new(f"{name}_Cedar_{t_i}", protos[t_i % len(protos)])
            bpy.context.collection.objects.link(tree)
            tree.location = (tx, ty, tz)
            tree.scale = (tw, tw, th)
            tree.rotation_euler = (0.0, 0.0, rng.uniform(0.0, TWO_PI))

    # Sculpted wispy stratified volumetric emerald-jade mist ribbons between ridges
    # Tall Z extents with smooth top fade ensure zero visible volume-box boundary in the sky.
    mist_layers = [
        ("MistRibbonNear", (-0.8, -4.0, 0.5), (26.0, 4.4, 9.5), 0.16, (0.22, 0.68, 0.56), 0.34, 0.0),
        ("MistRibbonMid", (-0.5, -10.5, 1.4), (32.0, 5.6, 12.0), 0.14, (0.20, 0.62, 0.52), 0.28, 2.0),
        ("MistRibbonFar", (0.0, -18.5, 2.0), (38.0, 6.2, 14.0), 0.10, (0.18, 0.56, 0.50), 0.22, 4.1),
    ]

    mist_anim_nodes = []
    for name, loc, scale, max_dens, col, noise_scale, phase in mist_layers:
        bpy.ops.mesh.primitive_cube_add(size=1.0, location=loc)
        vol = bpy.context.active_object
        vol.name = name
        vol.scale = scale

        vmat = bpy.data.materials.new(name + "Mat")
        vmat.use_nodes = True
        vnt = vmat.node_tree
        vnt.nodes.clear()

        vtc = vnt.nodes.new("ShaderNodeTexCoord")
        vmap = vnt.nodes.new("ShaderNodeMapping")
        # Stretch horizontally so fog forms realistic stratified valley ribbons
        vmap.inputs["Scale"].default_value = (0.75, 1.0, 3.2)

        vnoise = vnt.nodes.new("ShaderNodeTexNoise")
        vnoise.noise_dimensions = "4D"
        vnoise.inputs["Scale"].default_value = noise_scale
        vnoise.inputs["Detail"].default_value = 6.0
        vnoise.inputs["Roughness"].default_value = 0.65

        # Smooth top fade to exact zero density well inside box ceiling
        vsep = vnt.nodes.new("ShaderNodeSeparateXYZ")
        vfall = vnt.nodes.new("ShaderNodeMapRange")
        vfall.interpolation_type = "SMOOTHSTEP"
        vfall.inputs["From Min"].default_value = 0.08
        vfall.inputs["From Max"].default_value = 0.62
        vfall.inputs["To Min"].default_value = 1.0
        vfall.inputs["To Max"].default_value = 0.0

        vmul1 = vnt.nodes.new("ShaderNodeMath")
        vmul1.operation = "MULTIPLY"

        vrange = vnt.nodes.new("ShaderNodeMapRange")
        vrange.interpolation_type = "SMOOTHSTEP"
        vrange.inputs["From Min"].default_value = 0.28
        vrange.inputs["From Max"].default_value = 0.72
        vrange.inputs["To Min"].default_value = 0.0
        vrange.inputs["To Max"].default_value = max_dens

        pvol = vnt.nodes.new("ShaderNodeVolumePrincipled")
        pvol.inputs["Color"].default_value = (*col, 1.0)
        pvol.inputs["Anisotropy"].default_value = 0.62
        pvol.inputs["Emission Color"].default_value = (col[0] * 0.34, col[1] * 0.48, col[2] * 0.44, 1.0)

        vem_mul = vnt.nodes.new("ShaderNodeMath")
        vem_mul.operation = "MULTIPLY"
        vem_mul.inputs[1].default_value = 0.010

        vout = vnt.nodes.new("ShaderNodeOutputMaterial")
        vnt.links.new(vtc.outputs["Object"], vmap.inputs["Vector"])
        vnt.links.new(vmap.outputs["Vector"], vnoise.inputs["Vector"])
        vnt.links.new(vtc.outputs["Generated"], vsep.inputs["Vector"])
        vnt.links.new(vsep.outputs["Z"], vfall.inputs["Value"])
        vnt.links.new(vnoise.outputs["Fac"], vmul1.inputs[0])
        vnt.links.new(vfall.outputs["Result"], vmul1.inputs[1])
        vnt.links.new(vmul1.outputs["Value"], vrange.inputs["Value"])
        vnt.links.new(vrange.outputs["Result"], pvol.inputs["Density"])
        vnt.links.new(vfall.outputs["Result"], vem_mul.inputs[0])
        vnt.links.new(vem_mul.outputs["Value"], pvol.inputs["Emission Strength"])
        vnt.links.new(pvol.outputs["Volume"], vout.inputs["Volume"])
        vol.data.materials.append(vmat)

        mist_anim_nodes.append((vmap.inputs["Location"], vnoise.inputs["W"], phase))

    # Cool moonlit emerald backlight raking through the right cedar valley mist
    moon_spot = make_spot_light(
        "MistMoonBacklight",
        location=(-8.5, -27.0, 12.5),
        target=(-1.5, -7.5, 0.2),
        energy=22000.0,
        color=(0.42, 0.88, 0.76),
        spot_deg=58.0,
        blend=0.85,
        radius=2.6,
    )
    make_area_light(
        "MistSkyGlowRight",
        location=(-6.5, -15.5, 8.2),
        target=(-1.0, -6.0, 0.0),
        energy=2200.0,
        color=(0.24, 0.72, 0.62),
        size=10.5,
        size_y=4.2,
        spread_deg=90.0,
    )
    make_area_light(
        "MistValleyAmbient",
        location=(5.0, -10.5, 5.0),
        target=(0.5, -5.0, 0.0),
        energy=260.0,
        color=(0.14, 0.40, 0.42),
        size=8.5,
        size_y=3.8,
        spread_deg=110.0,
    )

    def update_mist(scene_obj, depsgraph=None):
        t = (scene_obj.frame_current - 1) / float(TOTAL_FRAMES)
        theta = TWO_PI * t

        for loc_sock, w_sock, ph in mist_anim_nodes:
            loc_sock.default_value = (
                0.85 * math.cos(theta + ph),
                0.24 * math.sin(theta + ph),
                0.08 * math.sin(theta + ph),
            )
            w_sock.default_value = 0.62 * math.sin(theta + ph)

        cam.location.x = -0.3 + 0.09 * math.sin(theta)
        cam.location.z = 2.45 + 0.04 * math.cos(theta)
        look_at(cam, (-0.3, -10.0, 1.95))
        moon_spot.location.x = -8.5 + 1.3 * math.sin(theta)
        look_at(moon_spot, (-1.5, -7.5, 0.2))

    bpy.app.handlers.frame_change_pre.append(update_mist)
    update_mist(scene)
    return scene


# ============================================================================
# SCENE 4: silk-shadow
# Translucent sheer darkroom silk fabric billowing slowly in one soft overhead
# spotlight beam against deep velvet black.
# ============================================================================

def build_silk_shadow(samples=56):
    clear_scene()
    scene = setup_render_engine(
        samples=samples,
        exposure=-0.05,
        use_volumetrics=True,
        glare_strength=0.14,
        glare_threshold=0.68,
        vignette_strength=0.48,
        grain_strength=0.013,
    )
    setup_world(color=(0.0015, 0.0020, 0.0028), strength=0.08)

    # 62mm cinema portrait lens with crisp focus across flowing sculptural silk billows
    cam = make_camera(
        location=(0.0, 6.2, 0.08),
        target=(0.0, 0.0, 0.0),
        lens=62.0,
        fstop=5.0,
        focus_dist=6.0,
        dof=True,
    )

    # Subtle darkroom spotlight atmospheric haze box
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=(0.0, -0.1, 0.5))
    haze = bpy.context.active_object
    haze.name = "DarkroomBeamHaze"
    haze.scale = (7.5, 5.0, 6.5)
    hmat = bpy.data.materials.new("DarkroomHazeMat")
    hmat.use_nodes = True
    hnt = hmat.node_tree
    hnt.nodes.clear()
    hvol = hnt.nodes.new("ShaderNodeVolumePrincipled")
    hvol.inputs["Color"].default_value = (0.82, 0.86, 0.94, 1.0)
    hvol.inputs["Density"].default_value = 0.011
    hvol.inputs["Anisotropy"].default_value = 0.72
    hout = hnt.nodes.new("ShaderNodeOutputMaterial")
    hnt.links.new(hvol.outputs["Volume"], hout.inputs["Volume"])
    haze.data.materials.append(hmat)

    # Luminous darkroom silk organza shader (clean non-stippled surface, velvety dark
    # charcoal valleys & glowing translucent silver-ivory Fresnel silk fold crests!)
    def make_silk_material(name, valley_col, crest_col, sheen_tint, alpha_val=1.0):
        mat = bpy.data.materials.new(name)
        mat.use_nodes = True
        mat.surface_render_method = "DITHERED"
        mat.use_raytrace_refraction = False
        nt = mat.node_tree
        nt.nodes.clear()

        tc = nt.nodes.new("ShaderNodeTexCoord")
        lw = nt.nodes.new("ShaderNodeLayerWeight")
        lw.inputs["Blend"].default_value = 0.42

        # Fine woven silk grain
        wave_u = nt.nodes.new("ShaderNodeTexWave")
        wave_u.wave_type = "BANDS"
        wave_u.bands_direction = "X"
        wave_u.inputs["Scale"].default_value = 64.0
        wave_u.inputs["Distortion"].default_value = 1.5

        bump = nt.nodes.new("ShaderNodeBump")
        bump.inputs["Strength"].default_value = 0.055
        bump.inputs["Distance"].default_value = 0.005

        # Crisp grazing Fresnel silk glow on billowing folds
        ramp = nt.nodes.new("ShaderNodeValToRGB")
        ramp.color_ramp.interpolation = "EASE"
        ramp.color_ramp.elements[0].position = 0.18
        ramp.color_ramp.elements[0].color = (*valley_col, 1.0)
        ramp.color_ramp.elements[1].position = 0.86
        ramp.color_ramp.elements[1].color = (*crest_col, 1.0)

        bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
        bsdf.inputs["Roughness"].default_value = 0.24
        bsdf.inputs["Metallic"].default_value = 0.12
        bsdf.inputs["Anisotropic"].default_value = 0.75
        bsdf.inputs["Specular IOR Level"].default_value = 0.78
        bsdf.inputs["Sheen Weight"].default_value = 1.0
        bsdf.inputs["Sheen Roughness"].default_value = 0.26
        bsdf.inputs["Sheen Tint"].default_value = (*sheen_tint, 1.0)
        bsdf.inputs["Subsurface Weight"].default_value = 0.50
        bsdf.inputs["Subsurface Scale"].default_value = 0.10
        bsdf.inputs["Coat Weight"].default_value = 0.35
        bsdf.inputs["Coat Roughness"].default_value = 0.18
        bsdf.inputs["Alpha"].default_value = alpha_val

        out = nt.nodes.new("ShaderNodeOutputMaterial")
        nt.links.new(tc.outputs["UV"], wave_u.inputs["Vector"])
        nt.links.new(wave_u.outputs["Fac"], bump.inputs["Height"])
        nt.links.new(lw.outputs["Facing"], ramp.inputs["Fac"])
        nt.links.new(ramp.outputs["Color"], bsdf.inputs["Base Color"])
        nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
        nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
        return mat

    # Sculptural flowing darkroom silk veils angled gracefully across the light beam
    NX, NZ = 180, 110
    silk_specs = [
        (
            "SilkFront",
            7.4,
            4.8,
            (0.0, 0.18, -0.05),
            (84.0, 0.0, -8.0),
            make_silk_material(
                "SilkFrontMat",
                valley_col=(0.012, 0.014, 0.018),
                crest_col=(0.28, 0.31, 0.38),
                sheen_tint=(0.92, 0.95, 1.0),
                alpha_val=1.0,
            ),
            0.0,
            1.0,
        ),
        (
            "SilkBack",
            8.0,
            5.2,
            (0.25, -0.95, 0.10),
            (94.0, 0.0, 10.0),
            make_silk_material(
                "SilkBackMat",
                valley_col=(0.008, 0.010, 0.014),
                crest_col=(0.16, 0.19, 0.26),
                sheen_tint=(0.78, 0.84, 0.95),
                alpha_val=1.0,
            ),
            2.35,
            1.15,
        ),
    ]

    silk_data = []
    for name, w, h, loc, rot_deg, mat, ph0, ascale in silk_specs:
        obj = make_plane(name, w, h, NX - 1, NZ - 1, location=loc, rotation_deg=rot_deg)
        obj.data.materials.append(mat)
        nv = len(obj.data.vertices)
        co = np.empty(nv * 3, dtype=np.float32)
        obj.data.vertices.foreach_get("co", co)
        co = co.reshape((nv, 3))
        u = co[:, 0].copy()
        v = co[:, 1].copy()
        # Flowing atelier drapery envelope
        drape_env = 0.55 + 0.45 * (1.0 - (v / (h * 0.5) + 1.0) * 0.30)
        silk_data.append((obj, co.copy(), u, v, drape_env, ph0, ascale))

    # One sculpted overhead darkroom spotlight beam raking sharply down the silk folds
    overhead_spot = make_spot_light(
        "SilkOverheadSpot",
        location=(0.15, 1.35, 4.1),
        target=(0.0, 0.0, -0.25),
        energy=2200.0,
        color=(0.92, 0.95, 1.0),
        spot_deg=36.0,
        blend=0.84,
        radius=0.38,
    )
    # Raking side-top silk crest rim light to carve luminous pearlescent folds out of velvet black
    crest_rim = make_area_light(
        "SilkCrestRim",
        location=(-3.4, 1.25, 2.3),
        target=(0.0, 0.0, 0.0),
        energy=175.0,
        color=(0.82, 0.88, 0.98),
        size=1.4,
        size_y=3.2,
        spread_deg=55.0,
    )
    make_area_light(
        "SilkCounterRim",
        location=(3.6, 0.9, -1.2),
        target=(0.0, 0.0, 0.0),
        energy=68.0,
        color=(0.56, 0.66, 0.82),
        size=1.8,
        size_y=2.8,
        spread_deg=65.0,
    )

    def update_silk(scene_obj, depsgraph=None):
        t = (scene_obj.frame_current - 1) / float(TOTAL_FRAMES)
        theta = TWO_PI * t

        for obj, buf, u, v, env, ph0, ascale in silk_data:
            # Deep sculptural flowing silk folds + sweeping diagonal S-billows (2*pi periodic)
            w1 = 0.38 * np.sin(1.45 * u + 0.55 * v - theta + ph0)
            w2 = 0.22 * np.sin(2.55 * u - 0.85 * v + theta + ph0 + 1.05)
            w3 = 0.10 * np.sin(4.10 * u + 1.20 * v - 2.0 * theta + ph0 + 2.2)
            # Sculpted diagonal drapery pleats catching sharp silk highlights
            pleat_phase = 3.1 * u + 0.72 * v + 0.42 * np.sin(theta + ph0)
            pleat = 0.16 * np.sin(pleat_phase) + 0.045 * np.sin(2.0 * pleat_phase)
            disp_z = ascale * env * (w1 + w2 + w3 + pleat)

            # Natural fabric gather compression along fold crests
            disp_x = ascale * 0.12 * env * np.cos(1.45 * u + 0.55 * v - theta + ph0)

            buf[:, 0] = u + disp_x
            buf[:, 1] = v
            buf[:, 2] = disp_z
            obj.data.vertices.foreach_set("co", buf.ravel())
            obj.data.update()

        overhead_spot.location.x = 0.15 + 0.40 * math.sin(theta)
        look_at(overhead_spot, (-0.15 * math.sin(theta), 0.0, -0.25))
        crest_rim.location.z = 2.3 + 0.35 * math.cos(theta)
        look_at(crest_rim, (0.0, 0.0, 0.0))

    bpy.app.handlers.frame_change_pre.append(update_silk)
    update_silk(scene)
    return scene


# ============================================================================
# SCENE 5: studio-glass
# Thick kiln-cast frosted cerulean-slate architectural glass illuminated from
# behind by a slowly drifting cool softbox.
# ============================================================================

def build_studio_glass(samples=56):
    clear_scene()
    scene = setup_render_engine(
        samples=samples,
        exposure=-0.28,
        use_volumetrics=False,
        glare_strength=0.14,
        glare_threshold=0.72,
        vignette_strength=0.38,
        grain_strength=0.013,
    )
    scene.eevee.ray_tracing_options.resolution_scale = "1"
    scene.eevee.ray_tracing_options.trace_max_roughness = 0.80
    setup_world(color=(0.004, 0.010, 0.022), strength=0.25)

    cam = make_camera(
        location=(0.0, 4.15, 0.0),
        target=(0.0, 0.0, 0.0),
        lens=64.0,
        fstop=2.4,
        focus_dist=4.15,
        dof=True,
    )

    # Dark midnight-navy studio chamber behind the thick cast glass
    back_wall = make_plane("StudioChamberBack", 16.0, 10.0, 2, 2, location=(0.0, -5.0, 0.0), rotation_deg=(90.0, 0.0, 0.0))
    bw_mat = bpy.data.materials.new("StudioChamberBackMat")
    bw_mat.use_nodes = True
    bw_bsdf = bw_mat.node_tree.nodes["Principled BSDF"]
    bw_bsdf.inputs["Base Color"].default_value = (0.005, 0.012, 0.026, 1.0)
    bw_bsdf.inputs["Roughness"].default_value = 0.92
    back_wall.data.materials.append(bw_mat)

    def make_softbox(name, w, h, loc, rot_deg, core_col, edge_col, strength):
        p = make_plane(name, w, h, 2, 2, location=loc, rotation_deg=rot_deg)
        mat = bpy.data.materials.new(name + "Mat")
        mat.use_nodes = True
        nt = mat.node_tree
        nt.nodes.clear()
        tc = nt.nodes.new("ShaderNodeTexCoord")
        mp = nt.nodes.new("ShaderNodeMapping")
        mp.inputs["Location"].default_value = (-0.5, -0.5, 0.0)
        mp.inputs["Scale"].default_value = (2.0, 2.0, 1.0)
        grad = nt.nodes.new("ShaderNodeTexGradient")
        grad.gradient_type = "QUADRATIC_SPHERE"
        ramp = nt.nodes.new("ShaderNodeValToRGB")
        ramp.color_ramp.elements[0].position = 0.0
        ramp.color_ramp.elements[0].color = (*edge_col, 1.0)
        e_mid = ramp.color_ramp.elements.new(0.45)
        e_mid.color = (
            (core_col[0] + edge_col[0]) * 0.42,
            (core_col[1] + edge_col[1]) * 0.48,
            (core_col[2] + edge_col[2]) * 0.56,
            1.0,
        )
        ramp.color_ramp.elements[1].position = 0.95
        ramp.color_ramp.elements[1].color = (*core_col, 1.0)
        em = nt.nodes.new("ShaderNodeEmission")
        em.inputs["Strength"].default_value = strength
        out = nt.nodes.new("ShaderNodeOutputMaterial")
        nt.links.new(tc.outputs["Generated"], mp.inputs["Vector"])
        nt.links.new(mp.outputs["Vector"], grad.inputs["Vector"])
        nt.links.new(grad.outputs["Fac"], ramp.inputs["Fac"])
        nt.links.new(ramp.outputs["Color"], em.inputs["Color"])
        nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
        p.data.materials.append(mat)
        return p

    # Restrained, sculpted vertical cool softbox column drifting slowly behind frosted ribs
    # Keeps dark slate-navy edges and prevents blown-out white center!
    softbox_main = make_softbox(
        "DriftingCoolSoftbox",
        1.85,
        3.9,
        loc=(0.4, -2.1, 0.05),
        rot_deg=(90.0, 0.0, 14.0),
        core_col=(0.40, 0.68, 0.98),
        edge_col=(0.012, 0.036, 0.09),
        strength=2.25,
    )
    softbox_sec = make_softbox(
        "SecondarySlateSoftbox",
        2.5,
        3.2,
        loc=(-1.7, -3.2, -0.25),
        rot_deg=(90.0, 0.0, -16.0),
        core_col=(0.18, 0.42, 0.74),
        edge_col=(0.008, 0.020, 0.05),
        strength=1.55,
    )
    softbox_accent = make_softbox(
        "CeruleanRimBar",
        0.48,
        4.2,
        loc=(1.45, -1.55, 0.0),
        rot_deg=(90.0, 0.0, -10.0),
        core_col=(0.56, 0.80, 1.0),
        edge_col=(0.018, 0.05, 0.12),
        strength=2.20,
    )

    # Thick Kiln-Cast Architectural Reeded/Fluted Glass Slab spanning full 16:9 edge-to-edge
    NX, NZ = 300, 56
    GW, GH, THICK = 7.8, 4.6, 0.22
    bm = bmesh.new()

    def flute_profile(x, z):
        # 24 architectural kiln-cast semi-cylindrical reeds with subtle molten slump
        flute = 0.072 * (abs(math.cos(x * 5.8)) ** 0.68)
        slump = 0.014 * math.sin(x * 1.3 + z * 1.1) + 0.009 * math.cos(z * 2.1 - x * 0.85)
        return flute + slump

    front_grid = []
    back_grid = []
    for iz in range(NZ + 1):
        z = -GH * 0.5 + GH * (iz / float(NZ))
        row_f = []
        row_b = []
        for ix in range(NX + 1):
            x = -GW * 0.5 + GW * (ix / float(NX))
            dy = flute_profile(x, z)
            row_f.append(bm.verts.new((x, THICK * 0.5 + dy, z)))
            dy_b = 0.024 * math.sin(x * 2.2 - z * 0.75)
            row_b.append(bm.verts.new((x, -THICK * 0.5 + dy_b, z)))
        front_grid.append(row_f)
        back_grid.append(row_b)

    for iz in range(NZ):
        for ix in range(NX):
            bm.faces.new((front_grid[iz][ix], front_grid[iz][ix + 1], front_grid[iz + 1][ix + 1], front_grid[iz + 1][ix]))
            bm.faces.new((back_grid[iz][ix], back_grid[iz + 1][ix], back_grid[iz + 1][ix + 1], back_grid[iz][ix + 1]))

    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    slab_mesh = bpy.data.meshes.new("KilnCastGlassMesh")
    bm.to_mesh(slab_mesh)
    bm.free()
    slab_mesh.polygons.foreach_set("use_smooth", [True] * len(slab_mesh.polygons))
    slab_obj = bpy.data.objects.new("KilnCastGlass", slab_mesh)
    bpy.context.collection.objects.link(slab_obj)

    # Acid-etched satin frosted cerulean-slate thick cast glass material
    gmat = bpy.data.materials.new("KilnCastGlassMat")
    gmat.use_nodes = True
    gmat.use_raytrace_refraction = True
    gmat.thickness_mode = "SLAB"
    gmat.refraction_depth = 0.22
    gmat.surface_render_method = "DITHERED"
    gnt = gmat.node_tree
    gnt.nodes.clear()

    gtc = gnt.nodes.new("ShaderNodeTexCoord")
    frost_noise = gnt.nodes.new("ShaderNodeTexNoise")
    frost_noise.inputs["Scale"].default_value = 52.0
    frost_noise.inputs["Detail"].default_value = 6.0
    frost_noise.inputs["Roughness"].default_value = 0.65

    slump_map = gnt.nodes.new("ShaderNodeMapping")
    slump_map.inputs["Scale"].default_value = (1.8, 1.0, 0.42)
    slump_noise = gnt.nodes.new("ShaderNodeTexNoise")
    slump_noise.inputs["Scale"].default_value = 3.2
    slump_noise.inputs["Detail"].default_value = 4.0
    slump_noise.inputs["Roughness"].default_value = 0.55

    rough_range = gnt.nodes.new("ShaderNodeMapRange")
    rough_range.inputs["From Min"].default_value = 0.25
    rough_range.inputs["From Max"].default_value = 0.78
    rough_range.inputs["To Min"].default_value = 0.15
    rough_range.inputs["To Max"].default_value = 0.26

    bump = gnt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.065
    bump.inputs["Distance"].default_value = 0.010

    bsdf = gnt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Base Color"].default_value = (0.18, 0.34, 0.58, 1.0)
    bsdf.inputs["IOR"].default_value = 1.54
    bsdf.inputs["Transmission Weight"].default_value = 0.92
    bsdf.inputs["Specular IOR Level"].default_value = 0.80
    bsdf.inputs["Coat Weight"].default_value = 0.65
    bsdf.inputs["Coat Roughness"].default_value = 0.06
    bsdf.inputs["Subsurface Weight"].default_value = 0.12
    bsdf.inputs["Subsurface Scale"].default_value = 0.06
    bsdf.inputs["Alpha"].default_value = 1.0

    gout = gnt.nodes.new("ShaderNodeOutputMaterial")
    gnt.links.new(gtc.outputs["Object"], frost_noise.inputs["Vector"])
    gnt.links.new(gtc.outputs["Object"], slump_map.inputs["Vector"])
    gnt.links.new(slump_map.outputs["Vector"], slump_noise.inputs["Vector"])
    gnt.links.new(frost_noise.outputs["Fac"], rough_range.inputs["Value"])
    gnt.links.new(rough_range.outputs["Result"], bsdf.inputs["Roughness"])
    gnt.links.new(slump_noise.outputs["Fac"], bump.inputs["Height"])
    gnt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
    gnt.links.new(bsdf.outputs["BSDF"], gout.inputs["Surface"])
    slab_obj.data.materials.append(gmat)

    # Restrained grazing front rim lights to catch vertical flute edges like architectural glass
    front_graze_l = make_area_light(
        "GlassFrontGrazeL",
        location=(-3.6, 1.1, 1.4),
        target=(0.0, 0.0, 0.0),
        energy=95.0,
        color=(0.56, 0.78, 1.0),
        size=1.2,
        size_y=3.4,
        spread_deg=55.0,
    )
    front_graze_r = make_area_light(
        "GlassFrontGrazeR",
        location=(3.8, 1.0, -1.2),
        target=(0.0, 0.0, 0.0),
        energy=55.0,
        color=(0.34, 0.56, 0.88),
        size=1.4,
        size_y=3.0,
        spread_deg=60.0,
    )

    def update_studio_glass(scene_obj, depsgraph=None):
        t = (scene_obj.frame_current - 1) / float(TOTAL_FRAMES)
        theta = TWO_PI * t

        sx = 1.55 * math.sin(theta)
        sy = -2.1 + 0.35 * math.cos(theta)
        sz = 0.08 + 0.16 * math.sin(2.0 * theta)
        softbox_main.location = (sx, sy, sz)
        softbox_main.rotation_euler = Euler((math.radians(90.0), 0.0, math.radians(14.0 * math.cos(theta))), "XYZ")

        softbox_sec.location = (-1.65 * math.cos(theta), -3.2 + 0.28 * math.sin(theta), -0.25)
        softbox_accent.location = (1.50 * math.cos(theta + 0.7), -1.55 + 0.22 * math.sin(theta), 0.0)
        front_graze_l.location.x = -3.6 + 0.50 * math.sin(theta)
        look_at(front_graze_l, (0.0, 0.0, 0.0))
        front_graze_r.location.x = 3.8 - 0.45 * math.cos(theta)
        look_at(front_graze_r, (0.0, 0.0, 0.0))
        cam.location.x = 0.03 * math.sin(theta)
        look_at(cam, (0.0, 0.0, 0.0))

    bpy.app.handlers.frame_change_pre.append(update_studio_glass)
    update_studio_glass(scene)
    return scene


SCENE_BUILDERS = {
    "rain-glass": build_rain_glass,
    "still-water": build_still_water,
    "mist-pine": build_mist_pine,
    "silk-shadow": build_silk_shadow,
    "studio-glass": build_studio_glass,
}


def render_scene(scene_id, out_root, frames_list, samples):
    print(f"[stage-themes-a] Building scene: {scene_id}", flush=True)
    scene = SCENE_BUILDERS[scene_id](samples=samples)
    out_dir = os.path.join(out_root, scene_id)
    os.makedirs(out_dir, exist_ok=True)

    if frames_list:
        for f in frames_list:
            scene.frame_set(f)
            scene.render.filepath = os.path.join(out_dir, f"frame_{f:04d}.png")
            bpy.ops.render.render(write_still=True)
    else:
        scene.render.filepath = os.path.join(out_dir, "frame_")
        bpy.ops.render.render(animation=True)
    print(f"[stage-themes-a] Finished scene: {scene_id} -> {out_dir}", flush=True)


def main():
    args = parse_args()
    frames_list = [int(x.strip()) for x in args.frames.split(",") if x.strip()] if args.frames else []
    targets = list(SCENE_BUILDERS.keys()) if args.scene == "all" else [args.scene]
    for scene_id in targets:
        render_scene(scene_id, args.out_dir, frames_list, args.samples)


if __name__ == "__main__":
    main()
