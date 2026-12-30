#!/usr/bin/env python3
"""Write a small, made-up Blender file that exercises the .blend reader:

    python scripts/make_test_blend.py testdata/assembly-43.blend

Needs Blender as a Python module (`pip install bpy==4.3.0`, for one). Run it
with several versions of Blender: each saves meshes its own way. The
generated files are committed, so run it with HOME=/ to keep your own out of
them. Blender 4.3 stores it even so: that file had it blanked, and was packed
again by the zstd tool, which leaves out Blender's table of frames.

In a scene whose unit is a centimetre: an L-shaped plate made of concave
polygons, two blocks that share a mesh and differ in an object material, a
smooth cylinder with sharp rims, a child under a scaled and turned parent, an
instanced collection, a hidden object, an excluded collection, a backdrop the
camera does not see, an object with a Mirror modifier, and a second scene.
"""

import math
import sys

import bpy

out = sys.argv[1]
compress = "--plain" not in sys.argv
bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.name = "Main"
scene.unit_settings.system = "METRIC"
scene.unit_settings.scale_length = 0.01


def material(name, rgba, nodes=True, alpha=1.0):
    m = bpy.data.materials.new(name)
    m.diffuse_color = rgba
    m.use_nodes = nodes
    if nodes:
        b = next(n for n in m.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
        b.inputs["Base Color"].default_value = rgba
        b.inputs["Alpha"].default_value = alpha
        m.diffuse_color = (1, 0, 1, 1)  # must not be used
    return m


def mesh(name, verts, faces, smooth=False):
    m = bpy.data.meshes.new(name)
    m.from_pydata(verts, [], faces)
    m.polygons.foreach_set("use_smooth", [smooth] * len(faces))
    m.update()
    return m


def box(name, x, y, z):
    v = [(sx * x / 2, sy * y / 2, sz * z) for sz in (0, 1) for sy in (-1, 1) for sx in (-1, 1)]
    f = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    return mesh(name, v, f)


def add(name, data, coll, loc=(0, 0, 0)):
    o = bpy.data.objects.new(name, data)
    o.location = loc
    coll.objects.link(o)
    return o


def collection(name, parent):
    c = bpy.data.collections.new(name)
    if parent:
        parent.children.link(c)
    return c


red = material("Red", (0.8, 0.1, 0.05, 1))
blue = material("Blue", (0.05, 0.1, 0.8, 1))
glass = material("Glass", (0.2, 0.6, 0.7, 1), alpha=0.25)
flat = material("Viewport", (0.1, 0.5, 0.1, 1), nodes=False)

body = collection("Body", scene.collection)
trim = collection("Trim", body)
spare = collection("Spare", scene.collection)
studio = collection("Studio", scene.collection)

# An L-shaped plate, 10 x 10 x 1 cm: concave hexagons, one per material.
L = [(0, 0), (10, 0), (10, 4), (4, 4), (4, 10), (0, 10)]
v = [(x, y, z) for z in (0, 1) for x, y in L]
f = [tuple(reversed(range(6))), tuple(range(6, 12))] + [(i, (i + 1) % 6, (i + 1) % 6 + 6, i + 6) for i in range(6)]
m = mesh("Plate", v, f)
m.materials.append(red)
m.materials.append(blue)
m.polygons[1].material_index = 1
add("Plate", m, body)

m = box("Block", 2, 2, 2)
m.materials.append(red)
add("Block A", m, body, (2, 2, 1))
b = add("Block B", m, body, (8, 2, 1))
b.material_slots[0].link = "OBJECT"
b.material_slots[0].material = glass
add("Block C", m, body, (2, 8, 1))

# A smooth cylinder whose rims are marked sharp.
N = 24
v = [(math.cos(2 * math.pi * i / N), math.sin(2 * math.pi * i / N), z) for z in (0, 3) for i in range(N)]
f = [tuple(reversed(range(N))), tuple(range(N, 2 * N))] + [(i, (i + 1) % N, (i + 1) % N + N, i + N) for i in range(N)]
m = mesh("Post", v, f, smooth=True)
for e in m.edges:
    a, b_ = e.vertices
    e.use_edge_sharp = (a < N) == (b_ < N)
if hasattr(m, "use_auto_smooth"):
    m.use_auto_smooth = True
    m.auto_smooth_angle = math.pi
m.materials.append(flat)
post = add("Post", m, trim, (5, 2, 1))

# A smooth octagonal prism with no edge marked: those over 50 degrees are
# sharp, by the mesh's Auto Smooth or the modifier that replaced it in 4.1.
N = 8
v = [(math.cos(2 * math.pi * i / N), math.sin(2 * math.pi * i / N), z) for z in (0, 1) for i in range(N)]
f = [tuple(reversed(range(N))), tuple(range(N, 2 * N))] + [(i, (i + 1) % N, (i + 1) % N + N, i + N) for i in range(N)]
m = mesh("Nut", v, f, smooth=True)
nut = add("Nut", m, trim, (8, 6, 0))
if hasattr(m, "use_auto_smooth"):
    m.use_auto_smooth = True
    m.auto_smooth_angle = math.radians(50)
else:
    # Stands in for Blender's own node group of this name.
    g = bpy.data.node_groups.new("Smooth by Angle", "GeometryNodeTree")
    g.interface.new_socket("Mesh", in_out="OUTPUT", socket_type="NodeSocketGeometry")
    g.interface.new_socket("Mesh", in_out="INPUT", socket_type="NodeSocketGeometry")
    angle = g.interface.new_socket("Angle", in_out="INPUT", socket_type="NodeSocketFloat")
    g.links.new(g.nodes.new("NodeGroupInput").outputs[0], g.nodes.new("NodeGroupOutput").inputs[0])
    mod = nut.modifiers.new("Smooth by Angle", "NODES")
    mod.node_group = g
    if hasattr(mod, "properties"):
        getattr(mod.properties.inputs, angle.identifier).value = math.radians(50)
    else:
        mod[angle.identifier] = math.radians(50)

# Turned a quarter about Z and doubled, with a child 1 cm along its own X.
arm = add("Arm", box("Arm", 1, 1, 1), trim, (0, -5, 0))
arm.rotation_euler = (0, 0, math.pi / 2)
arm.scale = (2, 2, 2)
tip = add("Tip", box("Tip", 0.5, 0.5, 0.5), trim, (1, 0, 0))
tip.parent = arm
tip.rotation_mode = "QUATERNION"

# A collection instanced twice; it is in no scene itself.
unit = collection("Screw", None)
unit.instance_offset = (1, 0, 0)
add("Head", box("Head", 1, 1, 0.5), unit, (1, 0, 0))
for i, y in enumerate((-8, -9.5)):
    o = add(f"Screw {i + 1}", None, body, (5, y, 0))
    o.instance_type = "COLLECTION"
    o.instance_collection = unit

hidden = add("Hidden", box("Hidden", 1, 1, 1), body, (0, 12, 0))
hidden.hide_viewport = True
add("Excluded", box("Excluded", 1, 1, 1), spare, (0, 14, 0))
backdrop = add("Backdrop", mesh("Backdrop", [(-500, -500, -1), (500, -500, -1), (500, 500, -1), (-500, 500, -1)], [(0, 1, 2, 3)]), studio)
backdrop.visible_camera = False
half = add("Half", box("Half", 1, 1, 1), body, (9, 9, 0))
half.modifiers.new("Mirror", "MIRROR")
add("Camera", bpy.data.cameras.new("Camera"), studio)

bpy.context.view_layer.layer_collection.children["Spare"].exclude = True

other = bpy.data.scenes.new("Other")
other.collection.objects.link(bpy.data.objects.new("Elsewhere", box("Elsewhere", 1, 1, 1)))

bpy.context.preferences.filepaths.save_version = 0
bpy.ops.wm.save_as_mainfile(filepath=out, compress=compress)
print("saved", out, bpy.app.version_string)
