//! Music: plays WAV, MP3, FLAC and Ogg Vorbis files (userland::audio decodes
//! them) through the kernel's mixer.
//!
//! Opening a sound file plays it, with the others in its folder as the
//! playlist, in order of name. The window shows the cover, title, artist and
//! album the file has in it, a bar to seek with, previous, play/pause and
//! next, the volume (this app's; the taskbar's is everything's), and the
//! playlist: a double click or Enter plays one. Space plays and pauses, Left
//! and Right go back and forward 5 seconds, N and P are next and previous,
//! + and - the volume, and Ctrl+O chooses a file.
//!
//! Two sides. The window (MUSIC_POOL) belongs to the GUI task. A thread of
//! its own reads, decodes and feeds the mixer, on another CPU where there is
//! one, so neither a slow disk nor a heavy file holds up the desktop, and a
//! busy desktop doesn't stop the music. They meet in SHARED, locked only for
//! moments. The thread goes on to the next file by itself (the screen may be
//! locked), and ends when the window is closed.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gui::look;
use crate::drivers::audio as mixer;
use crate::fs::vfs::{FileType, VfsFile, VFS};
use crate::gfx::graphics::Color;
use crate::gui::desktop::DESKTOP_WM;
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::gui::thumbs::Thumb;
use crate::userland::apps::{join_in, ScrollArea, Scrollable, BAR_W};
use crate::userland::audio::{self, resample::Resampler, Decoder, Source};

/// What it opens.
pub const EXTS: &[&str] = &["WAV", "MP3", "FLAC", "OGG", "OGA"];

fn plays(name: &str) -> bool {
    name.rfind('.').is_some_and(|i| i > 0 && EXTS.iter().any(|e| e.eq_ignore_ascii_case(&name[i + 1..])))
}

fn now_ms() -> u64 {
    crate::arch::time::now_ms()
}

// =====================================================================
// -----| what both sides see |-----
// =====================================================================

struct Track {
    path: String,
    name: String,
    /// It couldn't be played.
    bad: bool,
}

struct Shared {
    list: Vec<Track>,
    /// The track loaded, or being loaded.
    current: Option<usize>,
    /// Asked of the thread: load `current`; go to a place in it.
    load: bool,
    /// It came by itself, after the one before: not asked for.
    follows: bool,
    seek: Option<u64>,
    /// Playing, or to play once loaded; not paused.
    playing: bool,
    /// 0-100.
    volume: u8,
    /// The thread is there.
    running: bool,

    // What the thread says of the track.
    loaded: bool,
    position_ms: u64,
    total_ms: Option<u64>,
    title: String,
    artist: String,
    album: String,
    /// "FLAC, 44.1 kHz, 24-bit, stereo".
    format: String,
    cover: Option<Arc<Thumb>>,
    /// Why it isn't playing.
    error: Option<&'static str>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    list: Vec::new(), current: None, load: false, follows: false, seek: None, playing: false, volume: 100, running: false,
    loaded: false, position_ms: 0, total_ms: None, title: String::new(), artist: String::new(), album: String::new(),
    format: String::new(), cover: None, error: None,
});

/// Its window, readable without a lock.
static WINDOW: AtomicU32 = AtomicU32::new(0);
/// Something the window shows changed (but for the time).
static CHANGED: AtomicBool = AtomicBool::new(false);

fn changed() {
    CHANGED.store(true, Ordering::Release);
}

impl Shared {
    /// Nothing known yet about the track.
    fn clear_track(&mut self) {
        self.loaded = false;
        self.position_ms = 0;
        self.total_ms = None;
        self.title.clear();
        self.artist.clear();
        self.album.clear();
        self.format.clear();
        self.cover = None;
        self.error = None;
        self.seek = None;
    }

    /// Load track `i` and play it.
    fn play(&mut self, i: usize) {
        if i < self.list.len() {
            self.clear_track();
            self.current = Some(i);
            self.load = true;
            self.follows = false;
            self.playing = true;
            changed();
        }
    }

    /// The next track after `i` that isn't known to be bad.
    fn after(&self, i: usize) -> Option<usize> {
        (i + 1..self.list.len()).find(|&n| !self.list[n].bad)
    }

    /// The next track there is, or the one before.
    fn step(&mut self, forward: bool) {
        let Some(at) = self.current else { return self.play(0) };
        if forward {
            self.play(at + 1);
        } else if self.position_ms > 3000 || at == 0 {
            // Back to its start first, as players do.
            self.seek_to(0);
        } else {
            self.play(at - 1);
        }
    }

    fn seek_to(&mut self, ms: u64) {
        if self.loaded {
            let ms = self.total_ms.map_or(ms, |t| ms.min(t));
            self.seek = Some(ms);
            self.position_ms = ms;
            changed();
        }
    }

    fn toggle(&mut self) {
        match self.current {
            None => self.play(0),
            // One that failed: try it again.
            Some(i) if !self.loaded && !self.load => self.play(i),
            Some(_) => self.playing = !self.playing,
        }
        changed();
    }

    fn set_volume(&mut self, v: i32) {
        self.volume = v.clamp(0, 100) as u8;
        changed();
    }
}

// =====================================================================
// -----| the thread |-----
// =====================================================================

/// How much sound is kept ready for the mixer.
const BUFFER_MS: usize = 1000;
/// Bytes the mixer is given before it starts on them, after a seek or at a
/// track's start: an MP3's first frame can hold only a few samples, and the
/// mixer would be through them before the next was decoded.
const START_BYTES: usize = 100 * (audio::resample::OUT_RATE as usize / 1000) * 4;
/// The cover's size at most, in pixels a side.
const COVER: i32 = 96;

struct File {
    file: VfsFile,
}

impl Source for File {
    fn len(&self) -> u64 {
        self.file.len()
    }
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> audio::Result<usize> {
        let r = self.file.read_at(pos, buf).map_err(|_| audio::Error::Read);
        // Looking through a whole file (an MP3 that doesn't say how long it
        // is) isn't to hold up what else runs on this CPU.
        crate::sched::kthread::yield_if_slice_used(4);
        r
    }
}

struct Playing {
    decoder: Box<dyn Decoder>,
    resampler: Resampler,
    rate: u32,
    channels: usize,
    order: audio::Order,
    /// All decoded: what is left is on its way out.
    ended: bool,
    /// The mixer waits for START_BYTES.
    starting: bool,
}

/// Give the CPU up for about `ms`, sleeping when nothing else wants it.
fn sleep_ms(ms: u64) {
    let end = now_ms() + ms;
    while now_ms() < end {
        if !crate::sched::kthread::idle_yield() {
            // Idle time, for the Task Manager's CPU.
            let t0 = unsafe { core::arch::x86_64::_rdtsc() };
            x86_64::instructions::interrupts::enable_and_hlt();
            crate::sched::kthread::woke();
            crate::sched::kthread::note_idle(unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(t0));
        }
    }
}

/// Start the thread, if it isn't there: on another CPU than the desktop's,
/// if one is running.
fn start_thread() {
    if core::mem::replace(&mut SHARED.lock().running, true) {
        return;
    }
    let others = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    if others == 0 {
        crate::sched::kthread::spawn("music", run);
    } else {
        crate::sched::kthread::spawn_on(others.trailing_zeros() as usize, "music", run);
    }
}

/// Is the window there? None if the window manager is busy.
fn window_open() -> Option<bool> {
    let id = WINDOW.load(Ordering::Acquire);
    DESKTOP_WM.try_lock().map(|wm| wm.windows.iter().any(|w| w.id == id))
}

fn run() {
    let Some(stream) = mixer::open_stream(audio::resample::OUT_RATE, 2, 16, audio::resample::OUT_RATE * BUFFER_MS as u32 / 1000) else {
        SHARED.lock().running = false;
        return;
    };
    let mut track: Option<Playing> = None;
    // Decoded, and in stereo; for the mixer, and not in its queue yet.
    let (mut samples, mut stereo, mut ready) = (Vec::new(), Vec::new(), Vec::new());
    let mut out: Vec<u8> = Vec::new();
    // The next track, made ready while the last second of this one plays:
    // its path, and what came of opening it.
    let mut ahead: Option<(String, audio::Result<(Playing, Found)>)> = None;
    // The last track's rate converter, for the next of the same rate.
    let mut last: Option<Resampler> = None;
    let mut looked = now_ms();
    loop {
        // The window closed (or everyone's, at a sign-out): the end. Looked
        // at now and then, and settled with the lock held: `open` may be
        // giving the thread more to do just now.
        if now_ms().saturating_sub(looked) >= 100 {
            looked = now_ms();
            if window_open() == Some(false) {
                let mut s = SHARED.lock();
                if !s.load && window_open() == Some(false) {
                    s.running = false;
                    s.playing = false;
                    s.list.clear();
                    s.current = None;
                    s.clear_track();
                    break;
                }
            }
        }

        let (load, seek, playing, volume) = {
            let mut s = SHARED.lock();
            let load = if core::mem::take(&mut s.load) {
                s.current.and_then(|i| Some((i, s.list.get(i)?.path.clone())))
            } else {
                None
            };
            (load, s.seek.take(), s.playing, s.volume as i64)
        };
        if let Some((i, path)) = load {
            mixer::with_stream(&stream, |st| st.flush());
            out.clear();
            // The last one's memory first.
            track = None;
            let loaded = match ahead.take() {
                Some((at, r)) if at == path => r,
                _ => load_track(&path, last.as_ref()),
            };
            match loaded {
                Ok((p, found)) => {
                    let mut s = SHARED.lock();
                    // Another may have been asked for meanwhile.
                    if s.load {
                        continue;
                    }
                    s.title = found.title;
                    s.artist = found.artist;
                    s.album = found.album;
                    s.format = found.format;
                    s.total_ms = found.total_ms;
                    s.cover = found.cover;
                    s.loaded = true;
                    if let Some(t) = s.list.get_mut(i) {
                        t.bad = false;
                    }
                    last = Some(p.resampler.clone());
                    track = Some(p);
                }
                Err(e) => failed(i, &path, e),
            }
            changed();
            continue;
        }

        // The slider's middle sounds about half as loud, as the taskbar's.
        let gain = volume * volume * 65536 / 10_000;
        mixer::with_stream(&stream, |st| {
            st.gain = [gain; 2];
            st.paused = !playing || track.as_ref().is_some_and(|p| p.starting);
        });
        let Some(p) = track.as_mut() else {
            sleep_ms(30);
            continue;
        };
        if let Some(ms) = seek {
            mixer::with_stream(&stream, |st| st.flush());
            out.clear();
            p.resampler.reset();
            p.ended = false;
            p.starting = true;
            ahead = None;
            if let Err(e) = p.decoder.seek(ms.saturating_mul(p.rate as u64) / 1000) {
                track = None;
                broke(e);
                continue;
            }
        }

        // Decode ahead while there's room for more, a little at a time.
        let mut idle = true;
        let room = mixer::with_stream(&stream, |st| st.free());
        if out.len() < room && !p.ended {
            idle = false;
            ready.clear();
            match p.decoder.decode(&mut samples) {
                Ok(true) => {
                    stereo.clear();
                    audio::to_stereo(&samples, p.channels, p.order, &mut stereo);
                    p.resampler.process(&stereo, &mut ready);
                }
                Ok(false) => {
                    p.ended = true;
                    p.resampler.finish(&mut ready);
                    // The mixer doesn't play the last frame it's given.
                    ready.extend_from_slice(&[0, 0]);
                }
                Err(e) => {
                    track = None;
                    broke(e);
                    continue;
                }
            }
            out.extend(ready.iter().flat_map(|&s| audio::to_i16(s).to_le_bytes()));
        }
        let (taken, queued) = mixer::with_stream(&stream, |st| (st.push(&out), st.queued()));
        out.drain(..taken);
        if p.starting && (queued >= START_BYTES || (p.ended && out.is_empty())) {
            // The next turn sets it going.
            p.starting = false;
            continue;
        }

        // Where it is: what's decoded, less what hasn't been heard.
        let waiting = ((out.len() + queued) / 4) as u64 * 1000 / audio::resample::OUT_RATE as u64;
        let position = p.decoder.position().saturating_mul(1000) / p.rate as u64;
        {
            let mut s = SHARED.lock();
            if s.seek.is_none() && !s.load {
                s.position_ms = position.saturating_sub(waiting);
            }
        }
        // (A last frame or two can stay in the queue: the mixer takes two at
        // the start of a run.)
        if p.ended && out.is_empty() && queued <= 8 {
            track_ended();
            track = None;
            continue;
        }
        if p.ended && out.is_empty() && ahead.is_none() {
            let next = {
                let s = SHARED.lock();
                s.current.and_then(|i| s.after(i)).map(|n| s.list[n].path.clone())
            };
            if let Some(path) = next {
                let r = load_track(&path, last.as_ref());
                ahead = Some((path, r));
                continue;
            }
        }
        if idle {
            sleep_ms(if playing { 15 } else { 30 });
        } else {
            crate::sched::kthread::yield_if_slice_used(4);
        }
    }
    mixer::close_stream(&stream);
    crate::serial_println!("[MUSIC] closed");
}

/// The track at `i` can't be opened: say why; or, if it wasn't asked for but
/// came after another, step over it.
fn failed(i: usize, path: &str, e: audio::Error) {
    crate::serial_println!("[MUSIC] {}: {}", path, e.text());
    let mut s = SHARED.lock();
    if let Some(t) = s.list.get_mut(i) {
        t.bad = true;
    }
    if s.load {
        return;
    }
    s.error = Some(e.text());
    s.loaded = false;
    if s.follows {
        if let Some(n) = s.after(i) {
            s.play(n);
            s.follows = true;
            return;
        }
    }
    s.playing = false;
}

/// Reading or decoding failed in the middle.
fn broke(e: audio::Error) {
    crate::serial_println!("[MUSIC] stopped: {}", e.text());
    let mut s = SHARED.lock();
    if !s.load {
        s.error = Some(e.text());
        s.loaded = false;
        s.playing = false;
    }
    changed();
}

/// The track played to its end: the next one, but for those known to be bad;
/// after the last, back to the start of this one, paused.
fn track_ended() {
    let mut s = SHARED.lock();
    if s.load {
        return;
    }
    let Some(at) = s.current else { return };
    match s.after(at) {
        Some(i) => {
            s.play(i);
            s.follows = true;
        }
        None => {
            s.play(at);
            s.playing = false;
        }
    }
}

/// What a file says of itself.
struct Found {
    title: String,
    artist: String,
    album: String,
    format: String,
    total_ms: Option<u64>,
    cover: Option<Arc<Thumb>>,
}

/// Open the file. `like`: the last one's converter.
fn load_track(path: &str, like: Option<&Resampler>) -> audio::Result<(Playing, Found)> {
    let file = VFS.open(path).map_err(|_| audio::Error::Read)?;
    // (Each step can take some time: whoever else is on this CPU has a turn
    // after it.)
    let turn = || crate::sched::kthread::yield_if_slice_used(4);
    let (decoder, tags) = audio::open(Box::new(File { file }))?;
    turn();
    let f = decoder.format();
    let khz = f.rate / 1000;
    let tenth = f.rate % 1000 / 100;
    let mut format = if tenth == 0 { format!("{}, {} kHz", f.kind, khz) } else { format!("{}, {}.{} kHz", f.kind, khz, tenth) };
    if f.bits != 0 {
        format.push_str(&format!(", {}-bit", f.bits));
    }
    format.push_str(&match f.channels {
        1 => String::from(", mono"),
        2 => String::from(", stereo"),
        n => format!(", {} channels", n),
    });
    let total_ms = f.frames.map(|n| n.saturating_mul(1000) / f.rate as u64);
    crate::serial_println!("[MUSIC] {}: {}, {} ms", path, format, total_ms.unwrap_or(0));
    let cover = cover(&tags.cover).map(Arc::new);
    turn();
    let resampler = Resampler::new(f.rate, like);
    let playing = Playing {
        decoder, resampler, rate: f.rate, channels: f.channels, order: f.order, ended: false, starting: true,
    };
    Ok((playing, Found { title: tags.title, artist: tags.artist, album: tags.album, format, total_ms, cover }))
}

/// The cover in the file, scaled down; None if it has none, it's damaged, or
/// it would take too much memory to decode.
fn cover(raw: &[u8]) -> Option<Thumb> {
    if raw.is_empty() {
        return None;
    }
    // Decoding takes several times the picture's 3 or 4 bytes a pixel.
    let (used, size) = crate::mm::allocator::heap_usage();
    let max = (size.saturating_sub(used) / 32).min(4 << 20);
    let (w, h, ch, px) = if raw.starts_with(&[0xFF, 0xD8]) {
        crate::gui::ui::decode_jpeg_within(raw, max)?
    } else {
        crate::gui::ui::decode_png_within(raw, max)?
    };
    if w <= 0 || h <= 0 || px.len() < w as usize * h as usize * ch {
        return None;
    }
    crate::sched::kthread::yield_if_slice_used(4);
    Some(crate::gui::thumbs::shrink_to(&px, w, h, ch, COVER))
}

// =====================================================================
// -----| the window |-----
// =====================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Nothing,
    /// The place bar, and where it is held, in ms.
    Place(u64),
    Volume,
}

pub struct Music {
    window_id: u32,
    /// The files in the playlist, when last drawn.
    count: usize,
    /// The row picked in it.
    picked: usize,
    top: usize,
    grab: Option<i32>,
    held: Held,
    /// The row last clicked, and when: a second click plays it.
    last_click: Option<(usize, u64)>,
    /// The track last seen playing: its row is brought into view when it
    /// changes.
    seen: Option<usize>,
}

pub static MUSIC_POOL: [Mutex<Music>; 1] = [Mutex::new(Music::new())];
/// The second (of the track) and window last drawn, to see that there's a
/// new one to draw.
static DRAWN_SECOND: AtomicU64 = AtomicU64::new(u64::MAX);
/// The mouse holds a slider (Music::held), readable without a lock.
static HOLDING: AtomicBool = AtomicBool::new(false);

const TOP_H: i32 = 178;
const HEADER_H: i32 = 22;
const ROW_H: i32 = 20;
const DOUBLE_CLICK_MS: u64 = 500;

pub fn owns(id: u32) -> bool {
    id != 0 && WINDOW.load(Ordering::Acquire) == id
}

/// Open Music, or bring it to the front: `path` plays, with what else its
/// folder has as the playlist. With no path, what it had; or the user's
/// Music folder, not playing.
pub fn open(path: Option<&str>) {
    let existing = WINDOW.load(Ordering::Acquire);
    let live = existing != 0 && DESKTOP_WM.lock().windows.iter().any(|w| w.id == existing);
    if live {
        {
            let mut wm = DESKTOP_WM.lock();
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == existing) {
                if w.state == crate::gui::desktop::WindowState::Minimized {
                    w.state = crate::gui::desktop::WindowState::Normal;
                }
                w.dirty = true;
            }
            wm.focus(existing);
        }
        if path.is_none() {
            return;
        }
    } else {
        let id = DESKTOP_WM.lock().open_cascaded("music", "Music", 140, 80, 560, 480, 0);
        WINDOW.store(id, Ordering::Release);
        let mut m = MUSIC_POOL[0].lock();
        *m = Music::new();
        m.window_id = id;
    }
    let (list, at) = match path {
        Some(p) => {
            let (dir, name) = p.rsplit_once('/').unwrap_or(("", p));
            let dir = if dir.is_empty() { "/" } else { dir };
            let mut list = playlist(dir);
            // Opened with this by choice, whatever it's called.
            let at = list.iter().position(|t| t.name.eq_ignore_ascii_case(name)).unwrap_or_else(|| {
                list.insert(0, Track { path: String::from(p), name: String::from(name), bad: false });
                0
            });
            (list, Some(at))
        }
        None => (crate::userland::recycle::home().map_or(Vec::new(), |h| playlist(&join_in(&h, "Music"))), None),
    };
    {
        let mut s = SHARED.lock();
        s.list = list;
        s.current = None;
        s.load = false;
        s.playing = false;
        s.clear_track();
        if let Some(at) = at {
            s.play(at);
        }
    }
    {
        let mut m = MUSIC_POOL[0].lock();
        m.top = 0;
        m.picked = at.unwrap_or(0);
        m.seen = None;
    }
    changed();
    start_thread();
}

/// "Open...": a window to choose a file in, at the folder of the one playing
/// or the user's Music. (No lock held.)
pub fn choose() {
    use crate::userland::file_picker::{ask, home_folder, Want};
    let playing = {
        let s = SHARED.lock();
        s.current.and_then(|i| s.list.get(i)).map(|t| crate::userland::apps::parent_dir(&t.path))
    };
    let folder = playing.unwrap_or_else(|| home_folder("Music"));
    if !ask(Want::PlayMusic, WINDOW.load(Ordering::Acquire), &folder, "") {
        crate::userland::apps::open_folder(&folder);
    }
}

/// What came of it.
pub fn chosen(answer: crate::userland::file_picker::Answer) {
    use crate::userland::file_picker::{home_folder, Answer};
    match answer {
        Answer::File(path) => open(Some(&path)),
        Answer::Cancelled => {}
        // A double click there plays one too.
        Answer::NoWindow => crate::userland::apps::open_folder(&home_folder("Music")),
    }
}

/// The files in `dir` it plays and the user may read, in order of name.
fn playlist(dir: &str) -> Vec<Track> {
    use crate::security::access::{user_may_quiet, Op};
    let mut list: Vec<Track> = VFS.list_dir(dir).unwrap_or_default().into_iter()
        .filter(|e| e.file_type != FileType::Directory && plays(&e.name))
        .map(|e| Track { path: join_in(dir, &e.name), name: e.name, bad: false })
        .filter(|t| user_may_quiet(&t.path, Op::Read))
        .collect();
    list.sort_by_key(|t| t.name.to_lowercase());
    list
}

/// From the GUI loop: has the window drawn again for a new second, or
/// anything else that changed.
pub fn tick() {
    let id = WINDOW.load(Ordering::Acquire);
    if id == 0 {
        return;
    }
    let mut draw = CHANGED.swap(false, Ordering::AcqRel);
    let second = SHARED.lock().position_ms / 1000;
    if DRAWN_SECOND.swap(second, Ordering::AcqRel) != second {
        draw = true;
    }
    if !draw {
        return;
    }
    let mut wm = DESKTOP_WM.lock();
    match wm.windows.iter_mut().find(|w| w.id == id) {
        Some(w) => {
            w.dirty = true;
            crate::gui::damage::window(id);
        }
        None => {
            WINDOW.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Relaxed).ok();
        }
    }
}

/// The mouse, from the input poll, while a slider is held: maybe in the
/// timer interrupt, so locks are only tried.
pub fn drag(x: i32, left: bool) {
    if !HOLDING.load(Ordering::Acquire) {
        return;
    }
    let Some(mut m) = MUSIC_POOL[0].try_lock() else { return };
    let id = m.window_id;
    let rect = DESKTOP_WM.try_lock().map(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect));
    let Some(rect) = rect else { return };
    let Some(mut s) = SHARED.try_lock() else { return };
    if let Some(win) = rect {
        if m.slide(&mut s, win, x) {
            changed();
        }
    }
    if !left || rect.is_none() {
        // Let go: that's the place.
        if let Held::Place(ms) = m.held {
            s.seek_to(ms);
        }
        m.held = Held::Nothing;
        HOLDING.store(false, Ordering::Release);
        changed();
    }
}

/// 1:05, 1:02:03.
fn time_text(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The parts above the playlist.
struct Layout {
    cover: Rect,
    /// The bar's track, and the volume's.
    place: Rect,
    volume: Rect,
    previous: Rect,
    play: Rect,
    next: Rect,
    /// "Open...".
    open: Rect,
}

/// The part of `track` before x, in `of` parts.
fn along(track: Rect, x: i32, of: u64) -> u64 {
    let w = track.w.max(1) as i64;
    let at = (x - track.x).clamp(0, track.w as i32) as u128;
    (at * of as u128 / w as u128) as u64
}

/// A slider's track is thin: what of the window takes a press on it.
// The buttons' icons (gfx::vecicon's text, as in /ICONS.VSH).
const PLAY: &str = "M8 5.5v13l11-6.5z";
const PAUSE: &str = "M7 5.5h3.6v13H7zM13.4 5.5H17v13h-3.6z";
const PREVIOUS: &str = "M18 6v12l-9.5-6zM6 6h2v12H6z";
const NEXT: &str = "M6 6v12l9.5-6zM16 6h2v12h-2z";

fn press_area(track: Rect) -> Rect {
    Rect::new(track.x - 6, track.y - 8, track.w + 12, track.h + 16)
}

impl Music {
    pub const fn new() -> Self {
        Music { window_id: 0, count: 0, picked: 0, top: 0, grab: None, held: Held::Nothing, last_click: None, seen: None }
    }

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    fn content(win: Rect) -> Rect {
        Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38))
    }

    fn layout(win: Rect) -> Layout {
        let c = Self::content(win);
        let w = c.w as i32;
        let by = c.y + 142;
        let button = |i: i32, w: u32| Rect::new(c.x + 12 + i, by, w, 26);
        // The times take what "0:00:00" does on both sides.
        let time = 58;
        let vol_w = (w / 4).clamp(50, 120);
        Layout {
            cover: Rect::new(c.x + 12, c.y + 12, COVER as u32, COVER as u32),
            place: Rect::new(c.x + 12 + time, c.y + 124, (w - 24 - 2 * time).max(20) as u32, 4),
            volume: Rect::new(c.x + w - 16 - vol_w, by + 11, vol_w as u32, 4),
            previous: button(0, 34),
            play: button(40, 64),
            next: button(110, 34),
            open: button(160, 74),
        }
    }

    /// The held slider follows the pointer at `x`. True if it moved.
    fn slide(&mut self, s: &mut Shared, win: Rect, x: i32) -> bool {
        let l = Self::layout(win);
        match self.held {
            Held::Nothing => false,
            Held::Place(was) => {
                let to = along(l.place, x, s.total_ms.unwrap_or(0));
                self.held = Held::Place(to);
                to != was
            }
            Held::Volume => {
                let to = along(l.volume, x, 100) as u8;
                core::mem::replace(&mut s.volume, to) != to
            }
        }
    }

    // -----| input |-----

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        let l = Self::layout(win);
        let a = self.area(win);
        if l.open.contains(x, y) {
            return choose();
        }
        let mut s = SHARED.lock();
        if l.play.contains(x, y) {
            s.toggle();
        } else if l.previous.contains(x, y) {
            s.step(false);
        } else if l.next.contains(x, y) {
            s.step(true);
        } else if press_area(l.volume).contains(x, y) || (press_area(l.place).contains(x, y) && s.loaded && s.total_ms.is_some()) {
            self.held = if press_area(l.volume).contains(x, y) { Held::Volume } else { Held::Place(0) };
            self.slide(&mut s, win, x);
            HOLDING.store(true, Ordering::Release);
        } else if y >= a.y && y < a.y + a.h as i32 {
            let row = self.top + ((y - a.y) / ROW_H) as usize;
            if row < s.list.len() {
                let now = now_ms();
                self.picked = row;
                if self.last_click.is_some_and(|(r, t)| r == row && now.saturating_sub(t) < DOUBLE_CLICK_MS) {
                    self.last_click = None;
                    s.play(row);
                } else {
                    self.last_click = Some((row, now));
                }
            }
        }
        changed();
    }

    pub fn on_key(&mut self, ch: char) {
        let mut s = SHARED.lock();
        match ch {
            ' ' => s.toggle(),
            '\n' | '\r' => s.play(self.picked),
            'n' | 'N' => s.step(true),
            'p' | 'P' => s.step(false),
            '+' | '=' => {
                let v = s.volume as i32 + 5;
                s.set_volume(v);
            }
            '-' => {
                let v = s.volume as i32 - 5;
                s.set_volume(v);
            }
            _ => {}
        }
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let Some(win) = self.win_rect() else { return };
        let rows = self.area(win).rows.max(1);
        let mut s = SHARED.lock();
        let to = match key {
            K::ArrowLeft => {
                let ms = s.position_ms.saturating_sub(5000);
                return s.seek_to(ms);
            }
            K::ArrowRight => {
                let ms = s.position_ms.saturating_add(5000);
                return s.seek_to(ms);
            }
            K::ArrowDown => self.picked + 1,
            K::ArrowUp => self.picked.saturating_sub(1),
            K::PageDown => self.picked + rows,
            K::PageUp => self.picked.saturating_sub(rows),
            K::Home => 0,
            K::End => usize::MAX,
            _ => return,
        };
        self.picked = to.min(s.list.len().saturating_sub(1));
        drop(s);
        self.show_row(self.picked, rows);
        changed();
    }

    /// Scroll the playlist so that `row` shows.
    fn show_row(&mut self, row: usize, rows: usize) {
        if row < self.top {
            self.top = row;
        } else if row >= self.top + rows {
            self.top = row + 1 - rows;
        }
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let c = Self::content(win);
        let l = Self::layout(win);
        r.fill_rect(c, p.background);
        let area = self.area(win);
        // A track that started by itself: its row into view.
        let current = SHARED.lock().current;
        if current != self.seen {
            self.seen = current;
            if let Some(i) = current {
                self.show_row(i, area.rows);
            }
        }
        let s = SHARED.lock();
        self.count = s.list.len();

        // The cover, or a note.
        r.fill_rect(l.cover, p.surface);
        match &s.cover {
            Some(t) => crate::gui::thumbs::draw(t, l.cover.x, l.cover.y, COVER),
            None => crate::gui::file_icons::draw(&r, crate::gui::file_icons::Kind::Audio, l.cover.x + 16, l.cover.y + 16, 64, p),
        }
        r.stroke_rect(l.cover, p.border);

        // What it is.
        let tx = l.cover.x + COVER + 14;
        let tw = c.x + c.w as i32 - 12 - tx;
        let line = |text: &str, i: i32, colour: Color| r.draw_text(&r.fit_text(text, tw), tx, c.y + 18 + i * 22, colour);
        let name = s.current.and_then(|i| s.list.get(i)).map(|t| t.name.as_str());
        match name {
            Some(name) => {
                line(if s.title.is_empty() { name } else { &s.title }, 0, p.text_primary);
                line(&s.artist, 1, p.text_primary);
                line(&s.album, 2, p.text_secondary);
                match s.error {
                    Some(e) => line(e, 3, p.danger),
                    None if !mixer::present() => line("There is no sound device", 3, p.warning),
                    None => line(&s.format, 3, p.text_secondary),
                }
            }
            None => {
                line("Nothing is playing", 0, p.text_primary);
                line("Open a WAV, MP3, FLAC or Ogg file to play it.", 1, p.text_secondary);
                line("Those in your Music folder are listed below.", 2, p.text_secondary);
            }
        }

        // The place in it.
        let ms = match self.held {
            Held::Place(ms) => ms,
            _ => s.position_ms,
        };
        let at = time_text(ms);
        r.draw_text(&at, l.place.x - 10 - r.text_width(&at), l.place.y - 2, p.text_primary);
        if s.loaded {
            let total = s.total_ms.map_or(String::from("-:--"), time_text);
            r.draw_text(&total, l.place.x + l.place.w as i32 + 10, l.place.y - 2, p.text_secondary);
        }
        let slider = |track: Rect, at: u64, of: u64, on: bool| {
            let part = (at.min(of) as u128 * 1000 / of.max(1) as u128) as i32;
            look::bar(track, if on { part } else { 0 }, on, p.accent, &p);
        };
        slider(l.place, ms, s.total_ms.unwrap_or(0), s.loaded && s.total_ms.is_some());

        // The buttons.
        let any = !s.list.is_empty();
        let can_next = s.current.map_or(any, |i| i + 1 < s.list.len());
        look::sign_button(l.previous, PREVIOUS, 20, look::Kind::Plain.when(any), &p);
        look::sign_button(l.next, NEXT, 20, look::Kind::Plain.when(can_next), &p);
        look::sign_button(l.play, if s.playing { PAUSE } else { PLAY }, 20, look::Kind::Main.when(any), &p);

        look::button(l.open, "Open...", look::Kind::Plain, &p);

        let label = format!("Volume {}%", s.volume);
        let at = l.volume.x - 14 - r.text_width("Volume 100%");
        if at > l.open.x + l.open.w as i32 + 8 {
            r.draw_text(&label, at, l.volume.y - 2, p.text_secondary);
        }
        slider(l.volume, s.volume as u64, 100, true);

        // The playlist.
        let hy = c.y + TOP_H;
        r.fill_rect(Rect::new(c.x, hy, c.w, HEADER_H as u32), p.surface);
        let n = s.list.len();
        let heading = match s.current {
            Some(i) => format!("Playlist: {} of {}", i + 1, n),
            None if n == 0 => String::from("Playlist"),
            None => format!("Playlist: {} file{}", n, if n == 1 { "" } else { "s" }),
        };
        r.draw_text(&heading, c.x + 12, hy + 7, p.text_secondary);
        let right = c.x + c.w as i32 - BAR_W - 4;
        for (k, t) in s.list.iter().enumerate().skip(self.top).take(area.rows) {
            let y = area.y + (k - self.top) as i32 * ROW_H;
            if self.picked == k {
                look::chosen(Rect::new(c.x + 3, y, (right - c.x - 3) as u32, ROW_H as u32), &p);
            }
            let here = s.current == Some(k);
            if here {
                look::icon_of(PLAY, c.x + 14, y + ROW_H / 2, 14, 0, p.accent);
            }
            let (note, colour) = if t.bad { ("Can't be played", p.warning) } else { ("", if here && self.picked != k { p.accent } else { p.text_primary }) };
            let note_w = if note.is_empty() { 0 } else { r.text_width(note) + 12 };
            r.draw_text(&r.fit_text(&t.name, right - c.x - 30 - note_w), c.x + 24, y + 6, colour);
            r.draw_text(note, right - note_w, y + 6, p.warning);
        }
        drop(s);
        self.draw_bar(&r, area, p.surface, p.border, p.accent);
    }
}

impl Scrollable for Music {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let c = Self::content(win);
        let y = c.y + TOP_H + HEADER_H;
        let h = (c.y + c.h as i32 - y).max(ROW_H) as u32;
        ScrollArea { right: win.x + win.w as i32 - 1, y, h, rows: ((h as i32 / ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize { self.count }
    fn raw_top(&self) -> usize { self.top }
    fn set_top(&mut self, top: usize, _max: usize) { self.top = top; }
    fn grab(&self) -> Option<i32> { self.grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.grab = grab; }
}
