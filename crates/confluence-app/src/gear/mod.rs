//! The gear visual system: hardware-like panels, OLED wells, glass pills,
//! recessed trays, LEDs and computed S-slope knobs, in five finishes
//! (spec: slot model §5), and the motion that makes them respond.

pub mod desk;
pub mod icons;
pub mod knob_maps;
pub mod lit;
pub mod motion;
pub mod oled_meter;
pub mod paint;
pub mod pixel_font;
pub mod skins;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, Stroke};
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};

use skins::GearSkin;

/// Corner radius of stock buttons and fields: half a pill's height.
pub const STOCK_RADIUS: u8 = 12;
/// Stock text sizes. Nothing stock is lettered under 11 px.
pub const STOCK_HEADING: f32 = 16.0;
pub const STOCK_BODY: f32 = 13.0;
pub const STOCK_SMALL: f32 = 11.0;

/// OLED text (VT323) and etched labels (Space Grotesk), both under the SIL
/// Open Font License (see `assets/fonts`). Space Grotesk also leads egui's
/// own proportional family, so stock widgets (the inspector, menus, text
/// fields) are lettered in the same face as the gear, with egui's fonts
/// behind it for the glyphs it lacks.
pub fn install_fonts(ctx: &egui::Context) {
    ctx.add_font(FontInsert::new(
        "SpaceGrotesk-Body",
        FontData::from_static(include_bytes!("../../assets/fonts/SpaceGrotesk-Medium.ttf")),
        vec![InsertFontFamily { family: FontFamily::Proportional, priority: FontPriority::Highest }],
    ));
    let fonts: [(&str, &'static [u8], &str); 3] = [
        ("VT323", include_bytes!("../../assets/fonts/VT323-Regular.ttf"), "oled"),
        ("SpaceGrotesk-Medium", include_bytes!("../../assets/fonts/SpaceGrotesk-Medium.ttf"), "label"),
        ("SpaceGrotesk-Bold", include_bytes!("../../assets/fonts/SpaceGrotesk-Bold.ttf"), "label-bold"),
    ];
    for (name, bytes, family) in fonts {
        ctx.add_font(FontInsert::new(
            name,
            FontData::from_static(bytes),
            vec![InsertFontFamily { family: FontFamily::Name(family.into()), priority: FontPriority::Highest }],
        ));
    }
}

fn skin_id() -> egui::Id {
    egui::Id::new("gear-skin")
}

/// The finish of the window's shared controls and of its light.
pub fn skin(ctx: &egui::Context) -> GearSkin {
    ctx.data(|d| d.get_temp(skin_id())).unwrap_or_else(|| GearSkin::preset(skins::Finish::Graphite))
}

/// Makes `s` the finish [`skin`] gives. The desk's shared keys and folds have
/// been drawn in graphite on the older finishes, and stay so.
pub fn set_skin(ctx: &egui::Context, s: &GearSkin) {
    ctx.data_mut(|d| {
        if s.calm() {
            d.insert_temp(skin_id(), *s);
        } else {
            d.remove::<GearSkin>(skin_id());
        }
    });
}

/// The visuals of egui's own widgets in the finish `s`.
pub fn visuals(s: &GearSkin) -> egui::Visuals {
    let light = s.light();
    let mut v = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.override_text_color = Some(s.ground_ink);
    v.panel_fill = s.ground;
    // What floats is smoked glass with a lit rim.
    v.window_fill = if light { skins::shift(s.p2, 0.10) } else { paint::mix(s.p3, s.accent, 0.03) };
    v.extreme_bg_color = s.bed;
    v.faint_bg_color = if light { Color32::from_black_alpha(10) } else { Color32::from_white_alpha(8) };
    v.window_stroke =
        Stroke::new(1.0, if light { Color32::from_black_alpha(60) } else { paint::alpha(s.accent, 0.45 * s.glow) });
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.selection.bg_fill = s.accent;
    v.selection.stroke = Stroke::new(1.0, s.on_accent());
    // Secondary text keeps the finish's contrast floor.
    v.weak_text_color = Some(skins::over(s.ground, s.ground_ink, s.text_strength(s.ground_ink, 0.62)));
    // Sliders are faders: a rectangular cap on a rail that fills behind it
    // in the accent, like the knob's value arc.
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    v.slider_trailing_fill = true;
    v.hyperlink_color = s.accent;
    v.warn_fg_color = if light { Color32::from_rgb(0x9a, 0x5a, 0x00) } else { skins::AMBER };
    v.error_fg_color = if light { Color32::from_rgb(0xb0, 0x20, 0x20) } else { skins::RED };
    let (body, hover, active) = if light {
        (Color32::from_black_alpha(18), Color32::from_black_alpha(30), Color32::from_black_alpha(45))
    } else {
        (Color32::from_white_alpha(12), paint::alpha(s.accent, 0.20), paint::alpha(s.accent, 0.34))
    };
    let outline = if light { Color32::from_black_alpha(50) } else { Color32::from_white_alpha(28) };
    // Buttons and fields are pills, as on the gear. What the pointer is on
    // takes an edge in the accent.
    let r = CornerRadius::same(STOCK_RADIUS);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, Color32::TRANSPARENT),
        (&mut v.widgets.inactive, body),
        (&mut v.widgets.hovered, hover),
        (&mut v.widgets.active, active),
        (&mut v.widgets.open, hover),
    ] {
        w.corner_radius = r;
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, outline);
        w.fg_stroke = Stroke::new(1.0, s.ground_ink);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, outline);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, paint::alpha(s.accent, 0.7));
    v.widgets.active.bg_stroke = Stroke::new(1.0, s.accent);
    v.widgets.open.bg_stroke = Stroke::new(1.0, paint::alpha(s.accent, 0.7));
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, s.ground_ink);
    v.widgets.active.fg_stroke = Stroke::new(2.0, s.ground_ink);
    v.window_shadow = egui::epaint::Shadow {
        offset: [8, 12],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha((s.sh * 255.0) as u8),
    };
    v.popup_shadow = v.window_shadow;
    v
}

/// egui's own widgets (text fields, sliders, menus, the Scripts window) take
/// the finish's ground and ink, so nothing on screen is stock grey.
pub fn apply_visuals(ctx: &egui::Context, s: &GearSkin) {
    set_skin(ctx, s);
    let (light, v) = (s.light(), visuals(s));
    let theme = if light { egui::Theme::Light } else { egui::Theme::Dark };
    ctx.set_theme(if light { egui::ThemePreference::Light } else { egui::ThemePreference::Dark });
    ctx.set_visuals_of(theme, v);
    ctx.style_mut_of(theme, |style| {
        for (text_style, id) in style.text_styles.iter_mut() {
            id.size = match text_style {
                egui::TextStyle::Heading => STOCK_HEADING,
                egui::TextStyle::Small => STOCK_SMALL,
                _ => STOCK_BODY,
            };
        }
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 4.0);
        // A pill's height, so stock buttons and fields line up with the gear's.
        style.spacing.interact_size.y = paint::PILL_H;
        style.spacing.slider_rail_height = 6.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use skins::Finish;

    /// Stock widgets take the finish: the accent, fader-style sliders, pill
    /// corners, and text no smaller or fainter than the floors.
    #[test]
    fn stock_widgets_speak_the_gear_language_on_every_finish() {
        for f in Finish::all() {
            let s = GearSkin::preset(f);
            let ctx = egui::Context::default();
            apply_visuals(&ctx, &s);
            let style = ctx.style_of(if s.light() { egui::Theme::Light } else { egui::Theme::Dark });
            let v = &style.visuals;
            assert_eq!(v.selection.bg_fill, s.accent, "{f:?}");
            assert!(v.slider_trailing_fill, "the rail fills behind the cap");
            assert!(matches!(v.handle_shape, egui::style::HandleShape::Rect { .. }), "a fader cap");
            assert_eq!(v.widgets.inactive.corner_radius, CornerRadius::same(STOCK_RADIUS));
            assert_eq!(style.spacing.interact_size.y, paint::PILL_H);
            assert!(style.text_styles.values().all(|id| id.size >= 11.0), "{f:?}: {:?}", style.text_styles);
            let weak = v.weak_text_color();
            assert!(skins::contrast(weak, s.ground) >= skins::TEXT_FLOOR - 0.05, "{f:?} weak text");
            let body = v.override_text_color.unwrap_or(v.widgets.noninteractive.fg_stroke.color);
            assert!(skins::contrast(body, s.ground) >= 7.0, "{f:?} body text");
        }
    }
}
