# Confluence art: the studio every picture is shot in.
#
# One stage, one camera, one set of lights and one set of materials, plus the
# small modelling kit the objects are built from. Everything is procedural: no
# downloaded meshes, textures or HDRIs, so the pictures are the project's own.
# Runs inside Blender's Python (written for Blender 5.2); see render.py.
import math
import random

import bmesh
import bpy
from mathutils import Euler, Matrix, Vector

TAU = math.tau
BRASS = 0xF3BF3D


def rgb(c):
    """0xRRGGBB (or an RGB tuple, passed through) as linear RGB."""
    if isinstance(c, tuple):
        return c[:3]
    out = []
    for s in (16, 8, 0):
        v = ((c >> s) & 255) / 255
        out.append(v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4)
    return tuple(out)


def mix(a, b, t):
    a, b = rgb(a), rgb(b)
    return tuple(x + (y - x) * t for x, y in zip(a, b))


def vivid(c, k=0.9):
    """The jewel in a pastel: the accent's hue with `k` of its white taken out,
    as bright as it was."""
    c = rgb(c)
    if max(c) - min(c) < 0.03:
        return c
    out = [v - k * min(c) for v in c]
    hi, mid, lo = sorted(range(3), key=lambda i: -out[i])
    if lo == 2:
        # Bright orange and lime both drift to yellow on film: start further off.
        out[mid] *= 0.4 + 0.6 * out[mid] / out[hi]
    return tuple(v * max(c) / out[hi] for v in out)


# --- Placement ---------------------------------------------------------------

_stack = [Matrix.Identity(4)]
_nofit = [False]


def xf(loc=(0, 0, 0), rot=(0, 0, 0), scale=1.0):
    s = scale if isinstance(scale, (tuple, list)) else (scale,) * 3
    return Matrix.LocRotScale(Vector(loc), Euler([math.radians(a) for a in rot]), Vector(s))


class at:
    """`with at(loc, rot, scale):` places everything made inside it."""

    def __init__(self, loc=(0, 0, 0), rot=(0, 0, 0), scale=1.0):
        self.m = xf(loc, rot, scale)

    def __enter__(self):
        _stack.append(_stack[-1] @ self.m)

    def __exit__(self, *_):
        _stack.pop()


class unframed:
    """What is made inside does not count when the camera frames the object
    (beams that leave the picture, cables, debris)."""

    def __enter__(self):
        _nofit.append(True)

    def __exit__(self, *_):
        _nofit.pop()


def _place(ob, mat, loc, rot, scale=1.0):
    bpy.context.scene.collection.objects.link(ob)
    ob.matrix_world = _stack[-1] @ xf(loc, rot, scale)
    if mat is not None:
        ob.data.materials.append(mat)
    ob["nofit"] = _nofit[-1]
    return ob


def _finish(bm, mat, loc, rot, bevel=0.0, seg=3, sharp=38, scale=1.0):
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    if bevel > 0:
        edges = [e for e in bm.edges if len(e.link_faces) == 2 and e.calc_face_angle(0) > math.radians(28)]
        bmesh.ops.bevel(bm, geom=edges, offset=bevel, segments=seg, profile=0.5, affect="EDGES", clamp_overlap=True)
    me = bpy.data.meshes.new("m")
    bm.to_mesh(me)
    bm.free()
    me.shade_smooth()
    me.set_sharp_from_angle(angle=math.radians(sharp))
    ob = _place(bpy.data.objects.new("o", me), mat, loc, rot, scale)
    m = ob.modifiers.new("wn", "WEIGHTED_NORMAL")
    m.keep_sharp = True
    return ob


# --- Shapes ------------------------------------------------------------------


def box(size, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), bevel=0.03, seg=3):
    bm = bmesh.new()
    bmesh.ops.create_cube(bm, size=1.0)
    bmesh.ops.scale(bm, vec=Vector(size), verts=bm.verts)
    return _finish(bm, mat, loc, rot, min(bevel, min(size) * 0.49), seg)


def cyl(r, h, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), bevel=0.015, r2=None, n=64, seg=3):
    """A cylinder (or cone, with a top radius `r2`), centred, along local z."""
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, segments=n, radius1=r, radius2=r if r2 is None else r2, depth=h)
    return _finish(bm, mat, loc, rot, min(bevel, h * 0.45), seg, sharp=30)


def sphere(r, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), scale=1.0, n=48):
    bm = bmesh.new()
    bmesh.ops.create_uvsphere(bm, u_segments=n, v_segments=n // 2, radius=r)
    return _finish(bm, mat, loc, rot, sharp=180, scale=scale)


def grid_mesh(f, nu, nv, close_u=False, close_v=False):
    """A quad mesh from f(i, j) -> point."""
    bm = bmesh.new()
    vs = [[bm.verts.new(f(i, j)) for j in range(nv)] for i in range(nu)]
    for i in range(nu if close_u else nu - 1):
        for j in range(nv if close_v else nv - 1):
            a, b = vs[i][j], vs[(i + 1) % nu][j]
            c, d = vs[(i + 1) % nu][(j + 1) % nv], vs[i][(j + 1) % nv]
            bm.faces.new((a, b, c, d))
    return bm


def torus(R, r, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), arc=(0, 360), n=128, m=20, flat=1.0):
    """A ring; `arc` in degrees makes a round-capped part of one."""
    full = arc[1] - arc[0] >= 360
    pts = [
        (R * math.cos(math.radians(a)), R * math.sin(math.radians(a)), 0)
        for a in (arc[0] + (arc[1] - arc[0]) * i / (n if full else n - 1) for i in range(n))
    ]
    if not full:
        return tube(pts, r, mat, loc, rot)

    def f(i, j):
        a, b = TAU * i / n, TAU * j / m
        q = R + r * math.cos(b)
        return (q * math.cos(a), q * math.sin(a), r * flat * math.sin(b))

    return _finish(grid_mesh(f, n, m, True, True), mat, loc, rot, sharp=180)


def lathe(profile, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), n=96, sharp=38, scale=1.0):
    """Turns [(r, z), ...] about local z. r = 0 closes an end."""
    bm = grid_mesh(
        lambda i, j: (
            profile[j][0] * math.cos(TAU * i / n),
            profile[j][0] * math.sin(TAU * i / n),
            profile[j][1],
        ),
        n,
        len(profile),
        True,
    )
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-5)
    return _finish(bm, mat, loc, rot, sharp=sharp, scale=scale)


def smooth(points, k=8, closed=False):
    """Catmull-Rom through `points`, k steps per span."""
    P = [Vector(p) for p in points]
    n = len(P)
    out = []
    for i in range(n if closed else n - 1):
        g = lambda q: P[q % n] if closed else P[max(0, min(n - 1, q))]
        p0, p1, p2, p3 = g(i - 1), g(i), g(i + 1), g(i + 2)
        for s in range(k):
            t = s / k
            out.append(
                0.5 * (2 * p1 + (p2 - p0) * t + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t**2 + (3 * p1 - p0 - 3 * p2 + p3) * t**3)
            )
    if not closed:
        out.append(P[-1])
    return out


def prism(poly, h, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), bevel=0.03, seg=3):
    """A polygon in local xy, extruded by h about z = 0."""
    bm = bmesh.new()
    vs = [bm.verts.new((x, y, -h / 2)) for x, y in poly]
    face = bm.faces.new(vs)
    ext = bmesh.ops.extrude_face_region(bm, geom=[face])
    bmesh.ops.translate(bm, vec=(0, 0, h), verts=[v for v in ext["geom"] if isinstance(v, bmesh.types.BMVert)])
    return _finish(bm, mat, loc, rot, bevel, seg)


def ngon(n, r, turn=0.0):
    return [(r * math.cos(TAU * i / n + math.radians(turn)), r * math.sin(TAU * i / n + math.radians(turn))) for i in range(n)]


def rrect(w, h, r, k=8):
    """A rounded rectangle as a polygon."""
    out = []
    for cx, cy, a0 in ((w / 2 - r, h / 2 - r, 0), (r - w / 2, h / 2 - r, 90), (r - w / 2, r - h / 2, 180), (w / 2 - r, r - h / 2, 270)):
        for i in range(k + 1):
            a = math.radians(a0 + 90 * i / k)
            out.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return out


def plate(poly, holes, h, loc=(0, 0, 0), mat=None, rot=(0, 0, 0), bevel=0.02, res=3):
    """A flat plate with holes, through a filled 2D curve."""
    cu = bpy.data.curves.new("p", "CURVE")
    cu.dimensions = "2D"
    cu.fill_mode = "BOTH"
    cu.extrude = max(h / 2 - bevel, 1e-4)
    cu.bevel_depth = bevel
    cu.bevel_resolution = res
    cu.offset = -bevel
    for ring in [poly] + list(holes):
        sp = cu.splines.new("POLY")
        sp.points.add(len(ring) - 1)
        for p, (x, y) in zip(sp.points, ring):
            p.co = (x, y, 0, 1)
        sp.use_cyclic_u = True
    return _place(bpy.data.objects.new("o", cu), mat, loc, rot)


def tube(points, r, mat=None, loc=(0, 0, 0), rot=(0, 0, 0), closed=False, radii=None, res=6, caps=True):
    """A round tube along `points`; `radii` scales it point by point."""
    cu = bpy.data.curves.new("t", "CURVE")
    cu.dimensions = "3D"
    cu.bevel_depth = r
    cu.bevel_resolution = res
    cu.use_fill_caps = caps
    sp = cu.splines.new("POLY")
    sp.points.add(len(points) - 1)
    for i, (p, q) in enumerate(zip(sp.points, points)):
        p.co = (*q, 1)
        p.radius = radii[i] if radii else 1.0
    sp.use_cyclic_u = closed
    sp.use_smooth = True
    ob = _place(bpy.data.objects.new("o", cu), mat, loc, rot)
    if caps and not closed and radii is None:
        for q in (points[0], points[-1]):
            with at(loc, rot):
                sphere(r, q, mat, n=20)
    return ob


def rod(a, b, r, mat=None, n=24, r2=None, bevel=0.0):
    """A straight cylinder from a to b."""
    a, b = Vector(a), Vector(b)
    d = b - a
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, segments=n, radius1=r, radius2=r if r2 is None else r2, depth=d.length)
    bm.transform(Matrix.Translation((a + b) / 2) @ d.to_track_quat("Z", "Y").to_matrix().to_4x4())
    return _finish(bm, mat, (0, 0, 0), (0, 0, 0), bevel, 2, sharp=40)


def beam(a, b, w, mat, bevel=0.012):
    """A square bar from a to b."""
    a, b = Vector(a), Vector(b)
    d = b - a
    bm = bmesh.new()
    bmesh.ops.create_cube(bm, size=1.0)
    bmesh.ops.scale(bm, vec=(w, w, d.length), verts=bm.verts)
    bm.transform(Matrix.Translation((a + b) / 2) @ d.to_track_quat("Z", "Y").to_matrix().to_4x4())
    return _finish(bm, mat, (0, 0, 0), (0, 0, 0), bevel, 2)


def cut(ob, cutter):
    """Cuts `cutter` out of `ob` (and hides the cutter)."""
    m = ob.modifiers.new("cut", "BOOLEAN")
    m.operation = "DIFFERENCE"
    m.solver = "EXACT"
    m.object = cutter
    cutter.hide_render = True
    cutter["nofit"] = True
    return ob


def soften(ob, w=0.02, seg=3):
    """A bevel after the cuts."""
    m = ob.modifiers.new("bev", "BEVEL")
    m.width = w
    m.segments = seg
    m.limit_method = "ANGLE"
    m.angle_limit = math.radians(40)
    m.harden_normals = True
    return ob


# --- Materials ---------------------------------------------------------------


def _mat():
    m = bpy.data.materials.new("mat")
    if m.node_tree is None:
        m.use_nodes = True
    return m, m.node_tree, m.node_tree.nodes["Principled BSDF"]


def _set(b, **kw):
    for k, v in kw.items():
        b.inputs[k.replace("_", " ")].default_value = (*v, 1) if isinstance(v, tuple) else v


def metal(color=0x2A2D34, rough=0.32, grain=0.045, aniso=0.0, coat=0.0, scale=14.0, stretch=(1, 1, 1)):
    """Machined metal: a little uneven in roughness, so highlights break up."""
    m, t, b = _mat()
    _set(b, Base_Color=rgb(color), Metallic=1.0, Roughness=rough, Anisotropic=aniso, Coat_Weight=coat, Coat_Roughness=0.08)
    co = t.nodes.new("ShaderNodeTexCoord")
    mp = t.nodes.new("ShaderNodeMapping")
    mp.inputs["Scale"].default_value = stretch
    no = t.nodes.new("ShaderNodeTexNoise")
    no.inputs["Scale"].default_value = scale
    no.inputs["Detail"].default_value = 8
    no.inputs["Roughness"].default_value = 0.65
    mr = t.nodes.new("ShaderNodeMapRange")
    mr.inputs["From Min"].default_value, mr.inputs["From Max"].default_value = 0.3, 0.7
    mr.inputs["To Min"].default_value, mr.inputs["To Max"].default_value = max(0.05, rough - grain), rough + grain
    t.links.new(co.outputs["Object"], mp.inputs["Vector"])
    t.links.new(mp.outputs[0], no.inputs["Vector"])
    t.links.new(no.outputs[0], mr.inputs["Value"])
    t.links.new(mr.outputs[0], b.inputs["Roughness"])
    return m


def dark():
    return metal(0x6B7382, 0.33, coat=0.3)


def black():
    return metal(0x343841, 0.36, coat=0.4)


def steel():
    return metal(0xB4BDCC, 0.24)


def chrome():
    return metal(0xD5DBE6, 0.1, 0.04)


def brass():
    return metal(0xF0B43C, 0.22, 0.08)


def brushed(color=0x59606D, rough=0.3):
    return metal(color, rough, 0.16, scale=6, stretch=(1, 40, 40))


def paint(color, rough=0.35, coat=0.8):
    m, _, b = _mat()
    _set(b, Base_Color=rgb(color), Roughness=rough, Coat_Weight=coat, Coat_Roughness=0.05)
    return m


def rubber(color=0x0D0E11):
    m, _, b = _mat()
    _set(b, Base_Color=rgb(color), Roughness=0.62)
    return m


def glass(color=0xFFFFFF, rough=0.02, ior=1.46, film=0.0, glow=0.0, solid=1.0):
    """Tinted glass; `film` nanometres of oil-slick, `glow` its own light."""
    m, _, b = _mat()
    c = rgb(color)
    _set(b, Base_Color=c, Roughness=rough, IOR=ior, Transmission_Weight=solid)
    if film:
        _set(b, Thin_Film_Thickness=film, Thin_Film_IOR=1.7)
    if glow:
        _set(b, Emission_Color=c, Emission_Strength=glow)
    return m


def _glow(t, b, color, strength):
    """Wires `strength` so that an emitter keeps its colour and its shape on
    camera (deeper toward its edges) while it lights its surroundings fully."""
    lp = t.nodes.new("ShaderNodeLightPath")
    lw = t.nodes.new("ShaderNodeLayerWeight")
    lw.inputs[0].default_value = 0.5
    face = t.nodes.new("ShaderNodeMapRange")
    face.inputs["To Min"].default_value, face.inputs["To Max"].default_value = 0.5, 0.09
    see = t.nodes.new("ShaderNodeMix")
    see.data_type = "FLOAT"
    see.inputs["A"].default_value = 1.0
    st = t.nodes.new("ShaderNodeMath")
    st.operation = "MULTIPLY"
    st.inputs[1].default_value = strength
    t.links.new(lw.outputs["Facing"], face.inputs["Value"])
    t.links.new(lp.outputs["Is Camera Ray"], see.inputs["Factor"])
    t.links.new(face.outputs[0], see.inputs["B"])
    t.links.new(see.outputs[0], st.inputs[0])
    t.links.new(st.outputs[0], b.inputs["Emission Strength"])
    if color is not None:
        _set(b, Emission_Color=color)


def gem(color, glow=0.0, rough=0.0, ior=1.5, deep=0.93):
    """Jewel glass: clear, crisp and strongly coloured."""
    m, _, b = _mat()
    c = tuple(max(0.02, v) for v in vivid(color, deep))
    c = tuple(v / max(c) for v in c)
    _set(b, Base_Color=c, Roughness=rough, IOR=ior, Transmission_Weight=1.0, Coat_Weight=0.6, Coat_Roughness=0.0)
    if glow:
        _set(b, Emission_Color=c, Emission_Strength=glow)
    return m


def smoked(tint=0x8A93A6):
    """Smoked glass: near black, but it lets the light behind it through."""
    m, _, b = _mat()
    _set(b, Base_Color=rgb(tint), Roughness=0.0, IOR=1.5, Transmission_Weight=1.0, Coat_Weight=1.0, Coat_Roughness=0.0)
    return m


def neon(points, r, color, strength=9.0, core=0.4, **kw):
    """A tube of coloured glass with a wire of light in it."""
    tube(points, r * core, emit(color, strength), **kw)
    tube(points, r, gem(color), **kw)


def neon_rod(a, b, r, color, strength=9.0, core=0.4):
    rod(a, b, r * core, emit(color, strength))
    rod(a, b, r, gem(color))


def neon_ring(R, r, color, strength=9.0, core=0.4, **kw):
    torus(R, r * core, mat=emit(color, strength), **kw)
    torus(R, r, mat=gem(color), **kw)


def emit(color, strength=5.0):
    m, t, b = _mat()
    _set(b, Base_Color=(0.0, 0.0, 0.0), Roughness=0.3)
    _glow(t, b, vivid(color), strength)
    return m


def ramp_emit(stops, strength=5.0, axis=2, lo=0.0, hi=1.0):
    """Light whose colour runs along a world axis: [(0..1, colour), ...]."""
    m, t, b = _mat()
    _set(b, Base_Color=(0.0, 0.0, 0.0), Roughness=0.3)
    _glow(t, b, None, strength)
    ge = t.nodes.new("ShaderNodeNewGeometry")
    sx = t.nodes.new("ShaderNodeSeparateXYZ")
    mr = t.nodes.new("ShaderNodeMapRange")
    mr.inputs["From Min"].default_value, mr.inputs["From Max"].default_value = lo, hi
    cr = t.nodes.new("ShaderNodeValToRGB")
    els = cr.color_ramp.elements
    while len(els) < len(stops):
        els.new(0.5)
    for e, (p, c) in zip(els, stops):
        e.position, e.color = p, (*vivid(c), 1)
    t.links.new(ge.outputs["Position"], sx.inputs[0])
    t.links.new(sx.outputs[axis], mr.inputs["Value"])
    t.links.new(mr.outputs[0], cr.inputs[0])
    t.links.new(cr.outputs[0], b.inputs["Emission Color"])
    return m


def ghost(color, strength=2.0, alpha=0.3, rim=0.0, lines=0.0):
    """See-through light: an even `alpha`, more of it at grazing angles
    (`rim`), and `lines` scan lines per unit of height (a hologram)."""
    m = bpy.data.materials.new("ghost")
    if m.node_tree is None:
        m.use_nodes = True
    t = m.node_tree
    t.nodes.clear()
    out = t.nodes.new("ShaderNodeOutputMaterial")
    mx = t.nodes.new("ShaderNodeMixShader")
    tr = t.nodes.new("ShaderNodeBsdfTransparent")
    em = t.nodes.new("ShaderNodeEmission")
    em.inputs[0].default_value = (*vivid(color), 1)
    em.inputs[1].default_value = strength
    lw = t.nodes.new("ShaderNodeLayerWeight")
    lw.inputs[0].default_value = 0.35
    ma = t.nodes.new("ShaderNodeMath")
    ma.operation = "MULTIPLY_ADD"
    ma.inputs[1].default_value, ma.inputs[2].default_value = rim, alpha
    t.links.new(lw.outputs["Facing"], ma.inputs[0])
    last = ma
    if lines:
        ge = t.nodes.new("ShaderNodeNewGeometry")
        sx = t.nodes.new("ShaderNodeSeparateXYZ")
        w = t.nodes.new("ShaderNodeMath")
        w.operation = "MULTIPLY"
        w.inputs[1].default_value = lines * TAU
        s = t.nodes.new("ShaderNodeMath")
        s.operation = "SINE"
        mr = t.nodes.new("ShaderNodeMapRange")
        mr.inputs["From Min"].default_value, mr.inputs["To Min"].default_value = -1, 0.35
        p = t.nodes.new("ShaderNodeMath")
        p.operation = "MULTIPLY"
        t.links.new(ge.outputs["Position"], sx.inputs[0])
        t.links.new(sx.outputs[2], w.inputs[0])
        t.links.new(w.outputs[0], s.inputs[0])
        t.links.new(s.outputs[0], mr.inputs["Value"])
        t.links.new(mr.outputs[0], p.inputs[0])
        t.links.new(ma.outputs[0], p.inputs[1])
        last = p
    t.links.new(last.outputs[0], mx.inputs[0])
    t.links.new(tr.outputs[0], mx.inputs[1])
    t.links.new(em.outputs[0], mx.inputs[2])
    t.links.new(mx.outputs[0], out.inputs[0])
    return m


def lava(color, scale=3.0, width=0.05, strength=14.0, base=0x1D1E23, hot=None, seed=0.0, fade=None):
    """Dark metal split by glowing cracks. `fade` = (centre, radius) keeps the
    cracks near a world point."""
    m, t, b = _mat()
    _set(b, Base_Color=rgb(base), Metallic=0.9, Roughness=0.42, Emission_Color=vivid(color))
    ge = t.nodes.new("ShaderNodeNewGeometry")
    no = t.nodes.new("ShaderNodeTexNoise")
    no.inputs["Scale"].default_value = 4
    va = t.nodes.new("ShaderNodeVectorMath")
    va.operation = "MULTIPLY_ADD"
    va.inputs[1].default_value = (0.25,) * 3
    vo = t.nodes.new("ShaderNodeTexVoronoi")
    vo.feature = "DISTANCE_TO_EDGE"
    vo.inputs["Scale"].default_value = scale
    ad = t.nodes.new("ShaderNodeVectorMath")
    ad.inputs[1].default_value = (seed, seed * 1.7, seed * 0.6)
    mr = t.nodes.new("ShaderNodeMapRange")
    mr.interpolation_type = "SMOOTHSTEP"
    mr.inputs["From Min"].default_value, mr.inputs["From Max"].default_value = 0.0, width
    mr.inputs["To Min"].default_value, mr.inputs["To Max"].default_value = strength, 0.0
    t.links.new(ge.outputs["Position"], ad.inputs[0])
    t.links.new(ad.outputs[0], no.inputs["Vector"])
    t.links.new(no.outputs["Color"], va.inputs[0])
    t.links.new(ad.outputs[0], va.inputs[2])
    t.links.new(va.outputs[0], vo.inputs["Vector"])
    t.links.new(vo.outputs["Distance"], mr.inputs["Value"])
    last = mr.outputs[0]
    if fade:
        d = t.nodes.new("ShaderNodeVectorMath")
        d.operation = "DISTANCE"
        d.inputs[1].default_value = fade[0]
        f = t.nodes.new("ShaderNodeMapRange")
        f.interpolation_type = "SMOOTHSTEP"
        f.inputs["From Min"].default_value, f.inputs["From Max"].default_value = fade[1] * 0.25, fade[1]
        f.inputs["To Min"].default_value, f.inputs["To Max"].default_value = 1.0, 0.0
        q = t.nodes.new("ShaderNodeMath")
        q.operation = "MULTIPLY"
        t.links.new(ge.outputs["Position"], d.inputs[0])
        t.links.new(d.outputs["Value"], f.inputs["Value"])
        t.links.new(last, q.inputs[0])
        t.links.new(f.outputs[0], q.inputs[1])
        last = q.outputs[0]
    t.links.new(last, b.inputs["Emission Strength"])
    return m


# --- Parts used by more than one object --------------------------------------


def knob(r, h, loc=(0, 0, 0), rot=(0, 0, 0), light=None, cap=None, turn=40, body=None, ridges=28):
    """A knurled knob standing on local z, with a pointer that may glow."""
    body = body or black()
    cap = cap or steel()
    with at(loc, rot):

        def f(i, j):
            a = TAU * i / (ridges * 6)
            q, z = [(1.0, 0), (1.0, 0.7), (0.93, 0.92), (0.86, 1.0), (0, 1.0)][j]
            g = 1 - 0.05 * (0.5 + 0.5 * math.cos(a * ridges)) * (1 if j < 3 else 0)
            return (r * q * g * math.cos(a), r * q * g * math.sin(a), h * z)

        bm = grid_mesh(f, ridges * 6, 5, True)
        bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-6)
        _finish(bm, body, (0, 0, 0), (0, 0, 0), sharp=30)
        cyl(r * 0.8, h * 0.06, (0, 0, h * 1.02), cap, bevel=h * 0.02)
        with at(rot=(0, 0, turn)):
            box((r * 0.16, r * 0.62, h * 0.08), (0, r * 0.45, h * 1.06), light or emit(BRASS, 4), bevel=0.008)


def screw(r, loc, rot=(0, 0, 0), mat=None):
    with at(loc, rot):
        cyl(r, r * 0.5, (0, 0, 0), mat or steel(), bevel=r * 0.15, n=32)
        cyl(r * 0.5, r * 0.1, (0, 0, r * 0.26), black(), n=6, bevel=0)


def speaker(r, loc=(0, 0, 0), rot=(0, 0, 0), light=None, ring=None, cone=None):
    """A loudspeaker cone facing local z."""
    with at(loc, rot):
        torus(r, r * 0.09, (0, 0, 0), ring or brass(), m=16)
        torus(r * 0.82, r * 0.11, (0, 0, -r * 0.01), rubber(0x15171B))
        lathe([(r * 0.8, -r * 0.03), (r * 0.55, -r * 0.2), (r * 0.3, -r * 0.34), (0, -r * 0.34)], mat=cone or metal(0x30343D, 0.42, coat=0.3))
        cap = lathe(
            [(r * 0.32, -r * 0.32), (r * 0.3, -r * 0.18), (r * 0.2, -r * 0.08), (r * 0.1, -r * 0.045), (0, -r * 0.035)],
            mat=light or steel(),
            sharp=80,
        )
    return cap


# --- The stage ---------------------------------------------------------------


def reset():
    """An empty file, with the settings every picture is rendered with."""
    bpy.ops.wm.read_factory_settings(use_empty=True)
    _stack[:] = [Matrix.Identity(4)]
    _nofit[:] = [False]
    random.seed(7)


def _area(loc, aim, size, color, power, size_y=None, spread=180):
    li = bpy.data.lights.new("l", "AREA")
    li.size = size
    if size_y:
        li.shape = "RECTANGLE"
        li.size_y = size_y
    li.color = rgb(color)
    li.energy = power
    li.spread = math.radians(spread)
    ob = bpy.data.objects.new("l", li)
    ob.location = loc
    ob.rotation_euler = (Vector(aim) - Vector(loc)).to_track_quat("-Z", "Y").to_euler()
    bpy.context.scene.collection.objects.link(ob)
    ob.visible_camera = ob.visible_transmission = False  # no softboxes seen through glass
    return ob


def light(loc, color, power, radius=0.1):
    """A small lamp for an object's own glow."""
    li = bpy.data.lights.new("p", "POINT")
    li.color, li.energy, li.shadow_soft_size = vivid(color), power, radius
    ob = bpy.data.objects.new("p", li)
    ob.location = _stack[-1] @ Vector(loc)
    ob.visible_camera = ob.visible_glossy = ob.visible_transmission = False
    bpy.context.scene.collection.objects.link(ob)


def _stage(accent, az, halo):
    """A graphite floor that rises into a far wall, softly lit behind the object."""
    m, t, b = _mat()
    _set(b, Base_Color=rgb(0x0A0B0F), Roughness=0.2, Specular_IOR_Level=0.6)
    no = t.nodes.new("ShaderNodeTexNoise")
    no.inputs["Scale"].default_value = 2.2
    no.inputs["Detail"].default_value = 6
    ge = t.nodes.new("ShaderNodeNewGeometry")
    mr = t.nodes.new("ShaderNodeMapRange")
    mr.inputs["To Min"].default_value, mr.inputs["To Max"].default_value = 0.07, 0.24
    t.links.new(ge.outputs["Position"], no.inputs["Vector"])
    t.links.new(no.outputs[0], mr.inputs["Value"])
    t.links.new(mr.outputs[0], b.inputs["Roughness"])
    prof = [(-14, 0), (4.0, 0)] + [(4.0 + 6 * math.sin(a), 6 - 6 * math.cos(a)) for a in (math.pi / 2 * i / 48 for i in range(1, 49))] + [(10.0, 14)]
    bm = grid_mesh(lambda i, j: (-16 + 32 * i, prof[j][0], prof[j][1]), 2, len(prof))
    with at(rot=(0, 0, az)), unframed():
        ob = _finish(bm, m, (0, 0, -0.001), (0, 0, 0), sharp=180)
    ob["stage"] = True
    r = Matrix.Rotation(math.radians(az), 4, "Z")
    _area(r @ Vector((-3.6, -2.6, 5.2)), (0, 0, 0.7), 2.6, 0xFFF1E0, 330, 1.7, spread=70)
    _area(r @ Vector((4.4, 1.9, 2.8)), (0, 0, 0.9), 0.7, 0x9CC4FF, 330, 3.0)
    _area(r @ Vector((-4.2, 2.6, 1.7)), (0, 0, 0.9), 1.4, 0xC9D8FF, 45, 2.6).visible_glossy = False
    _area(r @ Vector((0.8, -3.8, 0.12)), (0, 0, 0.8), 2.2, 0xFFC27A, 26, 0.5).visible_glossy = False
    _area(r @ Vector((0, 4.4, 0.7)), r @ Vector((0, 9.5, 2.2)), 1.8, mix(0x3A4A78, vivid(accent), 0.7), 120 * halo, spread=140)


def _world(sc, right, back):
    """Next to no ambient light, but a whole studio for metal to mirror: a
    bright strip high on the left, a cool one on the right, a dim horizon."""
    w = bpy.data.worlds.new("w")
    if w.node_tree is None:
        w.use_nodes = True
    t = w.node_tree
    t.nodes.clear()
    out = t.nodes.new("ShaderNodeOutputWorld")
    lp = t.nodes.new("ShaderNodeLightPath")
    mx = t.nodes.new("ShaderNodeMixShader")
    flat = t.nodes.new("ShaderNodeBackground")
    flat.inputs[0].default_value = (*rgb(0x5C6A86), 1)
    flat.inputs[1].default_value = 0.1
    tc = t.nodes.new("ShaderNodeTexCoord")
    total = None
    up = Vector((0, 0, 1))
    for d, tight, c, s in (
        (back * 0.9 - right * 1.0 + up * 0.9, 0.86, 0xFFF3E4, 2.6),
        (back * 0.25 + right * 1.0 + up * 0.35, 0.93, 0x7FB0FF, 2.2),
        (back * 1.0 + right * 0.15 - up * 0.1, 0.2, 0x7F8EAA, 0.22),
        (up, 0.55, 0xDDE6FF, 0.5),
    ):
        dot = t.nodes.new("ShaderNodeVectorMath")
        dot.operation = "DOT_PRODUCT"
        dot.inputs[1].default_value = d.normalized()
        mr = t.nodes.new("ShaderNodeMapRange")
        mr.interpolation_type = "SMOOTHSTEP"
        mr.inputs["From Min"].default_value, mr.inputs["From Max"].default_value = tight, tight + (0.03 if tight > 0.8 else 0.2)
        mr.inputs["To Max"].default_value = s
        bg = t.nodes.new("ShaderNodeBackground")
        bg.inputs[0].default_value = (*rgb(c), 1)
        t.links.new(tc.outputs["Generated"], dot.inputs[0])
        t.links.new(dot.outputs["Value"], mr.inputs["Value"])
        t.links.new(mr.outputs[0], bg.inputs[1])
        if total is None:
            total = bg
        else:
            ad = t.nodes.new("ShaderNodeAddShader")
            t.links.new(total.outputs[0], ad.inputs[0])
            t.links.new(bg.outputs[0], ad.inputs[1])
            total = ad
    t.links.new(lp.outputs["Is Glossy Ray"], mx.inputs[0])
    t.links.new(flat.outputs[0], mx.inputs[1])
    t.links.new(total.outputs[0], mx.inputs[2])
    t.links.new(mx.outputs[0], out.inputs[0])
    sc.world = w


def _bounds():
    dg = bpy.context.evaluated_depsgraph_get()
    pts = []
    for ob in bpy.context.scene.objects:
        if ob.type not in {"MESH", "CURVE"} or ob.get("nofit") or ob.hide_render:
            continue
        ev = ob.evaluated_get(dg)
        me = ev.to_mesh()
        step = max(1, len(me.vertices) // 400)
        pts += [ob.matrix_world @ v.co for v in list(me.vertices)[::step]]
        ev.to_mesh_clear()
    return pts


def shoot(path, accent, az=-28, el=20, fill=0.76, wide=0.94, halo=1.0, shift=(0, 0), stop=5.0, bloom=1.0, exposure=0.0, size=(1024, 640), samples=128):
    """Frames what was built, lights it and renders it to `path` (PNG).

    `az`, `el`: where the camera stands (degrees; negative az = from the
    object's left). `fill`: share of the picture's height the object fills;
    `wide`: the most of the centre square's width it may take.
    """
    sc = bpy.context.scene
    _stage(accent, az, halo)
    bpy.context.view_layer.update()

    a, e = math.radians(az), math.radians(el)
    back = Vector((math.sin(a) * math.cos(e), -math.cos(a) * math.cos(e), math.sin(e)))
    right = Vector((math.cos(a), math.sin(a), 0))
    up = back.cross(right)
    pts = _bounds()
    lens, sensor = 80.0, 36.0
    aspect = size[1] / size[0]
    half_h = sensor * aspect / 2 / lens
    aim, dist = Vector((0, 0, 0.8)), 10.0
    for _ in range(14):
        xs, ys = [], []
        for p in pts:
            d = p - aim
            z = dist - d.dot(back)
            xs.append(d.dot(right) / z / half_h)
            ys.append(d.dot(up) / z / half_h)
        x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
        aim += (right * (x0 + x1) / 2 + up * (y0 + y1) / 2) * half_h * dist
        dist *= max((y1 - y0) / 2 / fill, (x1 - x0) / 2 / wide)
    aim += (right * shift[0] + up * shift[1]) * half_h * dist

    cam = bpy.data.cameras.new("cam")
    cam.lens, cam.sensor_width = lens, sensor
    cam.clip_end = 200
    cam.dof.use_dof = True
    cam.dof.focus_distance = dist * 0.965
    cam.dof.aperture_fstop = stop / 10
    ob = bpy.data.objects.new("cam", cam)
    m = Matrix.Identity(4)
    for i, v in enumerate((right, up, back, aim + back * dist)):
        m[0][i], m[1][i], m[2][i] = v
    ob.matrix_world = m
    sc.collection.objects.link(ob)
    sc.camera = ob

    _world(sc, right, back)

    r = sc.render
    r.engine = "CYCLES"
    pr = bpy.context.preferences.addons["cycles"].preferences
    pr.compute_device_type = "OPTIX"
    pr.get_devices()
    gpu = False
    for d in pr.devices:
        d.use = d.type == "OPTIX"
        gpu |= d.use
    c = sc.cycles
    c.device = "GPU" if gpu else "CPU"
    c.samples = samples
    c.use_adaptive_sampling = True
    c.adaptive_threshold = 0.015
    c.use_denoising = True
    c.denoiser = "OPENIMAGEDENOISE"
    c.max_bounces, c.transmission_bounces, c.transparent_max_bounces = 14, 14, 24
    c.sample_clamp_indirect = 4.0
    c.caustics_reflective, c.caustics_refractive = False, True
    c.blur_glossy = 0.6
    r.resolution_x, r.resolution_y, r.resolution_percentage = size[0], size[1], 100
    r.image_settings.file_format = "PNG"
    r.image_settings.color_mode = "RGB"
    r.filepath = str(path)
    vs = sc.view_settings
    vs.view_transform = "Filmic"
    vs.look = "Very High Contrast"
    vs.exposure = exposure
    _compositor(sc, bloom)
    bpy.ops.render.render(write_still=True)


def _compositor(sc, bloom):
    """Bloom, and a vignette that lets the corners fall into the dark."""
    g = bpy.data.node_groups.new("comp", "CompositorNodeTree")
    g.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    n, lk = g.nodes, g.links
    rl = n.new("CompositorNodeRLayers")
    last = rl.outputs["Image"]
    for size, strength in ((0.3, 0.22), (0.7, 0.2)):
        gl = n.new("CompositorNodeGlare")
        gl.inputs["Type"].default_value = "Bloom"
        gl.inputs["Quality"].default_value = "High"
        gl.inputs["Threshold"].default_value = 0.8
        gl.inputs["Smoothness"].default_value = 0.4
        gl.inputs["Size"].default_value = size
        gl.inputs["Strength"].default_value = strength * bloom
        gl.inputs["Saturation"].default_value = 1.0
        lk.new(last, gl.inputs["Image"])
        last = gl.outputs["Image"]
    out = n.new("NodeGroupOutput")
    lk.new(last, out.inputs[0])
    sc.compositing_node_group = g
    sc.render.use_compositing = True
