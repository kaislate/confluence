//! The soundboard window: a grid of clip pads, and the pad editor with its
//! waveform, trim, fades, play mode, routing and MIDI learn.
//!
//! Pads live in the engine (`State::soundboard`); this module only draws them
//! and says what the user asked for, as [`Edit`]s the command worker sends.

use std::collections::HashMap;

use confluence_api::{MidiControl, PlayMode, SoundPad, State, MAX_SOUND_CATEGORY, MAX_SOUND_NAME, SOUNDBOARD_CHANNELS};
use eframe::egui::{
    self, Align2, Color32, ComboBox, DragValue, Key, RichText, Sense, Stroke, TextEdit, TextureHandle, Vec2,
    WidgetInfo, WidgetType,
};

use crate::commands::Edit;
use crate::gear::skins::{palette_color, GearSkin, DEVICE_PALETTE};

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
    /// A clip path typed or picked for loading.
    pub path: String,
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
        for path in dropped {
            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Clip").to_string();
            edits.push(Edit::LoadSoundClip { pad: Box::new(SoundPad::new(name, path.to_string_lossy())) });
        }
    }

    ui.horizontal_wrapped(|ui| {
        ui.add(TextEdit::singleline(&mut sb.filter).hint_text("Filter").desired_width(120.0));
        let cats = categories(&board.pads);
        if ui.selectable_label(sb.category.is_none(), "All").clicked() {
            sb.category = None;
        }
        for c in cats {
            let on = sb.category.as_deref() == Some(c.as_str());
            if ui.selectable_label(on, &c).clicked() {
                sb.category = if on { None } else { Some(c) };
            }
        }
        if !board.pads.is_empty() {
            let playing = board.playing.len();
            ui.label(
                RichText::new(if playing == 1 { "1 playing".into() } else { format!("{playing} playing") }).weak(),
            );
            if editable && ui.button("Stop all").clicked() {
                edits.push(Edit::StopAllClips);
            }
        }
    });

    ui.add_space(4.0);
    // The pad grid.
    egui::ScrollArea::vertical().id_salt("sound-pads").max_height(260.0).auto_shrink([false, false]).show(ui, |ui| {
        let pads = shown(&board.pads, sb.category.as_deref(), &sb.filter);
        if pads.is_empty() {
            ui.label(RichText::new("No sounds yet. Drop a clip here, or type its path below.").weak());
        }
        ui.horizontal_wrapped(|ui| {
            for pad in pads {
                let playing = board.playing.contains(&pad.id);
                let mut text = String::new();
                if playing {
                    text.push_str("▶ ");
                }
                if !pad.emoji.is_empty() {
                    text.push_str(&pad.emoji);
                    text.push(' ');
                }
                text.push_str(&pad.name);
                let colour = pad_color(pad);
                let button = egui::Button::new(RichText::new(text).color(Color32::WHITE))
                    .fill(colour.gamma_multiply(0.75))
                    .min_size(Vec2::new(96.0, 52.0))
                    .stroke(if sb.selected == Some(pad.id) {
                        Stroke::new(2.0, skin.accent)
                    } else {
                        Stroke::new(1.0, Color32::from_black_alpha(120))
                    });
                let r = ui.add(button);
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

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(
            TextEdit::singleline(&mut sb.path)
                .hint_text("Clip path (or drop a file)")
                .desired_width(ui.available_width().min(360.0)),
        );
        let load = ui.add_enabled(editable && !sb.path.trim().is_empty(), egui::Button::new("Load clip"));
        load.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Load clip"));
        if load.clicked() {
            let path = std::path::PathBuf::from(sb.path.trim());
            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Clip").to_string();
            edits.push(Edit::LoadSoundClip { pad: Box::new(SoundPad::new(name, sb.path.trim())) });
            sb.path.clear();
        }
    });

    let preview: Option<TextureHandle> =
        sb.draft.as_ref().and_then(|d| d.image.clone()).and_then(|p| texture(ui.ctx(), &mut sb.textures, &p));
    let Some(draft) = sb.draft.as_mut() else {
        return edits;
    };
    ui.separator();
    let mut changed = false;
    let first_input = state.slots.iter().find(|s| s.device == "soundboard").map(|s| s.first_input);
    let buses: Vec<(u32, String)> =
        state.slots.iter().filter(|s| s.is_bus()).map(|s| (s.first_output, s.name.clone())).collect();

    let mut removed = false;
    ui.horizontal(|ui| {
        ui.heading("Pad");
        let play = ui
            .add_enabled(editable, egui::Button::new(if board.playing.contains(&draft.id) { "Stop" } else { "Play" }));
        play.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Play pad"));
        if play.clicked() {
            if board.playing.contains(&draft.id) {
                edits.push(Edit::StopSoundClip { id: draft.id });
            } else {
                edits.push(Edit::PlaySoundClip { id: draft.id });
            }
        }
        let remove = ui.add_enabled(editable, egui::Button::new("Remove"));
        remove.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Remove pad"));
        if remove.clicked() {
            edits.push(Edit::RemoveSoundClip { id: draft.id });
            removed = true;
        }
    });
    ui.add_enabled_ui(editable, |ui| {
        egui::Grid::new("pad-fields").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Name");
            changed |= ui.add(TextEdit::singleline(&mut draft.name).char_limit(NAME_LIMIT)).changed();
            ui.end_row();
            ui.label("Category");
            changed |= ui.add(TextEdit::singleline(&mut draft.category).char_limit(MAX_SOUND_CATEGORY)).changed();
            ui.end_row();
            ui.label("Emoji");
            changed |= ui.add(TextEdit::singleline(&mut draft.emoji).desired_width(48.0)).changed();
            ui.end_row();
            ui.label("Image");
            changed |= ui
                .add(TextEdit::singleline(draft.image.get_or_insert_with(String::new)).hint_text("png path"))
                .changed();
            ui.end_row();
            ui.label("Gain");
            changed |= ui.add(DragValue::new(&mut draft.gain_db).range(-60.0..=24.0).suffix(" dB")).changed();
            ui.end_row();
            ui.label("Pan");
            changed |= ui.add(DragValue::new(&mut draft.pan).range(-1.0..=1.0).speed(0.01)).changed();
            ui.end_row();
            ui.label("Fade in");
            changed |= ui.add(DragValue::new(&mut draft.fade_in_ms).range(0..=10_000).suffix(" ms")).changed();
            ui.end_row();
            ui.label("Fade out");
            changed |= ui.add(DragValue::new(&mut draft.fade_out_ms).range(0..=10_000).suffix(" ms")).changed();
            ui.end_row();
            ui.label("Speed");
            changed |= ui.add(DragValue::new(&mut draft.speed).range(0.5..=2.0).speed(0.01)).changed();
            ui.end_row();
            ui.label("Mode");
            ComboBox::from_id_salt("pad-mode").selected_text(draft.mode.label()).show_ui(ui, |ui| {
                for m in PlayMode::ALL {
                    changed |= ui.selectable_value(&mut draft.mode, m, m.label()).changed();
                }
            });
            ui.end_row();
            ui.label("Routing");
            ComboBox::from_id_salt("pad-target").selected_text(target_label(draft.channel, first_input)).show_ui(
                ui,
                |ui| {
                    for pair in 0..SOUNDBOARD_CHANNELS / 2 {
                        changed |=
                            ui.selectable_value(&mut draft.channel, pair, target_label(pair, first_input)).changed();
                    }
                },
            );
            ui.end_row();
            ui.label("Send to bus");
            ComboBox::from_id_salt("pad-send")
                .selected_text(match draft.send_bus {
                    Some(at) => buses
                        .iter()
                        .find(|(b, _)| *b == at)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| format!("bus at {at}")),
                    None => "None".into(),
                })
                .show_ui(ui, |ui| {
                    changed |= ui.selectable_value(&mut draft.send_bus, None, "None").changed();
                    for (at, name) in &buses {
                        changed |= ui.selectable_value(&mut draft.send_bus, Some(*at), name).changed();
                    }
                });
            ui.end_row();
            ui.label("Send level");
            changed |= ui.add(DragValue::new(&mut draft.send_db).range(-60.0..=24.0).suffix(" dB")).changed();
            ui.end_row();
            ui.label("Shortcut");
            let mut sc = draft.shortcut.clone().unwrap_or_default();
            if ui.add(TextEdit::singleline(&mut sc).desired_width(64.0).hint_text("key")).changed() {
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
                if ui.button("Learn").clicked() {
                    edits.push(Edit::LearnSoundMidi { id: draft.id });
                }
                if draft.midi.is_some() && ui.button("Clear").clicked() {
                    draft.midi = None;
                    changed = true;
                }
            });
            ui.end_row();
            ui.label("Duck");
            changed |= ui.checkbox(&mut draft.duck, "while it plays").changed();
            ui.end_row();
        });

        ui.label(RichText::new("Waveform (drag the ends to trim)").weak());
        if let Some((start, end)) = waveform(ui, draft, skin) {
            if start != draft.start_frame || end != draft.end_frame {
                draft.start_frame = start;
                draft.end_frame = end;
                changed = true;
            }
        }
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} - {} of {} frames",
                draft.start_frame,
                draft.end_frame.map_or(draft.frames, |e| e.min(draft.frames)),
                draft.frames
            ));
        });

        ui.separator();
        ui.label(RichText::new("Ducking").strong());
        let mut duck = board.ducking;
        let before = duck;
        egui::Grid::new("duck-fields").num_columns(2).show(ui, |ui| {
            ui.label("Duck other audio");
            ui.checkbox(&mut duck.enabled, "");
            ui.end_row();
            ui.label("Target input");
            ui.add(DragValue::new(&mut duck.first_input).range(0..=u32::MAX));
            ui.end_row();
            ui.label("Channels");
            ui.add(DragValue::new(&mut duck.channels).range(1..=64));
            ui.end_row();
            ui.label("Depth");
            ui.add(DragValue::new(&mut duck.depth_db).range(-60.0..=0.0).suffix(" dB"));
            ui.end_row();
            ui.label("Attack");
            ui.add(DragValue::new(&mut duck.attack_ms).range(0..=5_000).suffix(" ms"));
            ui.end_row();
            ui.label("Release");
            ui.add(DragValue::new(&mut duck.release_ms).range(0..=5_000).suffix(" ms"));
            ui.end_row();
        });
        if duck != before {
            edits.push(Edit::SetDucking { ducking: duck });
        }
        // Colour swatches.
        ui.horizontal(|ui| {
            ui.label("Colour");
            for c in DEVICE_PALETTE.iter() {
                let on = draft.color == Some(rgb(*c));
                if ui.add(egui::Button::new(if on { "●" } else { "○" }).fill(*c)).clicked() {
                    draft.color = Some(rgb(*c));
                    changed = true;
                }
            }
            if ui.button("None").clicked() {
                draft.color = None;
                changed = true;
            }
        });
    });
    // An image, if it loads, beside the emoji it replaces.
    if let Some(tex) = preview {
        ui.add(egui::Image::new(&tex).max_size(Vec2::new(160.0, 120.0)));
    }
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
    edits
}

/// The pad's waveform with its trim and fades; returns new (start, end) when a
/// handle is dragged.
fn waveform(ui: &mut egui::Ui, pad: &SoundPad, skin: &GearSkin) -> Option<(u64, Option<u64>)> {
    let width = ui.available_width().clamp(120.0, 520.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 56.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, skin.bed);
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
    for (k, p) in pad.peaks.iter().enumerate() {
        let x = rect.left() + (k as f32 + 0.5) / pad.peaks.len() as f32 * w;
        let h = (*p as f32 / 255.0) * (rect.height() / 2.0 - 2.0);
        painter.line_segment([egui::pos2(x, mid - h), egui::pos2(x, mid + h)], Stroke::new(1.0, skin.accent));
    }
    let frames = pad.frames.max(1);
    let start_x = rect.left() + x_of_frame(pad.start_frame, w, frames);
    let end_x = rect.left() + x_of_frame(pad.end_frame.unwrap_or(frames), w, frames);
    let shade = Color32::from_black_alpha(150);
    painter.rect_filled(egui::Rect::from_min_max(rect.min, egui::pos2(start_x, rect.max.y)), 0.0, shade);
    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(end_x, rect.min.y), rect.max), 0.0, shade);
    for x in [start_x, end_x] {
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(2.0, skin.accent));
    }
    // Fades: a line from silence at the edge to full level after the fade.
    let fade_in_x = rect.left() + (pad.fade_in_ms as f64 * 48.0 / frames as f64).min(w as f64) as f32;
    let fade_out_x = rect.right() - (pad.fade_out_ms as f64 * 48.0 / frames as f64).min(w as f64) as f32;
    painter.line_segment(
        [egui::pos2(start_x, rect.bottom()), egui::pos2(start_x + fade_in_x, rect.top())],
        Stroke::new(1.0, Color32::from_white_alpha(90)),
    );
    painter.line_segment(
        [egui::pos2(fade_out_x.max(start_x), rect.top()), egui::pos2(end_x, rect.bottom())],
        Stroke::new(1.0, Color32::from_white_alpha(90)),
    );
    if !resp.dragged() {
        return None;
    }
    let x = resp.interact_pointer_pos()?.x;
    let frame = frame_at(x - rect.left(), w, frames);
    let near_start = (x - start_x).abs() <= (x - end_x).abs();
    if near_start {
        Some((frame.min(pad.end_frame.unwrap_or(frames).saturating_sub(1)), pad.end_frame))
    } else {
        Some((pad.start_frame, Some(frame.max(pad.start_frame + 1))))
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
