//! The presets that come with Confluence, for the everyday built-in effects.
//! Values are by parameter id; what is not listed is at its default.

use super::SavedEffect;

type Values = &'static [(u32, f64)];

pub(super) struct FactoryEffect {
    pub effect: &'static str,
    pub name: &'static str,
    pub values: Values,
}

pub(super) struct FactoryChain {
    pub name: &'static str,
    /// Built-in names with their values, in order.
    pub effects: &'static [(&'static str, Values)],
}

fn saved(effect: &str, values: Values) -> SavedEffect {
    SavedEffect {
        effect: effect.into(),
        title: confluence_builtin::effect(effect).map_or(effect, |e| e.display).into(),
        path: None,
        bypassed: false,
        values: values.iter().copied().collect(),
        state: None,
    }
}

impl FactoryEffect {
    pub fn saved(&self) -> SavedEffect {
        saved(self.effect, self.values)
    }
}

impl FactoryChain {
    pub fn saved(&self) -> Vec<SavedEffect> {
        self.effects.iter().map(|(effect, values)| saved(effect, values)).collect()
    }
}

const fn preset(effect: &'static str, name: &'static str, values: Values) -> FactoryEffect {
    FactoryEffect { effect, name, values }
}

// Equalizer: 0 low cut, 1-2 low shelf, 3-5 / 6-8 / 9-11 bells (frequency,
// gain, Q), 12-13 high shelf, 14 high cut, 15 output.
const VOICE_EQ: Values =
    &[(0, 80.0), (3, 250.0), (4, -3.0), (5, 1.2), (9, 3500.0), (10, 2.5), (11, 0.9), (12, 10_000.0), (13, 2.0)];
// Compressor: 0 threshold, 1 ratio, 2 attack, 3 release, 4 knee, 5 makeup,
// 6 detector low cut, 7 mix.
const VOICE_COMP: Values = &[(0, -22.0), (1, 3.5), (2, 5.0), (3, 120.0), (4, 8.0), (5, 6.0), (6, 100.0)];
// Gate: 0 threshold, 1 hysteresis, 2 attack, 3 hold, 4 release, 5 range.
const VOICE_GATE: Values = &[(0, -48.0), (1, 6.0), (2, 1.0), (3, 120.0), (4, 180.0), (5, -20.0)];

pub(super) const EFFECTS: &[FactoryEffect] = &[
    preset("equalizer", "Voice Clarity", VOICE_EQ),
    preset("equalizer", "Low Rumble Cut", &[(0, 100.0)]),
    preset("equalizer", "Gentle Smile", &[(1, 90.0), (2, 3.0), (6, 700.0), (7, -1.5), (8, 0.6), (13, 3.0)]),
    preset("equalizer", "Telephone", &[(0, 400.0), (6, 1600.0), (7, 5.0), (8, 0.8), (14, 3400.0), (15, -2.0)]),
    preset("compressor", "Smooth Voice", VOICE_COMP),
    preset("compressor", "Bus Glue", &[(0, -16.0), (1, 2.0), (2, 30.0), (3, 200.0), (4, 10.0), (5, 2.0), (6, 120.0)]),
    preset(
        "compressor",
        "Parallel Punch",
        &[(0, -32.0), (1, 8.0), (2, 3.0), (3, 90.0), (4, 3.0), (5, 12.0), (7, 40.0)],
    ),
    preset("noise-gate", "Voice", VOICE_GATE),
    preset("noise-gate", "Tight Guitar", &[(0, -52.0), (1, 4.0), (2, 0.2), (3, 20.0), (4, 60.0), (5, -80.0)]),
    preset("noise-gate", "Soft Noise Floor", &[(0, -55.0), (1, 8.0), (2, 5.0), (3, 150.0), (4, 400.0), (5, -12.0)]),
    preset("limiter", "Safety Ceiling", &[(0, 0.0), (1, -1.0), (2, 100.0)]),
    preset("limiter", "Broadcast Loud", &[(0, 6.0), (1, -1.0), (2, 150.0)]),
    // Drive: 0 type, 1 drive, 2 tone, 3 low cut, 4 mix, 5 output.
    preset("drive", "Edge of Breakup", &[(0, 0.0), (1, 18.0), (2, 55.0), (3, 80.0)]),
    preset("drive", "Warm Tube", &[(0, 1.0), (1, 35.0), (2, 45.0), (3, 40.0), (5, -2.0)]),
    preset("drive", "Thick Fuzz", &[(0, 2.0), (1, 75.0), (2, 45.0), (3, 60.0), (5, -8.0)]),
    // Chorus: 0 rate, 1 depth, 2 delay, 3 voices, 4 width, 5 feedback, 6 mix.
    preset("chorus", "Slow Shimmer", &[(0, 0.35), (1, 45.0), (2, 14.0), (3, 3.0), (4, 100.0), (6, 40.0)]),
    preset("chorus", "Classic Double", &[(0, 0.8), (1, 25.0), (2, 20.0), (3, 2.0), (4, 80.0), (6, 35.0)]),
    preset("chorus", "Jet Flanger", &[(0, 0.15), (1, 70.0), (2, 1.5), (3, 1.0), (4, 40.0), (5, 70.0), (6, 50.0)]),
    // Phaser: 0 rate, 1 depth, 2 centre, 3 stages, 4 feedback, 5 width, 6 mix.
    preset("phaser", "Slow Swirl", &[(0, 0.2), (1, 70.0), (2, 700.0), (3, 1.0), (4, 25.0), (5, 60.0), (6, 50.0)]),
    preset("phaser", "Deep Vowel", &[(0, 0.5), (1, 85.0), (2, 1000.0), (3, 3.0), (4, 60.0), (5, 30.0), (6, 50.0)]),
    // Tremolo: 0 rate, 1 depth, 2 shape, 3 stereo phase, 4 output.
    preset("tremolo", "Vintage Pulse", &[(0, 5.5), (1, 55.0), (2, 0.0), (4, 1.5)]),
    preset("tremolo", "Harmonic Throb", &[(0, 4.0), (1, 65.0), (2, 3.0)]),
    preset("tremolo", "Auto Pan", &[(0, 1.2), (1, 70.0), (2, 0.0), (3, 180.0)]),
    // Amp: 0 voicing, 1 gain, 2 bass, 3 middle, 4 treble, 5 presence, 6 master, 7 cabinet.
    preset("amp", "Glass Clean", &[(0, 0.0), (1, 25.0), (2, 50.0), (3, 45.0), (4, 60.0), (5, 55.0), (7, 2.0)]),
    preset("amp", "Ember Crunch", &[(0, 1.0), (1, 55.0), (2, 45.0), (3, 60.0), (4, 55.0), (5, 50.0), (7, 2.0)]),
    preset("amp", "Monolith Lead", &[(0, 3.0), (1, 70.0), (2, 45.0), (3, 60.0), (4, 55.0), (5, 60.0), (7, 3.0)]),
];

const GUITAR_GATE: Values = &[(0, -58.0), (1, 5.0), (2, 0.5), (3, 40.0), (4, 120.0), (5, -60.0)];

pub(super) const CHAINS: &[FactoryChain] = &[
    FactoryChain {
        name: "Voice Broadcast",
        effects: &[
            ("noise-gate", VOICE_GATE),
            ("equalizer", VOICE_EQ),
            ("compressor", VOICE_COMP),
            ("limiter", &[(0, 3.0), (1, -1.0), (2, 120.0)]),
        ],
    },
    FactoryChain {
        name: "Clean Guitar",
        effects: &[
            ("compressor", &[(0, -24.0), (1, 3.0), (2, 15.0), (3, 180.0), (5, 4.0)]),
            ("amp", &[(0, 0.0), (1, 25.0), (3, 45.0), (4, 60.0), (5, 55.0), (7, 2.0)]),
            ("chorus", &[(0, 0.5), (1, 30.0), (2, 14.0), (3, 2.0), (4, 90.0), (6, 30.0)]),
        ],
    },
    FactoryChain {
        name: "Lead Guitar",
        effects: &[
            ("noise-gate", GUITAR_GATE),
            ("drive", &[(0, 0.0), (1, 30.0), (2, 60.0), (3, 100.0)]),
            ("amp", &[(0, 3.0), (1, 60.0), (2, 45.0), (3, 62.0), (4, 55.0), (5, 58.0), (7, 3.0)]),
            ("equalizer", &[(0, 90.0), (6, 800.0), (7, 2.0), (8, 0.8), (14, 9000.0)]),
        ],
    },
    FactoryChain {
        name: "Stream Master",
        effects: &[
            ("equalizer", &[(0, 30.0), (2, 1.0), (12, 10_000.0), (13, 1.0)]),
            ("compressor", &[(0, -16.0), (1, 2.0), (2, 30.0), (3, 200.0), (4, 10.0), (5, 2.0), (6, 120.0)]),
            ("limiter", &[(0, 2.0), (1, -1.0), (2, 120.0)]),
        ],
    },
];
