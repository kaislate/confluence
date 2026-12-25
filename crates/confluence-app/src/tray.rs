//! The tray icon and the global hotkeys. Both live on a thread of their own
//! with a hidden window: Windows runs a popup menu in a loop that blocks its
//! thread, and the window's thread must never wait for that. What the thread
//! should show and hold goes in as a [`Wanted`]; what the user did comes out
//! as [`Event`]s.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::hotkeys::{Action, Binding, Bound, Chord};

/// What the user did, or what became of something wanted.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Bring the window up.
    Show,
    Do(Action),
    Quit,
    /// Stop the engine too.
    StopAndQuit,
    /// The icon is in the tray, or could not be put there.
    Icon(bool),
    /// What Windows said to each wanted chord.
    Bound(HashMap<Chord, Bound>),
}

/// What the tray's menu offers and which chords are to be held.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// The engine's scenes, and whether each is the current one.
    pub scenes: Vec<(String, bool)>,
    /// There is an engine to ask.
    pub live: bool,
    pub bindings: Vec<Binding>,
}

/// A line of the tray's menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// Its number, its text, and whether it is ticked.
    Item(usize, String, bool),
    /// Greyed out.
    Note(&'static str),
    Rule,
}

const SHOW: usize = 1;
const QUIT: usize = 2;
const STOP: usize = 3;
const PANIC: usize = 4;
const FIRST_SCENE: usize = 100;

/// `text` as a menu shows it: `&` would underline a letter, a tab would push
/// the rest to the right.
fn menu_text(text: &str) -> String {
    text.replace('&', "&&").replace(['\t', '\n', '\r', '\0'], " ")
}

pub fn menu(w: &Wanted) -> Vec<Entry> {
    let mut out = vec![Entry::Item(SHOW, "Show Confluence".into(), false), Entry::Rule];
    match (w.live, w.scenes.is_empty()) {
        (false, _) => out.push(Entry::Note("Engine not running")),
        (true, true) => out.push(Entry::Note("No scenes yet")),
        (true, false) => {
            out.push(Entry::Note("Recall a scene"));
            let scene = |(i, (name, on)): (usize, &(String, bool))| Entry::Item(FIRST_SCENE + i, menu_text(name), *on);
            out.extend(w.scenes.iter().enumerate().map(scene));
        }
    }
    if w.live {
        out.extend([
            Entry::Rule,
            Entry::Item(PANIC, crate::hotkeys::PANIC.into(), false),
            Entry::Item(QUIT, "Quit (audio keeps running)".into(), false),
            Entry::Item(STOP, "Stop the audio and quit".into(), false),
        ]);
    } else {
        out.extend([Entry::Rule, Entry::Item(QUIT, "Quit".into(), false)]);
    }
    out
}

/// What choosing line `id` of [`menu`]`(w)` means.
pub fn chosen(w: &Wanted, id: usize) -> Option<Event> {
    match id {
        SHOW => Some(Event::Show),
        QUIT => Some(Event::Quit),
        STOP => Some(Event::StopAndQuit),
        PANIC => Some(Event::Do(Action::Panic)),
        _ => {
            let (name, _) = w.scenes.get(id.checked_sub(FIRST_SCENE)?)?;
            Some(Event::Do(Action::Scene(name.clone())))
        }
    }
}

/// The icon, `n` pixels square, as straight RGBA rows: two streams, blue and
/// amber, that meet and run on as one.
pub fn icon(n: usize) -> Vec<u8> {
    const SUB: usize = 4;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let mut sum = [0.0f32; 4];
            for s in 0..SUB * SUB {
                let at = |i: usize, sub: usize| (i as f32 + (sub as f32 + 0.5) / SUB as f32) / n as f32;
                let (u, v) = (at(x, s % SUB), at(y, s / SUB));
                // The two streams close on the middle by two thirds across.
                let t = (u / 0.62).min(1.0);
                let apart = 0.30 * (1.0 - t * t * (3.0 - 2.0 * t));
                let near = |c: f32, w: f32| (v - c).abs() < w && (0.04..0.96).contains(&u);
                let merged = 0.10 + 0.06 * t;
                let colour = if near(0.5 - apart, merged) {
                    [79.0, 143.0, 230.0]
                } else if near(0.5 + apart, merged) {
                    [243.0, 176.0, 61.0]
                } else {
                    continue;
                };
                for (a, b) in sum.iter_mut().zip([colour[0], colour[1], colour[2], 1.0]) {
                    *a += b;
                }
            }
            if sum[3] > 0.0 {
                let i = (y * n + x) * 4;
                for k in 0..3 {
                    px[i + k] = (sum[k] / sum[3]).round() as u8;
                }
                px[i + 3] = (sum[3] / (SUB * SUB) as f32 * 255.0).round() as u8;
            }
        }
    }
    px
}

/// The window's end of the tray thread.
pub struct Link {
    sent: Option<Wanted>,
    inbox: Receiver<Event>,
    #[cfg(windows)]
    thread: Option<win::Thread>,
}

impl Link {
    /// Starts the thread. `wake` is called after each event, on that thread.
    #[cfg(windows)]
    pub fn start(wake: impl Fn() + Send + 'static) -> Link {
        let (out, inbox) = channel();
        let thread = win::Thread::start(out, Box::new(wake));
        Link { sent: None, inbox, thread }
    }

    #[cfg(not(windows))]
    pub fn start(_wake: impl Fn() + Send + 'static) -> Link {
        Link::detached().0
    }

    /// A link with no thread: the caller plays Windows' part (tests).
    pub fn detached() -> (Link, Sender<Event>) {
        let (out, inbox) = channel();
        let link = Link {
            sent: None,
            inbox,
            #[cfg(windows)]
            thread: None,
        };
        (link, out)
    }

    /// Makes the menu and the held chords these. Never waits.
    pub fn want(&mut self, wanted: Wanted) {
        if self.sent.as_ref() == Some(&wanted) {
            return;
        }
        #[cfg(windows)]
        if let Some(t) = &self.thread {
            t.want(wanted.clone());
        }
        self.sent = Some(wanted);
    }

    /// What was last asked for (for tests).
    pub fn wanted(&self) -> Option<&Wanted> {
        self.sent.as_ref()
    }

    pub fn events(&self) -> Vec<Event> {
        self.inbox.try_iter().collect()
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
        NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DestroyWindow, DispatchMessageW, EndMenu, GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu, HICON, HMENU,
        MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    use super::{chosen, icon, menu, Entry, Event, Wanted};
    use crate::hotkeys::{Action, Bound, Chord};

    /// The icon was used.
    const ON_ICON: u32 = WM_APP + 1;
    /// `Shared::wanted` changed.
    const ON_WANTED: u32 = WM_APP + 2;
    /// Take everything down.
    const ON_STOP: u32 = WM_APP + 3;
    /// `NIN_SELECT` from the keyboard (NIN_SELECT | NINF_KEY).
    const KEY_SELECT: u32 = NIN_SELECT | 1;
    /// The largest hotkey id an application may use.
    const LAST_ID: i32 = 0xBFFF;

    #[derive(Default)]
    struct Shared {
        wanted: Mutex<Wanted>,
        /// The thread's window, 0 while there is none.
        hwnd: AtomicIsize,
        stop: AtomicBool,
    }

    impl Shared {
        fn post(&self, msg: u32) {
            let h = self.hwnd.load(SeqCst);
            if h != 0 {
                // SAFETY: posting to a window handle, valid or not, touches no memory of ours; a window
                // already gone only makes it fail.
                let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    pub struct Thread {
        shared: Arc<Shared>,
        done: Receiver<()>,
    }

    impl Thread {
        pub fn start(out: Sender<Event>, wake: Box<dyn Fn() + Send>) -> Option<Thread> {
            let shared = Arc::new(Shared::default());
            let (finished, done) = channel::<()>();
            let theirs = shared.clone();
            let run = move || {
                let _finished = finished; // dropped, and so heard, when the thread ends
                run(theirs, out, wake);
            };
            std::thread::Builder::new().name("tray".into()).spawn(run).ok()?;
            Some(Thread { shared, done })
        }

        /// Stores first, then posts: a thread still opening its window reads
        /// the store after it has published the handle, so neither misses.
        pub fn want(&self, wanted: Wanted) {
            if let Ok(mut w) = self.shared.wanted.lock() {
                *w = wanted;
            }
            self.shared.post(ON_WANTED);
        }
    }

    impl Drop for Thread {
        fn drop(&mut self) {
            self.shared.stop.store(true, SeqCst);
            self.shared.post(ON_STOP);
            // Until the icon and the hotkeys are gone, but not for a hung shell.
            let _ = self.done.recv_timeout(Duration::from_secs(2));
        }
    }

    struct Tray {
        shared: Arc<Shared>,
        out: Sender<Event>,
        wake: Box<dyn Fn() + Send>,
        hwnd: HWND,
        icon: Option<HICON>,
        /// The shell broadcasts this when it has (re)started its taskbar.
        taskbar_created: u32,
        /// What the menu shows and which chords are held.
        now: Wanted,
        held: HashMap<i32, Action>,
        next_id: i32,
        in_menu: bool,
    }

    thread_local! {
        static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    }

    /// Runs `f` on this thread's tray. `None` when there is none, or it is in
    /// use further up the stack (Windows can call back while we call it).
    fn with<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
        TRAY.with(|t| t.try_borrow_mut().ok()?.as_mut().map(f))
    }

    fn run(shared: Arc<Shared>, out: Sender<Event>, wake: Box<dyn Fn() + Send>) {
        let Some(hwnd) = open_window() else {
            let _ = out.send(Event::Icon(false));
            wake();
            return;
        };
        // SAFETY: a literal string; it only looks a message number up.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let tray = Tray {
            shared: shared.clone(),
            out,
            wake,
            hwnd,
            icon: make_icon(),
            taskbar_created,
            now: Wanted::default(),
            held: HashMap::new(),
            next_id: 1,
            in_menu: false,
        };
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
        shared.hwnd.store(hwnd.0 as isize, SeqCst);
        with(|t| {
            t.show_icon();
            t.take_wanted();
        });
        if shared.stop.load(SeqCst) {
            shared.post(ON_STOP); // asked before there was a window to ask
        }
        let mut msg = MSG::default();
        // SAFETY: `msg` is ours for the call; the loop ends at WM_QUIT (0) or an error (-1).
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            // SAFETY: a message GetMessageW just filled in.
            unsafe { DispatchMessageW(&msg) };
        }
        TRAY.with(|t| t.borrow_mut().take());
    }

    /// A window nobody sees: top-level, since message-only windows do not get
    /// the shell's `TaskbarCreated`.
    fn open_window() -> Option<HWND> {
        // SAFETY: the class and its literal name outlive the process's windows, `on_message` has the
        // signature Windows calls, and a second registration of the class only fails.
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let name = w!("ConfluenceTray");
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: instance.into(),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassW(&class);
            let title = w!("Confluence tray");
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                name,
                title,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .ok()
        }
    }

    fn make_icon() -> Option<HICON> {
        // SAFETY: reads a system metric.
        let n = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64);
        let mut px = icon(n as usize);
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2); // to BGRA
        }
        // One bit a pixel, rows of whole words; with an alpha channel it is not used.
        let mask = vec![0u8; (n as usize).div_ceil(16) * 2 * n as usize];
        // SAFETY: `px` holds n*n 32-bit pixels and `mask` n word-aligned rows, both copied by the call.
        unsafe { CreateIcon(None, n, n, 1, 32, mask.as_ptr(), px.as_ptr()) }.ok()
    }

    impl Tray {
        fn say(&self, e: Event) {
            let _ = self.out.send(e);
            (self.wake)();
        }

        fn icon_data(&self) -> NOTIFYICONDATAW {
            let mut d = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: ON_ICON,
                hIcon: self.icon.unwrap_or_default(),
                ..Default::default()
            };
            for (to, from) in d.szTip.iter_mut().zip("Confluence".encode_utf16()) {
                *to = from;
            }
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            d
        }

        fn show_icon(&self) {
            let d = self.icon_data();
            // SAFETY: `d` is complete, says its own size, and is only read.
            let shown =
                unsafe { Shell_NotifyIconW(NIM_ADD, &d).as_bool() && Shell_NotifyIconW(NIM_SETVERSION, &d).as_bool() };
            self.say(Event::Icon(shown));
        }

        fn take_wanted(&mut self) {
            let Ok(new) = self.shared.wanted.lock().map(|w| w.clone()) else { return };
            if new.bindings != self.now.bindings {
                self.release();
                let mut bound = HashMap::new();
                for b in &new.bindings {
                    let said = self.hold(&b.chord, &b.action);
                    bound.insert(b.chord, said);
                }
                self.say(Event::Bound(bound));
            }
            self.now = new;
        }

        fn hold(&mut self, c: &Chord, action: &Action) -> Bound {
            let Some(vk) = c.vk() else { return Bound::Refused };
            let mut mods: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
            for (held, m) in [(c.ctrl, MOD_CONTROL), (c.alt, MOD_ALT), (c.shift, MOD_SHIFT)] {
                if held {
                    mods |= m;
                }
            }
            // A new number each time: a press still queued under an old one
            // must not start another action.
            let id = self.next_id;
            self.next_id = if id >= LAST_ID { 1 } else { id + 1 };
            // SAFETY: our own window, on the thread that owns it.
            match unsafe { RegisterHotKey(Some(self.hwnd), id, mods, vk) } {
                Ok(()) => {
                    self.held.insert(id, action.clone());
                    Bound::Ours
                }
                Err(e) if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() => Bound::Taken,
                Err(_) => Bound::Refused,
            }
        }

        fn release(&mut self) {
            for (id, _) in self.held.drain() {
                // SAFETY: a hotkey this window registered.
                let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
            }
        }

        fn take_down(&mut self) {
            self.shared.hwnd.store(0, SeqCst);
            self.release();
            let d = self.icon_data();
            // SAFETY: as in `show_icon`; removing an icon that is not there only fails.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
            if let Some(i) = self.icon.take() {
                // SAFETY: the icon `make_icon` created, not used after this.
                let _ = unsafe { DestroyIcon(i) };
            }
        }
    }

    /// Shows the menu at a point and does what is chosen. No borrow of the
    /// tray is held while it is up: hotkeys and stops arrive meanwhile.
    fn open_menu(hwnd: HWND, x: i32, y: i32) {
        let Some(w) = with(|t| {
            t.in_menu = true;
            t.now.clone()
        }) else {
            return;
        };
        let id = build_menu(&w).map_or(0, |m| {
            // SAFETY: our menu and our window, on this thread. The window must be in front or the menu
            // would not close when the user clicks elsewhere; the empty message ends that state.
            unsafe {
                let _ = SetForegroundWindow(hwnd);
                let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, x, y, None, hwnd, None).0;
                let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                let _ = DestroyMenu(m);
                id
            }
        });
        let stopping = with(|t| {
            t.in_menu = false;
            if let Some(e) = usize::try_from(id).ok().and_then(|id| chosen(&w, id)) {
                t.say(e);
            }
            t.shared.stop.load(SeqCst)
        });
        if stopping == Some(true) {
            // SAFETY: this thread's own window; WM_DESTROY takes the rest down.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }

    fn build_menu(w: &Wanted) -> Option<HMENU> {
        // SAFETY: a menu of our own; the strings live across each call, which copies them.
        unsafe {
            let m = CreatePopupMenu().ok()?;
            for e in menu(w) {
                let _ = match e {
                    Entry::Rule => AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null()),
                    Entry::Note(text) => AppendMenuW(m, MF_STRING | MF_GRAYED, 0, &HSTRING::from(text)),
                    Entry::Item(id, text, on) => {
                        let ticked = if on { MF_CHECKED } else { MF_STRING };
                        AppendMenuW(m, MF_STRING | ticked, id, &HSTRING::from(text))
                    }
                };
            }
            let _ = SetMenuDefaultItem(m, super::SHOW as u32, 0);
            Some(m)
        }
    }

    /// The window procedure.
    extern "system" fn on_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let low = |v: usize| (v & 0xFFFF) as u32;
        match msg {
            WM_HOTKEY => {
                with(|t| {
                    if let Some(a) = t.held.get(&(wp.0 as i32)) {
                        t.say(Event::Do(a.clone()));
                    }
                });
            }
            ON_ICON => match low(lp.0 as usize) {
                // Version 4: where, as two signed words (screens left of the first are negative).
                WM_CONTEXTMENU => {
                    let word = |v: usize| i32::from(low(v) as u16 as i16);
                    if with(|t| t.in_menu) == Some(false) {
                        open_menu(hwnd, word(wp.0), word(wp.0 >> 16));
                    }
                }
                NIN_SELECT | KEY_SELECT => {
                    with(|t| t.say(Event::Show));
                }
                _ => {}
            },
            ON_WANTED => {
                with(Tray::take_wanted);
            }
            ON_STOP => {
                // SAFETY: ends this thread's own menu, or destroys its own window.
                let _ = unsafe {
                    if with(|t| t.in_menu) == Some(true) {
                        EndMenu() // `open_menu` goes on from there
                    } else {
                        DestroyWindow(hwnd)
                    }
                };
            }
            WM_DESTROY => {
                with(Tray::take_down);
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ if with(|t| t.taskbar_created != 0 && t.taskbar_created == msg) == Some(true) => {
                with(|t| t.show_icon());
            }
            // SAFETY: the message as Windows gave it.
            _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
        LRESULT(0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::hotkeys::Binding;
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::Instant;

        fn wait<T>(rx: &Receiver<Event>, mut f: impl FnMut(Event) -> Option<T>) -> T {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(e) => {
                        if let Some(v) = f(e) {
                            return v;
                        }
                    }
                    Err(e @ (RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected)) => panic!("{e}"),
                }
            }
        }

        fn bound(rx: &Receiver<Event>, c: Chord) -> Bound {
            wait(rx, |e| match e {
                Event::Bound(b) => b.get(&c).copied(),
                _ => None,
            })
        }

        /// The real thing: needs a signed-in desktop. Briefly shows an icon
        /// and holds two chords no one uses:
        ///     cargo test -p confluence-app --lib tray -- --ignored
        #[test]
        #[ignore = "registers real hotkeys and a real tray icon"]
        fn hotkeys_are_held_refused_when_taken_and_released() {
            let chord = Chord::parse("Ctrl+Alt+Shift+F23").unwrap();
            let wanted = |action| Wanted { bindings: vec![Binding { chord, action }], ..Default::default() };
            let start = || {
                let (tx, rx) = channel();
                (Thread::start(tx, Box::new(|| {})).unwrap(), rx)
            };
            let (a, a_rx) = start();
            a.want(wanted(Action::NextPart));
            assert_eq!(bound(&a_rx, chord), Bound::Ours);
            // A second holder, as another program would be, is told.
            let (b, b_rx) = start();
            b.want(wanted(Action::NextPart));
            assert_eq!(bound(&b_rx, chord), Bound::Taken);
            // A press reaches the holder.
            let id = 1;
            let h = HWND(a.shared.hwnd.load(SeqCst) as *mut _);
            // SAFETY: posting plain numbers to a window of this process.
            unsafe { PostMessageW(Some(h), WM_HOTKEY, WPARAM(id), LPARAM(0)) }.unwrap();
            assert_eq!(wait(&a_rx, |e| matches!(e, Event::Do(_)).then_some(e)), Event::Do(Action::NextPart));
            // Released on exit: the other can have it now.
            let t = Instant::now();
            drop(a);
            assert!(t.elapsed() < Duration::from_millis(1500), "it stops by itself, not by the timeout");
            b.want(Wanted::default());
            b.want(wanted(Action::PreviousPart));
            wait(&b_rx, |e| match e {
                Event::Bound(b) if b.get(&chord) == Some(&Bound::Ours) => Some(()),
                _ => None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(scenes: &[(&str, bool)]) -> Wanted {
        Wanted { scenes: scenes.iter().map(|(n, on)| (n.to_string(), *on)).collect(), live: true, bindings: vec![] }
    }

    #[test]
    fn the_menu_shows_recalls_and_quits() {
        let w = wanted(&[("Verse", true), ("Q&A\tlate", false)]);
        let entries = menu(&w);
        let items: Vec<(usize, String, bool)> = entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item(id, text, on) => Some((*id, text.clone(), *on)),
                _ => None,
            })
            .collect();
        assert_eq!(items.len(), 6);
        assert_eq!(chosen(&w, items[0].0), Some(Event::Show));
        assert!(items[1].2 && !items[2].2, "the current scene is ticked");
        assert_eq!(items[2].1, "Q&&A late");
        assert_eq!(chosen(&w, items[2].0), Some(Event::Do(Action::Scene("Q&A\tlate".into()))), "its real name");
        assert_eq!(chosen(&w, items[3].0), Some(Event::Do(Action::Panic)));
        assert_eq!(chosen(&w, items[4].0), Some(Event::Quit));
        assert_eq!(chosen(&w, items[5].0), Some(Event::StopAndQuit));
        assert_eq!(chosen(&w, 0), None, "nothing chosen");
        assert_eq!(chosen(&w, 5000), None);
    }

    #[test]
    fn without_an_engine_no_scene_is_offered() {
        let w = Wanted { live: false, ..wanted(&[("Verse", false)]) };
        assert!(menu(&w).contains(&Entry::Note("Engine not running")));
        assert_eq!(menu(&w).iter().filter(|e| matches!(e, Entry::Item(..))).count(), 2);
        assert!(menu(&wanted(&[])).contains(&Entry::Note("No scenes yet")));
    }

    #[test]
    fn the_icon_is_drawn_at_any_size() {
        for n in [16, 20, 32, 48] {
            let px = icon(n);
            assert_eq!(px.len(), n * n * 4);
            let solid = px.chunks(4).filter(|p| p[3] > 200).count();
            assert!(solid > n * n / 6, "{n}: visible");
            assert_eq!(px[3], 0, "its corner is clear");
            let blue = px.chunks(4).any(|p| p[3] > 200 && p[2] > p[0].saturating_add(80));
            let amber = px.chunks(4).any(|p| p[3] > 200 && p[0] > p[2].saturating_add(80));
            assert!(blue && amber, "{n}: both streams");
        }
    }

    /// The drawing as an `.ico`: what Explorer, the taskbar and the installer
    /// show. The small sizes are plain bitmaps, the big one a PNG.
    fn ico() -> Vec<u8> {
        let images: Vec<(usize, Vec<u8>)> = [16usize, 20, 24, 32, 40, 48, 64, 256]
            .into_iter()
            .map(|n| {
                let px = icon(n);
                if n == 256 {
                    let mut png = std::io::Cursor::new(Vec::new());
                    let img = image::RgbaImage::from_raw(256, 256, px).unwrap();
                    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
                    return (n, png.into_inner());
                }
                let mut bmp = Vec::new();
                // BITMAPINFOHEADER; the height counts the (empty) mask too.
                for v in [40, n as u32, 2 * n as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                    bmp.extend(v.to_le_bytes());
                }
                for row in px.chunks(n * 4).rev() {
                    bmp.extend(row.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
                }
                bmp.extend(vec![0; n.div_ceil(32) * 4 * n]);
                (n, bmp)
            })
            .collect();
        let mut out = vec![0, 0, 1, 0, images.len() as u8, 0];
        let mut at = 6 + 16 * images.len();
        for (n, data) in &images {
            let side = (*n % 256) as u8;
            out.extend([side, side, 0, 0, 1, 0, 32, 0]);
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            at += data.len();
        }
        out.extend(images.into_iter().flat_map(|(_, data)| data));
        out
    }

    /// `UPDATE_ICON=1` writes the file anew after the drawing changed.
    #[test]
    fn the_program_icon_is_the_same_drawing() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/confluence.ico");
        if std::env::var_os("UPDATE_ICON").is_some() {
            std::fs::write(path, ico()).unwrap();
        }
        assert!(std::fs::read(path).unwrap() == ico(), "assets/confluence.ico is not the drawing in tray.rs");
    }

    #[test]
    fn a_link_sends_only_what_changed() {
        let (mut link, out) = Link::detached();
        link.want(wanted(&[("Verse", false)]));
        assert_eq!(link.wanted(), Some(&wanted(&[("Verse", false)])));
        out.send(Event::Show).unwrap();
        assert_eq!(link.events(), [Event::Show]);
        assert!(link.events().is_empty());
    }
}
