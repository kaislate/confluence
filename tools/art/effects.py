# Confluence art: one object for every built-in effect.
#
# Each function builds its object standing on the floor (z = 0, front toward
# -y, about two units tall) and may return camera overrides for studio.shoot.
# The accent colours are the faceplates' (crates/confluence-app/src/faces/plan.rs).
import math
import random

from mathutils import Matrix, Vector

import studio
from studio import *  # noqa: F403

_finish = studio._finish

sin, cos, pi = math.sin, math.cos, math.pi


def compressor(A):
    """A press squeezing a waveform flat."""
    hot = emit(A, 16)
    box((3.0, 1.25, 0.2), (0, 0, 0.1), dark(), bevel=0.05)
    box((2.3, 1.0, 0.1), (0, 0, 0.24), black(), bevel=0.03)
    for x in (-1.26, 1.26):
        cyl(0.13, 1.75, (x, 0, 1.1), chrome(), bevel=0)
        for z in (0.36, 1.72):
            cyl(0.2, 0.16, (x, 0, z), brass(), bevel=0.03)
        cyl(0.2, 0.14, (x, 0, 2.38), brass(), n=6, bevel=0.03)
    prism([(-1.5, 0), (-1.5, 0.3), (-1.15, 0.5), (1.15, 0.5), (1.5, 0.3), (1.5, 0)], 0.85, (0, 0, 1.8), dark(), (90, 0, 0), 0.05)
    box((1.0, 0.02, 0.05), (0, -0.43, 2.05), emit(A, 5), bevel=0.008)
    cyl(0.34, 0.2, (0, 0, 1.74), brass(), bevel=0.03)
    cyl(0.23, 0.6, (0, 0, 1.45), chrome(), bevel=0)
    prism([(-0.56, 0), (-0.56, 0.16), (-0.34, 0.3), (0.34, 0.3), (0.56, 0.16), (0.56, 0)], 0.8, (0, 0, 1.06), steel(), (90, 0, 0), 0.035)
    box((1.12, 0.8, 0.24), (0, 0, 0.4), steel(), bevel=0.035)
    for i, h in enumerate((0.62, 1.12, 0.52, 0.52, 0.52, 0.52, 0.52, 1.12, 0.62)):
        box((0.1, 0.24, h), ((i - 4) * 0.222 * (1.06 if i in (0, 1, 7, 8) else 1), -0.3, 0.79), gem(A), bevel=0.048, seg=4)
        box((0.04, 0.09, h - 0.14), ((i - 4) * 0.222 * (1.06 if i in (0, 1, 7, 8) else 1), -0.3, 0.79), hot, bevel=0.015)
    return dict(az=-24, el=12)


def noise_gate(A):
    """Blast doors, light leaking through the zigzag between them."""
    outer = [(1.35, 0), (1.35, 1.75), (0.95, 2.25), (-0.95, 2.25), (-1.35, 1.75), (-1.35, 0)]
    hole = [(1.0, 0.16), (1.0, 1.6), (0.75, 1.93), (-0.75, 1.93), (-1.0, 1.6), (-1.0, 0.16)]
    plate(outer, [hole], 0.62, (0, 0, 0), dark(), (90, 0, 0), 0.05)
    box((3.0, 1.0, 0.12), (0, -0.05, 0.06), black(), bevel=0.04)
    gap = 0.1
    teeth = [(0.1, 0.12), (0.1, 0.6), (-0.13, 0.78), (-0.13, 1.2), (0.1, 1.38), (0.1, 2.0)]
    right = [(x + gap, z) for x, z in teeth] + [(1.05, 2.0), (1.05, 0.12)]
    left = [(x - gap, z) for x, z in teeth] + [(-1.05, 2.0), (-1.05, 0.12)]
    door = gem(0x0F4DFF, deep=0.9)
    prism(right, 0.2, (0, -0.02, 0), door, (90, 0, 0), 0.025)
    prism(left[::-1], 0.2, (0, -0.02, 0), door, (90, 0, 0), 0.025)
    for s in (-1, 1):
        for z in (0.42, 0.99, 1.56):
            box((0.56, 0.1, 0.17), (s * 0.62, -0.14, z), dark(), bevel=0.03)
            rod((s * 0.98, -0.2, z), (s * 0.44, -0.2, z), 0.045, brass(), bevel=0.01)
        for z in (0.3, 0.85, 1.4):
            screw(0.055, (s * 1.18, -0.32, z), (90, 0, 0), brass())
        box((0.09, 0.03, 0.62), (s * 1.18, -0.31, 1.12), emit(A, 4), bevel=0.01)
    box((2.1, 0.03, 1.9), (0, 0.27, 1.05), paint(0x020308, 0.1), bevel=0)
    g = gap * 0.62
    prism([(x + g, z) for x, z in teeth] + [(x - g, z) for x, z in teeth[::-1]], 0.14, (0, 0.03, 0), emit(A, 30), (90, 0, 0), 0)
    light((0, -0.5, 0.9), A, 26, 0.2)
    light((0, -1.3, 0.25), A, 12, 0.2)
    return dict(az=-26, el=11, bloom=1.3)


def limiter(A):
    """A beam that cannot pass the barrier."""
    prism(ngon(8, 0.82, 22.5), 0.2, (0, 0, 0.1), dark(), bevel=0.05)
    lathe([(0, 0.2), (0.56, 0.2), (0.5, 0.34), (0.36, 0.42), (0.36, 0.62), (0.28, 0.68), (0.22, 0.68), (0.2, 0.4)], mat=steel())
    torus(0.52, 0.045, (0, 0, 0.27), brass())
    torus(0.37, 0.045, (0, 0, 0.52), brass())
    cyl(0.1, 1.15, (0, 0, 1.12), emit(A, 22), bevel=0)
    cyl(0.21, 1.0, (0, 0, 1.05), gem(A, deep=0.85), bevel=0)
    for z in (0.95, 1.2, 1.42):
        torus(0.26 + 0.1 * (z - 0.9), 0.016, (0, 0, z), emit(A, 6))
    # The splash along the underside.
    lathe([(0.16, 1.45), (0.2, 1.56), (0.34, 1.64), (0.62, 1.67), (1.0, 1.69), (0, 1.7)], mat=emit(A, 8), sharp=180, scale=(1.18, 0.62, 1))
    # The barrier, striped like every "no higher than this".
    box((2.9, 1.25, 0.3), (0, 0, 1.86), lava(A, 3.2, 0.05, 16, 0x3A3F4A, seed=5.0, fade=((0, -0.5, 1.75), 1.0)), bevel=0.05)
    box((2.5, 0.95, 0.14), (0, 0, 2.06), black(), bevel=0.04)
    for s in (-1, 1):
        box((0.16, 1.34, 0.44), (s * 1.42, 0, 1.87), metal(0x59606D, 0.45), bevel=0.04)
        for y in (-0.4, 0.4):
            screw(0.07, (s * 1.505, y, 1.87), (0, 90, 0), brass())
    stripe = brass()
    for i in range(7):
        x = (i - 3) * 0.37
        prism([(x - 0.17, 1.735), (x + 0.02, 1.735), (x + 0.17, 1.985), (x - 0.02, 1.985)], 0.03, (0, -0.63, 0), stripe, (90, 0, 0), 0.006)
    random.seed(4)
    for _ in range(34):
        a, d = random.uniform(0, TAU), random.uniform(0.35, 1.2)
        z = 1.6 - random.uniform(0.02, 0.35) - 0.5 * max(0, d - 0.5)
        p = Vector((d * cos(a) * 1.1, d * sin(a) * 0.7, z))
        rod(p, p + Vector((cos(a), sin(a), -0.7 - d * 0.6)) * random.uniform(0.05, 0.13), 0.012, emit(A, 14), n=8, r2=0.004)
    light((0, -0.95, 1.3), A, 28, 0.25)
    return dict(az=-24, el=4)


def drive(A):
    """A stompbox so hot that it cracks."""
    with at((0, 0.1, 0.08), (48, 0, 0)):
        cx = Matrix.Rotation(math.radians(48), 4, "X") @ Vector((0, 0.0, 0.5))
        body = lava(A, 2.6, 0.055, 17, 0x25262C, seed=3.4, fade=((cx.x, cx.y + 0.05, cx.z + 0.75), 1.45))
        with at((0, 0.95, 0.25)):
            prism(rrect(1.75, 2.1, 0.16), 0.5, (0, 0, 0), body, bevel=0.06)
            for x in (-0.55, 0, 0.55):
                knob(0.235, 0.24, (x, 0.62, 0.25), light=emit(A, 8), turn=-40 + 70 * (x + 0.55), cap=brass(), body=gem(A, 0.1))
            cyl(0.31, 0.06, (0, -0.62, 0.27), brass(), bevel=0.02, n=6)
            cyl(0.21, 0.14, (0, -0.62, 0.33), chrome(), bevel=0.03)
            lathe([(0.17, 0), (0.17, 0.08), (0.13, 0.13), (0, 0.15)], (0, -0.62, 0.4), chrome(), sharp=80)
            torus(0.085, 0.022, (0, 0.17, 0.26), chrome())
            sphere(0.075, (0, 0.17, 0.26), emit(A, 22))
            for s in (-1, 1):
                rod((s * 0.85, 0.25, 0), (s * 1.03, 0.25, 0), 0.13, chrome(), bevel=0.02)
                rod((s * 0.85, 0.25, 0), (s * 0.95, 0.25, 0), 0.19, brass(), n=6, bevel=0.02)
            for x in (-0.72, 0.72):
                for y in (-0.9, 0.9):
                    screw(0.045, (x, y, 0.255))
    box((1.5, 0.9, 0.1), (0, 0.8, 0.05), black())
    return dict(az=-24, el=16)


def equalizer(A):
    """A bank of faders, light standing in every slot up to its cap."""
    levels = [0.3, 0.88, 0.58, 0.16, 0.72]
    with at((0, 0, 0.12), (56, 0, 0)):
        with at((0, 0.95, 0.14)):
            prism(rrect(2.7, 1.95, 0.14), 0.28, (0, 0, 0), dark(), bevel=0.05)
            prism(rrect(2.5, 1.75, 0.09), 0.03, (0, 0, 0.145), paint(0x050608, 0.08, 1.0), bevel=0.01)
            for i, v in enumerate(levels):
                x, y0 = (i - 2) * 0.48, -0.7
                y = -0.58 + 1.16 * v
                box((0.15, 1.5, 0.03), (x, 0, 0.165), rubber(0x040506), bevel=0.01)
                box((0.095, y - y0, 0.04), (x, (y + y0) / 2, 0.175), emit(A, 9), bevel=0.015)
                prism([(-0.19, 0), (0.19, 0), (0.15, 0.13), (0.07, 0.17), (-0.07, 0.17), (-0.15, 0.13)], 0.36, (x, y, 0.22), gem(A, 0.12), (90, 0, 90), 0.03)
                box((0.37, 0.05, 0.03), (x, y, 0.392), emit(A, 14), bevel=0.01)
                for t in range(7):
                    box((0.07 if t % 3 else 0.12, 0.016, 0.012), (x + 0.2, -0.6 + 0.2 * t, 0.163), brass(), bevel=0)
            for s in (-1, 1):
                box((0.11, 2.0, 0.4), (s * 1.39, 0, 0.02), brass(), bevel=0.035)
    box((2.4, 0.5, 0.12), (0, 0.55, 0.06), black())
    light((0, -1.4, 1.2), A, 5, 0.4)
    return dict(az=-22, el=17)


def chorus(A):
    """Four voices of the same wave, drifting apart."""
    shades = [0x45E6FF, 0x3F86FF, 0x8A4DFF, 0xFF5FD0]
    for s in (-1, 1):
        prism(rrect(1.75, 0.5, 0.2), 0.2, (s * 1.3, 0, 0.92), dark(), (90, 0, 90), 0.05)
        prism(rrect(1.8, 0.1, 0.045), 0.23, (s * 1.3, 0, 0.92), brass(), (90, 0, 90), 0.02)
        prism([(-0.3, 0.1), (0.3, 0.1), (0.16, 0.7), (-0.16, 0.7)], 0.14, (s * 1.3, 0, 0), black(), (90, 0, 90), 0.03)
        box((0.42, 1.3, 0.12), (s * 1.3, 0, 0.06), dark(), bevel=0.04)
    for k, c in enumerate(shades):
        y = (k - 1.5) * 0.42
        pts = []
        for i in range(140):
            t = i / 139
            env = min(1, sin(pi * t) * 1.5)
            pts.append((-1.2 + 2.4 * t, y, 0.92 + 0.62 * env * sin(TAU * 1.5 * t - k * 0.85 + 0.9)))
        neon(pts, 0.105, c, 12, 0.36, res=8)
        for s in (-1, 1):
            cyl(0.15, 0.1, (s * 1.17, y, 0.92), chrome(), (0, 90, 0), 0.02)
    return dict(az=-20, el=27)


def phaser(A):
    """Rings sweeping over in an arch: a sweep, stage by stage."""
    n = 15
    B = 0x1F4DFF
    P = 0xFF1FA8
    A = 0x7A2BFF
    for i in range(n):
        t = i / (n - 1)
        a = pi * (1 - t)
        r = 0.34 + 0.26 * sin(pi * t) + 0.12 * t
        with at((1.08 * cos(a), 0, 0.48 + 1.02 * sin(a)), (0, 90 - math.degrees(a) + 90, 0)):
            if i % 2 == 0:
                torus(r, 0.05, mat=metal(0x8C86B8, 0.2))
            else:
                c = mix(B, A, t * 2) if t < 0.5 else mix(A, P, t * 2 - 1)
                neon_ring(r, 0.066, c, 12)
    for x, r in ((-1.08, 0.5), (1.08, 0.6)):
        cyl(r, 0.14, (x, 0, 0.07), dark(), bevel=0.04)
        torus(r * 0.86, 0.03, (x, 0, 0.15), brass())
        cyl(r * 0.6, 0.05, (x, 0, 0.16), gem(B if x < 0 else P, 0.5), bevel=0.02)
    return dict(az=-30, el=16)


def tremolo(A):
    """A metronome, its pendulum of light mid-swing."""

    def frust(w0, d0, w1, d1, z0, z1, m, bev):
        bm = bmesh.new()
        v = [bm.verts.new(p) for p in (
            (-w0, -d0, z0), (w0, -d0, z0), (w0, d0, z0), (-w0, d0, z0),
            (-w1, -d1, z1), (w1, -d1, z1), (w1, d1, z1), (-w1, d1, z1))]
        for f in ((0, 3, 2, 1), (4, 5, 6, 7), (0, 1, 5, 4), (1, 2, 6, 5), (2, 3, 7, 6), (3, 0, 4, 7)):
            bm.faces.new([v[i] for i in f])
        return _finish(bm, m, (0, 0, 0), (0, 0, 0), bev)

    box((2.2, 1.5, 0.2), (0, 0, 0.12), brass(), bevel=0.05)
    for x in (-0.9, 0.9):
        for y in (-0.6, 0.6):
            cyl(0.12, 0.06, (x, y, 0.02), rubber())
    frust(0.98, 0.64, 0.36, 0.26, 0.22, 2.0, gem(0xFFC23A, deep=0.6), 0.05)
    box((1.5, 0.7, 0.05), (0, 0.05, 0.27), emit(A, 14), bevel=0.01)
    rod((0, 0.15, 0.3), (0, 0.1, 1.8), 0.1, emit(A, 5), r2=0.04)
    frust(0.42, 0.31, 0.26, 0.18, 2.0, 2.2, brass(), 0.03)
    slope = math.degrees(math.atan2(0.38, 1.78))
    with at((0, -0.64, 0.22), (-slope, 0, 0)):
        prism([(-0.8, 0.08), (0.8, 0.08), (0.32, 1.66), (-0.32, 1.66)], 0.05, (0, -0.005, 0), brass(), (90, 0, 0), 0.015)
        prism([(-0.74, 0.12), (0.74, 0.12), (0.29, 1.62), (-0.29, 1.62)], 0.06, (0, -0.012, 0), paint(0x050506, 0.06, 1.0), (90, 0, 0), 0.015)
        for i in range(9):
            a = math.radians(-32 + 8 * i)
            with at((0, -0.05, 0.3)):
                rod((sin(a) * 0.86, 0, cos(a) * 0.86), (sin(a) * (1.02 if i % 4 else 1.1), 0, cos(a) * (1.02 if i % 4 else 1.1)), 0.018, brass())
        # The pendulum: where it is, and where it has just been.
        for k, a in enumerate((-34, -12, 10, 32)):
            now = k == 3
            m = emit(A, 12) if now else ghost(A, 2.0, 0.08 + 0.1 * k)
            with at((0, -0.13 - 0.02 * k, 0.3), (0, a, 0)):
                rod((0, 0, 0), (0, 0, 2.05), 0.036, m)
                prism([(-0.23, 1.26), (0.23, 1.26), (0.16, 1.62), (-0.16, 1.62)], 0.13, (0, 0, 0), brass() if now else m, (90, 0, 0), 0.03)
                if now:
                    prism([(-0.13, 1.35), (0.13, 1.35), (0.1, 1.53), (-0.1, 1.53)], 0.17, (0, 0, 0), m, (90, 0, 0), 0.03)
        cyl(0.13, 0.2, (0, -0.1, 0.3), brass(), (90, 0, 0), 0.03)
    light((0.6, -1.3, 1.4), A, 8)
    return dict(az=-20, el=12)


def _valve(A, h=1.15, r=0.27):
    cyl(r * 1.02, 0.16, (0, 0, 0.08), black(), bevel=0.02)
    torus(r * 0.98, 0.03, (0, 0, 0.17), brass())
    prof = [(r * 0.8, 0.14), (r * 0.86, 0.25), (r, 0.42), (r, h * 0.66), (r * 0.9, h * 0.78), (r * 0.62, h * 0.88), (r * 0.52, h * 0.95), (r * 0.36, h * 1.02), (0, h * 1.05)]
    lathe([(p.x, p.y) for p in smooth([(a, b, 0) for a, b in prof], 5)], mat=glass(0xFFD9A8, 0.0, 1.2), sharp=180)
    cyl(r * 0.5, h * 0.42, (0, 0, h * 0.46), metal(0x4A4D55, 0.4), bevel=0.01, n=24)
    for z in (0.23, 0.69):
        cyl(r * 0.72, 0.02, (0, 0, h * z), steel(), bevel=0.004)
    for a in range(4):
        q = pi / 2 * a + 0.5
        x, y = r * 0.6 * cos(q), r * 0.6 * sin(q)
        rod((x, y, h * 0.23), (x, y, h * 0.7), 0.016, emit(A, 20))
    for a in range(6):
        q = pi / 3 * a
        x, y = r * 0.53 * cos(q), r * 0.53 * sin(q)
        rod((x, y, h * 0.27), (x, y, h * 0.65), 0.012, emit(A, 14))
    sphere(r * 0.3, (0, 0, h * 0.75), emit(A, 9), scale=(1, 1, 0.35))
    lathe([(r * 0.5, h * 0.955), (r * 0.37, h * 1.0), (0, h * 1.03)], mat=chrome(), sharp=180)


def amp(A):
    """A valve amplifier with its bottles burning."""
    prism(rrect(2.6, 1.3, 0.14), 0.5, (0, 0, 0.33), dark(), bevel=0.05)
    box((2.62, 1.32, 0.05), (0, 0, 0.5), brass(), bevel=0.02)
    for x in (-1.05, 1.05):
        for y in (-0.45, 0.45):
            cyl(0.13, 0.1, (x, y, 0.05), brass())
    for i, x in enumerate((-0.92, -0.42, 0.42, 0.92)):
        knob(0.155, 0.15, (x, -0.655, 0.32), (90, 0, 0), emit(A, 7), brass(), -60 + 45 * i)
    torus(0.13, 0.025, (0, -0.655, 0.32), brass(), (90, 0, 0))
    sphere(0.115, (0, -0.65, 0.32), emit(A, 9), scale=(1, 0.5, 1))
    for x, s in ((-0.82, 1.0), (0, 1.12), (0.82, 1.0)):
        with at((x, -0.2, 0.57), scale=s):
            _valve(A)
    for x in (-0.62, 0.62):
        box((0.9, 0.42, 0.75), (x, 0.4, 0.95), black(), bevel=0.05)
        for k in range(5):
            box((0.94, 0.03, 0.66), (x, 0.24 + 0.08 * k, 0.95), steel(), bevel=0.005)
    light((0, -0.9, 1.3), A, 7, 0.3)
    return dict(az=-22, el=14)


def tuner(A):
    """A tuning fork before a strobe disc."""
    st = metal(0xC9D2DE, 0.16, 0.05)
    with at((0, -0.05, 0)):
        prong = [(-0.31, 0, 2.85), (-0.31, 0, 1.3)] + [(-0.31 * cos(a), 0, 1.3 - 0.31 * sin(a)) for a in (pi * i / 24 for i in range(1, 24))] + [(0.31, 0, 1.3), (0.31, 0, 2.85)]
        tube(prong, 0.125, st, res=8)
        rod((0, 0, 1.0), (0, 0, 0.3), 0.1, st, r2=0.12)
        torus(0.1, 0.035, (0, 0, 0.92), brass())
        lathe([(0.5, 0), (0.5, 0.1), (0.42, 0.16), (0.2, 0.22), (0.15, 0.36), (0, 0.36)], mat=dark())
        torus(0.43, 0.03, (0, 0, 0.155), brass())
        for s in (-1, 1):
            for k in (1, 2):
                tube([(s * (0.46 + 0.1 * k + 0.06 * sin(pi * t / 12)), 0, 2.1 + 0.055 * t) for t in range(13)], 0.018, ghost(A, 6, 0.9 / k))
    with at((0, 0.45, 1.22), (90, 0, 0), 0.96):
        cyl(1.13, 0.1, (0, 0, -0.02), black(), bevel=0.03, n=128)
        torus(1.13, 0.05, (0, 0, 0), brass())
        for r, n, w in ((0.98, 24, 0.052), (0.8, 18, 0.048), (0.62, 12, 0.045), (0.44, 8, 0.04)):
            for i in range(n):
                a = 360 / n * i + r * 60
                bright = 0.12 + 0.88 * (0.5 + 0.5 * cos(math.radians(2 * a - 100)))
                torus(r, w, (0, 0, 0.06), gem(A, 0.15 + 2.2 * bright), arc=(a, a + 180 / n), n=8)
    box((0.7, 0.5, 0.34), (0, 0.45, 0.17), dark(), bevel=0.05)
    return dict(az=-24, el=10)


def variable_tape(A):
    """Reel to reel, the tape running hot past the heads."""
    with at((0, 0.1, 0.05), (-9, 0, 0)):
        prism(rrect(2.75, 2.1, 0.14), 0.42, (0, 0.24, 1.08), dark(), (90, 0, 0), 0.05)
        prism(rrect(2.6, 1.95, 0.1), 0.04, (0, 0.02, 1.08), paint(0x070709, 0.07, 1.0), (90, 0, 0), 0.012)
        hot = emit(A, 6)
        for sx, pack, turn in ((-0.66, 0.5, 12), (0.66, 0.33, 40)):
            with at((sx, -0.04, 1.42), (90, 0, 0)):
                cyl(0.1, 0.3, (0, 0, 0.1), chrome(), n=6, bevel=0.02)
                cyl(pack, 0.12, (0, 0, 0.11), hot, bevel=0.01, n=96)
                for q in range(1, 9):
                    if 0.2 + 0.042 * q < pack:
                        torus(0.2 + 0.042 * q, 0.007, (0, 0, 0.17), rubber(0x3A1606))
                holes = []
                for k in range(3):
                    a0 = math.radians(120 * k + turn)
                    ring = [(0.5 * cos(a0 + q), 0.5 * sin(a0 + q)) for q in (math.radians(-38 + 76 * i / 14) for i in range(15))]
                    ring += [(0.2 * cos(a0 + q), 0.2 * sin(a0 + q)) for q in (math.radians(26 - 52 * i / 8) for i in range(9))]
                    holes.append(ring)
                disc = [(0.62 * cos(TAU * i / 96), 0.62 * sin(TAU * i / 96)) for i in range(96)]
                plate(disc, holes, 0.035, (0, 0, 0.2), metal(0x23262D, 0.2, coat=1.0), bevel=0.01)
                cyl(0.6, 0.02, (0, 0, 0.235), glass(0xFFF0E0), bevel=0.004, n=96)
                torus(0.61, 0.018, (0, 0, 0.2), chrome())
                cyl(0.61, 0.03, (0, 0, 0.03), steel(), n=96)
                cyl(0.15, 0.06, (0, 0, 0.24), brass(), bevel=0.02)
        # The tape: down from the left reel, past the heads, up to the right one.
        path = [(-1.15, 1.3), (-1.17, 0.95), (-0.98, 0.55), (-0.62, 0.44), (0, 0.42), (0.62, 0.44), (0.95, 0.6), (0.98, 0.95), (0.97, 1.25)]
        tube([(p.x, -0.15, p.y) for p in smooth([(x, z, 0) for x, z in path], 10)], 0.028, hot)
        for x, z in ((-0.98, 0.6), (0.92, 0.62)):
            cyl(0.075, 0.24, (x + (0.09 if x < 0 else -0.06), -0.12, z + 0.03), brass(), (90, 0, 0), 0.02)
        for x in (-0.3, 0, 0.3):
            box((0.22, 0.2, 0.24), (x, -0.1, 0.55), chrome(), bevel=0.04)
    box((2.3, 1.0, 0.1), (0, 0.25, 0.05), black())
    light((0, -0.8, 0.6), A, 6, 0.2)
    return dict(az=-22, el=10)


def prism_shifter(A):
    """A crystal splitting one beam into a chord of colours."""
    tri = [(-1.0, 0.0), (1.0, 0.0), (0, 1.73)]
    prism(tri, 0.95, (0, 0, 0.24), glass(0xF4EAFF, 0.0, 1.5, film=380), (90, 0, 0), 0.035)
    for s in (-1, 1):
        box((0.34, 1.15, 0.24), (s * 0.78, 0, 0.12), brass(), bevel=0.04)
    box((2.2, 1.2, 0.08), (0, 0, 0.04), black(), bevel=0.03)
    cols = [0xFF3B4E, 0xFF8A2B, 0xFFE04A, 0x47E67A, 0x3FA9FF, 0x9A55FF]
    inlet, split = Vector((-0.52, -0.1, 1.06)), Vector((0.5, -0.1, 1.08))
    with unframed():
        rod((-6, -0.1, -0.2), inlet, 0.045, emit(0xFFFFFF, 12))
        for i, c in enumerate(cols):
            a = math.radians(6 - 9.5 * i)
            q = split + Vector((0, 0, (2.5 - i) * 0.07))
            rod(inlet, q, 0.012, emit(c, 5), r2=0.03)
            rod(q, q + Vector((cos(a), 0, sin(a))) * 6.0, 0.036, emit(c, 6), r2=0.13)
            light(q + Vector((cos(a), -0.25, sin(a))) * 1.1, c, 3)
    sphere(0.06, inlet, emit(0xFFFFFF, 20))
    return dict(az=-10, el=9, fill=0.74, halo=1.3)


def membrane(A):
    """A drum struck once: the skin ripples with light."""
    R = 1.28
    shell = lathe([(R, 0.12), (R, 1.0)], mat=gem(0xFF7A1A, deep=0.85))
    shell.modifiers.new("s", "SOLIDIFY").thickness = 0.09
    cyl(0.5, 0.5, (0, 0, 0.5), emit(0xFF7A1A, 5))
    for z in (0.14, 1.02):
        torus(R + 0.02, 0.075, (0, 0, z), brass(), flat=1.2)
    for i in range(10):
        with at(rot=(0, 0, 36 * i + 8)):
            box((0.14, 0.13, 0.36), (R + 0.07, 0, 0.58), chrome(), bevel=0.03)
            rod((R + 0.1, 0, 0.12), (R + 0.1, 0, 1.06), 0.026, chrome())
            box((0.12, 0.14, 0.09), (R + 0.09, 0, 1.03), brass(), bevel=0.02)

    def wave(r):
        return 0.115 * cos(r * 15.5) * math.exp(-1.6 * r) * (1 if r < R * 0.9 else max(0, (R - r) / (R * 0.1)))

    k = 110
    lathe([(R * (1 - j / k), 1.06 + wave(R * (1 - j / k))) for j in range(k + 1)], mat=metal(0x3A2A1C, 0.24, coat=0.5), sharp=180, n=128)
    for j, r in enumerate((0.405, 0.81, 1.15)):
        torus(r, 0.026 - 0.004 * j, (0, 0, 1.062 + wave(r)), emit(A, 9 - 2.2 * j))
    lathe([(0.1, 1.15), (0.07, 1.3), (0.03, 1.5), (0.055, 1.66), (0.05, 1.76), (0, 1.8)], mat=emit(A, 9), sharp=180)
    sphere(0.055, (0, 0, 1.98), emit(A, 10))
    light((0, 0, 1.6), A, 14, 0.12)
    return dict(az=-20, el=27)


def tesseract(A):
    """A cube within a cube within a cube, standing on a corner."""
    import itertools

    def edges(s):
        c = [Vector(v) * s for v in itertools.product((-1, 1), repeat=3)]
        return c, [(a, b) for a, b in itertools.combinations(c, 2) if abs((a - b).length - 2 * s) < 1e-4]

    m = Matrix.Rotation(math.atan(math.sqrt(2)), 4, Vector((1, -1, 0)))
    e = m.to_euler()
    with at((0, 0, 1.5), (0, 0, 12)):
        with at(rot=tuple(math.degrees(x) for x in e)):
            c0, e0 = edges(0.8)
            for a, b in e0:
                beam(a, b, 0.095, metal(0x353041, 0.5), bevel=0.02)
            for v in c0:
                sphere(0.105, v, brass(), n=32)
                rod(v, v * 0.52, 0.018, emit(A, 3.5))
            box((1.56,) * 3, (0, 0, 0), glass(0xE3D2FF, 0.0, 1.03), bevel=0.01)
            box((0.8 * 1.04 - 0.04,) * 3, (0, 0, 0), gem(A, ior=1.12, deep=0.8), bevel=0.02)
            c1, e1 = edges(0.8 * 0.52)
            for a, b in e1:
                rod(a, b, 0.036, emit(A, 8))
            for v in c1:
                sphere(0.055, v, emit(A, 9), n=24)
            box((0.36,) * 3, (0, 0, 0), emit(mix(A, 0xFFFFFF, 0.3), 5), bevel=0.04)
    cyl(0.42, 0.08, (0, 0, 0.04), dark())
    torus(0.33, 0.022, (0, 0, 0.085), emit(A, 6))
    light((0, 0, 0.35), A, 8)
    return dict(az=-20, el=14, bloom=0.9)


def orbit(A):
    """A planet with loudspeakers for moons."""
    with at((0, 0, 1.25), (14, -15, 0)):
        sphere(0.74, mat=gem(A, deep=0.85), n=96)
        sphere(0.27, mat=emit(A, 14), n=48)
        for z, w in ((-0.4, 0.016), (-0.1, 0.022), (0.22, 0.016), (0.5, 0.014)):
            torus(math.sqrt(0.74**2 - z * z) + 0.003, w, (0, 0, z), emit(A, 7))
        flat = lambda r0, r1, h: [(r0, -h), (r1, -h), (r1, h), (r0, h), (r0, -h)]
        lathe(flat(0.98, 1.08, 0.016), mat=brass(), n=160)
        lathe(flat(1.11, 1.25, 0.02), mat=gem(A), n=160)
        torus(1.31, 0.02, mat=emit(A, 9), n=160)
        # Seen from az -20: one in front, two to the sides, one behind.
        for a in (-128, -62, 18, 82, 162):
            with at((1.31 * cos(math.radians(a)), 1.31 * sin(math.radians(a)), 0.05), (0, 0, -20 + (a + 110) * 0.18)):
                prism(rrect(0.44, 0.6, 0.06), 0.36, mat=dark(), rot=(90, 0, 0), bevel=0.035)
                speaker(0.145, (0, -0.19, -0.1), (90, 0, 0), emit(A, 8))
                torus(0.07, 0.016, (0, -0.185, 0.17), brass(), (90, 0, 0))
                sphere(0.04, (0, -0.185, 0.17), steel())
    light((-0.6, -1.5, 0.9), A, 8, 0.2)
    return dict(az=-20, el=16)


def infinity_comb(A):
    """An endless loop strung like a harp: the comb that rings."""

    def lem(t, a=1.28):
        d = 1 + sin(t) ** 2
        return a * cos(t) / d, a * 1.25 * sin(t) * cos(t) / d

    pts = []
    for i in range(240):
        t = TAU * i / 240
        x, z = lem(t)
        pts.append((x, 0.13 * sin(t), 1.72 + z))
    neon(pts, 0.135, A, 18, 0.2, closed=True, res=10)
    box((2.75, 0.5, 0.2), (0, 0, 0.1), dark(), bevel=0.05)
    box((2.6, 0.2, 0.08), (0, 0, 0.23), brass(), bevel=0.025)
    n = 17
    for i in range(n):
        x = -1.16 + 2.32 * i / (n - 1)
        # The bottom of the loop over this x: the lower half of the lemniscate.
        z = min((q[2] for q in pts if abs(q[0] - x) < 0.03), default=1.7)
        rod((x, 0, 0.24), (x, 0, z), 0.024, emit(A, 9) if i % 2 == 0 else chrome())
        cyl(0.045, 0.05, (x, 0, 0.29), brass(), n=16)
    return dict(az=-20, el=9)


def _handheld(shell, mesh, trim, lamp, heart=0.34):
    """A stage microphone standing on its tail."""
    lathe([(0, 0), (0.13, 0), (0.15, 0.03), (0.2, 1.0), (0.26, 1.2), (0.3, 1.27), (0, 1.27)], mat=shell, sharp=30)
    torus(0.158, 0.02, (0, 0, 0.09), trim)
    box((0.09, 0.05, 0.26), (0, -0.175, 0.78), lamp, bevel=0.02)
    ball = sphere(0.385, (0, 0, 1.58), mesh, n=30)
    ball.modifiers.clear()
    w = ball.modifiers.new("w", "WIREFRAME")
    w.thickness = 0.03
    w.use_even_offset = False
    torus(0.315, 0.045, (0, 0, 1.29), trim)
    torus(0.39, 0.042, (0, 0, 1.56), trim, flat=1.3)
    sphere(heart, (0, 0, 1.58), lamp)
    if heart < 0.3:
        sphere(0.365, (0, 0, 1.58), shell)


def choir(A):
    """One microphone, and the seven more it seems to be."""
    with at((0, -0.25, 0.12)):
        _handheld(dark(), chrome(), brass(), emit(A, 5))
        for k in (3, 2, 1):
            for s in (-1, 1):
                c = (0xFF2F7E, 0xE01FC0, 0x8A2BFF)[k - 1]
                body = gem(c, 0.1, deep=0.85)
                line = gem(c, 0.9 - 0.2 * k)
                with at((s * 0.13 * k, 0.24 * k, 0), (0, s * 21 * k, 0), 0.97):
                    _handheld(body, line, line, emit(c, 5.5 - k), 0.2)
    lathe([(0, 0), (0.78, 0), (0.78, 0.08), (0.66, 0.16), (0.3, 0.2), (0.2, 0.26), (0, 0.26)], (0, -0.1, 0), dark())
    torus(0.7, 0.028, (0, -0.1, 0.13), brass())
    light((0, -1.0, 0.9), A, 9, 0.3)
    return dict(az=-10, el=10, wide=1.04)


def ladder(A):
    """A ladder that turns as it climbs: one filter becoming another."""
    H, W = 2.75, 0.6
    P = 0x7A1FFF

    def at_z(z, s):
        t = z / H
        a = math.radians(-38 + 66 * t * t * (3 - 2 * t))
        return (s * W * cos(a), s * W * sin(a), z + 0.1)

    rail = metal(0xC3CCD9, 0.2)
    for s in (-1, 1):
        # Square rails, turned with the ladder.
        bm = studio.grid_mesh(
            lambda i, j: (
                lambda p, a: (
                    p[0] + 0.105 * cos(a + pi / 4 + pi / 2 * j) * 0.9,
                    p[1] + 0.105 * sin(a + pi / 4 + pi / 2 * j) * 0.9,
                    p[2],
                )
            )(at_z(H * i / 90, s), math.atan2(at_z(H * i / 90, 1)[1], at_z(H * i / 90, 1)[0])),
            91, 4, False, True,
        )
        ob = _finish(bm, rail, (0, 0, 0), (0, 0, 0), sharp=40)
        studio.soften(ob, 0.018, 2)
        for z in (0.03, H):
            p = at_z(z, s)
            with at(p, (0, 0, -38 if z < 1 else 28)):
                box((0.21, 0.21, 0.13), (0, 0, 0), brass(), bevel=0.035)
    for i in range(8):
        z = 0.33 + i * 0.305
        c = mix(A, P, max(0, (i - 1) / 6))
        p, q = Vector(at_z(z, -1)), Vector(at_z(z, 1))
        d = (q - p).normalized()
        neon_rod(p, q, 0.085, c, 14)
        for e, k in ((p, 1), (q, -1)):
            rod(e + d * k * 0.06, e + d * k * 0.15, 0.108, brass(), bevel=0.015)
    cyl(0.92, 0.12, (0, 0, 0.06), dark(), bevel=0.04)
    torus(0.83, 0.025, (0, 0, 0.12), emit(A, 6))
    return dict(az=-6, el=13, fill=0.84)


def shards(A):
    """A wave folded until it breaks: a burst of crystal."""
    random.seed(12)
    pal = [A, mix(A, 0xFFFFFF, 0.25), mix(A, 0x7A2BFF, 0.55), mix(A, 0xFF7A3D, 0.35)]

    def crystal(L, r, m):
        n = 6
        k = [random.uniform(0.8, 1.2) for _ in range(n)]
        prof = [(0.55, 0), (1.0, 0.45), (0.9, 0.72)]
        bm = grid_mesh(lambda i, j: (r * prof[j][0] * k[i] * cos(TAU * i / n), r * prof[j][0] * k[i] * sin(TAU * i / n), L * prof[j][1]), n, 3, True)
        bm.verts.ensure_lookup_table()
        tip = bm.verts.new((r * 0.2, 0, L))
        bm.verts.ensure_lookup_table()
        for i in range(n):
            a = bm.verts[i * 3 + 2]
            b = bm.verts[((i + 1) % n) * 3 + 2]
            bm.faces.new((a, b, tip))
        bm.faces.new([bm.verts[i * 3] for i in range(n)][::-1])
        return _finish(bm, m, (0, 0, 0), (0, 0, 0), r * 0.05, 1, sharp=10)

    spikes = [(0, 0, 2.35, 0.3)]
    for i in range(7):
        spikes.append((32 + random.uniform(-6, 6), 360 / 7 * i + 15, random.uniform(1.45, 1.95), random.uniform(0.18, 0.25)))
    for i in range(9):
        spikes.append((62 + random.uniform(-7, 7), 40 * i, random.uniform(0.95, 1.35), random.uniform(0.13, 0.19)))
    for i, (tilt, az, L, r) in enumerate(spikes):
        with at((0, 0, 0.16), (0, 0, az)):
            with at(rot=(0, tilt, 0)):
                crystal(L, r, gem(pal[i % 4], 0.05 if i % 3 else 0.22, 0.0, 1.55, 0.85))
    sphere(0.34, (0, 0, 0.2), emit(A, 16))
    rod((0, 0, 0.2), (0.02, 0, 1.75), 0.07, emit(A, 14), r2=0.01)
    for _ in range(22):
        a, t, d = random.uniform(0, TAU), random.uniform(0.1, 1.2), random.uniform(1.5, 2.05)
        s = random.uniform(0.05, 0.13)
        with at((d * sin(t) * cos(a), d * sin(t) * sin(a), 0.2 + d * cos(t)), [random.uniform(0, 360) for _ in range(3)]), unframed():
            crystal(s * 1.7, s * 0.45, gem(random.choice(pal), 0.9))
    cyl(0.62, 0.12, (0, 0, 0.06), dark(), n=6, bevel=0.03)
    light((0, -0.7, 0.6), A, 14, 0.2)
    return dict(az=-15, el=14)


def impact(A):
    """A hammer coming down, and the plate cracking with light under it."""
    cyl(1.4, 0.22, (0, 0, 0.11), lava(A, 2.2, 0.05, 15, 0x3A3F4A, seed=1.2, fade=((-0.1, 0, 0.22), 1.25)), bevel=0.05, n=8)
    cyl(1.46, 0.08, (0, 0, 0.05), brass(), bevel=0.02, n=8)
    with at((-0.12, 0, 0.27), (0, -27, 0), 1.22):
        head = [(-0.34, 0.0), (0.34, 0.0), (0.38, 0.1), (0.38, 0.36), (0.28, 0.46), (0.28, 0.82), (0.38, 0.92), (0.38, 1.18), (0.34, 1.28), (-0.34, 1.28), (-0.38, 1.18), (-0.38, 0.92), (-0.28, 0.82), (-0.28, 0.46), (-0.38, 0.36), (-0.38, 0.1)]
        prism(head, 0.76, (0, 0, 0), metal(0x8E98AA, 0.3), (90, 0, 0), 0.05)
        for z in (0.23, 1.05):
            box((0.8, 0.8, 0.09), (0, 0, z), brass(), bevel=0.025)
        for y in (-0.385, 0.385):
            cyl(0.15, 0.05, (0, y, 0.64), brass(), (90, 0, 0), 0.015)
            cyl(0.105, 0.06, (0, y, 0.64), gem(A, 1.6), (90, 0, 0), 0.02)
        rod((0.2, 0, 0.64), (1.75, 0, 0.64), 0.09, black())
        for x in (0.42, 1.72):
            rod((x - 0.07, 0, 0.64), (x + 0.07, 0, 0.64), 0.14, brass(), bevel=0.025)
        for k in range(8):
            rod((0.93 + k * 0.088, 0, 0.64), (0.985 + k * 0.088, 0, 0.64), 0.112, rubber(0x2A2018), bevel=0.015)
    torus(0.78, 0.026, (-0.1, 0, 0.26), emit(A, 9))
    random.seed(9)
    for i in range(34):
        a, e = random.uniform(0, TAU), random.uniform(0.2, 0.9)
        d0, L = random.uniform(0.75, 1.15), random.uniform(0.1, 0.34)
        d = Vector((cos(a) * cos(e), sin(a) * cos(e), sin(e)))
        rod(Vector((-0.1, 0, 0.2)) + d * d0, Vector((-0.1, 0, 0.2)) + d * (d0 + L), 0.004, emit(A, 16), n=8, r2=0.016)
    light((-0.1, -0.75, 0.42), A, 11, 0.12)
    return dict(az=-18, el=15, bloom=1.1)


def matrix_mutator(A):
    """Sixteen crosspoints, wired back into each other."""
    prism(rrect(2.4, 2.4, 0.18), 0.26, (0, 0, 0.13), dark(), bevel=0.05)
    prism(rrect(2.47, 2.47, 0.2), 0.06, (0, 0, 0.14), brass(), bevel=0.025)
    prism(rrect(2.2, 2.2, 0.12), 0.02, (0, 0, 0.265), black(), bevel=0.006)
    lit = {(0, 0): 0.42, (1, 2): 0.42, (3, 1): 0.42, (2, 3): 0.42, (0, 3): 0.42, (3, 3): 0.42}
    pos = lambda i, j: ((i - 1.5) * 0.54, (j - 1.5) * 0.54)
    for k in range(5):
        x = (k - 2) * 0.54
        box((0.03, 2.16, 0.02), (x, 0, 0.28), emit(A, 6), bevel=0)
        box((2.16, 0.03, 0.02), (0, x, 0.28), emit(A, 6), bevel=0)
    for i in range(4):
        for j in range(4):
            x, y = pos(i, j)
            if (i, j) in lit:
                cyl(0.19, 0.12, (x, y, 0.33), brass(), n=6, bevel=0.02)
                cyl(0.13, 0.36, (x, y, 0.5), chrome(), bevel=0.03)
                torus(0.135, 0.03, (x, y, 0.56), emit(A, 10))
            else:
                prism(rrect(0.38, 0.38, 0.07), 0.2, (x, y, 0.37), gem(A, 0.3) if (i + j) % 2 else paint(0x050706, 0.05, 1.0), bevel=0.04)
    for a, b, h in (((0, 0), (1, 2), 0.95), ((3, 1), (2, 3), 1.05), ((0, 3), (3, 3), 1.3)):
        p, q = (Vector((*pos(*k), 0.66)) for k in (a, b))
        up = Vector((0, 0, h))
        neon([(1 - t) ** 3 * p + 3 * (1 - t) ** 2 * t * (p + up) + 3 * (1 - t) * t * t * (q + up) + t**3 * q for t in (i / 48 for i in range(49))], 0.08, A, 14)
    return dict(az=-30, el=31)


def constellation(A):
    """A spiral of glass beads and starlight."""
    random.seed(21)
    A, warm, vio = 0x3F78FF, 0xFFA02F, 0x9A3FFF
    with at((0, 0, 1.2), (24, -14, 0)):
        sphere(0.2, mat=emit(0xBFD4FF, 9))
        for arm in range(3):
            prev = Vector((0, 0, 0))
            line = [prev]
            for k in range(1, 12):
                a = TAU * arm / 3 + k * 0.36
                d = 0.24 + 0.098 * k
                p = Vector((d * cos(a), d * sin(a), random.uniform(-0.09, 0.09)))
                r = random.choice((0.055, 0.075, 0.1, 0.125)) * (1.15 - 0.03 * k)
                c = random.choice((A, A, vio, warm))
                if k % 3 == 1:
                    sphere(r * 0.75, p, emit(c, 9), n=32)
                else:
                    sphere(r, p, gem(c, deep=0.8), n=32)
                    sphere(r * 0.3, p, emit(c, 10), n=16)
                line.append(p)
            tube(line, 0.009, emit(A, 3), caps=False)
        for _ in range(60):
            a, d = random.uniform(0, TAU), random.uniform(0.3, 1.45)
            sphere(random.uniform(0.008, 0.02), (d * cos(a), d * sin(a), random.gauss(0, 0.12)), emit(random.choice((A, vio, warm)), 9), n=10)
    light((0, -0.9, 1.0), A, 6)
    return dict(az=-14, el=24, bloom=1.2)


def spectral_memory(A):
    """A spectrum frozen in a block of ice."""
    import bpy

    ice = box((2.0, 0.9, 1.75), (0, 0, 0.98), glass(0xBFE6FF, 0.0, 1.22), bevel=0.09, seg=2)
    sub = ice.modifiers.new("s", "SUBSURF")
    sub.subdivision_type = "SIMPLE"
    sub.levels = sub.render_levels = 5
    tex = bpy.data.textures.new("n", "CLOUDS")
    tex.noise_scale = 0.42
    d = ice.modifiers.new("d", "DISPLACE")
    d.texture, d.strength, d.mid_level = tex, 0.055, 0.5
    hs = [0.34, 0.62, 0.95, 1.28, 1.02, 1.18, 0.7, 0.84, 0.42]
    m = ramp_emit([(0.0, 0x1F2BFF), (0.55, 0x0F9BFF), (1.0, 0x4FF0FF)], 6, 2, 0.2, 1.7)
    for i, h in enumerate(hs):
        box((0.115, 0.115, h), ((i - 4) * 0.19, -0.05, 0.28 + h / 2), m, bevel=0.04)
    prism(rrect(2.5, 1.35, 0.16), 0.12, (0, 0, 0.06), dark(), bevel=0.04)
    prism(rrect(2.36, 1.21, 0.12), 0.05, (0, 0, 0.11), brass(), bevel=0.015)
    random.seed(2)
    for i in range(12):
        s = random.uniform(0.07, 0.17)
        a = random.uniform(0, TAU)
        box((s, s * 1.2, s * 0.8), (1.12 * cos(a), 0.62 * sin(a) - 0.06, 0.12 + s * 0.4), glass(0xDDF4FF, 0.05, 1.3, glow=0.05), [random.uniform(-20, 90) for _ in range(3)], bevel=0.015)
    light((0, -0.9, 0.5), A, 6, 0.2)
    light((0, 0.8, 0.9), A, 10, 0.2)
    return dict(az=-24, el=14)


def mimic(A):
    """A robot singing through sixteen bands."""
    shell = metal(0xAEB6A6, 0.27, coat=0.3)
    with at((0, 0, 1.42), (0, 0, 0)):
        prism(rrect(1.75, 1.6, 0.42, 14), 1.25, (0, 0, 0), shell, (90, 0, 0), 0.12, 5)
        prism(rrect(1.5, 1.34, 0.32, 14), 0.1, (0, -0.62, 0), brass(), (90, 0, 0), 0.03)
        prism(rrect(1.42, 1.26, 0.29, 14), 0.1, (0, -0.645, 0), black(), (90, 0, 0), 0.025)
        for s in (-1, 1):
            with at((s * 0.36, -0.7, 0.2), (90, 0, 0)):
                torus(0.235, 0.045, mat=chrome())
                cyl(0.2, 0.06, mat=emit(A, 9), bevel=0.025)
                cyl(0.085, 0.05, (0, 0, 0.03), black(), bevel=0.01)
            with at((s * 0.9, 0, 0.02), (0, 90, 0)):
                cyl(0.4, 0.2, mat=dark(), bevel=0.05)
                cyl(0.3, 0.12, (0, 0, s * 0.1), brass(), bevel=0.03)
                cyl(0.19, 0.14, (0, 0, s * 0.16), gem(A, 0.8), bevel=0.04)
        prism(rrect(1.4, 1.24, 0.28, 14), 0.05, (0, -0.8, 0), glass(0xE8FFD0), (90, 0, 0), 0.02)
        # The mouth: the sixteen bands of what it hears.
        random.seed(6)
        for i in range(16):
            u = (i - 7.5) / 7.5
            h = 0.09 + 0.3 * (1 - u * u) * (0.55 + 0.45 * sin(i * 2.1 + 0.6) ** 2)
            box((0.042, 0.06, h), (u * 0.52, -0.71, -0.34), emit(A, 8), bevel=0.015)
        prism(rrect(0.95, 0.13, 0.05), 0.9, (0, 0, 0.83), dark(), (90, 0, 0), 0.03)
        rod((0, 0, 0.85), (0, 0, 1.12), 0.035, chrome())
        sphere(0.12, (0, 0, 1.2), gem(A, 0.2))
        sphere(0.05, (0, 0, 1.2), emit(A, 16))
    for z in (0.3, 0.42, 0.54):
        torus(0.4, 0.06, (0, 0, z), steel())
    cyl(0.36, 0.45, (0, 0, 0.4), black())
    lathe([(0, 0), (0.85, 0), (0.85, 0.1), (0.72, 0.2), (0.5, 0.26), (0, 0.26)], mat=dark())
    torus(0.79, 0.03, (0, 0, 0.13), brass())
    light((0, -1.5, 1.3), A, 9, 0.3)
    return dict(az=-24, el=9, fill=0.8)


SCENES = {
    "prism-shifter": (prism_shifter, 0xE7A6FF),
    "membrane-reverb": (membrane, 0xFFC04A),
    "tesseract-delay": (tesseract, 0xD58CFF),
    "orbit-spatial": (orbit, 0x5EE6D0),
    "infinity-comb": (infinity_comb, 0x9BE564),
    "choir-of-one": (choir, 0xFF9ECB),
    "morphing-ladder": (ladder, 0x4FD8FF),
    "variable-tape": (variable_tape, 0xF4A261),
    "shards": (shards, 0xFF5FA2),
    "impact": (impact, 0xFFE14D),
    "matrix-mutator": (matrix_mutator, 0x58E08A),
    "grain-constellation": (constellation, 0xA8C7FF),
    "spectral-memory": (spectral_memory, 0x9FE8FF),
    "mimic": (mimic, 0xC6F06A),
    "equalizer": (equalizer, 0x7EE0A8),
    "compressor": (compressor, 0xFFB454),
    "noise-gate": (noise_gate, 0x8FD4FF),
    "limiter": (limiter, 0xFF6F61),
    "drive": (drive, 0xFF8A3D),
    "chorus": (chorus, 0x6FB7FF),
    "phaser": (phaser, 0xB49BFF),
    "tremolo": (tremolo, 0xFFD166),
    "amp": (amp, 0xFF9B4A),
    "tuner": (tuner, 0x7DFFB0),
}
