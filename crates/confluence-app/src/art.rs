//! The pictures of effects, hosted plugins and devices (`assets/art`, made by
//! `tools/art`): 512×320 on the app's dark background, with the object kept
//! inside the centre square, so a view may crop them to 1:1.

use confluence_builtin::effect;
use eframe::egui::{self, ColorImage, TextureFilter, TextureHandle, TextureOptions};

/// How big every picture is.
pub const SIZE: [usize; 2] = [512, 320];

/// How big a [`thumbnail`] is.
pub const THUMBNAIL: [usize; 2] = [160, 100];

macro_rules! art {
    ($($key:literal),* $(,)?) => {
        /// Every picture's key and its WebP bytes.
        const ART: &[(&str, &[u8])] =
            &[$(($key, include_bytes!(concat!("../assets/art/", $key, ".webp")))),*];
    };
}

art![
    // The built-in effects, by name.
    "amp",
    "choir-of-one",
    "chorus",
    "compressor",
    "drive",
    "equalizer",
    "grain-constellation",
    "impact",
    "infinity-comb",
    "limiter",
    "matrix-mutator",
    "membrane-reverb",
    "mimic",
    "morphing-ladder",
    "noise-gate",
    "orbit-spatial",
    "phaser",
    "prism-shifter",
    "shards",
    "spectral-memory",
    "tesseract-delay",
    "tremolo",
    "tuner",
    "variable-tape",
    // Hosted plugins without art of their own.
    "plugin",
    "plugin-clap",
    "plugin-vst3",
    // Hosted plugins by what they do, three pictures for each kind.
    "kind-instrument-1",
    "kind-instrument-2",
    "kind-instrument-3",
    "kind-dynamics-1",
    "kind-dynamics-2",
    "kind-dynamics-3",
    "kind-eq-1",
    "kind-eq-2",
    "kind-eq-3",
    "kind-filter-1",
    "kind-filter-2",
    "kind-filter-3",
    "kind-reverb-1",
    "kind-reverb-2",
    "kind-reverb-3",
    "kind-delay-1",
    "kind-delay-2",
    "kind-delay-3",
    "kind-distortion-1",
    "kind-distortion-2",
    "kind-distortion-3",
    "kind-modulation-1",
    "kind-modulation-2",
    "kind-modulation-3",
    "kind-pitch-1",
    "kind-pitch-2",
    "kind-pitch-3",
    "kind-spatial-1",
    "kind-spatial-2",
    "kind-spatial-3",
    "kind-channel-1",
    "kind-channel-2",
    "kind-channel-3",
    "kind-meter-1",
    "kind-meter-2",
    "kind-meter-3",
    "kind-restoration-1",
    "kind-restoration-2",
    "kind-restoration-3",
    "kind-utility-1",
    "kind-utility-2",
    "kind-utility-3",
    // The routing screen's kinds of device.
    "bus",
    "device-app",
    "device-asio",
    "device-mic",
    "device-net",
    "device-soundboard",
    "device-speakers",
    "device-virtual",
];

/// Every key there is a picture for.
pub fn keys() -> impl Iterator<Item = &'static str> {
    ART.iter().map(|(k, _)| *k)
}

/// The WebP file of the picture `key`.
pub fn bytes(key: &str) -> Option<&'static [u8]> {
    ART.iter().find(|(k, _)| *k == key).map(|(_, b)| *b)
}

/// The key of a built-in effect's picture, from its registry name (`amp`) or
/// its plugin id (`confluence.amp`).
pub fn effect_key(name: &str) -> Option<&'static str> {
    effect(name.strip_prefix("confluence.").unwrap_or(name)).map(|e| e.name)
}

fn decode(key: &str) -> Option<image::RgbaImage> {
    let img = image::load_from_memory_with_format(bytes(key)?, image::ImageFormat::WebP);
    Some(img.ok()?.into_rgba8())
}

/// Uploads what `make` returns the first time `id` is asked for; after that
/// the same texture, or the same `None`.
fn cached(ctx: &egui::Context, id: String, make: impl FnOnce() -> Option<image::RgbaImage>) -> Option<TextureHandle> {
    let slot = egui::Id::new(("art", &id));
    if let Some(known) = ctx.data(|d| d.get_temp::<Option<TextureHandle>>(slot)) {
        return known;
    }
    let texture = make().map(|img| {
        let size = [img.width() as usize, img.height() as usize];
        let options = TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear));
        ctx.load_texture(id, ColorImage::from_rgba_unmultiplied(size, img.as_raw()), options)
    });
    ctx.data_mut(|d| d.insert_temp(slot, texture.clone()));
    texture
}

/// A calm finish mutes the pictures as it does everything else: the mark its
/// copies are kept under, and how their colours are changed.
fn toned(ctx: &egui::Context) -> (&'static str, impl Fn(image::RgbaImage) -> image::RgbaImage) {
    let skin = crate::gear::skin(ctx);
    let calm = skin.calm();
    let tone = move |mut img: image::RgbaImage| {
        if calm {
            for p in img.pixels_mut() {
                let [r, g, b, a] = p.0;
                let c = skin.muted(egui::Color32::from_rgb(r, g, b));
                p.0 = [c.r(), c.g(), c.b(), a];
            }
        }
        img
    };
    (if calm { "calm-" } else { "" }, tone)
}

/// The picture `key` as a texture, decoded the first time it is asked for.
/// For anything drawn less than about 200 points wide use [`thumbnail`].
pub fn texture(ctx: &egui::Context, key: &str) -> Option<TextureHandle> {
    let (mark, tone) = toned(ctx);
    cached(ctx, format!("{mark}art/{key}"), || decode(key).map(tone))
}

/// The picture `key` scaled down to [`THUMBNAIL`]: egui's wgpu renderer makes
/// no mipmaps, so the full picture would shimmer at 64 pixels.
pub fn thumbnail(ctx: &egui::Context, key: &str) -> Option<TextureHandle> {
    let (mark, tone) = toned(ctx);
    cached(ctx, format!("{mark}art-thumbnail/{key}"), || {
        let [w, h] = THUMBNAIL;
        let small = image::imageops::resize(&decode(key)?, w as u32, h as u32, image::imageops::FilterType::Lanczos3);
        Some(tone(small))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_builtin_effect_has_a_picture() {
        for e in confluence_builtin::effects() {
            let key = effect_key(e.name).expect("a built-in's name is a key");
            assert!(bytes(key).is_some(), "{} has no picture: make one with tools/art", e.name);
            assert_eq!(effect_key(&e.info().id), Some(key));
        }
        assert_eq!(effect_key("no-such-effect"), None);
    }

    #[test]
    fn every_picture_is_an_opaque_512_by_320_and_small() {
        for (key, file) in ART {
            let img = decode(key).unwrap_or_else(|| panic!("{key} does not decode"));
            assert_eq!([img.width() as usize, img.height() as usize], SIZE, "{key}");
            assert!(img.pixels().all(|p| p.0[3] == 255), "{key} is opaque");
            assert!(file.len() <= 40_000, "{key} is {} bytes", file.len());
        }
        assert_eq!(keys().collect::<HashSet<_>>().len(), ART.len(), "each key once");
    }

    #[test]
    fn a_picture_is_decoded_once_and_kept() {
        let ctx = egui::Context::default();
        let full = texture(&ctx, "compressor").unwrap();
        assert_eq!(full.size(), SIZE);
        assert_eq!(texture(&ctx, "compressor").unwrap().id(), full.id());
        let small = thumbnail(&ctx, "compressor").unwrap();
        assert_eq!(small.size(), THUMBNAIL);
        assert_ne!(small.id(), full.id());
        assert!(texture(&ctx, "no-such-picture").is_none());
    }
}
