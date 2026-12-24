//! Photos of the plugins' editors, one file each in a folder next to the
//! library's: taken when the user opens an editor, or on request in a helper
//! process, one plugin after another. The folder may be deleted at any time.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, UNIX_EPOCH};

use confluence_api::{photo_file, photo_key, photo_key_of, Keep, LibraryWork, PluginPhoto, MAX_PHOTO, PHOTOS_DIR};
use confluence_plugin_host::{Photo, Picture};
use image::imageops::{self, FilterType};
use image::RgbImage;

use super::{lock, lower_this_thread, Entry, Inner, Scanner, Shared, RESCAN};
use crate::plugins::{photograph, NotTaken};

/// How long one plugin may take to load, open and be photographed.
pub(super) const LIMIT: Duration = Duration::from_secs(20);
/// A photo that is not finished.
const PART: &str = "part";

/// One plugin to photograph.
#[derive(Clone, Debug, PartialEq)]
struct Sitter {
    path: String,
    id: String,
    name: String,
}

#[derive(Default)]
pub(super) struct Photos {
    /// The photos there are, and when each was taken.
    taken: HashMap<u128, u64>,
    /// Why there is none, for those tried since the engine started.
    missed: HashMap<u128, String>,
    queue: VecDeque<Sitter>,
    /// The one being photographed, and what stops it.
    at: Option<(Sitter, Arc<AtomicBool>)>,
    /// Finished since the queue was last empty.
    done: u32,
}

impl Photos {
    pub(super) fn of(&self, path: &str, id: &str) -> PluginPhoto {
        let key = photo_key(path, id);
        let stamp = self.taken.get(&key).copied().unwrap_or(0);
        let missed = self.missed.get(&key).filter(|_| stamp == 0).cloned();
        PluginPhoto { id: id.to_string(), stamp, missed }
    }

    pub(super) fn work(&self) -> Option<LibraryWork> {
        let left = self.queue.len() + usize::from(self.at.is_some());
        let name = self.at.as_ref().map(|(s, _)| s).or(self.queue.front()).map(|s| s.name.clone());
        name.map(|name| LibraryWork { done: self.done, total: self.done + left as u32, name })
    }
}

/// The picture as a photo is kept: not too large, without transparency.
pub fn develop(picture: Picture) -> Result<RgbImage, String> {
    if picture.is_flat() {
        return Err("the picture is empty".into());
    }
    let (w, h) = (picture.width, picture.height);
    let rgb: Vec<u8> = picture.bgrx.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let img = RgbImage::from_raw(w, h, rgb).ok_or("the picture is incomplete")?;
    let long = w.max(h);
    if long <= MAX_PHOTO {
        return Ok(img);
    }
    let to = |v: u32| (u64::from(v) * u64::from(MAX_PHOTO) / u64::from(long)).max(1) as u32;
    Ok(imageops::resize(&img, to(w), to(h), FilterType::CatmullRom))
}

/// Develops `picture` and writes it to `file`.
pub fn save(picture: Picture, file: &Path) -> Result<(), String> {
    let img = develop(picture)?;
    img.save_with_format(file, image::ImageFormat::Png).map_err(|e| format!("the photo was not saved: {e}"))
}

fn stamp_of(meta: &std::fs::Metadata) -> u64 {
    let at = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    at.map_or(1, |d| d.as_millis() as u64).max(1)
}

fn read_folder(dir: &Path) -> HashMap<u128, u64> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter_map(|e| {
            let key = photo_key_of(e.file_name().to_str()?)?;
            Some((key, stamp_of(&e.metadata().ok()?)))
        })
        .collect()
}

impl Inner {
    /// The plugins of `e` as they can be photographed.
    fn sitters(key: &str, e: &Entry) -> Vec<Sitter> {
        let list = e.known.scan.as_ref().and_then(|s| s.plugins.as_ref().ok());
        let one = |d: &crate::plugins::Described| Sitter {
            path: key.to_string(),
            id: d.info.id.clone(),
            name: d.info.name.clone(),
        };
        list.into_iter().flatten().map(one).collect()
    }
}

impl Shared {
    pub(super) fn photos_dir(&self) -> Option<PathBuf> {
        self.store.as_ref().map(|d| d.join(PHOTOS_DIR))
    }

    /// Looks which photos there are; the user may have deleted some.
    pub(super) fn count_photos(&self) {
        let Some(dir) = self.photos_dir() else { return };
        // Not between a photo's arrival there and in the list.
        let _developing = lock(&self.developing);
        let taken = read_folder(&dir);
        let mut s = lock(&self.inner);
        if s.photos.taken != taken {
            s.photos.taken = taken;
            s.revision += 1;
        }
    }

    /// Puts the finished photo `part` in its place.
    fn hang(&self, part: &Path, path: &str, id: &str) -> Result<(), String> {
        let dir = self.photos_dir().ok_or("photos are not kept")?;
        let key = photo_key(path, id);
        let to = dir.join(photo_file(key));
        let _developing = lock(&self.developing);
        std::fs::rename(part, &to).map_err(|e| e.to_string())?;
        let stamp = std::fs::metadata(&to).map_or(1, |m| stamp_of(&m));
        let mut s = lock(&self.inner);
        s.photos.taken.insert(key, stamp);
        s.photos.missed.remove(&key);
        s.revision += 1;
        Ok(())
    }

    /// Where a photo is made before it takes its place; `by` who makes it.
    fn part(&self, by: &str) -> Result<PathBuf, String> {
        let dir = self.photos_dir().ok_or("photos are not kept")?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("the photo folder could not be made: {e}"))?;
        Ok(dir.join(format!("{by}.{PART}")))
    }

    /// Keeps a photo of an editor the user opened.
    fn keep_photo(&self, photo: Photo) -> Result<(), String> {
        let part = self.part("opened")?;
        save(photo.picture, &part)?;
        self.hang(&part, &photo.path, &photo.id)
    }

    fn take(&self, who: &Sitter, stop: &AtomicBool) -> Result<(), NotTaken> {
        let limit = *lock(&self.photo_limit);
        let part = self.part("asked").map_err(NotTaken::Failed)?;
        let _ = std::fs::remove_file(&part);
        let stopped = || self.stopped() || stop.load(Ordering::SeqCst);
        let taken = photograph(&self.exe, Path::new(&who.path), &who.id, &part, limit, &stopped);
        // A plugin that crashed or hung after its photo still has one.
        let whole = image::ImageReader::open(&part).ok().and_then(|r| r.with_guessed_format().ok()?.decode().ok());
        let result = match (whole, taken) {
            (_, Err(NotTaken::Stopped)) => Err(NotTaken::Stopped),
            (Some(_), _) => self.hang(&part, &who.path, &who.id).map_err(NotTaken::Failed),
            (None, Err(e)) => Err(e),
            (None, Ok(())) => Err(NotTaken::Failed("it ended before its editor was shown".into())),
        };
        let _ = std::fs::remove_file(&part);
        result
    }

    /// Photographs what is asked for, one after another.
    pub(super) fn keep_photographing(&self) {
        while !self.stopped() {
            let (who, stop) = {
                let mut s = lock(&self.inner);
                let Some(who) = s.photos.queue.pop_front() else {
                    let _ = self.wake.wait_timeout(s, RESCAN);
                    continue;
                };
                let stop = Arc::new(AtomicBool::new(false));
                s.photos.at = Some((who.clone(), stop.clone()));
                (who, stop)
            };
            let result = self.take(&who, &stop);
            let mut s = lock(&self.inner);
            s.photos.at = None;
            if let Err(NotTaken::Failed(why)) = result {
                s.photos.missed.insert(photo_key(&who.path, &who.id), why);
            }
            s.photos.done = if s.photos.queue.is_empty() { 0 } else { s.photos.done + 1 };
            s.revision += 1;
        }
    }
}

impl Scanner {
    /// Keeps the photos that arrive on `photos`, in the background.
    pub fn develop(&self, photos: mpsc::Receiver<Photo>) {
        let shared = Arc::downgrade(&self.shared);
        let work = move || {
            lower_this_thread();
            for photo in photos {
                let Some(shared) = shared.upgrade() else { return };
                // One that fails is taken the next time.
                let _ = shared.keep_photo(photo);
            }
        };
        let _ = std::thread::Builder::new().name("confluence-photos".into()).spawn(work);
    }

    /// Photographs the plugins in the files `paths`; with none, every kept
    /// plugin that has no photo and was not tried since the engine started.
    pub fn take_photos(&self, paths: &[String]) -> Result<(), String> {
        if self.shared.store.is_none() {
            return Err("this engine keeps no photos".into());
        }
        let mut s = lock(&self.shared.inner);
        let ready = |(key, e): &(&String, &Entry)| {
            s.choices.keep(key) == Keep::Kept && matches!(e.known.scan.as_ref().map(|s| &s.plugins), Some(Ok(_)))
        };
        let named: std::collections::HashSet<&String> = paths.iter().collect();
        let mut sitters: Vec<Sitter> = s
            .files
            .iter()
            .filter(|(key, _)| paths.is_empty() || named.contains(key))
            .filter(ready)
            .flat_map(|(key, e)| Inner::sitters(key, e))
            .filter(|w| {
                let photo = s.photos.of(&w.path, &w.id);
                !paths.is_empty() || (photo.stamp == 0 && photo.missed.is_none())
            })
            .collect();
        if sitters.is_empty() {
            return Err(if paths.is_empty() {
                "there is no plugin left to photograph".into()
            } else {
                "only plugins that are kept and could be read are photographed".into()
            });
        }
        sitters.retain(|w| !s.photos.queue.contains(w));
        sitters.sort_by_cached_key(|w| w.name.to_lowercase());
        for w in &sitters {
            s.photos.missed.remove(&photo_key(&w.path, &w.id));
        }
        s.photos.queue.extend(sitters);
        s.revision += 1;
        drop(s);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// Takes no more photos; the one being taken is given up.
    pub fn stop_photos(&self) {
        let mut s = lock(&self.shared.inner);
        s.photos.queue.clear();
        if let Some((_, stop)) = &s.photos.at {
            stop.store(true, Ordering::SeqCst);
        }
        s.revision += 1;
    }

    /// How long one plugin may take on request.
    pub fn set_photo_limit(&self, limit: Duration) {
        *lock(&self.shared.photo_limit) = limit;
    }
}

/// The photos of the plugins in one file, for the library: a resting one
/// keeps those it had.
pub(super) fn of_file(photos: &Photos, key: &str, e: &Entry) -> Vec<PluginPhoto> {
    Inner::sitters(key, e).iter().map(|w| photos.of(&w.path, &w.id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32) -> Picture {
        let bgrx = (0..height).flat_map(|y| (0..width).flat_map(move |x| [(x / 8) as u8, (y / 8) as u8, 200, 0]));
        Picture { width, height, bgrx: bgrx.collect() }
    }

    #[test]
    fn a_photo_is_made_no_larger_than_it_has_to_be() {
        assert_eq!(develop(picture(640, 300)).unwrap().dimensions(), (640, 300));
        assert_eq!(develop(picture(2000, 1000)).unwrap().dimensions(), (1024, 512));
        assert_eq!(develop(picture(500, 1500)).unwrap().dimensions(), (341, 1024));
        assert_eq!(develop(picture(400, 300)).unwrap().get_pixel(0, 0).0, [200, 0, 0], "red stays red");
    }

    #[test]
    fn an_empty_window_is_not_kept() {
        let blank = Picture { width: 200, height: 100, bgrx: vec![30; 200 * 100 * 4] };
        assert!(develop(blank).is_err());
    }

    #[test]
    fn photos_are_kept_by_path_and_id_and_deleting_the_folder_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let (scanner, _) = Scanner::open("none.exe".into(), Vec::new(), Some(dir.path().into()));
        let s = &scanner.shared;
        let of = |id: &str| lock(&s.inner).photos.of("C:/VST3/Verb.vst3", id).stamp;
        s.count_photos();
        let before = scanner.status().revision;
        s.keep_photo(Photo { path: r"C:\vst3\Verb.vst3".into(), id: "A".into(), picture: picture(300, 200) }).unwrap();
        assert!(of("A") > 0 && of("B") == 0);
        assert!(scanner.status().revision > before, "clients are told");
        let folder = s.photos_dir().unwrap();
        let names: Vec<String> =
            std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, [photo_file(photo_key(r"C:\VST3\Verb.vst3", "A"))]);

        // Found again by the next engine.
        std::fs::write(folder.join("notes.txt"), "not a photo").unwrap();
        let (next, _) = Scanner::open("none.exe".into(), Vec::new(), Some(dir.path().into()));
        next.shared.count_photos();
        assert_eq!(lock(&next.shared.inner).photos.taken, lock(&s.inner).photos.taken);

        std::fs::remove_dir_all(&folder).unwrap();
        s.count_photos();
        assert_eq!(of("A"), 0);
        s.keep_photo(Photo { path: "C:/VST3/Verb.vst3".into(), id: "A".into(), picture: picture(200, 120) }).unwrap();
        assert!(of("A") > 0, "the folder is made again");
    }
}
