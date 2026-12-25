// Lit surfaces: every shape is a height profile over the window, shaded per
// pixel by one key light, a small photo studio reflected in it, and whatever
// glows nearby. Lengths are points, y points down, z points at the viewer.

struct Light { at: vec4<f32>, colour: vec4<f32> };
struct Globals {
    screen: vec2<f32>,
    ppp: f32,
    time: f32,
    // x: number of lights, y: linear target, z: strength of reflections, w: unused.
    n: vec4<f32>,
    // xy: the pointer, or the middle of the window.
    pointer: vec4<f32>,
    lights: array<Light, 48>,
};
@group(0) @binding(0) var<uniform> g: Globals;

const PI: f32 = 3.14159265;
// Towards the key light: up and to the left.
const KEY: vec3<f32> = vec3<f32>(-0.411, -0.593, 0.692);

fn hash(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(0.1031, 0.1030));
    q += dot(q, q.yx + 33.33);
    return fract((q.x + q.y) * q.x);
}
fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x),
               mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
}
fn linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}
fn gamma(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

// ---- the studio ----

// A soft box at `c` (half size `s`) as seen in the disc of reflections.
fn softbox(p: vec2<f32>, c: vec2<f32>, s: vec2<f32>, soft: f32) -> f32 {
    let d = abs(p - c) - s;
    let o = length(max(d, vec2(0.0))) + min(max(d.x, d.y), 0.0);
    return (1.0 - smoothstep(-soft, soft, o)) / (1.0 + soft * 2.5);
}
fn studio(r: vec3<f32>, rough: f32) -> vec3<f32> {
    let p = r.xy / (1.0 + max(r.z, -0.6));
    let soft = 0.03 + rough * 0.75;
    var c = mix(vec3(0.028, 0.030, 0.038), vec3(0.16, 0.175, 0.21), smoothstep(0.7, -0.9, p.y));
    c += vec3(2.9, 2.85, 2.75) * softbox(p, vec2(-0.42, -0.62), vec2(0.34, 0.13), soft);
    c += vec3(0.75, 1.05, 1.55) * softbox(p, vec2(0.78, -0.12), vec2(0.045, 0.42), soft);
    c += vec3(1.30, 0.78, 0.42) * softbox(p, vec2(0.12, 0.84), vec2(0.55, 0.045), soft) * 0.55;
    return c;
}

fn ggx(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32) -> f32 {
    let h = normalize(v + l);
    let a = max(rough * rough, 0.0025);
    let nh = max(dot(n, h), 0.0);
    let d = nh * nh * (a * a - 1.0) + 1.0;
    return min(a * a / (PI * d * d), 40.0) * 0.25;
}

struct Surface {
    n: vec3<f32>,
    albedo: vec3<f32>,
    metal: f32,
    rough: f32,
    // 1: open to the light, 0: in shadow / in a corner.
    lit: f32,
    open: f32,
    emit: vec3<f32>,
};

// Shades a surface at `at`. A flat, open one comes out at its own colour plus
// a little sheen, so lettering keeps the contrast it was given.
fn shade(s: Surface, at: vec2<f32>, z: f32) -> vec3<f32> {
    let eye = vec3(g.screen * vec2(0.5, 0.42), 820.0);
    let v = normalize(eye - vec3(at, z));
    let f0 = mix(vec3(0.04), s.albedo, s.metal);
    // Rounding takes it past 1 where the surface faces the eye, and `pow` of a
    // negative number is not a number: black specks.
    let nv = clamp(dot(s.n, v), 0.02, 1.0);
    let fres = f0 + (max(vec3(1.0 - s.rough), f0) - f0) * pow(1.0 - nv, 5.0);
    let body = s.albedo * (1.0 - 0.55 * s.metal);
    // The key light hangs over the upper left and falls off across the window.
    let from_ = length((at - g.screen * vec2(0.30, 0.10)) / g.screen);
    let fall_ = mix(1.16, 0.80, smoothstep(0.0, 1.05, from_));
    let k = max(dot(s.n, KEY), 0.0) / KEY.z * fall_;
    var c = body * (0.34 * s.open + 0.66 * k * s.lit) / (1.0 - 0.55 * s.metal * 0.45);
    let spec = mix(0.35, 1.0, s.metal) * ggx(s.n, v, KEY, max(s.rough, 0.12)) * max(dot(s.n, KEY), 0.0) * s.lit;
    c += fres * spec * 2.2;
    c += fres * studio(reflect(-v, s.n), s.rough) * s.open * g.n.z;
    let count = u32(g.n.x);
    for (var i = 0u; i < count; i++) {
        let l = g.lights[i];
        let d = vec3(l.at.xy - at, max(l.at.z - z, 1.0));
        let reach = 1.0 - dot(d.xy, d.xy) / (l.at.w * l.at.w);
        if (reach <= 0.0) { continue; }
        let dir = normalize(d);
        let fall = reach * reach * max(dot(s.n, dir), 0.0) * s.open;
        c += l.colour.rgb * fall * (body * 2.2 + fres * ggx(s.n, v, dir, max(s.rough, 0.22)) * 2.6 + 0.045);
    }
    return c + s.emit;
}

// A soft shoulder: highlights roll off, everything below is untouched. The
// brightest channel decides for all three, so a strong light keeps its hue and
// only the very hottest goes toward white.
fn shoulder(c: vec3<f32>) -> vec3<f32> {
    let m = max(max(c.r, c.g), max(c.b, 1e-5));
    if (m <= 0.75) { return c; }
    let to = 0.75 + 0.25 * (1.0 - exp(-(m - 0.75) / 0.25));
    return mix(c * (to / m), vec3(to), clamp((m - 1.3) * 0.16, 0.0, 0.6));
}

fn finish(c: vec3<f32>, a: f32) -> vec4<f32> {
    let x = shoulder(c);
    if (g.n.y > 0.5) { return vec4(x * a, a); }
    return vec4(gamma(max(x, vec3(0.0))) * a, a);
}

// ---- shapes ----

struct Shape {
    @location(0) box_: vec4<f32>,   // centre, half size
    @location(1) form: vec4<f32>,   // radius, bevel, height, kind
    @location(2) colour: vec4<f32>, // gamma rgb, opacity
    @location(3) mat_: vec4<f32>,   // metal, rough, texture, texture strength
    @location(4) emit: vec4<f32>,   // gamma rgb, strength
    @location(5) more: vec4<f32>,   // by kind
};
struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) box_: vec4<f32>,
    @location(2) @interpolate(flat) form: vec4<f32>,
    @location(3) @interpolate(flat) colour: vec4<f32>,
    @location(4) @interpolate(flat) mat_: vec4<f32>,
    @location(5) @interpolate(flat) emit: vec4<f32>,
    @location(6) @interpolate(flat) more: vec4<f32>,
};

fn to_clip(at: vec2<f32>) -> vec4<f32> {
    return vec4(at.x / g.screen.x * 2.0 - 1.0, 1.0 - at.y / g.screen.y * 2.0, 0.0, 1.0);
}

@vertex
fn shape_vs(@builtin(vertex_index) i: u32, s: Shape) -> Out {
    let corner = vec2(f32(i & 1u) * 2.0 - 1.0, f32((i >> 1u) & 1u) * 2.0 - 1.0);
    var grow = 1.0;
    if (s.form.w > 3.5 && s.form.w < 5.5) { grow = s.form.y * 1.05; }
    var o: Out;
    o.at = s.box_.xy + corner * (s.box_.zw + grow);
    o.clip = to_clip(o.at);
    o.box_ = s.box_;
    o.form = s.form;
    o.colour = s.colour;
    o.mat_ = s.mat_;
    o.emit = s.emit;
    o.more = s.more;
    return o;
}

fn sdf(p: vec2<f32>, half_: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half_ + r;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
fn slope(p: vec2<f32>, half_: vec2<f32>, r: f32) -> vec2<f32> {
    let q = abs(p) - half_ + r;
    var d = vec2(0.0);
    if (q.x > 0.0 && q.y > 0.0) { d = q / max(length(q), 1e-4); }
    else if (q.x > q.y) { d = vec2(1.0, 0.0); }
    else { d = vec2(0.0, 1.0); }
    return d * select(vec2(-1.0), vec2(1.0), p >= vec2(0.0));
}

// The texture's tilt of the surface (xy) and what it does to the colour (z).
fn grain(kind: f32, p: vec2<f32>, k: f32) -> vec3<f32> {
    if (kind < 0.5) { return vec3(0.0, 0.0, 1.0); }
    if (kind < 1.5) { // powder coat
        let q = p * 1.7;
        let a = noise(q) - 0.5;
        let b = noise(q + 17.3) - 0.5;
        return vec3(vec2(a, b) * 0.16 * k, 1.0 + (a + b) * 0.07 * k);
    }
    if (kind < 2.5) { // metal brushed along x
        let y = p.y * 2.0;
        let a = noise(vec2(p.x * 0.012, y * 1.9)) - 0.5;
        let b = noise(vec2(p.x * 0.05 + 9.0, y * 0.9)) - 0.5;
        return vec3(0.0, (a + 0.6 * b) * 0.20 * k, 1.0 + (a * 0.13 + b * 0.09) * k);
    }
    if (kind < 3.5) { // carbon weave
        let c = p / 5.0;
        let cell = floor(c);
        let odd = fract((cell.x + cell.y) * 0.5) > 0.25;
        let f = fract(c) - 0.5;
        if (odd) { return vec3(f.x * 0.75 * k, 0.0, 0.82 + 0.14 * noise(vec2(p.x * 0.2, p.y * 3.0))); }
        return vec3(0.0, f.y * 0.75 * k, 1.06 + 0.14 * noise(vec2(p.x * 3.0, p.y * 0.2)));
    }
    // a grille: round holes on a hexagonal pitch
    let s = vec2(5.0, 8.66);
    let a = (fract(p / s) - 0.5) * s;
    let b = (fract(p / s + 0.5) - 0.5) * s;
    let q = select(b, a, dot(a, a) < dot(b, b));
    let d = length(q);
    let hole = smoothstep(1.75, 1.15, d);
    let lip = smoothstep(2.3, 1.7, d) * (1.0 - hole);
    return vec3(q / max(d, 1e-3) * lip * -0.8 * k, mix(1.0, 0.10, hole * k));
}

@fragment
fn shape_fs(i: Out) -> @location(0) vec4<f32> {
    let p = i.at - i.box_.xy;
    let half_ = i.box_.zw;
    let r = min(i.form.x, min(half_.x, half_.y));
    let bevel = max(i.form.y, 0.01);
    let kind = i.form.w;
    let px = 1.0 / g.ppp;
    let d = sdf(p, half_, r);
    let opacity = i.colour.a;

    if (kind > 4.5 && kind < 5.5) { // light in the air, added
        let t = clamp(1.0 - max(d, 0.0) / bevel, 0.0, 1.0);
        // Less of it shows in a bright room.
        let a = t * t * t * i.emit.w * opacity * min(g.n.z + 0.1, 1.0);
        return vec4(gamma(clamp(linear(i.emit.rgb) * a, vec3(0.0), vec3(1.0))), 0.0);
    }
    if (kind > 3.5 && kind < 4.5) { // a cast shadow
        let t = 1.0 - smoothstep(-bevel, bevel, d);
        return vec4(i.colour.rgb * t * opacity, t * opacity);
    }
    let cover = clamp(0.5 - d / px, 0.0, 1.0);
    if (cover <= 0.0) { discard; }

    var s: Surface;
    s.albedo = linear(i.colour.rgb);
    s.metal = i.mat_.x;
    s.rough = i.mat_.y;
    s.lit = 1.0;
    s.open = 1.0;
    s.n = vec3(0.0, 0.0, 1.0);
    let glow = linear(i.emit.rgb) * i.emit.w;
    s.emit = vec3(0.0);
    let t = clamp(-d / bevel, 0.0, 1.0);
    let out_ = slope(p, half_, r);
    let height = i.form.z;

    if (kind < 0.5) { // a raised slab, its edge rolled over
        let e = 1.0 - t;
        let steep = e / sqrt(max(1.0 - e * e, 0.08)) * height / bevel;
        let tex = grain(i.mat_.z, p + i.more.zw, i.mat_.w);
        // `more.y`: how far the face is dished (+) or domed (-).
        let bow = p / max(half_, vec2(1.0)) * -i.more.y * t;
        s.n = normalize(vec3(out_ * steep + tex.xy + bow, 1.0));
        s.albedo *= tex.z;
        // Lit from within up to `more.x` of its height: brightest at the core.
        let level = i.more.x;
        if (i.emit.w > 0.0) {
            let y = 1.0 - (p.y / half_.y * 0.5 + 0.5);
            let edge = 1.5 * px / half_.y;
            let full = select(1.0 - smoothstep(level - edge, level + edge, y), 1.0, level >= 0.999);
            let q = p / half_;
            let core = 0.30 + 0.62 * t * (1.0 - 0.55 * min(dot(q, q), 1.0));
            let line = exp(-abs(y - level) * half_.y * 0.55) * step(level, 0.998) * step(0.002, level);
            s.emit = glow * (core * full + 0.05 + line * 0.55);
        }
    } else if (kind < 1.5) { // a recess: walls turn away, the light throws a shadow in
        let e = 1.0 - t;
        let steep = e / sqrt(max(1.0 - e * e, 0.08)) * height / bevel;
        let tex = grain(i.mat_.z, p + i.more.zw, i.mat_.w);
        s.n = normalize(vec3(-out_ * steep + tex.xy, 1.0));
        s.albedo *= tex.z;
        let reach = height * 1.15;
        let from_ = sdf(p + KEY.xy / KEY.z * reach * 0.6, half_, r);
        s.lit = 1.0 - 0.85 * smoothstep(-reach * 0.75, reach * 0.30, from_);
        s.open = mix(0.55, 1.0, smoothstep(0.0, height * 2.2, -d));
        s.emit = glow * (0.35 + 0.65 * smoothstep(0.0, height * 4.0, -d));
    } else if (kind < 2.5) { // a dome: lamps, screw heads, jewels
        let q = p / half_;
        let z = sqrt(max(1.0 - dot(q, q), 0.0));
        s.n = normalize(vec3(q * height, z + 0.12));
        // `more.x` 1: a screw's slot at angle `more.y`.
        if (i.more.x > 0.5) {
            let a = vec2(cos(i.more.y), sin(i.more.y));
            let across = abs(dot(q, vec2(-a.y, a.x)));
            let along = abs(dot(q, a));
            let cross_ = min(max(across - 0.13, along - 0.7), max(along - 0.13, across - 0.7));
            let cut = smoothstep(0.06, -0.06, cross_);
            s.albedo *= 1.0 - 0.8 * cut;
            s.open = 1.0 - 0.75 * cut;
            s.lit = 1.0 - 0.8 * cut;
        }
        s.emit = glow * (0.28 + 1.0 * z * z * z);
    } else if (kind < 3.5) { // a knob: knurled skirt, spun top, a lit pointer
        let q = p / half_;
        let rho = length(q);
        let a = atan2(q.y, q.x);
        let radial = q / max(rho, 1e-3);
        let tangent = vec2(-radial.y, radial.x);
        let turn = i.more.x;
        let top = 0.76;
        if (rho > top) {
            let u = (rho - top) / (1.0 - top);
            let teeth = floor(clamp(half_.x * 1.5, 18.0, 64.0));
            let k = sin((a - turn) * teeth);
            s.n = normalize(vec3(radial * (0.45 + 1.9 * u * u) + tangent * k * 0.55 * (1.0 - 0.4 * u), 0.8));
            s.albedo *= 0.62 + 0.22 * k;
            s.rough = max(s.rough, 0.38);
            s.open = 1.0 - 0.35 * u;
        } else {
            let u = rho / top;
            let ring = noise(vec2(rho * half_.x * 5.0, 3.7)) - 0.5;
            let ring2 = noise(vec2(rho * half_.x * 1.6, 1.3)) - 0.5;
            let rim = smoothstep(0.86, 1.0, u);
            s.n = normalize(vec3(radial * (rim * 1.1 - 0.16 * u * (1.0 - rim) + ring * 0.05), 1.0));
            // Spun metal: two fans of light that stand still as it turns.
            let fan = pow(abs(cos(a + 0.62)), 10.0) + 0.55 * pow(abs(sin(a + 0.62)), 16.0);
            s.albedo *= 0.88 + 0.55 * fan * (0.35 + 0.65 * u) * i.more.y + (ring + ring2) * 0.16;
            let dir = vec2(cos(turn), sin(turn));
            let along = dot(q, dir);
            let across = abs(dot(q, vec2(-dir.y, dir.x))) * half_.x;
            let wide = max(half_.x * 0.045, 0.9);
            let end = max(0.30 - along, along - 0.68) * half_.x;
            let line = smoothstep(px, -px, max(across - wide, end));
            s.albedo = mix(s.albedo, vec3(0.01), line * 0.85);
            s.emit = glow * line;
        }
    } else if (kind > 7.5) { // a pane of tinted glass: what is below shows through it
        let e = 1.0 - t;
        let steep = e / sqrt(max(1.0 - e * e, 0.08)) * height / bevel;
        let n = normalize(vec3(out_ * steep + p / max(half_, vec2(1.0)) * 0.04, 1.0));
        let eye = vec3(g.screen * vec2(0.5, 0.42), 900.0);
        let v = normalize(eye - vec3(i.at, 0.0));
        let f = 0.05 + 0.95 * pow(1.0 - max(dot(n, v), 0.0), 4.0);
        let y = p.y / half_.y * 0.5 + 0.5;
        // The body: darker toward the top, light gathered at the foot.
        var body = s.albedo * (0.50 + 0.60 * y * y) + s.albedo * 0.40 * exp(-(1.0 - y) * half_.y * 0.16);
        var c = studio(reflect(-v, n), 0.05) * f * g.n.z * 1.25;
        // The rim catches the key light on one side and the fill on the other.
        c += vec3(1.0, 0.98, 0.95) * pow(max(dot(out_, normalize(KEY.xy)), 0.0), 2.0) * e * e * 0.55 * g.n.z;
        c += vec3(0.55, 0.70, 1.0) * pow(max(-dot(out_, normalize(KEY.xy)), 0.0), 3.0) * e * e * 0.18 * g.n.z;
        // Two tall windows laid across it; they slide against the pointer.
        let slide = (g.pointer.x / max(g.screen.x, 1.0) - 0.5) * 0.5;
        let w = (i.at.x + p.y * 0.62) / 260.0 + slide * 1.4;
        let bands = smoothstep(0.30, 0.36, fract(w)) * smoothstep(0.62, 0.52, fract(w))
            + 0.55 * smoothstep(0.68, 0.71, fract(w)) * smoothstep(0.78, 0.75, fract(w));
        c += vec3(0.80, 0.90, 1.0) * bands * 0.022 * (1.0 - 0.75 * y) * i.more.x * g.n.z;
        // A gleam that crosses it once: `more.y` is how far it has come.
        let at_ = (p.x + p.y * 0.6) / (half_.x + half_.y * 0.6);
        let gleam = i.more.y * 2.8 - 1.4;
        c += (vec3(0.5) + s.albedo) * exp(-pow((at_ - gleam) * 5.0, 2.0)) * 0.26 * step(0.001, i.more.y) * step(i.more.y, 0.999);
        // Light in its edge.
        c += glow * (exp(d / 1.6) * 0.95 + exp(d / 7.0) * 0.30);
        let count = u32(g.n.x);
        for (var j = 0u; j < count; j++) {
            let l = g.lights[j];
            let q = vec3(l.at.xy - i.at, max(l.at.z, 1.0));
            let reach = 1.0 - dot(q.xy, q.xy) / (l.at.w * l.at.w);
            if (reach > 0.0) {
                let fall = reach * reach;
                c += l.colour.rgb * fall * (ggx(n, v, normalize(q), 0.42) * 0.06 + 0.014 + 0.30 * e * e * max(dot(n, normalize(q)), 0.0));
            }
        }
        let a = opacity * cover;
        let shine = gamma(shoulder(max(c, vec3(0.0)))) * cover * min(opacity * 1.6, 1.0);
        return vec4(gamma(shoulder(body)) * a + shine, min(a + 0.15 * max(shine.r, max(shine.g, shine.b)), 1.0));
    } else if (kind > 6.5) { // a board drilled with countersunk holes, a pin in each
        let e = 1.0 - t;
        let steep = e / sqrt(max(1.0 - e * e, 0.08)) * height / bevel;
        let tex = grain(i.mat_.z, p, i.mat_.w);
        s.n = normalize(vec3(out_ * steep + tex.xy, 1.0));
        s.albedo *= tex.z;
        let pitch = max(i.more.x, 1.0);
        let hole = i.more.y;
        let q = p + half_ - i.more.zw;
        let inside = all(q > vec2(0.0)) && all(q < 2.0 * (half_ - i.more.zw));
        if (inside) {
            let c = (fract(q / pitch) - 0.5) * pitch;
            let rho = length(c);
            let dir = c / max(rho, 1e-3);
            let sink = smoothstep(hole + px, hole - px, rho);
            if (sink > 0.0) {
                // The cone down to the hole, then the pin standing in it.
                let pin = hole * 0.50;
                let cone = normalize(vec3(-dir * 1.5, 1.0));
                s.n = normalize(mix(s.n, cone, sink));
                s.albedo *= mix(1.0, 0.42, sink);
                s.open = mix(1.0, 0.75, sink);
                // The upper left wall keeps the light off the floor.
                s.lit = mix(1.0, smoothstep(-0.1, 0.75, dot(dir, vec2(0.57, 0.82)) * 0.5 + 0.5), sink);
                let on = smoothstep(pin + px * 0.7, pin - px * 0.7, rho);
                if (on > 0.0) {
                    let u = c / max(pin, 0.1);
                    let z = sqrt(max(1.0 - min(dot(u, u), 1.0), 0.0));
                    s.n = normalize(mix(s.n, normalize(vec3(u * 0.9, z + 0.25)), on));
                    s.albedo = mix(s.albedo, linear(i.emit.rgb), on);
                    s.metal = mix(s.metal, 0.9, on);
                    s.rough = mix(s.rough, 0.28, on);
                    s.lit = mix(s.lit, 1.0, on);
                    s.open = mix(s.open, 0.9, on);
                }
            }
        }
    } else { // glass over what is below: only its reflections, added
        let e = 1.0 - t;
        let steep = e * e * height / bevel;
        let n = normalize(vec3(out_ * steep + p / max(half_, vec2(1.0)) * 0.05, 1.0));
        let eye = vec3(g.screen * vec2(0.5, 0.42), 1500.0);
        let v = normalize(eye - vec3(i.at, 0.0));
        let f = 0.04 + 0.96 * pow(1.0 - max(dot(n, v), 0.0), 5.0);
        var c = studio(reflect(-v, n), 0.05) * f;
        // One long window laid across the pane.
        let w = (p.x + p.y * 0.55) / max(half_.x, 1.0);
        c += vec3(0.75, 0.85, 1.0) * i.colour.a * 0.06 * smoothstep(0.25, -0.75, w) * smoothstep(1.0, -1.0, p.y / half_.y);
        let count = u32(g.n.x);
        for (var j = 0u; j < count; j++) {
            let l = g.lights[j];
            let q = vec3(l.at.xy - i.at, max(l.at.z, 1.0));
            let reach = 1.0 - dot(q.xy, q.xy) / (l.at.w * l.at.w);
            if (reach > 0.0) { c += l.colour.rgb * reach * reach * ggx(n, v, normalize(q), 0.62) * 0.03; }
        }
        return vec4(gamma(clamp(c * opacity, vec3(0.0), vec3(1.0))) * cover, 0.0);
    }
    return finish(shade(s, i.at, height), cover * opacity);
}

// ---- cables ----

struct CableIn {
    @location(0) at: vec2<f32>,
    @location(1) side: vec2<f32>,   // unit normal of the course
    @location(2) run: vec4<f32>,    // across -1..1, distance along, half width, kind (0 cable, 1 shadow)
    @location(3) colour: vec4<f32>, // gamma rgb, opacity
    @location(4) glow: vec4<f32>,   // gamma rgb, strength
    @location(5) wave: vec4<f32>,   // phase, wave length, braid 0..1, selected 0..1
};
struct CableOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) side: vec2<f32>,
    @location(2) run: vec4<f32>,
    @location(3) colour: vec4<f32>,
    @location(4) glow: vec4<f32>,
    @location(5) wave: vec4<f32>,
};
@vertex
fn cable_vs(c: CableIn) -> CableOut {
    return CableOut(to_clip(c.at), c.at, c.side, c.run, c.colour, c.glow, c.wave);
}
@fragment
fn cable_fs(c: CableOut) -> @location(0) vec4<f32> {
    let u = c.run.x;
    let wide = c.run.z;
    if (c.run.w > 0.5) {
        let k = max(1.0 - abs(u), 0.0);
        let a = c.colour.a * k * k * (3.0 - 2.0 * k);
        return vec4(c.colour.rgb * a, a);
    }
    // The mesh reaches past the jacket by its halo: `core` is the jacket.
    let core = wide / max(wide + 7.0, 1.0);
    let w = u / core;
    let edge = clamp((1.0 - abs(w)) * wide * g.ppp + 0.5, 0.0, 1.0);
    let travel = fract((c.run.y - c.wave.x) / max(c.wave.y, 1.0));
    let crest = exp(-pow((travel - 0.5) * 5.2, 2.0));
    let flow = c.glow.w * (0.40 + 1.15 * crest);
    let light = linear(c.glow.rgb);
    // Light in the air round it.
    let air = pow(max(1.0 - abs(u), 0.0), 2.2) * flow * 0.55 * min(g.n.z + 0.1, 1.0);
    var halo = light * air;
    halo += linear(vec3(1.0, 0.78, 0.25)) * c.wave.w * pow(max(1.0 - abs(u), 0.0), 1.6) * 0.5;
    if (edge <= 0.0) { return vec4(gamma(clamp(halo * c.colour.a, vec3(0.0), vec3(1.0))), 0.0); }
    var s: Surface;
    let x = clamp(w, -1.0, 1.0);
    let z = sqrt(max(1.0 - x * x, 0.02));
    s.n = normalize(vec3(c.side * x, z));
    // A braided sleeve: two crossing helices.
    let wrap = asin(x) * 0.6366 * 2.0;
    let pitch = c.run.y / max(wide * 1.5, 2.0);
    let strands = 0.5 + 0.5 * sin((pitch + wrap) * PI * 2.0) * sin((pitch - wrap) * PI * 2.0);
    let braid = c.wave.z * smoothstep(1.6, 3.2, wide);
    s.albedo = linear(c.colour.rgb) * mix(1.0, 0.55 + 0.75 * strands, braid);
    s.metal = 0.15;
    s.rough = mix(0.28, 0.48, braid);
    s.lit = 1.0;
    s.open = 0.55 + 0.45 * z;
    let heart = pow(z, 3.0);
    s.emit = light * flow * (0.30 + 1.25 * heart) + mix(light, vec3(1.0), 0.6) * c.glow.w * crest * pow(heart, 3.0) * 0.8;
    s.emit += linear(vec3(1.0, 0.78, 0.25)) * c.wave.w * pow(abs(x), 4.0) * 0.9;
    let body = finish(shade(s, c.at, 6.0), edge * c.colour.a);
    let rest = gamma(clamp(halo * c.colour.a, vec3(0.0), vec3(1.0))) * (1.0 - edge);
    return vec4(body.rgb + rest, body.a);
}
