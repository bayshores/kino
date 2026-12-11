# Renders the art of kino's app icon: a chrome strip of 35 mm film, sprocket holes and all, joined
# into a Mobius loop (one surface, no end), lit like a product photo in a dark studio.
# Original kino artwork, AGPL-3.0-only license. The reflections come from studio.exr, a CC0 HDRI by
# Greg Zaal (Poly Haven) that ships with Blender.
#
# Hand-run (needs Blender 4.2 or later), then rebuild the icon files:
#   /Applications/Blender.app/Contents/MacOS/Blender -b -P scripts/icon-art.py -- assets/kino-icon-art.png
#   node scripts/generate-icon.mjs
#
# The output is a 1024 px PNG with a transparent background; scripts/generate-icon.mjs puts it
# on the dark macOS icon shape.
import bpy, bmesh, math, os, sys
from mathutils import Vector

OUT = os.path.abspath(sys.argv[sys.argv.index("--") + 1])
SAMPLES = 384

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.render.engine = "CYCLES"
scene.cycles.samples = SAMPLES
scene.cycles.use_denoising = True
scene.cycles.seed = 1
scene.render.resolution_x = scene.render.resolution_y = 1024
scene.render.film_transparent = True
scene.render.image_settings.file_format = "PNG"
scene.render.image_settings.color_mode = "RGBA"
scene.view_settings.view_transform = "AgX"
scene.view_settings.look = "AgX - Medium High Contrast"

# The world: a dim studio, seen only in the chrome's reflections.
world = bpy.data.worlds.new("studio")
scene.world = world
world.use_nodes = True
nodes, links = world.node_tree.nodes, world.node_tree.links
env = nodes.new("ShaderNodeTexEnvironment")
env.image = bpy.data.images.load(os.path.join(bpy.utils.resource_path("LOCAL"), "datafiles", "studiolights", "world", "studio.exr"))
mapping = nodes.new("ShaderNodeMapping")
mapping.inputs["Rotation"].default_value = (0, 0, math.radians(110))
links.new(nodes.new("ShaderNodeTexCoord").outputs["Generated"], mapping.inputs["Vector"])
links.new(mapping.outputs["Vector"], env.inputs["Vector"])
links.new(env.outputs["Color"], nodes["Background"].inputs["Color"])
nodes["Background"].inputs["Strength"].default_value = 0.3

# The camera looks straight at the icon; a long lens keeps the loop's shape calm.
camera = bpy.data.objects.new("camera", bpy.data.cameras.new("camera"))
camera.data.lens = 100
camera.location = (0, -17.2, 0)
camera.rotation_euler = (math.radians(90), 0, 0)
scene.collection.objects.link(camera)
scene.camera = camera

# Softboxes: a big key above, thin strips at the sides that draw lines in the chrome, a floor
# bounce and a rim from behind.
def softbox(name, location, size, watts):
    light = bpy.data.lights.new(name, "AREA")
    light.shape, light.size, light.size_y, light.energy = "RECTANGLE", size[0], size[1], watts
    box = bpy.data.objects.new(name, light)
    box.location = location
    box.rotation_euler = (-Vector(location)).to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(box)

softbox("key", (-3, -6, 8), (7, 3), 1400)
softbox("strip left", (-7, -4, 0), (0.35, 9), 900)
softbox("strip right", (7, -3, 1), (0.35, 9), 900)
softbox("floor", (0, -6, -7), (9, 1.2), 350)
softbox("rim", (0, 7, 3), (8, 1), 900)

# A backplate that only catches the loop's shadow.
plate = bpy.data.objects.new("plate", bpy.data.meshes.new("plate"))
grid = bmesh.new()
bmesh.ops.create_grid(grid, x_segments=1, y_segments=1, size=30)
grid.to_mesh(plate.data)
grid.free()
plate.location, plate.rotation_euler = (0, 3.2, 0), (math.radians(90), 0, 0)
plate.is_shadow_catcher = True
scene.collection.objects.link(plate)

# The strip: a Mobius band of radius R and half width W, built as a closed solid of thickness 2H
# so its shading has no seam. Past the seam the top sheet becomes the bottom one, mirrored across
# the strip, which is what makes it one surface.
R, W, H, N, M = 1.62, 0.74, 0.025, 900, 28

def point(u, v):
    return Vector(((R + v * math.cos(u / 2)) * math.cos(u), (R + v * math.cos(u / 2)) * math.sin(u), v * math.sin(u / 2)))

def normal(u, v):
    e = 1e-4
    return (point(u + e, v) - point(u - e, v)).cross(point(u, v + e) - point(u, v - e)).normalized()

mesh = bmesh.new()
uv_layer = mesh.loops.layers.uv.new()
top, bottom = [], []
for i in range(N):
    u = 2 * math.pi * i / N
    top.append([]); bottom.append([])
    for j in range(M + 1):
        v = -W + 2 * W * j / M
        p, n = point(u, v), normal(u, v)
        top[i].append(mesh.verts.new(p + n * H))
        bottom[i].append(mesh.verts.new(p - n * H))

def face(verts, uvs):
    f = mesh.faces.new(verts)
    for loop, uv in zip(f.loops, uvs):
        loop[uv_layer].uv = uv

for i in range(N):
    u0, u1 = i / N, (i + 1) / N
    seam = i == N - 1
    next_top, next_bottom = (bottom[0], top[0]) if seam else (top[i + 1], bottom[i + 1])
    k = (lambda j: M - j) if seam else (lambda j: j)
    for j in range(M):
        v0, v1 = j / M, (j + 1) / M
        face((top[i][j], top[i][j + 1], next_top[k(j + 1)], next_top[k(j)]), ((u0, v0), (u0, v1), (u1, v1), (u1, v0)))
        face((bottom[i][j], next_bottom[k(j)], next_bottom[k(j + 1)], bottom[i][j + 1]), ((u0, v0), (u1, v0), (u1, v1), (u0, v1)))
    for j, v in ((0, 0.0), (M, 1.0)):  # the edge wall
        face((top[i][j], bottom[i][j], next_bottom[k(j)], next_top[k(j)]), ((u0, v), (u0, v), (u1, v), (u1, v)))
bmesh.ops.recalc_face_normals(mesh, faces=mesh.faces[:])
strip = bpy.data.objects.new("film", bpy.data.meshes.new("film"))
mesh.to_mesh(strip.data)
mesh.free()
for polygon in strip.data.polygons:
    polygon.use_smooth = True
strip.data.set_sharp_from_angle(angle=math.radians(50))
strip.rotation_euler = (math.radians(42), math.radians(6), math.radians(-40))
scene.collection.objects.link(strip)

# Chrome, with 64 sprocket holes cut along each edge: along the strip the UV's u repeats 64 times,
# across it a hole sits where |v - 0.5| is between 0.33 and 0.43.
chrome = bpy.data.materials.new("chrome")
chrome.use_nodes = True
tree = chrome.node_tree
surface = tree.nodes["Principled BSDF"]
surface.inputs["Base Color"].default_value = (0.92, 0.92, 0.93, 1)
surface.inputs["Metallic"].default_value = 1
surface.inputs["Roughness"].default_value = 0.07

def math_node(operation, a, b=None):
    node = tree.nodes.new("ShaderNodeMath")
    node.operation = operation
    for index, value in enumerate((a, b)):
        if value is None:
            continue
        if isinstance(value, (int, float)):
            node.inputs[index].default_value = value
        else:
            tree.links.new(value, node.inputs[index])
    return node.outputs[0]

uv = tree.nodes.new("ShaderNodeSeparateXYZ")
tree.links.new(tree.nodes.new("ShaderNodeUVMap").outputs["UV"], uv.inputs["Vector"])
along = math_node("ABSOLUTE", math_node("SUBTRACT", math_node("FRACT", math_node("MULTIPLY", uv.outputs["X"], 64)), 0.5))
across = math_node("ABSOLUTE", math_node("SUBTRACT", uv.outputs["Y"], 0.5))
in_band = math_node("MULTIPLY", math_node("LESS_THAN", across, 0.43), math_node("GREATER_THAN", across, 0.33))
hole = math_node("MULTIPLY", in_band, math_node("LESS_THAN", along, 0.27))
mix = tree.nodes.new("ShaderNodeMixShader")
tree.links.new(hole, mix.inputs["Fac"])
tree.links.new(surface.outputs["BSDF"], mix.inputs[1])
tree.links.new(tree.nodes.new("ShaderNodeBsdfTransparent").outputs["BSDF"], mix.inputs[2])
tree.links.new(mix.outputs["Shader"], tree.nodes["Material Output"].inputs["Surface"])
strip.data.materials.append(chrome)

scene.render.filepath = OUT
bpy.ops.render.render(write_still=True)
print("Rendered", OUT)
