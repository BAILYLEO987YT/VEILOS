//! The PDF viewer: a window onto a PDF file (userland::pdf reads and draws
//! it).
//!
//! - The pages one above another; the wheel, the scroll bar, the arrows,
//!   Page Up/Down, Home and End move through them. A page's number typed in
//!   the toolbar goes to it.
//! - Zoom: + and -, or Ctrl with the wheel; fit the window's width or the
//!   whole page.
//! - Find (Ctrl+F): every match is marked, Enter and F3 go to the next.
//! - Text is selected with the mouse (a double click: the word) or Ctrl+A,
//!   and copied with Ctrl+C.
//! - A file with a password asks for it.
//!
//! Each window has a thread, on another CPU where there is one, that owns
//! the document: it reads the file, draws pages a band at a time, reads
//! their text and searches. The window paints what's ready and asks for the
//! rest (`Desk`), so a slow page never holds up the desktop. The thread
//! gives its CPU up regularly, and work no longer wanted is called off.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gfx::render2d::{Color32, IRect};
use crate::gui::desktop::{notify, NotifCategory, DESKTOP_WM};
use crate::gui::gui_toolkit::{ColorPalette, Rect, Renderer, ACTIVE_THEME};
use crate::userland::apps::{human_size, ScrollArea, Scrollable, BAR_W};
use crate::userland::pdf::{self, Bitmap, Document, Error, Face, Limits, PageText, TrueType};

include!("pdf/face_files.rs");

pub const MAX_VIEWERS: usize = 4;
pub static PDF_POOL: [Mutex<PdfViewer>; MAX_VIEWERS] = [const { Mutex::new(PdfViewer::new()) }; MAX_VIEWERS];
/// Each one's window, readable without its lock.
static WINDOWS: [AtomicU32; MAX_VIEWERS] = [const { AtomicU32::new(0) }; MAX_VIEWERS];
/// A thread has something new to show.
static UPDATED: AtomicBool = AtomicBool::new(false);

/// The threads' stacks: a page's forms, patterns and glyphs nest
/// (tools/pdftest runs its damaged files on half of this).
const STACK: usize = 256 * 1024;
/// Left free of the kernel's heap whatever a PDF wants.
const HEAP_RESERVE: usize = 24 << 20;
/// Pages are drawn in bands of about this many pixels.
const BAND_PIXELS: i32 = 1_200_000;
/// Pages' texts kept.
const TEXTS_KEPT: usize = 12;
const MAX_HITS: usize = 2000;
/// The most text copied at once.
const MAX_COPY: usize = 8 << 20;

const TOOLBAR_H: i32 = 34;
const FIND_H: i32 = 30;
const STATUS_H: i32 = 20;
/// Between pages, and around them.
const GAP: i32 = 10;
/// The scroll bar's unit, in pixels.
const ROW_H: i32 = 20;
/// Zoom is in pixels to a point, in 1/4096ths. 100% is 96 to the inch.
const ZOOM_100: u32 = 4096 * 96 / 72;
const ZOOMS: [u32; 14] = [25, 33, 50, 67, 75, 90, 100, 110, 125, 150, 200, 300, 400, 600];

/// The viewer slot whose window is `id`.
pub fn slot(id: u32) -> Option<usize> {
    if id == 0 {
        return None;
    }
    WINDOWS.iter().position(|w| w.load(Ordering::Acquire) == id)
}

// -----| between the window and its thread |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct BandKey {
    page: usize,
    zoom: u32,
    band: i32,
}

/// A place in the text: a page, and a caret in it.
type Spot = (usize, usize);

struct Hit {
    page: usize,
    boxes: Vec<[f32; 4]>,
}

/// What the window wants and what the thread has made.
struct Desk {
    /// The document, while the thread isn't running.
    doc: Option<Box<Document>>,
    running: bool,
    /// Open the file, with this password.
    open: Option<String>,
    /// What's on show and not drawn yet; replaced as the view moves.
    bands: Vec<BandKey>,
    /// The band being drawn.
    drawing: Option<BandKey>,
    texts: Vec<usize>,
    /// What to find, the page to start from, and how many pages are done.
    find: Option<(Vec<char>, usize, usize)>,
    copy: Option<(Spot, Spot)>,

    opened: Option<Result<(Vec<(f64, f64)>, Option<String>), Error>>,
    drawn: Vec<(BandKey, Result<Bitmap, Error>)>,
    read: Vec<(usize, Arc<PageText>)>,
    hits: Vec<Hit>,
    copied: Option<(String, bool)>,
}

struct Shared {
    path: String,
    /// Stop the document's work now.
    cancel: Arc<AtomicBool>,
    /// The window has closed.
    closed: AtomicBool,
    desk: Mutex<Desk>,
}

/// One thing for the thread to do.
enum Job {
    Open(String),
    Text(usize),
    Copy(Spot, Spot),
    Band(BandKey),
    Find(Vec<char>, usize),
}

impl Desk {
    fn next(&mut self, pages: usize) -> Option<Job> {
        if let Some(p) = self.open.take() {
            return Some(Job::Open(p));
        }
        if let Some((a, b)) = self.copy.take() {
            return Some(Job::Copy(a, b));
        }
        if !self.bands.is_empty() {
            let k = self.bands.remove(0);
            self.drawing = Some(k);
            return Some(Job::Band(k));
        }
        if let Some(p) = self.texts.pop() {
            return Some(Job::Text(p));
        }
        match &mut self.find {
            Some((needle, start, done)) if *done < pages => {
                let page = (*start + *done) % pages;
                *done += 1;
                Some(Job::Find(needle.clone(), page))
            }
            _ => None,
        }
    }
}

/// May the PDF code take `bytes` more of the heap?
fn memory_check(bytes: usize) -> bool {
    let (used, size) = crate::mm::allocator::heap_usage();
    used.saturating_add(bytes).saturating_add(HEAP_RESERVE) <= size
}

/// Called often during long work, with no lock held.
fn pause() {
    crate::sched::kthread::yield_if_slice_used(10);
}

/// The lent fonts read so far; Some(None) for one that can't be.
static FACES: Mutex<[Option<Option<Arc<TrueType>>>; FACE_FILES.len()]> = Mutex::new([const { None }; FACE_FILES.len()]);

fn face(f: Face) -> Option<Arc<TrueType>> {
    let i = f.0 as usize;
    if let Some(known) = FACES.lock().get(i)? {
        return known.clone();
    }
    // Read with no lock held: another window's thread may want one too.
    let path = format!("/FONTS/{}", FACE_FILES[i]);
    let size = VFS.stat(&path).map_or(0, |s| s.size as usize);
    let font = if size > 0 && memory_check(size) {
        VFS.read_file(&path).ok().and_then(|d| TrueType::parse(Arc::new(d)).ok()).map(Arc::new)
    } else {
        None
    };
    if font.is_none() {
        crate::serial_println!("[PDF] {} can't be read: text that needs it is left out", path);
    }
    FACES.lock()[i] = Some(font.clone());
    font
}

fn start(shared: &Arc<Shared>) {
    {
        let mut desk = shared.desk.lock();
        if desk.running {
            return;
        }
        desk.running = true;
    }
    pdf::set_memory_check(memory_check);
    pdf::set_checkpoint(pause);
    pdf::set_face_source(face);
    let shared = shared.clone();
    // An application processor, if one is running, so that the desktop's
    // CPU keeps drawing.
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    let cpu = if online == 0 { 0 } else { online.trailing_zeros() as usize };
    crate::sched::kthread::spawn_on_stack(cpu, "pdf", STACK, move || work(&shared));
}

/// The thread: everything asked for, then it ends, leaving the document.
fn work(shared: &Shared) {
    let mut doc = shared.desk.lock().doc.take();
    loop {
        let job = {
            let mut desk = shared.desk.lock();
            desk.drawing = None;
            let job = if shared.closed.load(Ordering::Acquire) { None } else { desk.next(doc.as_ref().map_or(0, |d| d.page_count())) };
            match job {
                Some(j) => {
                    // The last job's calling off isn't this one's.
                    shared.cancel.store(false, Ordering::Release);
                    j
                }
                None => {
                    if let Some(d) = &doc {
                        d.trim();
                    }
                    if !shared.closed.load(Ordering::Acquire) {
                        desk.doc = doc.take();
                    }
                    desk.running = false;
                    break;
                }
            }
        };
        run(shared, &mut doc, job);
        UPDATED.store(true, Ordering::Release);
        pause();
    }
    // (Closed: the document goes here, not under the lock.)
    drop(doc);
}

fn run(shared: &Shared, doc: &mut Option<Box<Document>>, job: Job) {
    if let Job::Open(password) = job {
        *doc = None;
        let r = open_document(shared, &password);
        let mut desk = shared.desk.lock();
        match r {
            Ok((d, sizes, title)) => {
                *doc = Some(d);
                desk.opened = Some(Ok((sizes, title)));
            }
            Err(e) => desk.opened = Some(Err(e)),
        }
        return;
    }
    let Some(doc) = doc else { return };
    match job {
        Job::Open(_) => {}
        Job::Band(key) => {
            let r = draw_band(doc, key);
            if !matches!(r, Err(Error::Cancelled)) {
                shared.desk.lock().drawn.push((key, r));
            }
        }
        Job::Text(page) => {
            let text = match pdf::text(doc, page) {
                Err(Error::Cancelled) => return,
                r => Arc::new(r.unwrap_or_default()),
            };
            shared.desk.lock().read.push((page, text));
        }
        Job::Find(needle, page) => {
            let Ok(text) = pdf::text(doc, page) else { return };
            let found = text.find(&needle);
            let mut desk = shared.desk.lock();
            // Not if something else is wanted by now.
            if desk.find.as_ref().is_some_and(|f| f.0 == needle) {
                for (a, b) in found {
                    if desk.hits.len() < MAX_HITS {
                        desk.hits.push(Hit { page, boxes: text.boxes(a, b) });
                    }
                }
            }
        }
        Job::Copy(a, b) => {
            let (mut out, mut whole) = (String::new(), true);
            for page in a.0..=b.0.min(doc.page_count().saturating_sub(1)) {
                let Ok(t) = pdf::text(doc, page) else { return };
                let part = t.slice(if page == a.0 { a.1 } else { 0 }, if page == b.0 { b.1 } else { usize::MAX });
                if out.len() + part.len() > MAX_COPY || !memory_check((out.len() + part.len()) * 4) {
                    whole = false;
                    break;
                }
                if page > a.0 {
                    out.push('\n');
                }
                out.push_str(&part);
            }
            shared.desk.lock().copied = Some((out.replace('\n', "\r\n"), whole));
        }
    }
}

type Opened = (Box<Document>, Vec<(f64, f64)>, Option<String>);

fn open_document(shared: &Shared, password: &str) -> Result<Opened, Error> {
    // (The window asked whether this user may read it.)
    let size = VFS.stat(&shared.path).ok_or(Error::NotPdf)?.size as usize;
    if !memory_check(size) {
        return Err(Error::Memory);
    }
    let data = VFS.read_file(&shared.path).map_err(|_| Error::Unsupported("The file can't be read"))?;
    let limits = Limits::for_heap(crate::mm::allocator::heap_size());
    let doc = Box::new(Document::open(data, password.as_bytes(), limits, shared.cancel.clone())?);
    let sizes = pdf::page_sizes(&doc)?;
    let title = doc.title().ok().flatten().filter(|t| !t.eq_ignore_ascii_case("untitled"));
    if doc.repaired {
        crate::serial_println!("[PDF] {}: its table of contents was damaged; searched for its {} pages", shared.path, sizes.len());
    }
    Ok((doc, sizes, title))
}

fn scale_of(zoom: u32) -> f64 {
    zoom as f64 / 4096.0
}

fn band_height(w: i32) -> i32 {
    (BAND_PIXELS / w.max(1)).max(64)
}

fn draw_band(doc: &Document, key: BandKey) -> Result<Bitmap, Error> {
    let scale = scale_of(key.zoom);
    let (w, _) = pdf::pixel_size(pdf::page_size(doc, key.page)?, scale);
    let h = band_height(w);
    let began = crate::arch::time::now_ms();
    let b = pdf::render(doc, key.page, scale, key.band * h, (key.band + 1) * h);
    if let Ok(b) = &b {
        crate::trace_println!("[PDF] page {} band {}: {}x{} in {} ms {:?}", key.page + 1, key.band, b.w, b.h, crate::arch::time::now_ms() - began, b.notes);
    }
    b
}

// -----| the window |-----

#[derive(Clone, Copy, PartialEq)]
enum Zoom {
    Width,
    Page,
    At(u32),
}

/// What typing goes to.
#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Pages,
    Number,
    Find,
    Password,
}

enum Stage {
    Opening,
    /// Needs a password; true: another than the one typed.
    Locked(bool),
    Failed(Error),
    Open,
}

struct Band {
    key: BandKey,
    /// Why there's no picture, if there isn't.
    map: Result<Bitmap, Error>,
    used: u64,
}

pub struct PdfViewer {
    pub window_id: u32,
    shared: Option<Arc<Shared>>,
    stage: Stage,
    title: Option<String>,
    /// In points.
    sizes: Vec<(f64, f64)>,
    zoom_mode: Zoom,
    /// What the layout below was made at; 0: not yet.
    zoom: u32,
    /// Each page's top, in pixels, and the end of the last.
    tops: Vec<i64>,
    /// The widest page.
    widest: i32,
    scroll_x: i32,
    scroll_y: i64,
    /// The pages' part of the window when last painted.
    view: Rect,
    grab: Option<i32>,
    /// The bar along the foot being dragged: where in the thumb.
    side_grab: Option<i32>,
    bands: Vec<Band>,
    paints: u64,
    texts: Vec<(usize, Arc<PageText>)>,
    /// Where the selection started and ended; `selecting`: the button's down.
    select: Option<(Spot, Spot)>,
    selecting: bool,
    last_press: (u64, i32, i32),
    last_scroll: u64,
    focus: Focus,
    number: String,
    password: String,
    finding: bool,
    query: String,
    hits: Vec<Hit>,
    /// The one gone to.
    hit: Option<usize>,
    searched: usize,
}

/// The toolbar's parts, and the find bar's.
struct Bar {
    prev: Rect,
    number: Rect,
    count_x: i32,
    next: Rect,
    minus: Rect,
    percent: Rect,
    plus: Rect,
    width: Rect,
    page: Rect,
    find: Rect,
    query: Rect,
    back: Rect,
    on: Rect,
    close: Rect,
}

fn content(win: Rect) -> Rect {
    Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38))
}

fn bar(win: Rect, pages: usize) -> Bar {
    let c = content(win);
    let y = c.y + 6;
    let mut x = c.x + 8;
    let mut take = |w: i32, gap: i32| {
        let r = Rect::new(x, y, w as u32, 22);
        x += w + gap;
        r
    };
    let prev = take(24, 4);
    let number = take(46, 6);
    let digits = format!("{}", pages).len() as i32;
    let count = take(28 + digits * 8, 4);
    let next = take(24, 16);
    let minus = take(24, 0);
    let percent = take(52, 0);
    let plus = take(24, 8);
    let width = take(76, 4);
    let page = take(72, 16);
    let find = take(48, 0);
    let fy = c.y + TOOLBAR_H + 4;
    let right = c.x + c.w as i32 - 8;
    let close = Rect::new(right - 22, fy, 22, 22);
    let on = Rect::new(close.x - 52, fy, 48, 22);
    let back = Rect::new(on.x - 72, fy, 68, 22);
    let query = Rect::new(c.x + 48, fy, (c.w as i32 / 2 - 60).clamp(80, 320) as u32, 22);
    Bar { prev, number, count_x: count.x, next, minus, percent, plus, width, page, find, query, back, on, close }
}

/// Open the PDF at `path` in a window of its own.
pub fn open(path: &str) {
    if !crate::security::access::user_may(path, crate::security::access::Op::Read) {
        return;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let size = VFS.stat(path).map_or(0, |s| s.size as usize);
    let max = crate::mm::allocator::heap_size() / 4;
    if size > max {
        notify(
            NotifCategory::Warning,
            "Open",
            &format!("{} is too large for the PDF Viewer ({}; it opens files up to {})", name, human_size(size as u64), human_size(max as u64)),
        );
        return;
    }
    let Some(idx) = WINDOWS.iter().position(|w| w.load(Ordering::Acquire) == 0) else {
        notify(NotifCategory::Warning, "PDF Viewer", "Too many open: close one first");
        return;
    };
    let id = DESKTOP_WM.lock().open_cascaded("pdf", &format!("{} - PDF Viewer", name), 80, 50, 860, 620, 0);
    let mut v = PDF_POOL[idx].lock();
    *v = PdfViewer::new();
    v.window_id = id;
    let shared = Arc::new(Shared {
        path: String::from(path),
        cancel: Arc::new(AtomicBool::new(false)),
        closed: AtomicBool::new(false),
        desk: Mutex::new(Desk {
            doc: None,
            running: false,
            open: Some(String::new()),
            bands: Vec::new(),
            drawing: None,
            texts: Vec::new(),
            find: None,
            copy: None,
            opened: None,
            drawn: Vec::new(),
            read: Vec::new(),
            hits: Vec::new(),
            copied: None,
        }),
    });
    v.shared = Some(shared.clone());
    WINDOWS[idx].store(id, Ordering::Release);
    drop(v);
    start(&shared);
}

/// From the desktop's loop: what the threads have made is taken up, and
/// closed windows' documents let go.
pub fn tick() {
    if WINDOWS.iter().all(|w| w.load(Ordering::Acquire) == 0) {
        return;
    }
    let live: Vec<u32> = DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect();
    for (w, pool) in WINDOWS.iter().zip(&PDF_POOL) {
        let id = w.load(Ordering::Acquire);
        if id != 0 && !live.contains(&id) {
            let mut v = pool.lock();
            if let Some(s) = &v.shared {
                s.closed.store(true, Ordering::Release);
                s.cancel.store(true, Ordering::Release);
            }
            *v = PdfViewer::new();
            w.store(0, Ordering::Release);
        }
    }
    if WINDOWS.iter().all(|w| w.load(Ordering::Acquire) == 0) {
        for f in FACES.lock().iter_mut() {
            *f = None;
        }
    }
    if !UPDATED.swap(false, Ordering::AcqRel) {
        return;
    }
    for (w, pool) in WINDOWS.iter().zip(&PDF_POOL) {
        pool.lock().take_up();
        let id = w.load(Ordering::Acquire);
        if id != 0 {
            crate::gui::damage::window(id);
        }
    }
}

/// The wheel with Ctrl (zoom) or Shift (across) over window `id`; true if
/// it was that. May run in the timer interrupt: try_lock only.
pub fn wheel(id: u32, wheel: i32) -> bool {
    let Some(idx) = slot(id) else { return false };
    let (ctrl, shift) = (crate::CTRL_HELD.load(Ordering::Relaxed), crate::SHIFT_HELD.load(Ordering::Relaxed));
    if !ctrl && !shift {
        return false;
    }
    if let Some(mut v) = PDF_POOL[idx].try_lock() {
        if ctrl {
            v.zoom_step(wheel < 0);
        } else {
            v.scroll_x += wheel * 60;
            v.keep_in();
        }
        UPDATED.store(true, Ordering::Release);
    }
    true
}

/// The pointer, from the input poll: a selection or the bar along the foot
/// being dragged. try_lock only, as `wheel`.
pub fn drag(x: i32, y: i32, left: bool) {
    for pool in &PDF_POOL {
        let Some(mut v) = pool.try_lock() else { continue };
        if v.selecting || v.side_grab.is_some() {
            if v.dragged(x, y, left) {
                UPDATED.store(true, Ordering::Release);
            }
        }
    }
}

impl PdfViewer {
    pub const fn new() -> PdfViewer {
        PdfViewer {
            window_id: 0,
            shared: None,
            stage: Stage::Opening,
            title: None,
            sizes: Vec::new(),
            zoom_mode: Zoom::Width,
            zoom: 0,
            tops: Vec::new(),
            widest: 0,
            scroll_x: 0,
            scroll_y: 0,
            view: Rect { x: 0, y: 0, w: 0, h: 0 },
            grab: None,
            side_grab: None,
            bands: Vec::new(),
            paints: 0,
            texts: Vec::new(),
            select: None,
            selecting: false,
            last_press: (0, 0, 0),
            last_scroll: 0,
            focus: Focus::Pages,
            number: String::new(),
            password: String::new(),
            finding: false,
            query: String::new(),
            hits: Vec::new(),
            hit: None,
            searched: 0,
        }
    }

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    /// Change what's asked of the thread, and have it running.
    fn ask(&self, f: impl FnOnce(&mut Desk)) {
        let Some(s) = &self.shared else { return };
        f(&mut s.desk.lock());
        start(s);
    }

    /// Take up what the thread has made.
    fn take_up(&mut self) {
        let Some(s) = self.shared.clone() else { return };
        let (opened, drawn, read, mut hits, copied, searched) = {
            let mut d = s.desk.lock();
            let done = d.find.as_ref().map_or(0, |f| f.2);
            (d.opened.take(), core::mem::take(&mut d.drawn), core::mem::take(&mut d.read), core::mem::take(&mut d.hits), d.copied.take(), done)
        };
        match opened {
            Some(Ok((sizes, title))) => {
                self.sizes = sizes;
                self.title = title;
                self.zoom = 0;
                self.stage = Stage::Open;
                self.focus = Focus::Pages;
                self.password.clear();
            }
            Some(Err(Error::Password)) => {
                self.stage = Stage::Locked(!self.password.is_empty());
                self.password.clear();
                self.focus = Focus::Password;
            }
            Some(Err(e)) => self.stage = Stage::Failed(e),
            None => {}
        }
        for (key, map) in drawn {
            self.bands.retain(|b| b.key != key);
            self.bands.push(Band { key, map, used: self.paints });
        }
        for t in read {
            self.texts.retain(|k| k.0 != t.0);
            // (All that are on show, at least, or they'd be read for ever.)
            if self.texts.len() >= TEXTS_KEPT.max(self.shown_pages().len() + 1) {
                self.texts.remove(0);
            }
            self.texts.push(t);
        }
        self.searched = searched;
        // Enough found: the rest of the pages needn't be looked through.
        hits.truncate(MAX_HITS - self.hits.len().min(MAX_HITS));
        if self.hits.len() + hits.len() >= MAX_HITS {
            self.searched = self.sizes.len();
            s.desk.lock().find = None;
        }
        if !hits.is_empty() {
            let current = self.hit.map(|h| self.hits[h].page).zip(self.hit);
            let new_first = hits[0].page;
            // In the order of the pages (each page's come together).
            let before = hits.iter().filter(|h| current.is_some_and(|(p, _)| h.page < p)).count();
            self.hits.extend(hits);
            self.hits.sort_by_key(|h| h.page);
            match self.hit {
                Some(h) => self.hit = Some(h + before),
                None => {
                    self.hit = self.hits.iter().position(|h| h.page == new_first);
                    self.show_hit();
                }
            }
        }
        if let Some((text, whole)) = copied {
            if text.is_empty() {
                notify(NotifCategory::Warning, "Copy", "There's no text there to copy");
            } else {
                crate::gui::clipboard::CLIPBOARD.lock().copy_text(text, 0, false);
                if !whole {
                    notify(NotifCategory::Warning, "Copy", "That's too much text to copy at once: the first part was copied");
                }
            }
        }
    }

    // -----| where things are |-----

    fn view_rect(&self, win: Rect) -> Rect {
        let c = content(win);
        let top = TOOLBAR_H + if self.finding { FIND_H } else { 0 };
        Rect::new(c.x, c.y + top, (c.w as i32 - BAR_W).max(1) as u32, (c.h as i32 - top - STATUS_H).max(1) as u32)
    }

    fn page_px(&self, page: usize) -> (i32, i32) {
        self.sizes.get(page).map_or((1, 1), |s| pdf::pixel_size(*s, scale_of(self.zoom)))
    }

    /// Lay the pages out for the window as it is, keeping the place.
    fn lay_out(&mut self, win: Rect) {
        self.view = self.view_rect(win);
        if self.sizes.is_empty() {
            return;
        }
        let (vw, vh) = (self.view.w as i32, self.view.h as i32);
        let here = self.current_page();
        let fit = |space: i32, points: f64| ((space.max(20) as f64 * 4096.0 / points.max(1.0)) as u32).clamp(ZOOM_100 / 10, ZOOM_100 * 6);
        let zoom = match self.zoom_mode {
            Zoom::At(z) => z,
            Zoom::Width => fit(vw - 2 * GAP, self.sizes.iter().fold(1.0, |m, s| if s.0 > m { s.0 } else { m })),
            Zoom::Page => {
                let s = self.sizes[here];
                fit(vw - 2 * GAP, s.0).min(fit(vh - 2 * GAP, s.1))
            }
        };
        if zoom != self.zoom {
            // The point at the middle of the view stays there (or the top,
            // when that's what is on show).
            let anchor = if self.zoom == 0 || self.scroll_y == 0 { None } else {
                let mid = self.scroll_y + vh as i64 / 2;
                let p = self.page_at(mid);
                Some((p, (mid - self.tops[p]) as f64 / self.page_px(p).1 as f64, (self.scroll_x + vw / 2) as f64 / self.widest.max(vw) as f64))
            };
            self.zoom = zoom;
            self.tops.clear();
            self.widest = 0;
            let mut y = GAP as i64;
            for i in 0..self.sizes.len() {
                let (w, h) = self.page_px(i);
                self.tops.push(y);
                self.widest = self.widest.max(w + 2 * GAP);
                y += (h + GAP) as i64;
            }
            self.tops.push(y);
            if let Some((p, f, fx)) = anchor {
                self.scroll_y = self.tops[p] + (f * self.page_px(p).1 as f64) as i64 - vh as i64 / 2;
                self.scroll_x = (fx * self.widest.max(vw) as f64) as i32 - vw / 2;
            }
        }
        self.keep_in();
    }

    fn keep_in(&mut self) {
        self.scroll_y = self.scroll_y.clamp(0, self.max_y());
        self.scroll_x = self.scroll_x.clamp(0, (self.widest - self.view.w as i32).max(0));
    }

    fn height(&self) -> i64 {
        self.tops.last().copied().unwrap_or(0)
    }

    fn max_y(&self) -> i64 {
        (self.height() - self.view.h as i64).max(0)
    }

    /// The page at `y` down the document (or the one before the gap there).
    fn page_at(&self, y: i64) -> usize {
        self.tops.partition_point(|&t| t <= y).saturating_sub(1).min(self.sizes.len().saturating_sub(1))
    }

    /// The page that's most of the view.
    fn current_page(&self) -> usize {
        self.page_at(self.scroll_y + self.view.h as i64 / 2)
    }

    /// A page's left edge on the screen.
    fn page_x(&self, page: usize) -> i32 {
        let across = self.widest.max(self.view.w as i32);
        self.view.x + (across - self.page_px(page).0) / 2 - self.scroll_x
    }

    fn page_y(&self, page: usize) -> i32 {
        (self.view.y as i64 + self.tops[page] - self.scroll_y).clamp(-1 << 28, 1 << 28) as i32
    }

    fn shown_pages(&self) -> core::ops::Range<usize> {
        if self.tops.is_empty() {
            return 0..0;
        }
        self.page_at(self.scroll_y)..self.page_at(self.scroll_y + self.view.h as i64) + 1
    }

    fn go_to_page(&mut self, page: usize) {
        if self.tops.is_empty() {
            return;
        }
        let p = page.min(self.sizes.len() - 1);
        self.scroll_y = self.tops[p] - GAP as i64 / 2;
        self.keep_in();
    }

    /// The caret nearest a place on the screen, if that page's text is read.
    fn spot_at(&self, x: i32, y: i32) -> Option<Spot> {
        if self.tops.is_empty() {
            return None;
        }
        let page = self.page_at(self.scroll_y + (y - self.view.y) as i64);
        let text = &self.texts.iter().find(|t| t.0 == page)?.1;
        let s = scale_of(self.zoom);
        let caret = text.caret(((x - self.page_x(page)) as f64 / s) as f32, ((y - self.page_y(page)) as f64 / s) as f32)?;
        Some((page, caret))
    }

    /// Over something typed in, or text that can be selected.
    pub fn over_text(&self, win: Rect, x: i32, y: i32) -> bool {
        let b = bar(win, self.sizes.len());
        if b.number.contains(x, y) || self.finding && b.query.contains(x, y) {
            return true;
        }
        if !self.view.contains(x, y) || self.tops.is_empty() {
            return false;
        }
        let page = self.page_at(self.scroll_y + (y - self.view.y) as i64);
        let s = scale_of(self.zoom);
        let (px, py) = (((x - self.page_x(page)) as f64 / s) as f32, ((y - self.page_y(page)) as f64 / s) as f32);
        self.texts.iter().any(|t| t.0 == page && t.1.over(px, py))
    }

    // -----| doing things |-----

    fn zoom_step(&mut self, closer: bool) {
        if self.zoom == 0 {
            return;
        }
        let steps = ZOOMS.iter().map(|z| z * ZOOM_100 / 100);
        let to = if closer { steps.clone().find(|&z| z > self.zoom + self.zoom / 50) } else { steps.clone().rev().find(|&z| z + z / 50 < self.zoom) };
        if let Some(z) = to {
            self.zoom_mode = Zoom::At(z);
        }
    }

    fn try_password(&mut self) {
        let p = self.password.clone();
        self.stage = Stage::Opening;
        self.focus = Focus::Pages;
        self.ask(|d| d.open = Some(p));
    }

    /// What's typed in the find box, from the page on show.
    fn search(&mut self) {
        self.hits.clear();
        self.hit = None;
        self.searched = 0;
        let needle = pdf::needle(&self.query);
        let from = self.current_page();
        if let Some(s) = &self.shared {
            let mut d = s.desk.lock();
            d.hits.clear();
            d.find = None;
        }
        if !needle.is_empty() && matches!(self.stage, Stage::Open) {
            self.ask(|d| d.find = Some((needle, from, 0)));
        }
    }

    fn next_hit(&mut self, on: bool) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        self.hit = Some(match self.hit {
            Some(h) if on => (h + 1) % n,
            Some(h) => (h + n - 1) % n,
            None => 0,
        });
        self.show_hit();
    }

    /// Bring the match gone to into view.
    fn show_hit(&mut self) {
        let Some((page, Some(b))) = self.hit.map(|h| (self.hits[h].page, self.hits[h].boxes.first().copied())) else { return };
        if self.tops.is_empty() {
            return;
        }
        let s = scale_of(self.zoom);
        let (top, bottom) = (self.tops[page] + (b[1] as f64 * s) as i64, self.tops[page] + (b[3] as f64 * s) as i64);
        if top < self.scroll_y + 20 || bottom > self.scroll_y + self.view.h as i64 - 20 {
            self.scroll_y = top - self.view.h as i64 / 3;
        }
        let across = (self.widest.max(self.view.w as i32) - self.page_px(page).0) / 2;
        let (left, right) = (across + (b[0] as f64 * s) as i32, across + (b[2] as f64 * s) as i32);
        if left < self.scroll_x || right > self.scroll_x + self.view.w as i32 {
            self.scroll_x = left - self.view.w as i32 / 3;
        }
        self.keep_in();
    }

    fn open_find(&mut self) {
        if matches!(self.stage, Stage::Open) {
            self.finding = true;
            self.focus = Focus::Find;
        }
    }

    fn close_find(&mut self) {
        self.finding = false;
        self.focus = Focus::Pages;
        self.query.clear();
        self.search();
    }

    fn selection(&self) -> Option<(Spot, Spot)> {
        let (a, b) = self.select?;
        if a == b { None } else { Some((a.min(b), a.max(b))) }
    }

    /// Ctrl+C.
    pub fn copy(&mut self) {
        let Some((a, b)) = self.selection() else { return };
        self.ask(|d| d.copy = Some((a, b)));
    }

    /// Ctrl+A: the whole document.
    pub fn select_all(&mut self) {
        if !self.sizes.is_empty() && self.focus == Focus::Pages {
            self.select = Some(((0, 0), (self.sizes.len() - 1, usize::MAX)));
        }
    }

    pub fn ctrl_key(&mut self, c: char) {
        if c == 'f' {
            self.open_find();
        }
    }

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        self.lay_out(win);
        let b = bar(win, self.sizes.len());
        let here = self.current_page();
        if self.focus != Focus::Password {
            self.focus = Focus::Pages;
        }
        if !matches!(self.stage, Stage::Open) {
            return;
        }
        if y < content(win).y + TOOLBAR_H {
            if b.prev.contains(x, y) {
                self.go_to_page(here.saturating_sub(1));
            } else if b.next.contains(x, y) {
                self.go_to_page(here + 1);
            } else if b.number.contains(x, y) {
                self.focus = Focus::Number;
                self.number.clear();
            } else if b.minus.contains(x, y) {
                self.zoom_step(false);
            } else if b.plus.contains(x, y) {
                self.zoom_step(true);
            } else if b.percent.contains(x, y) {
                self.zoom_mode = Zoom::At(ZOOM_100);
            } else if b.width.contains(x, y) {
                self.zoom_mode = Zoom::Width;
            } else if b.page.contains(x, y) {
                self.zoom_mode = Zoom::Page;
            } else if b.find.contains(x, y) {
                if self.finding { self.close_find() } else { self.open_find() }
            }
            return;
        }
        if self.finding && y < content(win).y + TOOLBAR_H + FIND_H {
            self.focus = Focus::Find;
            if b.back.contains(x, y) {
                self.next_hit(false);
            } else if b.on.contains(x, y) {
                self.next_hit(true);
            } else if b.close.contains(x, y) {
                self.close_find();
            }
            return;
        }
        if let Some((track, thumb)) = self.side_bar() {
            if track.contains(x, y) {
                if thumb.contains(x, y) {
                    self.side_grab = Some(x - thumb.x);
                } else {
                    let page = self.view.w as i32 * 3 / 4;
                    self.scroll_x += if x < thumb.x { -page } else { page };
                    self.keep_in();
                }
                return;
            }
        }
        if !self.view.contains(x, y) {
            return;
        }
        let now = crate::arch::time::now_ms();
        let (at, lx, ly) = self.last_press;
        let double = now.wrapping_sub(at) < 500 && (x - lx).abs() <= 4 && (y - ly).abs() <= 4;
        self.last_press = (now, x, y);
        let Some(spot) = self.spot_at(x, y) else {
            self.select = None;
            return;
        };
        if double {
            if let Some(t) = self.texts.iter().find(|t| t.0 == spot.0) {
                let (a, b) = t.1.word(spot.1);
                self.select = Some(((spot.0, a), (spot.0, b)));
            }
            return;
        }
        match self.select {
            // Shift: the selection grows to here.
            Some((a, _)) if crate::SHIFT_HELD.load(Ordering::Relaxed) => self.select = Some((a, spot)),
            _ => self.select = Some((spot, spot)),
        }
        self.selecting = true;
    }

    fn dragged(&mut self, x: i32, y: i32, left: bool) -> bool {
        if !left {
            self.selecting = false;
            self.side_grab = None;
            return false;
        }
        if let Some(g) = self.side_grab {
            let Some((track, thumb)) = self.side_bar() else { return false };
            let span = (track.w as i64 - thumb.w as i64).max(1);
            let max = (self.widest - self.view.w as i32).max(0) as i64;
            let to = ((x - g - track.x) as i64 * max / span) as i32;
            let moved = to != self.scroll_x;
            self.scroll_x = to;
            self.keep_in();
            return moved;
        }
        // Past the top or bottom, the pages move too.
        let v = self.view;
        let past = if y < v.y { y - v.y } else { (y - v.y - v.h as i32).max(0) };
        let now = crate::arch::time::now_ms();
        let mut moved = false;
        if past != 0 && now.wrapping_sub(self.last_scroll) >= 30 {
            self.last_scroll = now;
            let was = self.scroll_y;
            self.scroll_y += past.clamp(-60, 60) as i64;
            self.keep_in();
            moved = was != self.scroll_y;
        }
        let y = y.clamp(v.y, v.y + v.h as i32 - 1);
        if let (Some(spot), Some((a, b))) = (self.spot_at(x, y), self.select) {
            if spot != b {
                self.select = Some((a, spot));
                return true;
            }
        }
        moved
    }

    pub fn on_key(&mut self, ch: char) {
        let into = match self.focus {
            Focus::Number => &mut self.number,
            Focus::Find => &mut self.query,
            Focus::Password => &mut self.password,
            Focus::Pages => {
                match ch {
                    '+' | '=' => self.zoom_step(true),
                    '-' => self.zoom_step(false),
                    '0' if crate::CTRL_HELD.load(Ordering::Relaxed) => self.zoom_mode = Zoom::At(ZOOM_100),
                    ' ' => {
                        self.scroll_y += self.view.h as i64 - 40;
                        self.keep_in();
                    }
                    '\x1b' if self.finding => self.close_find(),
                    '\x1b' => self.select = None,
                    '\n' | '\r' if self.finding => self.next_hit(true),
                    _ => {}
                }
                return;
            }
        };
        match ch {
            '\x08' => {
                into.pop();
            }
            '\n' | '\r' => {
                match self.focus {
                    Focus::Number => {
                        if let Ok(n) = self.number.parse::<usize>() {
                            self.go_to_page(n.saturating_sub(1));
                        }
                        self.focus = Focus::Pages;
                    }
                    Focus::Find => self.next_hit(!crate::SHIFT_HELD.load(Ordering::Relaxed)),
                    Focus::Password => self.try_password(),
                    Focus::Pages => {}
                }
                return;
            }
            '\x1b' => {
                match self.focus {
                    Focus::Find => self.close_find(),
                    Focus::Password => self.password.clear(),
                    _ => self.focus = Focus::Pages,
                }
                return;
            }
            c if c.is_control() => return,
            c if self.focus == Focus::Number => {
                if c.is_ascii_digit() && self.number.len() < 7 {
                    self.number.push(c);
                }
            }
            c => {
                if into.chars().count() < 127 {
                    into.push(c);
                }
            }
        }
        if self.focus == Focus::Find {
            self.search();
        }
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let page = self.view.h as i64 - 40;
        match key {
            K::ArrowDown => self.scroll_y += 48,
            K::ArrowUp => self.scroll_y -= 48,
            K::ArrowRight => self.scroll_x += 48,
            K::ArrowLeft => self.scroll_x -= 48,
            K::PageDown => self.scroll_y += page,
            K::PageUp => self.scroll_y -= page,
            K::Home => self.scroll_y = 0,
            K::End => self.scroll_y = i64::MAX,
            K::F3 if self.finding => self.next_hit(!crate::SHIFT_HELD.load(Ordering::Relaxed)),
            K::F3 => self.open_find(),
            _ => return,
        }
        self.keep_in();
    }

    // -----| drawing |-----

    /// The bar along the foot, when the pages are wider than the view: its
    /// track and thumb.
    fn side_bar(&self) -> Option<(Rect, Rect)> {
        let (vw, wide) = (self.view.w as i32, self.widest);
        if wide <= vw || self.tops.is_empty() {
            return None;
        }
        let h = BAR_W;
        let track = Rect::new(self.view.x, self.view.y + self.view.h as i32 - h, vw as u32, h as u32);
        let w = (vw as i64 * vw as i64 / wide as i64).max(24) as i32;
        let x = track.x + ((vw - w) as i64 * self.scroll_x as i64 / (wide - vw) as i64) as i32;
        Some((track, Rect::new(x, track.y, w as u32, h as u32)))
    }

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        self.take_up();
        self.lay_out(win);
        self.paints += 1;
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let c = content(win);
        r.fill_rect(c, p.background);
        match &self.stage {
            Stage::Open => self.paint_pages(&r, p, c),
            Stage::Opening => self.message(&r, p, "Opening...", ""),
            Stage::Failed(e) => self.message(&r, p, e.describe(), ""),
            Stage::Locked(wrong) => {
                self.message(&r, p, "This PDF is protected by a password", if *wrong { "That password isn't right. Try again:" } else { "Type it and press Enter:" });
                let v = self.view;
                let f = Rect::new(v.x + (v.w as i32 - 260) / 2, v.y + v.h as i32 / 2 + 10, 260, 24);
                r.fill_rect(f, p.surface);
                r.stroke_rect(f, p.accent);
                let dots: String = self.password.chars().map(|_| '\u{2022}').collect();
                let shown = r.fit_text(&dots, f.w as i32 - 16);
                r.draw_text(&shown, f.x + 6, f.y + 8, p.text_primary);
                r.fill_rect(Rect::new(f.x + 6 + r.text_width(&shown), f.y + 4, 1, 16), p.cursor);
            }
        }
        self.paint_bars(&r, p, win, c);
    }

    /// Two lines in the middle of the view.
    fn message(&self, r: &Renderer, p: ColorPalette, first: &str, second: &str) {
        let v = self.view;
        for (i, (s, colour)) in [(first, p.text_primary), (second, p.text_secondary)].into_iter().enumerate() {
            let s = r.fit_text(s, v.w as i32 - 20);
            r.draw_text(&s, v.x + (v.w as i32 - r.text_width(&s)) / 2, v.y + v.h as i32 / 2 - 40 + i as i32 * 24, colour);
        }
    }

    fn paint_pages(&mut self, r: &Renderer, p: ColorPalette, c: Rect) {
        let v = self.view;
        crate::gui::ui::clip_set(v.x, v.y, v.w, v.h);
        let mut missing: Vec<BandKey> = Vec::new();
        let mut unread: Vec<usize> = Vec::new();
        let shown = self.shown_pages();
        let selection = self.selection();
        let s = scale_of(self.zoom);
        for page in shown.clone() {
            let (w, h) = self.page_px(page);
            let (x, y) = (self.page_x(page), self.page_y(page));
            r.fill_rect(Rect::new(x - 1, y - 1, w as u32 + 2, h as u32 + 2), p.border);
            r.fill_rect(Rect::new(x, y, w as u32, h as u32), crate::gfx::graphics::Color { r: 255, g: 255, b: 255 });
            let bh = band_height(w);
            let first = ((v.y - y).max(0) / bh).min((h - 1) / bh);
            let last = ((v.y + v.h as i32 - 1 - y).max(0) / bh).min((h - 1) / bh);
            for band in first..=last {
                let key = BandKey { page, zoom: self.zoom, band };
                let Some(b) = self.bands.iter_mut().find(|b| b.key == key) else {
                    missing.push(key);
                    continue;
                };
                b.used = self.paints;
                match &b.map {
                    Ok(m) => crate::gui::ui::draw_pixels_atomic(&m.px, m.w as u32, m.h as u32, x, y + band * bh, m.w as u32, m.h as u32),
                    Err(e) => {
                        let t = r.fit_text(&format!("This part of the page can't be shown: {}", e.describe()), w - 20);
                        r.draw_text(&t, x + 10, y + band * bh + 20, crate::gfx::graphics::Color { r: 150, g: 40, b: 40 });
                    }
                }
            }
            // Marked over the page: what was found, and what's selected.
            let mut marks: Vec<([f32; 4], Color32)> = Vec::new();
            let from = self.hits.partition_point(|h| h.page < page);
            for (i, hit) in self.hits.iter().enumerate().skip(from).take_while(|(_, h)| h.page == page) {
                let colour = if self.hit == Some(i) { Color32::rgba(255, 120, 0, 110) } else { Color32::rgba(255, 220, 0, 90) };
                marks.extend(hit.boxes.iter().map(|b| (*b, colour)));
            }
            match self.texts.iter().find(|t| t.0 == page) {
                None => unread.push(page),
                Some((_, t)) => {
                    if let Some((a, b)) = selection.filter(|(a, b)| (a.0..=b.0).contains(&page)) {
                        let from = if page == a.0 { a.1 } else { 0 };
                        let to = if page == b.0 { b.1 } else { usize::MAX };
                        marks.extend(t.boxes(from, to).into_iter().map(|b| (b, Color32::rgba(40, 110, 240, 80))));
                    }
                }
            }
            if !marks.is_empty() {
                crate::gfx::render2d_kernel::with_backbuffer(|canvas, _| {
                    for (b, colour) in marks {
                        let px = |v: f32| (v as f64 * s) as i32;
                        canvas.fill_rect(IRect::new(x + px(b[0]), y + px(b[1]), (px(b[2]) - px(b[0])).max(1), (px(b[3]) - px(b[1])).max(1)), colour, 255);
                    }
                });
            }
        }
        if let Some((track, thumb)) = self.side_bar() {
            r.fill_rect(track, p.surface);
            r.fill_rect(Rect::new(thumb.x, thumb.y + 2, thumb.w, thumb.h - 4), if self.side_grab.is_some() { p.accent } else { p.border });
        }
        crate::gui::ui::clip_set(c.x, c.y, c.w, c.h);
        self.forget_old();

        // Ask for what isn't here; what was asked for and is out of sight
        // isn't wanted any more.
        let Some(shared) = self.shared.clone() else { return };
        let idle = {
            let mut d = shared.desk.lock();
            if let Some(k) = d.drawing {
                if missing.contains(&k) {
                    missing.retain(|m| *m != k);
                } else {
                    shared.cancel.store(true, Ordering::Release);
                }
            }
            // Made while this was painting.
            missing.retain(|m| !d.drawn.iter().any(|b| b.0 == *m));
            unread.retain(|p| !d.read.iter().any(|t| t.0 == *p));
            d.bands = missing;
            d.texts = unread;
            d.bands.is_empty() && d.texts.is_empty()
        };
        if !idle {
            start(&shared);
        }
    }

    /// Keep the bands drawn within an eighth of the heap, the ones last on
    /// show going first.
    fn forget_old(&mut self) {
        let most = crate::mm::allocator::heap_size() / 8;
        let size = |b: &Band| b.map.as_ref().map_or(0, |m| m.px.len() * 4);
        let mut total: usize = self.bands.iter().map(size).sum();
        while total > most || self.bands.len() > 200 {
            let Some((i, _)) = self.bands.iter().enumerate().filter(|(_, b)| b.used < self.paints).min_by_key(|(_, b)| b.used) else { break };
            total -= size(&self.bands[i]);
            self.bands.swap_remove(i);
        }
    }

    fn paint_bars(&mut self, r: &Renderer, p: ColorPalette, win: Rect, c: Rect) {
        let b = bar(win, self.sizes.len());
        let top = TOOLBAR_H + if self.finding { FIND_H } else { 0 };
        r.fill_rect(Rect::new(c.x, c.y, c.w, top as u32), p.surface);
        r.fill_rect(Rect::new(c.x, c.y + top - 1, c.w, 1), p.border);
        let open = matches!(self.stage, Stage::Open);
        let ink = if open { p.text_primary } else { p.text_disabled };
        let button = |b: Rect, label: &str, on: bool| {
            r.fill_rect(b, if on { p.selection } else { p.background });
            r.stroke_rect(b, p.border);
            r.draw_text(label, b.x + (b.w as i32 - r.text_width(label)) / 2, b.y + 7, ink);
        };
        let field = |f: Rect, text: &str, typing: bool| {
            r.fill_rect(f, p.background);
            r.stroke_rect(f, if typing { p.accent } else { p.border });
            // Its end shows, where the typing is.
            let mut t = text;
            while r.text_width(t) > f.w as i32 - 12 {
                let mut cs = t.chars();
                cs.next();
                t = cs.as_str();
            }
            r.draw_text(t, f.x + 5, f.y + 7, p.text_primary);
            if typing {
                r.fill_rect(Rect::new(f.x + 5 + r.text_width(t), f.y + 4, 1, f.h - 8), p.cursor);
            }
        };
        let here = if open { self.current_page() + 1 } else { 0 };
        button(b.prev, "<", false);
        button(b.next, ">", false);
        let typing = self.focus == Focus::Number;
        let number = if typing { self.number.clone() } else if open { format!("{}", here) } else { String::new() };
        field(b.number, &number, typing);
        if open {
            r.draw_text(&format!("of {}", self.sizes.len()), b.count_x, b.number.y + 7, p.text_secondary);
        }
        button(b.minus, "-", false);
        button(b.plus, "+", false);
        if open {
            let t = format!("{}%", (self.zoom * 100 + ZOOM_100 / 2) / ZOOM_100);
            r.draw_text(&t, b.percent.x + (b.percent.w as i32 - r.text_width(&t)) / 2, b.percent.y + 7, p.text_primary);
        }
        button(b.width, "Fit width", open && self.zoom_mode == Zoom::Width);
        button(b.page, "Fit page", open && self.zoom_mode == Zoom::Page);
        button(b.find, "Find", self.finding);
        if self.finding {
            r.draw_text("Find", c.x + 12, b.query.y + 7, p.text_secondary);
            field(b.query, &self.query, self.focus == Focus::Find);
            button(b.back, "Previous", false);
            button(b.on, "Next", false);
            button(b.close, "x", false);
            let busy = self.searched < self.sizes.len();
            let said = if pdf::needle(&self.query).is_empty() {
                String::new()
            } else if self.hits.len() >= MAX_HITS {
                format!("{} of the first {}", self.hit.map_or(0, |h| h + 1), MAX_HITS)
            } else if !self.hits.is_empty() {
                format!("{} of {}{}", self.hit.map_or(0, |h| h + 1), self.hits.len(), if busy { "..." } else { "" })
            } else if busy {
                format!("Searching, page {} of {}", self.searched, self.sizes.len())
            } else {
                String::from("Not found")
            };
            let x = b.query.x + b.query.w as i32 + 10;
            r.draw_text(&r.fit_text(&said, b.back.x - x - 8), x, b.query.y + 7, p.text_secondary);
        }

        // Along the foot: what's happening, or what this page lacks.
        let y = c.y + c.h as i32 - STATUS_H;
        r.fill_rect(Rect::new(c.x, y, c.w, STATUS_H as u32), p.surface);
        if open {
            let (text, colour) = self.status(p);
            r.draw_text(&r.fit_text(&text, c.w as i32 - 16), c.x + 8, y + 6, colour);
            let a = self.area(win);
            self.draw_bar(r, a, p.surface, p.border, p.accent);
        }
    }

    fn status(&self, p: ColorPalette) -> (String, crate::gfx::graphics::Color) {
        let shown = self.shown_pages();
        let on_show = || self.bands.iter().filter(|b| b.key.zoom == self.zoom && shown.contains(&b.key.page));
        let mut lacks: Vec<&str> = Vec::new();
        let (mut memory, mut stopped) = (false, false);
        for n in on_show().filter_map(|b| b.map.as_ref().ok()).map(|m| &m.notes) {
            for u in &n.unsupported {
                if !lacks.contains(u) {
                    lacks.push(u);
                }
            }
            memory |= n.memory;
            stopped |= n.stopped.is_some();
        }
        if !lacks.is_empty() {
            return (format!("Not shown here, as VEILOS can't read them: {}", lacks.join(", ")), p.warning);
        }
        if memory {
            return (String::from("Part of this page isn't shown: there isn't enough memory for it"), p.warning);
        }
        if stopped {
            return (String::from("Part of this page isn't shown: it's too complex"), p.warning);
        }
        let drawing = self.shared.as_ref().is_some_and(|s| s.desk.try_lock().is_none_or(|d| d.drawing.is_some() || !d.bands.is_empty()));
        if drawing {
            return (String::from("Drawing..."), p.text_secondary);
        }
        (self.title.clone().unwrap_or_default(), p.text_secondary)
    }
}

impl Scrollable for PdfViewer {
    fn window_id(&self) -> u32 {
        self.window_id
    }
    fn area(&self, win: Rect) -> ScrollArea {
        let v = self.view_rect(win);
        ScrollArea { right: win.x + win.w as i32 - 1, y: v.y, h: v.h, rows: (v.h as usize / ROW_H as usize).max(1) }
    }
    fn total(&self) -> usize {
        // Not a part of a row more than fits.
        if self.max_y() == 0 { 0 } else { (self.height() as usize).div_ceil(ROW_H as usize) }
    }
    fn raw_top(&self) -> usize {
        if self.scroll_y >= self.max_y() { self.total() } else { (self.scroll_y / ROW_H as i64) as usize }
    }
    fn set_top(&mut self, top: usize, max: usize) {
        self.scroll_y = if top >= max { self.max_y() } else { top as i64 * ROW_H as i64 };
        self.keep_in();
    }
    fn grab(&self) -> Option<i32> {
        self.grab
    }
    fn set_grab(&mut self, grab: Option<i32>) {
        self.grab = grab;
    }
}
