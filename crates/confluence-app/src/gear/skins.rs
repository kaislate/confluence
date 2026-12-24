//! The gear finishes: graphite (the default), silver, candy (each device
//! moulded in its own colour), broadcast (warm ivory panels, oxblood
//! legends, amber phosphor - the look of pin-matrix and broadcast gear, not a
//! dark-neon app) and slate (matte smoked charcoal that hardly glows). Panel values from the design study's mockup; the ground,
//! bed and accent tokens from the design review.

use eframe::egui::Color32;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Finish {
    #[default]
    Graphite,
    Silver,
    Candy,
    Broadcast,
    Slate,
}

impl Finish {
    pub fn all() -> [Finish; 5] {
        [Finish::Graphite, Finish::Silver, Finish::Candy, Finish::Broadcast, Finish::Slate]
    }

    pub fn name(self) -> &'static str {
        match self {
            Finish::Graphite => "Graphite",
            Finish::Silver => "Silver",
            Finish::Candy => "Candy",
            Finish::Broadcast => "Broadcast",
            Finish::Slate => "Slate",
        }
    }

    /// The finish called `name` (as [`name`](Self::name) gives it).
    pub fn from_name(name: &str) -> Option<Finish> {
        Finish::all().into_iter().find(|f| f.name().eq_ignore_ascii_case(name.trim()))
    }
}

/// How a finish paints: the panel's gradient stops, ink and OLED colours,
/// the ground the panels sit on, and the strengths of the knob light and
/// shade and the panel's bevels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GearSkin {
    pub finish: Finish,
    /// Panel gradient: light corner, middle, dark corner.
    pub p1: Color32,
    pub p2: Color32,
    pub p3: Color32,
    /// Labels etched in the panel.
    pub ink: Color32,
    /// OLED text.
    pub oled: Color32,
    /// Knob highlight strength (proportional light).
    pub light_k: f32,
    /// Knob shade opacity (multiply).
    pub shade_k: f32,
    /// Panel bevel: highlight (top-left) and shadow (bottom-right) alphas.
    pub hl: f32,
    pub sh: f32,
    /// A machined band round the knob cap.
    pub band: bool,
    /// Panels take the device's colour.
    pub mould: bool,
    /// The rack's ground: screens, rails, the inspector.
    pub ground: Color32,
    /// Ink on the ground (the ground's own labels).
    pub ground_ink: Color32,
    /// The matrix bed and other recesses cut into the ground.
    pub bed: Color32,
    /// Trays cut into a panel (the meter tray).
    pub well: Color32,
    /// The lit tab, the selection ring.
    pub accent: Color32,
    /// Grain over the ground: alpha, and whether it is light (on dark) or dark.
    pub grain: f32,
    pub grain_light: bool,
    /// The light copy under etched text.
    pub etch: f32,
    /// The glass reflection on pills.
    pub glass: f32,
    /// How strongly anything glows: 1 is the full light of the desk.
    pub glow: f32,
    /// The most saturation a colour keeps (1: every colour as it is).
    pub chroma: f32,
    /// How strongly surfaces reflect (a light finish wants less).
    pub gloss: f32,
}

/// The colour candy panels take when no device colour is given (the first
/// of the device palette).
pub const CANDY_DEFAULT: Color32 = DEVICE_PALETTE[0];

/// The eight default device colours, ordered so neighbours separate under
/// deuteranopia; red is kept for faults. Candy moulds a device in its
/// colour, graphite and silver mark it with a dot, and the matrix bands take
/// the same one, so a device looks the same on every screen.
pub const DEVICE_PALETTE: [Color32; 8] = [
    Color32::from_rgb(0x30, 0x96, 0xff),
    Color32::from_rgb(0xff, 0x7d, 0x14),
    Color32::from_rgb(0x00, 0xc9, 0xa0),
    Color32::from_rgb(0xe0, 0x52, 0xff),
    Color32::from_rgb(0xff, 0xc8, 0x1a),
    Color32::from_rgb(0x5a, 0x35, 0xff),
    Color32::from_rgb(0xff, 0x4a, 0x8d),
    Color32::from_rgb(0x52, 0xd0, 0x22),
];

/// The default colour of the device with palette index `n` (its lowest
/// slot id, or its position's index when it has no slots yet).
pub fn palette_color(palette: &[Color32], n: u32) -> Color32 {
    if palette.is_empty() {
        CANDY_DEFAULT
    } else {
        palette[n as usize % palette.len()]
    }
}

pub const GREEN: Color32 = Color32::from_rgb(0x4c, 0xd9, 0x64);
pub const AMBER: Color32 = Color32::from_rgb(0xff, 0xb0, 0x3a);
pub const RED: Color32 = Color32::from_rgb(0xff, 0x4d, 0x4d);
pub const OLED_AMBER: Color32 = Color32::from_rgb(0xff, 0xcf, 0x5a);
pub const OLED_CYAN: Color32 = Color32::from_rgb(0x8f, 0xf0, 0xff);

fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// `c` moved `amount` (0..1) toward white (positive) or black (negative).
pub fn shift(c: Color32, amount: f32) -> Color32 {
    let f = |v: u8| {
        let v = v as f32;
        let out = if amount >= 0.0 { v + (255.0 - v) * amount } else { v * (1.0 + amount) };
        out.round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// `c` with its saturation reduced by `amount` (0..1) toward its own grey.
pub fn desaturate(c: Color32, amount: f32) -> Color32 {
    let grey = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    let f = |v: u8| (v as f32 + (grey - v as f32) * amount.clamp(0.0, 1.0)).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// How bright a muted colour may be: a deep tone, never a pastel.
const DEEP: f32 = 0.80;

/// `c` (0..1 a channel) with no more than `limit` (0..1) of saturation, and
/// the deeper the more it has. What is above that is brought down, greys and
/// quiet colours stay as they are, so it may be asked for twice.
pub fn limit_chroma(c: [f32; 3], limit: f32) -> [f32; 3] {
    // A step of slack, so rounding does not pull it further each time.
    const STEP: f32 = 1.0 / 255.0;
    let extent = |c: &[f32; 3]| {
        let most = c[0].max(c[1]).max(c[2]);
        (most, most - c[0].min(c[1]).min(c[2]))
    };
    let mut c = c;
    let (most, spread) = extent(&c);
    if spread > limit * most + STEP {
        let grey = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
        let t = (spread - limit * most) / (spread + limit * (grey - most));
        c = c.map(|v| v + (grey - v) * t);
    }
    let (most, spread) = extent(&c);
    let deep = 1.0 - (1.0 - DEEP) * (spread / (limit * most).max(1e-3)).min(1.0);
    if most > deep + STEP {
        c = c.map(|v| v * deep / most);
    }
    c
}

/// Relative luminance (0..1) of an opaque colour.
pub fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// Black or white, whichever reads better on `c`.
pub fn ink_on(c: Color32) -> Color32 {
    let dark = hex(0x1c1d21);
    if contrast(dark, c) >= contrast(Color32::WHITE, c) {
        dark
    } else {
        Color32::WHITE
    }
}

/// The WCAG contrast ratio of two opaque colours (1..21).
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The contrast floor for text: 4.5 : 1, the WCAG AA figure for body text.
/// Everything the app letters is small (9 to 13 px), so one floor serves.
pub const TEXT_FLOOR: f32 = 4.5;
/// The floor for marks that are not text (pins, rules, rings): 3 : 1.
pub const MARK_FLOOR: f32 = 3.0;

/// `ink` laid over `surface` at strength `k` (0..1), as the opaque colour seen.
pub fn over(surface: Color32, ink: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0) * ink.a() as f32 / 255.0;
    // `ink` is premultiplied: undo it before mixing.
    let un = |v: u8| if ink.a() == 0 { 0.0 } else { v as f32 * 255.0 / ink.a() as f32 };
    let f = |s: u8, i: u8| (s as f32 + (un(i) - s as f32) * k).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(surface.r(), ink.r()), f(surface.g(), ink.g()), f(surface.b(), ink.b()))
}

/// The least strength (0..1) at which `ink` over `surface` surely reaches
/// `floor` contrast; 1 when even the full ink does not.
pub fn floor_strength(surface: Color32, ink: Color32, floor: f32) -> f32 {
    if contrast(over(surface, ink, 1.0), surface) < floor {
        return 1.0;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if contrast(over(surface, ink, mid), surface) >= floor {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // A step and a half of 8-bit alpha over, so rounding cannot land under.
    (hi + 1.5 / 255.0).min(1.0)
}

impl GearSkin {
    pub fn preset(finish: Finish) -> GearSkin {
        match finish {
            Finish::Graphite => GearSkin {
                finish,
                p1: hex(0x2f323c),
                p2: hex(0x1e2028),
                p3: hex(0x14161c),
                ink: hex(0xe8e8ec),
                oled: OLED_AMBER,
                light_k: 1.0,
                shade_k: 0.68,
                hl: 0.10,
                sh: 0.55,
                band: true,
                mould: false,
                ground: hex(0x101217),
                ground_ink: hex(0xd8d8de),
                bed: hex(0x0a0b0f),
                well: hex(0x0d0e13),
                accent: hex(0xffb71a),
                grain: 0.035,
                grain_light: true,
                etch: 0.16,
                glass: 0.14,
                glow: 1.0,
                chroma: 1.0,
                gloss: 1.0,
            },
            Finish::Silver => GearSkin {
                finish,
                p1: hex(0xcaccce),
                p2: hex(0xbbbdbf),
                p3: hex(0xaeafb1),
                ink: hex(0x25272b),
                oled: OLED_AMBER,
                light_k: 0.62,
                shade_k: 0.68,
                hl: 0.85,
                sh: 0.28,
                band: false,
                mould: false,
                ground: hex(0xa7a9ad),
                ground_ink: hex(0x1d1f23),
                bed: hex(0x9c9ea1),
                well: hex(0xa2a4a7),
                // Dark enough to read as a mark on the ground and the bed (3:1).
                accent: hex(0x1e4a92),
                grain: 0.03,
                grain_light: false,
                etch: 0.55,
                glass: 0.08,
                glow: 1.0,
                chroma: 1.0,
                gloss: 0.55,
            },
            Finish::Candy => GearSkin::moulded(CANDY_DEFAULT),
            // Warm ivory silk-screen, oxblood legends, amber phosphor: the
            // palette of pin-matrix and broadcast hardware rather than a dark
            // neon interface. The floor machinery keeps it legible like Silver.
            Finish::Broadcast => GearSkin {
                finish,
                p1: hex(0xdcd6c6),
                p2: hex(0xd0c9b7),
                p3: hex(0xc1b9a5),
                ink: hex(0x2b2a23),
                oled: OLED_AMBER,
                light_k: 0.62,
                shade_k: 0.68,
                hl: 0.22,
                sh: 0.40,
                band: true,
                mould: false,
                // Two-tone like a real rack: a darker desk, an ivory panel.
                // The bed stays light enough that full ink on it still clears
                // the floor with room above it for emphasis.
                ground: hex(0xaca493),
                ground_ink: hex(0x17160f),
                bed: hex(0x9a9281),
                well: hex(0x8f8776),
                // Deep oxblood: dark enough to read as a mark on the bed (3:1).
                accent: hex(0x73251a),
                grain: 0.045,
                grain_light: false,
                etch: 0.5,
                glass: 0.16,
                glow: 1.0,
                chroma: 1.0,
                gloss: 0.55,
            },
            // Matte smoked charcoal: the depth and the glass of graphite with
            // the light turned down, one brass accent and muted colours.
            Finish::Slate => GearSkin {
                finish,
                p1: hex(0x3a3d40),
                p2: hex(0x2a2d2f),
                p3: hex(0x1d1f21),
                ink: hex(0xe0e2e2),
                oled: hex(0xd8d6cc),
                light_k: 0.80,
                shade_k: 0.68,
                hl: 0.07,
                sh: 0.38,
                band: true,
                mould: false,
                ground: hex(0x181a1b),
                ground_ink: hex(0xd4d6d6),
                bed: hex(0x111314),
                well: hex(0x141617),
                accent: hex(0xc9aa78),
                grain: 0.025,
                grain_light: true,
                etch: 0.10,
                glass: 0.08,
                glow: 0.26,
                chroma: 0.50,
                gloss: 0.36,
            },
        }
    }

    /// The candy finish moulded in `color`.
    pub fn moulded(color: Color32) -> GearSkin {
        GearSkin {
            finish: Finish::Candy,
            p1: shift(color, 0.25),
            p2: color,
            p3: shift(color, -0.25),
            // A deep colour is lettered in light, the rest in their own dark.
            ink: if contrast(shift(color, -0.86), color) >= 5.0 { shift(color, -0.86) } else { Color32::WHITE },
            oled: OLED_AMBER,
            light_k: 0.62,
            shade_k: 0.68,
            hl: 0.45,
            sh: 0.22,
            band: false,
            mould: true,
            ground: hex(0xefe9e4),
            ground_ink: hex(0x3d3d42),
            bed: hex(0xd8d2cf),
            well: shift(color, -0.38),
            accent: hex(0x3d3d42),
            grain: 0.025,
            grain_light: false,
            etch: 0.45,
            glass: 0.10,
            glow: 1.0,
            chroma: 1.0,
            gloss: 0.55,
        }
    }

    /// This finish for a device of `color`: candy panels take the colour.
    pub fn for_device(self, color: Option<Color32>) -> GearSkin {
        match (self.mould, color) {
            (true, Some(c)) => GearSkin::moulded(c),
            _ => self,
        }
    }

    /// This finish with the power off: the panel desaturated and darkened,
    /// the ink dimmed.
    pub fn powered_off(self) -> GearSkin {
        let off = |c: Color32| shift(desaturate(c, 0.6), -0.18);
        GearSkin {
            p1: off(self.p1),
            p2: off(self.p2),
            p3: off(self.p3),
            ink: self.ink.gamma_multiply(0.55),
            well: off(self.well),
            hl: self.hl * 0.6,
            ..self
        }
    }

    /// `color` as this finish shows it: a device's own, a palette's, a lamp's.
    pub fn muted(&self, color: Color32) -> Color32 {
        if self.chroma < 1.0 {
            let [r, g, b, a] = color.to_array();
            let c = limit_chroma([r, g, b].map(|v| v as f32 / 255.0), self.chroma);
            let [r, g, b] = c.map(|v| (v * 255.0).round() as u8);
            Color32::from_rgba_premultiplied(r, g, b, a)
        } else {
            color
        }
    }

    /// Whether the finish keeps its light down.
    pub fn calm(&self) -> bool {
        self.glow < 1.0
    }

    /// Whether the finish is light (ink is dark).
    pub fn light(&self) -> bool {
        luminance(self.ground) > 0.3
    }

    /// The surface `ink` is lettered on: the panel for the panel's own ink,
    /// the ground for everything else (its ink, the accent, status colours).
    /// On a light finish the ground counts as its bed, the darkest it gets,
    /// so a floor met here holds in the recesses too (on a dark finish the
    /// bed is darker than the ground, which only helps light ink).
    pub fn surface_of(&self, ink: Color32) -> Color32 {
        if ink == self.ink && self.ink != self.ground_ink {
            self.p2
        } else if self.light() {
            self.bed
        } else {
            self.ground
        }
    }

    /// The strength text in `ink` is drawn at when `k` (0..1) is asked for:
    /// `k`, raised to the least strength that keeps [`TEXT_FLOOR`] against
    /// the surface it is on. Emphasis stays a matter of degree; nothing
    /// drops below the floor on any finish.
    pub fn text_strength(&self, ink: Color32, k: f32) -> f32 {
        k.clamp(0.0, 1.0).max(floor_strength(self.surface_of(ink), ink, TEXT_FLOOR))
    }

    /// `ink` at the strength [`text_strength`](Self::text_strength) gives.
    pub fn text(&self, ink: Color32, k: f32) -> Color32 {
        ink.gamma_multiply(self.text_strength(ink, k))
    }

    /// Ink for an accent-filled control.
    pub fn on_accent(&self) -> Color32 {
        ink_on(self.accent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presets_carry_the_settled_strengths() {
        assert_eq!(GearSkin::preset(Finish::Graphite).light_k, 1.0);
        assert_eq!(GearSkin::preset(Finish::Silver).light_k, 0.62);
        assert_eq!(GearSkin::preset(Finish::Candy).light_k, 0.62);
        for f in Finish::all() {
            assert_eq!(GearSkin::preset(f).shade_k, 0.68);
        }
        assert_eq!(Finish::default(), Finish::Graphite);
    }

    #[test]
    fn candy_sits_on_a_warm_off_white_and_moulds_each_device() {
        let candy = GearSkin::preset(Finish::Candy);
        assert!(candy.light());
        assert!(candy.ground.r() > candy.ground.b(), "warm: more red than blue");
        let blue = candy.for_device(Some(DEVICE_PALETTE[0]));
        assert_eq!(blue.p2, DEVICE_PALETTE[0]);
        assert_eq!(blue.ground, candy.ground, "the ground does not take the device colour");
        assert_eq!(GearSkin::preset(Finish::Graphite).for_device(Some(DEVICE_PALETTE[1])).p2, hex(0x1e2028));
    }

    #[test]
    fn the_palette_cycles_and_its_neighbours_differ() {
        assert_eq!(palette_color(&DEVICE_PALETTE, 8), DEVICE_PALETTE[0]);
        for w in DEVICE_PALETTE.windows(2) {
            assert_ne!(w[0], w[1]);
        }
        assert_eq!(palette_color(&[], 3), CANDY_DEFAULT);
    }

    #[test]
    fn ink_is_chosen_by_luminance() {
        assert_eq!(ink_on(Color32::from_rgb(0xe6, 0xc8, 0x4a)), hex(0x1c1d21), "dark on yellow");
        assert_eq!(ink_on(Color32::from_rgb(0x2f, 0x6f, 0xd6)), Color32::WHITE, "white on blue");
        assert!((luminance(Color32::WHITE) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn contrast_is_the_wcag_ratio() {
        assert!((contrast(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 1e-3);
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 1e-3, "symmetric");
        assert!((contrast(hex(0x777777), Color32::WHITE) - 4.48).abs() < 0.02);
        assert_eq!(over(Color32::BLACK, Color32::WHITE, 0.5), Color32::from_gray(128));
        assert_eq!(
            over(Color32::BLACK, Color32::WHITE.gamma_multiply(0.5), 1.0),
            over(Color32::BLACK, Color32::WHITE, 0.5)
        );
    }

    /// Every finish letters its ground and its panels at or above the text
    /// floor, however faint the emphasis asked for.
    #[test]
    fn small_text_keeps_the_contrast_floor_on_every_finish() {
        for f in Finish::all() {
            let mut skins = vec![GearSkin::preset(f)];
            if f == Finish::Candy {
                skins.extend(DEVICE_PALETTE.iter().map(|c| GearSkin::moulded(*c)));
            }
            for s in skins {
                for (ink, surface, what) in [(s.ground_ink, s.ground, "ground"), (s.ink, s.p2, "panel")] {
                    assert!(contrast(ink, surface) >= 5.0, "{f:?} {what}: full ink is {}", contrast(ink, surface));
                    for k in [0.0, 0.3, 0.45, 0.6, 1.0] {
                        let seen = over(surface, ink, s.text_strength(ink, k));
                        let c = contrast(seen, surface);
                        assert!(c >= TEXT_FLOOR - 0.05, "{f:?} {what} at {k}: {c}");
                    }
                }
                // The ground's ink holds on the bed too (the matrix, recesses).
                let on_bed = contrast(over(s.bed, s.ground_ink, s.text_strength(s.ground_ink, 0.0)), s.bed);
                assert!(on_bed >= TEXT_FLOOR - 0.05, "{f:?} bed: {on_bed}");
            }
        }
    }

    #[test]
    fn emphasis_above_the_floor_is_kept_as_asked() {
        let s = GearSkin::preset(Finish::Graphite);
        assert_eq!(s.text_strength(s.ground_ink, 0.9), 0.9);
        let floor = s.text_strength(s.ground_ink, 0.0);
        assert!(floor > 0.3 && floor < 0.7, "graphite keeps room for hierarchy: {floor}");
        assert!(s.text_strength(s.ground_ink, 0.2) == floor, "a faint request is raised to the floor");
    }

    /// A selection ring or lit tab is a MARK, not text: it must clear the
    /// mark floor on the surfaces it is drawn on. Silver's blue and the first
    /// Broadcast oxblood did not, which is why this exists.
    #[test]
    fn the_accent_reads_as_a_mark_on_every_surface() {
        for f in Finish::all() {
            let s = GearSkin::preset(f);
            for (surface, what) in [(s.ground, "ground"), (s.bed, "bed")] {
                let c = contrast(s.accent, surface);
                assert!(c >= MARK_FLOOR, "{f:?} {what}: the accent is {c} : 1");
            }
        }
    }

    #[test]
    fn the_accent_carries_readable_ink() {
        for f in Finish::all() {
            let s = GearSkin::preset(f);
            assert!(contrast(s.on_accent(), s.accent) >= TEXT_FLOOR, "{f:?}");
        }
    }

    /// Every colour role of a finish, one per line: a look change becomes a
    /// diff instead of a memory. (Not a pixel snapshot: CI has no GPU, and a
    /// PNG golden would be brittle across adapters for what this can catch.)
    fn palette(finish: Finish) -> String {
        let s = GearSkin::preset(finish);
        let c = |x: Color32| format!("#{:02x}{:02x}{:02x}", x.r(), x.g(), x.b());
        [
            format!("finish {finish:?}"),
            format!("ground {} {}", c(s.ground), c(s.ground_ink)),
            format!("panel {} {} {}", c(s.p1), c(s.p2), c(s.p3)),
            format!("ink {} bed {} well {}", c(s.ink), c(s.bed), c(s.well)),
            format!("accent {} on_accent {}", c(s.accent), c(s.on_accent())),
            format!("oled {}", c(s.oled)),
            format!("text 0.55 {} / 0.55 {}", c(s.text(s.ink, 0.55)), c(s.text(s.ground_ink, 0.55))),
        ]
        .join("\n")
    }

    /// One golden file per finish under `tests/goldens/`. Regenerate with
    /// `UPDATE_GOLDENS=1 cargo test -p confluence-app --lib each_finishs_look`
    /// and commit the result - only when the change is intended.
    #[test]
    fn each_finishs_look_is_locked() {
        for finish in Finish::all() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/goldens")
                .join(format!("skin-{finish:?}.txt").to_lowercase());
            let got = palette(finish);
            if std::env::var("UPDATE_GOLDENS").is_ok() {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, &got).unwrap();
                continue;
            }
            // Checked out with the platform's line endings; the golden is LF.
            let want = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
            assert_eq!(
                got,
                want,
                "the look changed on {finish:?} (or {} is missing): if intended, UPDATE_GOLDENS=1 and commit",
                path.display()
            );
        }
    }

    /// Slate turns the light down and mutes colours; the rest keep both.
    #[test]
    fn only_slate_is_calm() {
        for f in Finish::all() {
            let s = GearSkin::preset(f);
            assert_eq!(s.calm(), f == Finish::Slate, "{f:?}");
            for c in DEVICE_PALETTE {
                assert_eq!(s.muted(c) == c, f != Finish::Slate, "{f:?} {c:?}");
            }
        }
        assert!(!GearSkin::preset(Finish::Slate).light(), "a dark finish");
    }

    #[test]
    fn slate_reads_on_everything_it_is_lettered_on() {
        let s = GearSkin::preset(Finish::Slate);
        for (ink, on) in [
            (s.ink, s.p1),
            (s.ink, s.p2),
            (s.ground_ink, s.ground),
            (s.ground_ink, s.bed),
            (s.oled, s.well),
            (s.accent, s.ground),
            (s.on_accent(), s.accent),
        ] {
            assert!(contrast(ink, on) >= 4.5, "{ink:?} on {on:?}: {}", contrast(ink, on));
        }
        // A device's name, in the ink its strip is lettered with.
        for c in DEVICE_PALETTE.map(|c| s.muted(c)) {
            assert!(contrast(ink_on(c), c) >= 4.5, "{c:?}: {}", contrast(ink_on(c), c));
        }
    }

    #[test]
    fn muted_colours_stay_apart_and_muting_twice_changes_nothing() {
        let s = GearSkin::preset(Finish::Slate);
        let hues = DEVICE_PALETTE.map(|c| s.muted(c));
        let far = |a: Color32, b: Color32| {
            let d = |x: u8, y: u8| (x as f32 - y as f32).powi(2);
            (d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())).sqrt()
        };
        for (i, a) in hues.iter().enumerate() {
            assert!(far(s.muted(*a), *a) <= 2.0, "{a:?} once more is {:?}", s.muted(*a));
            for b in &hues[i + 1..] {
                assert!(far(*a, *b) > 40.0, "{a:?} and {b:?} are hard to tell apart");
            }
        }
        assert_eq!(s.muted(Color32::from_gray(120)), Color32::from_gray(120));
    }

    #[test]
    fn powered_off_is_greyer_and_darker() {
        let on = GearSkin::preset(Finish::Candy).for_device(Some(DEVICE_PALETTE[6]));
        let off = on.powered_off();
        assert!(luminance(off.p2) < luminance(on.p2));
        let sat = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
        assert!(sat(off.p2) < sat(on.p2) / 2);
    }
}
