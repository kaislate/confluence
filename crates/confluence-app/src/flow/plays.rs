//! What plays the instruments of a bus: which keyboard, which keys of it, and
//! a few keys on the screen to try them with.

use confluence_api::{BusRef, Command, HeldNotes, NoteInput, MAX_TRANSPOSE};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragValue, Id, PointerButton, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, WidgetType,
};

use super::pen::Pen;
use super::{FlowAction, Views};
use crate::commands::Edit;
use crate::gear::icons::Icon;
use crate::gear::lit::{Batch, Material};
use crate::gear::skins::{self, GREEN};
use crate::gear::{desk, paint};

/// The name the keys on the screen play under where any keyboard is heard.
const SCREEN: &str = "Confluence";
/// How hard they are pressed.
const VELOCITY: u8 = 96;
/// How many white keys there are to try.
const WHITE: usize = 15;

/// The name of a key: middle C is C4.
pub fn note_name(key: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[usize::from(key % 12)], i32::from(key / 12) - 1)
}

/// The key a name says, or a number.
fn note_of(text: &str) -> Option<f64> {
    let text = text.trim().to_uppercase();
    if let Ok(n) = text.parse::<f64>() {
        return Some(n);
    }
    (0..=127u8).find(|k| note_name(*k) == text).map(f64::from)
}

/// Who plays, in a line.
pub fn summary(i: &NoteInput) -> String {
    if i.off {
        return "Nothing plays this".into();
    }
    let mut out = i.device.clone().unwrap_or_else(|| "Any keyboard".into());
    if let Some(c) = i.channel {
        out += &format!(" \u{b7} channel {c}");
    }
    if (i.low, i.high) != (0, 127) {
        out += &format!(" \u{b7} {} to {}", note_name(i.low), note_name(i.high));
    }
    if i.transpose != 0 {
        out += &format!(" \u{b7} {:+}", i.transpose);
    }
    out
}

/// A key of the screen that is held: what lets go of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pressed {
    device: String,
    channel: u8,
    key: u8,
}

impl Pressed {
    fn say(&self, on: bool) -> FlowAction {
        let status = if on { 0x90 } else { 0x80 } | (self.channel - 1);
        let bytes = vec![status, self.key, if on { VELOCITY } else { 0 }];
        FlowAction::Edit(Edit::Fx(Command::InjectMidi { device: self.device.clone(), bytes }))
    }
}

/// Draws the strip `r` of `bus` and works it.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    ui: &mut Ui,
    pen: &Pen,
    r: Rect,
    bus: u32,
    title: &str,
    v: &Views,
    accent: Color32,
    pressed: &mut Option<Pressed>,
    out: &mut Vec<FlowAction>,
) {
    let z = pen.z;
    let input = v.state.playing.input(bus).cloned().unwrap_or_default();
    let id = Id::new(("flow-plays", bus));
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let words = summary(&input);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{title} is played by: {words}")));
    let t = paint::touch(ui.ctx(), &resp);
    let mut b = Batch::new();
    b.recess(r, 8.0 * z, 2.2 * z, Material::plastic(Color32::from_gray(12)));
    b.pane(r, 8.0 * z, paint::mix(Color32::from_gray(16), accent, 0.10), 0.6, accent, 0.12 + 0.9 * t.hover, t.hover);
    b.paint(pen.p);
    // A few keys, and the light of what is played.
    let notes = v.notes.iter().find(|n| n.bus == bus);
    let lit = light(ui, id, notes);
    let keys = Rect::from_min_size(r.min + Vec2::new(9.0, 7.0) * z, Vec2::new(44.0 * z, r.height() - 14.0 * z));
    let w = keys.width() / 7.0;
    for i in 0..7 {
        let k = Rect::from_min_size(keys.min + Vec2::new(i as f32 * w, 0.0), Vec2::new(w - 0.8 * z, keys.height()));
        let on = notes.is_some_and(|n| white(n.last % 12) == i);
        let ink = paint::mix(Color32::from_gray(if input.off { 90 } else { 214 }), GREEN, if on { lit } else { 0.0 });
        pen.p.rect_filled(k, 1.2 * z, ink);
    }
    for i in [0, 1, 3, 4, 5] {
        let x = keys.left() + (i as f32 + 1.0) * w;
        let k = Rect::from_center_size(
            Pos2::new(x, keys.top() + keys.height() * 0.3),
            Vec2::new(w * 0.62, keys.height() * 0.6),
        );
        pen.p.rect_filled(k, 0.8 * z, Color32::from_gray(14));
    }
    let ink = Color32::from_gray(232);
    let last = notes.filter(|_| lit > 0.02).map(|n| note_name(n.last)).unwrap_or_default();
    let x = r.right() - 14.0 * z;
    let mut b = Batch::new();
    paint::lit_led(&mut b, Pos2::new(x, r.center().y), 3.6 * z, GREEN, 0.10 + 1.2 * lit);
    b.paint(pen.p);
    pen.text(
        Pos2::new(x - 10.0 * z, r.center().y),
        Align2::RIGHT_CENTER,
        &last,
        11.0,
        true,
        paint::alpha(GREEN, lit),
        40.0,
    );
    let left = keys.right() + 10.0 * z;
    let room = (x - left) / z - 46.0;
    pen.text(Pos2::new(left, r.center().y), Align2::LEFT_CENTER, &words, 12.0, true, ink, room);
    if resp.has_focus() {
        pen.p.rect_stroke(r, 8.0 * z, Stroke::new(1.2, pen.s.accent), StrokeKind::Inside);
    }
    let menu = egui::Popup::menu(&resp).frame(desk::menu_frame());
    menu.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        desk::unfold(ui, |ui| {
            ui.set_width(300.0);
            if let Some(input) = choose(ui, v, &input) {
                let c = Command::SetNoteInput { bus: BusRef::Id(bus), input: Some(input) };
                out.push(FlowAction::Edit(Edit::Fx(c)));
            }
            ui.add_space(6.0);
            if !input.off {
                try_keys(ui, &input, notes, accent, pressed, out);
            }
        });
    });
    // Let go of with the popup, or with the button up anywhere.
    let up = !ui.input(|i| i.pointer.button_down(PointerButton::Primary));
    if up {
        out.extend(pressed.take().map(|p| p.say(false)));
    }
}

/// Which white key of an octave a note is on, or right of.
fn white(note: u8) -> usize {
    [0, 0, 1, 1, 2, 3, 3, 4, 4, 5, 5, 6][usize::from(note)]
}

/// How bright the light is: on while a key is held, and for a moment after
/// each note, however short.
fn light(ui: &Ui, id: Id, notes: Option<&HeldNotes>) -> f32 {
    let Some(n) = notes else { return 0.0 };
    let now = ui.input(|i| i.time);
    let was = ui.data(|d| d.get_temp::<(u32, f64)>(id));
    let at = match was {
        Some((played, at)) if played == n.played => at,
        // What was played before this screen was looked at is no news.
        None => f64::NEG_INFINITY,
        _ => now,
    };
    ui.data_mut(|d| d.insert_temp(id, (n.played, at)));
    if n.held > 0 {
        return 1.0;
    }
    let k = (1.0 - (now - at) / 0.35).clamp(0.0, 1.0) as f32;
    if k > 0.0 {
        ui.ctx().request_repaint();
    }
    k
}

/// The choices; what was chosen.
fn choose(ui: &mut Ui, v: &Views, was: &NoteInput) -> Option<NoteInput> {
    let mut i = was.clone();
    desk::section(ui, "Played by");
    ui.add_enabled_ui(v.editable, |ui| {
        if desk::item(ui, Some(Icon::Midi), "Any keyboard", !i.off && i.device.is_none()).clicked() {
            (i.off, i.device) = (false, None);
        }
        // One that is unplugged is still the choice.
        let gone = was.device.iter().filter(|d| !v.state.midi_inputs.contains(d));
        for name in v.state.midi_inputs.iter().chain(gone) {
            let on = !i.off && i.device.as_ref() == Some(name);
            if desk::item(ui, Some(Icon::Key), name, on).clicked() {
                (i.off, i.device) = (false, Some(name.clone()));
            }
        }
        if desk::item(ui, Some(Icon::Close), "Nothing", i.off).clicked() {
            i.off = true;
        }
        if i.off {
            return;
        }
        ui.add_space(4.0);
        egui::Grid::new("flow-plays-grid").num_columns(2).spacing(Vec2::new(12.0, 6.0)).show(ui, |ui| {
            ui.label("Channel");
            let mut c = i.channel.unwrap_or(0);
            let all = |n: f64, _: std::ops::RangeInclusive<usize>| match n as u8 {
                0 => "All".to_string(),
                n => n.to_string(),
            };
            if desk::drag(ui, DragValue::new(&mut c).range(0..=16).speed(0.08).custom_formatter(all)).changed() {
                i.channel = Some(c).filter(|c| *c > 0);
            }
            ui.end_row();
            ui.label("Keys");
            ui.horizontal(|ui| {
                let name = |n: f64, _: std::ops::RangeInclusive<usize>| note_name(n as u8);
                let field = |ui: &mut Ui, k: &mut u8, range| {
                    let value = DragValue::new(k).range(range).speed(0.15);
                    desk::drag(ui, value.custom_formatter(name).custom_parser(note_of))
                };
                field(ui, &mut i.low, 0..=was.high);
                ui.label("to");
                field(ui, &mut i.high, was.low..=127);
            });
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                for (text, low, high) in [("All", 0, 127), ("Below C4", 0, 59), ("From C4", 60, 127)] {
                    if desk::choice(ui, (i.low, i.high) == (low, high), text).clicked() {
                        (i.low, i.high) = (low, high);
                    }
                }
            });
            ui.end_row();
            ui.label("Move by");
            let most = MAX_TRANSPOSE;
            desk::drag(ui, DragValue::new(&mut i.transpose).range(-most..=most).speed(0.1).suffix(" semitones"));
            ui.end_row();
        });
    });
    (i != *was && i.check().is_ok()).then_some(i)
}

/// Two octaves to try the instrument with.
fn try_keys(
    ui: &mut Ui,
    input: &NoteInput,
    notes: Option<&HeldNotes>,
    accent: Color32,
    pressed: &mut Option<Pressed>,
    out: &mut Vec<FlowAction>,
) {
    desk::section(ui, "Try it");
    let (r, resp) = ui.allocate_exact_size(Vec2::new(300.0, 62.0), Sense::click_and_drag());
    let resp: Response = resp.on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Keys to try the instrument with"));
    // From a C inside what the bus is played with.
    let top = input.high.saturating_sub(24).max(input.low);
    let first = 48u8.clamp(input.low, top.max(input.low)).div_ceil(12) * 12;
    let first = first.min(96);
    let w = r.width() / WHITE as f32;
    let whites = (0..WHITE).map(|i| first + (i / 7 * 12) as u8 + [0, 2, 4, 5, 7, 9, 11][i % 7]);
    let whites: Vec<(u8, Rect)> = whites
        .enumerate()
        .map(|(i, k)| (k, Rect::from_min_size(r.min + Vec2::new(i as f32 * w, 0.0), Vec2::new(w - 1.0, r.height()))))
        .collect();
    let blacks: Vec<(u8, Rect)> = whites
        .iter()
        .take(WHITE - 1)
        .filter(|(k, _)| !matches!(k % 12, 4 | 11))
        .map(|(k, at)| {
            let size = Vec2::new(w * 0.62, r.height() * 0.6);
            (k + 1, Rect::from_center_size(Pos2::new(at.right() + 0.5, r.top() + size.y / 2.0), size))
        })
        .collect();
    let held = resp.is_pointer_button_down_on().then(|| ui.input(|i| i.pointer.interact_pos())).flatten();
    let on = held.and_then(|p| blacks.iter().chain(&whites).find(|(_, at)| at.contains(p)).map(|k| k.0));
    let on = on.filter(|k| (input.low..=input.high).contains(k));
    let want = on.map(|key| Pressed {
        device: input.device.clone().unwrap_or_else(|| SCREEN.into()),
        channel: input.channel.unwrap_or(1),
        key,
    });
    if want != *pressed {
        out.extend(pressed.take().map(|p| p.say(false)));
        out.extend(want.iter().map(|p| p.say(true)));
        *pressed = want;
    }
    let sounding = notes.filter(|n| n.held > 0).map(|n| i16::from(n.last) - i16::from(input.transpose));
    for (all, base) in [(&whites, 226), (&blacks, 20)] {
        for (k, at) in all {
            let out_of = !(input.low..=input.high).contains(k);
            let mut c = Color32::from_gray(if out_of { base / 2 } else { base });
            if on == Some(*k) || sounding == Some(i16::from(*k)) {
                c = paint::mix(c, skins::shift(accent, 0.1), 0.85);
            }
            ui.painter().rect_filled(*at, 2.5, c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_have_names_and_the_line_says_only_what_was_chosen() {
        assert_eq!((note_name(60), note_name(0), note_name(127)), ("C4".into(), "C-1".into(), "G9".into()));
        assert_eq!((note_of(" c#4 "), note_of("61"), note_of("H2")), (Some(61.0), Some(61.0), None));
        assert!((0..=127).all(|k| note_of(&note_name(k)) == Some(f64::from(k))));
        let all = NoteInput::default();
        assert_eq!(summary(&all), "Any keyboard");
        let split = NoteInput { channel: Some(2), low: 60, transpose: -12, ..all.clone() };
        assert_eq!(summary(&split), "Any keyboard \u{b7} channel 2 \u{b7} C4 to G9 \u{b7} -12");
        assert_eq!(summary(&NoteInput { off: true, ..all }), "Nothing plays this");
    }

    #[test]
    fn a_key_of_the_screen_is_let_go_as_it_was_pressed() {
        let p = Pressed { device: "Keys".into(), channel: 3, key: 64 };
        let bytes = |a| match a {
            FlowAction::Edit(Edit::Fx(Command::InjectMidi { bytes, .. })) => bytes,
            other => panic!("{other:?}"),
        };
        assert_eq!((bytes(p.say(true)), bytes(p.say(false))), (vec![0x92, 64, 96], vec![0x82, 64, 0]));
    }
}
