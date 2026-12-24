//! Global hotkeys: what a key chord is, which ones may be taken from every
//! other program, what each does, and the Settings pane that binds them.
//! Registering them with Windows is `tray`'s work.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use confluence_api::{SetlistState, State};
use eframe::egui::{self, Align2, Event, Key, Modifiers, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};
use serde::{Deserialize, Deserializer, Serialize};

use crate::commands::Edit;
use crate::gear::paint;
use crate::gear::skins::{GearSkin, AMBER, GREEN};
use crate::matrix::{point_label, Selection};

// ---------------------------------------------------------------------------
// Chords
// ---------------------------------------------------------------------------

/// Keys held together: `Ctrl+Alt+F5`. Saved as that text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

/// A key that is held for others: egui reports it like any other.
fn held_key(key: Key) -> bool {
    let name = key.name();
    ["Shift", "Control", "Alt", "Super"].iter().any(|m| name.starts_with(m))
}

/// The number of a function key.
fn f_number(key: Key) -> Option<u32> {
    key.name().strip_prefix('F')?.parse().ok()
}

impl Chord {
    pub fn new(mods: Modifiers, key: Key) -> Chord {
        Chord { ctrl: mods.ctrl || mods.command, alt: mods.alt, shift: mods.shift, key }
    }

    /// The Windows virtual-key code, for keys that mean the same on every
    /// keyboard layout.
    pub fn vk(&self) -> Option<u32> {
        if let Some(n) = f_number(self.key) {
            return (1..=24).contains(&n).then_some(0x6F + n);
        }
        if let [c] = self.key.name().as_bytes() {
            // Letters and digits are their own codes.
            return c.is_ascii_alphanumeric().then_some(u32::from(c.to_ascii_uppercase()));
        }
        Some(match self.key {
            Key::Space => 0x20,
            Key::PageUp => 0x21,
            Key::PageDown => 0x22,
            Key::End => 0x23,
            Key::Home => 0x24,
            Key::ArrowLeft => 0x25,
            Key::ArrowUp => 0x26,
            Key::ArrowRight => 0x27,
            Key::ArrowDown => 0x28,
            Key::Insert => 0x2D,
            Key::Delete => 0x2E,
            Key::Enter => 0x0D,
            Key::Backspace => 0x08,
            Key::Comma => 0xBC,
            Key::Minus => 0xBD,
            Key::Period => 0xBE,
            _ => return None,
        })
    }

    /// Whether this chord may be taken from every other program; else why not.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.vk().is_none() {
            return Err("That key cannot be a hotkey.");
        }
        if self.key == Key::F12 {
            return Err("Windows keeps F12 for debuggers.");
        }
        if f_number(self.key).is_none() && !self.ctrl && !self.alt {
            return Err(if self.shift {
                "Shift alone is needed for typing: add Ctrl or Alt."
            } else {
                "Add Ctrl or Alt: that key on its own is needed for typing."
            });
        }
        let only = |ctrl, alt| (self.ctrl, self.alt, self.shift) == (ctrl, alt, false);
        let everywhere = match self.key {
            Key::C | Key::X | Key::V | Key::Insert => only(true, false),
            Key::F4 | Key::Space => only(false, true),
            Key::Delete => only(true, true),
            _ => false,
        };
        if everywhere {
            return Err("Every program needs that one: choose another.");
        }
        Ok(())
    }

    /// Reads `Ctrl+Alt+F5`; only chords that pass [`Chord::check`].
    pub fn parse(text: &str) -> Result<Chord, &'static str> {
        let mut mods = Modifiers::NONE;
        let mut key = None;
        for part in text.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "shift" => mods.shift = true,
                name => {
                    let found = Key::ALL.iter().find(|k| k.name().eq_ignore_ascii_case(name));
                    if key.is_some() || found.is_none() {
                        return Err("That is not a key chord.");
                    }
                    key = found.copied();
                }
            }
        }
        let chord = Chord::new(mods, key.ok_or("A chord needs a key.")?);
        chord.check()?;
        Ok(chord)
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (held, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.name())
    }
}

impl TryFrom<String> for Chord {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Chord, &'static str> {
        Chord::parse(&s)
    }
}

impl From<Chord> for String {
    fn from(c: Chord) -> String {
        c.to_string()
    }
}

// ---------------------------------------------------------------------------
// Actions and bindings
// ---------------------------------------------------------------------------

/// What [`Action::Panic`] is called everywhere.
pub const PANIC: &str = "Silence hanging notes and sounds";

/// What a hotkey does.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    ToggleWindow,
    Scene(String),
    NextPart,
    PreviousPart,
    /// A pad by its id; its name finds it again on another setup.
    Pad {
        id: u32,
        name: String,
    },
    MuteRoute {
        input: u32,
        output: u32,
    },
    /// Lets go of every note and stops the soundboard.
    Panic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub chord: Chord,
    pub action: Action,
}

/// Reads saved bindings one by one: one that does not read (a newer version's,
/// a hand edit) is left out, and never costs the other preferences.
pub fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Binding>, D::Error> {
    let serde_json::Value::Array(all) = serde_json::Value::deserialize(d)? else { return Ok(Vec::new()) };
    let mut out: Vec<Binding> = Vec::new();
    for b in all.into_iter().filter_map(|v| serde_json::from_value::<Binding>(v).ok()) {
        if !out.iter().any(|o| o.chord == b.chord) {
            out.push(b);
        }
    }
    Ok(out)
}

/// The setlist's parts in playing order.
fn parts(s: &SetlistState) -> Vec<(&str, &str)> {
    s.songs.iter().flat_map(|song| song.parts.iter().map(move |p| (song.name.as_str(), p.as_str()))).collect()
}

/// The part before or after the current one, by its place in the show;
/// `None` past either end. The engine knows a part only by name, and a song
/// may play "Chorus" twice: `last` is the place last moved to from here.
pub fn step_part(s: &SetlistState, last: Option<usize>, forward: bool) -> Option<usize> {
    let all = parts(s);
    let now = s.song.as_deref().zip(s.part.as_deref());
    let is_now = |i: &usize| now.is_some() && all.get(*i).copied() == now;
    let at = last.filter(is_now).or_else(|| (0..all.len()).find(is_now));
    let to = match (at, forward) {
        (Some(i), true) => i + 1,
        (Some(i), false) => i.checked_sub(1)?,
        (None, true) => 0,
        (None, false) => return None,
    };
    (to < all.len()).then_some(to)
}

/// How long a step just asked for counts as done, until the engine says so.
const STEPPED: Duration = Duration::from_secs(1);

/// The edit for the next or previous part. `place` is where the last step
/// from here went and when, and is moved on: two quick presses are two steps.
pub fn step(s: &SetlistState, place: &mut Option<(usize, Instant)>, forward: bool, now: Instant) -> Option<Edit> {
    let last = place.map(|(at, _)| at);
    let asked = place.filter(|(_, t)| now.saturating_duration_since(*t) < STEPPED);
    let to = match asked.and_then(|(at, _)| part_edit(s, at)) {
        Some(Edit::SetSongPart { song, part }) => {
            step_part(&SetlistState { song: Some(song), part: Some(part), ..s.clone() }, last, forward)
        }
        _ => step_part(s, last, forward),
    }?;
    *place = Some((to, now));
    part_edit(s, to)
}

/// The edit that moves the show to place `at`.
pub fn part_edit(s: &SetlistState, at: usize) -> Option<Edit> {
    parts(s).get(at).map(|(song, part)| Edit::SetSongPart { song: song.to_string(), part: part.to_string() })
}

impl Action {
    pub fn title(&self, state: Option<&State>) -> String {
        match self {
            Action::ToggleWindow => "Show or hide the window".into(),
            Action::Scene(name) => format!("Recall {name}"),
            Action::NextPart => "Next setlist part".into(),
            Action::PreviousPart => "Previous setlist part".into(),
            Action::Pad { id, name } => {
                let now = state.and_then(|s| s.soundboard.pads.iter().find(|p| p.id == *id));
                format!("Play {}", now.map_or(name, |p| &p.name))
            }
            Action::MuteRoute { input, output } => {
                let slots = state.map(|s| s.slots.as_slice()).unwrap_or_default();
                format!("Mute or unmute {}", point_label(slots, *input, *output))
            }
            Action::Panic => PANIC.into(),
        }
    }

    /// The edit this asks of the engine, or why there is none. `place` as in
    /// [`step`]. [`Action::ToggleWindow`] has none: it is the window's own.
    pub fn edit(&self, state: &State, place: &mut Option<(usize, Instant)>, now: Instant) -> Result<Edit, String> {
        let mut part = |forward| {
            if state.setlist.songs.is_empty() {
                return Err("The setlist is empty".to_string());
            }
            step(&state.setlist, place, forward, now)
                .ok_or_else(|| format!("The setlist has no {} part", if forward { "next" } else { "previous" }))
        };
        match self {
            Action::ToggleWindow => Err("The window does this itself".into()),
            Action::Scene(name) => state
                .scenes
                .iter()
                .any(|s| s.name == *name)
                .then(|| Edit::RecallScene { name: name.clone() })
                .ok_or_else(|| format!("There is no scene called {name}")),
            Action::NextPart => part(true),
            Action::PreviousPart => part(false),
            Action::Pad { id, name } => {
                let pads = &state.soundboard.pads;
                let pad = pads.iter().find(|p| p.id == *id).or_else(|| pads.iter().find(|p| p.name == *name));
                pad.map(|p| Edit::PlaySoundClip { id: p.id }).ok_or_else(|| format!("There is no pad called {name}"))
            }
            Action::MuteRoute { input, output } => state
                .points
                .iter()
                .find(|p| (p.input, p.output) == (*input, *output))
                .map(|p| Edit::SetPoint {
                    input: p.input,
                    output: p.output,
                    gain_db: p.gain_db,
                    mute: !p.mute,
                    invert: p.invert,
                })
                .ok_or_else(|| "That route is gone".into()),
            Action::Panic => Ok(Edit::Fx(confluence_api::Command::Panic)),
        }
    }

    /// Why this would do nothing now, if so. The ends of a setlist do not count.
    fn missing(&self, state: &State) -> Option<String> {
        match self {
            Action::ToggleWindow | Action::Panic => None,
            Action::NextPart | Action::PreviousPart if !state.setlist.songs.is_empty() => None,
            _ => self.edit(state, &mut None, Instant::now()).err(),
        }
    }
}

/// Everything a hotkey could do now, for the menu.
pub fn choices(state: Option<&State>, selection: Selection) -> Vec<Action> {
    let mut out = vec![Action::ToggleWindow];
    let Some(s) = state else { return out };
    out.push(Action::Panic);
    out.extend(s.scenes.iter().map(|x| Action::Scene(x.name.clone())));
    if !s.setlist.songs.is_empty() {
        out.extend([Action::NextPart, Action::PreviousPart]);
    }
    out.extend(s.soundboard.pads.iter().map(|p| Action::Pad { id: p.id, name: p.name.clone() }));
    if let Selection::Cell { input, output } = selection {
        if s.points.iter().any(|p| (p.input, p.output) == (input, output)) {
            out.push(Action::MuteRoute { input, output });
        }
    }
    out
}

/// What Windows said to a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Ours,
    /// Another program holds it.
    Taken,
    Refused,
}

// ---------------------------------------------------------------------------
// The Settings pane
// ---------------------------------------------------------------------------

/// A chord being chosen.
#[derive(Clone, Debug, PartialEq)]
struct Listening {
    action: Action,
    /// The chord it replaces.
    old: Option<Chord>,
}

/// What the pane remembers between frames.
#[derive(Default)]
pub struct Editor {
    listening: Option<Listening>,
    /// Why the last keys pressed were not taken.
    error: Option<String>,
}

impl Editor {
    /// Keys go to the pane, and no hotkey may be held: Windows would deliver
    /// one already ours as its action, not as keys.
    pub fn listening(&self) -> bool {
        self.listening.is_some()
    }

    pub fn cancel(&mut self) {
        *self = Editor::default();
    }

    fn listen(&mut self, action: Action, old: Option<Chord>) {
        *self = Editor { listening: Some(Listening { action, old }), error: None };
    }

    /// A key arrives while listening: binds it, or keeps listening and says why.
    fn press(&mut self, mods: Modifiers, key: Key, bindings: &mut Vec<Binding>, state: Option<&State>) {
        let Some(l) = self.listening.clone() else { return };
        if held_key(key) {
            return; // the modifiers of the chord to come
        }
        if key == Key::Escape && mods.is_none() {
            self.cancel();
            return;
        }
        let chord = Chord::new(mods, key);
        if let Err(e) = chord.check() {
            self.error = Some(e.into());
            return;
        }
        if let Some(b) = bindings.iter().find(|b| b.chord == chord && Some(b.chord) != l.old) {
            self.error = Some(format!("{chord} is already \u{201c}{}\u{201d}.", b.action.title(state)));
            return;
        }
        match bindings.iter_mut().find(|b| Some(b.chord) == l.old) {
            Some(b) => b.chord = chord,
            None => bindings.push(Binding { chord, action: l.action }),
        }
        self.cancel();
    }

    /// Takes this frame's key presses out of the input and into the pane.
    fn take_keys(&mut self, ui: &egui::Ui, bindings: &mut Vec<Binding>, state: Option<&State>) {
        let mut pressed = Vec::new();
        ui.input_mut(|i| {
            i.events.retain(|e| match e {
                Event::Key { key, pressed: true, modifiers, .. } => {
                    pressed.push((*modifiers, *key));
                    false
                }
                // The window turns these keys into commands before we see them.
                Event::Copy => {
                    pressed.push((Modifiers::CTRL, Key::C));
                    false
                }
                Event::Cut => {
                    pressed.push((Modifiers::CTRL, Key::X));
                    false
                }
                Event::Paste(_) => {
                    pressed.push((Modifiers::CTRL, Key::V));
                    false
                }
                _ => true,
            });
        });
        for (mods, key) in pressed {
            self.press(mods, key, bindings, state);
        }
        if !ui.input(|i| i.focused) {
            self.cancel();
        }
    }
}

const ROW_H: f32 = 38.0;
/// Above the rows: the pane's title and the tray switch.
const TOP: f32 = 58.0 + 52.0;

/// How tall the pane is.
pub fn pane_height(bindings: &[Binding], ed: &Editor) -> f32 {
    let adding = ed.listening.as_ref().is_some_and(|l| l.old.is_none());
    TOP + (bindings.len() + usize::from(adding)) as f32 * ROW_H + 52.0
}

/// What the pane shows besides the bindings.
pub struct Around<'a> {
    pub state: Option<&'a State>,
    pub selection: Selection,
    pub bound: &'a HashMap<Chord, Bound>,
    /// Whether the tray icon is up (`None`: not known yet).
    pub icon: Option<bool>,
}

/// The tray switch and the hotkeys, in the pane `r`.
pub fn pane(
    ui: &mut egui::Ui,
    r: Rect,
    close_to_tray: &mut bool,
    bindings: &mut Vec<Binding>,
    ed: &mut Editor,
    around: &Around,
    skin: &GearSkin,
) {
    let state = around.state;
    if ed.listening() {
        ed.take_keys(ui, bindings, state);
    }
    let inner = r.shrink2(Vec2::new(16.0, 0.0));
    let sw = Rect::from_min_size(Pos2::new(inner.left(), r.top() + 52.0), Vec2::new(inner.width(), 44.0));
    let sub = if around.icon == Some(false) {
        "Windows shows no tray icon now, so closing still closes."
    } else {
        "The window hides and its tray icon brings it back. Audio runs either way."
    };
    paint::switch(ui, sw, close_to_tray, "Close to the tray", sub, skin);

    let mut remove = None;
    let mut change = None;
    let line = |i: usize| {
        Rect::from_min_size(
            Pos2::new(inner.left(), r.top() + TOP + i as f32 * ROW_H),
            Vec2::new(inner.width(), ROW_H - 4.0),
        )
    };
    for (i, b) in bindings.iter().enumerate() {
        let title = b.action.title(state);
        let (note, colour) = match (around.bound.get(&b.chord), state.and_then(|s| b.action.missing(s))) {
            (Some(Bound::Taken), _) => ("Another program has these keys".to_string(), AMBER),
            (Some(Bound::Refused), _) => ("Windows refused these keys".to_string(), AMBER),
            (_, Some(why)) => (why, AMBER),
            (Some(Bound::Ours), None) => (String::new(), GREEN),
            (None, None) => (String::new(), egui::Color32::GRAY),
        };
        let busy = ed.listening.as_ref().is_some_and(|l| l.old == Some(b.chord));
        let keys = if busy { "Press keys\u{2026}".to_string() } else { b.chord.to_string() };
        let keys = Keys { text: &keys, lit: busy, name: format!("Keys for {title}") };
        match row(ui, line(i), &title, &note, colour, &keys, Some(&format!("Remove hotkey {}", b.chord)), skin) {
            Some(Pressed::Keys) if busy => change = Some(None),
            Some(Pressed::Keys) => change = Some(Some((b.action.clone(), Some(b.chord)))),
            Some(Pressed::Remove) => remove = Some(i),
            None => {}
        }
    }
    let mut next = bindings.len();
    if let Some(l) = ed.listening.as_ref().filter(|l| l.old.is_none()) {
        let title = l.action.title(state);
        let keys = Keys { text: "Press keys\u{2026}", lit: true, name: format!("Keys for {title}") };
        if row(ui, line(next), &title, "", egui::Color32::GRAY, &keys, None, skin).is_some() {
            change = Some(None);
        }
        next += 1;
    }
    let foot = line(next).translate(Vec2::new(0.0, 4.0));
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(foot).layout(egui::Layout::left_to_right(egui::Align::Center)));
    if ed.listening() {
        let text = ed.error.clone().unwrap_or_else(|| "Hold Ctrl or Alt and press a key. Escape cancels.".into());
        let ink = if ed.error.is_some() { skin.ground_ink } else { skin.text(skin.ground_ink, 0.7) };
        child.label(egui::RichText::new(text).color(ink));
    } else {
        let menu = egui::ComboBox::from_id_salt("hotkey-add").selected_text("Add a hotkey\u{2026}").width(200.0);
        let shown = crate::gear::desk::combo(&mut child, |ui| {
            menu.show_ui(ui, |ui| {
                for a in choices(state, around.selection) {
                    let title = a.title(state);
                    if ui.selectable_label(false, &title).clicked() {
                        change = Some(Some((a, None)));
                    }
                }
            })
            .response
        });
        shown.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, "Add a hotkey"));
        child.add_space(8.0);
        let hint = "Select a route on the matrix to bind its mute.";
        child.label(egui::RichText::new(hint).color(skin.text(skin.ground_ink, 0.6)));
    }
    if let Some(i) = remove {
        bindings.remove(i);
        ed.cancel();
    }
    match change {
        Some(Some((action, old))) => {
            ed.listen(action, old);
            // Or Space and Enter would press the button again.
            if let Some(id) = ui.memory(|m| m.focused()) {
                ui.memory_mut(|m| m.surrender_focus(id));
            }
        }
        Some(None) => ed.cancel(),
        None => {}
    }
}

struct Keys<'a> {
    text: &'a str,
    lit: bool,
    name: String,
}

enum Pressed {
    Keys,
    Remove,
}

/// One hotkey: its light, what it does, what is wrong with it, its keys.
#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut egui::Ui,
    r: Rect,
    title: &str,
    note: &str,
    light: egui::Color32,
    keys: &Keys,
    remove: Option<&str>,
    skin: &GearSkin,
) -> Option<Pressed> {
    let mut end =
        ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
    end.spacing_mut().item_spacing.x = 6.0;
    let mut out = None;
    if let Some(name) = remove {
        if paint::pill_labeled(&mut end, "Remove", name, skin).clicked() {
            out = Some(Pressed::Remove);
        }
    }
    if paint::pill_lit(&mut end, keys.text, &keys.name, keys.lit, skin).clicked() {
        out = Some(Pressed::Keys);
    }
    let room = end.min_rect().left() - r.left() - 30.0;
    let p = ui.painter();
    paint::led(p, Pos2::new(r.left() + 8.0, r.center().y), skin, light, light == GREEN || light == AMBER);
    let bold = paint::font(ui.ctx(), "label-bold", 13.0);
    let small = paint::font(ui.ctx(), "label", 11.5);
    let y = if note.is_empty() { r.center().y } else { r.center().y - 7.0 };
    let at = |y| Pos2::new(r.left() + 24.0, y);
    paint::truncated(p, at(y), Align2::LEFT_CENTER, title, bold, skin.text(skin.ground_ink, 0.92), room);
    if !note.is_empty() {
        let ink = skin.text(skin.ground_ink, 0.75);
        let seen = paint::truncated(p, at(r.center().y + 8.0), Align2::LEFT_CENTER, note, small, ink, room);
        let resp = ui.interact(seen, ui.id().with(("hotkey-note", title)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{title}: {note}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{PointState, SceneInfo, Song, SoundPad};

    fn chord(s: &str) -> Chord {
        Chord::parse(s).unwrap()
    }

    #[test]
    fn a_chord_reads_and_writes_the_same_text() {
        for s in ["Ctrl+Alt+F5", "F13", "Ctrl+Shift+A", "Alt+1", "Ctrl+Space", "Ctrl+Alt+PageDown", "Shift+F1"] {
            assert_eq!(chord(s).to_string(), s);
        }
        assert_eq!(chord(" shift + CTRL+a").to_string(), "Ctrl+Shift+A", "any case and order");
        for s in ["", "Ctrl", "Ctrl+", "Ctrl+A+B", "Ctrl+Banana", "Win+A", "Ctrl+Tab"] {
            assert!(Chord::parse(s).is_err(), "{s:?}");
        }
    }

    #[test]
    fn a_chord_needs_a_modifier_unless_it_is_an_f_key() {
        assert!(Chord::parse("F5").is_ok());
        for s in ["A", "Space", "Shift+A", "5"] {
            assert!(Chord::parse(s).is_err(), "{s} is needed for typing");
        }
        assert!(Chord::parse("F12").is_err() && Chord::parse("Ctrl+F12").is_err(), "reserved by Windows");
        for s in ["Ctrl+C", "Ctrl+V", "Ctrl+X", "Alt+F4", "Ctrl+Alt+Delete"] {
            assert!(Chord::parse(s).is_err(), "{s} belongs to every program");
        }
        assert!(Chord::parse("Ctrl+Alt+C").is_ok());
    }

    #[test]
    fn keys_have_their_windows_codes() {
        let vk = |s: &str| chord(s).vk();
        assert_eq!(vk("Ctrl+A"), Some(0x41));
        assert_eq!(vk("Ctrl+Z"), Some(0x5A));
        assert_eq!(vk("Ctrl+0"), Some(0x30));
        assert_eq!(vk("F1"), Some(0x70));
        assert_eq!(vk("F24"), Some(0x87));
        assert_eq!(vk("Ctrl+Left"), Some(0x25));
        assert_eq!(Chord::new(Modifiers::CTRL, Key::F25).vk(), None);
        assert_eq!(Chord::new(Modifiers::CTRL, Key::Slash).vk(), None, "it moves between layouts");
    }

    #[derive(Deserialize)]
    struct Saved {
        #[serde(default, deserialize_with = "lenient")]
        hotkeys: Vec<Binding>,
    }

    #[test]
    fn saved_bindings_read_back_and_bad_ones_are_skipped() {
        let all = [
            Action::ToggleWindow,
            Action::Scene("Verse".into()),
            Action::NextPart,
            Action::PreviousPart,
            Action::Pad { id: 3, name: "Horn".into() },
            Action::MuteRoute { input: 1, output: 2 },
        ];
        let list: Vec<Binding> =
            (1..).zip(all).map(|(n, action)| Binding { chord: chord(&format!("Ctrl+Alt+F{n}")), action }).collect();
        let text = format!(r#"{{"hotkeys":{}}}"#, serde_json::to_string(&list).unwrap());
        assert_eq!(serde_json::from_str::<Saved>(&text).unwrap().hotkeys, list);
        let odd = r#"{"hotkeys":[
            {"chord":"Ctrl+Alt+V","action":{"scene":"Verse"}},
            {"chord":"A","action":"next_part"},
            {"chord":"F9","action":{"launch_rocket":7}},
            {"chord":"ctrl+alt+v","action":"next_part"},
            12,
            {"chord":"F8","action":"next_part","later":true}]}"#;
        let got = serde_json::from_str::<Saved>(odd).unwrap().hotkeys;
        let got: Vec<String> = got.iter().map(|b| b.chord.to_string()).collect();
        assert_eq!(got, ["Ctrl+Alt+V", "F8"], "the readable ones, each chord once");
        for text in ["{}", r#"{"hotkeys":null}"#, r#"{"hotkeys":"none"}"#] {
            assert!(serde_json::from_str::<Saved>(text).unwrap().hotkeys.is_empty(), "{text}");
        }
    }

    fn show(now: Option<(&str, &str)>) -> SetlistState {
        let song = |name: &str, parts: &[&str]| Song {
            name: name.into(),
            parts: parts.iter().map(|p| p.to_string()).collect(),
        };
        SetlistState {
            songs: vec![song("One", &["Verse", "Chorus", "Verse", "Chorus", "Out"]), song("Two", &["Verse"])],
            song: now.map(|n| n.0.into()),
            part: now.map(|n| n.1.into()),
        }
    }

    #[test]
    fn the_setlist_steps_through_songs_and_stops_at_its_ends() {
        assert_eq!(step_part(&show(None), None, true), Some(0), "a show starts at its first part");
        assert_eq!(step_part(&show(None), None, false), None);
        assert_eq!(step_part(&show(Some(("One", "Out"))), None, true), Some(5), "into the next song");
        assert_eq!(step_part(&show(Some(("Two", "Verse"))), None, true), None, "the end");
        assert_eq!(step_part(&show(Some(("Two", "Verse"))), None, false), Some(4));
        assert_eq!(step_part(&show(Some(("Gone", "Verse"))), None, true), Some(0));
        assert_eq!(step_part(&SetlistState::default(), None, true), None);
    }

    /// By name alone the show would go Verse, Chorus, Verse, Chorus for ever.
    #[test]
    fn a_part_played_twice_does_not_loop_the_show() {
        let mut s = show(None);
        let mut last = None;
        let mut played = Vec::new();
        while let Some(at) = step_part(&s, last, true) {
            let Some(Edit::SetSongPart { song, part }) = part_edit(&s, at) else { panic!() };
            played.push(part.clone());
            (s.song, s.part, last) = (Some(song), Some(part), Some(at));
            assert!(played.len() < 10);
        }
        assert_eq!(played, ["Verse", "Chorus", "Verse", "Chorus", "Out", "Verse"]);
        // Two presses before the engine has answered the first are two steps.
        let (s, now) = (show(None), Instant::now());
        let mut place = None;
        step(&s, &mut place, true, now);
        step(&s, &mut place, true, now);
        assert_eq!(place.map(|p| p.0), Some(1));
        // Much later the engine's word counts: that show never started.
        step(&s, &mut place, true, now + Duration::from_secs(5));
        assert_eq!(place.map(|p| p.0), Some(0));
        // Someone else moved the show: their place counts, not ours.
        assert_eq!(step_part(&show(Some(("One", "Out"))), Some(1), true), Some(5));
    }

    fn state() -> State {
        let mut s = crate::flow::tests::state(
            Vec::new(),
            vec![PointState { input: 0, output: 1, gain_db: -6.0, mute: false, invert: true }],
            Vec::new(),
        );
        s.scenes = vec![SceneInfo { name: "Verse".into(), morph_ms: 0, routes: 0, params: 0 }];
        s.soundboard.pads = vec![SoundPad { id: 7, ..SoundPad::new("Horn", "horn.wav") }];
        s
    }

    #[test]
    fn an_action_becomes_its_edit_or_says_why_not() {
        let s = state();
        assert_eq!(
            Action::Scene("Verse".into()).edit(&s, &mut None, Instant::now()),
            Ok(Edit::RecallScene { name: "Verse".into() })
        );
        assert!(Action::Scene("Bridge".into()).edit(&s, &mut None, Instant::now()).unwrap_err().contains("Bridge"));
        assert_eq!(
            Action::Pad { id: 7, name: "x".into() }.edit(&s, &mut None, Instant::now()),
            Ok(Edit::PlaySoundClip { id: 7 })
        );
        let renumbered = Action::Pad { id: 1, name: "Horn".into() };
        assert_eq!(
            renumbered.edit(&s, &mut None, Instant::now()),
            Ok(Edit::PlaySoundClip { id: 7 }),
            "found by its name"
        );
        assert_eq!(
            Action::MuteRoute { input: 0, output: 1 }.edit(&s, &mut None, Instant::now()),
            Ok(Edit::SetPoint { input: 0, output: 1, gain_db: -6.0, mute: true, invert: true })
        );
        assert!(
            Action::MuteRoute { input: 5, output: 1 }.edit(&s, &mut None, Instant::now()).is_err(),
            "it makes no route"
        );
        assert!(Action::NextPart.edit(&s, &mut None, Instant::now()).is_err());
        let panic = Edit::Fx(confluence_api::Command::Panic);
        assert_eq!(Action::Panic.edit(&s, &mut None, Instant::now()), Ok(panic));
    }

    #[test]
    fn the_menu_offers_what_there_is() {
        let s = state();
        let on = choices(Some(&s), Selection::Cell { input: 0, output: 1 });
        assert_eq!(on.len(), 5, "{on:?}");
        assert_eq!(choices(Some(&s), Selection::Cell { input: 3, output: 3 }).len(), 4, "no route there");
        assert_eq!(choices(None, Selection::None), [Action::ToggleWindow], "without an engine");
    }

    #[test]
    fn listening_binds_replaces_refuses_and_cancels() {
        let mut ed = Editor::default();
        let mut list = Vec::new();
        ed.listen(Action::NextPart, None);
        ed.press(Modifiers::NONE, Key::A, &mut list, None);
        assert!(ed.listening() && ed.error.is_some() && list.is_empty(), "says why and waits");
        ed.press(Modifiers::NONE, Key::F9, &mut list, None);
        assert!(!ed.listening());
        assert_eq!(list, [Binding { chord: chord("F9"), action: Action::NextPart }]);
        // Another action cannot have the same keys.
        ed.listen(Action::PreviousPart, None);
        ed.press(Modifiers::NONE, Key::F9, &mut list, None);
        assert!(ed.error.as_deref().is_some_and(|e| e.contains("Next setlist part")), "{:?}", ed.error);
        ed.press(Modifiers::NONE, Key::Escape, &mut list, None);
        assert!(!ed.listening() && list.len() == 1);
        // New keys for the same action, its own old ones included.
        for (key, want) in [(Key::F9, "F9"), (Key::F8, "F8")] {
            let old = list[0].chord;
            ed.listen(Action::NextPart, Some(old));
            ed.press(Modifiers::NONE, key, &mut list, None);
            assert_eq!((list.len(), list[0].chord), (1, chord(want)));
        }
    }
}
