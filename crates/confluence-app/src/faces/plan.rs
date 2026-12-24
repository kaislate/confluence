//! Which faceplate each built-in effect has: its colour, where its screen
//! stands, and which controls go together. A table, so a plate can be
//! rearranged without touching how anything is drawn.

use confluence_api::ParamState;
use confluence_builtin::ParamSpec;
use eframe::egui::{Color32, Vec2};

use super::layout::{Block, Form};

/// How big a knob is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Large,
    Medium,
    Small,
}

impl Size {
    /// The cell: the knob, its label and its value.
    pub fn cell(self) -> Vec2 {
        match self {
            Size::Large => Vec2::new(102.0, 122.0),
            Size::Medium => Vec2::new(78.0, 98.0),
            Size::Small => Vec2::new(66.0, 86.0),
        }
    }

    /// The side of the square the knob is painted in. Its outer part is only
    /// the slope's cast shadow, so it may reach past the cell.
    pub fn knob(self) -> f32 {
        match self {
            Size::Large => 124.0,
            Size::Medium => 92.0,
            Size::Small => 74.0,
        }
    }
}

/// One control: the parameter, the label under it (its group says the rest)
/// and the size of its knob.
#[derive(Clone, Copy, Debug)]
pub struct Control {
    pub id: u32,
    pub label: &'static str,
    pub size: Size,
}

const fn large(id: u32, label: &'static str) -> Control {
    Control { id, label, size: Size::Large }
}

const fn medium(id: u32, label: &'static str) -> Control {
    Control { id, label, size: Size::Medium }
}

const fn small(id: u32, label: &'static str) -> Control {
    Control { id, label, size: Size::Small }
}

/// Controls that belong together under one engraved title.
#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub title: &'static str,
    pub controls: &'static [Control],
}

const fn group(title: &'static str, controls: &'static [Control]) -> Group {
    Group { title, controls }
}

/// One effect's faceplate.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The effect's registry name.
    pub name: &'static str,
    /// Its colour: the screen's light and the knobs' arcs.
    pub accent: Color32,
    pub form: Form,
    /// The least height of its screen.
    pub screen_h: f32,
    /// Its place in the browser.
    pub category: Category,
    pub groups: &'static [Group],
    /// Parameters the screen itself shows (and may let you drag) instead of
    /// a control.
    pub on_screen: &'static [u32],
}

/// The browser's shelves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Tone,
    Dynamics,
    Drive,
    Movement,
    Space,
    Pitch,
    Utility,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Tone,
        Category::Dynamics,
        Category::Drive,
        Category::Movement,
        Category::Space,
        Category::Pitch,
        Category::Utility,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Tone => "Tone",
            Category::Dynamics => "Dynamics",
            Category::Drive => "Drive",
            Category::Movement => "Movement",
            Category::Space => "Space & time",
            Category::Pitch => "Pitch & voice",
            Category::Utility => "Utility",
        }
    }
}

const fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// The plate of the built-in effect registered as `name`.
pub fn plan(name: &str) -> Option<&'static Plan> {
    PLANS.iter().find(|p| p.name == name)
}

const PLANS: &[Plan] = &[
    Plan {
        name: "equalizer",
        accent: rgb(0x7ee0a8),
        form: Form::Top,
        screen_h: 190.0,
        category: Category::Tone,
        groups: &[
            group("Low cut", &[small(0, "Freq")]),
            group("Low shelf", &[small(1, "Freq"), small(2, "Gain")]),
            group("Bell 1", &[small(3, "Freq"), small(4, "Gain"), small(5, "Q")]),
            group("Bell 2", &[small(6, "Freq"), small(7, "Gain"), small(8, "Q")]),
            group("Bell 3", &[small(9, "Freq"), small(10, "Gain"), small(11, "Q")]),
            group("High shelf", &[small(12, "Freq"), small(13, "Gain")]),
            group("High cut", &[small(14, "Freq")]),
            group("Output", &[small(15, "Level")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "compressor",
        accent: rgb(0xffb454),
        form: Form::Left(0.42),
        screen_h: 200.0,
        category: Category::Dynamics,
        groups: &[
            group("Curve", &[medium(0, "Threshold"), medium(1, "Ratio"), medium(4, "Knee")]),
            group("Time", &[medium(2, "Attack"), medium(3, "Release")]),
            group("Output", &[small(6, "Low cut"), small(5, "Makeup"), small(7, "Mix")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "noise-gate",
        accent: rgb(0x8fd4ff),
        form: Form::Top,
        screen_h: 118.0,
        category: Category::Dynamics,
        groups: &[
            group("Level", &[medium(0, "Threshold"), medium(1, "Hysteresis"), medium(5, "Range")]),
            group("Time", &[medium(2, "Attack"), medium(3, "Hold"), medium(4, "Release")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "limiter",
        accent: rgb(0xff6f61),
        form: Form::Right(0.56),
        screen_h: 126.0,
        category: Category::Dynamics,
        groups: &[group("", &[medium(0, "Drive"), large(1, "Ceiling"), medium(2, "Release")])],
        on_screen: &[],
    },
    Plan {
        name: "drive",
        accent: rgb(0xff8a3d),
        form: Form::Right(0.40),
        screen_h: 150.0,
        category: Category::Drive,
        groups: &[
            group("", &[medium(0, "Type"), large(1, "Drive")]),
            group("", &[small(2, "Tone"), small(3, "Low cut"), small(4, "Mix"), small(5, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "chorus",
        accent: rgb(0x6fb7ff),
        form: Form::Left(0.44),
        screen_h: 150.0,
        category: Category::Movement,
        groups: &[
            group("Sweep", &[medium(0, "Rate"), medium(1, "Depth"), medium(2, "Delay")]),
            group("Ensemble", &[small(3, "Voices"), small(4, "Width"), small(5, "Feedback"), small(6, "Mix")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "phaser",
        accent: rgb(0xb49bff),
        form: Form::Right(0.48),
        screen_h: 150.0,
        category: Category::Movement,
        groups: &[
            group("Sweep", &[medium(0, "Rate"), medium(1, "Depth"), medium(2, "Centre")]),
            group("Chain", &[small(3, "Stages"), small(4, "Feedback"), small(5, "Width"), small(6, "Mix")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "tremolo",
        accent: rgb(0xffd166),
        form: Form::Left(0.40),
        screen_h: 124.0,
        category: Category::Movement,
        groups: &[
            group("", &[large(0, "Rate"), large(1, "Depth")]),
            group("", &[medium(2, "Shape"), small(3, "Stereo"), small(4, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "amp",
        accent: rgb(0xff9b4a),
        form: Form::Top,
        screen_h: 132.0,
        category: Category::Drive,
        groups: &[
            group("Voicing", &[medium(0, "Voicing")]),
            group(
                "Amplifier",
                &[
                    medium(1, "Gain"),
                    medium(2, "Bass"),
                    medium(3, "Middle"),
                    medium(4, "Treble"),
                    medium(5, "Presence"),
                    medium(6, "Master"),
                ],
            ),
            group("Cabinet", &[medium(7, "Cabinet")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "tuner",
        accent: rgb(0x7dffb0),
        form: Form::Left(0.70),
        screen_h: 130.0,
        category: Category::Utility,
        groups: &[group("", &[medium(0, "Mute"), medium(1, "Reference")])],
        on_screen: &[2, 3],
    },
    Plan {
        name: "prism-shifter",
        accent: rgb(0xe7a6ff),
        form: Form::Left(0.44),
        screen_h: 190.0,
        category: Category::Pitch,
        groups: &[
            group("Shift", &[medium(0, "Low"), medium(1, "Mid"), medium(2, "High")]),
            group("Voice", &[small(3, "Formant"), small(4, "Mix"), small(8, "Output")]),
            group("Harmony", &[medium(6, "Chord"), small(5, "Level"), small(7, "Latch")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "membrane-reverb",
        accent: rgb(0xffc04a),
        form: Form::Left(0.48),
        screen_h: 170.0,
        category: Category::Space,
        groups: &[
            group("Space", &[large(0, "Morph"), medium(1, "Material"), medium(2, "Decay")]),
            group(
                "Tail",
                &[
                    small(3, "Damping"),
                    small(5, "Bloom"),
                    small(6, "Width"),
                    small(4, "Freeze"),
                    small(7, "Mix"),
                    small(8, "Output"),
                ],
            ),
        ],
        on_screen: &[],
    },
    Plan {
        name: "tesseract-delay",
        accent: rgb(0xd58cff),
        form: Form::Right(0.46),
        screen_h: 200.0,
        category: Category::Space,
        groups: &[
            group("Taps", &[large(0, "Time"), medium(1, "Pattern"), medium(2, "Feedback")]),
            group(
                "Path",
                &[
                    small(3, "Cross"),
                    small(4, "Tone"),
                    small(5, "Tap pitch"),
                    small(6, "Re-time"),
                    small(7, "Mix"),
                    small(8, "Output"),
                ],
            ),
        ],
        on_screen: &[],
    },
    Plan {
        name: "orbit-spatial",
        accent: rgb(0x5ee6d0),
        form: Form::Left(0.52),
        screen_h: 190.0,
        category: Category::Space,
        groups: &[
            group("Orbit", &[medium(0, "Rate"), medium(1, "Radius"), medium(2, "Height")]),
            group("Air", &[small(3, "Doppler"), small(4, "Air"), small(5, "Mix"), small(6, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "infinity-comb",
        accent: rgb(0x9be564),
        form: Form::Top,
        screen_h: 128.0,
        category: Category::Movement,
        groups: &[
            group("Flanger", &[small(0, "Rate"), small(1, "Depth"), small(2, "Manual"), small(3, "Feedback")]),
            group("Comb bank", &[small(4, "Tune"), small(5, "Count"), small(6, "Level"), small(7, "Tone")]),
            group("Output", &[small(8, "Spread"), small(9, "Mix"), small(10, "Level")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "choir-of-one",
        accent: rgb(0xff9ecb),
        form: Form::Left(0.50),
        screen_h: 180.0,
        category: Category::Pitch,
        groups: &[
            group("Choir", &[medium(0, "Voices"), medium(1, "Drift"), medium(2, "Formant")]),
            group("Stage", &[small(3, "Spread"), small(4, "Rate"), small(5, "Mix"), small(6, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "morphing-ladder",
        accent: rgb(0x4fd8ff),
        form: Form::Right(0.50),
        screen_h: 180.0,
        category: Category::Tone,
        groups: &[
            group("", &[large(0, "Cutoff"), medium(1, "Resonance"), medium(2, "Morph")]),
            group("", &[small(3, "Drive"), small(4, "Bend"), small(5, "Mix"), small(6, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "variable-tape",
        accent: rgb(0xf4a261),
        form: Form::Left(0.46),
        screen_h: 190.0,
        category: Category::Drive,
        groups: &[
            group("Transport", &[medium(4, "Speed"), medium(5, "Stop"), small(2, "Wow"), small(3, "Flutter")]),
            group(
                "Tape",
                &[small(0, "Drive"), small(1, "Bias"), small(6, "Tone"), small(7, "Mix"), small(8, "Output")],
            ),
        ],
        on_screen: &[],
    },
    Plan {
        name: "shards",
        accent: rgb(0xff5fa2),
        form: Form::Left(0.40),
        screen_h: 190.0,
        category: Category::Drive,
        groups: &[
            group("Wavefolder", &[large(0, "Fold"), medium(1, "Bias"), medium(2, "Shards")]),
            group("Spectrum", &[small(3, "Spread"), small(4, "Tone"), small(5, "Mix"), small(6, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "impact",
        accent: rgb(0xffe14d),
        form: Form::Right(0.42),
        screen_h: 150.0,
        category: Category::Dynamics,
        groups: &[
            group("", &[large(0, "Attack"), large(1, "Sustain"), medium(2, "Punch")]),
            group("", &[small(3, "Split"), small(4, "Mix"), small(5, "Output")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "matrix-mutator",
        accent: rgb(0x58e08a),
        form: Form::Left(0.70),
        screen_h: 210.0,
        category: Category::Space,
        groups: &[group("", &[large(16, "Feedback")]), group("", &[small(17, "Mix"), small(18, "Output")])],
        on_screen: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    },
    Plan {
        name: "grain-constellation",
        accent: rgb(0xa8c7ff),
        form: Form::Left(0.50),
        screen_h: 200.0,
        category: Category::Space,
        groups: &[
            group("Grains", &[medium(0, "Size"), medium(1, "Density"), medium(2, "Pitch")]),
            group("Sky", &[medium(4, "Pattern"), small(5, "Scatter"), small(3, "Tilt")]),
            group("Output", &[small(6, "Mix"), small(7, "Level")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "spectral-memory",
        accent: rgb(0x9fe8ff),
        form: Form::Top,
        screen_h: 140.0,
        category: Category::Space,
        groups: &[
            group("Memory", &[medium(0, "Freeze"), medium(1, "Decay"), medium(2, "Blur"), medium(3, "Hologram")]),
            group("Output", &[medium(4, "Mix"), medium(5, "Level")]),
        ],
        on_screen: &[],
    },
    Plan {
        name: "mimic",
        accent: rgb(0xc6f06a),
        form: Form::Right(0.54),
        screen_h: 180.0,
        category: Category::Pitch,
        groups: &[
            group("Voice", &[medium(0, "Bands"), medium(1, "Formant")]),
            group("Follow", &[small(2, "Attack"), small(3, "Release")]),
            group("Output", &[small(4, "Mix"), small(5, "Level")]),
        ],
        on_screen: &[],
    },
];

/// What a parameter is worked with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Knob,
    /// One key per named choice, in a column.
    Keys,
    /// A key that latches (Off and On).
    Latch,
    /// Something the effect reports: shown, never turned.
    Readout,
}

/// The most choices that get a key each; more go round a knob.
const MAX_KEYS: usize = 5;
/// A key in a column of choices, and the label under the column.
pub const KEY_H: f32 = 19.0;
pub const LABEL_H: f32 = 18.0;

/// What `p` is worked with; `labels` are its choices' names.
pub fn kind(p: &ParamState, labels: &[&str]) -> Kind {
    if p.read_only {
        Kind::Readout
    } else if labels.len() == 2 && labels[0] == "Off" {
        Kind::Latch
    } else if (2..=MAX_KEYS).contains(&labels.len()) {
        Kind::Keys
    } else {
        Kind::Knob
    }
}

/// The names of `spec`'s choices, when it has them.
pub fn labels(spec: Option<&ParamSpec>) -> &'static [&'static str] {
    spec.map_or(&[], |s| s.labels)
}

/// The size of the cell a control takes.
pub fn cell(p: &ParamState, labels: &[&str], size: Size) -> Vec2 {
    match kind(p, labels) {
        Kind::Knob => size.cell(),
        Kind::Keys => {
            let longest = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            Vec2::new((longest as f32 * 6.6 + 30.0).max(76.0), labels.len() as f32 * KEY_H + LABEL_H)
        }
        Kind::Latch => Vec2::new(66.0, 74.0),
        Kind::Readout => Vec2::new(92.0, 60.0),
    }
}

impl Plan {
    /// The groups with their cells measured, for the parameters the engine
    /// reports (one it does not know is left out).
    pub fn blocks(&self, params: &[ParamState], specs: &[ParamSpec]) -> Vec<Block> {
        let cell = |c: &Control| {
            let p = params.iter().find(|p| p.id == c.id)?;
            Some((c.id, cell(p, labels(specs.iter().find(|s| s.id == c.id)), c.size)))
        };
        self.groups
            .iter()
            .map(|g| Block { title: g.title, cells: g.controls.iter().filter_map(cell).collect() })
            .collect()
    }

    pub fn control(&self, id: u32) -> Option<&'static Control> {
        self.groups.iter().flat_map(|g| g.controls).find(|c| c.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::{arrange, is_tidy};
    use super::*;
    use std::collections::HashSet;

    fn defaults(e: &confluence_builtin::EffectInfo) -> Vec<ParamState> {
        e.params.iter().map(|s| s.state(s.default)).collect()
    }

    #[test]
    fn every_built_in_has_its_own_plate() {
        let effects = confluence_builtin::effects();
        for e in effects {
            assert!(plan(e.name).is_some(), "{} has a faceplate", e.name);
        }
        assert_eq!(PLANS.len(), effects.len(), "and no plate is left over");
        let colours: HashSet<_> = PLANS.iter().map(|p| p.accent).collect();
        assert_eq!(colours.len(), PLANS.len(), "no two share a colour");
    }

    #[test]
    fn every_parameter_is_on_its_plate_exactly_once() {
        for e in confluence_builtin::effects() {
            let p = plan(e.name).unwrap();
            let mut ids: Vec<u32> = p.groups.iter().flat_map(|g| g.controls).map(|c| c.id).collect();
            ids.extend(p.on_screen);
            ids.sort_unstable();
            assert_eq!(ids, e.params.iter().map(|s| s.id).collect::<Vec<_>>(), "{}", e.name);
        }
    }

    #[test]
    fn every_plate_fits_and_nothing_overlaps_at_any_width() {
        for e in confluence_builtin::effects() {
            let p = plan(e.name).unwrap();
            let blocks = p.blocks(&defaults(e), e.params);
            for w in (320..1_600).step_by(16) {
                let a = arrange(p.form, p.screen_h, &blocks, w as f32);
                is_tidy(&a, w as f32).unwrap_or_else(|why| panic!("{} at {w}: {why}", e.name));
                assert!(a.screen.width() >= 200.0 && a.screen.height() >= 100.0, "{} at {w}: {:?}", e.name, a.screen);
            }
        }
    }

    #[test]
    fn choices_get_keys_and_long_lists_a_knob() {
        let kind_of = |effect: &str, id: usize| {
            let s = &confluence_builtin::effect(effect).unwrap().params[id];
            kind(&s.state(s.default), s.labels)
        };
        assert_eq!(kind_of("drive", 0), Kind::Keys);
        assert_eq!(kind_of("tuner", 0), Kind::Latch);
        assert_eq!(kind_of("tuner", 3), Kind::Readout);
        assert_eq!(kind_of("phaser", 3), Kind::Knob, "six stage counts turn");
        assert_eq!(kind_of("equalizer", 0), Kind::Knob);
    }
}
