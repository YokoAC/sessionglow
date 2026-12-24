"""The 3D part of the video: a desk with two light bars, a flight through glowing
frames, and the app's windows as panels. Renders WORK/room/fNNNNN.jpg:
blender -b --factory-startup -P docs/video/room.py -- WORK [part/parts | seconds...]
The screens show WORK/screens (render.mjs); the times are in times.json. Lengths are metres.
"""
import json
import math
import os
import random
import sys

import bpy
from mathutils import Vector

HERE = os.path.dirname(os.path.abspath(__file__))
WORK, *ONLY = sys.argv[sys.argv.index("--") + 1:]
WORK = os.path.abspath(WORK)
T = json.load(open(os.path.join(HERE, "times.json")))
LIGHTS = json.load(open(os.path.join(WORK, "screens", "lights.json")))
ICON = os.path.join(HERE, "../../app/src-tauri/app-icon.png")
FPS = 30
FRAMES = len(LIGHTS)
random.seed(4)

scene = bpy.context.scene
for thing in list(bpy.data.objects):
    bpy.data.objects.remove(thing)


# ---- small helpers ----
def clamp(x):
    return min(1.0, max(0.0, x))


def at(t, a, b):
    return clamp((t - a) / (b - a))


def io(x):
    return 4 * x**3 if x < 0.5 else 1 - (-2 * x + 2) ** 3 / 2


def soft(x):
    return x * x * (3 - 2 * x)


def out(x):
    return 1 - (1 - x) ** 3


def mix(a, b, x):
    return a + (b - a) * x


def linear(rgb):
    return [(v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4) for v in (c / 255 for c in rgb)]


def material(name, color=(0.02, 0.02, 0.025), rough=0.5, metal=0.0, glow=None, strength=0.0, coat=0.0):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    p = m.node_tree.nodes["Principled BSDF"]
    p.inputs["Base Color"].default_value = (*color, 1)
    p.inputs["Roughness"].default_value = rough
    p.inputs["Metallic"].default_value = metal
    p.inputs["Coat Weight"].default_value = coat
    p.inputs["Coat Roughness"].default_value = 0.08
    if glow:
        p.inputs["Emission Color"].default_value = (*glow, 1)
        p.inputs["Emission Strength"].default_value = strength
    return m


def put(m, thing):
    thing.data.materials.append(m)
    return thing


def box(name, size, where, m, bevel=0.004):
    bpy.ops.mesh.primitive_cube_add(size=1, location=where)
    thing = bpy.context.object
    thing.name = name
    thing.scale = size
    bpy.ops.object.transform_apply(location=False, rotation=False)
    if bevel:
        b = thing.modifiers.new("bevel", "BEVEL")
        b.width, b.segments = bevel, 4
        bpy.ops.object.shade_smooth()
    return put(m, thing)


def tube(name, radius, height, where, m):
    bpy.ops.mesh.primitive_cylinder_add(radius=radius, depth=height, location=where, vertices=48)
    bpy.ops.object.shade_smooth_by_angle()
    thing = bpy.context.object
    thing.name = name
    return put(m, thing)


def area(name, where, aim, size, color, power, size_y=None, mirrored=1.0):
    data = bpy.data.lights.new(name, "AREA")
    data.energy, data.color, data.size, data.specular_factor = power, color, size, mirrored
    if size_y:
        data.shape, data.size_y = "RECTANGLE", size_y
    lamp = bpy.data.objects.new(name, data)
    scene.collection.objects.link(lamp)
    lamp.location = where
    lamp.rotation_euler = (Vector(aim) - Vector(where)).to_track_quat("-Z", "Y").to_euler()
    return lamp


def picture(path, sequence=False):
    image = bpy.data.images.load(path)
    if sequence:
        image.source = "SEQUENCE"
    return image


def screen(name, image, strength=1.0, rough=0.18, size=None, sequence=False):
    """A glossy black face that shines with a picture. `size` maps it by position instead of UV."""
    m = material(name, (0.003, 0.003, 0.004), rough, coat=0.6)
    n, links = m.node_tree.nodes, m.node_tree.links
    tex = n.new("ShaderNodeTexImage")
    tex.image, tex.extension = image, "EXTEND"
    if sequence:
        tex.image_user.frame_duration = FRAMES
        tex.image_user.frame_start = 1
        tex.image_user.frame_offset = -1  # frame 1 of the scene is f00000
        tex.image_user.use_auto_refresh = True
    if size:
        where, move = n.new("ShaderNodeTexCoord"), n.new("ShaderNodeMapping")
        move.inputs["Location"].default_value = (0.5, 0.5, 0)
        move.inputs["Scale"].default_value = (1 / size[0], 1 / size[1], 1)
        links.new(where.outputs["Object"], move.inputs["Vector"])
        links.new(move.outputs["Vector"], tex.inputs["Vector"])
    p = n["Principled BSDF"]
    links.new(tex.outputs["Color"], p.inputs["Emission Color"])
    p.inputs["Emission Strength"].default_value = strength
    return m


def key(owner, path, f, index=-1):
    owner.keyframe_insert(path, frame=f + 1, index=index)


def rounded(name, w, h, r, depth, m):
    """A plate with round corners, standing up and facing -y."""
    curve = bpy.data.curves.new(name, "CURVE")
    curve.dimensions, curve.fill_mode = "2D", "BOTH"
    s = curve.splines.new("POLY")
    points = [
        (sx * (w / 2 - r) + r * math.cos(a), sy * (h / 2 - r) + r * math.sin(a))
        for sx, sy, start in ((1, 1, 0), (-1, 1, 90), (-1, -1, 180), (1, -1, 270))
        for a in (math.radians(start + k * 9) for k in range(11))
    ]
    s.points.add(len(points) - 1)
    for p, (x, y) in zip(s.points, points):
        p.co = (x, y, 0, 1)
    s.use_cyclic_u = True
    curve.extrude = depth / 2
    thing = bpy.data.objects.new(name, curve)
    scene.collection.objects.link(thing)
    thing.rotation_euler = (math.pi / 2, 0, 0)
    return put(m, thing)


def outline(plate, name, m, radius):
    """A thin tube around a plate: its glowing edge."""
    curve = plate.data.copy()
    curve.name, curve.dimensions = name, "3D"
    curve.extrude, curve.bevel_depth, curve.bevel_resolution = 0, radius, 4
    curve.materials.clear()
    thing = bpy.data.objects.new(name, curve)
    scene.collection.objects.link(thing)
    thing.rotation_euler, thing.location = plate.rotation_euler, plate.location
    return put(m, thing)


def haze(name, size, where, density):
    bpy.ops.mesh.primitive_cube_add(size=1, location=where)
    thing = bpy.context.object
    thing.name, thing.scale = name, size
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    n = m.node_tree.nodes
    n.clear()
    v, o = n.new("ShaderNodeVolumePrincipled"), n.new("ShaderNodeOutputMaterial")
    v.inputs["Density"].default_value = density
    v.inputs["Anisotropy"].default_value = 0.3
    m.node_tree.links.new(v.outputs[0], o.inputs["Volume"])
    return put(m, thing)


def dust(name, count, spread, where, size, glow, strength, clear=0.0):
    """Specks in the air; the camera's flight draws them into streaks."""
    bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=1, radius=size, location=(0, 0, -50))
    first = put(material(name, glow=glow, strength=strength), bpy.context.object)
    for _ in range(count):
        speck = bpy.data.objects.new(name, first.data)
        speck.location = [w + random.uniform(-s, s) for w, s in zip(where, spread)]
        if abs(speck.location.x - where[0]) < clear:  # nothing hits the camera
            speck.location.x += math.copysign(clear, speck.location.x - where[0])
        speck.scale = [random.uniform(0.4, 1.3)] * 3
        speck.visible_shadow = False
        scene.collection.objects.link(speck)


def camera(name, lens, path, focus=None, stop=4.0):
    """`path(t)` gives where it is, what it looks at and its roll."""
    data = bpy.data.cameras.new(name)
    data.lens, data.clip_start, data.clip_end = lens, 0.01, 200
    cam = bpy.data.objects.new(name, data)
    scene.collection.objects.link(cam)
    if focus:
        data.dof.use_dof, data.dof.aperture_fstop = True, stop
    return cam, path, focus


# ---- the desk ----
SCREEN_W = 0.62
SCREEN_H = SCREEN_W * 9 / 16
MID = 0.335
wall = material("wall", (0.34, 0.34, 0.36), 0.85)
n = wall.node_tree
noise, bump = n.nodes.new("ShaderNodeTexNoise"), n.nodes.new("ShaderNodeBump")
noise.inputs["Scale"].default_value = 60
bump.inputs["Strength"].default_value = 0.12
bump.inputs["Distance"].default_value = 0.01
n.links.new(noise.outputs[0], bump.inputs["Height"])
n.links.new(bump.outputs[0], n.nodes["Principled BSDF"].inputs["Normal"])
box("wall", (8, 0.05, 5), (0, 0.5, 1.2), wall, 0)

wood = material("wood", (0.05, 0.035, 0.027), 0.28, coat=0.3)
n = wood.node_tree
where, move, noise, ramp = (n.nodes.new("ShaderNode" + k) for k in ("TexCoord", "Mapping", "TexNoise", "ValToRGB"))
move.inputs["Scale"].default_value = (1.2, 26, 1)
noise.inputs["Scale"].default_value, noise.inputs["Detail"].default_value = 3, 8
ramp.color_ramp.elements[0].color = (0.018, 0.012, 0.010, 1)
ramp.color_ramp.elements[1].color = (0.085, 0.058, 0.044, 1)
n.links.new(where.outputs["Object"], move.inputs["Vector"])
n.links.new(move.outputs["Vector"], noise.inputs["Vector"])
n.links.new(noise.outputs[0], ramp.inputs["Fac"])
n.links.new(ramp.outputs["Color"], n.nodes["Principled BSDF"].inputs["Base Color"])
box("desk", (2.3, 0.95, 0.04), (0, 0.0, -0.02), wood, 0.006)

dark = material("dark plastic", (0.012, 0.013, 0.016), 0.38)
metal = material("metal", (0.25, 0.26, 0.28), 0.3, 1.0)
box("monitor", (SCREEN_W + 0.018, 0.022, SCREEN_H + 0.018), (0, 0.013, MID), dark, 0.006)
box("neck", (0.05, 0.03, 0.25), (0, 0.055, 0.14), metal, 0.006)
box("foot", (0.24, 0.17, 0.008), (0, 0.05, 0.004), metal, 0.003)
bpy.ops.mesh.primitive_plane_add(size=1, location=(0, 0.0005, MID), rotation=(math.pi / 2, 0, 0))
face = bpy.context.object
face.scale = (SCREEN_W, SCREEN_H, 1)
showing = picture(os.path.join(WORK, "screens", "f00000.jpg"), True)
put(screen("monitor picture", showing, sequence=True), face)

box("keyboard", (0.36, 0.125, 0.012), (-0.03, -0.24, 0.008), dark, 0.005)
cap = material("key", (0.03, 0.032, 0.038), 0.45)
for row in range(5):
    x = -0.165
    for w in ([1] * 14 if row != 4 else [1.3, 1.3, 1.3, 6.2, 1.3, 1.3, 1.3]):
        box("key", (0.0213 * w, 0.0195, 0.007), (-0.03 + x + 0.0118 * w, -0.193 - row * 0.0228, 0.0175), cap, 0.002)
        x += 0.0236 * w
bpy.ops.mesh.primitive_uv_sphere_add(radius=1, location=(0.27, -0.24, 0.006), segments=48, ring_count=24)
mouse = bpy.context.object
mouse.scale = (0.03, 0.052, 0.028)
bpy.ops.object.shade_smooth()
put(dark, mouse)
clay = material("mug", (0.42, 0.4, 0.38), 0.35, coat=0.4)
tube("mug", 0.038, 0.09, (-0.42, -0.17, 0.045), clay)
tube("coffee", 0.034, 0.002, (-0.42, -0.17, 0.0902), material("coffee", (0.012, 0.006, 0.003), 0.08))
bpy.ops.mesh.primitive_torus_add(major_radius=0.025, minor_radius=0.005, location=(-0.462, -0.17, 0.045), rotation=(math.pi / 2, 0, 0))
bpy.ops.object.shade_smooth()
put(clay, bpy.context.object)
for i, (c, w) in enumerate((((0.10, 0.11, 0.16), 0.2), ((0.22, 0.2, 0.17), 0.185), ((0.05, 0.06, 0.07), 0.19))):
    b = box("book", (w, 0.14, 0.022), (0.79, -0.1, 0.011 + i * 0.0225), material("book", c, 0.6), 0.002)
    b.rotation_euler[2] = (0.12, -0.1, 0.05)[i]

BARS = (-0.56, 0.56)
bar = material("bar", glow=(0, 0, 1), strength=0)
washes = []
for x in BARS:
    tube("bar", 0.0095, 0.42, (x, 0.27, 0.235), bar)
    box("bar foot", (0.06, 0.06, 0.02), (x, 0.27, 0.01), dark, 0.005)
    # A bar lights the wall behind it, and a little of everything in front.
    washes.append((area("wash", (x, 0.29, 0.24), (x, 0.5, 0.24), 0.04, (0, 0, 1), 0, 0.4), 3.4))
    washes.append((area("fill", (x, 0.25, 0.24), (x * 0.6, -0.6, 0.1), 0.05, (0, 0, 1), 0, 0.4), 3.4))
night = area("night", (-2.4, -1.6, 2.2), (0, 0.1, 0.2), 1.6, (0.45, 0.6, 1.0), 21)
shine = area("screen light", (0, -0.02, MID), (0, -1, MID - 0.35), SCREEN_W, (0.7, 0.8, 1), 0.6, SCREEN_H, 0.3)
haze("room air", (6, 3.4, 3), (0, -1.21, 1.2), 0.035)
dust("mote", 90, (1.2, 0.8, 0.5), (0, -0.55, 0.5), 0.0011, (0.6, 0.7, 1), 0.35)

# ---- the flight: the icon again and again, and the app behind it ----
FAR = Vector((0, 100, 0))
RINGS, GAP = 7, 3.0
rings = []
light_frame = picture(ICON)
for i in range(RINGS):
    bpy.ops.mesh.primitive_plane_add(size=1, location=FAR + Vector((0, i * GAP, 0)), rotation=(math.pi / 2, 0, 0))
    ring = bpy.context.object
    ring.name = f"ring {i}"
    ring.visible_shadow = False
    m = bpy.data.materials.new(ring.name)
    m.use_nodes = True
    n, links = m.node_tree.nodes, m.node_tree.links
    n.clear()
    m.surface_render_method = "BLENDED"
    tex, shine_, clear, both, end, less, times = (n.new("ShaderNode" + k) for k in ("TexImage", "Emission", "BsdfTransparent", "AddShader", "OutputMaterial", "VectorMath", "VectorMath"))
    tex.image = light_frame
    # The icon's dark middle must stay clear, and nothing outside its round corners shines.
    less.operation, times.operation = "SUBTRACT", "SCALE"
    less.inputs[1].default_value = (0.006, 0.006, 0.008)
    links.new(tex.outputs["Color"], less.inputs[0])
    links.new(less.outputs[0], times.inputs[0])
    links.new(tex.outputs["Alpha"], times.inputs["Scale"])
    links.new(times.outputs[0], shine_.inputs["Color"])
    links.new(shine_.outputs[0], both.inputs[0])
    links.new(clear.outputs[0], both.inputs[1])
    links.new(both.outputs[0], end.inputs["Surface"])
    put(m, ring)
    rings.append((ring, shine_))
END = FAR + Vector((0, RINGS * GAP + 3.2, 0))
bpy.ops.mesh.primitive_plane_add(size=1, location=END, rotation=(math.pi / 2, 0, 0))
door = bpy.context.object
door.scale = (4.0, 2.25, 1)
door_m = screen("door", showing, sequence=True)
put(door_m, door)
mirror = material("mirror", (0.004, 0.004, 0.006), 0.16)
box("tunnel floor", (30, 60, 0.02), FAR + Vector((0, 18, -1.16)), mirror, 0)
dust("spark", 420, (3.2, 14, 1.8), FAR + Vector((0, 12, 0.7)), 0.0045, (0.65, 0.6, 1), 2.2, 0.5)

# ---- the app's windows ----
HALL = Vector((100, 0, 0))
W, H = 1.6, 0.9
TINT = [(255, 59, 48), (47, 123, 255), (162, 89, 255), (48, 209, 88)]
panels = []
for i in range(4):
    turn = math.radians(-20 if i % 2 else 20)
    where = HALL + Vector((i * 1.95, 0.9 if i % 2 else 0, 0))
    glow = linear(TINT[i])
    plate = rounded(f"panel {i}", W, H, 0.035, 0.02, screen(f"panel picture {i}", picture(os.path.join(WORK, "screens", f"pane{i + 1}.jpg")), 1.0, 0.12, (W, H)))
    plate.location, plate.rotation_euler[2] = where, turn
    edge = outline(plate, f"panel edge {i}", material(f"panel edge {i}", glow=[mix(c, 1, 0.08) for c in glow], strength=3.2), 0.008)
    ahead = Vector((math.sin(turn), -math.cos(turn), 0))
    edge.location = where + ahead * 0.008
    area("panel back", where - ahead * 0.12, where - ahead * 2 + Vector((0, 0, -0.6)), W, glow, 60, H, 0)
    area("panel pool", where + ahead * 0.05 + Vector((0, 0, -0.43)), where + ahead * 0.4 + Vector((0, 0, -1)), W, glow, 5, 0.05, 0.3)
    panels.append((where, ahead))
box("hall floor", (60, 60, 0.02), HALL + Vector((3.5, 5, -0.6)), material("hall floor", (0.012, 0.012, 0.016), 0.22), 0)
box("hall wall", (30, 0.1, 9), HALL + Vector((3, 3.0, 2.5)), wall, 0)
for i in range(4):
    # Light rising up the back wall behind each window.
    area("rise", HALL + Vector((i * 1.95, 2.7, -0.55)), HALL + Vector((i * 1.95, 3.0, 1.2)), 1.7, linear(TINT[i]), 45, 0.08, 0)
sweep = area("sweep", HALL + Vector((-3, -2, 2.6)), HALL + Vector((0, 0, 0)), 0.35, (0.9, 0.93, 1), 9, 4.0, 0.45)
haze("hall air", (24, 14, 5), HALL + Vector((3.5, 1.5, 1.9)), 0.022)
dust("fleck", 260, (6, 3.5, 0.9), HALL + Vector((3.5, -0.4, 0.3)), 0.003, (0.7, 0.75, 1), 0.8)

# ---- cameras ----
LENS = 35
FULL = SCREEN_W * LENS / 36  # from here the monitor's picture fills the film


def blend(a, b, x):
    return Vector(a).lerp(Vector(b), x)


def desk_path(t):
    face_on, mid = Vector((0, -FULL, MID)), Vector((0, 0, MID))
    if t < T["icon"]:
        x = soft(at(t, 0.2, T["icon"]))
        return blend((-0.13, -0.74, MID - 0.015), (0.62, -1.42, 0.52), x), blend((0.0, 0, MID - 0.02), (0, 0.1, 0.24), x), 0
    if t < T["edge"] - 0.5:
        back = io(at(t, T["pull"], T["pull"] + 2.4))
        round_ = soft(at(t, T["pull"] + 0.6, T["dive"] + 0.4))
        wide = Vector((mix(-0.78, 0.72, round_), mix(-1.28, -1.36, round_) - 0.16 * math.sin(math.pi * round_), mix(0.62, 0.36, round_)))
        here, look = blend(face_on, wide, back), blend(mid, (0, 0.12, 0.225), back)
        into = at(t, T["dive"], T["panes"]) ** 2.6
        return blend(here, (0, -0.2, MID), into), blend(look, mid, min(1, into * 2)), 0
    x = io(at(t, T["edge"] + 0.1, T["edge"] + 3.2))
    return blend((-0.7, -1.3, 0.5), face_on, x), blend((0, 0.1, 0.235), mid, x), 0


def tunnel_path(t):
    start = 5.6
    end = (END - FAR).y - 4.0 * LENS / 36
    ease = at(t, T["fly"], T["inside"])
    # At most four frames pass in a second, and each fades as it comes close (below):
    # faster than that it flickers, which is unsafe for light-sensitive people.
    x = soft(ease)
    y = mix(-start + 0.4 * at(t, T["icon"], T["fly"]), end, x)
    sway = math.sin(math.pi * ease) * (1 - ease)
    here = FAR + Vector((0.16 * sway, y, 0.1 * sway))
    return here, here + Vector((-0.02 * sway, 1, -0.01 * sway)), math.radians(9) * math.sin(2 * math.pi * ease) * (1 - ease)


def hall_path(t):
    def stand(i, x):
        where, ahead = panels[i]
        side = Vector((-ahead.y, ahead.x, 0)) * (-1 if i % 2 else 1)
        return where + ahead * mix(2.28, 2.04, x) + side * mix(-0.34, 0.26, x) + Vector((0, 0, mix(0.16, 0.04, x))), where + Vector((0, 0, -0.13))
    i = min(3, max(0, int((t - T["panes"]) / T["pane"])))
    since = t - T["panes"] - i * T["pane"]
    here, look = stand(i, since / T["pane"])
    if i == 0:
        # In from high above and behind.
        x = out(at(since, -0.1, 1.0))
        here = blend(HALL + Vector((-3.4, -4.6, 2.5)), here, x)
    else:
        x = io(at(since, -0.55, 0.65))
        was, looked = stand(i - 1, since / T["pane"] + 1)
        here, look = blend(was, here, x) + Vector((0, -0.55, 0.12)) * math.sin(math.pi * x), blend(looked, look, x)
    if i < 3:
        x = io(at(since - T["pane"], -0.55, 0.65))
        nxt, look_n = stand(i + 1, since / T["pane"] - 1)
        if x > 0:
            here, look = blend(here, nxt, x) + Vector((0, -0.55, 0.12)) * math.sin(math.pi * x), blend(look, look_n, x)
    x = io(at(t, T["wide"] - 0.5, T["wide"] + 1.2))
    drift = at(t, T["wide"], T["edge"])
    here = blend(here, HALL + Vector((mix(4.0, 2.7, drift), mix(-7.0, -7.9, drift), 1.0)), x)
    look = blend(look, HALL + Vector((2.93, 0.4, 0.05)), x)
    return here, look, 0


desk = camera("desk", LENS, desk_path, lambda p: max(0.2, (Vector((0, 0, MID)) - p).length), 3.2)
tunnel = camera("tunnel", LENS, tunnel_path)
hall = camera("hall", LENS, hall_path)
cuts = [(0, desk), (T["icon"], tunnel), (T["inside"], desk), (T["panes"], hall), (T["edge"], desk)]
for when, (cam, _, _) in cuts:
    marker = scene.timeline_markers.new(cam.name, frame=round(when * FPS) + 1)
    marker.camera = cam
scene.camera = desk[0]

# ---- movement, frame by frame ----
bar_p = bar.node_tree.nodes["Principled BSDF"].inputs
for f in range(FRAMES):
    t = f / FPS
    for (cam, path, focus), near in ((desk, t < T["icon"] + 0.2 or T["inside"] - 0.2 < t < T["panes"] + 0.2 or t > T["edge"] - 0.2), (tunnel, T["icon"] - 0.2 < t < T["inside"] + 0.2), (hall, T["panes"] - 0.2 < t < T["edge"] + 0.2)):
        if not near:
            continue
        here, look, roll = path(t)
        cam.location = here
        turn = (look - here).to_track_quat("-Z", "Y").to_euler()
        turn.rotate_axis("Z", roll)
        cam.rotation_euler = turn
        key(cam, "location", f)
        key(cam, "rotation_euler", f)
        if focus:
            cam.data.dof.focus_distance = focus(here)
            key(cam.data.dof, "focus_distance", f)
    color, level = linear(LIGHTS[f]["c"]), LIGHTS[f]["level"]
    for lamp, power in washes:
        lamp.data.color, lamp.data.energy = [mix(c, 1, 0.05) for c in color], power * level**1.4
        key(lamp.data, "color", f)
        key(lamp.data, "energy", f)
    white = 0.22
    bar_p["Emission Color"].default_value = (*[mix(c, 1, white) for c in color], 1)
    bar_p["Emission Strength"].default_value = 5 * level
    key(bar_p["Emission Color"], "default_value", f)
    key(bar_p["Emission Strength"], "default_value", f)
    # The monitor's own light: grey from the terminal, red when its edge glows.
    asks = t > T["edge"] - 0.2
    shine.data.color = linear((255, 60, 48)) if asks else (0.62, 0.74, 1) if level == 0 else [mix(c, 0.5, 0.3) for c in color]
    shine.data.energy = (2.6 * at(t, T["edge"] + 0.2, T["edge"] + 0.9) * mix(1, 0.08, at(t, T["edge"] + 1.2, T["edge"] + 3)) if asks else 0.9 if level == 0 else 0.4)
    key(shine.data, "color", f)
    key(shine.data, "energy", f)
    if T["icon"] - 0.1 < t < T["inside"] + 0.1:
        lit = at(t, T["icon"], T["icon"] + 0.5)
        flash = lit * mix(2.4, 1.0, out(at(t, T["icon"] + 0.3, T["icon"] + 1.6)))
        eye = tunnel_path(t)[0].y
        for i, (ring, glow) in enumerate(rings):
            near = soft(at(ring.location.y - eye, 0.3, 3.4))
            glow.inputs["Strength"].default_value = near * flash if i == 0 else near * 1.15 * at(t, T["fly"] - 0.3 + i * 0.05, T["fly"] + 0.3 + i * 0.05)
            key(glow.inputs["Strength"], "default_value", f)
            ring.rotation_euler[1] = math.radians(7 * i * at(t, T["fly"], T["inside"]))
            key(ring, "rotation_euler", f)
        p = door_m.node_tree.nodes["Principled BSDF"].inputs["Emission Strength"]
        p.default_value = at(t, T["fly"] + 0.2, T["fly"] + 1.4)
        key(p, "default_value", f)
    if T["panes"] - 0.1 < t < T["edge"] + 0.1:
        # A strip of light that travels along with the camera and wipes over the glass.
        x = ((t - T["panes"]) / T["pane"]) % 1
        i = min(3, int((t - T["panes"]) / T["pane"])) if t > T["panes"] else 0
        sweep.location = panels[i][0] + panels[i][1] * 1.6 + Vector((mix(-2.2, 2.2, x), 0, 1.5))
        turn = (panels[i][0] - sweep.location).to_track_quat("-Z", "Y").to_euler()
        turn.rotate_axis("Z", 0.45)
        sweep.rotation_euler = turn
        key(sweep, "location", f)
        key(sweep, "rotation_euler", f)

# ---- render ----
scene.render.engine = "BLENDER_EEVEE"
r, e = scene.render, scene.eevee
r.resolution_x, r.resolution_y, r.resolution_percentage, r.fps = 1920, 1080, 100, FPS
r.image_settings.file_format, r.image_settings.quality = "JPEG", 96
r.use_motion_blur, r.motion_blur_shutter = True, 0.5
e.motion_blur_steps = 12
e.taa_render_samples = 60
e.use_raytracing = True
e.ray_tracing_options.resolution_scale = "2"
e.use_volumetric_shadows = False
e.volumetric_tile_size, e.volumetric_samples = "4", 96
e.volumetric_start, e.volumetric_end = 0.1, 14
scene.world = scene.world or bpy.data.worlds.new("World")
scene.world.use_nodes = True
scene.world.node_tree.nodes["Background"].inputs[0].default_value = (0.0015, 0.0017, 0.0025, 1)
scene.view_settings.view_transform = "Standard"
os.makedirs(os.path.join(WORK, "room"), exist_ok=True)
frames = range(FRAMES)
if ONLY and "/" in ONLY[0]:
    part, parts = map(int, ONLY[0].split("/"))
    frames = range(FRAMES * part // parts, FRAMES * (part + 1) // parts)
elif ONLY:
    frames = [round(float(s) * FPS) for s in ONLY]
for f in frames:
    scene.frame_set(f + 1)
    r.filepath = os.path.join(WORK, "room", f"f{f:05d}.jpg")
    bpy.ops.render.render(write_still=True)
