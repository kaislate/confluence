//! The faces of hosted plugins: photos the engine keeps on disk, or a picture
//! the plugin brings along. They are read, scaled and blurred away from the
//! window's thread, and only as many are held as are looked at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use confluence_api::{photo_file, photo_key, snapshot_files, Library, LibraryPlugin};
use eframe::egui::{self, ColorImage, Id, TextureHandle, TextureId, TextureOptions, Vec2};
use image::imageops::{self, FilterType};
use image::RgbImage;

use crate::library::Kind;

/// What the pictures held may take on the graphics card. Those in sight stay.
const HOLD: usize = 96 << 20;
/// About what is given to the graphics card in one frame.
const A_FRAME: usize = 1 << 20;
const LOADERS: usize = 2;
/// How long a picture takes to appear.
const APPEAR: f64 = 0.35;

/// Copies of a picture, by how large it is drawn: the graphics card makes no
/// smaller ones itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Size {
    /// A few colours, to lay behind the picture.
    Blur,
    Thumb,
    Card,
    Large,
    Full,
}

impl Size {
    /// For a picture drawn over `px` pixels.
    fn of(px: Vec2) -> Size {
        [Size::Thumb, Size::Card, Size::Large]
            .into_iter()
            .find(|s| s.covers().is_some_and(|c| px.x <= c.x && px.y <= c.y))
            .unwrap_or(Size::Full)
    }

    /// The area a copy covers; `None`: it is as large as the file.
    fn covers(self) -> Option<Vec2> {
        match self {
            Size::Blur => Some(Vec2::new(40.0, 26.0)),
            Size::Thumb => Some(Vec2::new(160.0, 110.0)),
            Size::Card => Some(Vec2::new(340.0, 250.0)),
            Size::Large => Some(Vec2::new(680.0, 460.0)),
            Size::Full => None,
        }
    }
}

/// One plugin: where its picture may be.
#[derive(Clone, Debug, PartialEq)]
struct Known {
    kind: Kind,
    /// Of the photo; 0: none was taken.
    stamp: u64,
    path: String,
    id: String,
}

impl Known {
    fn may_have(&self) -> bool {
        // Only VST3 bundles bring one along.
        self.stamp != 0 || self.path.to_ascii_lowercase().contains(".vst3")
    }
}

#[derive(Default)]
struct Copy {
    texture: Option<TextureHandle>,
    /// How much of its brightness it keeps: a white window is dimmed.
    dim: f32,
    bytes: usize,
    /// The stamp it was last asked for, and whether an answer is due.
    asked: Option<u64>,
    due: bool,
    seen: u64,
}

struct Job {
    key: u128,
    size: Size,
    stamp: u64,
    dir: PathBuf,
    path: String,
    id: String,
}

struct Done {
    key: u128,
    size: Size,
    stamp: u64,
    image: Option<(ColorImage, f32)>,
}

/// Between the window and the loaders, which end when there is nothing to do.
#[derive(Default)]
struct Desk {
    jobs: Vec<Job>,
    done: Vec<Done>,
    working: usize,
}

#[derive(Default)]
struct Photos {
    of: (u64, usize, String),
    known: HashMap<u128, Known>,
    copies: HashMap<(u128, Size), Copy>,
    /// When a plugin's first picture arrived.
    born: HashMap<u128, f64>,
    desk: Arc<Mutex<Desk>>,
    frame: u64,
    held: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn shared(ctx: &egui::Context) -> Arc<Mutex<Photos>> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Photos>>>(Id::new("plugin-photos")).clone())
}

/// What the picture of `one` is found by: the first of its plugins that was
/// photographed, or its first.
pub fn key_of(one: &LibraryPlugin) -> u128 {
    let best = one.photos.iter().find(|p| p.stamp != 0).or(one.photos.first());
    photo_key(&one.path, best.map_or("", |p| &p.id))
}

/// Pictures are those `lib` knows of from now on.
pub fn follow(ctx: &egui::Context, lib: &Library) {
    let shared = shared(ctx);
    let mut s = lock(&shared);
    if (s.of.0, s.of.1, s.of.2.as_str()) == (lib.revision, lib.plugins.len(), lib.photos_dir.as_str()) {
        return;
    }
    s.of = (lib.revision, lib.plugins.len(), lib.photos_dir.clone());
    let mut known = HashMap::with_capacity(lib.plugins.len());
    for p in &lib.plugins {
        let kind = crate::library::kind_of(p);
        let mut add = |id: &str, stamp| {
            known.insert(photo_key(&p.path, id), Known { kind, stamp, path: p.path.clone(), id: id.into() });
        };
        if p.photos.is_empty() {
            add("", 0);
        }
        p.photos.iter().for_each(|f| add(&f.id, f.stamp));
    }
    s.known = known;
    let s = &mut *s;
    s.copies.retain(|(key, _), _| s.known.contains_key(key));
    s.born.retain(|key, _| s.known.contains_key(key));
    s.held = s.copies.values().map(|c| c.bytes).sum();
}

/// The kind the library gives the plugin `key`.
pub fn kind(ctx: &egui::Context, key: u128) -> Option<Kind> {
    lock(&shared(ctx)).known.get(&key).map(|k| k.kind)
}

/// Whether the plugin `key` has a picture, as far as is known.
pub fn has(ctx: &egui::Context, key: u128) -> bool {
    let shared = shared(ctx);
    let s = lock(&shared);
    // A plugin's own picture is only there once it was found.
    s.known.get(&key).is_some_and(|k| k.stamp != 0) || s.born.contains_key(&key)
}

/// A picture, ready to be drawn.
#[derive(Clone, Copy, Debug)]
pub struct Shown {
    pub texture: TextureId,
    pub size: Vec2,
    /// How much of its brightness it keeps.
    pub dim: f32,
    /// How far it has appeared, 0..1.
    pub k: f32,
}

/// The picture of plugin `key` for an area of `px` pixels. `None`: there is
/// none, or not yet (another frame is asked for when it comes).
pub fn get(ctx: &egui::Context, key: u128, px: Vec2) -> Option<Shown> {
    look(ctx, key, Size::of(px))
}

/// The same in a few soft colours.
pub fn blurred(ctx: &egui::Context, key: u128) -> Option<Shown> {
    look(ctx, key, Size::Blur)
}

fn look(ctx: &egui::Context, key: u128, size: Size) -> Option<Shown> {
    let shared = shared(ctx);
    let mut s = lock(&shared);
    s.begin(ctx);
    let who = s.known.get(&key).filter(|k| k.may_have())?.clone();
    let frame = s.frame;
    let dir = PathBuf::from(&s.of.2);
    let copy = s.copies.entry((key, size)).or_default();
    copy.seen = frame;
    if copy.asked != Some(who.stamp) {
        (copy.asked, copy.due) = (Some(who.stamp), true);
        let job = Job { key, size, stamp: who.stamp, dir, path: who.path, id: who.id };
        s.ask(ctx, job);
    }
    // Until this copy is there, any other will do; the largest of them.
    let any = [size, Size::Full, Size::Large, Size::Card, Size::Thumb];
    let any = if size == Size::Blur { &any[..1] } else { &any[..] };
    let copy = any.iter().filter_map(|z| s.copies.get(&(key, *z))).find(|c| c.texture.is_some())?;
    let texture = copy.texture.as_ref()?;
    let since = ctx.input(|i| i.time) - s.born.get(&key).copied().unwrap_or(f64::MIN);
    let k = if crate::gear::motion::calm(ctx) { 1.0 } else { (since / APPEAR).clamp(0.0, 1.0) as f32 };
    if k < 1.0 {
        ctx.request_repaint();
    }
    Some(Shown { texture: texture.id(), size: texture.size_vec2(), dim: copy.dim, k: k * k * (3.0 - 2.0 * k) })
}

/// Pictures are on their way (for tests).
pub fn waiting(ctx: &egui::Context) -> bool {
    lock(&shared(ctx)).copies.values().any(|c| c.due)
}

impl Photos {
    /// Once a frame: takes in what the loaders finished, and lets go of what
    /// no one looks at.
    fn begin(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr() + 1;
        if self.frame == frame {
            return;
        }
        let before = std::mem::replace(&mut self.frame, frame);
        let now = ctx.input(|i| i.time);
        let mut given = 0;
        while given < A_FRAME {
            let Some(done) = lock(&self.desk).done.pop() else { break };
            let Some(copy) = self.copies.get_mut(&(done.key, done.size)) else { continue };
            if copy.asked != Some(done.stamp) {
                continue; // a later one is on its way
            }
            copy.due = false;
            let Some((image, dim)) = done.image else {
                (copy.texture, copy.bytes) = (None, 0);
                continue;
            };
            let bytes = image.pixels.len() * 4;
            given += bytes;
            copy.texture = Some(ctx.load_texture(format!("plugin/{:032x}", done.key), image, TextureOptions::LINEAR));
            (copy.dim, copy.bytes) = (dim, bytes);
            self.born.entry(done.key).or_insert(now);
        }
        if !lock(&self.desk).done.is_empty() {
            ctx.request_repaint();
        }
        self.held = self.copies.values().map(|c| c.bytes).sum();
        if self.held > HOLD {
            let mut old: Vec<(u64, (u128, Size), usize)> = self
                .copies
                .iter()
                .filter(|(_, c)| c.bytes > 0 && c.seen < before)
                .map(|(k, c)| (c.seen, *k, c.bytes))
                .collect();
            old.sort_by_key(|o| o.0);
            for (_, key, bytes) in old {
                if self.held <= HOLD {
                    break;
                }
                self.copies.remove(&key);
                self.held -= bytes;
            }
        }
    }

    fn ask(&self, ctx: &egui::Context, job: Job) {
        let mut desk = lock(&self.desk);
        // What came into sight last is loaded first.
        desk.jobs.push(job);
        if desk.working >= LOADERS {
            return;
        }
        let (shared, ctx) = (self.desk.clone(), ctx.clone());
        let work = move || loop {
            let job = {
                let mut desk = lock(&shared);
                let Some(job) = desk.jobs.pop() else {
                    desk.working -= 1;
                    return;
                };
                job
            };
            // Whatever is wrong with a file is only wrong with this picture.
            let image = std::panic::catch_unwind(|| load(&job)).unwrap_or(None);
            lock(&shared).done.push(Done { key: job.key, size: job.size, stamp: job.stamp, image });
            ctx.request_repaint();
        };
        let started = std::thread::Builder::new().name("confluence-photos".into()).spawn(work);
        desk.working += usize::from(started.is_ok());
    }
}

/// The plugin's own picture; without an `id`, that of any plugin in it.
fn own_pictures(path: &str, id: &str) -> Vec<PathBuf> {
    if !id.is_empty() {
        return snapshot_files(path, id);
    }
    let Some(dir) = snapshot_files(path, "0").first().and_then(|f| f.parent().map(Path::to_path_buf)) else {
        return Vec::new();
    };
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut files: Vec<PathBuf> =
        files.filter(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))).collect();
    // `_snapshot_2.0x` before `_snapshot`.
    files.sort_by_key(|f| (!f.to_string_lossy().contains("_2.0x"), f.clone()));
    files
}

fn load(job: &Job) -> Option<(ColorImage, f32)> {
    let mut files = own_pictures(&job.path, &job.id);
    if job.stamp != 0 && !job.dir.as_os_str().is_empty() {
        files.insert(0, job.dir.join(photo_file(job.key)));
    }
    let img = files.iter().find_map(|f| read(f))?;
    Some(prepare(img, job.size))
}

fn read(file: &Path) -> Option<RgbImage> {
    let mut reader = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(8_192), Some(8_192));
    reader.limits(limits);
    let img = reader.decode().ok()?;
    if img.width() < 8 || img.height() < 8 {
        return None;
    }
    if !img.color().has_alpha() {
        return Some(img.into_rgb8());
    }
    // A picture made by the plugin's maker may have holes: they are dark.
    let img = img.into_rgba8();
    Some(RgbImage::from_fn(img.width(), img.height(), |x, y| {
        let [r, g, b, a] = img.get_pixel(x, y).0;
        let on = |v: u8, ground: u32| ((u32::from(v) * u32::from(a) + ground * (255 - u32::from(a))) / 255) as u8;
        image::Rgb([on(r, 0x0b), on(g, 0x0c), on(b, 0x11)])
    }))
}

/// A copy for `size`, and how much of its brightness it keeps.
fn prepare(img: RgbImage, size: Size) -> (ColorImage, f32) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let cover = size.covers().unwrap_or(Vec2::new(w, h));
    let longest = confluence_api::MAX_PHOTO as f32;
    let k = (cover.x / w).max(cover.y / h).min(longest / w.max(h)).min(1.0);
    let to = |v: f32| ((v * k).round() as u32).max(1);
    let img = if k < 1.0 {
        let filter = if size == Size::Blur { FilterType::Triangle } else { FilterType::Lanczos3 };
        imageops::resize(&img, to(w), to(h), filter)
    } else {
        img
    };
    let img = if size == Size::Blur { imageops::blur(&img, 2.4) } else { img };
    let light: f64 =
        img.pixels().map(|p| 0.3 * f64::from(p.0[0]) + 0.6 * f64::from(p.0[1]) + 0.1 * f64::from(p.0[2])).sum();
    let light = (light / (255.0 * f64::from(img.width() * img.height()))) as f32;
    let dim = 1.0 - 0.34 * ((light - 0.35) / 0.5).clamp(0.0, 1.0);
    (ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()), dim)
}

#[cfg(test)]
mod tests {
    use confluence_api::{FileScan, PluginPhoto};

    use super::*;

    fn save(file: &Path, w: u32, h: u32, color: [u8; 3]) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        RgbImage::from_pixel(w, h, image::Rgb(color)).save(file).unwrap();
    }

    fn plugin(path: &str, stamp: u64) -> LibraryPlugin {
        let photos = vec![PluginPhoto { id: "ABC".into(), stamp, missed: None }];
        LibraryPlugin { path: path.into(), scan: FileScan::Done(1), photos, ..Default::default() }
    }

    /// Draws frames until the picture is there or known not to be.
    fn wait(ctx: &egui::Context, key: u128, px: Vec2) -> Option<Shown> {
        let mut out = None;
        let frame = |out: &mut Option<Shown>| {
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| *out = get(ui.ctx(), key, px));
            // There is no graphics card here to give them to.
            full.textures_delta.clear();
        };
        for _ in 0..1_000 {
            frame(&mut out);
            if !waiting(ctx) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        frame(&mut out);
        out
    }

    #[test]
    fn a_photo_goes_before_the_plugins_own_picture_and_a_new_one_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        let path = at("Verb.vst3").display().to_string();
        let key = photo_key(&path, "ABC");
        let ctx = egui::Context::default();
        let mut lib = Library {
            revision: 1,
            photos_dir: at("photos").display().to_string(),
            plugins: vec![plugin(&path, 0), plugin("C:/x/Plain.clap", 0)],
            ..Default::default()
        };
        follow(&ctx, &lib);
        let small = Vec2::splat(100.0);
        assert!(wait(&ctx, key, small).is_none() && !has(&ctx, key), "neither is there");
        assert!(wait(&ctx, photo_key("C:/x/Plain.clap", "ABC"), small).is_none());

        save(&at("Verb.vst3/Contents/Resources/Snapshots/ABC_snapshot.png"), 80, 40, [9, 9, 200]);
        // It is looked for again when the plugin is.
        let fresh = egui::Context::default();
        follow(&fresh, &lib);
        assert_eq!(wait(&fresh, key, small).unwrap().size, Vec2::new(80.0, 40.0));
        assert!(has(&fresh, key));

        save(&at("photos").join(photo_file(key)), 600, 300, [200, 9, 9]);
        (lib.revision, lib.plugins[0].photos[0].stamp) = (2, 77);
        follow(&fresh, &lib);
        let photo = wait(&fresh, key, small).unwrap();
        assert_eq!(photo.size, Vec2::new(220.0, 110.0), "no larger than it is drawn");
        let large = wait(&fresh, key, Vec2::new(900.0, 500.0)).unwrap();
        assert_eq!(large.size, Vec2::new(600.0, 300.0));
        assert_ne!(large.texture, photo.texture);

        // The folder was deleted: back to the plugin's own.
        std::fs::remove_dir_all(at("photos")).unwrap();
        (lib.revision, lib.plugins[0].photos[0].stamp) = (3, 0);
        follow(&fresh, &lib);
        assert_eq!(wait(&fresh, key, small).unwrap().size, Vec2::new(80.0, 40.0));
    }

    #[test]
    fn a_damaged_photo_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let key = photo_key("C:/x/A.clap", "ABC");
        std::fs::write(dir.path().join(photo_file(key)), b"not a picture").unwrap();
        let ctx = egui::Context::default();
        let photos_dir = dir.path().display().to_string();
        follow(&ctx, &Library { photos_dir, plugins: vec![plugin("C:/x/A.clap", 5)], ..Default::default() });
        assert!(wait(&ctx, key, Vec2::splat(50.0)).is_none());
    }

    #[test]
    fn a_white_window_is_dimmed_and_a_dark_one_is_not() {
        let dim = |v: u8| prepare(RgbImage::from_pixel(400, 200, image::Rgb([v; 3])), Size::Thumb).1;
        assert_eq!(dim(40), 1.0);
        assert!(dim(250) < 0.75);
    }
}
