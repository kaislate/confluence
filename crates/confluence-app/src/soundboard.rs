//! The soundboard window: a grid of clip pads, and the pad editor with its
//! waveform, trim, fades, play mode, routing and MIDI learn.
//!
//! Pads live in the engine (`State::soundboard`); this module only draws them
//! and says what the user asked for, as [`Edit`]s the command worker sends.

use std::collections::HashMap;

use confluence_api::{MidiControl, PlayMode, SoundPad, State, MAX_SOUND_CATEGORY, MAX_SOUND_NAME, SOUNDBOARD_CHANNELS};
use eframe::egui::{
    self, Align2, Color32, ComboBox, DragValue, Key, Pos2, Rect, RichText, Sense, Stroke, TextEdit, TextureHandle,
    Vec2, WidgetInfo, WidgetType,
};

use crate::commands::Edit;
use crate::file_dialog::{Ask, FileDialog};
use crate::gear::icons::{self, Icon};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::paint::{self, mix};
use crate::gear::skins::{self, palette_color, GearSkin, DEVICE_PALETTE};
use crate::gear::{desk, motion};

/// The longest name an editor accepts, in characters.
pub const NAME_LIMIT: usize = MAX_SOUND_NAME;

/// The window's own state: which pad is open in the editor and its draft.
#[derive(Default)]
pub struct SoundboardUi {
    pub open: bool,
    pub selected: Option<u32>,
    /// The category filter (`None`: all).
    pub category: Option<String>,
    /// Free-text filter over names and categories.
    pub filter: String,
    /// The system file dialog, while one is open.
    dialog: FileDialog,
    /// The pad being edited, as the user has changed it (sent as one edit).
    draft: Option<SoundPad>,
    /// The engine state the draft was last brought in line with: a field the
    /// user has not touched since follows the engine (a MIDI learn, another
    /// client), one they have keeps their value.
    base: Option<SoundPad>,
    /// Loaded pad images, by path (`None`: it did not load).
    textures: HashMap<String, Option<TextureHandle>>,
}

impl SoundboardUi {
    /// Opens `pad` in the editor.
    pub fn select(&mut self, pad: &SoundPad) {
        self.selected = Some(pad.id);
        self.draft = Some(pad.clone());
        self.base = Some(pad.clone());
    }

    /// The draft being edited, if any.
    pub fn draft(&self) -> Option<&SoundPad> {
        self.draft.as_ref()
    }
}

/// The key a shortcut names (`"1"`, `"Q"`, `"F5"`, `"Space"`), if it names one.
pub fn shortcut_key(name: &str) -> Option<Key> {
    let n = name.trim();
    Key::from_name(n).or(match n {
        "Esc" => Some(Key::Escape),
        "Return" => Some(Key::Enter),
        "Del" => Some(Key::Delete),
        _ => None,
    })
}

/// The name a key is saved under (round-trips through [`shortcut_key`]).
pub fn key_name(key: Key) -> String {
    key.name().to_string()
}

/// Every category in use, sorted, without repeats.
pub fn categories(pads: &[SoundPad]) -> Vec<String> {
    let mut out: Vec<String> = pads.iter().map(|p| p.category.clone()).filter(|c| !c.is_empty()).collect();
    out.sort();
    out.dedup();
    out
}

/// The pads the grid shows: the category and text filters applied.
pub fn shown<'a>(pads: &'a [SoundPad], category: Option<&str>, filter: &str) -> Vec<&'a SoundPad> {
    let f = filter.trim().to_lowercase();
    pads.iter()
        .filter(|p| category.is_none_or(|c| p.category == c))
        .filter(|p| f.is_empty() || p.name.to_lowercase().contains(&f) || p.category.to_lowercase().contains(&f))
        .collect()
}

/// What a routing target says: the pair and the matrix inputs it feeds.
pub fn target_label(pair: u32, first_input: Option<u32>) -> String {
    match first_input {
        Some(first) => format!("Pair {} (inputs {}-{})", pair + 1, first + pair * 2 + 1, first + pair * 2 + 2),
        None => format!("Pair {}", pair + 1),
    }
}

/// The stereo pair a routing target means, clamped to the soundboard's.
pub fn clamped_pair(pair: u32) -> u32 {
    pair.min(SOUNDBOARD_CHANNELS / 2 - 1)
}

/// The source frame under `x` on a waveform `width` wide for a clip of
/// `frames`.
pub fn frame_at(x: f32, width: f32, frames: u64) -> u64 {
    if width <= 0.0 || frames == 0 {
        return 0;
    }
    (((x / width).clamp(0.0, 1.0) as f64) * frames as f64).round() as u64
}

/// The x of source frame `frame` on a waveform `width` wide.
pub fn x_of_frame(frame: u64, width: f32, frames: u64) -> f32 {
    if frames == 0 {
        return 0.0;
    }
    ((frame.min(frames) as f64 / frames as f64) as f32) * width
}

/// A colour for a pad: its own, or one from the device palette by id.
fn pad_color(pad: &SoundPad) -> Color32 {
    pad.color.map(|[r, g, b]| Color32::from_rgb(r, g, b)).unwrap_or_else(|| palette_color(&DEVICE_PALETTE, pad.id))
}

fn rgb(c: Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

/// Brings a draft in line with the engine for every field the user has not
/// changed since `base`: a MIDI learn (or another client's edit) is not
/// undone by the next widget change, which sends the whole draft.
fn resync(draft: &mut SoundPad, base: &mut SoundPad, now: &SoundPad) {
    fn follow<T: Clone + PartialEq>(draft: &mut T, base: &T, now: &T) {
        if draft == base {
            *draft = now.clone();
        }
    }
    follow(&mut draft.name, &base.name, &now.name);
    follow(&mut draft.path, &base.path, &now.path);
    follow(&mut draft.emoji, &base.emoji, &now.emoji);
    follow(&mut draft.image, &base.image, &now.image);
    follow(&mut draft.category, &base.category, &now.category);
    follow(&mut draft.color, &base.color, &now.color);
    follow(&mut draft.gain_db, &base.gain_db, &now.gain_db);
    follow(&mut draft.pan, &base.pan, &now.pan);
    follow(&mut draft.fade_in_ms, &base.fade_in_ms, &now.fade_in_ms);
    follow(&mut draft.fade_out_ms, &base.fade_out_ms, &now.fade_out_ms);
    follow(&mut draft.start_frame, &base.start_frame, &now.start_frame);
    follow(&mut draft.end_frame, &base.end_frame, &now.end_frame);
    follow(&mut draft.mode, &base.mode, &now.mode);
    follow(&mut draft.channel, &base.channel, &now.channel);
    follow(&mut draft.shortcut, &base.shortcut, &now.shortcut);
    follow(&mut draft.midi, &base.midi, &now.midi);
    follow(&mut draft.send_bus, &base.send_bus, &now.send_bus);
    follow(&mut draft.send_db, &base.send_db, &now.send_db);
    follow(&mut draft.speed, &base.speed, &now.speed);
    follow(&mut draft.duck, &base.duck, &now.duck);
    // The clip's shape is the engine's alone: never sent back from the draft.
    draft.frames = now.frames;
    if draft.peaks != now.peaks {
        draft.peaks = now.peaks.clone();
    }
    *base = now.clone();
}

/// Draws the soundboard window's contents; returns what the user asked for.
/// Wide, the pads stand left of the editor; narrow, above it. Each side
/// scrolls by itself, so nothing falls off the window's end.
pub fn show(ui: &mut egui::Ui, state: &State, sb: &mut SoundboardUi, skin: &GearSkin, editable: bool) -> Vec<Edit> {
    let mut edits = Vec::new();
    let board = &state.soundboard;
    // A selected pad that is gone closes the editor.
    if sb.selected.is_some_and(|id| !board.pads.iter().any(|p| p.id == id)) {
        sb.selected = None;
        sb.draft = None;
    }
    if let Some(id) = sb.selected {
        if sb.draft.as_ref().is_none_or(|d| d.id != id) {
            if let Some(p) = board.pads.iter().find(|p| p.id == id) {
                sb.select(p);
            }
        }
    }
    // Fields the user has not touched follow the engine (a learned MIDI
    // control is not erased by the next edit of another field).
    if let (Some(draft), Some(base), Some(now)) =
        (sb.draft.as_mut(), sb.base.as_mut(), sb.selected.and_then(|id| board.pads.iter().find(|p| p.id == id)))
    {
        resync(draft, base, now);
    }

    // A file dropped on the window becomes a pad.
    if editable {
        let dropped: Vec<std::path::PathBuf> =
            ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        edits.extend(dropped.iter().map(|p| load_edit(p)));
    }
    // Files chosen in the system's own dialog.
    match sb.dialog.take_files() {
        Some((Ask::Clips, files)) => edits.extend(files.iter().map(|p| load_edit(p))),
        Some((Ask::Image, files)) => {
            if let (Some(d), Some(f)) = (sb.draft.as_mut(), files.first()) {
                d.image = Some(f.to_string_lossy().into_owned());
                edits.push(Edit::EditSoundPad { pad: Box::new(d.clone()) });
                sb.base = Some(d.clone());
            }
        }
        Some((Ask::Folder, _)) | None => {}
    }

    let (w, h) = (ui.available_width(), ui.available_height().max(220.0));
    let editing = sb.draft.is_some();
    if editing && w >= 660.0 {
        let editor_w = 380.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        let spacing = ui.spacing().item_spacing;
        ui.horizontal_top(|ui| {
            // The two columns and the gap are exactly as wide as the window:
            // a point more and it would grow every frame.
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(Vec2::new(w - editor_w - 16.0, h), column, |ui| {
                ui.spacing_mut().item_spacing = spacing;
                ui.set_max_width(w - editor_w - 16.0);
                pads(ui, state, sb, skin, editable, h, &mut edits);
            });
            ui.add_space(16.0);
            ui.allocate_ui_with_layout(Vec2::new(editor_w, h), column, |ui| {
                ui.spacing_mut().item_spacing = spacing;
                scroll(ui, "sound-editor", h, |ui| editor(ui, state, sb, skin, editable, &mut edits));
            });
        });
    } else {
        pads(ui, state, sb, skin, editable, if editing { 190.0 } else { h }, &mut edits);
        if editing {
            ui.separator();
            let left = ui.available_height().max(140.0);
            scroll(ui, "sound-editor", left, |ui| editor(ui, state, sb, skin, editable, &mut edits));
        }
    }
    edits
}

fn scroll(ui: &mut egui::Ui, id: &str, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical().id_salt(id).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        // Clear of the scroll bar.
        ui.set_max_width(ui.available_width() - 12.0);
        add(ui);
    });
}

/// The edit that loads the clip at `path` as a pad named after the file.
fn load_edit(path: &std::path::Path) -> Edit {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Clip").to_string();
    Edit::LoadSoundClip { pad: Box::new(SoundPad::new(name, path.to_string_lossy())) }
}

/// A pad: rubber over a lamp of its colour, dim at rest and full while it
/// plays, ringed while it is the one being edited.
fn pad_key(ui: &mut egui::Ui, pad: &SoundPad, playing: bool, selected: bool, s: &GearSkin) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(116.0, 72.0), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let p = ui.painter();
    let c = pad_color(pad);
    let on = motion::spring(ui.ctx(), resp.id.with("on"), if playing { 1.0 } else { 0.0 }, motion::SETTLE);
    let on = on.clamp(0.0, 1.0);
    let paint::Touch { hover, press } = paint::touch(ui.ctx(), &resp);
    let r = r.shrink(5.0).translate(Vec2::new(0.0, 2.5 * press - 2.0 * hover));
    let k = 0.16 + 0.30 * hover + 0.75 * on;
    // Dark enough at rest for white lettering on any colour.
    let face = mix(mix(c, Color32::BLACK, 0.55), c, 0.35 * on.max(0.6 * hover));
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.recess(r.expand(3.0), 13.0, 3.5, Material::coat(skins::shift(s.ground, -0.45)));
        b.glow(r, 10.0, 18.0, c, 0.12 + 0.35 * hover + 0.6 * on);
        let up = 1.0 + 0.6 * hover - 0.7 * press;
        b.shadow(r, 10.0, 7.0 * up, Vec2::new(2.0, 4.0) * up, 0.8);
        b.lamp(
            r,
            10.0,
            7.0,
            6.0 * (1.0 - 0.7 * press),
            Material { rough: 0.6, ..Material::plastic(face) },
            c,
            k * 0.5,
            1.0,
        );
        // Glass over the lamp, its edge in the pad's colour.
        b.pane(r, 10.0, c, 0.10, c, 0.45 + 0.5 * hover.max(on), hover);
        b.paint(p);
        lit::light(ui.ctx(), r.center(), 30.0, c, 0.20 + 0.35 * hover + 0.7 * on, 170.0);
    } else {
        p.rect_filled(r, 10.0, face);
    }
    if selected || resp.has_focus() {
        p.rect_stroke(r.expand(1.5), 11.5, Stroke::new(2.0, s.accent), egui::StrokeKind::Outside);
    }
    let name = paint::font(ui.ctx(), "label-bold", 12.5);
    let ink = Color32::WHITE;
    if pad.emoji.is_empty() {
        let icon = Rect::from_center_size(r.center() - Vec2::new(0.0, 9.0), Vec2::splat(17.0));
        icons::draw(p, icon, if playing { Icon::Speaker } else { Icon::Play }, paint::alpha(ink, 0.6 + 0.4 * on));
    } else {
        let f = egui::FontId::proportional(22.0);
        p.text(r.center() - Vec2::new(0.0, 10.0), Align2::CENTER_CENTER, &pad.emoji, f, ink);
    }
    let at = Pos2::new(r.center().x, r.bottom() - 14.0);
    paint::truncated(p, at, Align2::CENTER_CENTER, &pad.name, name, ink, r.width() - 14.0);
    resp
}

/// The filters, the pads, and the way to add one, in `height`.
fn pads(
    ui: &mut egui::Ui,
    state: &State,
    sb: &mut SoundboardUi,
    skin: &GearSkin,
    editable: bool,
    height: f32,
    edits: &mut Vec<Edit>,
) {
    let board = &state.soundboard;
    let top = ui.cursor().top();
    ui.horizontal_wrapped(|ui| {
        let add = ui.add_enabled_ui(editable && !sb.dialog.is_open(), |ui| {
            crate::gear::paint::pill_labeled(ui, "Add sounds", "Add sounds", skin)
        });
        if add.inner.clicked() {
            sb.dialog.open(Ask::Clips, ui.ctx());
        }
        desk::text(
            ui,
            TextEdit::singleline(&mut sb.filter).margin(desk::FIELD).hint_text("Filter").desired_width(110.0),
        );
        let cats = categories(&board.pads);
        if !cats.is_empty() {
            if desk::choice(ui, sb.category.is_none(), "All").clicked() {
                sb.category = None;
            }
            for c in cats {
                let on = sb.category.as_deref() == Some(c.as_str());
                if desk::choice(ui, on, &c).clicked() {
                    sb.category = if on { None } else { Some(c) };
                }
            }
        }
        if !board.playing.is_empty() {
            ui.label(RichText::new(format!("{} playing", board.playing.len())).weak());
            if editable && ui.add(crate::gear::desk::key("Stop all")).clicked() {
                edits.push(Edit::StopAllClips);
            }
        }
    });
    ui.add_space(6.0);
    let left = (height - (ui.cursor().top() - top) - 22.0).max(80.0);
    egui::ScrollArea::vertical().id_salt("sound-pads").max_height(left).auto_shrink([false, false]).show(ui, |ui| {
        let list = shown(&board.pads, sb.category.as_deref(), &sb.filter);
        if board.pads.is_empty() {
            ui.label("No sounds yet.");
            ui.label(RichText::new("Add sounds, or drop audio files on this window.").weak());
        } else if list.is_empty() {
            ui.label(RichText::new("No sound matches the filter.").weak());
        }
        ui.horizontal_wrapped(|ui| {
            for pad in list {
                let playing = board.playing.contains(&pad.id);
                let r = pad_key(ui, pad, playing, sb.selected == Some(pad.id), skin);
                r.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::Button,
                        editable,
                        sb.selected == Some(pad.id),
                        format!("Pad {}", pad.name),
                    )
                });
                if r.clicked() {
                    sb.select(pad);
                }
                if editable && r.double_clicked() {
                    edits.push(Edit::PlaySoundClip { id: pad.id });
                }
            }
        });
    });
    if !board.pads.is_empty() {
        ui.label(RichText::new("Double-click plays. Click edits.").weak().small());
    }
}

/// The selected pad's editor: what it sounds like first, then the rest.
fn editor(
    ui: &mut egui::Ui,
    state: &State,
    sb: &mut SoundboardUi,
    skin: &GearSkin,
    editable: bool,
    edits: &mut Vec<Edit>,
) {
    let board = &state.soundboard;
    let preview: Option<TextureHandle> =
        sb.draft.as_ref().and_then(|d| d.image.clone()).and_then(|p| texture(ui.ctx(), &mut sb.textures, &p));
    let Some(draft) = sb.draft.as_mut() else { return };
    let dialog = &mut sb.dialog;
    let mut changed = false;
    let rate = state.status.sample_rate;
    let first_input = state.slots.iter().find(|s| s.device == "soundboard").map(|s| s.first_input);
    let buses: Vec<(u32, String)> =
        state.slots.iter().filter(|s| s.is_bus()).map(|s| (s.first_output, s.name.clone())).collect();

    let mut removed = false;
    ui.horizontal(|ui| {
        ui.heading(draft.name.as_str());
        let play = ui.add_enabled(editable, desk::key(if board.playing.contains(&draft.id) { "Stop" } else { "Play" }));
        play.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Play pad"));
        if play.clicked() {
            if board.playing.contains(&draft.id) {
                edits.push(Edit::StopSoundClip { id: draft.id });
            } else {
                edits.push(Edit::PlaySoundClip { id: draft.id });
            }
        }
        let remove = ui.add_enabled(editable, desk::key("Remove"));
        remove.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Remove pad"));
        if remove.clicked() {
            edits.push(Edit::RemoveSoundClip { id: draft.id });
            removed = true;
        }
    });
    ui.add_enabled_ui(editable, |ui| {
        if let Some((start, end)) = waveform(ui, draft, rate, skin) {
            if start != draft.start_frame || end != draft.end_frame {
                draft.start_frame = start;
                draft.end_frame = end;
                changed = true;
            }
        }
        ui.horizontal_wrapped(|ui| {
            let end = draft.end_frame.map_or(draft.frames, |e| e.min(draft.frames));
            ui.label(
                RichText::new(format!(
                    "Plays {} to {} of {}",
                    seconds(draft.start_frame, rate),
                    seconds(end, rate),
                    seconds(draft.frames, rate)
                ))
                .weak(),
            );
            let trimmed = draft.start_frame > 0 || draft.end_frame.is_some();
            if trimmed && ui.add(crate::gear::desk::key("Reset")).on_hover_text("Play the whole clip").clicked() {
                draft.start_frame = 0;
                draft.end_frame = None;
                changed = true;
            }
        });
        egui::Grid::new("pad-fields").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Gain");
            changed |= desk::drag(ui, DragValue::new(&mut draft.gain_db).range(-60.0..=24.0).suffix(" dB")).changed();
            ui.end_row();
            ui.label("Pan");
            changed |= desk::drag(ui, DragValue::new(&mut draft.pan).range(-1.0..=1.0).speed(0.01)).changed();
            ui.end_row();
            ui.label("Fade in");
            changed |= desk::drag(ui, DragValue::new(&mut draft.fade_in_ms).range(0..=10_000).suffix(" ms")).changed();
            ui.end_row();
            ui.label("Fade out");
            changed |= desk::drag(ui, DragValue::new(&mut draft.fade_out_ms).range(0..=10_000).suffix(" ms")).changed();
            ui.end_row();
            ui.label("Speed");
            changed |= desk::drag(ui, DragValue::new(&mut draft.speed).range(0.5..=2.0).speed(0.01)).changed();
            ui.end_row();
            ui.label("Mode");
            desk::combo(ui, |ui| {
                ComboBox::from_id_salt("pad-mode")
                    .selected_text(draft.mode.label())
                    .show_ui(ui, |ui| {
                        for m in PlayMode::ALL {
                            changed |= ui.selectable_value(&mut draft.mode, m, m.label()).changed();
                        }
                    })
                    .response
            });
            ui.end_row();
            ui.label("Routing");
            desk::combo(ui, |ui| {
                ComboBox::from_id_salt("pad-target")
                    .selected_text(target_label(draft.channel, first_input))
                    .show_ui(ui, |ui| {
                        for pair in 0..SOUNDBOARD_CHANNELS / 2 {
                            changed |= ui
                                .selectable_value(&mut draft.channel, pair, target_label(pair, first_input))
                                .changed();
                        }
                    })
                    .response
            });
            ui.end_row();
            ui.label("Send to bus");
            desk::combo(ui, |ui| {
                ComboBox::from_id_salt("pad-send")
                    .selected_text(match draft.send_bus {
                        Some(at) => buses
                            .iter()
                            .find(|(b, _)| *b == at)
                            .map(|(_, n)| n.clone())
                            .unwrap_or_else(|| "a bus that is gone".into()),
                        None => "None".into(),
                    })
                    .show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut draft.send_bus, None, "None").changed();
                        for (at, name) in &buses {
                            changed |= ui.selectable_value(&mut draft.send_bus, Some(*at), name).changed();
                        }
                    })
                    .response
            });
            ui.end_row();
            ui.label("Send level");
            changed |= desk::drag(ui, DragValue::new(&mut draft.send_db).range(-60.0..=24.0).suffix(" dB")).changed();
            ui.end_row();
            ui.label("Shortcut");
            let mut sc = draft.shortcut.clone().unwrap_or_default();
            if desk::text(ui, TextEdit::singleline(&mut sc).margin(desk::FIELD).desired_width(64.0).hint_text("key"))
                .changed()
            {
                draft.shortcut = (!sc.trim().is_empty()).then(|| sc.trim().to_string());
                changed = true;
            }
            ui.end_row();
            ui.label("MIDI");
            ui.horizontal(|ui| {
                ui.label(
                    draft
                        .midi
                        .as_ref()
                        .map_or("none".to_string(), |m| format!("CC {} ch {} {}", m.cc, m.channel, m.device)),
                );
                if ui.add(crate::gear::desk::key("Learn")).clicked() {
                    edits.push(Edit::LearnSoundMidi { id: draft.id });
                }
                if draft.midi.is_some() && ui.add(crate::gear::desk::key("Clear")).clicked() {
                    draft.midi = None;
                    changed = true;
                }
            });
            ui.end_row();
            ui.label("Name");
            changed |= desk::text(ui, TextEdit::singleline(&mut draft.name).margin(desk::FIELD).char_limit(NAME_LIMIT))
                .changed();
            ui.end_row();
            ui.label("Category");
            changed |= ui
                .add(TextEdit::singleline(&mut draft.category).margin(desk::FIELD).char_limit(MAX_SOUND_CATEGORY))
                .changed();
            ui.end_row();
            ui.label("Emoji");
            changed |= desk::text(ui, TextEdit::singleline(&mut draft.emoji).margin(desk::FIELD).desired_width(48.0))
                .changed();
            ui.end_row();
            ui.label("Image");
            ui.horizontal(|ui| {
                if ui.add_enabled(!dialog.is_open(), egui::Button::new("Choose image")).clicked() {
                    dialog.open(Ask::Image, ui.ctx());
                }
                if draft.image.as_deref().is_some_and(|p| !p.is_empty())
                    && ui.add(crate::gear::desk::key("Clear image")).clicked()
                {
                    draft.image = None;
                    changed = true;
                }
            });
            ui.end_row();
        });
        // An image, if it loads, beside the emoji it replaces.
        if let Some(tex) = preview {
            ui.add(egui::Image::new(&tex).max_size(Vec2::new(160.0, 120.0)));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Colour");
            for c in DEVICE_PALETTE.iter() {
                let on = draft.color == Some(rgb(*c));
                if ui.add(egui::Button::new(if on { "●" } else { "○" }).fill(*c)).clicked() {
                    draft.color = Some(rgb(*c));
                    changed = true;
                }
            }
            if ui.add(crate::gear::desk::key("None")).clicked() {
                draft.color = None;
                changed = true;
            }
        });

        ui.separator();
        changed |=
            desk::check(ui, &mut draft.duck, "Duck").on_hover_text("Turn other audio down while this plays").changed();
        let mut duck = board.ducking;
        ducking(ui, state, &mut duck);
        if duck != board.ducking {
            edits.push(Edit::SetDucking { ducking: duck });
        }
    });
    if changed {
        edits.push(Edit::EditSoundPad { pad: Box::new(draft.clone()) });
        // What was sent is the new baseline: later engine changes to these
        // fields are the user's own edit coming back, not someone else's.
        if let Some(base) = sb.base.as_mut() {
            *base = draft.clone();
        }
    }
    if removed {
        sb.selected = None;
        sb.draft = None;
        sb.base = None;
    }
}

/// What ducking pads turn down, and by how much (one setting for every pad).
fn ducking(ui: &mut egui::Ui, state: &State, duck: &mut confluence_api::DuckSettings) {
    desk::check(ui, &mut duck.enabled, "Ducking on").on_hover_text("For every pad that ducks");
    egui::Grid::new("duck-fields").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Turns down");
        let targets: Vec<(&str, u32, u32)> = state
            .slots
            .iter()
            .filter(|s| s.inputs > 0 && s.device != "soundboard")
            .map(|s| (s.name.as_str(), s.first_input, s.inputs))
            .collect();
        let now = targets.iter().find(|(_, first, n)| (*first, *n) == (duck.first_input, duck.channels));
        let text = match now {
            Some((name, ..)) => name.to_string(),
            None => format!("Inputs {} to {}", duck.first_input + 1, duck.first_input + duck.channels),
        };
        desk::combo(ui, |ui| {
            ComboBox::from_id_salt("duck-target")
                .width(180.0)
                .truncate()
                .selected_text(text)
                .show_ui(ui, |ui| {
                    for (name, first, n) in targets {
                        if desk::choice(ui, (first, n) == (duck.first_input, duck.channels), name).clicked() {
                            (duck.first_input, duck.channels) = (first, n);
                        }
                    }
                })
                .response
        });
        ui.end_row();
        ui.label("Depth");
        desk::drag(ui, DragValue::new(&mut duck.depth_db).range(-60.0..=0.0).suffix(" dB"));
        ui.end_row();
        ui.label("Attack");
        desk::drag(ui, DragValue::new(&mut duck.attack_ms).range(0..=5_000).suffix(" ms"));
        ui.end_row();
        ui.label("Release");
        desk::drag(ui, DragValue::new(&mut duck.release_ms).range(0..=5_000).suffix(" ms"));
        ui.end_row();
    });
}

/// `frames` at `rate`, as a person reads it: `1.25 s`.
pub fn seconds(frames: u64, rate: f64) -> String {
    format!("{:.2} s", frames as f64 / rate.max(1.0))
}

/// Where a clip's fades end and begin on a waveform `width` wide: (the fade
/// in's end, the fade out's start), inside the trimmed part. Fades that meet
/// share the part between them.
pub fn fade_marks(pad: &SoundPad, rate: f64, width: f32) -> (f32, f32) {
    let frames = pad.frames.max(1);
    let start = pad.start_frame.min(frames);
    let end = pad.end_frame.unwrap_or(frames).clamp(start, frames);
    let length = |ms: u32| (ms as f64 * rate.max(1.0) / 1000.0 * pad.speed.max(0.01) as f64) as u64;
    let (fade_in, fade_out) = (length(pad.fade_in_ms), length(pad.fade_out_ms));
    let a = x_of_frame((start + fade_in).min(end), width, frames);
    let b = x_of_frame(end.saturating_sub(fade_out).max(start), width, frames);
    (a, b)
}

/// The pad's waveform with its trim and fades; returns new (start, end) when a
/// handle is dragged.
fn waveform(ui: &mut egui::Ui, pad: &SoundPad, rate: f64, skin: &GearSkin) -> Option<(u64, Option<u64>)> {
    let width = ui.available_width().clamp(120.0, 720.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 76.0), Sense::click_and_drag());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, "Clip waveform"));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, skin.bed);
    let w = rect.width();
    let mid = rect.center().y;
    if pad.peaks.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "no clip loaded",
            egui::FontId::proportional(11.0),
            skin.ink,
        );
        return None;
    }
    let frames = pad.frames.max(1);
    let start_x = x_of_frame(pad.start_frame, w, frames);
    let end_x = x_of_frame(pad.end_frame.unwrap_or(frames), w, frames);
    let (in_x, out_x) = fade_marks(pad, rate, w);
    for (k, p) in pad.peaks.iter().enumerate() {
        let x = (k as f32 + 0.5) / pad.peaks.len() as f32 * w;
        // Drawn as it will sound: shaped by the fades, dim where it is cut.
        let kept = x >= start_x && x <= end_x;
        let up = if in_x > start_x { ((x - start_x) / (in_x - start_x)).clamp(0.0, 1.0) } else { 1.0 };
        let down = if end_x > out_x { ((end_x - x) / (end_x - out_x)).clamp(0.0, 1.0) } else { 1.0 };
        let full = (*p as f32 / 255.0) * (rect.height() / 2.0 - 4.0);
        let bar = |h: f32, c: Color32| {
            let x = rect.left() + x;
            painter.line_segment([egui::pos2(x, mid - h), egui::pos2(x, mid + h)], Stroke::new(1.0, c));
        };
        bar(full, skin.accent.gamma_multiply(0.28));
        if kept {
            bar(full * up.min(down), skin.accent);
        }
    }
    let at = |x: f32, y: f32| egui::pos2(rect.left() + x, y);
    let line = Stroke::new(1.5, skin.text(skin.ground_ink, 0.7));
    if in_x > start_x {
        painter.line_segment([at(start_x, rect.bottom()), at(in_x, rect.top())], line);
    }
    if end_x > out_x {
        painter.line_segment([at(out_x, rect.top()), at(end_x, rect.bottom())], line);
    }
    // The trim handles: a line with a grip.
    for x in [start_x.max(1.0), end_x.min(w - 1.0)] {
        painter.line_segment([at(x, rect.top()), at(x, rect.bottom())], Stroke::new(2.0, skin.accent));
        painter.rect_filled(egui::Rect::from_center_size(at(x, mid), Vec2::new(6.0, 18.0)), 3.0, skin.accent);
    }
    let resp = resp.on_hover_text("Drag the ends to trim");
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if !resp.dragged() {
        return None;
    }
    let x = resp.interact_pointer_pos()?.x - rect.left();
    let frame = frame_at(x, w, frames);
    // The handle taken at the press keeps following, even past the other one.
    let id = resp.id.with("handle");
    let start_handle = if resp.drag_started() {
        let near_start = (x - start_x).abs() <= (x - end_x).abs();
        ui.data_mut(|d| d.insert_temp(id, near_start));
        near_start
    } else {
        ui.data(|d| d.get_temp(id)).unwrap_or(true)
    };
    if start_handle {
        Some((frame.min(pad.end_frame.unwrap_or(frames).saturating_sub(1)), pad.end_frame))
    } else {
        let end = frame.max(pad.start_frame + 1);
        // Dragged to the very end, the clip is no longer cut there.
        Some((pad.start_frame, (end < frames).then_some(end)))
    }
}

/// A pad image as a texture, loaded once per path.
fn texture(
    ctx: &egui::Context,
    cache: &mut HashMap<String, Option<TextureHandle>>,
    path: &str,
) -> Option<TextureHandle> {
    if let Some(hit) = cache.get(path) {
        return hit.clone();
    }
    let loaded = std::fs::read(path).ok().and_then(|bytes| image::load_from_memory(&bytes).ok()).map(|img| {
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        ctx.load_texture(path.to_string(), pixels, egui::TextureOptions::LINEAR)
    });
    cache.insert(path.to_string(), loaded.clone());
    loaded
}

/// A control's name for a list: `CC 7 · ch 1 · nanoKONTROL2`.
pub fn control_label(m: &MidiControl) -> String {
    format!("CC {} · ch {} · {}", m.cc, m.channel, m.device)
}

/// The play mode after clicking a pad again (what the button's word means).
pub fn click_mode(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::OneShot => "Play",
        PlayMode::PlayStop => "Play/Stop",
        PlayMode::Restart => "Restart",
        PlayMode::Overlap => "Overlap",
        PlayMode::Loop => "Loop",
        PlayMode::Queue => "Queue",
    }
}

/// A short line for a pad in a list.
pub fn pad_line(p: &SoundPad) -> String {
    let trimmed = p.end_frame.is_some() || p.start_frame > 0;
    format!(
        "{}{} · {}{}",
        if p.emoji.is_empty() { String::new() } else { format!("{} ", p.emoji) },
        p.name,
        p.mode.label(),
        if trimmed { " · trimmed" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(id: u32, name: &str, cat: &str) -> SoundPad {
        SoundPad { id, name: name.into(), category: cat.into(), frames: 100, ..SoundPad::new(name, "x.wav") }
    }

    #[test]
    fn shortcuts_name_keys_and_come_back() {
        for (name, key) in
            [("1", Key::Num1), ("Q", Key::Q), ("F5", Key::F5), ("Space", Key::Space), ("Esc", Key::Escape)]
        {
            assert_eq!(shortcut_key(name), Some(key), "{name}");
            assert_eq!(shortcut_key(&key_name(key)), Some(key));
        }
        assert_eq!(shortcut_key("nope"), None);
        assert_eq!(shortcut_key(" "), None);
    }

    #[test]
    fn categories_are_unique_and_sorted() {
        let pads = [pad(1, "a", "Funnies"), pad(2, "b", ""), pad(3, "c", "Funnies"), pad(4, "d", "Music")];
        assert_eq!(categories(&pads), ["Funnies", "Music"]);
        assert!(categories(&[]).is_empty());
    }

    #[test]
    fn filters_pick_by_category_and_text() {
        let pads = [pad(1, "Air horn", "Funnies"), pad(2, "Kick", "Drums"), pad(3, "Snare", "Drums")];
        let all = shown(&pads, None, "");
        assert_eq!(all.len(), 3);
        let drums = shown(&pads, Some("Drums"), "");
        assert_eq!(drums.iter().map(|p| p.id).collect::<Vec<_>>(), [2, 3]);
        let text = shown(&pads, None, "AIR");
        assert_eq!(text.iter().map(|p| p.id).collect::<Vec<_>>(), [1]);
        assert!(shown(&pads, Some("Funnies"), "kick").is_empty());
    }

    #[test]
    fn targets_name_the_matrix_inputs() {
        assert_eq!(target_label(0, Some(16)), "Pair 1 (inputs 17-18)");
        assert_eq!(target_label(3, Some(16)), "Pair 4 (inputs 23-24)");
        assert_eq!(target_label(1, None), "Pair 2");
        assert_eq!(clamped_pair(99), SOUNDBOARD_CHANNELS / 2 - 1);
        assert_eq!(clamped_pair(2), 2);
    }

    #[test]
    fn fades_are_drawn_inside_the_trim_at_their_real_length() {
        let mut p = pad(1, "Horn", "");
        (p.frames, p.speed) = (96_000, 1.0);
        (p.start_frame, p.end_frame) = (24_000, Some(72_000));
        (p.fade_in_ms, p.fade_out_ms) = (250, 500);
        // A 2 s clip across 200 points at 48 kHz: 1 point is 10 ms.
        let (a, b) = fade_marks(&p, 48_000.0, 200.0);
        assert!((a - 75.0).abs() < 0.01 && (b - 100.0).abs() < 0.01, "{a} {b}");
        // The engine's rate counts, and no fade leaves the kept part.
        assert!((fade_marks(&p, 96_000.0, 200.0).0 - 100.0).abs() < 0.01);
        (p.fade_in_ms, p.fade_out_ms) = (10_000, 10_000);
        assert_eq!(fade_marks(&p, 48_000.0, 200.0), (150.0, 50.0));
    }

    #[test]
    fn the_waveform_maps_both_ways() {
        assert_eq!(frame_at(0.0, 100.0, 1000), 0);
        assert_eq!(frame_at(50.0, 100.0, 1000), 500);
        assert_eq!(frame_at(100.0, 100.0, 1000), 1000);
        assert_eq!(frame_at(200.0, 100.0, 1000), 1000, "clamped");
        assert_eq!(frame_at(50.0, 0.0, 1000), 0);
        assert_eq!(x_of_frame(500, 100.0, 1000), 50.0);
        assert_eq!(x_of_frame(0, 100.0, 0), 0.0);
        assert_eq!(x_of_frame(2000, 100.0, 1000), 100.0, "clamped");
    }

    #[test]
    fn a_draft_round_trips_and_lines_read() {
        let mut ui = SoundboardUi::default();
        let p = pad(7, "Horn", "Funnies");
        ui.select(&p);
        assert_eq!(ui.draft(), Some(&p));
        assert!(pad_line(&p).contains("Horn"));
        assert_eq!(click_mode(PlayMode::Queue), "Queue");
        assert_eq!(control_label(&MidiControl { device: "Pad".into(), channel: 2, cc: 7 }), "CC 7 · ch 2 · Pad");
    }

    #[test]
    fn an_untouched_field_follows_the_engine_but_an_edited_one_does_not() {
        let mut ui = SoundboardUi::default();
        let p = pad(7, "Horn", "Funnies");
        ui.select(&p);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 36 };
        // The engine learned a MIDI control while the user turns the pan.
        let mut now = p.clone();
        now.midi = Some(control.clone());
        let draft = ui.draft.as_mut().unwrap();
        draft.pan = 0.5;
        resync(draft, ui.base.as_mut().unwrap(), &now);
        assert_eq!(draft.midi, Some(control.clone()), "the learned control is not erased");
        assert_eq!(draft.pan, 0.5, "the user's edit stays");
        // That edit landed; another client now moves the pan: it follows.
        now.pan = 0.5;
        resync(ui.draft.as_mut().unwrap(), ui.base.as_mut().unwrap(), &now);
        now.pan = -0.25;
        resync(ui.draft.as_mut().unwrap(), ui.base.as_mut().unwrap(), &now);
        assert_eq!(ui.draft().unwrap().pan, -0.25);
        assert_eq!(ui.draft().unwrap().midi, Some(control));
    }
}
