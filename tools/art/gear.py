# Confluence art: hosted plugins without art of their own, and the kinds of
# device the routing screen shows. Same rules as effects.py. Nothing here is,
# or resembles, anybody's logo.
import math
import random

from mathutils import Vector

import studio
from studio import *  # noqa: F403

_finish = studio._finish
sin, cos, pi = math.sin, math.cos, math.pi


def _wave(n, seed=5):
    random.seed(seed)
    return [(0.25 + 0.75 * sin(pi * (i + 0.5) / n)) * random.uniform(0.45, 1.0) for i in range(n)]


def plugin(A):
    """A cartridge: any plugin, ready to slot in."""
    with at((0, 0, 0.62)):
        with at(rot=(-10, 9, 0)):
            body = [(-0.95, 0), (0.95, 0), (0.95, 0.24), (1.08, 0.36), (1.08, 1.75), (0.93, 1.9), (-0.93, 1.9), (-1.08, 1.75), (-1.08, 0.36), (-0.95, 0.24)]
            prism(body, 0.46, (0, 0, 0), gem(0xFF9A1F, deep=0.75), (90, 0, 0), 0.06)
            prism(rrect(1.6, 1.4, 0.05), 0.05, (0, 0.05, 0.95), paint(0x0C1A14), (90, 0, 0), 0.01)
            for i in range(7):
                z = 0.4 + 0.18 * i
                rod((-0.75, 0.01, z), (0.75 - 0.2 * (i % 3), 0.01, z), 0.016, emit(A, 12))
            for i in range(4):
                box((1.35, 0.5, 0.055), (0, 0, 1.5 + 0.095 * i), black(), bevel=0.02)
            prism(rrect(1.72, 0.98, 0.14), 0.05, (0, -0.23, 0.87), brass(), (90, 0, 0), 0.02)
            prism(rrect(1.6, 0.86, 0.1), 0.05, (0, -0.25, 0.87), black(), (90, 0, 0), 0.015)
            for i, h in enumerate(_wave(9)):
                box((0.095, 0.06, 0.74 * h), ((i - 4) * 0.163, -0.285, 0.87), emit(A, 9), bevel=0.025)
            for x in (-0.98, 0.98):
                box((0.04, 0.03, 0.85), (x, -0.23, 0.95), emit(A, 6), bevel=0.01)
            prism([(-0.82, 0), (0.82, 0), (0.82, 0.34), (-0.82, 0.34)], 0.15, (0, 0, -0.31), paint(0x0F2B22), (90, 0, 0), 0.01)
            for i in range(9):
                box((0.115, 0.18, 0.3), ((i - 4) * 0.175, 0, -0.16), brass(), bevel=0.012)
    lathe([(0, 0), (0.95, 0), (0.95, 0.06), (0.8, 0.12), (0, 0.12)], mat=dark())
    torus(0.68, 0.032, (0, 0, 0.12), emit(A, 9))
    light((0, -0.5, 0.15), A, 7)
    return dict(az=-24, el=12, fill=0.78)


def plugin_clap(A):
    """Two half-shells about to meet, lightning between them."""
    half = [(1.0 * sin(a), 1.05 * cos(a)) for a in (pi * i / 40 for i in range(41))]
    inner = [(0.12 + 0.72 * sin(a), 0.76 * cos(a)) for a in (pi * i / 32 for i in range(33))]
    random.seed(8)
    with at((0, 0, 1.32)):
        for s in (-1, 1):
            with at((s * 0.2, 0, 0), (0, s * 11, 0)), at(rot=(0, 0, 0 if s > 0 else 180)):
                prism(half, 0.6, (0, 0, 0), gem(0xFF3A1A, deep=0.85), (90, 0, 0), 0.07)
                prism(inner, 0.2, (0, 0, 0), dark(), (90, 0, 0), 0.04)
                tube([(0.24 + 0.4 * sin(a), -0.35 * s, 0.5 * cos(a)) for a in (pi * i / 32 for i in range(33))], 0.045, emit(A, 9))
                box((0.05, 0.46, 1.85), (-0.005, 0, 0), emit(A, 7), bevel=0.02)
                tube([(1.01 * sin(a), 0, 1.06 * cos(a)) for a in (pi * (0.06 + 0.88 * i / 30) for i in range(31))], 0.055, brass())
        for z0 in (-0.62, -0.05, 0.5):
            pts = [(-0.27 + 0.54 * i / 6, random.uniform(-0.1, 0.1), z0 + (random.uniform(-0.13, 0.13) if 0 < i < 6 else 0)) for i in range(7)]
            tube(pts, 0.026, emit(mix(A, 0xFFFFFF, 0.6), 16), res=4)
    box((1.3, 0.8, 0.14), (0, 0, 0.07), dark(), bevel=0.04)
    box((0.8, 0.5, 0.12), (0, 0, 0.19), brass(), bevel=0.03)
    light((0, -0.7, 1.3), A, 14, 0.2)
    return dict(az=-22, el=10)


def plugin_vst3(A):
    """Three plates stacked into one module."""
    for k in range(3):
        z = 0.42 + 0.56 * k
        w = 2.0
        with at((0, 0, z), (0, 0, 0)):
            prism(rrect(w, w, 0.3), 0.24, (0, 0, 0), dark(), bevel=0.05)
            prism(rrect(w + 0.04, w + 0.04, 0.31), 0.05, (0, 0, 0), brass(), bevel=0.02)
            if k < 2:
                prism(rrect(w * 0.82, w * 0.82, 0.2), 0.26, (0, 0, 0.28), gem(A), bevel=0.02)
                prism(rrect(w * 0.45, w * 0.45, 0.1), 0.12, (0, 0, 0.28), emit(A, 12), bevel=0.02)
                for x in (-1, 1):
                    for y in (-1, 1):
                        cyl(0.08, 0.36, (x * 0.84, y * 0.84, 0.28), chrome(), bevel=0)
    with at((0, 0, 1.54 + 0.12)):
        prism(rrect(1.6, 1.6, 0.2), 0.05, (0, 0, 0.0), black(), bevel=0.015)
        plate(rrect(1.3, 1.3, 0.2), [rrect(1.18, 1.18, 0.15)], 0.05, (0, 0, 0.03), emit(A, 8), bevel=0.01)
        prism(rrect(0.72, 0.72, 0.1), 0.14, (0, 0, 0.06), steel(), bevel=0.03)
        prism(rrect(0.52, 0.52, 0.07), 0.16, (0, 0, 0.19), gem(A, 0.7), bevel=0.04)
        for i in range(4):
            with at(rot=(0, 0, 90 * i)):
                for x in (-0.2, 0, 0.2):
                    rod((x, 0.36, 0.045), (x, 0.6, 0.045), 0.018, brass())
    for i in range(4):
        with at(rot=(0, 0, 90 * i)):
            for x in range(7):
                box((0.1, 0.12, 0.3), ((x - 3) * 0.23, 0.92, 0.15), brass(), bevel=0.02)
    return dict(az=-38, el=24)


def _interface(m, glow, trim, solid=True):
    """An audio interface: sockets, knobs, meters. `m`: its materials."""
    prism(rrect(2.7, 1.45, 0.14), 0.82, (0, 0, 0.53), m, bevel=0.06)
    front = -0.735
    prism(rrect(2.5, 0.66, 0.08), 0.04, (0, front, 0.53), trim["panel"], (90, 0, 0), 0.012)
    for x in (-0.95, -0.38):
        torus(0.22, 0.035, (x, front - 0.03, 0.53), trim["ring"], (90, 0, 0))
        cyl(0.2, 0.03, (x, front - 0.015, 0.53), trim["panel"], (90, 0, 0))
        cyl(0.075, 0.03, (x, front - 0.035, 0.53), trim["hole"], (90, 0, 0))
        for a in (90, 210, 330):
            q = math.radians(a)
            cyl(0.03, 0.03, (x + 0.13 * cos(q), front - 0.035, 0.53 + 0.13 * sin(q)), trim["ring"], (90, 0, 0), 0.005)
    for i, x in enumerate((0.12, 0.48)):
        knob(0.135, 0.15, (x, front - 0.02, 0.44), (90, 0, 0), glow, trim["ring"], 30 - 80 * i, body=trim["knob"])
        for k in range(4):
            sphere(0.022, (x - 0.09 + 0.06 * k, front - 0.03, 0.73), glow if k < 3 else trim["ring"], n=12)
    knob(0.24, 0.2, (0.95, front - 0.02, 0.53), (90, 0, 0), glow, trim["ring"], -35, body=trim["knob"])


def device_asio(A):
    """The desk's audio interface."""
    glow = emit(A, 8)
    _interface(dark(), glow, dict(panel=black(), ring=brass(), hole=rubber(0x030303), knob=steel()))
    knob(0.42, 0.36, (0.72, 0.05, 0.93), light=glow, cap=brass(), turn=30, body=gem(0xFF9A1F, 0.12), ridges=36)
    torus(0.5, 0.022, (0.72, 0.05, 0.945), glow)
    for i in range(8):
        for y in range(2):
            c = A if i < 6 else 0xFF6A3D
            box((0.095, 0.17, 0.03), (-1.05 + 0.15 * i, -0.12 + 0.28 * y, 0.945), emit(c, 6) if i < 7 - 2 * y else rubber(0x1A1A1C), bevel=0.01)
    for x in (-1.1, 1.1):
        for y in (-0.5, 0.5):
            cyl(0.12, 0.12, (x, y, 0.06), rubber())
    for x in (-1.37, 1.37):
        prism(rrect(1.5, 0.9, 0.12), 0.09, (x, 0, 0.53), steel(), (90, 0, 90), 0.03)
    return dict(az=-26, el=23)


def device_virtual(A):
    """The same interface, made of light."""
    holo = gem(0x2FB4FF, 0.03, ior=1.12, deep=0.7)
    line = ghost(A, 1.7, 0.7, 0.3)
    with at((0, 0, 0.72), (0, 0, 0), 0.95):
        _interface(holo, line, dict(panel=ghost(0x1E5BFF, 0.7, 0.12, 0, 16), ring=line, hole=line, knob=ghost(A, 1.4, 0.12, 0.7)))
        for z in (0.12, 0.94):
            tube([(x, y, z) for x, y in rrect(2.72, 1.47, 0.15)], 0.014, line, closed=True)
        for x, y in ((-1.3, -0.68), (1.3, -0.68), (1.3, 0.68), (-1.3, 0.68)):
            rod((x, y, 0.12), (x, y, 0.94), 0.012, line)
        knob(0.4, 0.34, (0.72, 0.05, 0.94), light=line, cap=line, turn=30, body=ghost(A, 1.5, 0.08, 0.7), ridges=24)
    lathe([(0.55, 0.2), (1.35, 0.8)], mat=ghost(A, 0.9, 0.05, 0.12), sharp=180)
    lathe([(0, 0), (0.95, 0), (0.95, 0.1), (0.8, 0.18), (0.62, 0.2), (0.55, 0.16), (0, 0.16)], mat=dark())
    torus(0.86, 0.03, (0, 0, 0.14), brass())
    torus(0.58, 0.035, (0, 0, 0.19), emit(A, 9))
    cyl(0.4, 0.03, (0, 0, 0.18), emit(A, 7))
    light((0, 0, 0.6), A, 14, 0.3)
    return dict(az=-26, el=17, bloom=1.2)


def device_mic(A):
    """A studio microphone in its yoke."""
    with at((0, 0, 0.42), (0, 0, 0), (1.3, 1.3, 1.08)):
        lathe([(0, 0.0), (0.3, 0.0), (0.37, 0.07), (0.385, 0.16), (0.385, 0.98), (0.35, 1.05), (0, 1.05)], mat=dark())
        for z in (0.17, 1.03):
            torus(0.38, 0.036, (0, 0, z), brass())
        torus(0.392, 0.02, (0, 0, 0.86), emit(A, 9))
        # The basket: a woven grille around a glowing capsule.
        outline = [(0.375, 1.08), (0.4, 1.25), (0.4, 1.62), (0.37, 1.8), (0.27, 1.95), (0.13, 2.02), (0.0, 2.03)]
        prof = [(p.x, p.y) for p in smooth([(a, b, 0) for a, b in outline], 3)]
        basket = lathe(prof, mat=chrome(), sharp=180, n=30)
        basket.modifiers.clear()
        w = basket.modifiers.new("w", "WIREFRAME")
        w.thickness = 0.019
        w.use_even_offset = False
        torus(0.408, 0.034, (0, 0, 1.47), brass())
        tube([(p[0] * 1.02 * s, 0, p[1]) for s, side in ((1, prof), (-1, prof[::-1])) for p in side], 0.03, brass(), rot=(0, 0, 0))
        cyl(0.27, 0.18, (0, 0, 1.47), gem(A, 0.5), (90, 0, 0), 0.05)
        cyl(0.13, 0.08, (0, 0, 1.47), emit(A, 20), (90, 0, 0), 0.02)
        cyl(0.11, 0.05, (0, -0.385, 0.52), brass(), (90, 0, 0), 0.015)
        cyl(0.075, 0.06, (0, -0.395, 0.52), emit(A, 14), (90, 0, 0), 0.02)
    # The yoke, from one pivot under the body to the other.
    yoke = [(-0.74, 0, 1.12), (-0.74, 0, 0.72)] + [(-0.74 * cos(a), 0, 0.72 - 0.42 * sin(a)) for a in (pi * i / 20 for i in range(1, 20))] + [(0.74, 0, 0.72), (0.74, 0, 1.12)]
    tube(yoke, 0.06, steel())
    for s in (-1, 1):
        cyl(0.12, 0.3, (s * 0.68, 0, 1.12), brass(), (0, 90, 0), 0.03)
        cyl(0.16, 0.08, (s * 0.86, 0, 1.12), dark(), (0, 90, 0), 0.02, n=8)
    lathe([(0, 0), (0.8, 0), (0.8, 0.07), (0.66, 0.15), (0.2, 0.2), (0.12, 0.32), (0, 0.32)], mat=dark())
    torus(0.73, 0.026, (0, 0, 0.12), emit(A, 7))
    light((0, -1.0, 1.9), A, 4, 0.2)
    return dict(az=-20, el=9, fill=0.82)


def device_speakers(A):
    """A pair of studio monitors."""
    for s in (-1, 1):
        with at((s * 0.76, 0.0, 0), (0, 0, s * -13)):
            well = cyl(0.43, 0.7, (0, -0.35, 0.78), None, (90, 0, 0), 0)
            cut(prism(rrect(1.22, 2.1, 0.12), 1.05, (0, 0.1, 1.17), dark(), (90, 0, 0), 0.06), well)
            hole = [(0.44 * cos(TAU * i / 64), 0.78 - 1.17 + 0.44 * sin(TAU * i / 64)) for i in range(64)]
            plate(rrect(1.1, 1.98, 0.09), [hole], 0.05, (0, -0.43, 1.17), paint(0x050609, 0.05, 1.0), (90, 0, 0), 0.012)
            speaker(0.44, (0, -0.47, 0.78), (90, 0, 0), emit(A, 5), cone=metal(0x1B45FF, 0.25, coat=1.0))
            with at((0, -0.47, 0.78), (90, 0, 0)):
                neon_ring(0.525, 0.036, A, 16)
            lathe([(0.32, 0.03), (0.2, -0.03), (0.13, -0.05)], (0, -0.46, 1.68), steel(), (90, 0, 0), sharp=180)
            torus(0.32, 0.024, (0, -0.46, 1.68), brass(), (90, 0, 0))
            sphere(0.115, (0, -0.44, 1.68), brass(), scale=(1, 0.6, 1))
            for x in (-0.46, 0.46):
                for z in (0.3, 2.04):
                    screw(0.035, (x, -0.455, z), (90, 0, 0))
            box((0.95, 0.8, 0.1), (0, 0.1, 0.05), rubber(), bevel=0.03)
    return dict(az=-14, el=10)


def device_app(A):
    """A program's window, sound pouring out of it."""
    with at((-0.1, 0, 1.32), (0, 0, 14)):
        prism(rrect(2.1, 1.6, 0.13), 0.13, (0, 0, 0), smoked(0x9A86D8), (90, 0, 0), 0.035)
        prism(rrect(2.14, 1.64, 0.15), 0.045, (0, 0, 0), brass(), (90, 0, 0), 0.015)
        prism(rrect(1.96, 1.18, 0.07), 0.04, (0, -0.06, -0.13), gem(0x5A1FFF, 0.1), (90, 0, 0), 0.01)
        prism(rrect(1.96, 0.24, 0.07), 0.04, (0, -0.06, 0.64), brushed(0x5A6170), (90, 0, 0), 0.01)
        for i in range(3):
            cyl(0.05, 0.04, (0.68 + 0.13 * i, -0.09, 0.64), emit(A, 6) if i == 2 else steel(), (90, 0, 0), 0.01)
        for i, h in enumerate(_wave(11, 3)):
            box((0.085, 0.09, 0.95 * h), ((i - 5) * 0.155, -0.12, -0.13), emit(mix(A, 0x5EC8FF, i / 14), 7), bevel=0.03)
    # Sound leaving it, as arcs that grow.
    with at((0.85, -0.15, 1.25), (90, 0, 14)):
        for k in range(3):
            torus(0.42 + 0.24 * k, 0.042 - 0.006 * k, mat=emit(mix(A, 0x5EC8FF, 0.8), 8 - 2 * k), arc=(-42, 42), n=40)
    lathe([(0, 0), (0.6, 0), (0.6, 0.08), (0.5, 0.13), (0, 0.13)], mat=dark())
    torus(0.44, 0.024, (0, 0, 0.13), emit(A, 7))
    light((0, -0.8, 0.9), A, 8, 0.3)
    return dict(az=-18, el=10)


def device_soundboard(A):
    """Pads, lit, one of them held down."""
    cols = [0xFF4F6D, 0xFF8A3D, 0xFFD23F, 0x4FE08A, 0x3FC8FF, 0x5B7BFF, 0xB46BFF, 0xFF6BC8]
    with at((0, 0.1, 0.1), (24, 0, 0)):
        with at((0, 0, 0.52)):
            prism(rrect(2.75, 2.15, 0.2), 0.3, (0, 0, 0), dark(), bevel=0.06)
            prism(rrect(2.8, 2.2, 0.22), 0.06, (0, 0, -0.02), brass(), bevel=0.02)
            prism(rrect(2.6, 2.0, 0.14), 0.03, (0, 0, 0.15), black(), bevel=0.01)
            order = [0, 1, 2, 3, 5, 4, 3, 2, 6, 7, 0, 1]
            for r in range(3):
                for c in range(4):
                    k = r * 4 + c
                    down = (r, c) == (1, 1)
                    s = 9 if down else 2.6 + 1.2 * ((k * 5) % 3)
                    with at(((c - 1.5) * 0.62, (r - 1) * 0.62, 0.17 if down else 0.23)):
                        prism(rrect(0.54, 0.54, 0.1), 0.24, (0, 0, 0.02), gem(cols[order[k]], 0.015 * s, deep=0.85), bevel=0.05)
                        box((0.42, 0.42, 0.02), (0, 0, 0.012 if down else -0.048), emit(cols[order[k]], 1.5 * s), bevel=0.005)
    box((2.2, 1.4, 0.16), (0, 0.3, 0.08), black())
    return dict(az=-26, el=30, bloom=0.8)


def device_net(A):
    """Machines linked into one."""
    hub = Vector((0, 0, 1.2))
    out = [(-1.05, -0.35, 0.55), (1.05, -0.45, 0.72), (0.98, 0.55, 1.95), (-0.85, 0.35, 2.05), (0.1, -0.8, 2.15), (0.0, 0.75, 0.4)]
    P = [Vector(p) for p in out]

    def node(p, r, core):
        with at(p):
            sphere(r * 0.86, mat=gem(A))
            sphere(r * 0.34, mat=emit(A, core * 2.4))
            for rot in ((0, 0, 0), (90, 0, 0), (0, 90, 0)):
                torus(r, r * 0.17, rot=rot, mat=metal(0x7C8796, 0.24))
            for d in ((1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)):
                sphere(r * 0.25, Vector(d) * r, brass(), n=20)

    node(hub, 0.44, 7)
    for i, p in enumerate(P):
        node(p, 0.245, 7)
        d = (p - hub).normalized()
        neon_rod(hub + d * 0.5, p - d * 0.28, 0.055, A, 14)
        for q in (hub + d * 0.5, p - d * 0.28):
            rod(q - d * 0.05, q + d * 0.05, 0.085, brass(), bevel=0.015)
    for a, b in ((0, 5), (5, 1), (1, 2), (2, 4), (4, 3), (3, 0)):
        d = (P[b] - P[a]).normalized()
        rod(P[a] + d * 0.27, P[b] - d * 0.27, 0.02, steel())
    light((0, -0.6, 0.4), A, 6)
    return dict(az=-16, el=12)


def bus(A):
    """The patch hub: every cable meets here."""
    prism(ngon(8, 1.32, 22.5), 0.42, (0, 0, 0.21), dark(), bevel=0.06)
    prism(ngon(8, 1.36, 22.5), 0.07, (0, 0, 0.2), brass(), bevel=0.025)
    prism(ngon(8, 1.16, 22.5), 0.04, (0, 0, 0.43), black(), bevel=0.012)
    lathe([(0.42, 0.43), (0.42, 0.52), (0.36, 0.56), (0.3, 0.56), (0.3, 0.5)], mat=brass())
    sphere(0.36, (0, 0, 0.5), gem(0xFF9A1F), scale=(1, 1, 0.8))
    sphere(0.16, (0, 0, 0.6), emit(A, 18), scale=(1, 1, 0.6))
    cols = {1: 0xFF5A4A, 2: 0x7EE0A8, 3: 0x4FC8FF, 4: 0xF3BF3D, 5: 0xA57BFF}
    for i in range(8):
        a = TAU * i / 8 - pi / 2 + pi / 8
        x, y = 0.8 * cos(a), 0.8 * sin(a)
        cyl(0.2, 0.1, (x, y, 0.47), steel(), bevel=0.02, n=6)
        torus(0.13, 0.035, (x, y, 0.52), brass())
        cyl(0.1, 0.02, (x, y, 0.53), rubber(0x020202), bevel=0)
        rod((0.42 * cos(a), 0.42 * sin(a), 0.455), (0.6 * cos(a), 0.6 * sin(a), 0.455), 0.022, emit(A, 6))
        if i in cols:
            c = cols[i]
            cyl(0.115, 0.4, (x, y, 0.72), chrome(), bevel=0.02)
            cyl(0.135, 0.22, (x, y, 0.94), black(), bevel=0.03)
            torus(0.135, 0.022, (x, y, 0.86), emit(c, 8))
            out = Vector((cos(a), sin(a), 0))
            p = Vector((x, y, 1.0))
            way = [(0, 0), (0.02, 0.3), (0.22, 0.62), (0.62, 0.66), (1.0, 0.25), (1.35, -0.4), (1.9, -0.86), (2.8, -0.93), (5, -0.93)]
            pts = smooth([p + out * u + Vector((0, 0, v)) for u, v in way], 12)
            tube(pts[:44], 0.066, paint(vivid(c), 0.12, 1.0))
            with unframed():
                tube(pts[43:], 0.066, paint(vivid(c), 0.12, 1.0))
    return dict(az=-22, el=30, fill=0.8)


SCENES = {
    "plugin": (plugin, 0xF3BF3D),
    "plugin-clap": (plugin_clap, 0xFF7A45),
    "plugin-vst3": (plugin_vst3, 0x5B8CFF),
    "device-asio": (device_asio, 0xF3BF3D),
    "device-virtual": (device_virtual, 0x5AD8FF),
    "device-mic": (device_mic, 0xFF5B5B),
    "device-speakers": (device_speakers, 0x6FA0FF),
    "device-app": (device_app, 0xA58CFF),
    "device-soundboard": (device_soundboard, 0xFF6BC8),
    "device-net": (device_net, 0x4BE3B4),
    "bus": (bus, 0xF3BF3D),
}
