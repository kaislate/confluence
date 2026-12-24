# Confluence art: hosted plugins without a photo of their own window, three
# different objects for every kind of plugin. Same rules as effects.py. Nothing
# here is, or resembles, anybody's product or logo.
import math
import random

import bpy
from mathutils import Vector, noise

import studio
from studio import *  # noqa: F403

_finish = studio._finish
sin, cos, pi, rad = math.sin, math.cos, math.pi, math.radians

SPECTRUM = [0xFF2A3C, 0xFF7A1A, 0xFFD21F, 0x3FE86A, 0x1FC8FF, 0x3F6BFF, 0xA03CFF]


def shade(cols, t):
    """The colour at `t` (0..1) along a list of them."""
    t = min(max(t, 0), 0.9999) * (len(cols) - 1)
    return mix(cols[int(t)], cols[int(t) + 1], t % 1)


def wedge(r0, r1, a0, a1, k=8):
    """A slice of a ring as a polygon (degrees)."""
    arc = [rad(a0 + (a1 - a0) * i / k) for i in range(k + 1)]
    return [(r1 * cos(a), r1 * sin(a)) for a in arc] + [(r0 * cos(a), r0 * sin(a)) for a in reversed(arc)]


def circle(r, n=96):
    return [(r * cos(TAU * i / n), r * sin(TAU * i / n)) for i in range(n)]


def helix(r, turns, z0, z1, k=28, a0=0.0):
    n = int(turns * k)
    return [(r * cos(a0 + TAU * i / k), r * sin(a0 + TAU * i / k), z0 + (z1 - z0) * i / n) for i in range(n + 1)]


def foot(r, A, h=0.14, glow=7):
    """The round stand most of the objects share."""
    lathe([(0, 0), (r, 0), (r, h * 0.55), (r * 0.86, h), (0, h)], mat=dark())
    torus(r * 0.8, 0.026, (0, 0, h), emit(A, glow))


# --- Instrument --------------------------------------------------------------


def instrument_1(A):
    """A keyboard bent into a crescent, its keys the colours of a sunset."""
    cols = [0xFFA01F, 0xFF5A2A, 0xFF2F7E, 0xC22BFF, 0x6A2BFF]
    a0, a1, n = -156, -24, 15
    step = (a1 - a0) / n
    box((1.7, 0.5, 0.12), (0, 0.55, 0.06), black(), bevel=0.04)
    with at((0, 1.15, 1.05), (32, 0, 0)):
        prism(wedge(1.02, 2.42, a0 - 5, a1 + 5, 48), 0.26, (0, 0, 0.17), dark(), bevel=0.05)
        prism(wedge(0.99, 2.45, a0 - 6, a1 + 6, 48), 0.07, (0, 0, 0.13), brass(), bevel=0.025)
        prism(wedge(1.04, 1.36, a0 - 4, a1 + 4, 48), 0.24, (0, 0, 0.4), black(), bevel=0.05)
        for i in range(n):
            b = a0 + step * i
            c = shade(cols, (i + 0.5) / n)
            prism(wedge(1.4, 2.36, b + 1.1, b + step - 1.1), 0.05, (0, 0, 0.315), emit(c, 4), bevel=0.008)
            prism(wedge(1.4, 2.36, b + 0.7, b + step - 0.7), 0.13, (0, 0, 0.4), gem(c, 0.16), bevel=0.028)
            if i % 7 in (0, 1, 3, 4, 5) and i < n - 1:
                e = b + step
                prism(wedge(1.39, 1.96, e - 2.7, e + 2.7), 0.2, (0, 0, 0.53), paint(0x060608, 0.1, 1.0), bevel=0.035)
        for i in range(7):
            a = a0 + 6 + (a1 - a0 - 12) * i / 6
            q = rad(a)
            knob(0.095, 0.12, (1.2 * cos(q), 1.2 * sin(q), 0.52), light=emit(shade(cols, i / 6), 9), cap=brass(), turn=a + 60 + 25 * i)
    return dict(az=-12, el=22, wide=1.02)


def instrument_2(A):
    """A black grand piano with fire under its lid."""
    curve = smooth([(0.98, -0.35, 0), (0.93, 0.05, 0), (0.62, 0.4, 0), (0.32, 0.8, 0), (0.12, 1.3, 0), (-0.3, 1.62, 0), (-0.75, 1.55, 0), (-0.95, 1.3, 0)], 6)
    body = [(-0.98, -0.95), (0.98, -0.95)] + [(p.x, p.y) for p in curve]
    inner = [(x * 0.9, -0.42 if y < -0.6 else y * 0.92) for x, y in body]
    lacquer = paint(0x08080A, 0.06, 1.0)
    plate(body, [inner], 0.42, (0, 0, 1.05), lacquer, bevel=0.03)
    prism(body, 0.06, (0, 0, 0.85), brass(), bevel=0.02)
    prism(inner, 0.04, (0, 0, 0.95), emit(A, 3.4), bevel=0.0)
    for i in range(15):
        x = -0.8 + 1.62 * i / 14
        far = max((y for px, y in [((a.x + b.x) / 2, (a.y + b.y) / 2) for a, b in zip(curve, curve[1:])] if px >= x), default=0) * 0.88
        rod((x, -0.38, 1.1), (x, far, 1.1), 0.013, emit(0xFFB03A, 10), n=8)
    box((1.7, 0.09, 0.08), (0, -0.33, 1.1), brass(), bevel=0.02)
    # Keys.
    box((1.98, 0.42, 0.1), (0, -1.1, 0.93), lacquer, bevel=0.03)
    for i in range(16):
        box((0.108, 0.36, 0.07), ((i - 7.5) * 0.114, -1.13, 1.0), paint(0xFFF4E2, 0.2), bevel=0.012)
        if i % 7 in (0, 1, 3, 4, 5) and i < 15:
            box((0.062, 0.2, 0.08), ((i - 7) * 0.114, -1.04, 1.06), black(), bevel=0.012)
    for s in (-1, 1):
        box((0.09, 0.5, 0.26), (s * 0.98, -1.08, 1.0), lacquer, bevel=0.03)
    # The lid, open toward the room, and its stick.
    with at((-0.98, 0, 1.28), (0, -44, 0)):
        prism([(x + 0.98, y) for x, y in body], 0.055, (0, 0, 0), lacquer, bevel=0.02)
        tube([(x + 0.98, y, 0.0) for x, y in body], 0.02, brass(), closed=True)
    rod((0.86, -0.2, 1.2), (0.42, -0.2, 2.62), 0.028, brass())
    for x, y in ((-0.8, -0.75), (0.8, -0.75), (-0.45, 1.2)):
        rod((x, y, 0.1), (x, y, 0.84), 0.06, lacquer, r2=0.12)
        torus(0.085, 0.025, (x, y, 0.45), brass())
        sphere(0.075, (x, y, 0.07), brass())
    light((0.1, 0.2, 1.5), A, 26, 0.25)
    return dict(az=38, el=20, fill=0.8)


def instrument_3(A):
    """A golden trumpet, blue sound leaving its bell."""
    gold = metal(0xFFB82E, 0.13, 0.04)
    with at((0.1, 0, 1.5), (0, 14, 0)):
        prof = [(0.075, 0.55), (0.08, 0.2), (0.1, -0.25), (0.15, -0.6), (0.25, -0.88), (0.42, -1.08), (0.62, -1.18), (0.655, -1.18), (0.655, -1.2), (0.6, -1.2), (0.4, -1.12), (0.22, -0.92), (0.1, -0.6), (0, -0.55)]
        with at((0, 0, 0.0), (0, 90, 0)):
            lathe(prof, mat=gold, sharp=180)
            torus(0.65, 0.028, (0, 0, -1.19), gold)
            lathe([(0.44, -1.13), (0.24, -0.94), (0, -0.85)], mat=emit(A, 7), sharp=180)
        loop = [(0.5, 0, 0)] + [(1.02 + 0.24 * sin(a), 0, -0.24 + 0.24 * cos(a)) for a in (pi * i / 20 for i in range(21))] + [(-0.45, 0, -0.48)]
        loop += [(-0.55 - 0.2 * sin(a), 0.14 * (1 - cos(a)) / 2, -0.28 - 0.2 * cos(a)) for a in (pi * i / 16 for i in range(1, 17))] + [(1.55, 0.14, -0.08)]
        tube(loop, 0.066, gold, res=8)
        with at((1.62, 0.14, -0.08), (0, 90, 0)):
            lathe([(0.07, -0.12), (0.06, 0.02), (0.08, 0.12), (0.14, 0.2), (0.16, 0.24), (0.12, 0.25), (0, 0.18)], mat=chrome(), sharp=60)
        for i in range(3):
            x = 0.08 + 0.29 * i
            cyl(0.125, 0.72, (x, 0.05, -0.24), gold, bevel=0.02)
            for z in (0.1, -0.58):
                torus(0.125, 0.026, (x, 0.05, z), chrome())
            h = 0.12 if i == 1 else 0.27
            rod((x, 0.05, 0.1), (x, 0.05, 0.12 + h), 0.035, chrome())
            cyl(0.095, 0.05, (x, 0.05, 0.14 + h), emit(A, 6), bevel=0.015)
        for x in (-0.3, 0.82):
            rod((x, 0, 0), (x, 0, -0.48), 0.025, gold)
        with at((-1.2, 0, 0), (0, -90, 0)):
            for k in range(2):
                torus(0.62 + 0.1 * k, 0.034 - 0.006 * k, (0, 0, 0.26 + 0.26 * k), emit(A, 8 - 2 * k))
    rod((0.38, 0.05, 0.1), (0.38, 0.05, 1.0), 0.05, black())
    foot(0.62, A)
    light((-1.4, -0.4, 1.7), A, 6, 0.2)
    return dict(az=-34, el=11, wide=1.02)


# --- Dynamics ----------------------------------------------------------------


def dynamics_1(A):
    """A bench vise with a drop of light in its jaws."""
    body = paint(0xFF5A08, 0.25, 1.0)
    prism([(-0.75, 0), (1.05, 0), (1.05, 0.22), (0.7, 0.36), (-0.4, 0.36), (-0.75, 0.22)], 1.0, (0, 0, 0), dark(), (90, 0, 0), 0.05)
    prism([(0.42, 0.3), (1.0, 0.3), (1.0, 1.35), (0.86, 1.72), (0.42, 1.72)], 0.95, (0, 0, 0), body, (90, 0, 0), 0.05)
    box((1.5, 0.46, 0.36), (-0.45, 0, 0.62), dark(), bevel=0.04)
    prism([(-1.12, 0.38), (-0.52, 0.38), (-0.52, 1.72), (-0.96, 1.72), (-1.12, 1.35)], 0.95, (0, 0, 0), body, (90, 0, 0), 0.05)
    for x in (-0.49, 0.39):
        box((0.1, 1.06, 0.62), (x, 0, 1.44), chrome(), bevel=0.02)
        for k in range(5):
            box((0.12, 1.07, 0.022), (x, 0, 1.22 + 0.11 * k), black(), bevel=0)
    for x in (-0.82, 0.71):
        cyl(0.17, 1.0, (x, 0, 1.0), brass(), (90, 0, 0), 0.02)
        cyl(0.1, 1.04, (x, 0, 1.0), emit(A, 7), (90, 0, 0), 0.02)
    # The screw and its bar.
    rod((-1.75, 0, 0.72), (-1.0, 0, 0.72), 0.12, chrome())
    for k in range(8):
        with at((-1.18 - 0.055 * k, 0, 0.72), (0, 90, 0)):
            torus(0.125, 0.02, mat=steel(), n=48, m=10)
    rod((-1.92, 0, 0.72), (-1.66, 0, 0.72), 0.2, brass(), bevel=0.03)
    rod((-1.79, -0.25, 0.1), (-1.79, 0.25, 1.34), 0.05, chrome())
    for y, z in ((-0.25, 0.1), (0.25, 1.34)):
        sphere(0.095, (-1.79, y, z), brass())
    # What it holds, squeezed out above and in front.
    sphere(0.52, (-0.05, -0.08, 1.56), gem(A, 0.12), scale=(0.74, 1.05, 1.15), n=64)
    sphere(0.27, (-0.05, -0.08, 1.56), emit(A, 9), scale=(0.62, 1.1, 1.35))
    for k in range(3):
        torus(0.6 + 0.13 * k, 0.018, (-0.05, 0, 1.6), emit(A, 9 - 2 * k), (90, 0, 0), arc=(38, 142), n=40)
    light((-0.05, -1.0, 1.7), A, 7, 0.2)
    return dict(az=-24, el=16, wide=1.02)


def dynamics_2(A):
    """A pair of scales weighing a green star against brass."""
    foot(0.72, A)
    lathe([(0.3, 0.14), (0.16, 0.3), (0.09, 0.42), (0.08, 1.2), (0.15, 1.3), (0.08, 1.4), (0.065, 2.35), (0.16, 2.42), (0.16, 2.52), (0, 2.6)], mat=brass())
    sphere(0.13, (0, 0, 2.68), emit(A, 9))
    tilt = 13
    with at((0, 0, 2.38), (0, -tilt, 0)):
        pts = [(1.3 * (i / 20 - 1), 0, 0.1 * sin(pi * i / 20)) for i in range(41)]
        tube(pts, 0.085, brass(), radii=[0.6 + 0.8 * (1 - abs(i / 20 - 1)) for i in range(41)])
        cyl(0.17, 0.2, (0, 0, 0), chrome(), (90, 0, 0), 0.03)
        cyl(0.1, 0.24, (0, 0, 0), emit(A, 9), (90, 0, 0), 0.03)
    for s in (-1, 1):
        x, z = s * 1.3 * cos(rad(tilt)), 2.38 + s * 1.3 * sin(rad(tilt))
        sphere(0.08, (x, 0, z), brass())
        pz = z - 1.05
        for k in range(3):
            a = TAU * k / 3 + 0.5
            rod((x, 0, z), (x + 0.5 * cos(a), 0.5 * sin(a), pz + 0.02), 0.02, brass(), n=10)
        pan = [(0, pz - 0.2), (0.25, pz - 0.17), (0.44, pz - 0.08), (0.54, pz + 0.03), (0.5, pz + 0.03), (0.4, pz - 0.05), (0.22, pz - 0.13), (0, pz - 0.15)]
        lathe(pan, (x, 0, 0), brass(), sharp=60)
        if s < 0:
            sphere(0.42, (x, 0, pz + 0.27), gem(A, 0.1), n=64)
            sphere(0.2, (x, 0, pz + 0.27), emit(A, 13))
            light((x, -0.6, pz + 0.3), A, 10, 0.15)
        else:
            for r, h, q in ((0.29, 0.26, 0.0), (0.2, 0.24, 0.25), (0.11, 0.17, 0.45)):
                cyl(r, h, (x, 0, pz + q), chrome() if r != 0.2 else brass(), bevel=0.03)
    return dict(az=-16, el=11, wide=1.02, fill=0.82)


def dynamics_3(A):
    """A shock absorber, its red-hot spring pushed together."""
    with at((0, 0, 0.12), (0, 16, 0)):
        for z in (0.24, 2.75):
            with at((0, 0, z), (90, 0, 0)):
                torus(0.2, 0.085, mat=chrome())
                cyl(0.13, 0.34, mat=brass(), bevel=0.03)
                cyl(0.07, 0.36, mat=emit(A, 7), bevel=0.02)
        cyl(0.2, 0.2, (0, 0, 0.5), dark(), bevel=0.03)
        cyl(0.27, 0.95, (0, 0, 1.0), brushed(0x8E98AA), bevel=0.03)
        cyl(0.105, 1.3, (0, 0, 1.95), chrome())
        for z, r in ((0.62, 0.62), (2.42, 0.58)):
            cyl(r, 0.12, (0, 0, z), dark(), bevel=0.04)
            torus(r, 0.035, (0, 0, z), brass())
        for k in range(7):
            torus(0.28, 0.018, (0, 0, 0.8 + 0.09 * k), black())
        neon(helix(0.5, 5.0, 0.78, 2.26, 40), 0.095, A, 8, 0.5, res=8)
    box((1.3, 0.8, 0.12), (0.05, 0, 0.06), black(), bevel=0.04)
    for y in (-0.24, 0.24):
        prism([(-0.28, 0.1), (0.3, 0.1), (0.2, 0.52), (-0.08, 0.52)], 0.09, (0.05, y, 0), brass(), (90, 0, 0), 0.02)
    light((0, -0.9, 0.8), A, 5, 0.2)
    return dict(az=-20, el=10, fill=0.86)


# --- EQ ----------------------------------------------------------------------


def eq_1(A):
    """A response curve cast in glass, with a bead to drag at every bend."""
    g = lambda x, c, w: math.exp(-(((x - c) / w) ** 2))
    f = lambda x: 0.95 + 0.72 * g(x, -0.8, 0.3) - 0.55 * g(x, -0.08, 0.22) + 0.95 * g(x, 0.62, 0.26) - 0.35 * g(x, 1.35, 0.35)
    xs = [-1.4 + 2.8 * i / 90 for i in range(91)]
    cols = [0xFF7A1A, 0xFF3A4A, 0xFF2F9E]
    top = ramp_emit([(0, cols[0]), (0.5, cols[1]), (1, cols[2])], 13, 0, -1.4, 1.4)
    prism([(-1.4, 0.2), (1.4, 0.2)] + [(x, f(x)) for x in reversed(xs)], 0.62, (0, 0, 0), gem(0xFF3A5A, 0.07), (90, 0, 0), 0.02)
    for y in (-0.33, 0.33):
        tube([(x, y, f(x)) for x in xs], 0.05, top)
    for i in range(13):
        x = -1.32 + 0.22 * i
        rod((x, 0, 0.22), (x, 0, f(x) - 0.06), 0.018, emit(shade(cols, i / 12), 9), n=10)
    for x in (-0.8, -0.08, 0.62):
        with at((x, -0.36, f(x))):
            sphere(0.135, mat=chrome())
            torus(0.18, 0.03, (0, -0.02, 0), brass(), (90, 0, 0))
            cyl(0.07, 0.06, (0, -0.12, 0), emit(0xFFFFFF, 7), (90, 0, 0), 0.02)
    box((3.05, 0.95, 0.18), (0, 0, 0.11), dark(), bevel=0.05)
    box((3.1, 1.0, 0.05), (0, 0, 0.13), brass(), bevel=0.02)
    light((0, -1.0, 0.6), cols[1], 8, 0.3)
    return dict(az=-22, el=15, wide=1.0)


def eq_2(A):
    """Seven glass tubes, each filled as high as its band is loud."""
    levels = (0.62, 0.95, 0.5, 0.28, 0.72, 1.0, 0.45)
    H, r = 1.75, 0.165
    for i, (v, c) in enumerate(zip(levels, SPECTRUM)):
        with at(((i - 3) * 0.42, 0, 0.3)):
            bowl = [(r * sin(a), r - r * cos(a)) for a in (pi / 2 * k / 10 for k in range(11))]
            lathe(bowl + [(r, H), (r * 1.18, H + 0.02), (r * 1.18, H + 0.05), (r * 0.86, H + 0.05), (r * 0.86, r)] + [(x * 0.86, 0.03 + z * 0.86) for x, z in bowl[::-1]], mat=glass(0xF4F8FF, 0, 1.2), sharp=60)
            top = 0.25 + (H - 0.4) * v
            lathe([(x * 0.8, 0.045 + z * 0.8) for x, z in bowl] + [(r * 0.8, top), (0, top)], mat=emit(c, 6.5), sharp=60)
            sphere(0.045, (0.03, -0.02, top + 0.12), emit(c, 7), n=16)
            sphere(0.028, (-0.05, 0.0, top + 0.24), emit(c, 7), n=16)
        light(((i - 3) * 0.42, -0.45, 0.4), c, 2)
    for z in (0.72, 1.62):
        holes = [[(x + (i - 3) * 0.42, y) for x, y in circle(r * 1.12, 32)] for i in range(7)]
        plate(rrect(3.1, 0.56, 0.1), holes, 0.09, (0, 0, z), steel(), bevel=0.02)
    for s in (-1, 1):
        rod((s * 1.44, 0, 0.1), (s * 1.44, 0, 1.75), 0.06, brass())
        sphere(0.1, (s * 1.44, 0, 1.79), brass())
    box((3.2, 0.85, 0.2), (0, 0, 0.12), dark(), bevel=0.05)
    box((3.25, 0.9, 0.05), (0, 0, 0.12), brass(), bevel=0.02)
    return dict(az=-18, el=13, wide=1.0)


def eq_3(A):
    """A field of six-sided columns, raised here and lowered there."""
    R = 0.235
    for q in range(-3, 4):
        for s in range(-3, 4):
            if abs(q + s) > 3:
                continue
            x, y = R * 1.5 * q * 1.06, R * math.sqrt(3) * (s + q / 2) * 1.06
            d1, d2 = math.hypot(x + 0.45, y - 0.35), math.hypot(x - 0.65, y + 0.15)
            h = 0.4 + 1.55 * math.exp(-((d1 / 0.42) ** 2)) + 0.95 * math.exp(-((d2 / 0.36) ** 2))
            c = shade([0x0F3BFF, 0x0FA8FF, 0x1FFFE0], (h - 0.4) / 1.4)
            glow = 3 + 7 * min(1, (h - 0.4) / 1.4)
            prism(ngon(6, R * 0.96), h, (x, y, 0.2 + h / 2), dark(), bevel=0.02)
            prism(ngon(6, R * 0.93), 0.07, (x, y, 0.22 + h), emit(c, glow), bevel=0.0)
            prism(ngon(6, R * 0.97), 0.13, (x, y, 0.3 + h), gem(c, 0.15 * glow), bevel=0.028)
    prism(ngon(6, 1.62, 30), 0.2, (0, 0, 0.1), dark(), bevel=0.05)
    prism(ngon(6, 1.66, 30), 0.06, (0, 0, 0.12), brass(), bevel=0.02)
    light((0, -1.3, 1.6), 0x1FC8FF, 10, 0.3)
    return dict(az=-20, el=27)


# --- Filter ------------------------------------------------------------------


def filter_1(A):
    """A funnel: beads of every colour go in, only blue comes out."""
    wall = [(1.06, 2.25), (0.98, 2.12), (0.2, 1.25), (0.15, 1.12), (0.13, 0.72), (0.17, 0.72), (0.19, 1.1), (0.25, 1.22), (1.03, 2.08), (1.1, 2.24), (1.06, 2.25)]
    lathe(wall, mat=glass(0xE8F6FF, 0, 1.18), sharp=180)
    torus(1.08, 0.045, (0, 0, 2.25), brass())
    torus(0.42, 0.04, (0, 0, 1.44), brass())
    rod((0.42, 0.0, 1.44), (0.95, 0.45, 1.44), 0.04, brass())
    rod((0.95, 0.45, 0.1), (0.95, 0.45, 1.7), 0.05, chrome())
    sphere(0.08, (0.95, 0.45, 1.72), brass())
    random.seed(11)
    placed = []
    for _ in range(4000):
        z = random.uniform(1.5, 2.55)
        lim = (0.2 + 0.78 * (min(z, 2.12) - 1.25) / 0.87) - 0.19 if z < 2.12 else 0.92 - (z - 2.12) * 1.75
        a, d = random.uniform(0, TAU), lim * math.sqrt(random.random())
        p, r = Vector((d * cos(a), d * sin(a), z)), random.choice((0.12, 0.14, 0.16))
        if lim > 0 and all((p - q).length > (r + s) * 0.96 for q, s in placed):
            placed.append((p, r))
    for i, (p, r) in enumerate(placed):
        c = SPECTRUM[i % 7]
        sphere(r, p, gem(c, 0.5), n=32)
        sphere(r * 0.45, p, emit(c, 8), n=16)
    rod((0, 0, 0.45), (0, 0, 1.3), 0.062, emit(A, 11))
    sphere(0.12, (0, 0, 0.72), emit(A, 9), n=24)
    lathe([(0, 0.14), (0.5, 0.14), (0.6, 0.3), (0.62, 0.62), (0.57, 0.62), (0.55, 0.32), (0.46, 0.2), (0, 0.2)], mat=glass(0xE8F6FF, 0, 1.2), sharp=60)
    lathe([(0, 0.21), (0.44, 0.21), (0.53, 0.33), (0.54, 0.44), (0, 0.47)], mat=emit(A, 6), sharp=60)
    prism(rrect(2.1, 1.4, 0.2), 0.12, (0.1, 0.05, 0.06), dark(), bevel=0.04)
    light((0, -0.8, 0.5), A, 10, 0.2)
    return dict(az=-14, el=14, fill=0.84)


def filter_2(A):
    """A valve on a glass pipe: a flood on one side, a trickle on the other."""
    red = paint(0xFF0F1E, 0.16, 1.0)
    z0 = 0.86
    with at((0, 0, z0), (0, 90, 0)):
        for s in (-1, 1):
            lathe([(0.29, -0.48), (0.33, -0.48), (0.33, 0.48), (0.29, 0.48), (0.29, -0.48)], (0, 0, s * 0.95), glass(0xE8F6FF, 0, 1.25))
            for q in (0.42, 1.46):
                cyl(0.45, 0.13, (0, 0, s * q), steel(), bevel=0.025)
                for k in range(8):
                    a = TAU * k / 8 + 0.2
                    cyl(0.045, 0.19, (0.385 * cos(a), 0.385 * sin(a), s * q), brass(), n=6, bevel=0.01)
        cyl(0.27, 0.92, (0, 0, -0.95), emit(A, 4.5), bevel=0)
        cyl(0.06, 0.92, (0, 0, 0.95), emit(A, 9), bevel=0)
    sphere(0.47, (0, 0, z0), dark(), scale=(0.95, 1, 1))
    lathe([(0.3, 1.22), (0.24, 1.45), (0.3, 1.5), (0.3, 1.6), (0.16, 1.66), (0.1, 1.8), (0, 1.8)], mat=brass())
    rod((0, 0, 1.6), (0, 0, 1.95), 0.06, chrome())
    with at((0, 0, 1.98), (24, 0, 12)):
        torus(0.76, 0.095, mat=red)
        for k in range(5):
            a = TAU * k / 5
            rod((0.14 * cos(a), 0.14 * sin(a), 0), (0.72 * cos(a), 0.72 * sin(a), 0), 0.062, red)
        cyl(0.2, 0.17, (0, 0, 0.02), red, bevel=0.04)
        cyl(0.12, 0.12, (0, 0, 0.12), brass(), n=6, bevel=0.02)
    for s in (-1, 1):
        box((0.3, 0.7, 0.34), (s * 1.46, 0, 0.27), dark(), bevel=0.05)
    box((3.35, 0.95, 0.12), (0, 0, 0.06), black(), bevel=0.04)
    light((-0.95, -0.9, 0.7), A, 10, 0.2)
    return dict(az=-20, el=20, wide=1.02, fill=0.82)


def filter_3(A):
    """A lens iris closing on violet light."""
    n, ro = 8, 0.36
    with at((0, 0, 1.42), (90, 0, 0)):
        lathe([(1.02, -0.45), (1.22, -0.45), (1.22, 0.1), (1.16, 0.2), (1.0, 0.2), (0.96, 0.05), (0.96, -0.4), (1.02, -0.45)], mat=dark(), n=128)
        torus(1.1, 0.045, (0, 0, 0.21), brass())
        torus(0.985, 0.022, (0, 0, 0.16), emit(A, 9))
        for i in range(48):
            with at(rot=(0, 0, 7.5 * i)):
                box((0.05, 0.075, 0.3), (1.22, 0, -0.18), black(), bevel=0.015)
        cyl(0.95, 0.03, (0, 0, -0.34), emit(A, 7), bevel=0)
        sphere(0.24, (0, 0, -0.1), emit(mix(A, 0xFFFFFF, 0.35), 15))
        t = ro * math.tan(pi / n)
        blade = metal(0xB9A6F0, 0.36)
        for i in range(n):
            with at(rot=(0, 0, 360 / n * i)), at((ro, 0, 0), (6, 0, 0)), at((-ro, 0, 0)):
                out = [(0.95 * cos(rad(a)), 0.95 * sin(rad(a))) for a in range(-40, 66, 6)]
                prism([(ro, -t * 1.0)] + out + [(ro, t * 3.4)], 0.022, mat=blade, bevel=0.006)
                rod((ro, -t, 0.014), (ro, t * 1.15, 0.014), 0.022, emit(A, 9), n=10)
                cyl(0.04, 0.05, (0.84, 0.1, 0.02), brass(), bevel=0.01, n=20)
    prism([(-0.5, 0.1), (0.5, 0.1), (0.3, 0.36), (-0.3, 0.36)], 0.5, (0, 0.12, 0), brass(), (90, 0, 0), 0.03)
    prism(rrect(1.7, 1.0, 0.2), 0.14, (0, 0.05, 0.07), dark(), bevel=0.04)
    light((-0.6, -1.5, 1.9), 0xB9A6F0, 30, 0.35)
    light((0, -0.6, 1.42), A, 9, 0.2)
    return dict(az=-22, el=9)


# --- Reverb ------------------------------------------------------------------


def _lancet(w, h, k=8):
    """A pointed arch, its foot at the origin."""
    r = w * 1.05
    a1 = math.acos((r - w / 2) / r)
    s = h - r * sin(a1)
    right = [(w / 2 - r + r * cos(a1 * i / k), s + r * sin(a1 * i / k)) for i in range(k + 1)]
    return [(-w / 2, 0), (w / 2, 0)] + right + [(-x, z) for x, z in right[-2::-1]]


def reverb_1(A):
    """A cathedral of violet glass, lit from inside."""
    wall, warm = gem(0x6A1FFF, 0.09, deep=0.85), 0xFFA21F
    lit = emit(warm, 5.5)
    stone = metal(0x6C6488, 0.34, coat=0.3)
    prism([(-0.62, 0.15), (0.62, 0.15), (0.62, 1.35), (0, 2.05), (-0.62, 1.35)], 1.9, (0, 0.7, 0), wall, (90, 0, 0), 0.03)
    for y in (-0.27, 1.67):
        tube([(-0.66, y, 1.33), (0, y, 2.09), (0.66, y, 1.33)], 0.035, brass())
    rod((0, -0.27, 2.09), (0, 1.67, 2.09), 0.035, brass())
    prism(_lancet(0.5, 0.88), 0.08, (0, -0.27, 0.15), lit, (90, 0, 0), 0.01)
    tube([(x, -0.32, z + 0.15) for x, z in _lancet(0.54, 0.92)[1:] + [(-0.27, 0)]], 0.035, brass())
    for k in (-1, 1):
        rod((k * 0.09, -0.33, 0.15), (k * 0.09, -0.33, 0.85), 0.014, black(), n=8)
    with at((0, -0.29, 1.4), (90, 0, 0)):
        cyl(0.24, 0.06, mat=emit(0xFF2F9E, 8), bevel=0.01)
        torus(0.25, 0.035, (0, 0, 0.03), brass())
        torus(0.1, 0.018, (0, 0, 0.04), brass())
        for i in range(8):
            a = TAU * i / 8
            rod((0.1 * cos(a), 0.1 * sin(a), 0.04), (0.24 * cos(a), 0.24 * sin(a), 0.04), 0.012, brass(), n=8)
    for s in (-1, 1):
        x = s * 0.88
        box((0.5, 0.5, 1.78), (x, -0.05, 1.02), stone, bevel=0.03)
        for z, h in ((0.35, 0.6), (1.15, 0.55)):
            prism(_lancet(0.2, h), 0.06, (x, -0.3, z), lit, (90, 0, 0), 0.008)
            with at((x - 0.26 if s < 0 else x + 0.26, -0.05, z), (0, 0, 90)):
                prism(_lancet(0.2, h), 0.06, mat=lit, rot=(90, 0, 0), bevel=0.008)
        box((0.6, 0.6, 0.09), (x, -0.05, 1.95), brass(), bevel=0.02)
        cyl(0.36, 1.05, (x, -0.05, 2.52), gem(0x8A2BFF, 0.12, deep=0.85), n=8, r2=0.012, bevel=0)
        rod((x, -0.05, 2.0), (x, -0.05, 2.8), 0.07, emit(0xB03CFF, 9), r2=0.01)
        sphere(0.05, (x, -0.05, 3.07), brass())
        for i in range(4):
            prism(_lancet(0.24, 0.72), 0.05, (s * 0.64, 0.42 + 0.36 * i, 0.4), lit, (90, 0, 90), 0.008)
    for i in range(3):
        box((2.7 - 0.2 * i, 2.7 - 0.2 * i, 0.06), (0, 0.55, 0.03 + 0.06 * i), dark(), bevel=0.02)
    light((0, -0.9, 0.6), warm, 9, 0.2)
    light((0, 0.8, 1.0), 0x7A2BFF, 20, 0.3)
    return dict(az=-27, el=13, fill=0.86)


def reverb_2(A):
    """A spring tank: three coils ringing in a steel tray."""
    with at((0, 0.35, 0.1), (42, 0, 0)):
        with at((0, 0.85, 0.2)):
            prism(rrect(2.95, 1.75, 0.12), 0.09, (0, 0, -0.13), steel(), bevel=0.02)
            plate(rrect(2.95, 1.75, 0.12), [rrect(2.72, 1.52, 0.08)], 0.44, (0, 0, 0.06), brushed(0xA8B2C4), bevel=0.02)
            prism(rrect(2.7, 1.5, 0.08), 0.02, (0, 0, -0.07), paint(0x05070A, 0.08, 1.0), bevel=0)
            for s in (-1, 1):
                box((0.24, 1.42, 0.3), (s * 1.2, 0, 0.09), dark(), bevel=0.03)
            for k in range(3):
                y = (k - 1) * 0.46
                for s in (-1, 1):
                    cyl(0.17, 0.1, (s * 1.05, y, 0.12), brass(), (0, 90, 0), 0.02)
                pts = []
                for i in range(401):
                    t = i / 400
                    a = TAU * 14 * t
                    y1 = 0.05 * sin(pi * t) * sin(TAU * 1.5 * t + k * 2)
                    pts.append((-1.0 + 2.0 * t, y + y1 + 0.135 * cos(a), 0.14 + 0.135 * sin(a)))
                tube(pts, 0.024, emit(A, 6), res=4)
            for x in (-1.38, 1.38):
                for y in (-0.78, 0.78):
                    screw(0.05, (x, y, 0.29))
    box((2.3, 0.7, 0.12), (0, 0.65, 0.06), black())
    light((0, -0.9, 1.4), A, 7, 0.3)
    return dict(az=-22, el=20, wide=1.0)


def reverb_3(A):
    """A crystal bell, still ringing."""
    outer = smooth([(0.0, 2.2, 0), (0.3, 2.16, 0), (0.47, 1.95, 0), (0.54, 1.55, 0), (0.64, 1.15, 0), (0.84, 0.82, 0), (0.98, 0.7, 0)], 6)
    prof = [(p.x, p.y) for p in outer]
    inner = [(max(0, x - 0.085), z - (0.08 if x < 0.4 else 0.0)) for x, z in prof][::-1]
    lathe(prof + [(0.98, 0.64), (0.9, 0.64)] + inner, mat=gem(A, 0.16, deep=0.9), sharp=60)
    for r, z in ((0.99, 0.68), (0.6, 1.3), (0.505, 1.8)):
        torus(r, 0.034, (0, 0, z), brass())
    rod((0, 0, 2.0), (0, 0, 0.8), 0.03, emit(A, 8))
    sphere(0.2, (0, 0, 0.72), emit(A, 16))
    torus(0.15, 0.05, (0, 0, 2.33), brass(), (90, 0, 0))
    # The frame it hangs in.
    for s in (-1, 1):
        beam((s * 1.3, 0, 0.1), (s * 1.12, 0, 2.55), 0.15, dark(), 0.03)
        box((0.36, 0.8, 0.14), (s * 1.3, 0, 0.1), brass(), bevel=0.04)
    box((2.75, 0.24, 0.2), (0, 0, 2.6), dark(), bevel=0.05)
    for x in (-1.3, 1.3):
        sphere(0.13, (x, 0, 2.6), brass())
    for k in range(3):
        torus(0.42 + 0.4 * k, 0.03 - 0.006 * k, (0, 0, 0.03), emit(A, 11 - 3 * k))
    for s in (-1, 1):
        for k in range(2):
            tube([(s * (0.98 + 0.13 * k + 0.07 * sin(pi * t / 12)), -0.05, 1.05 + 0.055 * t * (1 - 0.1 * k)) for t in range(13)], 0.022, emit(A, 9 - 3 * k), res=4)
    light((0, -0.6, 0.35), A, 12, 0.2)
    return dict(az=-16, el=9, fill=0.82)


# --- Delay -------------------------------------------------------------------


def delay_1(A):
    """Doorway behind doorway, each a little further and a little dimmer."""
    cols = [0x1FF0FF, 0x1F9BFF, 0x2F4DFF, 0x5A2BFF]
    n = 8
    for i in range(n):
        s = 0.8**i
        c = shade(cols, i / (n - 1))
        with at((0.42 * (1 - s), 0.5 * i, 1.3 + 0.1 * (1 - s)), (90, 0, 0), s):
            plate(rrect(2.35, 2.35, 0.32), [rrect(1.95, 1.95, 0.22)], 0.2, (0, 0, 0), metal(0x5A6480, 0.26, coat=0.4), bevel=0.035)
            tube([(x, y, 0.1) for x, y in rrect(1.93, 1.93, 0.21)], 0.05, emit(c, 7), closed=True)
            if i == 0:
                tube([(x, y, 0) for x, y in rrect(2.37, 2.37, 0.33)], 0.03, brass(), closed=True)
    sphere(0.09, (0.42 * (1 - 0.8**8), 4.0, 1.4), emit(0xFFFFFF, 14))
    for x in (-0.85, 0.85):
        box((0.3, 0.55, 0.16), (x, 0, 0.08), dark(), bevel=0.04)
    light((0, -0.7, 0.8), cols[0], 9, 0.3)
    return dict(az=-12, el=7, fill=0.84, stop=11)


def delay_2(A):
    """A ring of lamps, each repeating the last one more quietly."""
    n = 11
    cyl(1.42, 0.18, (0, 0, 0.09), dark(), bevel=0.05, n=128)
    torus(1.42, 0.045, (0, 0, 0.1), brass())
    cyl(1.3, 0.03, (0, 0, 0.18), paint(0x070506, 0.07, 1.0), bevel=0.005, n=128)
    r = 0.2
    bulb = [(p.x, p.y) for p in smooth([(0.09, 0.12, 0), (0.1, 0.2, 0), (r * 0.95, 0.42, 0), (r, 0.56, 0), (r * 0.7, 0.72, 0), (0, 0.78, 0)], 5)]
    for i in range(n):
        a = rad(-128 + 360 / 12 * i)
        v = 0.66**i
        with at((1.06 * cos(a), 1.06 * sin(a), 0.2)):
            cyl(0.13, 0.14, (0, 0, 0.06), brass(), bevel=0.02)
            c = mix(A, 0xFF1A2A, min(1, i / 5))
            lathe(bulb, mat=gem(c, 0.7 * v) if i < 6 else glass(0xFFD8C8, 0, 1.15), sharp=180)
            tube([(-0.05, 0, 0.12), (-0.07, 0, 0.45), (0, 0, 0.6), (0.07, 0, 0.45), (0.05, 0, 0.12)], 0.03, emit(c, 13 * v + 0.4))
            if i < 5:
                sphere(0.12, (0, 0, 0.5), emit(c, 11 * v))
                light((0, 0, 0.55), c, 9 * v, 0.1)
    torus(1.06, 0.018, (0, 0, 0.2), emit(A, 4), arc=(-128, 172))
    lathe([(0.42, 0.18), (0.4, 0.3), (0.3, 0.36), (0, 0.38)], mat=dark())
    torus(0.34, 0.03, (0, 0, 0.36), brass())
    sphere(0.12, (0, 0, 0.42), brass())
    return dict(az=-10, el=33)


def delay_3(A):
    """A ball bouncing away, every hop lower than the one before."""
    x, w, h = -1.6, 1.15, 1.85
    z0 = 0.24
    box((3.3, 0.85, 0.16), (0, 0, 0.08), dark(), bevel=0.05)
    box((3.35, 0.9, 0.05), (0, 0, 0.09), brass(), bevel=0.02)
    box((3.1, 0.68, 0.02), (0, 0, 0.165), paint(0x070805, 0.06, 1.0), bevel=0)
    hop = 0
    while hop < 5:
        c = mix(A, 0x2FFF6A, hop / 5)
        first = 0.5 if hop == 0 else 0.0
        arc = [(x + w * t, 0, z0 + h * 4 * t * (1 - t)) for t in (first + (1 - first) * i / 40 for i in range(41))]
        neon(arc, 0.085 * 0.86**hop, c, 9 * 0.88**hop, 0.45, res=8)
        x += w
        torus(0.17 * 0.85**hop, 0.028, (x, 0, 0.18), emit(c, 11 * 0.8**hop))
        torus(0.28 * 0.85**hop, 0.016, (x, 0, 0.18), emit(c, 6 * 0.8**hop))
        w, h, hop = w * 0.72, h * 0.6, hop + 1
        if x + w > 1.6:
            break
    t = 0.5
    with at((-1.6 + 1.15 * t, 0, z0 + 1.85)):
        sphere(0.44, mat=gem(A, 0.1), n=64)
        sphere(0.2, mat=emit(A, 11))
        torus(0.445, 0.03, mat=chrome(), rot=(70, 20, 0))
        light((0.3, -0.6, 0), A, 8, 0.2)
    return dict(az=-12, el=12, wide=1.02, fill=0.8)


# --- Distortion --------------------------------------------------------------


def _bolt(a, b, r, m, amp=0.12, n=9):
    a, b = Vector(a), Vector(b)
    L = (b - a).length
    pts = [a.lerp(b, i / n) + (Vector([random.uniform(-1, 1) for _ in range(3)]) * amp * L * (0 < i < n)) for i in range(n + 1)]
    tube(pts, r, m, res=3, radii=[1 - 0.7 * i / n for i in range(n + 1)])
    return pts


def distortion_1(A):
    """A coil throwing lightning."""
    random.seed(31)
    foot(0.95, A, 0.2)
    copper = metal(0xFF8A4A, 0.2, 0.06)
    cyl(0.36, 1.5, (0, 0, 1.0), copper, bevel=0)
    for k in range(34):
        torus(0.365, 0.022, (0, 0, 0.32 + 0.042 * k), copper, n=48, m=8)
    for k in range(4):
        torus(0.58 + 0.09 * k, 0.034, (0, 0, 0.32 + 0.05 * k), copper)
    for z in (0.27, 1.77):
        cyl(0.43, 0.09, (0, 0, z), black(), bevel=0.02)
    torus(0.58, 0.24, (0, 0, 2.0), chrome())
    cyl(0.5, 0.08, (0, 0, 2.0), chrome())
    sphere(0.13, (0, 0, 2.28), brass())
    hot, dim = emit(mix(A, 0xFFFFFF, 0.55), 18), emit(A, 12)
    for a, e, L in ((200, 38, 1.0), (165, 5, 0.85), (225, -28, 1.05), (270, 60, 0.75), (300, 30, 1.0), (345, 48, 1.0), (15, 8, 0.85), (-40, -30, 1.05), (90, 65, 0.8), (240, 12, 0.95)):
        a, e = rad(a), rad(e)
        d = Vector((cos(a) * cos(e), sin(a) * cos(e), sin(e)))
        p = Vector((0.6 * cos(a), 0.6 * sin(a), 2.0)) + d * 0.2
        pts = _bolt(p, p + d * L * 0.72, 0.05, hot)
        for q in (3, 5):
            f = d + Vector([random.uniform(-0.8, 0.8) for _ in range(3)])
            _bolt(pts[q], pts[q] + f * L * 0.3, 0.028, dim, 0.14, 5)
    light((0, -1.1, 2.3), A, 18, 0.2)
    light((-0.5, -1.3, 1.0), 0xFFD0A0, 14, 0.3)
    return dict(az=-20, el=10, fill=0.86, bloom=1.2)


def distortion_2(A):
    """A volcano on a plinth, clipping."""
    random.seed(5)

    def f(i, j):
        a, t = TAU * i / 140, j / 44
        r = 0.36 + 1.12 * (1 - t) ** 1.55
        z = 0.16 + 1.42 * t
        q = noise.noise(Vector((cos(a) * 1.7, sin(a) * 1.7, t * 2.4))) * 0.2 + noise.noise(Vector((cos(a) * 5, sin(a) * 5, t * 6))) * 0.08
        r += q * (0.45 + 0.6 * (1 - t))
        return (r * cos(a), r * sin(a), z + 0.09 * noise.noise(Vector((cos(a) * 2, sin(a) * 2, 7))) * t)

    _finish(grid_mesh(f, 140, 45, True), lava(A, 2.2, 0.05, 11, 0x15110F, seed=2.0), (0, 0, 0), (0, 0, 0), sharp=50)
    cyl(0.4, 0.1, (0, 0, 1.47), emit(0xFFB01F, 18), bevel=0)
    for k in range(5):
        a = rad(-150 + 34 * k + random.uniform(-8, 8))
        pts = []
        for i in range(24):
            t = 1 - i / 23 * random.uniform(0.98, 1.0) * (0.95 if k % 2 else 0.7)
            r = 0.38 + 1.12 * (1 - t) ** 1.55 + 0.04
            b = a + 0.12 * sin(i * 0.6 + k)
            pts.append((r * cos(b), r * sin(b), 0.2 + 1.36 * t))
        tube(pts, 0.062, emit(0xFF6A12, 12), radii=[1.2 - 0.6 * i / 23 for i in range(24)])
    for i in range(50):
        a, v = random.uniform(0, TAU), random.random()
        u = random.uniform(0.15, 1.0)
        d = 0.85 * u * (0.25 + v)
        z = 1.55 + 1.3 * (1.7 * u - 1.1 * u * u) * (1.25 - 0.5 * v)
        p, q = Vector((d * cos(a), d * sin(a), z)), Vector((cos(a) * 0.5, sin(a) * 0.5, 1.4 - 2.0 * u))
        r = random.uniform(0.022, 0.06)
        sphere(r, p, emit(shade([0xFFC21F, 0xFF6A12, 0xFF2A12], u), 9), n=12)
        tube([p - q * 0.02 * i for i in range(6)], r * 0.9, emit(0xFF6A12, 6), radii=[1 - i / 6 for i in range(6)], res=2)
    for k in range(17):
        a, d, h = TAU * k * 0.382, 0.25 + 0.75 * ((k * 7) % 17) / 16, random.uniform(0.75, 1.15)
        pts = [(cos(a) * d * t, sin(a) * d * t, 1.5 + h * (3.4 * t - 3.0 * t * t)) for t in (i / 20 for i in range(21))]
        tube(pts, 0.075, emit(shade([0xFFB01F, 0xFF6A12], d), 7), radii=[1.1 - i / 20 for i in range(21)], res=3)
    prism(ngon(8, 1.72, 22.5), 0.18, (0, 0, 0.09), dark(), bevel=0.05)
    prism(ngon(8, 1.76, 22.5), 0.06, (0, 0, 0.1), brass(), bevel=0.02)
    light((0, -0.6, 2.1), A, 24, 0.2)
    light((0, -1.5, 0.5), A, 8, 0.3)
    return dict(az=-20, el=15, bloom=1.1, fill=0.84)


def distortion_3(A):
    """A perfect ball, crushed into fewer and fewer bits."""
    random.seed(14)
    R = 1.02
    with at((0, 0, 1.42), (0, -14, 12)):
        n = 64
        half = [(R * sin(a), R * cos(a)) for a in (pi / 2 * i / 24 for i in range(25))] + [(0, 0)]
        lathe(half, (-0.06, 0, 0), gem(A, 0.05), (0, -90, 0), n=n, sharp=40)
        sphere(0.32, (-0.42, 0, 0), emit(A, 9))
        torus(R + 0.005, 0.035, (-0.06, 0, 0), brass(), (0, 90, 0))
        s = 0.255
        for i in range(0, 6):
            for j in range(-4, 5):
                for k in range(-4, 5):
                    p = Vector(((i + 0.55) * s, j * s, k * s))
                    if p.length > R + 0.02 or p.length < R - 0.36:
                        continue
                    t = p.x / R
                    if random.random() < 0.42 * t:
                        continue
                    out = p * (1 + 0.42 * t * t * random.uniform(0.3, 1.1))
                    lit = random.random() < 0.34
                    box((s * 0.9,) * 3, out, emit(A, 5) if lit else metal(0x5C6670, 0.24, coat=0.5), bevel=0.022)
        for _ in range(16):
            y, z, x = random.uniform(-0.8, 0.8), random.uniform(-0.8, 0.8), random.uniform(1.05, 1.6)
            q = random.uniform(0.05, 0.13)
            box((q,) * 3, (x, y, z), emit(A, 8) if random.random() < 0.6 else steel(), bevel=0.01)
        sphere(0.5, (0.2, 0, 0), emit(A, 3))
    foot(0.62, A)
    light((-0.2, -1.4, 1.2), A, 8, 0.2)
    return dict(az=-10, el=10, fill=0.82)


# --- Modulation --------------------------------------------------------------


def modulation_1(A):
    """A pair of horns whirling on a shaft."""
    horn = metal(0x8FA6C8, 0.2, coat=0.5)
    with at((0, 0, 1.62), (0, 0, -58)):
        for s in (0, 180):
            with at(rot=(0, 0, s)), at(rot=(0, 90, 0)):
                prof = [(p.x, p.y) for p in smooth([(0.13, 0.1, 0), (0.15, 0.4, 0), (0.24, 0.75, 0), (0.42, 1.02, 0), (0.62, 1.18, 0)], 6)]
                lathe(prof + [(x - 0.035, z) for x, z in prof[::-1]], mat=horn, sharp=60)
                torus(0.61, 0.04, (0, 0, 1.18), brass())
                lathe([(0.36, 1.05), (0.18, 0.8), (0, 0.7)], mat=emit(A, 8), sharp=180)
        sphere(0.27, mat=brass())
        cyl(0.13, 0.6, (0, 0, 0), chrome())
        for k, z in enumerate((-0.42, 0.0, 0.42)):
            for s in (0, 180):
                torus(1.42, 0.03, (0, 0, z), emit(A, 9 - 2 * abs(k - 1)), arc=(30 + s, 118 + s - 12 * abs(k - 1)), n=48)
    cyl(0.1, 1.2, (0, 0, 0.8), chrome())
    lathe([(0.52, 0.3), (0.52, 0.38), (0.42, 0.44), (0.52, 0.5), (0.52, 0.58), (0, 0.58)], mat=brass())
    torus(0.44, 0.035, (0, 0, 0.44), emit(A, 9))
    prism(rrect(1.7, 1.7, 0.3), 0.26, (0, 0, 0.13), dark(), bevel=0.05)
    prism(rrect(1.75, 1.75, 0.32), 0.06, (0, 0, 0.14), brass(), bevel=0.02)
    light((0, -1.2, 1.2), A, 8, 0.3)
    return dict(az=-12, el=17, wide=1.02)


def modulation_2(A):
    """A lava lamp."""
    prof = [(p.x, p.y) for p in smooth([(0.44, 0.92, 0), (0.58, 1.18, 0), (0.6, 1.5, 0), (0.5, 2.05, 0), (0.33, 2.6, 0)], 8)]
    lathe([(0, 0.92)] + prof + [(0, 2.6)], mat=gem(0x7A1FFF, 0.07, ior=1.08, deep=0.7), sharp=60)
    base = [(0, 0), (0.72, 0), (0.72, 0.06), (0.42, 0.55), (0.34, 0.62), (0.34, 0.68), (0.5, 0.95), (0.5, 1.0), (0, 1.0)]
    lathe(base, mat=metal(0x8A7FB0, 0.24, coat=0.4))
    torus(0.355, 0.04, (0, 0, 0.65), brass())
    torus(0.68, 0.03, (0, 0, 0.07), emit(A, 9))
    lathe([(0.36, 2.55), (0.37, 2.62), (0.2, 3.0), (0.14, 3.04), (0, 3.05)], mat=metal(0x8A7FB0, 0.24, coat=0.4))
    torus(0.365, 0.03, (0, 0, 2.58), brass())
    m = ramp_emit([(0, 0xFFA01F), (0.5, 0xFF4A1F), (1, 0xFF1F7E)], 4.5, 2, 1.0, 2.5)
    mb = bpy.data.metaballs.new("blobs")
    mb.resolution = mb.render_resolution = 0.03
    mb.threshold = 0.6
    for x, y, z, r, sq in ((0, 0, 1.0, 0.46, 0.45), (-0.12, -0.08, 1.52, 0.27, 1.1), (0.22, -0.05, 1.8, 0.15, 1.0), (-0.05, -0.05, 2.12, 0.21, 1.25), (0.08, -0.05, 2.46, 0.11, 1.0), (0.3, -0.1, 1.38, 0.13, 1.0)):
        e = mb.elements.new(type="ELLIPSOID")
        e.co, e.radius = (x, y, z), r * 1.5
        e.size_x, e.size_y, e.size_z = 1.0, 1.0, sq
    mb.materials.append(m)
    ob = bpy.data.objects.new("blobs", mb)
    bpy.context.scene.collection.objects.link(ob)
    light((0, -1.0, 1.4), A, 3, 0.3)
    return dict(az=-20, el=8, fill=0.86)


def modulation_3(A):
    """Two waves wound around each other."""
    B, C = 0xFF8A1A, 0x0FD0FF
    H, turns, n = 2.7, 1.6, 120
    P = lambda t, s: Vector((0.6 * cos(TAU * turns * t + s + 0.5), 0.6 * sin(TAU * turns * t + s + 0.5), 0.3 + H * t))
    for s, c in ((0, B), (pi, C)):
        neon([P(i / n, s) for i in range(n + 1)], 0.13, c, 7, 0.45, res=8)
        for t in (0, 1):
            sphere(0.17, P(t, s), brass())
    for i in range(15):
        t = (i + 0.5) / 15
        a, b = P(t, 0), P(t, pi)
        d = (b - a).normalized()
        rod(a + d * 0.1, b - d * 0.1, 0.032, chrome())
        m = (a + b) / 2
        rod(m - d * 0.07, m + d * 0.07, 0.065, brass(), bevel=0.012)
    lathe([(0, 0), (0.98, 0), (0.98, 0.1), (0.82, 0.2), (0, 0.2)], mat=dark())
    torus(0.9, 0.028, (0, 0, 0.15), brass())
    light((-0.9, -0.8, 1.5), B, 3, 0.2)
    light((0.9, -0.8, 1.5), C, 3, 0.2)
    return dict(az=-10, el=10, fill=0.86)


# --- Pitch -------------------------------------------------------------------


def pitch_1(A):
    """A spiral stair, a colour higher with every step."""
    n = 14
    cyl(0.17, 2.75, (0, 0, 1.45), chrome())
    sphere(0.22, (0, 0, 2.9), brass())
    for i in range(n):
        t = i / (n - 1)
        a = -210 + 31 * i
        z = 0.32 + 0.172 * i
        c = shade(SPECTRUM, t)
        prism(wedge(0.15, 1.12, a, a + 33), 0.045, (0, 0, z - 0.035), emit(c, 5), bevel=0.006)
        prism(wedge(0.13, 1.18, a - 0.5, a + 34), 0.1, (0, 0, z + 0.035), gem(c, 0.2), bevel=0.02)
        q = rad(a + 16)
        rod((1.08 * cos(q), 1.08 * sin(q), z + 0.05), (1.08 * cos(q), 1.08 * sin(q), z + 0.42), 0.018, brass(), n=10)
    rail = [(1.08 * cos(rad(-194 + 31 * i / 4)), 1.08 * sin(rad(-194 + 31 * i / 4)), 0.74 + 0.172 * i / 4) for i in range(4 * (n - 1) + 1)]
    tube(rail, 0.036, brass())
    lathe([(0, 0), (1.25, 0), (1.25, 0.1), (1.12, 0.18), (0, 0.18)], mat=dark())
    torus(1.18, 0.028, (0, 0, 0.14), brass())
    return dict(az=-16, el=17, fill=0.88)


def pitch_2(A):
    """Glass pan pipes, breath glowing in every one."""
    pipe = gem(A, 0.05, ior=1.2)
    n = 8
    with at((0, 0, 0.1), (-8, 0, 0)):
        for i in range(n):
            x = (i - (n - 1) / 2) * 0.315
            y = 0.05 * (abs(i - 3.5) ** 1.3) * -0.35
            L = 2.4 * 0.865**i
            z1 = 2.62
            with at((x, y, 0)):
                lathe([(0.0, z1 - L - 0.05), (0.09, z1 - L - 0.03), (0.15, z1 - L + 0.04), (0.15, z1), (0.115, z1 + 0.01), (0.115, z1 - 0.12), (0, z1 - 0.12)], mat=pipe)
                rod((0, 0, z1 - L + 0.16), (0, 0, z1 - 0.2), 0.055, emit(A, 7))
                cyl(0.11, 0.02, (0, 0, z1 - 0.08), emit(A, 14), bevel=0)
                torus(0.135, 0.022, (0, 0, z1), brass())
                torus(0.152, 0.022, (0, 0, z1 - L + 0.1), brass())
                for k in range(3):
                    sphere(0.045 - 0.011 * k, (0.02 * (-1) ** k, 0, z1 + 0.12 + 0.13 * k), emit(A, 9 - 2 * k), n=16)
        for z in (2.2, 1.78):
            box((2.62, 0.09, 0.15), (0, -0.2, z), dark(), bevel=0.03)
            box((2.62, 0.09, 0.15), (0, 0.17, z), dark(), bevel=0.03)
            for i in range(0, n + 1, 2):
                screw(0.045, ((i - 4) * 0.315, -0.25, z), (90, 0, 0), brass())
    with at((0.55, 0.16, 0)):
        rod((0, 0, 0.1), (0, 0, 1.75), 0.055, black())
    prism(rrect(2.5, 0.95, 0.2), 0.16, (0, 0.05, 0.08), dark(), bevel=0.05)
    light((0, -0.9, 2.6), A, 5, 0.3)
    light((0.4, -0.9, 0.5), A, 8, 0.3)
    return dict(az=-20, el=15, fill=0.84)


def _note(c, g=0.12, core=13):
    """A pair of quavers under one beam, its left head at the origin."""
    m = gem(c, g)
    for x in (0, 0.92):
        dz = 0.16 * (x > 0)
        with at((x, 0, dz), (0, -20, 0)):
            sphere(0.29, mat=m, scale=(1.2, 0.72, 0.86))
            sphere(0.16, mat=emit(c, core), scale=(1.25, 0.7, 0.8))
        rod((x + 0.29, 0, 0.05 + dz), (x + 0.29, 0, 1.5 + dz), 0.062, m)
        rod((x + 0.29, 0, 0.05 + dz), (x + 0.29, 0, 1.45 + dz), 0.026, emit(c, core))
    prism([(0.23, 1.3), (1.27, 1.48), (1.27, 1.8), (0.23, 1.62)], 0.22, mat=m, rot=(90, 0, 0), bevel=0.03)
    prism([(0.31, 1.4), (1.19, 1.55), (1.19, 1.69), (0.31, 1.54)], 0.09, mat=emit(c, core), rot=(90, 0, 0), bevel=0.01)


def pitch_3(A):
    """One note, lifted twice."""
    for k, c in enumerate((0xFF1F8E, 0xA02BFF, 0x3F5BFF)):
        with at((-1.15 + 1.2 * k - 0.13 * k * k, 0.5 * k, 0.66 + 0.8 * k), scale=0.95 * 0.78**k):
            _note(c, 0.12, 8)
    lathe([(0, 0), (1.05, 0), (1.05, 0.1), (0.9, 0.2), (0, 0.2)], (0, 0.3, 0), dark())
    torus(0.97, 0.028, (0, 0.3, 0.15), brass())
    torus(0.7, 0.026, (0, 0.3, 0.2), emit(A, 9))
    light((-0.3, -0.9, 1.0), A, 4, 0.2)
    return dict(az=-12, el=10, fill=0.86)


# --- Spatial -----------------------------------------------------------------


def spatial_1(A):
    """Headphones, one red ear and one blue."""
    cols = (0xFF1A3A, 0x1F6BFF)
    arch = [(1.02 * cos(a), 0, 1.45 + 1.12 * sin(a)) for a in (pi * i / 60 for i in range(61))]
    with at((0, 0, 0.0)):
        for r, dz, m in ((0.075, 0, dark()), (0.03, 0.09, brass())):
            tube([(x * (1 + dz * 0.6), y, z + dz * 0.7) for x, y, z in arch], r, m, res=8)
        band = [(0.9 * cos(a), 0, 1.45 + 1.0 * sin(a)) for a in (pi * (0.16 + 0.68 * i / 40) for i in range(41))]
        for y in (-0.12, 0, 0.12):
            tube([(x, y, z) for x, _, z in band], 0.095, rubber(0x17181D))
        for s, c in ((-1, cols[0]), (1, cols[1])):
            rod((s * 1.02, 0, 1.5), (s * 1.05, 0, 0.95), 0.05, chrome())
            with at((s * 0.98, 0, 0.92), (0, s * 90 + s * -7, 0), 1.0):
                torus(0.42, 0.17, (0, 0, -0.16), rubber(0x1B1C22), n=96)
                cyl(0.55, 0.24, (0, 0, 0.08), dark(), bevel=0.06)
                torus(0.55, 0.035, (0, 0, 0.13), brass())
                cyl(0.42, 0.12, (0, 0, 0.2), gem(c, 0.25), bevel=0.05)
                cyl(0.34, 0.04, (0, 0, 0.13), emit(c, 10), bevel=0.01)
                torus(0.5, 0.032, (0, 0, 0.21), emit(c, 10))
                cyl(0.13, 0.07, (0, 0, 0.27), chrome(), bevel=0.03)
                cyl(0.32, 0.03, (0, 0, -0.2), emit(c, 9), bevel=0)
            # What each ear hears.
            for k in range(3):
                with at((s * (0.62 - 0.2 * k), 0, 0.92), (0, 90, 0)):
                    torus(0.4 - 0.1 * k, 0.03 - 0.004 * k, mat=emit(c, 8 - 1.5 * k))
            light((s * 1.7, -0.5, 0.8), c, 10, 0.2)
    sphere(0.12, (0, 0, 0.92), emit(0xC05AFF, 14))
    prism(rrect(2.5, 1.2, 0.3), 0.12, (0, 0, 0.06), dark(), bevel=0.04)
    return dict(az=-30, el=11, fill=0.84)


def spatial_2(A):
    """A radar table, its sweep passing over what it has found."""
    with at((0, 0, 0.75), (20, 0, 0)):
        lathe([(0, -0.2), (1.1, -0.2), (1.42, -0.02), (1.42, 0.1), (1.3, 0.14), (1.26, 0.04), (0, 0.04)], mat=dark(), n=128)
        torus(1.36, 0.045, (0, 0, 0.13), brass())
        cyl(1.26, 0.03, (0, 0, 0.04), paint(0x021006, 0.06, 1.0), bevel=0, n=128)
        for r in (0.35, 0.66, 0.97, 1.24):
            torus(r, 0.013, (0, 0, 0.065), emit(A, 3.5))
        for a in range(0, 180, 45):
            q = rad(a)
            rod((-1.24 * cos(q), -1.24 * sin(q), 0.062), (1.24 * cos(q), 1.24 * sin(q), 0.062), 0.008, emit(A, 4), n=8)
        for k in range(15):
            prism(wedge(0.02, 1.23, 38 + 5 * k, 43 + 5 * k, 3), 0.012, (0, 0, 0.072), ghost(A, 2.4, 0.85 * (1 - k / 15) ** 1.2), bevel=0)
        rod((0, 0, 0.1), (1.24 * cos(rad(38)), 1.24 * sin(rad(38)), 0.1), 0.028, emit(A, 16))
        for i in range(36):
            q = TAU * i / 36
            rod((1.29 * cos(q), 1.29 * sin(q), 0.14), (1.42 * cos(q), 1.42 * sin(q), 0.14), 0.012, steel(), n=8)
        for a, d, r, c in ((74, 0.82, 0.13, 0xFF3A12), (-140, 0.76, 0.11, A), (-52, 0.86, 0.13, A), (158, 1.0, 0.09, A)):
            with at((d * cos(rad(a)), d * sin(rad(a)), 0.06)):
                sphere(r, mat=emit(c, 9), scale=(1, 1, 0.7))
                torus(r * 1.7, 0.016, (0, 0, 0.01), emit(c, 7))
        lathe([(0.13, 0.05), (0.12, 0.16), (0, 0.2)], mat=brass())
    lathe([(0, 0), (0.95, 0), (0.95, 0.1), (0.5, 0.26), (0.4, 0.6), (0, 0.6)], mat=dark())
    torus(0.8, 0.026, (0, 0, 0.16), emit(A, 7))
    light((0, -0.8, 1.6), A, 9, 0.3)
    return dict(az=-18, el=27, wide=0.98)


def spatial_3(A):
    """An armillary sphere of gold around a small sun."""
    gold = metal(0xFFB42A, 0.16, 0.05)
    flat = lambda r, w, h: [(r - w, -h), (r + w, -h), (r + w, h), (r - w, h), (r - w, -h)]
    with at((0, 0, 1.62)):
        sphere(0.36, mat=gem(0x1F8BFF, 0.05), n=64)
        sphere(0.17, mat=emit(0x1FA8FF, 10))
        for r, rot in ((1.14, (90, 0, -20)), (1.02, (18, 24, 0)), (0.9, (82, 0, 48))):
            with at(rot=rot):
                lathe(flat(r, 0.035, 0.085), mat=gold, n=128)
                for z in (-0.085, 0.085):
                    torus(r + 0.03, 0.02, (0, 0, z), emit(A, 5))
        with at(rot=(18, 24, 0)):
            for i in range(24):
                q = TAU * i / 24
                box((0.05, 0.03, 0.11), (1.05 * cos(q), 1.05 * sin(q), 0), emit(A, 9) if i % 2 else black(), (0, 0, math.degrees(q)), bevel=0.004)
        with at(rot=(0, 28, 0)):
            rod((0, 0, -1.12), (0, 0, 1.3), 0.035, chrome())
            cyl(0.12, 0.3, (0, 0, 1.4), gold, r2=0.0, bevel=0)
            sphere(0.08, (0, 0, -1.16), gold)
    lathe([(0, 0), (0.72, 0), (0.72, 0.09), (0.55, 0.16), (0.2, 0.2), (0.1, 0.34), (0.17, 0.42), (0.1, 0.5), (0, 0.52)], mat=dark())
    torus(0.64, 0.03, (0, 0, 0.13), gold)
    light((-0.8, -2.2, 1.8), 0xFFE0B0, 26, 0.6)
    return dict(az=-20, el=13, fill=0.86)


# --- Channel -----------------------------------------------------------------


def channel_1(A):
    """One strip out of a big desk: knobs, a fader and its meter."""
    rings = (0xFF2A3C, 0xFFB01F, 0x3FE86A, 0x1FC8FF)
    with at((0, 0.1, 0.12), (74, 0, 0)):
        with at((0, 1.5, 0.12)):
            prism(rrect(1.3, 3.05, 0.1), 0.34, (0, 0, 0), dark(), bevel=0.05)
            prism(rrect(1.16, 2.9, 0.07), 0.04, (0, 0, 0.17), metal(0x1230C8, 0.26, coat=1.0), bevel=0.012)
            for s in (-1, 1):
                box((0.05, 3.0, 0.38), (s * 0.67, 0, 0.0), brass(), bevel=0.018)
            for i, c in enumerate(rings):
                y = 1.17 - 0.41 * i
                x = -0.2 if i % 2 else 0.2
                torus(0.21, 0.022, (x, y, 0.2), emit(c, 10), arc=(-40, 160 + 20 * i), n=48)
                knob(0.155, 0.2, (x, y, 0.19), light=emit(c, 9), cap=paint(vivid(c), 0.2), turn=60 - 40 * i)
                for k in range(2):
                    sphere(0.035, (-x * 1.9, y + 0.07 - 0.14 * k, 0.2), emit(c, 7) if (i + k) % 2 else rubber(), n=16)
            box((0.09, 1.1, 0.03), (-0.2, -0.82, 0.195), rubber(0x030304), bevel=0.01)
            box((0.05, 0.62, 0.03), (-0.2, -1.05, 0.205), emit(A, 9), bevel=0.01)
            prism([(-0.17, 0), (0.17, 0), (0.12, 0.16), (0, 0.12), (-0.12, 0.16)], 0.34, (-0.2, -0.7, 0.21), steel(), (90, 0, 90), 0.03)
            box((0.35, 0.03, 0.03), (-0.2, -0.7, 0.35), emit(A, 12), bevel=0.008)
            for k in range(11):
                c = 0xFF2A3C if k > 9 else 0xFFC21F if k > 7 else 0x2FE85A
                box((0.24, 0.07, 0.04), (0.28, -1.32 + 0.1 * k, 0.2), emit(c, 8) if k < 9 else rubber(0x251010), bevel=0.012)
            for x in (-0.48, 0.48):
                for y in (-1.36, 1.36):
                    screw(0.04, (x, y, 0.195))
    box((1.5, 1.1, 0.16), (0, 0.4, 0.08), black(), bevel=0.05)
    light((0, -1.2, 1.2), A, 6, 0.3)
    return dict(az=-30, el=12, fill=0.88)


def channel_2(A):
    """A rack with four machines in it, one after the other."""
    W, D = 2.2, 1.2
    for x in (-1, 1):
        for y in (-1, 1):
            box((0.13, 0.13, 2.65), (x * (W / 2 + 0.08), y * D / 2, 1.42), dark(), bevel=0.025)
    for z in (0.14, 2.72):
        box((W + 0.42, D + 0.26, 0.13), (0, 0, z), dark(), bevel=0.04)
        box((W + 0.45, D + 0.29, 0.04), (0, 0, z), brass(), bevel=0.015)
    f = -D / 2 - 0.06
    faces = (metal(0x31343D, 0.3, coat=0.5), metal(0x9A1420, 0.26, coat=1.0), metal(0x14409A, 0.26, coat=1.0), metal(0xB4BDCC, 0.26))
    for i, m in enumerate(faces):
        z = 2.35 - 0.62 * i
        box((W, D, 0.52), (0, 0.05, z), black(), bevel=0.02)
        box((W + 0.24, 0.07, 0.56), (0, f, z), m, bevel=0.02)
        for s in (-1, 1):
            tube([(s * 1.07, f, z - 0.17), (s * 1.07, f - 0.13, z - 0.14), (s * 1.07, f - 0.13, z + 0.14), (s * 1.07, f, z + 0.17)], 0.028, chrome())
        with at((0, f - 0.04, z), (90, 0, 0)):
            if i == 0:
                for k in range(16):
                    h = 0.07 + 0.3 * abs(sin(k * 0.55 + 0.4)) * (1 - k / 26)
                    box((0.066, h, 0.03), (-0.75 + 0.1 * k, -0.18 + h / 2, 0), emit(0x1FE0FF, 8), bevel=0.01)
            elif i == 1:
                for k in range(4):
                    knob(0.15, 0.14, (-0.68 + 0.45 * k, 0, 0), light=emit(0xFFB01F, 10), cap=brass(), turn=70 - 45 * k)
                    torus(0.195, 0.014, (-0.68 + 0.45 * k, 0, 0), emit(0xFFB01F, 7), arc=(-40, 220), n=40)
            elif i == 2:
                for s in (-1, 1):
                    prism(rrect(0.72, 0.38, 0.06), 0.03, (s * 0.44, 0, 0), emit(0xFFC46A, 4.5), bevel=0.01)
                    rod((s * 0.44, -0.16, 0.035), (s * 0.44 + (0.2 if s > 0 else -0.12), 0.13, 0.035), 0.014, black(), n=8)
                    prism(rrect(0.78, 0.44, 0.08), 0.02, (s * 0.44, 0, -0.01), chrome(), bevel=0.005)
            else:
                for k in range(5):
                    cyl(0.1, 0.07, (-0.75 + 0.27 * k, 0, 0), emit((0x3FE86A, 0x3FE86A, 0xFFC21F, 0xFF2A3C, 0x3FE86A)[k], 9 if k != 3 else 3), bevel=0.03)
                knob(0.17, 0.16, (0.7, 0, 0), light=emit(0x3FE86A, 10), turn=-30)
    for x in (-0.95, 0.95):
        for y in (-0.45, 0.45):
            cyl(0.13, 0.08, (x, y, 0.04), rubber())
    return dict(az=-28, el=13, fill=0.86)


def channel_3(A):
    """A jack plug, gold, on a cable full of red light."""
    gold = metal(0xFFBE3A, 0.14, 0.05)
    with at((-0.12, 0, 1.02), (0, 17, 0)):
        tip = [(p.x, p.y) for p in smooth([(0.13, 1.3, 0), (0.1, 1.38, 0), (0.17, 1.5, 0), (0.18, 1.58, 0), (0.1, 1.76, 0), (0, 1.84, 0)], 5)]
        lathe([(0, 0.2), (0.19, 0.2), (0.19, 1.2), (0.13, 1.24)] + tip, mat=gold, sharp=50)
        for z in (0.78, 1.0):
            cyl(0.196, 0.065, (0, 0, z), emit(A, 8), bevel=0.01)
        lathe([(0, 0.24), (0.24, 0.24), (0.36, 0.17), (0.4, 0.05), (0.4, -0.5), (0.34, -0.62), (0.22, -0.7), (0, -0.7)], mat=dark())
        for i in range(28):
            with at(rot=(0, 0, 360 / 28 * i)):
                box((0.035, 0.045, 0.4), (0.4, 0, -0.22), black(), bevel=0.012)
        torus(0.4, 0.04, (0, 0, 0.05), gold)
        torus(0.36, 0.035, (0, 0, -0.56), gold)
        torus(0.27, 0.03, (0, 0, 0.23), emit(A, 9))
        for k in range(4):
            torus(0.17 - 0.012 * k, 0.045, (0, 0, -0.74 - 0.075 * k), rubber(0x17181C))
    a = xf((-0.12, 0, 1.02), (0, 17, 0)) @ Vector((0, 0, -0.9))
    way = [a, a + Vector((-0.12, -0.02, -0.12)), (-0.62, -0.18, 0.14), (-0.2, -0.75, 0.13), (0.75, -0.72, 0.13), (1.2, 0.0, 0.13), (0.7, 0.68, 0.13), (-0.4, 0.8, 0.14), (-1.05, 0.2, 0.2), (-0.98, -0.55, 0.3), (-0.2, -0.95, 0.36), (0.8, -0.85, 0.36), (1.32, -0.1, 0.24), (1.6, 0.9, 0.13)]
    neon(smooth(way, 14), 0.115, A, 6, 0.45, res=8)
    light((0.1, -0.7, 0.9), A, 3, 0.2)
    return dict(az=-14, el=17, fill=0.84)


# --- Meter -------------------------------------------------------------------


def meter_1(A):
    """A big needle meter in chrome."""
    with at((0, 0, 1.28), (-6, 0, 0)):
        prism(rrect(2.75, 2.1, 0.3, 12), 0.7, (0, 0.12, 0), dark(), (90, 0, 0), 0.08, 4)
        plate(rrect(2.8, 2.15, 0.32, 12), [rrect(2.42, 1.42, 0.16)], 0.16, (0, -0.28, 0), chrome(), (90, 0, 0), 0.045)
        with at((0, -0.27, 0), (90, 0, 0)):
            face = emit(0xFFC060, 3.0)
            face.node_tree.nodes["Principled BSDF"].inputs["Emission Color"].default_value = (*rgb(0xFFA544), 1)  # a lamp's own white
            prism(rrect(2.5, 1.5, 0.1), 0.02, (0, 0, 0), face, bevel=0)
            ink = rubber(0x020101)
            c = (0, -0.98)
            P = lambda a, r: (c[0] + r * sin(rad(a)), c[1] + r * cos(rad(a)), 0.02)
            tube([P(-46 + 66 * i / 30, 1.26) for i in range(31)], 0.032, ink)
            tube([P(20 + 26 * i / 12, 1.26) for i in range(13)], 0.045, emit(0xFF1A10, 5))
            for i in range(12):
                a = -46 + 92 * i / 11
                rod(P(a, 1.27), P(a, 1.5 if i % 2 == 0 else 1.41), 0.03, ink if a < 20 else emit(0xFF1A10, 5), n=8)
            q, p = P(12, 0.25), P(12, 1.48)
            rod((q[0], q[1], 0.07), (p[0], p[1], 0.07), 0.055, rubber(0x020101), n=12, r2=0.024)
            prism(rrect(2.4, 0.34, 0.05), 0.06, (0, -0.62, 0.05), black(), bevel=0.02)
            lathe([(0.24, 0.05), (0.24, 0.12), (0.15, 0.17), (0, 0.18)], (0, -0.72, 0.0), brass())
        for s in (-1, 1):
            for z in (-0.89, 0.89):
                screw(0.075, (s * 1.18, -0.38, z), (90, 0, 0), brass())
        sphere(0.085, (0, -0.37, -0.89), emit(0xFF1A10, 9))
        torus(0.1, 0.022, (0, -0.37, -0.89), brass(), (90, 0, 0))
    box((2.2, 0.9, 0.22), (0, 0.1, 0.11), black(), bevel=0.06)
    light((0, -1.2, 1.0), 0xFFC070, 7, 0.3)
    return dict(az=-20, el=9)


def meter_2(A):
    """Two towers of light, green to red."""
    n = 13
    for s, lvl in ((-1, 12), (1, 9)):
        with at((s * 0.58, 0, 0)):
            for i in range(n):
                c = 0xFF1F2E if i > 10 else 0xFFB81A if i > 7 else 0x1FE850
                z = 0.38 + 0.2 * i
                on = i < lvl
                if on:
                    prism(rrect(0.66, 0.5, 0.06), 0.07, (0, 0, z), emit(c, 5), bevel=0.01)
                    prism(rrect(0.76, 0.6, 0.09), 0.14, (0, 0, z), gem(c, 0.12), bevel=0.03)
                else:
                    prism(rrect(0.76, 0.6, 0.09), 0.15, (0, 0, z), gem(c, 0.0, deep=0.5), bevel=0.03)
            for x in (-0.42, 0.42):
                for y in (-0.33, 0.33):
                    rod((x, y, 0.2), (x, y, 2.95), 0.035, chrome(), n=16)
            prism(rrect(1.0, 0.84, 0.12), 0.12, (0, 0, 2.99), dark(), bevel=0.03)
            prism(rrect(1.03, 0.87, 0.13), 0.04, (0, 0, 2.99), brass(), bevel=0.012)
    prism(rrect(2.6, 1.3, 0.2), 0.24, (0, 0, 0.12), dark(), bevel=0.05)
    prism(rrect(2.65, 1.35, 0.22), 0.06, (0, 0, 0.13), brass(), bevel=0.02)
    light((-0.3, -1.1, 0.7), 0x1FE850, 7, 0.3)
    return dict(az=-24, el=12, fill=0.88)


def meter_3(A):
    """A round scope drawing a knot of blue light."""
    prism(rrect(2.3, 2.6, 0.22), 1.1, (0, 0.2, 1.46), dark(), (90, 0, 0), 0.07)
    prism(rrect(2.35, 2.65, 0.24), 0.1, (0, -0.2, 1.46), brass(), (90, 0, 0), 0.03)
    prism(rrect(2.14, 2.44, 0.16), 0.05, (0, -0.36, 1.46), brushed(0x4A5262), (90, 0, 0), 0.015)
    with at((0, -0.38, 1.72), (90, 0, 0)):
        lathe([(0.88, 0), (0.98, 0), (0.98, 0.1), (0.9, 0.16), (0.84, 0.08), (0.84, 0)], mat=chrome(), n=128)
        lathe([(0.86, 0.02), (0.6, 0.06), (0.3, 0.085), (0, 0.09)], mat=paint(0x020814, 0.04, 1.0), sharp=180)
        dome = lambda x, y: 0.105 - 0.09 * (x * x + y * y) / 0.74
        for k in range(-3, 4):
            q = 0.22 * k
            L = math.sqrt(0.82**2 - q * q)
            line = [-L + 2 * L * i / 16 for i in range(17)]
            tube([(q, v, dome(q, v)) for v in line], 0.006, emit(0x1F4DFF, 3), res=2)
            tube([(v, q, dome(q, v)) for v in line], 0.006, emit(0x1F4DFF, 3), res=2)
        pts = [(0.62 * sin(3 * t + 0.12), 0.6 * sin(2 * t)) for t in (TAU * i / 260 for i in range(260))]
        tube([(x, y, dome(x, y) + 0.045) for x, y in pts], 0.03, emit(A, 12), closed=True)
    for i, x in enumerate((-0.72, -0.24, 0.24, 0.72)):
        knob(0.15, 0.18, (x, -0.38, 0.44), (90, 0, 0), emit(A, 9), brass() if i % 2 else steel(), 60 - 45 * i)
    tube([(-0.6, 0.2, 2.75), (-0.55, 0.2, 2.98), (0.55, 0.2, 2.98), (0.6, 0.2, 2.75)], 0.06, chrome())
    for x in (-0.85, 0.85):
        box((0.3, 1.0, 0.16), (x, 0.2, 0.08), rubber(), bevel=0.04)
    light((0, -1.2, 1.7), A, 9, 0.3)
    return dict(az=-26, el=10, fill=0.84)


# --- Restoration -------------------------------------------------------------


def restoration_1(A):
    """A broken record, mended with gold."""
    random.seed(3)
    R, n = 1.25, 7
    cracks = []
    for i in range(n):
        a = 360 / n * i + random.uniform(-9, 9) + 10
        cracks.append([(r, a + (random.uniform(-9, 9) if 0 < k < 6 else 0)) for k, r in enumerate((0.4 + 0.85 * q / 6 for q in range(7)))])
    pt = lambda r, a: (r * cos(rad(a)), r * sin(rad(a)))
    vinyl = metal(0x1C1D24, 0.24, 0.1, coat=0.6)
    groove = metal(0xC4CCDC, 0.3)
    with at((0, 0, 1.42), (78, 0, 0)):
        cyl(R - 0.02, 0.05, mat=emit(A, 9), bevel=0.01, n=128)
        for i in range(n):
            c0, c1 = cracks[i], [(r, a + (360 if i == n - 1 else 0)) for r, a in cracks[(i + 1) % n]]
            g = lambda r: math.degrees(0.022 / r)
            left = [(r, a + g(r)) for r, a in c0]
            right = [(r, a - g(r)) for r, a in c1]
            rim = [(R, left[-1][1] + (right[-1][1] - left[-1][1]) * k / 16) for k in range(1, 16)]
            hub = [(0.4, right[0][1] + (left[0][1] - right[0][1]) * k / 8) for k in range(1, 8)]
            with at():
                prism([pt(*q) for q in left + rim + right[::-1] + hub], 0.1, mat=vinyl, bevel=0.012, seg=2)
                for k in range(9):
                    r = 0.48 + 0.085 * k
                    j = min(5, int((r - 0.4) / 0.85 * 6))
                    lo = max(left[j][1], left[j + 1][1]) + 1.5
                    hi = min(right[j][1], right[j + 1][1]) - 1.5
                    if hi > lo + 4:
                        torus(r, 0.011, (0, 0, 0.052), groove, arc=(lo, hi), n=32)
        torus(R + 0.01, 0.04, mat=brass())
        torus(R + 0.01, 0.022, (0, 0, 0.045), emit(A, 7))
        cyl(0.4, 0.13, mat=paint(0xC8101E, 0.2, 1.0), bevel=0.02)
        torus(0.4, 0.028, (0, 0, 0.06), brass())
        torus(0.24, 0.012, (0, 0, 0.068), brass())
        cyl(0.055, 0.15, mat=brass(), bevel=0.01)
    for s in (-1, 1):
        prism([(-0.3, 0.1), (0.35, 0.1), (0.35, 0.5), (0.24, 0.5), (0.14, 0.24), (-0.2, 0.24), (-0.3, 0.42)], 0.12, (s * 0.5, 0.05, 0), brass(), (90, 0, 90), 0.025)
    prism(rrect(1.9, 1.0, 0.2), 0.14, (0, 0.05, 0.07), dark(), bevel=0.04)
    light((0, -0.9, 0.7), A, 7, 0.2)
    light((-1.0, -2.0, 2.4), 0xFFE6C8, 30, 0.6)
    return dict(az=-22, el=10, fill=0.84)


def restoration_2(A):
    """A magnifying glass: noise outside it, a clean wave within."""
    random.seed(17)
    R = 0.92
    C = Vector((0.1, 0, 1.72))
    bad = emit(0xFF2A2A, 5)
    for s in (-1, 1):
        pts, x = [], (R + 0.1) * 1.0
        pts.append((C.x + s * x, 0.1, C.z + random.uniform(-0.1, 0.1)))
        k = 1
        while x < R + 0.62:
            x += 0.085
            pts.append((C.x + s * x, 0.1, C.z + (-1) ** k * random.uniform(0.12, 0.5)))
            k += 1
        tube(pts, 0.036, bad, res=3)
    with at(C, (90, 0, 0)):
        torus(R + 0.08, 0.1, mat=chrome())
        torus(R, 0.045, (0, 0, 0.06), brass())
        torus(R - 0.05, 0.02, (0, 0, 0.05), emit(A, 9))
        cyl(R, 0.03, (0, 0, -0.08), paint(0x03121C, 0.08, 1.0), bevel=0, n=96)
        for k in range(-3, 4):
            q = 0.25 * k
            L = math.sqrt(0.86**2 - q * q)
            rod((-L, q, -0.055), (L, q, -0.055), 0.005, emit(A, 2.5), n=6)
            rod((q, -L, -0.055), (q, L, -0.055), 0.005, emit(A, 2.5), n=6)
        neon([(-0.8 + 1.6 * i / 80, 0.44 * sin(TAU * 1.25 * i / 80) * (0.55 + 0.45 * sin(pi * i / 80)), 0.02) for i in range(81)], 0.07, A, 16, 0.5)
        lathe([(R, 0.05), (R * 0.7, 0.12), (R * 0.35, 0.155), (0, 0.165)], mat=glass(0xE8FAFF, 0, 1.06), sharp=180)
        with at(rot=(0, 0, -128)):
            rod((R + 0.14, 0, 0), (R + 0.4, 0, 0), 0.085, brass(), bevel=0.02)
            rod((R + 0.36, 0, 0), (R + 1.15, 0, 0), 0.125, gem(0x0F6BFF, 0.1), r2=0.16)
            rod((R + 0.4, 0, 0), (R + 1.1, 0, 0), 0.05, emit(0x0F9BFF, 9))
            rod((R + 1.1, 0, 0), (R + 1.22, 0, 0), 0.18, brass(), bevel=0.04)
    lathe([(0, 0), (0.6, 0), (0.6, 0.08), (0.46, 0.14), (0, 0.14)], (0.35, 0.2, 0), dark())
    rod((0.35, 0.2, 0.1), (0.1, 0.12, 0.72), 0.045, chrome())
    light((0, -1.2, 1.4), A, 8, 0.3)
    return dict(az=-12, el=8, wide=1.05, fill=0.84)


def restoration_3(A):
    """A torn plate, stitched up with a needle and pink light."""
    random.seed(23)
    zz = [(0.0, -0.85), (0.12, -0.55), (-0.1, -0.28), (0.1, 0.0), (-0.06, 0.3), (0.12, 0.58), (0.02, 0.85)]
    with at((0, 0.1, 0.14), (50, 0, 0)):
        with at((0, 0.95, 0.1)):
            sheet = metal(0x3F9AA0, 0.26, coat=0.6)
            for s in (-1, 1):
                edge = [(x + s * 0.075, y) for x, y in zz]
                rim = [(s * 1.4, 0.85), (s * 1.4, -0.85)]
                prism(edge + rim, 0.15, mat=sheet, bevel=0.025)
                tube([(x, y, 0.07) for x, y in edge], 0.02, emit(0x1FE8E0, 7))
                tube([(s * 1.4, -0.85, 0.05), (s * 1.4, 0.85, 0.05)], 0.05, brass())
                for k in range(4):
                    y = -0.6 + 0.4 * k
                    rod((s * 0.5, y, 0.085), (s * 1.25, y, 0.085), 0.016, emit(0x1FE8E0, 4), n=8)
            hot = emit(A, 13)
            for k in range(5):
                y = -0.7 + 0.31 * k
                for a, b in (((-0.3, y), (0.3, y + 0.2)), ((-0.3, y + 0.2), (0.3, y))):
                    tube([(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 0.1 + 0.12 * sin(pi * t)) for t in (i / 12 for i in range(13))], 0.037, hot)
                for x in (-0.3, 0.3):
                    for q in (y, y + 0.2):
                        torus(0.05, 0.02, (x, q, 0.085), chrome(), n=24, m=8)
            # The needle on its way up, the thread through its eye.
            tip, eye = Vector((0.4, 0.98, 0.32)), Vector((1.1, 0.75, 1.75))
            d = (eye - tip).normalized()
            rod(tip, tip + d * 0.5, 0.01, chrome(), r2=0.09)
            rod(tip + d * 0.5, eye - d * 0.16, 0.09, chrome(), r2=0.1)
            with at(eye, tuple(math.degrees(v) for v in d.to_track_quat("X", "Y").to_euler())):
                torus(0.15, 0.055, mat=chrome())
            way = [(0.3, 0.74, 0.1), (0.15, 0.72, 0.6), (-0.35, 0.6, 1.05), (-0.55, 0.5, 1.6), (0.1, 0.55, 1.95), (0.75, 0.7, 1.75), tuple(eye), (1.35, 0.8, 1.55), (1.45, 0.75, 1.15)]
            tube(smooth(way, 12), 0.034, hot)
    box((2.2, 0.8, 0.14), (0, 0.6, 0.07), black())
    light((0, -0.6, 1.6), A, 9, 0.2)
    return dict(az=-20, el=18, fill=0.84)


# --- Utility -----------------------------------------------------------------


def utility_1(A):
    """A guarded switch, armed."""
    red = gem(0xFF1020, 0.12)
    with at((0, 0.15, 0.1), (32, 0, 0)):
        with at((0, 0.75, 0.2)):
            prism(rrect(1.9, 2.1, 0.16), 0.34, (0, 0, 0), dark(), bevel=0.05)
            prism(rrect(1.96, 2.16, 0.18), 0.06, (0, 0, 0.02), brass(), bevel=0.02)
            for s in (-1, 1):
                for i in range(7):
                    y = -0.9 + 0.27 * i
                    prism([(s * 0.86, y), (s * 0.86, y + 0.135), (s * 0.66, y + 0.255), (s * 0.66, y + 0.12)], 0.02, (0, 0, 0.18), paint(0xFFB400, 0.3), bevel=0.003)
            cyl(0.4, 0.09, (0, -0.2, 0.21), brass(), n=6, bevel=0.025)
            torus(0.47, 0.035, (0, -0.2, 0.19), emit(0x2FFF5A, 12))
            lathe([(0.27, 0.24), (0.25, 0.36), (0.16, 0.4), (0, 0.4)], (0, -0.2, 0), chrome())
            with at((0, -0.2, 0.36), (-24, 0, 0)):
                lathe([(0.085, 0), (0.1, 0.4), (0.165, 0.82), (0.17, 0.95), (0.1, 1.04), (0, 1.06)], mat=chrome(), sharp=180)
            # The guard, thrown back on its hinge.
            rod((-0.5, 0.52, 0.28), (0.5, 0.52, 0.28), 0.075, chrome())
            with at((0, 0.52, 0.28), (66, 0, 0)):
                box((0.92, 1.35, 0.07), (0, 0.72, 0.3), red, bevel=0.03)
                for s in (-1, 1):
                    prism([(0, -0.1), (1.35, 0.1), (1.4, 0.3), (0.05, 0.3)], 0.07, (s * 0.43, 0, 0), red, (90, 0, 90), 0.025)
                box((0.6, 0.9, 0.02), (0, 0.75, 0.245), emit(0xFF1020, 5), bevel=0.005)
            for x in (-0.55, 0.55):
                sphere(0.07, (x, -0.82, 0.2), emit(0x2FFF5A if x < 0 else 0xFF1020, 11))
                torus(0.08, 0.02, (x, -0.82, 0.18), chrome())
    box((1.6, 1.3, 0.2), (0, 0.75, 0.1), black())
    light((0, -0.9, 1.0), 0x2FFF5A, 4, 0.2)
    light((0, 0.3, 1.9), 0xFF1020, 7, 0.2)
    return dict(az=-32, el=15, fill=0.86)


def _gear(n, r, depth, hole, h, m, loc=(0, 0, 0), turn=0.0, rot=(90, 0, 0), spokes=0):
    """A spur gear of pitch radius `r`."""
    pts = []
    for i in range(n):
        a = 360 / n * i + turn
        w = 360 / n
        for da, q in ((-0.29, r - depth / 2), (-0.16, r + depth / 2), (0.16, r + depth / 2), (0.29, r - depth / 2)):
            b = rad(a + da * w)
            pts.append((q * cos(b), q * sin(b)))
    holes = [circle(hole, 48)]
    for k in range(spokes):
        c = 360 / spokes * k + turn
        s = 360 / spokes / 2 - 13
        holes.append(wedge(hole * 1.75, r - depth * 1.35, c - s, c + s, 12))
    plate(pts, holes, h, loc, m, rot, bevel=0.022)


def utility_2(A):
    """A spanner and a screwdriver, crossed."""
    st = metal(0xC4CEDE, 0.18, 0.06)
    with at((0, 0.12, 1.5), (0, 38, 0)):
        # Spanner: an open jaw above, a ring below.
        a0 = [rad(90 + 38 + (284) * i / 40) for i in range(41)]
        jaw = [(0.42 * cos(a), 1.28 + 0.42 * sin(a)) for a in a0] + [(0.19, 1.3), (0.19, 1.2), (0.1, 1.08), (-0.1, 1.08), (-0.19, 1.2), (-0.19, 1.3)]
        prism(jaw, 0.24, mat=st, rot=(90, 0, 0), bevel=0.035)
        prism([(-0.17, -1.1), (0.17, -1.1), (0.2, 0.98), (-0.2, 0.98)], 0.19, mat=st, rot=(90, 0, 0), bevel=0.04)
        prism([(-0.075, -0.75), (0.075, -0.75), (0.09, 0.72), (-0.09, 0.72)], 0.215, mat=emit(A, 7), rot=(90, 0, 0), bevel=0.02)
        plate(circle(0.36), [ngon(6, 0.2)], 0.26, (0, 0, -1.28), st, (90, 0, 0), 0.03)
        plate(circle(0.27), [ngon(6, 0.2)], 0.29, (0, 0, -1.28), brass(), (90, 0, 0), 0.015)
    with at((0, -0.2, 1.5), (0, -38, 0)):
        with at(rot=(180, 0, 0)):
            # Handle up, blade down.
            prof = [(0, -1.62), (0.16, -1.6), (0.24, -1.5), (0.25, -1.3), (0.2, -1.1), (0.24, -0.9), (0.24, -0.62), (0.17, -0.48), (0.1, -0.44), (0, -0.44)]

            def f(i, j):
                a = TAU * i / 72
                r, z = prof[j]
                q = r * (1 - (0.1 if 1 < j < 8 else 0) * (0.5 + 0.5 * cos(6 * a)))
                return (q * cos(a), q * sin(a), z)

            _finish(grid_mesh(f, 72, len(prof), True), gem(A, 0.12), (0, 0, 0), (0, 0, 0), sharp=60, scale=1.12)
            rod((0, 0, -1.62), (0, 0, -0.6), 0.08, emit(A, 11))
            rod((0, 0, -0.55), (0, 0, -0.36), 0.15, brass(), bevel=0.03)
            rod((0, 0, -0.4), (0, 0, 1.3), 0.075, chrome())
            prism([(-0.075, 1.2), (0.075, 1.2), (0.15, 1.42), (0.13, 1.6), (-0.13, 1.6), (-0.15, 1.42)], 0.07, mat=chrome(), rot=(90, 0, 0), bevel=0.015)
    with at((0, -0.36, 1.5), (90, 0, 0)):
        cyl(0.2, 0.16, mat=brass(), n=6, bevel=0.03)
        cyl(0.12, 0.18, mat=emit(A, 10), bevel=0.03)
    prism(rrect(2.7, 0.95, 0.2), 0.14, (0, -0.05, 0.07), dark(), bevel=0.04)
    prism(rrect(2.75, 1.0, 0.22), 0.04, (0, -0.05, 0.07), brass(), bevel=0.012)
    light((0, -1.0, 0.6), A, 9, 0.3)
    return dict(az=-12, el=9, fill=0.84)


def utility_3(A):
    """Three wheels in mesh, one of them glass."""
    k = 0.0605  # pitch radius per tooth
    gears = ((14, gem(A, 0.12), 0), (9, brass(), 5), (11, steel(), 5))
    c0 = Vector((-0.42, 0, 1.12))
    r0, r1, r2 = (k * g[0] for g in gears)
    a1, a2 = 52.0, -12.0
    p1 = c0 + Vector((cos(rad(a1)), 0, sin(rad(a1)))) * (r0 + r1)
    p2 = c0 + Vector((cos(rad(a2)), 0, sin(rad(a2)))) * (r0 + r2)
    mesh = lambda n0, n, a: 180 + a + (a % (360 / n0)) * n0 / n + 180 / n
    _gear(14, r0, 0.17, 0.2, 0.34, gears[0][1], c0, 0, spokes=0)
    _gear(9, r1, 0.17, 0.12, 0.3, gears[1][1], p1, mesh(14, 9, a1), spokes=0)
    _gear(11, r2, 0.17, 0.14, 0.32, gears[2][1], p2, mesh(14, 11, a2), spokes=4)
    for c, r, g in ((c0, r0, 0.2), (p1, r1, 0.12), (p2, r2, 0.14)):
        with at(c, (90, 0, 0)):
            cyl(g, 0.62, (0, 0, -0.05), chrome(), bevel=0.03)
            cyl(g * 0.6, 0.66, (0, 0, -0.05), emit(A, 11), bevel=0.03)
            torus(g * 1.25, 0.04, (0, 0, 0.18), brass() if r != r1 else chrome())
    with at(c0, (90, 0, 0)):
        torus(r0 * 0.66, 0.055, (0, 0, 0), emit(A, 13))
        torus(r0 * 0.78, 0.022, (0, 0, 0.18), brass())
    prism(rrect(2.5, 2.35, 0.3), 0.12, (0.2, 0.42, 1.28), dark(), (90, 0, 0), 0.04)
    prism(rrect(2.55, 2.4, 0.32), 0.04, (0.2, 0.42, 1.28), brass(), (90, 0, 0), 0.012)
    box((2.75, 1.1, 0.16), (0.2, 0.15, 0.08), dark(), bevel=0.05)
    light((-0.4, -1.0, 1.2), A, 7, 0.2)
    light((1.3, -1.8, 2.0), 0xFFF0DC, 26, 0.4)
    return dict(az=-24, el=10, fill=0.84)


SCENES = {
    "kind-instrument-1": (instrument_1, 0xFF5A6A),
    "kind-instrument-2": (instrument_2, 0xFF3A12),
    "kind-instrument-3": (instrument_3, 0x1F9BFF),
    "kind-dynamics-1": (dynamics_1, 0x2F6BFF),
    "kind-dynamics-2": (dynamics_2, 0x1FF08A),
    "kind-dynamics-3": (dynamics_3, 0xFF2A1F),
    "kind-eq-1": (eq_1, 0xFF4A5A),
    "kind-eq-2": (eq_2, 0x7A8CFF),
    "kind-eq-3": (eq_3, 0x1FD8FF),
    "kind-filter-1": (filter_1, 0x1F9BFF),
    "kind-filter-2": (filter_2, 0x1FE0FF),
    "kind-filter-3": (filter_3, 0xA03CFF),
    "kind-reverb-1": (reverb_1, 0x9A4DFF),
    "kind-reverb-2": (reverb_2, 0xA8FF1F),
    "kind-reverb-3": (reverb_3, 0x2F6BFF),
    "kind-delay-1": (delay_1, 0x1FC8FF),
    "kind-delay-2": (delay_2, 0xFF7A1A),
    "kind-delay-3": (delay_3, 0xE8FF1F),
    "kind-distortion-1": (distortion_1, 0xA04DFF),
    "kind-distortion-2": (distortion_2, 0xFF4A12),
    "kind-distortion-3": (distortion_3, 0x3FFF6A),
    "kind-modulation-1": (modulation_1, 0x1FE0D0),
    "kind-modulation-2": (modulation_2, 0xFF4A7E),
    "kind-modulation-3": (modulation_3, 0xFF8A1A),
    "kind-pitch-1": (pitch_1, 0x9A6BFF),
    "kind-pitch-2": (pitch_2, 0xFF7A2A),
    "kind-pitch-3": (pitch_3, 0xFF2F9E),
    "kind-spatial-1": (spatial_1, 0x7A5AFF),
    "kind-spatial-2": (spatial_2, 0x2FFF5A),
    "kind-spatial-3": (spatial_3, 0xFFB42A),
    "kind-channel-1": (channel_1, 0x3F6BFF),
    "kind-channel-2": (channel_2, 0x4FA8FF),
    "kind-channel-3": (channel_3, 0xFF1F2E),
    "kind-meter-1": (meter_1, 0xFFC46A),
    "kind-meter-2": (meter_2, 0x1FE850),
    "kind-meter-3": (meter_3, 0x2F9BFF),
    "kind-restoration-1": (restoration_1, 0xFFB01F),
    "kind-restoration-2": (restoration_2, 0x1FE0FF),
    "kind-restoration-3": (restoration_3, 0xFF2F9E),
    "kind-utility-1": (utility_1, 0xFF2A2A),
    "kind-utility-2": (utility_2, 0x1F7BFF),
    "kind-utility-3": (utility_3, 0x1FE8C0),
}
