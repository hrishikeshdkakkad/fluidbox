"""FluidBox Cloud scenes. One soft box divides until it fills the set.

  blender -b -P scene.py -- hero   OUT_DIR SHAPES.npz [--portrait] [--frames 0,40,95] [--samples 48]
  blender -b -P scene.py -- swarm  OUT_DIR SHAPES.npz
  Add --no-render --notes FILE.json for label positions and counts, without the pictures.
"""
import json, math, os, sys, zlib
import bmesh
import bpy
import numpy as np
from bpy_extras.object_utils import world_to_camera_view
from mathutils import Matrix, Vector

argv = sys.argv[sys.argv.index("--") + 1:]
WHAT, OUT, NPZ = argv[:3]
def opt(name, default):
    return argv[argv.index(name) + 1] if name in argv else default
PORTRAIT = "--portrait" in argv
SAMPLES = int(opt("--samples", "48"))
SCALE = int(opt("--scale", "100"))
os.makedirs(OUT, exist_ok=True)

S = 1.62                                    # distance between neighbours at rest
LEVELS = 5                                  # per axis: 32 by 32
N = 2 ** LEVELS
LEAD = (17, 22)                             # column and row of the blue one
FRAMES = 96
GAPS = [15, 13, 11, 10, 9, 7, 6, 6, 5, 5]    # frames between one split and the next
STARTS = np.cumsum([3] + GAPS[:-1])
DURS = [19, 17, 15, 13, 12, 11, 11, 11, 11, 11]     # the first divisions are slow enough to see


def srgb(h):
    c = [int(h[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    return tuple(v / 12.92 if v <= .04045 else ((v + .055) / 1.055) ** 2.4 for v in c) + (1,)


YELLOW, BLUE = srgb("#FFC21A"), srgb("#0F1DFF")

bpy.ops.wm.read_factory_settings(use_empty=True)
sc = bpy.context.scene
sc.render.engine = "CYCLES"
prefs = bpy.context.preferences.addons["cycles"].preferences
prefs.compute_device_type = "METAL"
prefs.get_devices()
for d in prefs.devices:
    d.use = d.type != "CPU"
sc.cycles.device = "GPU"
sc.cycles.samples = SAMPLES
sc.cycles.use_denoising = True
sc.cycles.denoiser = "OPENIMAGEDENOISE"
sc.cycles.max_bounces = 24                  # light has to get through many walls of glass
sc.cycles.transmission_bounces = 20
sc.cycles.glossy_bounces = 8
sc.cycles.transparent_max_bounces = 32
sc.cycles.diffuse_bounces = 3
sc.cycles.caustics_reflective = sc.cycles.caustics_refractive = False
sc.render.use_persistent_data = True
sc.render.resolution_x, sc.render.resolution_y = (860, 1240) if PORTRAIT else (1760, 1100)
if WHAT == "swarm":
    sc.render.resolution_x, sc.render.resolution_y = 1600, 860
sc.render.resolution_percentage = SCALE
sc.render.image_settings.file_format = "PNG"
sc.view_settings.view_transform = "Standard"


# The box is a microVM: clear, so you see what runs in it. The core is the harness.
HARNESS = ["claude", "codex", "fx", "pi", "search"]      # the page names them
CORE = ["#0010FF", "#FFFFFF", "#FF2412", "#00A35C", "#FF4DB8"]
SHARE = [.30, .27, .16, .17, .10]


def paint(name, color, **inputs):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    p = m.node_tree.nodes["Principled BSDF"]
    p.inputs["Base Color"].default_value = color
    for k, v in inputs.items():
        p.inputs[k.replace("_", " ")].default_value = v
    return m


# It bends light very little, so the agent inside stays whole. The shine is a coat.
GLASS = paint("microvm", (1, 1, 1, 1), Transmission_Weight=1., Roughness=0., IOR=1.13, Coat_Weight=1., Coat_Roughness=0., Coat_IOR=1.6)
data = np.load(NPZ)
DS = data["ds"]


def rounded(size, radius):
    """A true rounded box, so highlights run clean at any size."""
    bpy.ops.mesh.primitive_cube_add(size=size)
    o = bpy.context.object
    b = o.modifiers.new("round", "BEVEL")
    b.width, b.segments = radius, 10
    bpy.ops.object.modifier_apply(modifier="round")
    bpy.ops.object.shade_smooth()
    m = o.data
    bpy.data.objects.remove(o)
    return m


def case():
    """The microVM: a clear case with thick walls and air inside."""
    out, inner = rounded(1, .13), rounded(1 - 2 * .03, .10)
    bm, b2 = bmesh.new(), bmesh.new()
    b2.from_mesh(inner); bmesh.ops.reverse_faces(b2, faces=b2.faces); b2.to_mesh(inner)
    bm.from_mesh(out); bm.from_mesh(inner); bm.to_mesh(out)
    for f in out.polygons:
        f.use_smooth = True
    out.materials.append(GLASS)
    return out


def parting(i):
    me = bpy.data.meshes.new(f"pair{i}")
    me.from_pydata(data[f"v{i}"].tolist(), [], data[f"f{i}"].tolist())
    me.materials.append(GLASS)
    me.shade_smooth()
    me.normals_split_custom_set_from_vertices(data[f"n{i}"].tolist())
    return me


def step(x, a, b):
    u = np.clip((x - a) / (b - a), 0, 1)
    return u * u * (3 - 2 * u)


PAIR = [parting(i) for i in range(len(DS))]
ONE = case()
CORES = []
for h, c in zip(HARNESS, CORE):
    m = rounded(.56, .11)
    m.materials.append(paint(h, srgb(c), Roughness=.30, Coat_Weight=.35, Coat_Roughness=.05, Emission_Color=srgb(c), Emission_Strength=.13))
    CORES.append(m)


def harness(i, j):
    """The same box always runs the same harness."""
    if (i, j) in FIXED:
        return FIXED[i, j]
    u, k = zlib.crc32(f"{i},{j}".encode()) / 2 ** 32, 0
    while u > SHARE[k] and k < len(SHARE) - 1:
        u -= SHARE[k]; k += 1
    return k


# The set: one endless floor the colour of the boxes, and a very large soft light.
bpy.ops.mesh.primitive_plane_add(size=900)
floor = bpy.context.object
fm = bpy.data.materials.new("floor"); fm.use_nodes = True
fp = fm.node_tree.nodes["Principled BSDF"]
fp.inputs["Base Color"].default_value = srgb("#FFC21A")
fp.inputs["Roughness"].default_value = 1
fp.inputs["Specular IOR Level"].default_value = 0
floor.data.materials.append(fm)
w = bpy.data.worlds.new("w"); sc.world = w; w.use_nodes = True
w.node_tree.nodes["Background"].inputs[0].default_value = (1, .97, .9, 1)
w.node_tree.nodes["Background"].inputs[1].default_value = .62
# Past the end of the floor the camera sees the floor's own lit colour.
wn = w.node_tree
lp, sky, mix = wn.nodes.new("ShaderNodeLightPath"), wn.nodes.new("ShaderNodeBackground"), wn.nodes.new("ShaderNodeMixShader")
sky.inputs[0].default_value = srgb(opt("--floor", "#FFCA1B"))
wn.links.new(lp.outputs["Is Camera Ray"], mix.inputs[0])
wn.links.new(wn.nodes["Background"].outputs[0], mix.inputs[1])
wn.links.new(sky.outputs[0], mix.inputs[2])
wn.links.new(mix.outputs[0], wn.nodes["World Output"].inputs[0])
sun = bpy.data.lights.new("key", "SUN"); sun.energy = 2.35; sun.angle = math.radians(7)
so = bpy.data.objects.new("key", sun); sc.collection.objects.link(so)
so.rotation_euler = (math.radians(50), 0, math.radians(-128))

cam = bpy.data.cameras.new("cam"); co = bpy.data.objects.new("cam", cam)
sc.collection.objects.link(co); sc.camera = co
cam.clip_end = 2000

live = []


def put(me, x, y, z=0., turn=0., sx=1., sz=1.):
    o = bpy.data.objects.new("b", me)
    o.matrix_world = (Matrix.Translation((x, y, z + .5 * sz)) @ Matrix.Rotation(turn, 4, "Z")
                      @ Matrix.Diagonal((sx, sx, sz, 1)))
    sc.collection.objects.link(o)
    live.append(o)
    # Light passes through a case, so what is in it and under it stays bright.
    o.visible_shadow = o.visible_diffuse = me in CORES
    return o


def clear():
    for o in live:
        bpy.data.objects.remove(o)
    live.clear()


def spring(t, dur=11):
    """0 to 1 with a slow start, an overshoot and a settle."""
    u = np.maximum(t, 0) / dur * 2.1
    a, b = 3.0, 5.2
    return 1 - np.exp(-a * u) * (np.cos(b * u) + a / b * np.sin(b * u))


def axis(t, odd):
    """Positions of the 32 columns at frame t, and the gap after each."""
    gaps = np.zeros(N - 1)
    for j in range(N - 1):
        tz = (j + 1 & -(j + 1)).bit_length() - 1
        lvl = LEVELS - 1 - tz
        far = abs(j + 1 - N / 2) / (N / 2)
        gaps[j] = S * float(spring(np.array(t - STARTS[2 * lvl + odd] - 2.2 * far), DURS[2 * lvl + odd]))
    return np.concatenate([[0], np.cumsum(gaps)]), gaps


def groups(gaps):
    """Columns that are still one box, as (first, last)."""
    out, a = [], 0
    for j, g in enumerate(gaps):
        if g > 1e-3:
            out.append((a, j)); a = j + 1
    return out + [(a, N - 1)]


def necks(gr, gaps):
    """Pairs of groups that are still joined; the rest stand alone."""
    out, i = [], 0
    while i < len(gr):
        if i + 1 < len(gr) and gaps[gr[i][1]] < DS[-1] * .985 and first_time(gr[i][1]):
            out.append((i, i + 1)); i += 2
        else:
            out.append((i,)); i += 1
    return out


NOW = 0
ODD = 0
def first_time(j):
    # Past its first crossing a gap only wobbles; it does not join again.
    tz = (j + 1 & -(j + 1)).bit_length() - 1
    far = abs(j + 1 - N / 2) / (N / 2)
    lvl = 2 * (LEVELS - 1 - tz) + ODD
    return NOW - STARTS[lvl] - 2.2 * far < DURS[lvl] * .36


def swell(x, y, frame):
    """The fleet lies like a sheet of rubber: flat while small, rolling once wide."""
    a = float(step(np.array(frame), 58, 95))
    r = math.hypot(x, y)
    crest = 1.5 * math.exp(-(r / 4.5) ** 2)              # the lead rides high enough to find
    return a * crest + a * 1.9 * (1 - math.exp(-(r / 7) ** 2)) * (.5 + .5 * math.sin(x * .27 + y * .16 + 1.2)) ** 1.4


FIXED = {}                                  # boxes with a label get a chosen harness
if WHAT == "hero":
    # The first ones to split off, then some that stay in view once the fleet is wide.
    FIXED = {LEAD: 0, (0, 22): 1, (0, 0): 3, (17, 0): 2, (8, 22): 0, (24, 22): 4, (24, 0): 1, (8, 0): 2,
             (20, 25): 1, (13, 20): 2, (14, 27): 3, (21, 18): 4, (11, 24): 1, (24, 28): 0, (16, 16): 3, (19, 14): 2}
SEEN = {}


def note(frame, spots, counts):
    """Where each labelled box is on screen, and how many of each harness there are."""
    bpy.context.view_layer.update()
    w, h = sc.render.resolution_x, sc.render.resolution_y
    right = co.matrix_world.to_quaternion() @ Vector((1, 0, 0))
    out = []
    for key, (x, y, z, size) in spots.items():
        top = Vector((x, y, z + size))
        a, b = world_to_camera_view(sc, co, top), world_to_camera_view(sc, co, top + right * size)
        out.append([key, round(a.x, 4), round(1 - a.y, 4), round(b.x - a.x, 4)])
    SEEN[frame] = {"at": out, "n": counts}


def rep(gx_, gy_):
    """Which final box a not yet divided one stands for: the lead if it is in there."""
    a = LEAD[0] if gx_[0] <= LEAD[0] <= gx_[1] else gx_[0]
    b = LEAD[1] if gy_[0] <= LEAD[1] <= gy_[1] else gy_[0]
    return a, b


def hero(frame):
    global NOW, ODD
    NOW = frame
    clear()
    X, gx = axis(frame, 0)
    Y, gy = axis(frame, 1)
    X, Y = X - X[LEAD[0]], Y - Y[LEAD[1]]
    GX, GY = groups(gx), groups(gy)
    ODD = 0; NX = necks(GX, gx)
    ODD = 1; NY = necks(GY, gy)
    spots, counts = {}, [0] * len(HARNESS)

    def core(gX, gY, part=1.):
        # A new agent appears inside its own box while that box is still parting.
        i, j = rep(gX, gY)
        x, y = X[gX[0]], Y[gY[0]]
        z = swell(x, y, frame)
        k = harness(i, j)
        size = 1. if (i, j) == LEAD else float(step(np.array(part), .12, .8))
        if size > .01:
            put(CORES[k], x, y, z + .5 - .5 * size, sx=size, sz=size)
            counts[k] += 1
            if (i, j) in FIXED:
                spots[f"{i},{j}"] = (x, y, z, 1.)
        return z

    for px in NX:
        for py in NY:
            if len(px) == 2:                      # joined along x
                a, b = GX[px[0]], GX[px[1]]
                d = gx[a[1]]
                for yi in py:
                    put(PAIR[int(np.argmin(np.abs(DS - d)))], (X[a[1]] + X[b[0]]) / 2, Y[GY[yi][0]])
                    core(a, GY[yi], d); core(b, GY[yi], d)
            elif len(py) == 2:                    # joined along y
                a, b = GY[py[0]], GY[py[1]]
                d = gy[a[1]]
                put(PAIR[int(np.argmin(np.abs(DS - d)))], X[GX[px[0]][0]], (Y[a[1]] + Y[b[0]]) / 2, turn=math.pi / 2)
                core(GX[px[0]], a, d); core(GX[px[0]], b, d)
            else:
                gX, gY = GX[px[0]], GY[py[0]]
                # A quiver after each split, passing outward from the lead.
                r = math.hypot(X[gX[0]], Y[gY[0]])
                q = sum(math.exp(-max(frame - s - 4 - r * .12, 0) / 4) * math.sin(max(frame - s - 4 - r * .12, 0) * .9)
                        for s in STARTS if frame > s) * .06
                z = core(gX, gY)
                put(ONE, X[gX[0]], Y[gY[0]], z, sx=1 - q / 2, sz=1 + q)
    p = frame / (FRAMES - 1)
    e = p * p * (3 - 2 * p)
    near, far = (7.4, 21.0) if not PORTRAIT else (8.6, 25.0)
    if PORTRAIT:
        camera(near * (far / near) ** e, 24 - 1 * e, 28 + 6 * e, shift=(0, .34 + .06 * e ** 2.6), lens=42, stop=.45 - .2 * e)
    else:
        camera(near * (far / near) ** e, 24 - 4 * e, 28 + 6 * e, shift=(-.08 + .03 * e, .16 + .15 * e ** 2.6), lens=50, stop=.45 - .22 * e)
    note(frame, spots, counts)


def camera(dist, pitch, yaw, at=(0, 0, .45), shift=(0, 0), lens=40, stop=0):
    """stop opens the lens: the lead is in focus, the distance falls away."""
    cam.dof.use_dof = stop > 0
    cam.dof.focus_distance, cam.dof.aperture_fstop = dist, stop or 1
    p, y = math.radians(pitch), math.radians(yaw)
    at = Vector(at)
    co.location = at + dist * Vector((math.cos(p) * math.sin(y), -math.cos(p) * math.cos(y), math.sin(p)))
    co.rotation_euler = (at - co.location).to_track_quat("-Z", "Y").to_euler()
    cam.lens = lens
    cam.sensor_fit = "HORIZONTAL"
    cam.shift_x, cam.shift_y = shift


SWARM = 48
CELLS = 45                                  # boxes from the lead to the rim
FIELD = [(i, j) for i in range(-CELLS, CELLS + 1) for j in range(-CELLS, CELLS + 1)
         if (i or j) and math.hypot(i, j) <= CELLS]
if WHAT == "swarm":
    FIXED = {(0, 0): 0, (1, 0): 1, (-1, 0): 2, (0, -1): 3, (0, 1): 4, (2, -2): 0, (-2, -1): 1, (3, 1): 3, (-2, 2): 0,
             (5, -4): 2, (-6, -3): 3, (-3, 6): 1, (7, 5): 4,
             (15, -10): 1, (-16, -4): 4, (-9, 17): 2, (12, 14): 3, (-24, 14): 0, (4, -22): 2, (28, 8): 1, (-10, -20): 3}


def crowd(me, quads, name):
    # One quad per box, and Blender puts a box on each quad at the quad's size.
    if not quads:
        return
    verts, faces = [], []
    for x, y, z, size in quads:
        h, k = size / 2, len(verts)
        verts += [(x - h, y - h, z), (x + h, y - h, z), (x + h, y + h, z), (x - h, y + h, z)]
        faces.append((k, k + 1, k + 2, k + 3))
    grid = bpy.data.meshes.new(name)
    grid.from_pydata(verts, [], faces)
    host = bpy.data.objects.new(name, grid)
    host.instance_type = "FACES"
    host.use_instance_faces_scale = True
    host.show_instancer_for_render = False
    one = bpy.data.objects.new("b", me)
    one.parent = host
    one.visible_shadow = one.visible_diffuse = me in CORES
    for o in (host, one):
        sc.collection.objects.link(o); live.append(o)


def swarm(frame):
    """One microVM becomes thousands. The page plays it forward, then back to one."""
    clear()
    t = frame / (SWARM - 1)
    rim = -1.5 + (CELLS * S + 9) * t ** 1.9
    ripple = float(step(np.array(t), .35, 1)) * 2.1
    shells, cores = [], [[] for _ in HARNESS]
    spots = {"0,0": (0, 0, 0, 1.)}
    for i, j in FIELD:
        x, y = i * S, j * S
        r = math.hypot(x, y)
        u = (rim - r) / 5
        if u <= .02:
            continue
        size = float(spring(np.array(u * 11)))   # each one springs open as the rim passes
        z = ripple * (.5 + .5 * math.sin(r * .30 - t * 5)) * (1 - math.exp(-(r / 9) ** 2))
        box = (x, y, z + size / 2, size)
        shells.append(box); cores[harness(i, j)].append(box)
        if (i, j) in FIXED:
            spots[f"{i},{j}"] = (x, y, z, size)
    crowd(ONE, shells, "microvms")
    for k, q in enumerate(cores):
        crowd(CORES[k], q, HARNESS[k])
    lift, big = ripple * 1.1 + .5 * t, 1 + 2.4 * t      # keep the lead findable from far away
    put(ONE, 0, 0, lift, sx=big, sz=big); put(CORES[0], 0, 0, lift, sx=big * (1 + .4 * t), sz=big * (1 + .4 * t))
    spots["0,0"] = (0, 0, lift, big)
    e = t * t * (3 - 2 * t)
    camera(6.4 * (128 / 6.4) ** (e ** .8), 24 + 10 * e, 24 + 20 * e, shift=(0, .03 - .01 * e), lens=42, stop=.5 - .1 * e)
    note(frame, spots, [len(q) + (k == 0) for k, q in enumerate(cores)])


def shoot(name):
    sc.render.filepath = os.path.join(OUT, name)
    bpy.ops.render.render(write_still=True)


total = {"hero": FRAMES, "swarm": SWARM}.get(WHAT, 1)
want = opt("--frames", None)
want = [int(x) for x in want.split(",")] if want else range(total)
for n in want:
    if WHAT == "hero": hero(n)
    elif WHAT == "swarm": swarm(n)
    if "--no-render" not in argv: shoot(f"f{n:03d}.png")
if "--notes" in argv:
    with open(opt("--notes", ""), "w") as f:
        json.dump({"harness": {k: HARNESS[v] for k, v in ((f"{i},{j}", h) for (i, j), h in FIXED.items())},
                   "lead": "0,0" if WHAT == "swarm" else f"{LEAD[0]},{LEAD[1]}",
                   "frames": [SEEN[n] for n in want]}, f, separators=(",", ":"))
