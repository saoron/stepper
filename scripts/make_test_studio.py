#!/usr/bin/env python3
"""Write testdata/studio.blend: coated glass, the light cards it mirrors, and
a camera, as a product render has them.

    HOME=/ Blender -b --factory-startup -P scripts/make_test_studio.py -- testdata/studio.blend

HOME=/ keeps your own folder's name out of the file, which is committed.
"""

import math
import sys

import bpy

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.unit_settings.scale_length = 0.1
scene.render.resolution_x, scene.render.resolution_y = 1600, 1000


def add(name, data, loc=(0, 0, 0), rot=(0, 0, 0)):
    o = bpy.data.objects.new(name, data)
    o.location, o.rotation_euler = loc, rot
    scene.collection.objects.link(o)
    return o


def disc(name, n, r, z=0.0):
    m = bpy.data.meshes.new(name)
    ring = [(r * math.cos(2 * math.pi * i / n), r * math.sin(2 * math.pi * i / n)) for i in range(n)]
    if z:
        f = [tuple(reversed(range(n))), tuple(range(n, 2 * n))]
        f += [(i, (i + 1) % n, (i + 1) % n + n, i + n) for i in range(n)]
        m.from_pydata([(x, y, 0) for x, y in ring] + [(x, y, z) for x, y in ring], [], f)
    else:
        m.from_pydata([(x, y, 0) for x, y in ring], [], [tuple(range(n))])
    return m


def tree(name):
    m = bpy.data.materials.new(name)
    m.node_tree.nodes.clear()
    return m, m.node_tree, m.node_tree.nodes.new("ShaderNodeOutputMaterial")


glass, t, out = tree("Coated")
angle = t.nodes.new("ShaderNodeLayerWeight")
ramp = t.nodes.new("ShaderNodeValToRGB")
ramp.color_ramp.elements[0].color = (0.4, 0.2, 0.6, 1)
ramp.color_ramp.elements[1].color = (0.2, 0.5, 0.4, 1)
gloss = t.nodes.new("ShaderNodeBsdfAnisotropic")
through = t.nodes.new("ShaderNodeBsdfTransparent")
through.inputs["Color"].default_value = (0.3, 0.25, 0.4, 1)
both = t.nodes.new("ShaderNodeAddShader")
t.links.new(angle.outputs["Facing"], ramp.inputs[0])
t.links.new(ramp.outputs["Color"], gloss.inputs["Color"])
t.links.new(gloss.outputs[0], both.inputs[0])
t.links.new(through.outputs[0], both.inputs[1])
t.links.new(both.outputs[0], out.inputs["Surface"])


def light(name, rgb, strength):
    m, t, out = tree(name)
    e = t.nodes.new("ShaderNodeEmission")
    e.inputs["Color"].default_value = (*rgb, 1)
    e.inputs["Strength"].default_value = strength
    t.links.new(e.outputs[0], out.inputs["Surface"])
    return m


# The names say nothing of germanium: the material is what counts.
pane = disc("Pane", 32, 0.2, 0.03)
pane.materials.append(glass)
add("Pane", pane)
body = disc("Body", 6, 0.4, 0.1)
add("Body", body, (0, 0, -0.2))

cards = [("Round", disc("Round", 48, 0.5), (0, 0, 2), (1, 1, 1)), ("Square", disc("Square", 4, 0.5), (3, 0, 1), (1, 0.5, 0.25))]
for name, m, loc, rgb in cards + [("Unseen", disc("Unseen", 24, 0.5), (0, 3, 0), (1, 1, 1))]:
    m.materials.append(light(name, rgb, 2.0))
    o = add(name, m, loc)
    o.visible_camera = False
    o.visible_glossy = name != "Unseen"
bpy.data.objects["Square"].rotation_euler = (0, 0, math.pi / 4)

cam = bpy.data.cameras.new("Camera")
cam.lens = 50
scene.camera = add("Camera", cam, (0, -4, 0), (math.pi / 2, 0, 0))

bpy.context.preferences.filepaths.save_version = 0
bpy.ops.wm.save_as_mainfile(filepath=sys.argv[-1], compress=True)
