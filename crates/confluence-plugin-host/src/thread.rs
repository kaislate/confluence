//! The plugin thread: plugins want every main-thread call on one thread, so
//! one thread owns every plugin instance (CLAP or VST3) and runs requests
//! sent to it.

use std::any::Any;
use std::collections::HashMap;
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::latency::PluginLatency;
use clack_extensions::note_ports::{NoteDialects, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_extensions::state::PluginState;
use clack_host::prelude::*;
use confluence_api::{ParamState, PluginInfo};
use confluence_core::mailbox;
use confluence_core::processor::Processor;

use crate::editor::{self, Editor, WinEvent};
use crate::host::{host_info, GuiRequests, Host, Main, Shared};
use crate::photo::{shoot, Photo};
use crate::processor::{ClapProcessor, Plays};
use crate::through::Through;
use crate::vst3;
use crate::wake::Wake;

/// How long a caller waits for the plugin thread.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Saving a state happens under the engine's lock: keep it short, and fall
/// back to the last state saved when the plugin thread is busy.
const SAVE_TIMEOUT: Duration = Duration::from_secs(1);
/// Loading can read files and allocate a lot.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the plugin thread looks for plugins asking to be called back.
const POLL: Duration = Duration::from_millis(20);
/// Parameter changes in flight to one plugin's audio side.
const PARAM_RING: usize = 1024;
/// After the host sets a parameter, the plugin's reports of it are taken as
/// echoes of the host's own changes (some plugins report every change back,
/// and a late report may carry an older value) for this long.
const ECHO_WINDOW: Duration = Duration::from_millis(500);
/// Values one plugin reports in flight to the engine.
const REPORT_RING: usize = 1024;

/// How long an editor is open before its photo is taken: by then it has drawn
/// itself.
const PHOTO_AFTER: Duration = Duration::from_millis(1_500);

/// Where a plugin file comes from.
#[derive(Clone)]
pub enum Source {
    /// A `.clap` file or a `.vst3` bundle (or module file).
    File(PathBuf),
    /// A plugin compiled into this program (tests).
    #[doc(hidden)]
    InProcess(fn() -> Result<PluginEntry, String>),
}

thread_local! {
    /// Every CLAP plugin file loaded, kept loaded until the engine exits. Many
    /// plugins do not survive being unloaded and loaded again (e.g. a window
    /// class left registered to code that is gone), so a file is loaded once.
    static ENTRIES: std::cell::RefCell<HashMap<PathBuf, PluginEntry>> = std::cell::RefCell::new(HashMap::new());
}

impl Source {
    fn clap_entry(&self) -> Result<PluginEntry, String> {
        match self {
            Source::File(p) => {
                if let Some(e) = ENTRIES.with(|m| m.borrow().get(p).cloned()) {
                    return Ok(e);
                }
                // SAFETY: loading a CLAP file runs its code; the engine only loads
                // files that passed the load check in a separate process.
                let e =
                    unsafe { PluginEntry::load(p) }.map_err(|e| format!("{} could not be loaded: {e}", p.display()))?;
                ENTRIES.with(|m| m.borrow_mut().insert(p.clone(), e.clone()));
                Ok(e)
            }
            Source::InProcess(f) => f(),
        }
    }

    fn path(&self) -> String {
        match self {
            Source::File(p) => p.display().to_string(),
            Source::InProcess(_) => "(built in)".into(),
        }
    }

    fn is_vst3(&self) -> bool {
        matches!(self, Source::File(p) if crate::is_vst3(p))
    }
}

/// A plugin loaded on the plugin thread, as the load request returns it.
struct Loaded {
    plugin: u64,
    info: PluginInfo,
    instrument: bool,
    latency: u32,
    has_editor: bool,
    editor_open: Arc<AtomicBool>,
    params: Vec<ParamState>,
    processor: Box<dyn Processor>,
    params_tx: mailbox::Sender<(u32, f64)>,
    reported_rx: mailbox::Receiver<(u32, f64)>,
}

enum Msg {
    Load { src: Source, id: String, rate: f64, block: u32, channels: u32, reply: mpsc::Sender<Result<Loaded, String>> },
    Text { plugin: u64, id: u32, value: f64, reply: mpsc::Sender<String> },
    Values { plugin: u64, reply: mpsc::Sender<Vec<(u32, f64)>> },
    SaveState { plugin: u64, reply: mpsc::Sender<Result<Vec<u8>, String>> },
    LoadState { plugin: u64, state: Vec<u8>, reply: mpsc::Sender<Result<(), String>> },
    Reclaim { plugin: u64, processor: Box<dyn Processor> },
    ShowEditor { plugin: u64, title: String, reply: mpsc::Sender<Result<(), String>> },
    HideEditor { plugin: u64, reply: mpsc::Sender<()> },
    Forget { plugin: u64 },
}

/// A handle to the plugin thread. Cloning it is cheap; the thread ends when
/// every handle (and every link) is gone.
#[derive(Clone)]
pub struct PluginThread {
    tx: mpsc::Sender<Msg>,
    wake: Arc<Wake>,
}

impl PluginThread {
    /// Starts the plugin thread.
    pub fn start() -> std::io::Result<PluginThread> {
        PluginThread::spawn(None)
    }

    /// Starts the plugin thread, which sends `photos` a picture of each editor
    /// the user opens: soon after it opened, and again as it closes.
    pub fn start_with_photos(photos: mpsc::Sender<Photo>) -> std::io::Result<PluginThread> {
        PluginThread::spawn(Some(photos))
    }

    fn spawn(photos: Option<mpsc::Sender<Photo>>) -> std::io::Result<PluginThread> {
        let (tx, rx) = mpsc::channel();
        let wake = Arc::new(Wake::new()?);
        let w = wake.clone();
        std::thread::Builder::new().name("confluence-plugins".into()).spawn(move || run(rx, w, photos))?;
        Ok(PluginThread { tx, wake })
    }

    /// Queues a request and wakes the thread.
    fn send(&self, msg: Msg) -> Result<(), mpsc::SendError<Msg>> {
        let r = self.tx.send(msg);
        self.wake.set();
        r
    }

    /// Loads plugin `id` from `src`, activated at `rate` with blocks of up to
    /// `block` frames, for a bus of `channels` channels. Returns the engine's
    /// link to it and the processor for the bus.
    pub fn load(
        &self,
        src: Source,
        id: &str,
        rate: f64,
        block: u32,
        channels: u32,
    ) -> Result<(PluginLink, Box<dyn Processor>), String> {
        let loaded =
            self.call(LOAD_TIMEOUT, |reply| Msg::Load { src, id: id.to_string(), rate, block, channels, reply })??;
        let link = PluginLink {
            thread: self.clone(),
            plugin: loaded.plugin,
            info: loaded.info,
            instrument: loaded.instrument,
            latency: loaded.latency,
            params: loaded.params,
            params_tx: loaded.params_tx,
            reported_rx: loaded.reported_rx,
            texts: Vec::new(),
            last_state: None,
            has_editor: loaded.has_editor,
            editor_open: loaded.editor_open,
            edited: Vec::new(),
            host_sets: Vec::new(),
            modulated: Vec::new(),
            quiet: Vec::new(),
            texts_stale: Vec::new(),
        };
        Ok((link, loaded.processor))
    }

    /// Takes back a processor the audio side has finished with, to deactivate
    /// its plugin on this thread. Processors that are not plugins are dropped.
    pub fn reclaim(&self, processor: Box<dyn Processor>) {
        let any: Box<dyn Any + Send> = processor;
        let sent = match any.downcast::<ClapProcessor>() {
            Ok(p) => {
                let plugin = p.plugin;
                self.send(Msg::Reclaim { plugin, processor: p })
            }
            Err(any) => match any.downcast::<vst3::Processor>() {
                Ok(p) => {
                    let plugin = p.plugin();
                    self.send(Msg::Reclaim { plugin, processor: p })
                }
                Err(_) => return,
            },
        };
        if let Err(mpsc::SendError(Msg::Reclaim { processor, .. })) = sent {
            // The plugin thread is gone; nothing can deactivate it now.
            std::mem::forget(processor);
        }
    }

    fn call<T>(&self, timeout: Duration, make: impl FnOnce(mpsc::Sender<T>) -> Msg) -> Result<T, String> {
        let (reply, rx) = mpsc::channel();
        self.send(make(reply)).map_err(|_| "the plugin thread has stopped".to_string())?;
        rx.recv_timeout(timeout).map_err(|_| "the plugin did not respond".to_string())
    }
}

/// The engine's side of one loaded plugin: its description, a cache of its
/// parameters, and the rings to and from its processor.
pub struct PluginLink {
    thread: PluginThread,
    plugin: u64,
    info: PluginInfo,
    instrument: bool,
    latency: u32,
    params: Vec<ParamState>,
    params_tx: mailbox::Sender<(u32, f64)>,
    reported_rx: mailbox::Receiver<(u32, f64)>,
    /// Texts asked of the plugin thread and not yet answered: (param, reply).
    texts: Vec<(u32, mpsc::Receiver<String>)>,
    /// The last state chunk saved, for when the plugin thread is busy.
    last_state: Option<Vec<u8>>,
    has_editor: bool,
    /// Kept up to date by the plugin thread.
    editor_open: Arc<AtomicBool>,
    /// Writable values the plugin changed itself (in its editor), not yet taken.
    edited: Vec<(u32, f64)>,
    /// Values the host sent recently: a report of one of them is an echo.
    host_sets: Vec<(u32, f64, std::time::Instant)>,
    /// Parameters moved away from their values for now, and where they are.
    modulated: Vec<(u32, f64)>,
    /// Parameters that were, until recently: the plugin may still report where
    /// it was moved to.
    quiet: Vec<(u32, std::time::Instant)>,
    /// Parameters whose text changed again while a text was being asked for.
    texts_stale: Vec<u32>,
}

impl PluginLink {
    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// Whether it is an instrument: it has no main audio input, and what comes
    /// into it goes on past it.
    pub fn is_instrument(&self) -> bool {
        self.instrument
    }

    pub fn latency(&self) -> u32 {
        self.latency
    }

    /// The plugin's parameters (hidden ones left out), with their latest values.
    pub fn params(&self) -> &[ParamState] {
        &self.params
    }

    /// Sends a new value (clamped to the parameter's range) to the plugin. One
    /// that is being modulated is only noted: the modulation goes on from it.
    pub fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
        let v = self.fit(id, value)?;
        if !self.modulated.iter().any(|(q, _)| *q == id) {
            self.send(id, v)?;
        }
        if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
            p.value = v;
        }
        self.refresh_text(id);
        Ok(())
    }

    /// Moves a parameter to `value` for now: [`params`](Self::params) goes on
    /// saying what it was set to, which `None` puts back.
    pub fn modulate(&mut self, id: u32, value: Option<f64>) -> Result<(), String> {
        let place = self.modulated.iter().position(|(q, _)| *q == id);
        match (value, place) {
            (Some(value), place) => {
                let v = self.fit(id, value)?;
                self.send(id, v)?;
                match place {
                    Some(i) => self.modulated[i].1 = v,
                    None => self.modulated.push((id, v)),
                }
            }
            (None, Some(i)) => {
                if let Some(own) = self.params.iter().find(|p| p.id == id).map(|p| p.value) {
                    self.send(id, own)?;
                }
                self.modulated.swap_remove(i);
                self.quiet.push((id, std::time::Instant::now()));
            }
            (None, None) => {}
        }
        Ok(())
    }

    /// `value` as parameter `id` can take it, if it can be set at all.
    fn fit(&self, id: u32, value: f64) -> Result<f64, String> {
        let name = &self.info.name;
        let Some(p) = self.params.iter().find(|p| p.id == id) else {
            return Err(format!("{name} has no parameter {id}"));
        };
        if p.read_only {
            return Err(format!("{name}'s {} cannot be set", p.name));
        }
        let v = value.clamp(p.min, p.max);
        Ok(if p.stepped { v.round() } else { v })
    }

    /// Queues a value for the audio side.
    fn send(&mut self, id: u32, v: f64) -> Result<(), String> {
        let sent = self.params_tx.try_send((id, v));
        sent.map_err(|_| format!("{} is not taking changes this fast", self.info.name))?;
        self.host_sets.retain(|(_, _, at)| at.elapsed() < ECHO_WINDOW);
        self.host_sets.push((id, v, std::time::Instant::now()));
        Ok(())
    }

    /// Takes in values the plugin reported itself, and texts the plugin thread
    /// has answered. True if anything shown changed.
    pub fn poll(&mut self) -> bool {
        let mut shown = false;
        let mut answered = Vec::new();
        self.texts.retain(|(id, rx)| match rx.try_recv() {
            Ok(text) => {
                answered.push((*id, text));
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        for (id, text) in answered {
            if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
                if p.text != text {
                    p.text = text;
                    shown = true;
                }
            }
            // The value moved again while its text was asked for: ask again.
            if let Some(i) = self.texts_stale.iter().position(|q| *q == id) {
                self.texts_stale.swap_remove(i);
                self.refresh_text(id);
            }
        }
        let mut changed = Vec::new();
        self.host_sets.retain(|(_, _, at)| at.elapsed() < ECHO_WINDOW);
        self.quiet.retain(|(_, at)| at.elapsed() < ECHO_WINDOW);
        while let Some((id, value)) = self.reported_rx.try_recv() {
            // Not the user's doing, whatever the plugin made of the value sent.
            if self.modulated.iter().any(|(q, _)| *q == id) || self.quiet.iter().any(|(q, _)| *q == id) {
                continue;
            }
            let echo = self
                .host_sets
                .iter()
                .any(|(q, sent, _)| *q == id && (value - sent).abs() <= 1e-6 * sent.abs().max(1.0));
            if echo {
                continue; // a value the host sent: its own change coming back
            }
            if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
                if p.value != value {
                    p.value = value;
                    if !changed.contains(&id) {
                        changed.push(id);
                    }
                    if !p.read_only {
                        self.edited.retain(|(q, _)| *q != id);
                        self.edited.push((id, value));
                    }
                }
            }
        }
        for id in &changed {
            self.refresh_text(*id);
        }
        shown || !changed.is_empty()
    }

    /// Whether the plugin has an editor of its own.
    pub fn has_editor(&self) -> bool {
        self.has_editor
    }

    /// Whether its editor is open now.
    pub fn editor_open(&self) -> bool {
        self.editor_open.load(Ordering::Acquire)
    }

    /// Opens the plugin's editor in a window titled `title`, or brings it to
    /// the front if it is open.
    pub fn show_editor(&mut self, title: &str) -> Result<(), String> {
        if !self.has_editor {
            return Err(format!("{} has no editor", self.info.name));
        }
        let (plugin, title) = (self.plugin, title.to_string());
        self.thread.call(REPLY_TIMEOUT, |reply| Msg::ShowEditor { plugin, title, reply })?
    }

    /// Closes the plugin's editor, if open.
    pub fn hide_editor(&mut self) {
        let plugin = self.plugin;
        let _ = self.thread.call(REPLY_TIMEOUT, |reply| Msg::HideEditor { plugin, reply });
    }

    /// Values the plugin changed itself (in its editor) since the last call,
    /// writable parameters only, newest value per parameter.
    pub fn take_edited(&mut self) -> Vec<(u32, f64)> {
        std::mem::take(&mut self.edited)
    }

    /// True while texts asked of the plugin are still on their way.
    pub fn texts_pending(&self) -> bool {
        !self.texts.is_empty()
    }

    /// The plugin's state chunk. If the plugin thread does not answer soon
    /// (it may be loading another plugin), the last state saved is returned.
    pub fn save_state(&mut self) -> Result<Vec<u8>, String> {
        let plugin = self.plugin;
        match self.thread.call(SAVE_TIMEOUT, |reply| Msg::SaveState { plugin, reply }) {
            Ok(Ok(state)) => {
                self.last_state = Some(state.clone());
                Ok(state)
            }
            Ok(Err(e)) => Err(e),
            Err(e) => self.last_state.clone().ok_or(e),
        }
    }

    /// Loads a state chunk, then re-reads every value.
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        let plugin = self.plugin;
        let state = state.to_vec();
        self.thread.call(REPLY_TIMEOUT, |reply| Msg::LoadState { plugin, state, reply })??;
        let values = self.thread.call(REPLY_TIMEOUT, |reply| Msg::Values { plugin, reply })?;
        for (id, value) in values {
            if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
                p.value = value;
            }
            self.refresh_text(id);
        }
        // The state moved these back: they go on from where they were.
        for (id, at) in self.modulated.clone() {
            self.send(id, at)?;
        }
        Ok(())
    }

    /// Asks the plugin how it shows a parameter's value; until it answers
    /// (collected by `poll`), the number is shown.
    fn refresh_text(&mut self, id: u32) {
        let Some(p) = self.params.iter_mut().find(|p| p.id == id) else { return };
        let value = p.value;
        p.text = format!("{value:.2}");
        // One question at a time per parameter (a morph moves values every
        // tick): the answer's arrival asks again if the value moved meanwhile.
        if self.texts.iter().any(|(q, _)| *q == id) {
            if !self.texts_stale.contains(&id) {
                self.texts_stale.push(id);
            }
            return;
        }
        let (reply, rx) = mpsc::channel();
        if self.thread.send(Msg::Text { plugin: self.plugin, id, value, reply }).is_ok() {
            self.texts.push((id, rx));
        }
    }
}

impl Drop for PluginLink {
    fn drop(&mut self) {
        let _ = self.thread.send(Msg::Forget { plugin: self.plugin });
    }
}

/// What the plugin thread owns for one loaded plugin, whichever format it
/// came from.
pub(crate) trait Hosted {
    fn text(&mut self, id: u32, value: f64) -> Option<String>;
    fn values(&mut self) -> Vec<(u32, f64)>;
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    fn load_state(&mut self, state: &[u8]) -> Result<(), String>;
    fn open_editor(&mut self, plugin: u64, title: &str) -> Result<(), String>;
    fn close_editor(&mut self);
    /// The window its editor is in, if that is one of ours.
    fn window(&self) -> Option<isize>;
    fn editor_resized(&mut self, width: u32, height: u32);
    /// Serves callbacks and window requests; called every pass.
    fn idle(&mut self);
    /// Deactivates the plugin once its processor is back.
    fn reclaim(&mut self, processor: Box<dyn Processor>);
}

/// One instance and what still refers to it.
struct Slot {
    hosted: Box<dyn Hosted>,
    /// A link (engine side) still refers to it.
    linked: bool,
    /// Its processor is out on the audio side.
    processing: bool,
    /// The plugin's file and id.
    from: (String, String),
    /// The editor window last seen, and when it is to be photographed.
    seen: Option<(isize, Option<Instant>)>,
}

impl Slot {
    fn new(hosted: Box<dyn Hosted>, info: &PluginInfo) -> Slot {
        let from = (info.path.clone(), info.id.clone());
        Slot { hosted, linked: true, processing: true, from, seen: None }
    }

    /// Photographs an editor that has been open for a moment.
    fn photograph_when_due(&mut self, photos: &mpsc::Sender<Photo>) {
        let window = self.hosted.window();
        if window != self.seen.map(|s| s.0) {
            self.seen = window.map(|w| (w, Some(Instant::now() + PHOTO_AFTER)));
        }
        if let Some((window, Some(due))) = self.seen {
            // While it is minimized it waits.
            if Instant::now() >= due && self.photograph(window, photos) {
                self.seen = Some((window, None));
            }
        }
    }

    fn photograph(&self, window: isize, photos: &mpsc::Sender<Photo>) -> bool {
        let Some(picture) = shoot(window) else { return false };
        let (path, id) = self.from.clone();
        let _ = photos.send(Photo { path, id, picture });
        true
    }

    /// Closes the editor, with a last photo of it.
    fn close_editor(&mut self, photos: Option<&mpsc::Sender<Photo>>) {
        // One closed again at once has not drawn itself yet.
        let drawn = |due: Option<Instant>| due.is_none_or(|d| Instant::now() + PHOTO_AFTER / 2 >= d);
        if let (Some(photos), Some((window, due))) = (photos, self.seen.take()) {
            if drawn(due) && self.hosted.window() == Some(window) {
                self.photograph(window, photos);
            }
        }
        self.hosted.close_editor();
    }
}

/// The CLAP half of a slot.
struct ClapSlot {
    instance: PluginInstance<Host>,
    callback: Arc<AtomicBool>,
    gui: Arc<GuiRequests>,
    editor: Option<Editor>,
    editor_open: Arc<AtomicBool>,
    name: String,
}

impl Hosted for ClapSlot {
    fn text(&mut self, id: u32, value: f64) -> Option<String> {
        text(&mut self.instance, id, value)
    }

    fn values(&mut self) -> Vec<(u32, f64)> {
        values(&mut self.instance)
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        save_state(&mut self.instance)
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        load_state(&mut self.instance, state)
    }

    fn open_editor(&mut self, plugin: u64, title: &str) -> Result<(), String> {
        match &self.editor {
            Some(ed) => {
                editor::front(&mut self.instance, ed);
                Ok(())
            }
            None => editor::open(&mut self.instance, plugin, title, &self.name).map(|ed| {
                self.editor = Some(ed);
                self.editor_open.store(true, Ordering::Release);
            }),
        }
    }

    fn close_editor(&mut self) {
        if let Some(ed) = self.editor.take() {
            editor::close(&mut self.instance, ed);
        }
        self.editor_open.store(false, Ordering::Release);
    }

    fn window(&self) -> Option<isize> {
        self.editor.as_ref().and_then(Editor::window)
    }

    fn editor_resized(&mut self, width: u32, height: u32) {
        if let Some(ed) = &self.editor {
            editor::user_resized(&mut self.instance, ed, width, height);
        }
    }

    fn idle(&mut self) {
        let resize = self.gui.resize.lock().ok().and_then(|mut r| r.take());
        let closed = self.gui.closed.lock().ok().and_then(|mut c| c.take());
        let show = self.gui.show.swap(false, Ordering::AcqRel);
        let hide = self.gui.hide.swap(false, Ordering::AcqRel);
        if let Some(ed) = &self.editor {
            if let Some((w, h)) = resize {
                editor::plugin_resized(ed, w, h);
            }
            if show || hide {
                editor::plugin_visibility(ed, show);
            }
        }
        if closed.is_some() {
            // A floating editor closed by the user: release it (destroy is
            // safe even if the plugin already did).
            self.close_editor();
        }
        if self.callback.swap(false, Ordering::AcqRel) {
            self.instance.call_on_main_thread_callback();
        }
    }

    fn reclaim(&mut self, processor: Box<dyn Processor>) {
        let any: Box<dyn Any + Send> = processor;
        if let Ok(mut p) = any.downcast::<ClapProcessor>() {
            if let Some(audio) = p.audio.take() {
                let stopped = audio.into_stopped();
                self.instance.deactivate(stopped);
            }
        }
    }
}

/// The VST3 half of a slot.
struct Vst3Slot {
    instance: vst3::Instance,
}

impl Hosted for Vst3Slot {
    fn text(&mut self, id: u32, value: f64) -> Option<String> {
        self.instance.text(id, value)
    }

    fn values(&mut self) -> Vec<(u32, f64)> {
        self.instance.values()
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.instance.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.instance.load_state(state)
    }

    fn open_editor(&mut self, plugin: u64, title: &str) -> Result<(), String> {
        self.instance.open_editor(plugin, title)
    }

    fn close_editor(&mut self) {
        self.instance.close_editor();
    }

    fn window(&self) -> Option<isize> {
        self.instance.window()
    }

    fn editor_resized(&mut self, width: u32, height: u32) {
        self.instance.resize_editor(width, height);
    }

    fn idle(&mut self) {
        self.instance.idle();
    }

    fn reclaim(&mut self, processor: Box<dyn Processor>) {
        let any: Box<dyn Any + Send> = processor;
        if let Ok(p) = any.downcast::<vst3::Processor>() {
            drop(p);
            self.instance.deactivate();
        }
    }
}

fn run(rx: mpsc::Receiver<Msg>, wake: Arc<Wake>, photos: Option<mpsc::Sender<Photo>>) {
    #[cfg(windows)]
    let _com = Com::init();
    #[cfg(windows)]
    windows_setup();
    let mut plugins: HashMap<u64, Slot> = HashMap::new();
    let mut next = 1u64;
    loop {
        wait(&wake);
        #[cfg(windows)]
        pump_messages();
        loop {
            match rx.try_recv() {
                Ok(msg) => handle(msg, &mut plugins, &mut next, photos.as_ref()),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The engine is exiting. Editors close first. A processor
                    // may still be running on the audio thread: destroying its
                    // instance now could crash it, so those instances are left
                    // for the process exit.
                    for (_, mut slot) in plugins.drain() {
                        slot.close_editor(None);
                        if slot.processing {
                            std::mem::forget(slot.hosted);
                        }
                    }
                    return;
                }
            }
        }
        for ev in editor::take_events() {
            match ev {
                WinEvent::Close(id) => {
                    if let Some(slot) = plugins.get_mut(&id) {
                        slot.close_editor(photos.as_ref());
                    }
                }
                WinEvent::Resize(id, w, h) => {
                    if let Some(slot) = plugins.get_mut(&id) {
                        slot.hosted.editor_resized(w, h);
                    }
                }
            }
        }
        for slot in plugins.values_mut() {
            slot.hosted.idle();
            if let Some(photos) = &photos {
                slot.photograph_when_due(photos);
            }
        }
    }
}

/// Waits for a request, a window message, or the callback poll interval.
#[cfg(windows)]
pub(crate) fn wait(wake: &Wake) {
    use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT};
    // SAFETY: one valid event handle; a timeout, not an infinite wait. With
    // MWMO_INPUTAVAILABLE, messages left in the queue by a bounded pump wake
    // it at once.
    let _ = unsafe {
        MsgWaitForMultipleObjectsEx(Some(&[wake.handle()]), POLL.as_millis() as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
    };
}

#[cfg(not(windows))]
pub(crate) fn wait(_wake: &Wake) {
    std::thread::sleep(Duration::from_millis(1));
}

/// At most this many window messages per pass of the loop...
#[cfg(windows)]
const PUMP_MESSAGES: usize = 256;
/// ...or this long: an editor that never lets its queue empty (one that
/// reposts messages to itself) must not keep requests and callbacks waiting.
#[cfg(windows)]
const PUMP_TIME: Duration = Duration::from_millis(10);

/// Runs the window messages waiting for this thread (plugin editors), within
/// a bound; the rest wait for the next pass.
#[cfg(windows)]
pub(crate) fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
    let started = std::time::Instant::now();
    let mut msg = MSG::default();
    for _ in 0..PUMP_MESSAGES {
        // SAFETY: standard message loop on this thread's own queue.
        unsafe {
            if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                return;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if started.elapsed() >= PUMP_TIME {
            return;
        }
    }
}

/// Editor windows follow each monitor's scale.
#[cfg(windows)]
pub(crate) fn windows_setup() {
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    // SAFETY: affects only this thread.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// COM for the plugin thread, where plugin instances are made: some plugins
/// use it while initializing or for their editors. Balanced on drop.
#[cfg(windows)]
pub(crate) struct Com(bool);

#[cfg(windows)]
impl Com {
    pub(crate) fn init() -> Com {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // SAFETY: initialized once on this thread and uninitialized by the Drop.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Com(result.is_ok())
    }
}

#[cfg(windows)]
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balanced with the successful init.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// Removes a plugin's slot: its editor closes first.
fn remove(plugins: &mut HashMap<u64, Slot>, plugin: u64) {
    if let Some(mut slot) = plugins.remove(&plugin) {
        slot.close_editor(None);
    }
}

fn handle(msg: Msg, plugins: &mut HashMap<u64, Slot>, next: &mut u64, photos: Option<&mpsc::Sender<Photo>>) {
    match msg {
        Msg::Load { src, id, rate, block, channels, reply } => {
            let plugin = *next;
            *next += 1;
            let _ = reply.send(load(plugin, &src, &id, rate, block, channels, plugins));
        }
        Msg::Text { plugin, id, value, reply } => {
            let text = plugins.get_mut(&plugin).and_then(|s| s.hosted.text(id, value));
            let _ = reply.send(text.unwrap_or_else(|| format!("{value:.3}")));
        }
        Msg::Values { plugin, reply } => {
            let values = plugins.get_mut(&plugin).map(|s| s.hosted.values()).unwrap_or_default();
            let _ = reply.send(values);
        }
        Msg::SaveState { plugin, reply } => {
            let r = match plugins.get_mut(&plugin) {
                Some(s) => s.hosted.save_state(),
                None => Err("the plugin is gone".into()),
            };
            let _ = reply.send(r);
        }
        Msg::LoadState { plugin, state, reply } => {
            let r = match plugins.get_mut(&plugin) {
                Some(s) => s.hosted.load_state(&state),
                None => Err("the plugin is gone".into()),
            };
            let _ = reply.send(r);
        }
        Msg::Reclaim { plugin, processor } => {
            if let Some(slot) = plugins.get_mut(&plugin) {
                slot.hosted.reclaim(processor);
                slot.processing = false;
                if !slot.linked {
                    remove(plugins, plugin);
                }
            }
        }
        Msg::ShowEditor { plugin, title, reply } => {
            let r = match plugins.get_mut(&plugin) {
                Some(slot) => slot.hosted.open_editor(plugin, &title),
                None => Err("the plugin is gone".into()),
            };
            let _ = reply.send(r);
        }
        Msg::HideEditor { plugin, reply } => {
            if let Some(slot) = plugins.get_mut(&plugin) {
                slot.close_editor(photos);
            }
            let _ = reply.send(());
        }
        Msg::Forget { plugin } => {
            if let Some(slot) = plugins.get_mut(&plugin) {
                slot.linked = false;
                // Nothing can ask for the editor any more.
                slot.close_editor(photos);
                if !slot.processing {
                    remove(plugins, plugin);
                }
            }
        }
    }
}

fn load(
    plugin: u64,
    src: &Source,
    id: &str,
    rate: f64,
    block: u32,
    channels: u32,
    plugins: &mut HashMap<u64, Slot>,
) -> Result<Loaded, String> {
    if src.is_vst3() {
        load_vst3(plugin, src, id, rate, block, channels, plugins)
    } else {
        load_clap(plugin, src, id, rate, block, channels, plugins)
    }
}

/// A CLAP plugin that was made and not started, and what describes it.
fn open_clap(src: &Source, id: &str) -> Result<(ClapSlot, PluginInfo), String> {
    let entry = src.clap_entry()?;
    let factory = entry.get_plugin_factory().ok_or_else(|| format!("{} has no plugins", src.path()))?;
    let descriptor = factory
        .plugin_descriptors()
        .find(|d| d.id().is_some_and(|i| i.to_bytes() == id.as_bytes()))
        .ok_or_else(|| format!("{} has no plugin {id}", src.path()))?;
    let text = |s: Option<&std::ffi::CStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let info = PluginInfo {
        path: src.path(),
        id: id.to_string(),
        name: text(descriptor.name()),
        vendor: text(descriptor.vendor()),
        version: text(descriptor.version()),
    };
    let cid = CString::new(id).map_err(|e| e.to_string())?;
    let callback = Arc::new(AtomicBool::new(false));
    let gui = Arc::new(GuiRequests::default());
    let (flag, requests) = (callback.clone(), gui.clone());
    let instance = PluginInstance::<Host>::new(
        move |_| Shared { callback: flag, gui: requests },
        |_| Main,
        &entry,
        &cid,
        &host_info()?,
    )
    .map_err(|e| format!("{} could not start: {e}", info.name))?;
    let editor_open = Arc::new(AtomicBool::new(false));
    let name = info.name.clone();
    Ok((ClapSlot { instance, callback, gui, editor: None, editor_open, name }, info))
}

/// A plugin to open the editor of, and nothing else: one that takes no sound
/// in, or does not run at this rate, has a face as well.
pub(crate) fn make_for_photo(src: &Source, id: &str) -> Result<Box<dyn Hosted>, String> {
    match src {
        Source::File(path) if src.is_vst3() => Ok(Box::new(Vst3Slot { instance: vst3::Instance::open(1, path, id)? })),
        _ => Ok(Box::new(open_clap(src, id)?.0)),
    }
}

fn load_clap(
    plugin: u64,
    src: &Source,
    id: &str,
    rate: f64,
    block: u32,
    channels: u32,
    plugins: &mut HashMap<u64, Slot>,
) -> Result<Loaded, String> {
    let (mut slot, info) = open_clap(src, id)?;
    let instance = &mut slot.instance;
    let (ins, outs, main_in) = ports(instance);
    // An effect may forget to say which input is its main one.
    let instrument = ins.is_empty() || (!main_in && says_instrument(src, id));
    if outs.is_empty() {
        return Err("this plugin has no audio output".into());
    }
    let params = list_params(instance);
    let config = PluginAudioConfiguration { sample_rate: rate, min_frames_count: 1, max_frames_count: block };
    let stopped = instance.activate(|_, _| (), config).map_err(|e| format!("{} could not start: {e}", info.name))?;
    let latency = {
        let handle = instance.plugin_handle();
        let ext: Option<PluginLatency> = handle.get_extension();
        ext.map(|l| l.get(&handle)).unwrap_or(0)
    };
    let (params_tx, params_rx) = mailbox::channel(PARAM_RING);
    let (reported_tx, reported_rx) = mailbox::channel(REPORT_RING);
    let plays = if instrument { note_port(instance) } else { Plays::Effect };
    let through = Through::new(if instrument { channels as usize } else { 0 }, latency);
    let has_editor = editor::has_editor(instance);
    let editor_open = slot.editor_open.clone();
    let processor = ClapProcessor::new(
        plugin,
        stopped.into(),
        &ins,
        &outs,
        plays,
        through,
        block as usize,
        params_rx,
        reported_tx,
        editor_open.clone(),
    );
    plugins.insert(plugin, Slot::new(Box::new(slot), &info));
    Ok(Loaded {
        plugin,
        info,
        instrument,
        latency,
        has_editor,
        editor_open,
        params,
        processor: Box::new(processor),
        params_tx,
        reported_rx,
    })
}

fn load_vst3(
    plugin: u64,
    src: &Source,
    id: &str,
    rate: f64,
    block: u32,
    channels: u32,
    plugins: &mut HashMap<u64, Slot>,
) -> Result<Loaded, String> {
    let Source::File(path) = src else { return Err("VST3 plugins are loaded from files".into()) };
    let (params_tx, params_rx) = mailbox::channel(PARAM_RING);
    let (reported_tx, reported_rx) = mailbox::channel(REPORT_RING);
    let (instance, mut processor) =
        vst3::Instance::create(plugin, path, id, rate, block, channels, params_rx, reported_tx)?;
    processor.set_plugin(plugin);
    let info = instance.api_info.clone();
    let instrument = instance.buses.instrument;
    let latency = instance.latency;
    let has_editor = instance.has_editor;
    let editor_open = instance.editor_open.clone();
    let params = instance.params.clone();
    plugins.insert(plugin, Slot::new(Box::new(Vst3Slot { instance }), &info));
    Ok(Loaded {
        plugin,
        info,
        instrument,
        latency,
        has_editor,
        editor_open,
        params,
        processor: Box::new(processor),
        params_tx,
        reported_rx,
    })
}

/// Channel counts of the plugin's input and output ports, and whether one of
/// the inputs is its main one.
fn ports(instance: &mut PluginInstance<Host>) -> (Vec<u32>, Vec<u32>, bool) {
    let handle = instance.plugin_handle();
    let Some(ext) = handle.get_extension::<PluginAudioPorts>() else { return (Vec::new(), Vec::new(), false) };
    let mut main_in = false;
    let mut side = |is_input: bool| {
        let mut buf = AudioPortInfoBuffer::default();
        (0..ext.count(&handle, is_input))
            .filter_map(|i| {
                let p = ext.get(&handle, i, is_input, &mut buf)?;
                main_in |= is_input && p.flags.contains(AudioPortFlags::IS_MAIN);
                Some(p.channel_count)
            })
            .collect::<Vec<u32>>()
    };
    let (ins, outs) = (side(true), side(false));
    (ins, outs, main_in)
}

/// Whether the plugin describes itself as an instrument.
fn says_instrument(src: &Source, id: &str) -> bool {
    let Ok(entry) = src.clap_entry() else { return false };
    let Some(factory) = entry.get_plugin_factory() else { return false };
    let found = factory.plugin_descriptors().find(|d| d.id().is_some_and(|i| i.to_bytes() == id.as_bytes()));
    found.is_some_and(|d| d.features().any(|f| f == clack_host::plugin::features::INSTRUMENT))
}

/// What an instrument's first note port takes. One without a port is sent
/// notes all the same.
fn note_port(instance: &mut PluginInstance<Host>) -> Plays {
    let handle = instance.plugin_handle();
    let mut buf = NotePortInfoBuffer::new();
    let port = handle.get_extension::<PluginNotePorts>().and_then(|ext| ext.get(&handle, 0, true, &mut buf));
    let takes = port.map_or(NoteDialects::CLAP, |p| p.supported_dialects);
    let midi = takes.contains(NoteDialects::MIDI);
    Plays::Instrument { notes: takes.contains(NoteDialects::CLAP) || !midi, midi }
}

fn list_params(instance: &mut PluginInstance<Host>) -> Vec<ParamState> {
    let mut out = Vec::new();
    let handle = instance.plugin_handle();
    let Some(ext) = handle.get_extension::<PluginParams>() else { return out };
    let mut buf = ParamInfoBuffer::new();
    for i in 0..ext.count(&handle) {
        let Some(p) = ext.get_info(&handle, i, &mut buf) else { continue };
        if p.flags.contains(ParamInfoFlags::IS_HIDDEN) {
            continue;
        }
        let id = p.id.get();
        let value = ext.get_value(&handle, p.id).unwrap_or(p.default_value);
        let mut text_buf = [0u8; 128];
        let text = ext
            .value_to_text(&handle, p.id, value, &mut text_buf)
            .ok()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_else(|| format!("{value:.3}"));
        out.push(ParamState {
            id,
            name: String::from_utf8_lossy(p.name).into_owned(),
            module: String::from_utf8_lossy(p.module).into_owned(),
            min: p.min_value,
            max: p.max_value,
            default: p.default_value,
            value,
            text,
            stepped: p.flags.contains(ParamInfoFlags::IS_STEPPED),
            read_only: p.flags.contains(ParamInfoFlags::IS_READONLY),
        });
    }
    out
}

fn text(instance: &mut PluginInstance<Host>, id: u32, value: f64) -> Option<String> {
    let handle = instance.plugin_handle();
    let ext = handle.get_extension::<PluginParams>()?;
    let mut buf = [0u8; 128];
    ext.value_to_text(&handle, ClapId::new(id), value, &mut buf).ok().map(|b| String::from_utf8_lossy(b).into_owned())
}

fn values(instance: &mut PluginInstance<Host>) -> Vec<(u32, f64)> {
    let handle = instance.plugin_handle();
    let Some(ext) = handle.get_extension::<PluginParams>() else { return Vec::new() };
    let mut buf = ParamInfoBuffer::new();
    (0..ext.count(&handle))
        .filter_map(|i| {
            let id = ext.get_info(&handle, i, &mut buf)?.id;
            Some((id.get(), ext.get_value(&handle, id)?))
        })
        .collect()
}

fn save_state(instance: &mut PluginInstance<Host>) -> Result<Vec<u8>, String> {
    let handle = instance.plugin_handle();
    let ext = handle.get_extension::<PluginState>().ok_or("this plugin cannot save its state")?;
    let mut out = Vec::new();
    ext.save(&handle, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn load_state(instance: &mut PluginInstance<Host>, state: &[u8]) -> Result<(), String> {
    let handle = instance.plugin_handle();
    let ext = handle.get_extension::<PluginState>().ok_or("this plugin cannot load a state")?;
    let mut reader = state;
    ext.load(&handle, &mut reader).map_err(|e| e.to_string())
}
