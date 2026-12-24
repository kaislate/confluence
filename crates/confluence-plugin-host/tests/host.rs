//! The plugin host against the in-process test plugins.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::{BusIo, Processor};
use confluence_plugin_host::{PluginLink, PluginThread, Source};
use confluence_test_plugin::synth::{
    PARAM_BEND, PARAM_KEY, PARAM_LEVEL, PARAM_PRESSURE, PARAM_PROGRAM, PARAM_VOICES, PARAM_WHEEL, RAW_LATENCY,
};
use confluence_test_plugin::{DEACTIVATIONS, GAIN_ID, PARAM_FAIL, PARAM_GAIN, PARAM_PEAK, RAW_SYNTH_ID, SYNTH_ID};

const RATE: f64 = 48_000.0;
const BLOCK: u32 = 64;

fn source() -> Source {
    Source::InProcess(|| {
        clack_host::entry::PluginEntry::load_from_clack::<confluence_test_plugin::Entry>(c"test_plugin.dll")
            .map_err(|e| e.to_string())
    })
}

/// Polls until every text asked of the plugin has arrived.
fn settle(link: &mut PluginLink) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while link.texts_pending() {
        assert!(Instant::now() < deadline, "texts never arrived");
        link.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn load(t: &PluginThread, channels: u32) -> (PluginLink, Box<dyn Processor>) {
    t.load(source(), GAIN_ID, RATE, BLOCK, channels).unwrap()
}

/// Runs `p` on `channels` sends of `x`; returns the returns' first samples.
fn run(p: &mut dyn Processor, channels: usize, x: f32) -> Vec<f32> {
    let mut sends = PlanarBuffer::new(channels, BLOCK as usize);
    let mut returns = PlanarBuffer::new(channels, BLOCK as usize);
    for c in 0..channels {
        sends.channel_mut(c).fill(x);
        returns.channel_mut(c).fill(9.0);
    }
    p.process(BusIo::new(&sends, 0, &mut returns, 0, channels)).unwrap();
    (0..channels).map(|c| returns.channel(c)[0]).collect()
}

#[test]
fn loads_and_describes_the_plugin() {
    let t = PluginThread::start().unwrap();
    let (link, _p) = load(&t, 2);
    assert_eq!(link.info().id, GAIN_ID);
    assert_eq!(link.info().name, "Confluence Test Gain");
    assert_eq!(link.info().vendor, "Confluence");
    assert_eq!(link.latency(), 0);
}

#[test]
fn parameters_are_listed_with_their_text() {
    let t = PluginThread::start().unwrap();
    let (link, _p) = load(&t, 2);
    let names: Vec<&str> = link.params().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Gain", "Fail", "Peak"]);
    let gain = &link.params()[0];
    assert_eq!((gain.id, gain.min, gain.max, gain.default, gain.value), (PARAM_GAIN, -60.0, 12.0, 0.0, 0.0));
    assert_eq!(gain.text, "0.0 dB");
    assert!(link.params()[1].stepped && !link.params()[1].read_only);
    assert!(link.params()[2].read_only);
}

#[test]
fn a_parameter_change_reaches_the_audio_and_its_text_follows() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = load(&t, 2);
    assert_eq!(run(p.as_mut(), 2, 1.0), [1.0, 1.0]);
    link.set_param(PARAM_GAIN, -6.020_6).unwrap();
    let out = run(p.as_mut(), 2, 1.0);
    assert!(out.iter().all(|x| (x - 0.5).abs() < 1e-3), "{out:?}");
    settle(&mut link);
    assert_eq!(link.params()[0].text, "-6.0 dB");
    link.set_param(PARAM_GAIN, 100.0).unwrap();
    assert_eq!(link.params()[0].value, 12.0, "clamped to the range");
    assert!(link.set_param(99, 0.0).unwrap_err().contains("has no parameter 99"));
    assert!(link.set_param(PARAM_PEAK, 0.5).is_err(), "read-only");
}

#[test]
fn a_value_the_plugin_reports_reaches_the_link() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = load(&t, 2);
    run(p.as_mut(), 2, 0.5);
    assert!(link.poll(), "the peak changed");
    settle(&mut link);
    let peak = link.params().iter().find(|q| q.id == PARAM_PEAK).unwrap();
    assert!((peak.value - 0.5).abs() < 1e-6, "{peak:?}");
    assert_eq!(peak.text, "0.50");
    assert!(!link.poll(), "nothing new");
}

#[test]
fn state_round_trips() {
    let t = PluginThread::start().unwrap();
    let (mut a, mut pa) = load(&t, 2);
    a.set_param(PARAM_GAIN, -12.0).unwrap();
    run(pa.as_mut(), 2, 1.0); // the plugin takes the change in its process call
    let saved = a.save_state().unwrap();
    let (mut b, _pb) = load(&t, 2);
    b.load_state(&saved).unwrap();
    settle(&mut b);
    assert_eq!(b.params()[0].value, -12.0);
    assert_eq!(b.params()[0].text, "-12.0 dB");
}

#[test]
fn buses_narrower_and_wider_than_the_plugin_are_mapped_safely() {
    let t = PluginThread::start().unwrap();
    let (_l1, mut mono) = load(&t, 1);
    assert_eq!(run(mono.as_mut(), 1, 1.0), [1.0]);
    let (_l4, mut quad) = load(&t, 4);
    assert_eq!(run(quad.as_mut(), 4, 1.0), [1.0, 1.0, 0.0, 0.0], "returns past the plugin's outputs are silent");
}

#[test]
fn a_failing_plugin_reports_an_error() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = load(&t, 2);
    link.set_param(PARAM_FAIL, 1.0).unwrap();
    let mut sends = PlanarBuffer::new(2, BLOCK as usize);
    let mut returns = PlanarBuffer::new(2, BLOCK as usize);
    assert!(p.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).is_err());
    sends.clear();
}

#[test]
fn a_reclaimed_processor_is_deactivated_on_the_plugin_thread() {
    let t = PluginThread::start().unwrap();
    let (link, mut p) = load(&t, 2);
    run(p.as_mut(), 2, 1.0);
    p.stop();
    let before = DEACTIVATIONS.load(Ordering::Relaxed);
    t.reclaim(p);
    drop(link);
    let deadline = Instant::now() + Duration::from_secs(5);
    while DEACTIVATIONS.load(Ordering::Relaxed) == before {
        assert!(Instant::now() < deadline, "not deactivated");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_unknown_plugin_id_is_a_clear_error() {
    let t = PluginThread::start().unwrap();
    let err = t.load(source(), "no.such.plugin", RATE, BLOCK, 2).err().unwrap();
    assert!(err.contains("has no plugin no.such.plugin"), "{err}");
}

/// A parameter change must not wait for the plugin thread (it may be busy
/// loading another plugin for seconds): its text arrives later, through `poll`.
#[test]
fn a_parameter_change_does_not_wait_for_a_busy_plugin_thread() {
    let t = PluginThread::start().unwrap();
    let (mut link, _p) = load(&t, 2);
    let slow = Source::InProcess(|| {
        std::thread::sleep(Duration::from_secs(2));
        clack_host::entry::PluginEntry::load_from_clack::<confluence_test_plugin::Entry>(c"slow.dll")
            .map_err(|e| e.to_string())
    });
    let busy = t.clone();
    let loading = std::thread::spawn(move || busy.load(slow, GAIN_ID, RATE, BLOCK, 2).map(|_| ()));
    std::thread::sleep(Duration::from_millis(200)); // the plugin thread is now loading
    let started = Instant::now();
    link.set_param(PARAM_GAIN, -6.0).unwrap();
    assert!(started.elapsed() < Duration::from_millis(500), "set_param waited {:?}", started.elapsed());
    assert_eq!(link.params()[0].value, -6.0, "the value is known at once");
    let deadline = Instant::now() + Duration::from_secs(10);
    while link.params()[0].text != "-6.0 dB" {
        assert!(Instant::now() < deadline, "the plugin's text never arrived: {:?}", link.params()[0].text);
        link.poll();
        std::thread::sleep(Duration::from_millis(20));
    }
    loading.join().unwrap().unwrap();
}

/// The thread runs a window message loop now: requests must still be
/// answered at once, not at its poll interval.
#[test]
fn requests_are_answered_promptly() {
    let t = PluginThread::start().unwrap();
    let (mut link, _p) = load(&t, 2);
    let started = Instant::now();
    for _ in 0..100 {
        link.save_state().unwrap();
    }
    assert!(started.elapsed() < Duration::from_millis(1000), "100 round trips took {:?}", started.elapsed());
}

#[test]
fn a_modulated_parameter_keeps_its_value_and_is_not_an_edit() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = t.load(source(), confluence_test_plugin::ECHO_ID, RATE, BLOCK, 2).unwrap();
    let gain = |db: f32| 10f32.powf(db / 20.0);
    let hears = |p: &mut dyn Processor, db: f32| {
        let got = run(p, 2, 1.0)[0];
        assert!((got - gain(db)).abs() < 1e-3, "{got} is not {db} dB");
    };
    link.set_param(PARAM_GAIN, -6.0).unwrap();
    hears(p.as_mut(), -6.0);
    link.modulate(PARAM_GAIN, Some(-20.0)).unwrap();
    hears(p.as_mut(), -20.0); // and the plugin reports it
    link.poll();
    assert_eq!(link.params()[0].value, -6.0);
    link.set_param(PARAM_GAIN, -3.0).unwrap();
    hears(p.as_mut(), -20.0);
    link.modulate(PARAM_GAIN, None).unwrap();
    hears(p.as_mut(), -3.0);
    link.poll();
    assert_eq!(link.params()[0].value, -3.0);
    assert!(link.take_edited().is_empty(), "none of it was the user's doing");
    assert!(link.modulate(PARAM_PEAK, Some(0.5)).is_err(), "read-only");
}

/// A plugin that reports the host's own changes back: a late report of an
/// older value must not overwrite the newer one, nor count as an edit.
#[test]
fn echoes_of_the_hosts_own_changes_are_not_edits() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = t.load(source(), confluence_test_plugin::ECHO_ID, RATE, BLOCK, 2).unwrap();
    link.set_param(PARAM_GAIN, -1.0).unwrap();
    run(p.as_mut(), 2, 1.0); // the plugin echoes -1
    link.set_param(PARAM_GAIN, -2.0).unwrap(); // newer, not yet processed
    link.poll();
    assert_eq!(link.params()[0].value, -2.0, "the stale echo was ignored");
    run(p.as_mut(), 2, 1.0); // echoes -2
    link.poll();
    assert_eq!(link.params()[0].value, -2.0);
    assert!(link.take_edited().is_empty(), "echoes are not edits: {:?}", link.take_edited());
}

fn value(link: &mut PluginLink, id: u32) -> f64 {
    link.poll();
    link.params().iter().find(|p| p.id == id).unwrap().value
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn an_instrument_loads_and_plays_on_top_of_what_comes_in() {
    let t = PluginThread::start().unwrap();
    let (link, mut p) = t.load(source(), SYNTH_ID, RATE, BLOCK, 2).unwrap();
    assert!(link.is_instrument());
    assert_eq!(run(p.as_mut(), 2, 0.5), [0.5, 0.5], "silent, it lets everything through");
    p.midi(&[0x90, 60, 127]);
    p.midi(&[0x90, 64, 127]);
    let out = run(p.as_mut(), 2, 0.5);
    assert!(out.iter().all(|x| near(*x, 0.7)), "two notes on top: {out:?}");
    p.midi(&[0x80, 60, 0]);
    p.midi(&[0x90, 64, 0]);
    assert_eq!(run(p.as_mut(), 2, 0.5), [0.5, 0.5]);
    let (link, _p) = load(&t, 2);
    assert!(!link.is_instrument());
}

#[test]
fn an_instrument_on_a_wide_bus_lets_the_other_channels_through() {
    let t = PluginThread::start().unwrap();
    let (_link, mut p) = t.load(source(), SYNTH_ID, RATE, BLOCK, 4).unwrap();
    p.midi(&[0x90, 60, 127]);
    let out = run(p.as_mut(), 4, 0.5);
    assert!(near(out[0], 0.6) && near(out[1], 0.6) && out[2..] == [0.5, 0.5], "{out:?}");
}

#[test]
fn an_instrument_hears_the_pedal_the_wheels_and_the_pressure() {
    for id in [SYNTH_ID, RAW_SYNTH_ID] {
        let t = PluginThread::start().unwrap();
        let (mut link, mut p) = t.load(source(), id, RATE, BLOCK, 2).unwrap();
        p.midi(&[0xB0, 64, 127]);
        p.midi(&[0x90, 60, 127]);
        run(p.as_mut(), 2, 0.0);
        p.midi(&[0x80, 60, 0]);
        assert!(near(run(p.as_mut(), 2, 0.0)[0], 0.1), "{id}: the pedal holds it");
        p.midi(&[0xE0, 127, 127]);
        p.midi(&[0xB0, 1, 90]);
        p.midi(&[0xD0, 33]);
        p.midi(&[0xC0, 5]);
        run(p.as_mut(), 2, 0.0);
        assert!(value(&mut link, PARAM_BEND) > 0.99);
        assert_eq!(value(&mut link, PARAM_WHEEL), 90.0);
        assert_eq!(value(&mut link, PARAM_PRESSURE), 33.0);
        assert_eq!(value(&mut link, PARAM_PROGRAM), 5.0);
        p.midi(&[0xA0, 60, 44]);
        p.midi(&[0xB0, 64, 0]);
        assert_eq!(run(p.as_mut(), 2, 0.0), [0.0, 0.0], "{id}: the pedal is up");
        assert_eq!(value(&mut link, PARAM_PRESSURE), 44.0);
        assert_eq!((value(&mut link, PARAM_KEY), value(&mut link, PARAM_VOICES)), (60.0, 0.0));
    }
}

#[test]
fn an_instrument_that_runs_late_keeps_what_comes_in_beside_it() {
    let t = PluginThread::start().unwrap();
    let (mut link, mut p) = t.load(source(), RAW_SYNTH_ID, RATE, BLOCK, 1).unwrap();
    assert!(link.is_instrument(), "a side input does not make it an effect");
    assert_eq!(link.latency(), RAW_LATENCY);
    link.set_param(PARAM_LEVEL, 0.0).unwrap();
    let mut sends = PlanarBuffer::new(1, BLOCK as usize);
    let mut returns = PlanarBuffer::new(1, BLOCK as usize);
    sends.channel_mut(0)[0] = 1.0;
    p.process(BusIo::new(&sends, 0, &mut returns, 0, 1)).unwrap();
    let at = returns.channel(0).iter().position(|x| *x == 1.0);
    assert_eq!(at, Some(RAW_LATENCY as usize));
}

#[test]
fn a_flood_of_controllers_never_loses_a_note_off() {
    for id in [SYNTH_ID, RAW_SYNTH_ID] {
        let t = PluginThread::start().unwrap();
        let (_link, mut p) = t.load(source(), id, RATE, BLOCK, 2).unwrap();
        p.midi(&[0x90, 60, 127]);
        run(p.as_mut(), 2, 0.0);
        for n in 0..1000u32 {
            p.midi(&[0xB0, 1, (n % 128) as u8]);
        }
        for key in 0..127 {
            p.midi(&[0x90, key, 0]);
        }
        assert_eq!(run(p.as_mut(), 2, 0.0), [0.0, 0.0], "{id}");
    }
}

#[test]
fn an_effect_is_told_of_notes_only() {
    let t = PluginThread::start().unwrap();
    let (_link, mut p) = load(&t, 2);
    for n in 0..1000u32 {
        p.midi(&[0xB0, 1, (n % 128) as u8]);
        p.midi(&[0xE0, 0, 0]);
    }
    assert_eq!(run(p.as_mut(), 2, 1.0), [1.0, 1.0]);
}
