// -----| what has to be drawn again (gui_refresh_task) |-----
//
// The desktop used to clear and draw the whole screen for any change, and
// twice a second for a blinking cursor there may not have been. Now whatever
// changes something shown says where:
//
//   window(id)          all of a window (its frame, content and shadow)
//   window_part(id, r)  a part of one
//   rect(r)             a part of the screen, whatever is there
//   background()        the wallpaper
//   all()               everything: the right answer when in doubt
//
// Any CPU and the timer interrupt may call them: they never wait. The
// desktop's loop calls `take` once a pass, and draws just those parts, from
// the wallpaper up, with every drawing call kept inside them (ui::limit_set).
//
// Hidden parts aren't drawn: a window under others is left out where windows
// that fill their rectangle cover it (`uncovered`).
//
// `watch` compares what the desktop itself draws (window frames, toasts, the
// theme, the desktop's icons...) with the pass before, so the many places
// that move or retitle a window needn't each remember to call here.
//
// The `damage-check` feature draws everything again twice a second and
// compares: it logs any pixel that a change left stale. Never shipped.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gfx::render2d::IRect;
use crate::gui::desktop::{DesktopWindow, DesktopWindowManager, WindowState, DESKTOP_WM};
use crate::gui::gui_toolkit::{ColorPalette, Rect};
use crate::gui::shape::WindowShape;

/// `Item::win` of a part of the screen, whatever is there.
const SCREEN: u32 = 0;
/// `Item::win` of the wallpaper.
const BACKGROUND: u32 = u32::MAX;
const MAX_ITEMS: usize = 32;
/// More separate parts than this in a frame are joined.
const MAX_PARTS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Item {
    win: u32,
    /// Empty: the whole window.
    part: IRect,
}

struct Items {
    list: [Item; MAX_ITEMS],
    n: usize,
}

static ITEMS: Mutex<Items> = Mutex::new(Items { list: [Item { win: SCREEN, part: IRect::EMPTY }; MAX_ITEMS], n: 0 });
/// Everything is to be drawn. The first frame is.
static ALL: AtomicBool = AtomicBool::new(true);

fn add(item: Item) {
    // Busy (another CPU, or this one interrupted in `add`) or full: all of it.
    let Some(mut items) = ITEMS.try_lock() else { return all() };
    let n = items.n;
    if items.list[..n].iter().any(|i| i.win == item.win && (i.part.is_empty() || *i == item)) {
        return;
    }
    if n == MAX_ITEMS {
        drop(items);
        return all();
    }
    items.list[n] = item;
    items.n = n + 1;
    drop(items);
    crate::gui::pace::wake();
}

pub fn all() {
    ALL.store(true, Ordering::Release);
    crate::gui::pace::wake();
}

/// Something is to be drawn (true if that can't be told now).
pub fn waiting() -> bool {
    ALL.load(Ordering::Acquire) || ITEMS.try_lock().is_none_or(|i| i.n > 0)
}

pub fn window(id: u32) {
    add(Item { win: id, part: IRect::EMPTY });
}

/// `part` in screen coordinates.
pub fn window_part(id: u32, part: IRect) {
    if !part.is_empty() {
        add(Item { win: id, part });
    }
}

pub fn rect(part: IRect) {
    if !part.is_empty() {
        add(Item { win: SCREEN, part });
    }
}

pub fn background() {
    add(Item { win: BACKGROUND, part: IRect::EMPTY });
}

pub fn irect(r: Rect) -> IRect {
    IRect::new(r.x, r.y, r.w as i32, r.h as i32)
}

pub fn screen() -> IRect {
    IRect::new(0, 0, crate::gui::ui::screen_w() as i32, crate::gui::ui::screen_h() as i32)
}

// -----| what covers what |-----

pub struct Layer {
    pub id: u32,
    /// Everywhere it draws.
    pub bounds: IRect,
    /// The rectangle it fills whatever is behind it, or empty.
    pub solid: IRect,
}

/// The windows shown, back to front.
pub fn layers(wm: &DesktopWindowManager) -> Vec<Layer> {
    let mut shown: Vec<&DesktopWindow> = wm.windows.iter().filter(|w| w.state != WindowState::Minimized).collect();
    shown.sort_by_key(|w| w.z_order);
    shown.into_iter().map(|w| {
        // A window with a frame fills its rectangle with its background
        // before its content, unless it has a shape. One without may be
        // see-through anywhere (a menu, a layered window).
        let r = irect(w.rect);
        let solid = match w.effective_shape() {
            _ if w.frameless || w.cut => IRect::EMPTY,
            None => r,
            // All of it but the rows its round corners are in.
            Some(WindowShape::Rounded([a, b, c, d])) => {
                let (top, bottom) = (a.max(b) as i32, c.max(d) as i32);
                IRect::new(r.x, r.y + top, r.w, r.h - top - bottom)
            }
            Some(_) => IRect::EMPTY,
        };
        Layer { id: w.id, bounds: w.bounds(), solid }
    }).collect()
}

/// The smallest rectangle around what `covers` leave of `target`; empty if
/// they hide all of it.
pub fn uncovered<'a>(target: IRect, covers: impl Iterator<Item = &'a Layer>) -> IRect {
    let mut left: Vec<IRect> = Vec::new();
    if !target.is_empty() {
        left.push(target);
    }
    for c in covers {
        if c.solid.is_empty() || left.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(left.len() + 3);
        for r in left {
            let cut = r.intersect(&c.solid);
            if cut.is_empty() {
                next.push(r);
                continue;
            }
            // Above, below, left and right of what is covered.
            let around = [
                IRect::new(r.x, r.y, r.w, cut.y - r.y),
                IRect::new(r.x, cut.bottom(), r.w, r.bottom() - cut.bottom()),
                IRect::new(r.x, cut.y, cut.x - r.x, cut.h),
                IRect::new(cut.right(), cut.y, r.right() - cut.right(), cut.h),
            ];
            next.extend(around.into_iter().filter(|p| !p.is_empty()));
        }
        left = next;
        // Many small windows: near enough (more is drawn than needed).
        if left.len() > 64 {
            break;
        }
    }
    left.iter().fold(IRect::EMPTY, |a, r| a.union(r))
}

/// Can any of window `id` be seen (true if that can't be told now)?
pub fn window_shown(id: u32) -> bool {
    let Some(wm) = DESKTOP_WM.try_lock() else { return true };
    let l = layers(&wm);
    l.iter().position(|w| w.id == id).is_some_and(|i| !uncovered(l[i].bounds.intersect(&screen()), l[i + 1..].iter()).is_empty())
}

// -----| a frame |-----

pub enum Frame {
    Nothing,
    All,
    Parts(Vec<IRect>),
}

fn area(r: &IRect) -> i64 {
    r.w as i64 * r.h as i64
}

/// Join parts that overlap or nearly touch, and the cheapest pairs while
/// there are too many.
fn join(mut parts: Vec<IRect>) -> Vec<IRect> {
    loop {
        let mut best: Option<(i64, usize, usize)> = None;
        for i in 0..parts.len() {
            for j in i + 1..parts.len() {
                let extra = area(&parts[i].union(&parts[j])) - area(&parts[i]) - area(&parts[j]);
                if best.is_none_or(|b| extra < b.0) {
                    best = Some((extra, i, j));
                }
            }
        }
        match best {
            // A part has a cost of its own, about that of 4096 pixels.
            Some((extra, i, j)) if extra <= 4096 || parts.len() > MAX_PARTS => {
                let b = parts.swap_remove(j);
                parts[i] = parts[i].union(&b);
            }
            _ => return parts,
        }
    }
}

/// What has changed since the last call. The desktop's loop only.
pub fn take() -> Frame {
    let everything = ALL.swap(false, Ordering::AcqRel);
    let items: Vec<Item> = {
        // `add` never holds it for long, and never while interrupted by us.
        let mut buf = [Item { win: SCREEN, part: IRect::EMPTY }; MAX_ITEMS];
        let n = x86_64::instructions::interrupts::without_interrupts(|| {
            let mut items = ITEMS.lock();
            let n = items.n;
            buf[..n].copy_from_slice(&items.list[..n]);
            items.n = 0;
            n
        });
        buf[..n].to_vec()
    };
    if everything {
        return Frame::All;
    }
    if items.is_empty() {
        return Frame::Nothing;
    }
    let layers = layers(&DESKTOP_WM.lock());
    let screen = screen();
    let mut parts: Vec<IRect> = Vec::new();
    for i in items {
        let shown = match i.win {
            SCREEN => i.part.intersect(&screen),
            BACKGROUND => uncovered(screen, layers.iter()),
            id => match layers.iter().position(|l| l.id == id) {
                Some(at) => {
                    let of = if i.part.is_empty() { layers[at].bounds } else { i.part.intersect(&layers[at].bounds) };
                    uncovered(of.intersect(&screen), layers[at + 1..].iter())
                }
                // Closed or minimized since: `watch` has its place.
                None => IRect::EMPTY,
            },
        };
        if !shown.is_empty() {
            parts.push(shown);
        }
    }
    if parts.is_empty() {
        return Frame::Nothing;
    }
    let parts = join(parts);
    if parts.iter().map(area).sum::<i64>() >= area(&screen) {
        return Frame::All;
    }
    Frame::Parts(parts)
}

// -----| what the desktop itself draws, watched |-----

/// FNV-1a, for "is it as it was".
struct Hash(u64);

impl Hash {
    fn new() -> Hash {
        Hash(0xcbf2_9ce4_8422_2325)
    }
    fn num(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    }
    fn text(&mut self, s: &str) {
        self.num(s.len() as u64);
        for b in s.as_bytes() {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn opt(&mut self, s: Option<&str>) {
        match s {
            Some(s) => self.text(s),
            None => self.num(u64::MAX),
        }
    }
    fn rect(&mut self, r: IRect) {
        self.num((r.x as u32 as u64) << 32 | r.y as u32 as u64);
        self.num((r.w as u32 as u64) << 32 | r.h as u32 as u64);
    }
    fn palette(&mut self, p: &ColorPalette) {
        for c in p.all() {
            self.num((c.r as u64) << 16 | (c.g as u64) << 8 | c.b as u64);
        }
    }
}

/// A window as the last pass had it.
struct Seen {
    id: u32,
    bounds: IRect,
    look: u64,
}

/// Back to front.
static WINDOWS: Mutex<Vec<Seen>> = Mutex::new(Vec::new());
static SCENE: AtomicU64 = AtomicU64::new(0);
static ICONS: AtomicU64 = AtomicU64::new(0);
/// Whether something above the windows that isn't watched in detail (a
/// menu, a question, a flyout) was open.
static OVERLAY: AtomicBool = AtomicBool::new(false);
/// The window with the keyboard at the last `watch` (0: none).
static FOCUSED: AtomicU32 = AtomicU32::new(0);

fn window_look(w: &DesktopWindow, active: bool) -> u64 {
    let mut h = Hash::new();
    h.rect(irect(w.rect));
    h.text(&w.title);
    h.num((w.state == WindowState::Maximized) as u64 | (w.frameless as u64) << 1 | (w.scripted_frame as u64) << 2
        | (crate::nt::user::is_hung_window(w.id) as u64) << 3 | (active as u64) << 4 | (w.resizable as u64) << 5
        | (w.caps.minimize as u64) << 6 | (w.caps.maximize as u64) << 7 | (w.cut as u64) << 8);
    if let Some(p) = &w.palette {
        h.palette(p);
    }
    match &w.shape {
        WindowShape::Rect => {}
        WindowShape::Rounded(r) => r.iter().for_each(|r| h.num(*r as u64)),
        WindowShape::Mask(m) => h.num(alloc::sync::Arc::as_ptr(m) as usize as u64),
    }
    h.0
}

/// Windows opened, closed, moved, raised or retitled: where they were and
/// where they are now.
fn watch_windows() {
    // Busy on another CPU: the next pass.
    let Some(mut wm) = DESKTOP_WM.try_lock() else { return };
    wm.restack();
    let mut shown: Vec<&DesktopWindow> = wm.windows.iter().filter(|w| w.state != WindowState::Minimized).collect();
    shown.sort_by_key(|w| w.z_order);
    let focused = wm.focused_id.unwrap_or(0);
    let now: Vec<Seen> = shown.iter().map(|w| Seen { id: w.id, bounds: w.bounds(), look: window_look(w, w.id == focused && !w.frameless) }).collect();
    drop(shown);
    drop(wm);
    FOCUSED.store(focused, Ordering::Relaxed);
    let mut was = WINDOWS.lock();
    for w in was.iter().filter(|w| !now.iter().any(|n| n.id == w.id)) {
        rect(w.bounds);
    }
    for n in &now {
        match was.iter().find(|w| w.id == n.id) {
            Some(w) if w.look == n.look => {}
            Some(w) => {
                rect(w.bounds);
                rect(n.bounds);
            }
            None => rect(n.bounds),
        }
    }
    // Another order, among the windows that were there and still are.
    let both = |a: &[Seen], b: &[Seen]| a.iter().map(|w| w.id).filter(|id| b.iter().any(|w| w.id == *id)).collect::<Vec<u32>>();
    if both(&was, &now) != both(&now, &was) {
        all();
    }
    *was = now;
}

/// Everything else that shows and that nobody signals: the toasts, the
/// theme, the fonts, the brightness, the displays.
fn scene(ms: u64) -> Option<u64> {
    let mut h = Hash::new();
    {
        let t = crate::gui::gui_toolkit::ACTIVE_THEME.try_lock()?;
        h.palette(&t.palette);
        h.num((t.titlebar_height as u64) << 32 | t.corner_radius as u64);
    }
    let pointer = {
        let m = crate::task::mouse::MOUSE_STATE.try_lock()?;
        (m.x as i32, m.y as i32)
    };
    {
        let mut ns = crate::gui::desktop::NOTIF_SYS.try_lock()?;
        ns.tick(ms, pointer);
        for (id, r) in ns.shown() {
            h.num(id);
            h.rect(irect(r));
        }
    }
    h.num(crate::gfx::render2d_kernel::FONTS_GEN.load(Ordering::Relaxed));
    h.num(crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed) as u64);
    h.num(crate::vsh::shell::is_active() as u64);
    h.num(crate::sys::recovery::safe_mode() as u64);
    for (x, w, hh) in crate::gui::desktop::displays() {
        h.rect(IRect::new(x, 0, w as i32, hh as i32));
    }
    Some(h.0)
}

/// The wallpaper and the desktop's icons.
fn icons() -> Option<u64> {
    let bg = crate::gui::desktop::DESKTOP_BG.try_lock()?;
    let mut h = Hash::new();
    h.opt(bg.wallpaper_path.as_deref());
    h.num(bg.wallpaper_position as u64);
    h.opt(bg.selected.as_deref());
    h.num(bg.rename.is_some() as u64 | (bg.panel.is_some() as u64) << 1);
    for e in &bg.entries {
        h.text(&e.name);
        h.num(e.size << 1 | e.is_dir as u64);
        h.num(e.mtime as u64);
    }
    Some(h.0)
}

/// Is a menu, question, flyout or anything else above the windows open that
/// isn't watched in detail? (True if that can't be told now.)
fn overlay_open() -> bool {
    use crate::gui::desktop;
    desktop::CONTEXT_MENU.try_lock().is_none_or(|m| m.visible)
        || desktop::PENDING_ROLE_DIALOG.try_lock().is_none_or(|d| d.visible)
        || desktop::DESKTOP_BG.try_lock().is_none_or(|b| b.panel.is_some() || b.rename.is_some())
        || crate::userland::apps::GLOBAL_DRAG_DROP.try_lock().is_none_or(|d| d.as_ref().is_some_and(|d| d.is_dragging))
        || crate::gui::notif_center::is_open()
        || crate::gui::flyout::is_open()
        || crate::gui::search::is_open()
        || crate::gui::open_with::is_open()
        || crate::gui::switcher::is_open()
        || crate::gui::session_end::in_progress()
        || crate::gui::file_ops::stack_height() > 0
        || crate::userland::task_manager::asking()
        || crate::gui::pair_dialog::visible()
        || crate::gui::install_dialog::visible()
        || crate::sys::browser::visible()
        || crate::gui::online_dialog::visible()
        || crate::gui::mode_dialog::visible()
        || crate::gfx::render2d_kernel::test_card_active()
}

fn watch_overlay() {
    let open = overlay_open();
    if OVERLAY.swap(open, Ordering::Relaxed) | open {
        all();
    }
}

/// Once a pass of the desktop's loop, before `take`. `half`: another half
/// second began.
pub fn watch(ms: u64, half: bool) {
    watch_windows();
    if let Some(s) = scene(ms) {
        if SCENE.swap(s, Ordering::Relaxed) != s {
            all();
        }
    }
    if let Some(i) = icons() {
        if ICONS.swap(i, Ordering::Relaxed) != i {
            background();
        }
    }
    if half {
        // What has a clock, a countdown or live figures in it, and is only
        // sometimes open, is drawn twice a second while it is.
        watch_overlay();
        for id in crate::userland::apps::live_windows() {
            window(id);
        }
    }
}

/// A key went to the desktop. To the window with the keyboard, if nothing
/// above the windows is open and the key opened nothing: only that window.
pub fn key() {
    let focused = DESKTOP_WM.lock().focused_id.unwrap_or(0);
    if focused == 0 || focused != FOCUSED.load(Ordering::Relaxed) || OVERLAY.load(Ordering::Relaxed) || overlay_open() {
        watch_overlay();
        all();
    } else {
        window(focused);
    }
}

// -----| checking it |-----

/// Draw all of it again, hidden windows too, and log where that differs from
/// what the parts drawn so far left in the back buffer.
#[cfg(feature = "damage-check")]
pub fn check(ms: u64) {
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    static STALE: AtomicU64 = AtomicU64::new(0);
    let s = screen();
    let n = (s.w * s.h) as usize;
    let Some(_painter) = crate::gui::ui::BackBufferGuard::acquire() else { return };
    let ptr = crate::gui::ui::painter_ptr_flushed();
    // SAFETY: the guard keeps the screen-sized back buffer, and nothing draws
    // while this slice is used.
    let before = unsafe { core::slice::from_raw_parts(ptr, n) }.to_vec();
    CHECKING.store(true, Ordering::Relaxed);
    crate::gui::desktop::paint_all(ms);
    CHECKING.store(false, Ordering::Relaxed);
    let ptr = crate::gui::ui::painter_ptr_flushed();
    let after = unsafe { core::slice::from_raw_parts(ptr, n) };
    let (mut x0, mut y0, mut x1, mut y1, mut count) = (s.w, s.h, 0, 0, 0);
    for (i, (a, b)) in before.iter().zip(after).enumerate() {
        if (a ^ b) & 0xFF_FFFF != 0 {
            let (x, y) = (i as i32 % s.w, i as i32 / s.w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
            count += 1;
        }
    }
    crate::gui::ui::commit_back_buffer();
    // Something can change (on another CPU) between a pass's `take` and this:
    // the next pass has it, so it wasn't missed. Ask as that pass would, and
    // leave it what was found.
    let mut queued = false;
    if count > 0 {
        let wrong = IRect::new(x0, y0, x1 - x0, y1 - y0);
        crate::userland::apps::tick_animations(ms, false);
        watch(ms, false);
        match take() {
            Frame::Nothing => {}
            Frame::All => {
                queued = true;
                all();
            }
            Frame::Parts(parts) => {
                queued = uncovered(wrong, parts.iter().map(|p| Layer { id: 0, bounds: *p, solid: *p }).collect::<Vec<Layer>>().iter()).is_empty();
                parts.into_iter().for_each(rect);
            }
        }
    }
    let done = CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
    if queued {
        crate::serial_println!("[DAMAGE] queued: {} pixels in ({}, {})-({}, {}) at {} ms", count, x0, y0, x1, y1, ms);
    } else if count > 0 {
        let bad = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        crate::serial_println!("[DAMAGE] STALE: {} pixels in ({}, {})-({}, {}) at {} ms ({} of {} checks)", count, x0, y0, x1, y1, ms, bad, done);
    } else if done % 20 == 0 {
        crate::serial_println!("[DAMAGE] {} checks, {} stale", done, STALE.load(Ordering::Relaxed));
    }
}

/// `check` is drawing: nothing is left out as hidden.
#[cfg(feature = "damage-check")]
static CHECKING: AtomicBool = AtomicBool::new(false);

pub fn skip_hidden() -> bool {
    #[cfg(feature = "damage-check")]
    return !CHECKING.load(Ordering::Relaxed);
    #[cfg(not(feature = "damage-check"))]
    true
}
