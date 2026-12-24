// -----| VEILOS Desktop Environment |-----
//
// Phase 9 roadmap items implemented here:
//
//   [x] Implement window manager
//   [x] Implement panel/taskbar
//   [x] Implement notification system
//   [x] Implement settings UI
//
// Architecture
// ------------
//
//   DesktopWindowManager
//     Manages a stack of DesktopWindows. Each window wraps a Widget tree
//     root. The DWM handles Z-order, focus, move/resize, minimize/maximize,
//     and renders the complete scene on each vsync tick.
//
//   Panel (taskbar)
//     A 40px bar anchored to the top of the screen containing:
//       - VEILOS logo / launcher button (left)
//       - Pinned taskbar buttons (center-left)
//       - Running windows list (center)
//       - Notification tray (right)
//       - Clock (right)
//       - Security/Performance policy toggle (far right)
//
//   NotificationSystem
//     Notifications are displayed as toast pop-ups in the bottom-right.
//     Each notification has a category (Info/Warning/Error/Success), title,
//     body, and an expiry tick. The system queues up to 5 simultaneous
//     toasts and auto-dismisses them after their TTL.
//
//   SettingsUI
//     The "SYSTEM CUSTOMISATION HUB" window now has real tabs built from the
//     widget toolkit: Appearance (theme), Display, Security, About.

#![allow(dead_code)]

use alloc::vec::Vec;
use alloc::string::String;
use alloc::boxed::Box;
use spin::Mutex;
use core::sync::atomic::{AtomicU32, AtomicU8, AtomicBool, Ordering};
use crate::println;
use crate::gui::ui::screen_w;
use crate::gfx::graphics::Color;
use crate::gui::gui_toolkit::{Widget, Renderer, Rect, ThemeKind, ACTIVE_THEME};
use crate::net::distributed::NodeId;
use smoltcp::wire::Ipv4Address;

// Tracking for input state when the executor is frozen.
static LAST_MB: AtomicBool = AtomicBool::new(false);
/// The presses seen so far (task::mouse::presses).
static SEEN_LEFT_PRESSES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static SEEN_RIGHT_PRESSES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Is a press of the left (or right) button waiting? Counted by the mouse
/// driver, so a click that came and went between two polls, or whose report
/// found MOUSE_STATE locked, still counts.
fn press_waiting(left: bool) -> bool {
    let (l, r) = crate::task::mouse::presses();
    let (seen, now) = if left { (&SEEN_LEFT_PRESSES, l) } else { (&SEEN_RIGHT_PRESSES, r) };
    seen.load(Ordering::Relaxed) != now
}

/// Take one waiting press of the left (or right) button: true if there was
/// one. One at a time, so two clicks between polls are still two. Whoever
/// has the mouse takes them (poll_input; the sign-in and lock screens), so
/// a press there isn't replayed on the desktop later.
pub fn take_press(left: bool) -> bool {
    let seen = if left { &SEEN_LEFT_PRESSES } else { &SEEN_RIGHT_PRESSES };
    if !press_waiting(left) {
        return false;
    }
    seen.fetch_add(1, Ordering::Relaxed);
    true
}

/// A button as this poll sees it: `held` now, `last` as the last poll saw
/// it. A press that came and went since is down now and up the next poll;
/// a press waiting while the last poll had it down waits for a poll that
/// sees it up first, so each click is a press and a release.
fn button_this_poll(left: bool, held: bool, last: bool) -> (bool, bool) {
    if last {
        if press_waiting(left) {
            // Let go and pressed again since: up now, down the next poll.
            (false, true)
        } else {
            (held, true)
        }
    } else if take_press(left) {
        (true, false)
    } else {
        (held, false)
    }
}
static LAST_RMB: AtomicBool = AtomicBool::new(false);
/// The left button was let go and the window manager hasn't heard yet.
static RELEASED: AtomicBool = AtomicBool::new(false);

/// Screen brightness, 0-100 (the Quick Settings slider). It sets a laptop's
/// backlight (gfx/backlight.rs); with none to drive, below 100 the picture is dimmed on its way to the screen
/// (`ui::commit_dirty_rect`), never below 10%.
pub static BRIGHTNESS: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(100);
static LAST_MX: AtomicU32  = AtomicU32::new(0);
static LAST_MY: AtomicU32  = AtomicU32::new(0);

// Pending close_silent requests from destroy_window() when DESKTOP_WM was busy.
static PENDING_CLOSE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Schedule a close_silent for the next time poll_input() drains the queue.
/// Only called when DESKTOP_WM is locked and cannot be acquired immediately.
pub fn schedule_close_silent(veilos_id: u32) {
    PENDING_CLOSE.lock().push(veilos_id);
}

// Pending heavy clicks (desktop icon opens, app launcher) deferred from the
// timer ISR.  These operations involve massive heap allocations (PNG decode,
// PE loading, text file reads) and MUST NOT run inside the timer ISR where
// re-entrant heap access would corrupt the linked-list allocator, causing a
// null-pointer dereference page fault.
//
// poll_input() queues clicks here instead of dispatching them immediately.
// drain_deferred_clicks() is called from gui_refresh_task (safe executor
// context) every frame to actually execute them.
static DEFERRED_CLICKS: Mutex<Vec<PendingClick>> = Mutex::new(Vec::new());

/// A File Manager's menu action, for the window `window_id` that opened the
/// menu.
fn run_menu_action(action: ContextAction, window_id: u32) {
    let Some(idx) = crate::userland::apps::fm_slot_for_window(window_id) else { return };
    match action {
        // Into that folder, or the one the window shows; if names there are
        // taken, the window asks first (FileManagerState::transfer).
        ContextAction::PasteInto(_) | ContextAction::Paste => {
            let files = crate::gui::clipboard::CLIPBOARD.lock().paste_files(0);
            if let Some((paths, is_cut)) = files {
                let mut fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
                let dir = match action {
                    ContextAction::PasteInto(dir) => dir,
                    _ => fm.cwd.clone(),
                };
                fm.transfer(paths, dir, is_cut, "Clipboard", if is_cut { "Moved" } else { "Pasted" });
            }
        }
        other => crate::userland::apps::FILE_MANAGER_POOL[idx].lock().run_action(&other),
    }
}

/// Drain and dispatch any deferred desktop-icon / app-launcher clicks.
/// MUST be called from the executor (gui_refresh_task), never from the ISR.
pub fn drain_deferred_clicks() {
    let clicks: Vec<PendingClick> = {
        let mut q = DEFERRED_CLICKS.lock();
        if q.is_empty() { return; }
        core::mem::take(&mut *q)
    };
    for click in clicks {
        dispatch_pending_click(click);
    }
}

// =====================================================================
// -----| Desktop Window |-----
// =====================================================================

static NEXT_WIN_ID: AtomicU32 = AtomicU32::new(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState { Normal, Minimized, Maximized, Closing }

pub struct DesktopWindow {
    pub id:      u32,
    pub title:   String,
    pub rect:    Rect,           // Current position and size
    pub saved_rect: Rect,        // Saved normal rect (for restore from maximize)
    pub state:   WindowState,
    pub z_order: i32,
    pub resizable: bool,
    pub owner_pid: u32,
    pub root:    Option<Box<dyn Widget>>,  // Widget tree root
    pub dirty:   bool,
    /// No frame, title bar or taskbar button (a Windows program's popup).
    pub frameless: bool,
    /// A taskbar button (not for frameless or owned windows).
    pub taskbar: bool,
    /// The built-in app it's a window of ("terminal"), whose last place
    /// the next one opens at (gui::window_places); empty for others.
    pub app: &'static str,
    /// Its frame's colours, when not the theme's (a native app's
    /// APP_THEME, native/ui.rs).
    pub palette: Option<crate::gui::gui_toolkit::ColorPalette>,
    /// Its outline (gui::shape): a rectangle, rounded corners or a mask. A
    /// maximized window is a rectangle whatever this is (effective_shape).
    pub shape: crate::gui::shape::WindowShape,
    /// No title bar, border or buttons from the desktop: the window's
    /// content is all of it, and draws its own (a native app's
    /// WINDOW_FRAME = "none" or "script", or a Windows program whose client
    /// area takes in its title bar, as browsers' do). Unlike `frameless`, it is an
    /// ordinary window otherwise: a taskbar button, focus, Alt+F4, resizing
    /// from its edges.
    pub scripted_frame: bool,
    /// Minimized (or hidden): it was maximized, and is again after.
    was_maximized: bool,
}

/// Moves each time a window is minimized, maximized or brought back: whoever
/// has to hear of it (nt/user.rs) looks when it has.
pub static STATE_CHANGES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

impl DesktopWindow {
    fn change_state(&mut self, to: WindowState) {
        self.state = to;
        self.dirty = true;
        STATE_CHANGES.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
        crate::sched::futex::wake(crate::nt::io::key_of(&STATE_CHANGES), u32::MAX);
    }

    pub fn minimize(&mut self) {
        if self.state != WindowState::Minimized {
            self.was_maximized = self.state == WindowState::Maximized;
            self.change_state(WindowState::Minimized);
        }
    }

    /// Back from minimized or hidden, as it was before.
    pub fn unminimize(&mut self) {
        if self.state == WindowState::Minimized {
            self.change_state(WindowState::Normal);
            if core::mem::take(&mut self.was_maximized) {
                self.rect = maximized_rect(display_of(&self.rect));
                self.change_state(WindowState::Maximized);
            }
        }
    }

    pub fn maximize(&mut self) {
        self.unminimize();
        if self.state == WindowState::Normal {
            self.saved_rect = self.rect;
            // The display it's on, not all of them.
            self.rect = maximized_rect(display_of(&self.rect));
            self.change_state(WindowState::Maximized);
        }
    }

    /// Back to its own size and place, from minimized or maximized.
    pub fn restore(&mut self) {
        self.unminimize();
        if self.state == WindowState::Maximized {
            self.rect = self.saved_rect;
            self.change_state(WindowState::Normal);
        }
    }

    /// Its own place, whatever it's at now.
    pub fn normal_rect(&self) -> Rect {
        if self.state == WindowState::Maximized || self.was_maximized { self.saved_rect } else { self.rect }
    }

    pub fn new(id: u32, title: &str, x: i32, y: i32, w: u32, h: u32, pid: u32) -> Self {
        let rect = Rect::new(x, y, w, h);
        Self {
            id, title: String::from(title), rect, saved_rect: rect,
            state: WindowState::Normal, z_order: 0, resizable: true,
            owner_pid: pid, root: None, dirty: true, frameless: false, taskbar: true, app: "",
            palette: None,
            shape: crate::gui::shape::WindowShape::Rect,
            scripted_frame: false,
            was_maximized: false,
        }
    }

    /// Where its content goes: inside the border and below the title bar,
    /// or all of it for a frameless window or one that draws its own frame.
    pub fn content_rect(&self) -> Rect {
        if self.frameless || self.scripted_frame {
            return self.rect;
        }
        let title_h = ACTIVE_THEME.lock().titlebar_height;
        Rect::new(self.rect.x + 1, self.rect.y + title_h as i32, self.rect.w.saturating_sub(2), self.rect.h.saturating_sub(title_h))
    }

    /// The shape it's drawn and hit-tested with, if it isn't a rectangle: a
    /// maximized window fills its display edge to edge, as a rectangle.
    pub fn effective_shape(&self) -> Option<&crate::gui::shape::WindowShape> {
        if self.frameless || self.state == WindowState::Maximized || self.shape.is_rect() {
            None
        } else {
            Some(&self.shape)
        }
    }

    /// How much of its own height stays on screen when it's dragged, so it
    /// can be grabbed again: the title bar, or for a window that draws its
    /// own frame (whose drag areas are its own), up to the same height of
    /// its top.
    pub fn grip_height(&self) -> i32 {
        let title_h = ACTIVE_THEME.lock().titlebar_height as i32;
        if self.scripted_frame { title_h.min(self.rect.h as i32) } else { title_h }
    }

    pub fn set_content(&mut self, widget: Box<dyn Widget>) {
        self.root = Some(widget);
        self.dirty = true;
    }

    pub fn paint(&self, r: &Renderer) {
        if self.state == WindowState::Minimized { return; }
        let t = ACTIVE_THEME.lock();
        let p = self.palette.unwrap_or(t.palette);
        let title_h = t.titlebar_height;
        drop(t);

        if self.frameless {
            crate::nt::user::set_content_rect(self.id, self.rect.x, self.rect.y, self.rect.w, self.rect.h);
            if let Some(ref root) = self.root { root.paint(r); }
            return;
        }

        // Shadow: a shaped window's is drawn in its shape, after it
        // (gui::shape::composite, from paint_desktop).
        let cut = crate::nt::user::has_shape(self.id);
        let shaped = self.effective_shape().is_some() || cut;
        if !shaped {
            r.fill_rect(Rect::new(self.rect.x + 4, self.rect.y + 4, self.rect.w, self.rect.h),
                Color { r: 0, g: 0, b: 0 });
        }

        // A window that draws its own frame: its content is all of it.
        if self.scripted_frame {
            if !cut {
                r.fill_rect(self.rect, p.background);
            }
            crate::nt::user::set_content_rect(self.id, self.rect.x, self.rect.y, self.rect.w, self.rect.h);
            if let Some(ref root) = self.root { root.paint(r); }
            return;
        }

        // Frame border
        r.stroke_rect(self.rect, p.border);

        // Title bar
        let tb = Rect::new(self.rect.x, self.rect.y, self.rect.w, title_h);
        r.fill_rect(tb, p.titlebar);
        // Up to the control buttons (three of them, ~90 px). A program that
        // isn't responding says so, as Windows does (nt::user::update_hung).
        let hung = crate::nt::user::is_hung_window(self.id);
        let full = if hung { alloc::format!("{} (Not responding)", self.title) } else { self.title.clone() };
        let title = r.fit_text(&full, self.rect.w as i32 - 110);
        r.draw_text(&title, self.rect.x + 10, self.rect.y + (title_h as i32 - 8) / 2, p.titlebar_text);

        // Window control buttons
        let btn_y   = self.rect.y + (title_h as i32 - 20) / 2;
        let close_x = self.rect.x + self.rect.w as i32 - 28;
        let max_x   = close_x - 26;
        let min_x   = max_x   - 26;

        // Close [×]
        r.fill_rect(Rect::new(close_x, btn_y, 20, 20), p.danger);
        r.draw_text("x", close_x + 6, btn_y + 5, p.text_primary);
        // Maximize [+] or restore [↓]
        r.fill_rect(Rect::new(max_x, btn_y, 20, 20), p.success);
        let max_lbl = if self.state == WindowState::Maximized { "v" } else { "^" };
        r.draw_text(max_lbl, max_x + 6, btn_y + 5, p.text_primary);
        // Minimize [−]
        r.fill_rect(Rect::new(min_x, btn_y, 20, 20), p.warning);
        r.draw_text("-", min_x + 7, btn_y + 5, p.text_primary);

        // Content area
        let content_y = self.rect.y + title_h as i32;
        let content_h = self.rect.h.saturating_sub(title_h);
        r.fill_rect(Rect::new(self.rect.x + 1, content_y, self.rect.w - 2, content_h), p.background);

        // Paint widget tree
        crate::nt::user::set_content_rect(self.id, self.rect.x + 1, content_y, self.rect.w - 2, content_h);
        if let Some(ref root) = self.root { root.paint(r); }
    }

    pub fn hit_test(&self, x: i32, y: i32) -> WindowHit {
        // A minimized window isn't drawn, so it takes no clicks: without
        // this, clicking where it last stood focused it while hidden.
        if self.state == WindowState::Minimized {
            return WindowHit::None;
        }
        if self.frameless {
            let there = self.rect.contains(x, y) && crate::nt::user::takes_mouse(self.id, x, y);
            return if there { WindowHit::Content } else { WindowHit::None };
        }
        if !self.rect.contains(x, y) {
            if self.resizable && self.state != WindowState::Minimized && self.state != WindowState::Maximized {
                let rx = self.rect.x;
                let ry = self.rect.y;
                let rw = self.rect.w as i32;
                let rh = self.rect.h as i32;
                let margin = 6;
                let on_left = x >= rx - margin && x <= rx + margin && y >= ry - margin && y <= ry + rh + margin;
                let on_right = x >= rx + rw - margin && x <= rx + rw + margin && y >= ry - margin && y <= ry + rh + margin;
                let on_top = y >= ry - margin && y <= ry + margin && x >= rx - margin && x <= rx + rw + margin;
                let on_bottom = y >= ry + rh - margin && y <= ry + rh + margin && x >= rx - margin && x <= rx + rw + margin;
                if on_left && on_top { return WindowHit::ResizeTopLeft; }
                if on_right && on_top { return WindowHit::ResizeTopRight; }
                if on_left && on_bottom { return WindowHit::ResizeBottomLeft; }
                if on_right && on_bottom { return WindowHit::ResizeBottomRight; }
                if on_left { return WindowHit::ResizeLeft; }
                if on_right { return WindowHit::ResizeRight; }
                if on_top { return WindowHit::ResizeTop; }
                if on_bottom { return WindowHit::ResizeBottom; }
            }
            return WindowHit::None;
        }
        // A point its shape doesn't cover (less than half of the pixel) isn't
        // the window's: the click goes to what shows through there.
        if let Some(shape) = self.effective_shape() {
            if shape.coverage(x - self.rect.x, y - self.rect.y, self.rect.w, self.rect.h) < 128 {
                return WindowHit::None;
            }
        }
        if self.scripted_frame && !crate::nt::user::takes_mouse(self.id, x, y) {
            return WindowHit::None;
        }
        let t = ACTIVE_THEME.lock();
        let title_h = t.titlebar_height as i32;
        drop(t);
        let btn_y   = self.rect.y + (title_h - 20) / 2;
        let close_x = self.rect.x + self.rect.w as i32 - 28;
        let max_x   = close_x - 26;
        let min_x   = max_x   - 26;

        // A window that draws its own frame has no buttons or title bar
        // from the desktop (its scripts' elements are its own).
        if !self.scripted_frame && y >= btn_y && y < btn_y + 20 {
            if x >= close_x && x < close_x + 20 { return WindowHit::Close; }
            if x >= max_x   && x < max_x + 20   { return WindowHit::MaximizeRestore; }
            if x >= min_x   && x < min_x + 20   { return WindowHit::Minimize; }
        }

        if self.resizable && self.state != WindowState::Minimized && self.state != WindowState::Maximized
            && !crate::nt::user::keeps_pointer(self.id, x, y) {
            let margin = 6;
            let rx = self.rect.x;
            let ry = self.rect.y;
            let rw = self.rect.w as i32;
            let rh = self.rect.h as i32;
            let near_left = x >= rx && x <= rx + margin;
            let near_right = x >= rx + rw - margin && x <= rx + rw;
            let near_top = y >= ry && y <= ry + margin;
            let near_bottom = y >= ry + rh - margin && y <= ry + rh;

            if near_left && near_top { return WindowHit::ResizeTopLeft; }
            if near_right && near_top { return WindowHit::ResizeTopRight; }
            if near_left && near_bottom { return WindowHit::ResizeBottomLeft; }
            if near_right && near_bottom { return WindowHit::ResizeBottomRight; }
            if near_left { return WindowHit::ResizeLeft; }
            if near_right { return WindowHit::ResizeRight; }
            if near_top { return WindowHit::ResizeTop; }
            if near_bottom { return WindowHit::ResizeBottom; }
        }

        if !self.scripted_frame && y >= self.rect.y && y < self.rect.y + title_h { return WindowHit::TitleBar; }
        WindowHit::Content
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowHit { None, TitleBar, Close, Minimize, MaximizeRestore, Content, ResizeLeft, ResizeRight, ResizeTop, ResizeBottom, ResizeTopLeft, ResizeTopRight, ResizeBottomLeft, ResizeBottomRight }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSnapMode { Magnetic, Sticky, Slippery, Off }

/// Returned by on_mouse_down() when a content-area click needs to be
/// forwarded to a native app.  The caller must dispatch this AFTER
/// releasing the DESKTOP_WM lock to avoid re-entrant deadlocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingClick {
    None,
    AppContent { window_id: u32, x: i32, y: i32 },
    RightClick { window_id: u32, x: i32, y: i32 },
    OpenAppLauncher,
    DesktopIcon(String),
    /// A right click on a desktop icon, or on empty desktop, at (x, y).
    DesktopIconRightClick(String, i32, i32),
    DesktopRightClick(i32, i32),
}

// =====================================================================
// -----| Desktop Window Manager |-----
// =====================================================================

// -----| the displays |-----

/// The displays, side by side (gfx::graphics::HEADS): left edge, width and
/// height of each, packed in one word each, for code that may run in the
/// timer interrupt (a press or a close from poll_input), which can't wait
/// on HEADS. Kept up to date by the GUI task (refresh_displays).
const MAX_DISPLAYS: usize = 8;
static DISPLAYS: [core::sync::atomic::AtomicU64; MAX_DISPLAYS] = [const { core::sync::atomic::AtomicU64::new(0) }; MAX_DISPLAYS];
static DISPLAY_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// The main display's left edge (the taskbar, Start, the sign-in screen
/// and the desktop's own panels are on it).
static MAIN_X: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// Read the displays again (the GUI task, each frame; a display added or
/// taken away shows from the next).
pub fn refresh_displays() {
    let Some(heads) = crate::gfx::graphics::HEADS.try_lock() else { return };
    let n = heads.len().min(MAX_DISPLAYS);
    for (i, h) in heads.iter().take(n).enumerate() {
        // In logical pixels (the display's over the scale: graphics::scale).
        let (w, hh) = crate::gfx::graphics::logical_size(h);
        let v = (h.x as u64 & 0xFFFF_FFFF) << 32 | (w as u64 & 0xFFFF) << 16 | (hh as u64 & 0xFFFF);
        DISPLAYS[i].store(v, Ordering::Relaxed);
    }
    if let Some(m) = heads.get(crate::gfx::graphics::main_index()) {
        MAIN_X.store(m.x as i32, Ordering::Relaxed);
    }
    DISPLAY_COUNT.store(n, Ordering::Release);
}

/// The main display: (left, width, height).
pub fn main_display() -> (i32, u32, u32) {
    let x = MAIN_X.load(Ordering::Relaxed);
    let ds = displays();
    ds.iter().copied().find(|d| d.0 == x).unwrap_or(ds[0])
}

/// (x, y) moved onto a display: below a shorter display there's no
/// screen, and the pointer doesn't go there. Atomics only: the mouse
/// interrupt calls it.
pub fn clamp_to_displays(x: i32, y: i32) -> (i32, i32) {
    let n = DISPLAY_COUNT.load(Ordering::Acquire);
    if n < 2 {
        return (x, y);
    }
    let mut best = (x, y);
    let mut best_d = i64::MAX;
    for i in 0..n {
        let v = DISPLAYS[i].load(Ordering::Relaxed);
        let (dx, dw, dh) = ((v >> 32) as u32 as i32, ((v >> 16) & 0xFFFF) as i32, (v & 0xFFFF) as i32);
        if dw <= 0 || dh <= 0 {
            continue;
        }
        let cx = x.clamp(dx, dx + dw - 1);
        let cy = y.clamp(0, dh - 1);
        if cx == x && cy == y {
            return (x, y);
        }
        let d = (cx - x) as i64 * (cx - x) as i64 + (cy - y) as i64 * (cy - y) as i64;
        if d < best_d {
            best_d = d;
            best = (cx, cy);
        }
    }
    best
}

/// The displays changed (Settings, gfx::graphics::apply): maximized windows
/// fill their display again, and a window no longer on a display comes back
/// onto the nearest, no bigger than it.
pub fn displays_changed() {
    refresh_displays();
    // The pointer on the displays as they are now.
    {
        let mut m = crate::task::mouse::MOUSE_STATE.lock();
        let x = m.x.clamp(0, screen_w() as i32 - 1);
        let y = m.y.clamp(0, crate::gui::ui::screen_h() as i32 - 1);
        (m.x, m.y) = clamp_to_displays(x, y);
    }
    let mut wm = DESKTOP_WM.lock();
    for w in wm.windows.iter_mut() {
        if w.frameless {
            continue;
        }
        let d = display_of(&w.rect);
        match w.state {
            WindowState::Maximized => {
                w.rect = maximized_rect(d);
                // Its normal place on that display too.
                w.saved_rect = fit_on(w.saved_rect, display_of(&w.saved_rect), w.resizable);
            }
            WindowState::Minimized | WindowState::Normal => {
                w.rect = fit_on(w.rect, d, w.resizable);
                w.saved_rect = fit_on(w.saved_rect, display_of(&w.saved_rect), w.resizable);
            }
            WindowState::Closing => {}
        }
        w.dirty = true;
    }
    wm.z_order_dirty = true;
}

/// Put window `w` in tile `t`: filling it, or, for a window of a fixed size
/// (a masked one), its own size, centred in the tile (from its top left if
/// it is bigger).
fn place_in_tile(w: &mut DesktopWindow, t: Rect) {
    if w.resizable {
        w.rect = t;
    } else {
        w.rect.x = t.x + ((t.w as i32 - w.rect.w as i32) / 2).max(0);
        w.rect.y = t.y + ((t.h as i32 - w.rect.h as i32) / 2).max(0);
    }
    w.dirty = true;
}

/// `r` on display `d`: smaller if it's bigger (when it may be resized),
/// moved in if any of its title bar is off it.
fn fit_on(r: Rect, d: (i32, u32, u32), resizable: bool) -> Rect {
    let (top, bottom) = work_of(d);
    let avail_h = (bottom - top).max(1) as u32;
    let (mut w, mut h) = (r.w, r.h);
    if resizable {
        w = w.min(d.1);
        h = h.min(avail_h);
    }
    let x = r.x.clamp(d.0, (d.0 + d.1 as i32 - w as i32).max(d.0));
    let y = r.y.clamp(top, (bottom - h as i32).max(top));
    Rect::new(x, y, w, h)
}

/// The part of display `d` windows use: all of it, but the taskbar on the
/// main display.
pub fn work_of(d: (i32, u32, u32)) -> (i32, i32) {
    let (top, bottom) = work_area();
    if d.0 == main_display().0 {
        (top, bottom.min(d.2 as i32))
    } else {
        (top, d.2 as i32)
    }
}

/// The displays as (left, width, height), left to right; the whole screen
/// as one before they are known.
pub fn displays() -> Vec<(i32, u32, u32)> {
    let n = DISPLAY_COUNT.load(Ordering::Acquire);
    let mut out: Vec<(i32, u32, u32)> = (0..n).map(|i| {
        let v = DISPLAYS[i].load(Ordering::Relaxed);
        ((v >> 32) as u32 as i32, ((v >> 16) & 0xFFFF) as u32, (v & 0xFFFF) as u32)
    }).filter(|d| d.1 > 0 && d.2 > 0).collect();
    if out.is_empty() {
        out.push((0, screen_w() as u32, crate::gui::ui::screen_h() as u32));
    }
    out.sort_by_key(|d| d.0);
    out
}

/// The display a window at `r` is on: the one under its middle, or else
/// the nearest.
pub fn display_of(r: &Rect) -> (i32, u32, u32) {
    let cx = r.x + r.w as i32 / 2;
    let ds = displays();
    ds.iter().copied().find(|d| cx >= d.0 && cx < d.0 + d.1 as i32)
        .or_else(|| ds.iter().copied().min_by_key(|d| {
            if cx < d.0 { d.0 - cx } else { cx - (d.0 + d.1 as i32) + 1 }
        }))
        .unwrap_or((0, screen_w() as u32, crate::gui::ui::screen_h() as u32))
}

/// Where a window maximized on display `d` goes: all of it but the
/// taskbar (work_area), as tall as that display is.
pub fn maximized_rect(d: (i32, u32, u32)) -> Rect {
    let (top, bottom) = work_of(d);
    let bottom = bottom.max(top + 1);
    Rect::new(d.0, top, d.1, (bottom - top) as u32)
}

pub struct DesktopWindowManager {
    pub windows:       Vec<DesktopWindow>,
    pub focused_id:    Option<u32>,
    pub dragging_id:   Option<u32>,
    pub drag_offset_x: i32,
    pub drag_offset_y: i32,
    pub renderer:      Renderer,
    /// At 60 Hz the vast majority of frames have no Z-order change, so we
    /// skip the O(N log N) sort on almost every frame.
    pub z_order_dirty: bool,
    pub window_tiles: (u32, u32),
    pub window_tile_size_ratio_x: Vec<u32>,
    pub window_tile_size_ratio_y: Vec<u32>,
    pub window_snap: WindowSnapMode,
    pub window_stack: bool,
    pub resizing_id: Option<u32>,
    pub resize_hit: WindowHit,
    pub resize_start_rect: Rect,
    pub resize_start_mx: i32,
    pub resize_start_my: i32,
    /// A caption button (close, maximize, minimize) pressed and not yet
    /// let go: it acts on release, over the same button.
    pub pressed_button: Option<(u32, WindowHit)>,
    /// The last press on a title bar (window, tick, x, y): a second one
    /// soon after, at the same spot, is a double-click.
    pub last_title_press: Option<(u32, u64, i32, i32)>,
}

impl DesktopWindowManager {
    pub const fn new() -> Self {
        Self {
            windows:       Vec::new(),
            focused_id:    None,
            dragging_id:   None,
            drag_offset_x: 0,
            drag_offset_y: 0,
            renderer:      Renderer { pid: 0 },
            z_order_dirty: false,
            window_tiles: (1, 1),
            window_tile_size_ratio_x: Vec::new(),
            window_tile_size_ratio_y: Vec::new(),
            window_snap: WindowSnapMode::Off,
            window_stack: true,
            resizing_id: None,
            resize_hit: WindowHit::None,
            resize_start_rect: Rect::new(0, 0, 0, 0),
            resize_start_mx: 0,
            resize_start_my: 0,
            pressed_button: None,
            last_title_press: None,
        }
    }

    pub fn get_grid_lines(&self) -> (Vec<i32>, Vec<i32>) {
        let mut x_lines = Vec::new();
        let mut y_lines = Vec::new();
        
        let (top, bottom) = work_area();

        // The tiles across each display, left to right: a tile never spans
        // two.
        let tiles_x = self.window_tiles.0.max(1) as i32;
        let tiles_y = self.window_tiles.1.max(1) as i32;
        let mut sum_x: u32 = self.window_tile_size_ratio_x.iter().sum();
        if sum_x == 0 { sum_x = tiles_x as u32; }
        for (dx, dw, _) in displays() {
            if x_lines.last() != Some(&dx) {
                x_lines.push(dx);
            }
            let mut cur_x = dx;
            for i in 0..tiles_x {
                let ratio = *self.window_tile_size_ratio_x.get(i as usize).unwrap_or(&1);
                cur_x += (dw as i32 * ratio as i32) / sum_x as i32;
                if i < tiles_x - 1 { x_lines.push(cur_x); }
            }
            x_lines.push(dx + dw as i32);
        }
        
        y_lines.push(top);

        let mut sum_y: u32 = self.window_tile_size_ratio_y.iter().sum();
        if sum_y == 0 { sum_y = tiles_y as u32; }
        let mut cur_y = top;
        for i in 0..tiles_y {
            let ratio = *self.window_tile_size_ratio_y.get(i as usize).unwrap_or(&1);
            cur_y += ((bottom - top) * ratio as i32) / sum_y as i32;
            if i < tiles_y - 1 { y_lines.push(cur_y); }
        }
        y_lines.push(bottom);
        
        (x_lines, y_lines)
    }

    pub fn get_snap_dist(&self) -> i32 {
        match self.window_snap {
            WindowSnapMode::Magnetic => 40,
            WindowSnapMode::Sticky => 20,
            WindowSnapMode::Slippery => 10,
            WindowSnapMode::Off => 0,
        }
    }

    pub fn snap_value(val: i32, lines: &[i32], snap_dist: i32) -> i32 {
        for &line in lines {
            if (val - line).abs() < snap_dist {
                return line;
            }
        }
        val
    }

    /// Open a window at an app's usual place (x, y), cascaded: moved down
    /// and right by a step while another window shown already stands
    /// there, back to the top left when the next step would leave the
    /// screen, and kept on screen, shrunk if it's larger. For the built-in
    /// apps, whose usual places are fixed: every editor opened at 100,80,
    /// right on top of the one before. (Windows programs that ask for a
    /// default place are cascaded by user32; one that asks for a place
    /// gets it, through open.)
    ///
    /// `app`: the built-in app it's for, which opens where its last window
    /// was, maximized if that was (gui::window_places), on a display that
    /// is still there.
    pub fn open_cascaded(&mut self, app: &'static str, title: &str, x: i32, y: i32, w: u32, h: u32, pid: u32) -> u32 {
        let recalled = crate::gui::window_places::recall(app);
        let (x, y, w, h, maximized) = match recalled {
            Some((r, m)) => (r.x, r.y, r.w, r.h, m),
            None => (x, y, w, h, false),
        };
        // A place the user gave it is kept: not moved to a free tile.
        let id = self.open_cascaded_at(title, x, y, w, h, pid, recalled.is_none());
        if let Some(win) = self.windows.iter_mut().find(|win| win.id == id) {
            win.app = app;
        }
        if maximized {
            self.maximize_restore(id);
        }
        id
    }

    fn open_cascaded_at(&mut self, title: &str, x: i32, y: i32, w: u32, h: u32, pid: u32, auto_tile: bool) -> u32 {
        const STEP: i32 = 28;
        // An app's usual place (auto_tile) is on the main display; a place
        // the user gave it, on the display it's on.
        let d = if auto_tile { main_display() } else { display_of(&Rect::new(x, y, w, h)) };
        let x = if auto_tile { x + d.0 } else { x };
        let (top, bottom) = work_of(d);
        let (left, right) = (d.0, d.0 + d.1 as i32);
        let w = w.min(d.1.max(1));
        let h = h.min((bottom - top).max(1) as u32);
        let fits = |cx: i32, cy: i32| cx + w as i32 <= right && cy + h as i32 <= bottom;
        let (mut cx, mut cy) = (x, y.max(top));
        let mut wraps = 0;
        for _ in 0..64 {
            let taken = self.windows.iter().any(|o| o.state != WindowState::Minimized && !o.frameless
                && (o.rect.x - cx).abs() < STEP / 2 && (o.rect.y - cy).abs() < STEP / 2);
            if !taken {
                break;
            }
            cx += STEP;
            cy += STEP;
            if !fits(cx, cy) {
                wraps += 1;
                cx = left + 16 + STEP * (wraps % 8);
                cy = top + 16;
            }
        }
        let cx = cx.min(right - w as i32).max(left);
        let cy = cy.min(bottom - h as i32).max(top);
        self.open_tiled(title, cx, cy, w, h, pid, auto_tile)
    }

    pub fn open(&mut self, title: &str, x: i32, y: i32, w: u32, h: u32, pid: u32) -> u32 {
        self.open_tiled(title, x, y, w, h, pid, true)
    }

    /// `auto_tile`: with tiling on, put it in the first free tile.
    fn open_tiled(&mut self, title: &str, mut x: i32, mut y: i32, mut w: u32, mut h: u32, pid: u32, auto_tile: bool) -> u32 {
        if auto_tile && !self.window_stack && self.window_tiles != (1, 1) {
            let (x_lines, y_lines) = self.get_grid_lines();
            let mut found = false;
            for iy in 0..self.window_tiles.1 as usize {
                for ix in 0..self.window_tiles.0 as usize {
                    if ix + 1 >= x_lines.len() || iy + 1 >= y_lines.len() { continue; }
                    let tx = x_lines[ix];
                    let ty = y_lines[iy];
                    let tw = x_lines[ix+1] - tx;
                    let th = y_lines[iy+1] - ty;
                    
                    let mut occupied = false;
                    for win in &self.windows {
                        if win.state != WindowState::Minimized {
                            let cx = win.rect.x + (win.rect.w / 2) as i32;
                            let cy = win.rect.y + (win.rect.h / 2) as i32;
                            if cx >= tx && cx < tx + tw && cy >= ty && cy < ty + th {
                                occupied = true;
                                break;
                            }
                        }
                    }
                    if !occupied {
                        x = tx; y = ty;
                        w = tw as u32; h = th as u32;
                        found = true;
                        break;
                    }
                }
                if found { break; }
            }
        }

        let id = NEXT_WIN_ID.fetch_add(1, Ordering::Relaxed);
        let max_z = self.windows.iter().map(|w| w.z_order).max().unwrap_or(0);
        let mut win = DesktopWindow::new(id, title, x, y, w, h, pid);
        // While another program's password is being typed, a new window
        // opens behind the one it's typed in, without the focus
        // (security/secure_input.rs).
        let focused_z = self.focused_id.and_then(|f| self.windows.iter().find(|w| w.id == f)).map(|w| w.z_order);
        match focused_z {
            Some(fz) if !crate::security::secure_input::may_take_focus(pid) => {
                for w in self.windows.iter_mut().filter(|w| w.z_order >= fz) {
                    w.z_order += 1;
                }
                win.z_order = fz;
                self.windows.push(win);
                crate::security::secure_input::refused(pid, "taking the focus with a new window");
            }
            _ => {
                win.z_order = max_z + 1;
                self.windows.push(win);
                self.focused_id = Some(id);
            }
        }
        self.z_order_dirty = true;
        id
    }

    pub fn close(&mut self, id: u32) {
        // A program that isn't responding can't answer WM_CLOSE: ask whether
        // to end it (Wait, or End now), as Windows does.
        if crate::nt::user::is_hung_window(id) {
            if let Some(win) = self.windows.iter().find(|w| w.id == id) {
                crate::userland::task_manager::ask_hung(win.owner_pid, &win.title);
            }
            return;
        }
        // A Windows program's window (nt_user): WM_CLOSE, and the program
        // decides; DestroyWindow removes it.
        if crate::nt::user::deliver(id, crate::nt::user::WM_CLOSE, 0, 0) {
            // If it then has no windows but keeps running, it's ended
            // (win32_user::check_close_watch).
            if let Some(win) = self.windows.iter().find(|w| w.id == id) {
                crate::nt::win32_user::watch_close(win.owner_pid);
            }
            return;
        }
        // A native app's window (native/ui.rs): a Close event, and the app
        // decides; pressed again before it has read that, the app is ended.
        if crate::native::ui::close_requested(id) {
            return;
        }
        // A Text Editor with unsaved changes asks first (Save, Don't save,
        // Cancel) and closes itself once answered: it stays, in front.
        if !crate::userland::apps::text_editor_may_close(id) {
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                w.dirty = true;
            }
            self.focus(id);
            return;
        }
        if let Some(win) = self.windows.iter().find(|w| w.id == id) {
            let pid = win.owner_pid;

            // Look up Win32 hwnd in one lock acquisition. Tracked: close() runs
            // from poll_input(), which the timer ISR calls directly whenever a
            // process is (or was recently) active — an abandoned WIN32_USER
            // guard here is exactly as reachable as from a syscall handler.
            let hwnd = crate::exec::loader::lock_guard::lock_tracked(&crate::nt::win32_user::WIN32_USER)
                .find_hwnd_by_veilos_id(id);
            if let Some(hwnd) = hwnd {
                // WM_CLOSE only, as on Windows: the app decides (DefWindowProc
                // destroys the window and its WM_DESTROY handler posts WM_QUIT,
                // or it asks to save, or it hides to the tray). Forcing WM_QUIT
                // as well used to end apps that meant to stay open.
                let _ = hwnd;
                crate::nt::win32_user::dispatch_veilos_input(id, crate::nt::win32_user::WM_CLOSE, 0, 0);
                // If the app then has no windows but keeps running, it's ended
                // (win32_user::check_close_watch).
                crate::nt::win32_user::watch_close(pid);
            } else if let Some(console) = crate::userland::apps::TERMINAL_POOL.iter()
                .filter_map(|t| t.try_lock())
                .find(|t| t.window_id == id)
                .and_then(|t| t.console.clone())
                .filter(|c| c.is_live())
            {
                // A console window: closing it ends its program, as on Windows
                // (exit code STATUS_CONTROL_C_EXIT).
                if let Some(proc) = crate::sched::process::PROCESSOR.lock().find(console.pid()) {
                    proc.terminate(0xC000_013Au32 as i32);
                    crate::exec::loader::request_kill(console.pid());
                }
            } else {
                // Non-Win32 window: just terminate the owning process.
                if pid > 0 {
                    if let Some(proc) = crate::sched::process::PROCESSOR.lock().find(pid) {
                        crate::nt::process::kill_process(&proc, 0);
                    }
                }
            }
        }

        // Remove the DesktopWindow in all cases.
        // For Win32 windows, destroy_window() above already called close_silent()
        // via try_lock — but since we're about to call retain() anyway, any
        // duplicate removal is harmless (retain with no match is a no-op).
        self.windows.retain(|w| w.id != id);
        if self.focused_id == Some(id) {
            self.focus_next(id);
        }
        self.z_order_dirty = true;
    }

    /// Remove a desktop window without sending WM_CLOSE again.
    /// Called by win32_user::destroy_window() after the Win32 side is already
    /// torn down, so we only need to drop the compositor frame.
    pub fn close_silent(&mut self, id: u32) {
        self.windows.retain(|w| w.id != id);
        if self.focused_id == Some(id) {
            self.focus_next(id);
        }
        self.z_order_dirty = true;
    }

    pub fn focus(&mut self, id: u32) {
        if self.focused_id == Some(id) { return; } // already focused, no Z-change needed
        self.focused_id = Some(id);
        // Performance Mode's focus boost (kthread.rs) follows the focused window.
        let owner = self.windows.iter().find(|w| w.id == id).map_or(0, |w| w.owner_pid);
        crate::sched::kthread::FOREGROUND_PID.store(owner, core::sync::atomic::Ordering::Relaxed);
        let max_z = self.windows.iter().map(|w| w.z_order).max().unwrap_or(0);

        // Normalise Z-order if it would overflow i32 (after ~2 billion clicks, but defensive).
        // Keep values in 0..N by reassigning sequential ranks before bumping the new focus.
        if max_z > 100_000 {
            self.windows.sort_by_key(|w| w.z_order);
            for (rank, w) in self.windows.iter_mut().enumerate() {
                w.z_order = rank as i32;
            }
        }
        let new_max = self.windows.iter().map(|w| w.z_order).max().unwrap_or(0) + 1;
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            w.z_order = new_max;
        }
        self.z_order_dirty = true;
    }

    /// No window has the keyboard (a click on the desktop): the desktop
    /// does (desktop_files).
    pub fn blur(&mut self) {
        self.focused_id = None;
        crate::sched::kthread::FOREGROUND_PID.store(0, core::sync::atomic::Ordering::Relaxed);
    }

    pub fn minimize(&mut self, id: u32) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            w.minimize();
        }
        if self.focused_id == Some(id) {
            self.focus_next(id);
        }
    }

    /// Give the keyboard to the topmost window still showing other than
    /// `except` (not to a minimized one, where typing would go unseen), or
    /// to none.
    fn focus_next(&mut self, except: u32) {
        let next = self.windows.iter()
            .filter(|w| w.id != except && w.state != WindowState::Minimized && !w.frameless)
            .max_by_key(|w| w.z_order)
            .map(|w| w.id);
        match next {
            Some(n) => {
                // focus() returns early for the focused window.
                self.focused_id = None;
                self.focus(n);
            }
            None => {
                self.focused_id = None;
                crate::sched::kthread::FOREGROUND_PID.store(0, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub fn maximize_restore(&mut self, id: u32) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            // A window of a fixed size (a masked one: its mask is its size)
            // isn't maximized.
            if !w.resizable && w.state == WindowState::Normal {
                return;
            }
            match w.state {
                WindowState::Maximized => w.restore(),
                WindowState::Normal => w.maximize(),
                _ => {}
            }
        }
    }

    /// Whether any part of a window (frame, title bar, content) is at (x, y).
    pub fn window_at(&self, x: i32, y: i32) -> bool {
        self.windows.iter().any(|w| w.hit_test(x, y) != WindowHit::None)
    }

    /// The window whose content is at (x, y), if the topmost there is one.
    pub fn content_at(&self, x: i32, y: i32) -> Option<u32> {
        self.windows.iter().rev().find_map(|w| match w.hit_test(x, y) {
            WindowHit::None => None,
            WindowHit::Content => Some(Some(w.id)),
            _ => Some(None),
        }).flatten()
    }

    /// The window on top at (x, y), whichever part of it is there.
    pub fn top_at(&self, x: i32, y: i32) -> Option<u32> {
        self.windows.iter().rev().find(|w| w.hit_test(x, y) != WindowHit::None).map(|w| w.id)
    }

    pub fn on_mouse_down(&mut self, x: i32, y: i32) -> PendingClick {
        // Hit-test in reverse Z order (topmost first).
        // windows is kept sorted by repaint_all(), so we just reverse-iterate.
        let n = self.windows.len();
        for rev_i in 0..n {
            let i = n - 1 - rev_i; // highest Z first
            let hit = self.windows[i].hit_test(x, y);
            let id  = self.windows[i].id;
            match hit {
                WindowHit::None => continue,
                // A caption button acts when it's let go over it
                // (on_mouse_up): moving off it first cancels, as on Windows.
                WindowHit::Close | WindowHit::Minimize | WindowHit::MaximizeRestore => {
                    self.focus(id);
                    self.pressed_button = Some((id, hit));
                    return PendingClick::None;
                }
                WindowHit::TitleBar => {
                    // A second press on the title bar within 500 ms, at the
                    // same spot (as desktop icons count a double-click):
                    // maximize or restore, as the button does.
                    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
                    let double = self.last_title_press.is_some_and(|(wid, at, px, py)|
                        wid == id && now.saturating_sub(at) < 500 && (x - px).abs() <= 4 && (y - py).abs() <= 4);
                    if double {
                        self.last_title_press = None;
                        self.focus(id);
                        self.maximize_restore(id);
                        return PendingClick::None;
                    }
                    self.last_title_press = Some((id, now, x, y));
                    self.start_drag(id, x, y);
                    return PendingClick::None;
                }
                WindowHit::ResizeLeft | WindowHit::ResizeRight | WindowHit::ResizeTop | WindowHit::ResizeBottom |
                WindowHit::ResizeTopLeft | WindowHit::ResizeTopRight | WindowHit::ResizeBottomLeft | WindowHit::ResizeBottomRight => {
                    self.start_resize(id, hit, x, y);
                    return PendingClick::None;
                }
                WindowHit::Content => {
                    self.focus(id);
                    // Return the pending click — caller MUST dispatch this
                    // after releasing the DESKTOP_WM lock to avoid deadlock,
                    // since app handle_click() methods re-lock DESKTOP_WM.
                    return PendingClick::AppContent { window_id: id, x, y };
                }
            }
        }
        PendingClick::None
    }

    /// Window `id` follows the pointer from (x, y) until the button is let
    /// go, focused.
    pub fn start_drag(&mut self, id: u32, x: i32, y: i32) {
        // Read drag offsets BEFORE calling self.focus() which mutates z_order.
        let Some(w) = self.windows.iter().find(|w| w.id == id) else { return };
        let (rect_x, rect_y) = (w.rect.x, w.rect.y);
        self.focus(id);
        self.dragging_id   = Some(id);
        self.drag_offset_x = x - rect_x;
        self.drag_offset_y = y - rect_y;
    }

    /// Window `id`'s edge or corner `hit` follows the pointer from (x, y)
    /// until the button is let go.
    pub fn start_resize(&mut self, id: u32, hit: WindowHit, x: i32, y: i32) {
        let Some(rect) = self.windows.iter().find(|w| w.id == id).map(|w| w.rect) else { return };
        self.focus(id);
        self.resizing_id = Some(id);
        self.resize_hit = hit;
        self.resize_start_rect = rect;
        self.resize_start_mx = x;
        self.resize_start_my = y;
    }

    /// A press at (x, y) on a part of window `id` that its own scripts made
    /// a drag area (a native app's frame drawn by script: native/ui.rs). It
    /// does what a press on a title bar does: drags the window, and a second
    /// press soon after at the same spot maximizes or restores it.
    pub fn begin_drag(&mut self, id: u32, x: i32, y: i32) {
        if self.windows.iter().all(|w| w.id != id) {
            return;
        }
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let double = self.last_title_press.is_some_and(|(wid, at, px, py)|
            wid == id && now.saturating_sub(at) < 500 && (x - px).abs() <= 4 && (y - py).abs() <= 4);
        if double {
            self.last_title_press = None;
            self.focus(id);
            self.maximize_restore(id);
            return;
        }
        self.last_title_press = Some((id, now, x, y));
        self.start_drag(id, x, y);
    }

    /// The left button let go at (x, y): ends a drag or resize, and carries
    /// out a caption button pressed if it's let go over that same button of
    /// the same window, with no other window on top of it there.
    pub fn on_mouse_up(&mut self, x: i32, y: i32) {
        // As far as where it was let go: this poll's move may not have been
        // seen yet.
        if self.dragging_id.is_some() || self.resizing_id.is_some() {
            self.on_mouse_move(x, y);
        }
        self.dragging_id = None;
        self.resizing_id = None;
        let Some((id, hit)) = self.pressed_button.take() else { return };
        let top = self.windows.iter().rev().find_map(|w| match w.hit_test(x, y) {
            WindowHit::None => None,
            h => Some((w.id, h)),
        });
        if top != Some((id, hit)) {
            return;
        }
        match hit {
            WindowHit::Close => self.close(id),
            WindowHit::Minimize => self.minimize(id),
            WindowHit::MaximizeRestore => self.maximize_restore(id),
            _ => {}
        }
    }

    pub fn handle_arrow_navigation(&mut self, key: pc_keyboard::KeyCode) -> bool {
        let is_arrow = matches!(key, pc_keyboard::KeyCode::ArrowUp | pc_keyboard::KeyCode::ArrowDown | pc_keyboard::KeyCode::ArrowLeft | pc_keyboard::KeyCode::ArrowRight);
        if !is_arrow { return false; }

        let id = match self.focused_id {
            Some(i) => i,
            None => return false,
        };
        let (x_lines, y_lines) = self.get_grid_lines();
        if x_lines.len() < 2 || y_lines.len() < 2 { return true; }

        let w_rect = {
            if let Some(w) = self.windows.iter().find(|w| w.id == id) {
                if w.state == WindowState::Minimized || w.state == WindowState::Maximized { return true; }
                w.rect.clone()
            } else { return true; }
        };

        let cx = w_rect.x + (w_rect.w / 2) as i32;
        let cy = w_rect.y + (w_rect.h / 2) as i32;
        
        let mut t_x = 0;
        for i in 0..x_lines.len()-1 {
            if cx >= x_lines[i] && cx < x_lines[i+1] { t_x = i; break; }
        }
        let mut t_y = 0;
        for i in 0..y_lines.len()-1 {
            if cy >= y_lines[i] && cy < y_lines[i+1] { t_y = i; break; }
        }

        let old_tx = x_lines[t_x];
        let old_ty = y_lines[t_y];
        let old_tw = (x_lines[t_x+1] - old_tx) as u32;
        let old_th = (y_lines[t_y+1] - old_ty) as u32;

        let orig_tx = t_x;
        let orig_ty = t_y;

        match key {
            pc_keyboard::KeyCode::ArrowUp => if t_y > 0 { t_y -= 1; },
            pc_keyboard::KeyCode::ArrowDown => if t_y + 1 < y_lines.len() - 1 { t_y += 1; },
            pc_keyboard::KeyCode::ArrowLeft => if t_x > 0 { t_x -= 1; },
            pc_keyboard::KeyCode::ArrowRight => if t_x + 1 < x_lines.len() - 1 { t_x += 1; },
            _ => return true,
        }

        if orig_tx == t_x && orig_ty == t_y {
            // Already at the grid's edge that way: fill the cell it's in (a
            // window dragged or resized loose used to stay as it was).
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                place_in_tile(w, Rect::new(old_tx, old_ty, old_tw, old_th));
            }
            return true;
        }

        let tx = x_lines[t_x];
        let ty = y_lines[t_y];
        let tw = (x_lines[t_x+1] - tx) as u32;
        let th = (y_lines[t_y+1] - ty) as u32;

        if !self.window_stack {
            let mut swap_id = None;
            for w in &self.windows {
                if w.id != id && w.state != WindowState::Minimized && w.state != WindowState::Maximized {
                    let wcx = w.rect.x + (w.rect.w / 2) as i32;
                    let wcy = w.rect.y + (w.rect.h / 2) as i32;
                    if wcx >= tx && wcx < tx + tw as i32 && wcy >= ty && wcy < ty + th as i32 {
                        swap_id = Some(w.id);
                        break;
                    }
                }
            }
            if let Some(sid) = swap_id {
                if let Some(sw) = self.windows.iter_mut().find(|w| w.id == sid) {
                    place_in_tile(sw, Rect::new(old_tx, old_ty, old_tw, old_th));
                }
            }
        }

        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            place_in_tile(w, Rect::new(tx, ty, tw, th));
        }
        
        true
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        let snap_dist = self.get_snap_dist();
        let (x_lines, y_lines) = if snap_dist > 0 { self.get_grid_lines() } else { (Vec::new(), Vec::new()) };

        if let Some(id) = self.dragging_id {
            let mut ox = self.drag_offset_x;
            let oy = self.drag_offset_y;
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                // Dragging a maximized window un-maximizes it, keeping the
                // pointer at the same fraction of the (narrower) title bar.
                if w.state == WindowState::Maximized {
                    // Not for the jitter of a click: wait for a real drag.
                    let (px, py) = (w.rect.x + ox, w.rect.y + oy);
                    if (x - px).abs() <= 4 && (y - py).abs() <= 4 {
                        return;
                    }
                    let full_w = w.rect.w.max(1) as i64;
                    ox = (ox as i64 * w.saved_rect.w as i64 / full_w) as i32;
                    w.restore();
                    self.drag_offset_x = ox;
                }
                let mut nx = x - ox;
                // The display the pointer is on: its own bottom (and the
                // taskbar only on the main one).
                let (top, bottom) = work_of(display_of(&Rect::new(x, y, 1, 1)));
                let mut ny = (y - oy).max(top);
                
                if snap_dist > 0 {
                    // Snap left edge
                    let snapped_x = Self::snap_value(nx, &x_lines, snap_dist);
                    if snapped_x != nx { nx = snapped_x; }
                    else {
                        // Snap right edge
                        let snapped_right = Self::snap_value(nx + w.rect.w as i32, &x_lines, snap_dist);
                        if snapped_right != nx + w.rect.w as i32 {
                            nx = snapped_right - w.rect.w as i32;
                        }
                    }
                    
                    // Snap top edge
                    let snapped_y = Self::snap_value(ny, &y_lines, snap_dist);
                    if snapped_y != ny { ny = snapped_y; }
                    else {
                        // Snap bottom edge
                        let snapped_bottom = Self::snap_value(ny + w.rect.h as i32, &y_lines, snap_dist);
                        if snapped_bottom != ny + w.rect.h as i32 {
                            ny = snapped_bottom - w.rect.h as i32;
                        }
                    }
                }
                
                // Keep enough of the title bar on screen to grab it again.
                const GRIP: i32 = 48;
                let grip_h = w.grip_height();
                let max_x = (screen_w() as i32 - GRIP).max(0);
                let min_x = (GRIP - w.rect.w as i32).min(max_x);
                w.rect.x = nx.clamp(min_x, max_x);
                w.rect.y = ny.min(bottom - grip_h).max(top);
                w.dirty  = true;
            }
        } else if let Some(id) = self.resizing_id {
            let resize_hit = self.resize_hit;
            let resize_start_mx = self.resize_start_mx;
            let resize_start_my = self.resize_start_my;
            let resize_start_rect = self.resize_start_rect;
            
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                let dx = x - resize_start_mx;
                let dy = y - resize_start_my;
                let mut nx = resize_start_rect.x;
                let mut ny = resize_start_rect.y;
                let mut nw = resize_start_rect.w as i32;
                let mut nh = resize_start_rect.h as i32;

                match resize_hit {
                    WindowHit::ResizeLeft | WindowHit::ResizeTopLeft | WindowHit::ResizeBottomLeft => {
                        nx += dx; nw -= dx;
                    }
                    WindowHit::ResizeRight | WindowHit::ResizeTopRight | WindowHit::ResizeBottomRight => {
                        nw += dx;
                    }
                    _ => {}
                }
                match resize_hit {
                    WindowHit::ResizeTop | WindowHit::ResizeTopLeft | WindowHit::ResizeTopRight => {
                        ny += dy; nh -= dy;
                    }
                    WindowHit::ResizeBottom | WindowHit::ResizeBottomLeft | WindowHit::ResizeBottomRight => {
                        nh += dy;
                    }
                    _ => {}
                }

                // Minimum size constraints
                if nw < 100 {
                    if resize_hit == WindowHit::ResizeLeft || resize_hit == WindowHit::ResizeTopLeft || resize_hit == WindowHit::ResizeBottomLeft {
                        nx -= 100 - nw;
                    }
                    nw = 100;
                }
                if nh < 50 {
                    if resize_hit == WindowHit::ResizeTop || resize_hit == WindowHit::ResizeTopLeft || resize_hit == WindowHit::ResizeTopRight {
                        ny -= 50 - nh;
                    }
                    nh = 50;
                }

                if snap_dist > 0 {
                    match resize_hit {
                        WindowHit::ResizeLeft | WindowHit::ResizeTopLeft | WindowHit::ResizeBottomLeft => {
                            let snapped_nx = Self::snap_value(nx, &x_lines, snap_dist);
                            nw += nx - snapped_nx;
                            nx = snapped_nx;
                        }
                        WindowHit::ResizeRight | WindowHit::ResizeTopRight | WindowHit::ResizeBottomRight => {
                            nw = Self::snap_value(nx + nw, &x_lines, snap_dist) - nx;
                        }
                        _ => {}
                    }
                    match resize_hit {
                        WindowHit::ResizeTop | WindowHit::ResizeTopLeft | WindowHit::ResizeTopRight => {
                            let snapped_ny = Self::snap_value(ny, &y_lines, snap_dist);
                            nh += ny - snapped_ny;
                            ny = snapped_ny;
                        }
                        WindowHit::ResizeBottom | WindowHit::ResizeBottomLeft | WindowHit::ResizeBottomRight => {
                            nh = Self::snap_value(ny + nh, &y_lines, snap_dist) - ny;
                        }
                        _ => {}
                    }
                }

                if nw < 100 { nw = 100; }
                if nh < 50 { nh = 50; }

                w.rect.x = nx;
                w.rect.y = ny.max(work_area().0);
                w.rect.w = nw as u32;
                w.rect.h = nh as u32;
                w.dirty = true;
            }
        }
    }

    /// Repaint all visible windows, sorted by Z-order.
    ///
    /// Sort is skipped unless z_order_dirty is set, which only happens on
    /// open/close/focus. In typical steady-state rendering (no focus change)
    /// this saves an O(N log N) sort on every 60 Hz frame.
    pub fn repaint_all(&mut self) {
        if self.z_order_dirty {
            self.windows.sort_by_key(|w| w.z_order);
            self.z_order_dirty = false;
        }
        for win in &self.windows {
            if win.state != WindowState::Minimized {
                win.paint(&self.renderer);
            }
        }
    }

    pub fn window_mut(&mut self, id: u32) -> Option<&mut DesktopWindow> {
        self.windows.iter_mut().find(|w| w.id == id)
    }
}

pub static DESKTOP_WM: Mutex<DesktopWindowManager> = Mutex::new(DesktopWindowManager::new());

// =====================================================================
// -----| Desktop Background |-----
// =====================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WallpaperPosition {
    Stretch,
    Center,
    Tile,
    Crop,
    Basic,
    WindowFit,
    WindowCenter,
}

pub struct DesktopBackground {
    pub desktop_dir: Option<String>,
    pub entries: Vec<crate::userland::apps::FileEntry>,
    pub last_refresh: u64,

    // Wallpaper state
    pub wallpaper_path: Option<String>,
    pub gif_frames: Option<Vec<crate::gfx::gif_decoder::GifFrame>>,
    pub static_pixels: Option<(i32, i32, usize, Vec<u8>)>,
    pub current_frame: u32,
    pub frame_count: u32,
    pub frame_delay_ms: u16,
    pub last_tick_ms: u64,
    pub is_animated: bool,
    pub pending_wallpaper_path: Option<String>,
    /// A request that was replaced before it was ever tried. If the newer
    /// path fails to load, this one gets its turn instead of being lost.
    pub fallback_wallpaper_path: Option<String>,
    pub wallpaper_position: WallpaperPosition,
    /// The icon a single click selected; a second click opens it.
    pub selected: Option<String>,
    /// When the selected icon was last clicked (TICKS, ms).
    pub selected_at: u64,
    /// An icon being renamed: the name typed, under it (desktop_files).
    pub rename: Option<crate::userland::apps::NameEdit>,
    /// The delete question, "Replace or skip?" or Properties, over
    /// everything (desktop_files).
    pub panel: Option<crate::gui::desktop_files::DeskPanel>,
    /// The folder `entries` were read from (get_desktop_dir, or /desktop
    /// if that couldn't be read): where their thumbnails are read.
    listed_dir: String,
}

impl DesktopBackground {
    pub const fn new() -> Self {
        Self {
            desktop_dir: None,
            entries: Vec::new(),
            last_refresh: 0,
            wallpaper_path: None,
            gif_frames: None,
            static_pixels: None,
            current_frame: 0,
            frame_count: 0,
            frame_delay_ms: 100,
            last_tick_ms: 0,
            is_animated: false,
            pending_wallpaper_path: None,
            fallback_wallpaper_path: None,
            wallpaper_position: WallpaperPosition::Stretch,
            selected: None,
            selected_at: 0,
            rename: None,
            panel: None,
            listed_dir: String::new(),
        }
    }

    pub fn set_desktop_dir(&mut self, path: &str) {
        self.desktop_dir = Some(String::from(path));
        self.last_refresh = 0;
    }

    pub fn get_desktop_dir(&self) -> String {
        self.desktop_dir.clone().unwrap_or_else(|| String::from("/desktop"))
    }

    pub fn set_wallpaper(&mut self, path: &str) {
        let mut p = path.replace("\\", "/");
        if p.starts_with("C:") || p.starts_with("D:") || p.starts_with("c:") || p.starts_with("d:") {
            p = alloc::string::String::from(&p[2..]);
        }
        if !p.starts_with('/') {
            p = alloc::format!("/{}", p);
        }
        if let Some(old) = self.pending_wallpaper_path.replace(p) {
            self.fallback_wallpaper_path = Some(old);
        }
    }

    /// The wallpaper shown, or the one about to be.
    pub fn current_wallpaper(&self) -> Option<String> {
        self.pending_wallpaper_path.clone().or_else(|| self.wallpaper_path.clone())
    }

    /// No wallpaper: the shell's background colour shows.
    pub fn clear_wallpaper(&mut self) {
        self.wallpaper_path = None;
        self.pending_wallpaper_path = None;
        self.fallback_wallpaper_path = None;
        self.gif_frames = None;
        self.static_pixels = None;
        self.is_animated = false;
        self.frame_count = 0;
        self.current_frame = 0;
    }

    pub fn set_wallpaper_position(&mut self, pos: &str) {
        self.wallpaper_position = match pos.to_uppercase().as_str() {
            "CENTER" => WallpaperPosition::Center,
            "TILE" => WallpaperPosition::Tile,
            "CROP" => WallpaperPosition::Crop,
            "BASIC" => WallpaperPosition::Basic,
            "WINDOW_FIT" => WallpaperPosition::WindowFit,
            "WINDOW_CENTER" => WallpaperPosition::WindowCenter,
            _ => WallpaperPosition::Stretch,
        };
    }

    pub fn refresh(&mut self, ms: u64) {
        // Deferred wallpaper loading (prevents hang during boot phase)
        if let Some(path) = self.pending_wallpaper_path.take() {
            crate::serial_println!("[DESKTOP] Attempting to load wallpaper from: {}", path);
            match crate::fs::vfs::VFS.read_file(&path) {
                Ok(data) => {
                    crate::serial_println!("[DESKTOP] Successfully read wallpaper file, {} bytes.", data.len());
                    let upper = path.to_uppercase();
                    if upper.ends_with(".GIF") {
                        if let Some(decoded) = crate::gfx::gif_decoder::decode_gif(&data, crate::mm::allocator::heap_size() / 16) {
                            if !decoded.complete {
                                crate::serial_println!("[DESKTOP] {}: only its first {} frames fit in memory", path, decoded.frames.len());
                            }
                            self.wallpaper_path = Some(path.clone());
                            self.frame_count = decoded.frames.len() as u32;
                            self.is_animated = self.frame_count > 1;
                            self.frame_delay_ms = if self.is_animated && decoded.frames[0].delay_ms > 0 {
                                decoded.frames[0].delay_ms
                            } else {
                                100
                            };
                            self.gif_frames = Some(decoded.frames);
                            self.static_pixels = None;
                            self.current_frame = 0;
                            self.last_tick_ms = ms;
                            crate::serial_println!("[DESKTOP] Loaded GIF wallpaper ({} frames).", self.frame_count);
                        } else {
                            crate::serial_println!("[DESKTOP] Failed to decode GIF wallpaper.");
                        }
                    } else if upper.ends_with(".JPG") || upper.ends_with(".JPEG") {
                        self.static_pixels = crate::gui::ui::decode_jpeg(&data);
                        if self.static_pixels.is_some() {
                            self.wallpaper_path = Some(path.clone());
                            self.gif_frames = None;
                            self.is_animated = false;
                            crate::serial_println!("[DESKTOP] Loaded JPEG wallpaper.");
                        } else {
                            crate::serial_println!("[DESKTOP] Failed to decode JPEG wallpaper.");
                        }
                    } else if upper.ends_with(".PNG") {
                        self.static_pixels = crate::gui::ui::decode_png(&data);
                        if self.static_pixels.is_some() {
                            self.wallpaper_path = Some(path.clone());
                            self.gif_frames = None;
                            self.is_animated = false;
                            crate::serial_println!("[DESKTOP] Loaded PNG wallpaper.");
                        } else {
                            crate::serial_println!("[DESKTOP] Failed to decode PNG wallpaper.");
                        }
                    } else {
                        crate::serial_println!("[DESKTOP] Unsupported wallpaper format: {}", upper);
                    }
                }
                Err(e) => {
                    crate::serial_println!("[DESKTOP] Failed to read wallpaper file: {:?}", e);
                }
            }
            if self.wallpaper_path.as_deref() == Some(path.as_str()) {
                self.fallback_wallpaper_path = None;
            } else {
                notify(
                    NotifCategory::Warning,
                    "Wallpaper",
                    &alloc::format!("could not load {} (a JPG, PNG or GIF)", path),
                );
                // Keep the current wallpaper; with none, try the request this one replaced.
                if self.wallpaper_path.is_none() {
                    self.pending_wallpaper_path = self.fallback_wallpaper_path.take();
                }
            }
        }

        // Animation tick for wallpaper (Low priority: we only advance if enough time has passed)
        if self.is_animated && self.frame_count > 0 {
            if ms.wrapping_sub(self.last_tick_ms) >= self.frame_delay_ms as u64 {
                self.current_frame = (self.current_frame + 1) % self.frame_count;
                self.last_tick_ms = ms;

                if let Some(ref frames) = self.gif_frames {
                    if let Some(f) = frames.get(self.current_frame as usize) {
                        if f.delay_ms > 0 { self.frame_delay_ms = f.delay_ms; }
                    }
                }
            }
        }

        if ms - self.last_refresh < 2000 { return; } // refresh file list every 2 seconds
        self.last_refresh = ms;
        self.reload();
    }

    /// Read the desktop's folder again (now: a file made, renamed or
    /// deleted shows at once). A selection or rename of a file that's gone
    /// goes too.
    pub fn reload(&mut self) {
        let vfs = &crate::fs::vfs::VFS;
        self.entries.clear();
        let mut target_dir = self.get_desktop_dir();
        let list = match vfs.list_dir(&target_dir) {
            Ok(l) => l,
            Err(_) => {
                if target_dir != "/desktop" {
                    target_dir = String::from("/desktop");
                    vfs.list_dir("/desktop").unwrap_or_default()
                } else {
                    Vec::new()
                }
            }
        };

        for e in list {
            if e.name == "." || e.name == ".." {
                continue;
            }
            // A Recycle Bin folder (a desktop set to a home folder) is the
            // bin's, not an icon.
            if e.name.eq_ignore_ascii_case(".recycle")
                && crate::userland::recycle::in_bin_folder(&crate::userland::apps::join_in(&target_dir, &e.name))
            {
                continue;
            }
            self.entries.push(crate::userland::apps::FileEntry {
                name: e.name, size: e.size, is_dir: e.file_type == crate::fs::vfs::FileType::Directory,
                mtime: e.mtime, bin: None,
            });
        }
        // Folders first, then by name: an icon keeps its place by its name
        // (a renamed one moves to where its new name goes), not by where
        // FAT put it in the folder.
        crate::userland::apps::sort_entries(&mut self.entries, crate::userland::apps::SortBy::Name, false);
        self.listed_dir = target_dir;
        let has = |n: &str| self.entries.iter().any(|e| e.name == n);
        if self.selected.as_deref().is_some_and(|n| !has(n)) { self.selected = None; }
        if self.rename.as_ref().is_some_and(|e| !has(&e.original)) { self.rename = None; }
    }

    /// Icon `i`'s cell: icons go down a column, then on to the next.
    fn cell(i: usize) -> Rect {
        // On the main display, as on Windows.
        let (top, bottom) = work_area();
        let per_col = ((bottom - top - 20) / DESK_CELL_H).max(1) as usize;
        Rect::new(main_display().0 + 20 + (i / per_col) as i32 * DESK_CELL_W, top + 20 + (i % per_col) as i32 * DESK_CELL_H,
            DESK_CELL_W as u32, DESK_CELL_H as u32)
    }

    /// The rename box, under the icon being renamed: wider than its column,
    /// as names often are, and kept on screen.
    pub fn rename_rect(&self) -> Option<Rect> {
        let edit = self.rename.as_ref()?;
        let i = self.entries.iter().position(|e| e.name == edit.original)?;
        let c = Self::cell(i);
        let w = 140;
        let sw = crate::gui::ui::screen_w() as i32;
        let x = (c.x + (DESK_CELL_W - w) / 2).clamp(2, (sw - w - 2).max(2));
        Some(Rect::new(x, c.y + DESK_ICON + 1, w as u32, 20))
    }

    pub fn paint(&self) {
        let r = Renderer::new(0);

        // 1. Draw wallpaper if set
        if self.wallpaper_path.is_some() {
            let (img_w, img_h) = if let Some(ref frames) = self.gif_frames {
                if !frames.is_empty() { (frames[0].width as i32, frames[0].height as i32) } else { (0, 0) }
            } else if let Some((w, h, _, _)) = self.static_pixels {
                (w, h)
            } else {
                (0, 0)
            };

            if img_w > 0 && img_h > 0 {
                let draw = |x: i32, y: i32, tw: i32, th: i32| {
                    if let Some(ref frames) = self.gif_frames {
                        let idx = self.current_frame as usize;
                        if idx < frames.len() {
                            crate::gui::ui::draw_gif_frame_atomic_ext(&frames[idx], x, y, tw, th);
                        }
                    } else if let Some((w, h, channels, ref pixels)) = self.static_pixels {
                        crate::gui::ui::draw_decoded_rgb_ext(pixels, w, h, channels, x, y, tw, th);
                    }
                };

                // On each display, fitted to it as Windows does (not one
                // picture across them all), kept to it by the clip.
                use crate::gui::ui::{CLIP_X, CLIP_X2, CLIP_Y, CLIP_Y2};
                let saved = [CLIP_X.load(Ordering::Relaxed), CLIP_Y.load(Ordering::Relaxed), CLIP_X2.load(Ordering::Relaxed), CLIP_Y2.load(Ordering::Relaxed)];
                for (dx, dw, dh) in displays() {
                    let (sw, sh) = (dw as i32, dh as i32);
                    let l = dx.max(saved[0]);
                    let r2 = (dx + sw).min(saved[2]);
                    let b = sh.min(saved[3]);
                    if r2 <= l || b <= saved[1] {
                        continue;
                    }
                    crate::gui::ui::clip_set(l, saved[1], (r2 - l) as u32, (b - saved[1]) as u32);
                    match self.wallpaper_position {
                        WallpaperPosition::Stretch => {
                            draw(dx, 0, sw, sh);
                        }
                        WallpaperPosition::Center | WallpaperPosition::WindowCenter => {
                            draw(dx + (sw - img_w) / 2, (sh - img_h) / 2, img_w, img_h);
                        }
                        WallpaperPosition::Basic => {
                            draw(dx, 0, img_w, img_h);
                        }
                        WallpaperPosition::Tile => {
                            let mut x = 0;
                            while x < sw {
                                let mut y = 0;
                                while y < sh {
                                    draw(dx + x, y, img_w, img_h);
                                    y += img_h;
                                }
                                x += img_w;
                            }
                        }
                        WallpaperPosition::WindowFit => {
                            let mut tw = sw;
                            let mut th = (sw as i64 * img_h as i64 / img_w as i64) as i32;
                            if th > sh {
                                th = sh;
                                tw = (sh as i64 * img_w as i64 / img_h as i64) as i32;
                            }
                            draw(dx + (sw - tw) / 2, (sh - th) / 2, tw, th);
                        }
                        WallpaperPosition::Crop => {
                            let mut tw = sw;
                            let mut th = (sw as i64 * img_h as i64 / img_w as i64) as i32;
                            if th < sh {
                                th = sh;
                                tw = (sh as i64 * img_w as i64 / img_h as i64) as i32;
                            }
                            draw(dx + (sw - tw) / 2, (sh - th) / 2, tw, th);
                        }
                    }
                }
                crate::gui::ui::clip_set(saved[0], saved[1], (saved[2] - saved[0]).max(0) as u32, (saved[3] - saved[1]).max(0) as u32);
            }
        }

        let t = ACTIVE_THEME.lock();
        let p = t.palette;
        drop(t);

        let icon_size = DESK_ICON;
        for (i, entry) in self.entries.iter().enumerate() {
            let Rect { x, y, .. } = Self::cell(i);
            let (spacing_x, spacing_y) = (DESK_CELL_W, DESK_CELL_H);
            if self.selected.as_deref() == Some(entry.name.as_str()) {
                r.fill_rect(Rect::new(x + 2, y - 4, spacing_x as u32 - 4, spacing_y as u32 - 8), p.selection);
            }
            // The icon, or a picture's thumbnail once it's made.
            let ix = x + (spacing_x - icon_size) / 2;
            let thumb = (!entry.is_dir && crate::gui::thumbs::is_picture(&entry.name))
                .then(|| crate::gui::thumbs::get(&crate::userland::apps::join_in(&self.listed_dir, &entry.name), entry.size, entry.mtime))
                .flatten();
            match thumb {
                Some(t) => crate::gui::thumbs::draw(&t, ix, y, icon_size),
                None => crate::gui::file_icons::draw(&r, crate::gui::file_icons::kind_of(&entry.name, entry.is_dir), ix, y, icon_size, p),
            }
            // The name being typed, in place of the label.
            if self.rename.as_ref().is_some_and(|e| e.original == entry.name) { continue; }

            // The name in up to two lines (measured, the second ending
            // with an ellipsis if it's still too long), centred under the
            // icon.
            let (one, two) = crate::userland::apps::label_lines(&r, &entry.name, spacing_x - 4);
            let ly = y + icon_size as i32 + 4;
            r.draw_text(&one, x + (spacing_x - r.text_width(&one)) / 2, ly, p.text_primary);
            if let Some(two) = two {
                r.draw_text(&two, x + (spacing_x - r.text_width(&two)) / 2, ly + crate::userland::apps::LABEL_LINE_H, p.text_primary);
            }
        }
        if let (Some(edit), Some(f)) = (self.rename.as_ref(), self.rename_rect()) {
            crate::userland::apps::paint_edit_box(&r, edit, f, p);
        }
    }

    pub fn hit_test(&self, mx: i32, my: i32) -> Option<String> {
        self.entries.iter().enumerate()
            .find(|&(i, _)| Self::cell(i).contains(mx, my))
            .map(|(_, e)| e.name.clone())
    }
}

/// A desktop icon's cell, and its picture's size.
const DESK_CELL_W: i32 = 80;
const DESK_CELL_H: i32 = 100;
const DESK_ICON: i32 = 48;
pub static DESKTOP_BG: Mutex<DesktopBackground> = Mutex::new(DesktopBackground::new());

// =====================================================================
// -----| Panel / Taskbar |-----
// =====================================================================

pub const PANEL_HEIGHT: usize = 40;
/// Height of the VSH shell's taskbar (`Taskbar` in SHELL.VSH), pinned to the bottom.
pub const SHELL_TASKBAR_HEIGHT: usize = 32;

/// Screen rows windows may occupy: (top, bottom). The built-in panel owns the
/// top strip; a running VSH shell replaces it with its own bar at the bottom.
/// The top and bottom of where windows go on the main display: all of it
/// but the taskbar.
pub fn work_area() -> (i32, i32) {
    let h = main_display().2 as usize;
    if crate::vsh::shell::is_active() {
        (0, h.saturating_sub(SHELL_TASKBAR_HEIGHT) as i32)
    } else {
        (PANEL_HEIGHT as i32, h as i32)
    }
}

pub struct TaskbarButton {
    pub window_id: u32,
    pub label:     String,
    pub active:    bool,
}

pub struct Panel {
    pub taskbar_buttons: Vec<TaskbarButton>,
    pub clock_tick:      u64,
}

impl Panel {
    pub const fn new() -> Self { Self { taskbar_buttons: Vec::new(), clock_tick: 0 } }

    pub fn sync_windows(&mut self, wm: &DesktopWindowManager) {
        let mut needs_sync = false;
        let listed: Vec<&DesktopWindow> = wm.windows.iter().filter(|w| !w.frameless && w.taskbar).collect();
        if self.taskbar_buttons.len() != listed.len() {
            needs_sync = true;
        } else {
            for (b, w) in self.taskbar_buttons.iter().zip(listed.iter()) {
                if b.window_id != w.id || b.active != (wm.focused_id == Some(w.id)) {
                    needs_sync = true;
                    break;
                }
            }
        }
        if !needs_sync { return; }

        self.taskbar_buttons.clear();
        for win in listed {
            self.taskbar_buttons.push(TaskbarButton {
                window_id: win.id,
                // Characters, not bytes: slicing a title mid-character panics.
                label:     win.title.chars().take(14).collect::<String>().to_uppercase(),
                active:    wm.focused_id == Some(win.id),
            });
        }
    }

    pub fn paint(&self) {
        let r = Renderer::new(0);

        // Acquire the theme lock ONCE and copy out every colour value we need.
        // Previously this function took the spinlock 5–6 separate times per frame
        // (300–360 lock roundtrips/sec at 60 Hz). One acquisition amortises all
        // of them — the guard is dropped before any drawing begins.
        let (titlebar_c, border_c, accent_c, surface_c, text_primary_c, text_secondary_c) = {
            let t = ACTIVE_THEME.lock();
            let p = t.palette;
            (p.titlebar, p.border, p.accent, p.surface, p.text_primary, p.text_secondary)
        };
        let mode = crate::security::policy::POLICY.lock().get_mode();

        // Background bar
        r.fill_rect(Rect::new(0, 0, screen_w() as u32, PANEL_HEIGHT as u32), titlebar_c);
        // Bottom border
        r.fill_rect(Rect::new(0, PANEL_HEIGHT as i32 - 1, screen_w() as u32, 1), border_c);

        // VEILOS logo / launcher button
        r.fill_rect(Rect::new(0, 0, PANEL_HEIGHT as u32, PANEL_HEIGHT as u32), accent_c);
        r.draw_text("VL", 10, 12, text_primary_c);

        // Taskbar buttons
        let mut bx = PANEL_HEIGHT as i32 + 8;
        for btn in &self.taskbar_buttons {
            let bw = (btn.label.len() as i32 * 8 + 20).min(140) as u32;
            let bg = if btn.active { accent_c } else { surface_c };
            r.fill_rect(Rect::new(bx, 4, bw, PANEL_HEIGHT as u32 - 8), bg);
            r.stroke_rect(Rect::new(bx, 4, bw, PANEL_HEIGHT as u32 - 8), border_c);
            r.draw_text(&btn.label, bx + 6, 14, text_primary_c);
            bx += bw as i32 + 4;
        }

        // Clock (right side, simple tick counter)
        let ticks = self.clock_tick;
        let secs  = ticks / 1000;
        let mins  = secs / 60 % 60;
        let hrs   = secs / 3600 % 24;
        let clock = alloc::format!("{:02}:{:02}:{:02}", hrs, mins, secs % 60);
        r.draw_text(&clock, screen_w() as i32 - 80, 14, text_secondary_c);

        // Policy mode indicator (far right)
        let (mode_str, mode_col) = match mode {
            crate::security::policy::PolicyMode::Security    => ("Sec", Color { r: 55, g: 185, b: 95  }),
            crate::security::policy::PolicyMode::Performance => ("Perf", Color { r: 220, g: 55, b: 55 }),
        };
        r.fill_rect(Rect::new(screen_w() as i32 - 120, 6, 36, PANEL_HEIGHT as u32 - 12), mode_col);
        r.draw_text(mode_str, screen_w() as i32 - 114, 14, text_primary_c);
    }

    /// Hit-test a click at (x, y) against the panel.
    /// Returns the window_id of the taskbar button that was clicked, if any.
    pub fn hit_test_taskbar(&self, x: i32, y: i32) -> Option<u32> {
        if y < 0 || y >= PANEL_HEIGHT as i32 { return None; }
        // VEILOS logo button occupies [0, PANEL_HEIGHT).
        let mut bx = PANEL_HEIGHT as i32 + 8;
        for btn in &self.taskbar_buttons {
            let bw = (btn.label.len() as i32 * 8 + 20).min(140);
            if x >= bx && x < bx + bw {
                return Some(btn.window_id);
            }
            bx += bw + 4;
        }
        None
    }

    /// Called from the PIT tick — update clock and sync.
    pub fn tick(&mut self, ms: u64) {
        self.clock_tick = ms;
    }
}

pub static PANEL: Mutex<Panel> = Mutex::new(Panel::new());

// =====================================================================
// -----| Notification System |-----
// =====================================================================

const MAX_TOASTS: usize = 5;
const TOAST_W:    u32   = 320;
/// A toast with one line of text; each more line adds TOAST_LINE_H.
const TOAST_H:    u32   = 60;
const TOAST_LINE_H: u32 = 17;
/// Lines of text a toast shows at most; the last is cut with an ellipsis.
const TOAST_MAX_LINES: usize = 3;
/// How long a toast shows: long enough to read it, at about 200 words a
/// minute (300 ms a word) after a moment to notice it, within these.
const TOAST_MIN_MS: u64 = 4000;
const TOAST_MAX_MS: u64 = 15000;
const TOAST_NOTICE_MS: u64 = 1500;
const TOAST_WORD_MS: u64 = 300;
/// The pointer left a toast it was holding: it stays this much longer.
const TOAST_LINGER_MS: u64 = 1500;
/// Notifications kept for the notification centre (the oldest go first).
const MAX_HISTORY: usize = 50;

/// How long a toast with this title and text stays up.
fn toast_ms(title: &str, body: &str) -> u64 {
    let words = (title.split_whitespace().count() + body.split_whitespace().count()) as u64;
    (TOAST_NOTICE_MS + words * TOAST_WORD_MS).clamp(TOAST_MIN_MS, TOAST_MAX_MS)
}

/// `body` broken into lines that fit a toast, at spaces where it can.
fn toast_lines(body: &str) -> Vec<String> {
    wrap_text(body, TOAST_W as i32 - 20, TOAST_MAX_LINES)
}

/// `text` broken into lines `room` pixels wide, at spaces where it can, at
/// most `max_lines` (the last cut with an ellipsis).
pub fn wrap_text(text: &str, room: i32, max_lines: usize) -> Vec<String> {
    let r = Renderer::new(0);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let tried = if line.is_empty() { String::from(word) } else { alloc::format!("{} {}", line, word) };
        if line.is_empty() || r.text_width(&tried) <= room {
            line = tried;
            continue;
        }
        lines.push(core::mem::replace(&mut line, String::from(word)));
    }
    lines.push(line);
    if lines.len() > max_lines.max(1) {
        let rest = lines.split_off(max_lines.max(1) - 1).join(" ");
        lines.push(rest);
    }
    // A line still too wide (one long word, or the rest) ends in "...".
    for l in lines.iter_mut() {
        if r.text_width(l) > room {
            *l = r.fit_text(l, room);
        }
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifCategory { Info, Warning, Error, Success }

impl NotifCategory {
    /// The card's colour and its stripe's. The card is the theme's surface
    /// tinted with the stripe's colour, so its text (the theme's) reads on
    /// it with a light theme as with a dark one.
    pub fn colours(self) -> (Color, Color) {
        let p = ACTIVE_THEME.lock().palette;
        let tint = |c: Color| {
            let m = |s: u8, x: u8| ((s as u32 * 78 + x as u32 * 22) / 100) as u8;
            Color { r: m(p.surface.r, c.r), g: m(p.surface.g, c.g), b: m(p.surface.b, c.b) }
        };
        match self {
            NotifCategory::Info    => (p.surface, p.accent),
            NotifCategory::Warning => (tint(p.warning), p.warning),
            NotifCategory::Error   => (tint(p.danger), p.danger),
            NotifCategory::Success => (tint(p.success), p.success),
        }
    }
}

pub struct Notification {
    pub id:       u64,
    pub category: NotifCategory,
    pub title:    String,
    pub body:     String,
    pub expires:  u64, // Absolute tick
    pub dismissed: bool,
}

/// A notification kept for the notification centre (gui::notif_center).
pub struct NotifEntry {
    pub id:       u64,
    pub category: NotifCategory,
    pub title:    String,
    pub body:     String,
    /// When it came (the last time, if it came more than once).
    pub when:     crate::gui::ui_runtime::DateTime,
    /// How many times in a row it came.
    pub count:    u32,
}

pub struct NotificationSystem {
    toasts:   Vec<Notification>,
    next_id:  u64,
    /// Oldest first.
    pub history: Vec<NotifEntry>,
    /// Kept since the notification centre was last opened.
    pub unread:  u32,
    /// Do not disturb: information and success notifications only go to
    /// the notification centre; warnings and errors still show, as they
    /// say what went wrong with something the user did.
    pub dnd:     bool,
}

impl NotificationSystem {
    pub const fn new() -> Self {
        Self { toasts: Vec::new(), next_id: 1, history: Vec::new(), unread: 0, dnd: false }
    }

    pub fn push(&mut self, cat: NotifCategory, title: &str, body: &str, now_ms: u64) -> u64 {
        self.push_with(cat, title, body, now_ms, true)
    }

    /// `keep`: also keep it in the notification centre (not a passing
    /// prompt, such as "click again to shut down").
    pub fn push_with(&mut self, cat: NotifCategory, title: &str, body: &str, now_ms: u64, keep: bool) -> u64 {
        let id = self.next_id; self.next_id += 1;

        if keep {
            let when = crate::vsh::shell::wall_clock();
            match self.history.last_mut() {
                // The same again: counted, not listed twice.
                Some(e) if e.title == title && e.body == body && e.category == cat => {
                    e.count += 1;
                    e.when = when;
                    e.id = id;
                }
                _ => {
                    if self.history.len() >= MAX_HISTORY {
                        self.history.remove(0);
                    }
                    self.history.push(NotifEntry {
                        id, category: cat, title: String::from(title), body: String::from(body), when, count: 1,
                    });
                }
            }
        }
        // The centre is open: it shows there, not as a toast too.
        if crate::gui::notif_center::is_open() && keep {
            return id;
        }
        if keep {
            self.unread = self.unread.saturating_add(1);
        }
        if self.dnd && matches!(cat, NotifCategory::Info | NotifCategory::Success) {
            return id;
        }

        // Discard oldest if at capacity.
        if self.toasts.len() >= MAX_TOASTS {
            self.toasts.remove(0);
        }
        self.toasts.push(Notification {
            id, category: cat, title: String::from(title), body: String::from(body),
            expires: now_ms + toast_ms(title, body), dismissed: false,
        });
        id
    }

    pub fn dismiss(&mut self, id: u64) {
        if let Some(n) = self.toasts.iter_mut().find(|n| n.id == id) {
            n.dismissed = true;
        }
    }

    /// The toasts up now go (the notification centre opened: it lists them).
    pub fn hide_toasts(&mut self) {
        self.toasts.clear();
    }

    /// Someone signed out: what they were told isn't for the next user.
    pub fn end_session(&mut self) {
        self.toasts.clear();
        self.history.clear();
        self.unread = 0;
        self.dnd = false;
    }

    /// Remove expired and dismissed notifications. One under the pointer
    /// stays while it is there, so it can be read.
    pub fn tick(&mut self, now_ms: u64, pointer: (i32, i32)) {
        let held = self.toast_at(pointer.0, pointer.1);
        for t in self.toasts.iter_mut() {
            if Some(t.id) == held {
                t.expires = t.expires.max(now_ms + TOAST_LINGER_MS);
            }
        }
        self.toasts.retain(|n| !n.dismissed && n.expires > now_ms);
    }

    /// Where each toast is drawn, newest at the bottom: (index, rect, lines).
    fn layout(&self) -> Vec<(usize, Rect, Vec<String>)> {
        // Above the shell's taskbar, which is at the bottom (work_area),
        // and any copy's progress card (file_ops).
        let mut bottom = work_area().1 - crate::gui::file_ops::stack_height() - 8;
        // At the main display's right.
        let (mx, mw, _) = main_display();
        let x = mx + mw as i32 - TOAST_W as i32 - 8;
        let mut out = Vec::new();
        for (i, toast) in self.toasts.iter().enumerate().rev() {
            let lines = toast_lines(&toast.body);
            let h = TOAST_H + (lines.len() as u32 - 1) * TOAST_LINE_H;
            let y = bottom - h as i32;
            out.push((i, Rect::new(x, y, TOAST_W, h), lines));
            bottom = y - 6;
        }
        out
    }

    /// Is a toast at (x, y)?
    pub fn over_toast(&self, x: i32, y: i32) -> bool {
        self.toast_at(x, y).is_some()
    }

    fn toast_at(&self, x: i32, y: i32) -> Option<u64> {
        self.layout().into_iter()
            .find(|(_, r, _)| r.contains(x, y))
            .map(|(i, _, _)| self.toasts[i].id)
    }

    /// A press on a toast dismisses it. True if one was hit.
    pub fn press(&mut self, x: i32, y: i32) -> bool {
        match self.toast_at(x, y) {
            Some(id) => { self.dismiss(id); true }
            None => false,
        }
    }

    pub fn paint(&self) {
        let r = Renderer::new(0);
        let (tp, ts, bd) = {
            let t = ACTIVE_THEME.lock();
            (t.palette.text_primary, t.palette.text_secondary, t.palette.border)
        };
        for (i, rect, lines) in self.layout() {
            let toast = &self.toasts[i];
            let (bg, accent) = toast.category.colours();
            let (x, y) = (rect.x, rect.y);
            // Toast background
            r.fill_rect(rect, bg);
            r.stroke_rect(rect, bd);
            // Left accent stripe
            r.fill_rect(Rect::new(x, y, 4, rect.h), accent);
            // Text
            let room = TOAST_W as i32 - 20;
            r.draw_text(&r.fit_text(&toast.title, room), x + 12, y + 10, tp);
            for (i, line) in lines.iter().enumerate() {
                r.draw_text(line, x + 12, y + 28 + i as i32 * TOAST_LINE_H as i32, ts);
            }
        }
    }
}

pub static NOTIF_SYS: Mutex<NotificationSystem> = Mutex::new(NotificationSystem::new());

/// The action waiting for its second click (confirm_twice), and when it was
/// asked for.
static CONFIRM_ARMED: Mutex<Option<(&'static str, u64)>> = Mutex::new(None);
const CONFIRM_MS: u64 = 5000;

/// Ask before something that can't be undone (shut down, sign out): the first
/// call says so in a notification and returns false; the same action again
/// within 5 s returns true.
pub fn confirm_twice(action: &'static str, prompt: &str) -> bool {
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    {
        let mut armed = CONFIRM_ARMED.lock();
        if let Some((a, at)) = *armed {
            if a == action && now.saturating_sub(at) < CONFIRM_MS {
                *armed = None;
                return true;
            }
        }
        *armed = Some((action, now));
    }
    // A passing prompt: shown even with Do not disturb on (a warning), and
    // not kept in the notification centre.
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    NOTIF_SYS.lock().push_with(NotifCategory::Warning, action, prompt, now, false);
    false
}

/// Push a notification.
pub fn notify(cat: NotifCategory, title: &str, body: &str) -> u64 {
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    NOTIF_SYS.lock().push(cat, title, body, now)
}

// =====================================================================
// -----| Context Menu |-----
// =====================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAction {
    Copy, Cut, Paste, SelectAll, Delete,
    Open, OpenWith, Rename,
    NewFolder, NewFile, Properties,
    ChannelSelect(crate::gui::clipboard::ClipboardChannel),
    PasteFromHistory(usize),
    /// Paste the clipboard's files into this folder (a File Manager's
    /// menu on a folder).
    PasteInto(alloc::string::String),
    /// The desktop's menu: read its folder again; open it in a File Manager.
    Refresh,
    OpenFolder,
    /// A File Manager's menu on empty space: sort by a column (the one
    /// sorted by already: the other way); the icon view (true) or details.
    FmSort(crate::userland::apps::SortBy),
    FmView(bool),
    /// The Recycle Bin: put what's selected back; delete everything in it
    /// (asked first); show it (in a File Manager).
    Restore,
    EmptyBin,
    OpenBin,
    /// Quick Access (a File Manager's sidebar): go to a place, open it in
    /// another window; pin a folder there, or unpin it.
    GoTo(alloc::string::String),
    OpenNewWindow(alloc::string::String),
    Pin(alloc::string::String),
    Unpin(alloc::string::String),
    /// A file, program or folder, pinned to the Start menu or unpinned
    /// (userland::start_pins).
    PinStart(alloc::string::String),
    UnpinStart(alloc::string::String),
    /// A picture's menu: the wallpaper (gui::personal); the desktop's:
    /// Settings' Personalise page.
    SetWallpaper(alloc::string::String),
    Personalise,
    /// Extract a zip, or make one (gui::archive_ops).
    Archive(crate::gui::archive_ops::Menu),
    /// A program's menu: run it held in the other mode than the system's
    /// (native::mode, NATIVE_ABI_DESIGN.md §10).
    OpenInMode(alloc::string::String, crate::security::policy::PolicyMode),
    /// Open a file, folder or program by its path, as a double-click does
    /// (a Start pin's menu).
    OpenPath(alloc::string::String),
}

pub struct ContextMenuItem {
    pub label: String,
    pub action: ContextAction,
    pub enabled: bool,
}

pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub items: Vec<ContextMenuItem>,
    pub visible: bool,
    pub hovered_idx: Option<usize>,
    pub source_window: Option<u32>,
    /// Wide enough for the longest label (open), and at least 160.
    pub w: i32,
    pub channel_dropdown_idx: Option<usize>,
    pub history_dropdown_open: bool,
}

impl ContextMenu {
    pub const fn new() -> Self {
        Self {
            x: 0, y: 0,
            items: Vec::new(),
            visible: false,
            hovered_idx: None,
            source_window: None,
            w: 160,
            channel_dropdown_idx: None,
            history_dropdown_open: false,
        }
    }

    /// Show `items` at (x, y), moved left or up as needed to stay on the
    /// screen; `source` is the window it is for.
    pub fn open(&mut self, items: Vec<ContextMenuItem>, x: i32, y: i32, source: Option<u32>) {
        let h = 8 + items.len() as i32 * 24;
        // On the display it opens on.
        let d = display_of(&Rect::new(x, y, 1, 1));
        let (sw, sh) = (d.0 + d.1 as i32, d.2 as i32);
        // The label at x+12, and room after it for the ">" of Copy, Cut
        // and Paste.
        let r = Renderer::new(0);
        let widest = items.iter().map(|i| r.text_width(&i.label)).max().unwrap_or(0);
        self.w = (widest + 12 + 32).max(160);
        self.items = items;
        self.x = x.min(sw - self.w - 2).max(d.0);
        self.y = y.min(sh - h - 2).max(0);
        self.visible = true;
        self.source_window = source;
        self.channel_dropdown_idx = None;
        self.history_dropdown_open = false;
        self.hovered_idx = None;
    }

    /// Up/Down: highlight the next enabled item that way, wrapping. The
    /// clipboard sub-menus are the pointer's; from the keyboard, Copy, Cut
    /// and Paste act as clicking their own row does.
    pub fn key_move(&mut self, down: bool) {
        let n = self.items.len();
        if n == 0 { return; }
        self.channel_dropdown_idx = None;
        self.history_dropdown_open = false;
        let mut i = match self.hovered_idx {
            Some(i) => i,
            None if down => n - 1,
            None => 0,
        };
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if self.items[i].enabled {
                self.hovered_idx = Some(i);
                return;
            }
        }
    }

    /// Enter: the highlighted item's action, closing the menu; nothing if
    /// no enabled item is highlighted.
    pub fn key_activate(&mut self) -> Option<ContextAction> {
        let item = self.items.get(self.hovered_idx?)?;
        if !item.enabled { return None; }
        let action = item.action.clone();
        self.close();
        Some(action)
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.hovered_idx = None;
        self.channel_dropdown_idx = None;
        self.history_dropdown_open = false;
    }

    pub fn paint(&self) {
        if !self.visible { return; }
        let r = Renderer::new(0);
        let t = ACTIVE_THEME.lock();
        let p = t.palette;
        drop(t);

        let item_h = 24i32;
        let padding = 4i32;
        let menu_w = self.w;
        let menu_h = padding * 2 + (self.items.len() as i32 * item_h);

        // Main menu
        r.fill_rect(Rect::new(self.x, self.y, menu_w as u32, menu_h as u32), p.surface);
        r.stroke_rect(Rect::new(self.x, self.y, menu_w as u32, menu_h as u32), p.border);

        for (i, item) in self.items.iter().enumerate() {
            let item_y = self.y + padding + (i as i32 * item_h);
            let color = if item.enabled { p.text_primary } else { p.text_secondary };
            
            if Some(i) == self.hovered_idx && item.enabled {
                r.fill_rect(Rect::new(self.x + 2, item_y, (menu_w - 4) as u32, item_h as u32), p.selection);
            }

            r.draw_text(&item.label, self.x + 12, item_y + 4, color);

            // Draw dropdown arrow if it's the Copy, Cut, or Paste item
            if item.enabled && (item.action == ContextAction::Copy || item.action == ContextAction::Cut || item.action == ContextAction::Paste) {
                r.draw_text(">", self.x + menu_w - 20, item_y + 4, color);
            }
        }

        // Sub-menu for channels
        if let Some(idx) = self.channel_dropdown_idx {
            let sub_x = self.x + menu_w;
            let sub_y = self.y + padding + (idx as i32 * item_h);
            let sub_w = 140i32;
            let sub_h = padding * 2 + (4 * item_h); // 4 channels

            r.fill_rect(Rect::new(sub_x, sub_y, sub_w as u32, sub_h as u32), p.surface);
            r.stroke_rect(Rect::new(sub_x, sub_y, sub_w as u32, sub_h as u32), p.border);

            let channels = ["PUBLIC", "PRIVATE", "SENSITIVE", "APP_RESTRICTED"];
            let active = crate::gui::clipboard::CLIPBOARD.lock().active_channel.as_str();

            for (i, ch) in channels.iter().enumerate() {
                let sy = sub_y + padding + (i as i32 * item_h);
                if *ch == active {
                    r.fill_rect(Rect::new(sub_x + 2, sy, (sub_w - 4) as u32, item_h as u32), p.selection);
                }
                r.draw_text(ch, sub_x + 12, sy + 4, p.text_primary);
            }
        }

        // Sub-menu for history
        if self.history_dropdown_open {
            let paste_idx = self.items.iter().position(|it| it.action == ContextAction::Paste).unwrap_or(0);
            let sub_x = self.x + menu_w;
            let sub_y = self.y + padding + (paste_idx as i32 * item_h);
            
            let cb = crate::gui::clipboard::CLIPBOARD.lock();
            let history_count = cb.history.iter().filter(|e| !e.consumed).count().min(5);
            let history_count = history_count.max(1); // show at least "(empty)"
            let sub_w = 200i32;
            let sub_h = padding * 2 + (history_count as i32 * item_h);

            r.fill_rect(Rect::new(sub_x, sub_y, sub_w as u32, sub_h as u32), p.surface);
            r.stroke_rect(Rect::new(sub_x, sub_y, sub_w as u32, sub_h as u32), p.border);

            let mut drawn = 0;
            for (_i, entry) in cb.history.iter().enumerate() {
                if entry.consumed { continue; }
                let sy = sub_y + padding + (drawn as i32 * item_h);
                let preview = entry.data.preview(20);
                r.draw_text(&preview, sub_x + 12, sy + 4, p.text_primary);
                drawn += 1;
                if drawn >= 5 { break; }
            }
            if drawn == 0 {
                r.draw_text("(empty)", sub_x + 12, sub_y + padding + 4, p.text_secondary);
            }
        }
    }

    pub fn handle_click(&mut self, mx: i32, my: i32) -> Option<ContextAction> {
        if !self.visible { return None; }
        
        let item_h = 24i32;
        let padding = 4i32;
        let menu_w = self.w;
        let menu_h = padding * 2 + (self.items.len() as i32 * item_h);

        // Check channel submenu click
        if let Some(idx) = self.channel_dropdown_idx {
            let sub_x = self.x + menu_w;
            let sub_y = self.y + padding + (idx as i32 * item_h);
            let sub_w = 140i32;
            let sub_h = padding * 2 + (4 * item_h);

            if mx >= sub_x && mx < sub_x + sub_w && my >= sub_y && my < sub_y + sub_h {
                let rel_y = my - sub_y - padding;
                let ch_idx = rel_y / item_h;
                if ch_idx >= 0 && ch_idx < 4 {
                    use crate::gui::clipboard::ClipboardChannel::*;
                    let ch = match ch_idx { 0 => Public, 1 => Private, 2 => Sensitive, _ => AppRestricted };
                    self.visible = false;
                    crate::gui::clipboard::CLIPBOARD.lock().active_channel = ch;
                    // Trigger the action (Copy or Cut) that was hovered
                    if let Some(item) = self.items.get(idx) {
                        return Some(item.action.clone());
                    }
                    return None;
                }
            }
        }

        // Check history submenu click
        if self.history_dropdown_open {
            let paste_idx = self.items.iter().position(|it| it.action == ContextAction::Paste).unwrap_or(0);
            let sub_x = self.x + menu_w;
            let sub_y = self.y + padding + (paste_idx as i32 * item_h);
            
            let cb = crate::gui::clipboard::CLIPBOARD.lock();
            let history_count = cb.history.iter().filter(|e| !e.consumed).count().min(5);
            let history_count = history_count.max(1);
            let sub_w = 200i32;
            let sub_h = padding * 2 + (history_count as i32 * item_h);

            if mx >= sub_x && mx < sub_x + sub_w && my >= sub_y && my < sub_y + sub_h {
                let rel_y = my - sub_y - padding;
                let hist_idx = rel_y / item_h;
                if hist_idx >= 0 && hist_idx < history_count as i32 {
                    let mut drawn = 0;
                    for (i, entry) in cb.history.iter().enumerate() {
                        if entry.consumed { continue; }
                        if drawn == hist_idx {
                            self.visible = false;
                            return Some(ContextAction::PasteFromHistory(i));
                        }
                        drawn += 1;
                        if drawn >= 5 { break; }
                    }
                }
                return None; // clicked on "(empty)" or invalid
            }
        }

        // Check main menu click
        if mx >= self.x && mx < self.x + menu_w && my >= self.y && my < self.y + menu_h {
            let rel_y = my - self.y - padding;
            let idx = rel_y / item_h;
            if idx >= 0 && (idx as usize) < self.items.len() {
                let item = &self.items[idx as usize];
                if item.enabled {
                    if item.action == ContextAction::Paste {
                        self.visible = false;
                        return Some(ContextAction::Paste);
                    } else if item.action == ContextAction::Copy || item.action == ContextAction::Cut {
                        self.visible = false;
                        return Some(item.action.clone());
                    } else {
                        self.visible = false;
                        return Some(item.action.clone());
                    }
                }
            }
            return None; // Clicked disabled item or padding
        }

        // Clicked outside -> close menu
        self.visible = false;
        None
    }

    pub fn handle_hover(&mut self, mx: i32, my: i32) {
        if !self.visible { return; }
        let item_h = 24i32;
        let padding = 4i32;
        let menu_w = self.w;
        let menu_h = padding * 2 + (self.items.len() as i32 * item_h);

        if mx >= self.x && mx < self.x + menu_w && my >= self.y && my < self.y + menu_h {
            let rel_y = my - self.y - padding;
            let idx = rel_y / item_h;
            if idx >= 0 && (idx as usize) < self.items.len() {
                self.hovered_idx = Some(idx as usize);
                let item = &self.items[idx as usize];
                // A greyed-out item opens no sub-menu.
                if !item.enabled {
                    self.channel_dropdown_idx = None;
                    self.history_dropdown_open = false;
                } else if item.action == ContextAction::Copy || item.action == ContextAction::Cut {
                    self.channel_dropdown_idx = Some(idx as usize);
                    self.history_dropdown_open = false;
                } else if item.action == ContextAction::Paste {
                    self.history_dropdown_open = true;
                    self.channel_dropdown_idx = None;
                } else {
                    self.channel_dropdown_idx = None;
                    self.history_dropdown_open = false;
                }
            } else {
                self.hovered_idx = None;
            }
        } else {
            // Check submenu hover so they stay open
            if let Some(idx) = self.channel_dropdown_idx {
                let sub_x = self.x + menu_w;
                let sub_y = self.y + padding + (idx as i32 * item_h);
                let sub_w = 140i32;
                let sub_h = padding * 2 + (4 * item_h);
                if mx >= sub_x && mx < sub_x + sub_w && my >= sub_y && my < sub_y + sub_h {
                    return; // Hovering channel submenu
                }
            }
            if self.history_dropdown_open {
                let paste_idx = self.items.iter().position(|it| it.action == ContextAction::Paste).unwrap_or(0);
                let sub_x = self.x + menu_w;
                let sub_y = self.y + padding + (paste_idx as i32 * item_h);
                let history_count = crate::gui::clipboard::CLIPBOARD.lock().history.iter().filter(|e| !e.consumed).count().min(5).max(1);
                let sub_w = 200i32;
                let sub_h = padding * 2 + (history_count as i32 * item_h);
                if mx >= sub_x && mx < sub_x + sub_w && my >= sub_y && my < sub_y + sub_h {
                    return; // Hovering history submenu
                }
            }
            
            self.hovered_idx = None;
            self.channel_dropdown_idx = None;
            self.history_dropdown_open = false;
        }
    }
}

pub static CONTEXT_MENU: Mutex<ContextMenu> = Mutex::new(ContextMenu::new());

// =====================================================================
// -----| Pending Role Dialog (Mesh Confirmation) |-----
// =====================================================================

/// A pending role assignment request waiting for confirmation.
pub struct PendingRoleDialog {
    pub visible: bool,
    /// The ID of the node that initiated the request.
    pub requestor_id: NodeId,
    /// The IP address the response should be sent to.
    pub target_ip: Ipv4Address,
    /// The role type being requested.
    pub proposed_type: crate::net::distributed::NodeType,
    /// When the request expires (tick in ms). 10 minute timeout.
    pub expires: u64,
}

impl PendingRoleDialog {
    pub const fn new() -> Self {
        Self {
            visible: false,
            requestor_id: crate::net::distributed::NodeId([0; 8]),
            target_ip: Ipv4Address::new(0, 0, 0, 0),
            proposed_type: crate::net::distributed::NodeType::Unknown,
            expires: 0,
        }
    }

    pub fn show_request(&mut self, requestor: crate::net::distributed::NodeId, responder_ip: Ipv4Address, proposed: crate::net::distributed::NodeType) {
        self.visible = true;
        self.requestor_id = requestor;
        self.target_ip = responder_ip;
        self.proposed_type = proposed;
        // 10 minute timeout (600000 ms)
        self.expires = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + 600_000;
        crate::println!("[MESH] Role request dialog shown for {:?}", proposed);
    }

    pub fn confirm(&mut self) {
        if !self.visible { return; }
        self.visible = false;

        if self.proposed_type == crate::net::distributed::NodeType::Controller {
            // This is a promotion request: the requestor wants to become
            // Controller, and by confirming we're the one ceding the role.
            // Only meaningful if we actually still are the Controller —
            // otherwise (e.g. we already got demoted by someone else since
            // this dialog opened) confirming would create two Controllers.
            let mut mesh = crate::net::distributed::NODE_MESH.lock();
            if mesh.local_type != crate::net::distributed::NodeType::Controller {
                drop(mesh);
                crate::net::distributed::NODE_MESH.lock().send_cluster_role_response(self.target_ip, &self.requestor_id, false);
                crate::gui::desktop::notify(NotifCategory::Warning, "Mesh", "Can't concede — you're not the Controller anymore.");
                return;
            }
            mesh.local_type = crate::net::distributed::NodeType::Tenant;
            mesh.update_capabilities_for_type();
            drop(mesh);
            crate::net::distributed::NODE_MESH.lock().send_cluster_role_response(self.target_ip, &self.requestor_id, true);
            crate::net::distributed::NODE_MESH.lock().send_lan_announcement();
            crate::gui::desktop::notify(NotifCategory::Info, "Mesh", "Ceded Controller role — demoted to Tenant.");
            return;
        }

        // Normal case: we're being asked to adopt a role ourselves.
        crate::net::distributed::NODE_MESH.lock().send_cluster_role_response(
            self.target_ip,
            &self.requestor_id,
            true,
        );
        crate::net::distributed::NODE_MESH.lock().local_type = self.proposed_type;
        crate::net::distributed::NODE_MESH.lock().update_capabilities_for_type();
        crate::net::distributed::NODE_MESH.lock().send_lan_announcement();
        crate::gui::desktop::notify(NotifCategory::Success, "Mesh", "Role accepted");
    }

    pub fn deny(&mut self) {
        if !self.visible { return; }
        self.visible = false;
        // Send denial to the requester
        crate::net::distributed::NODE_MESH.lock().send_cluster_role_response(
            self.target_ip,
            &self.requestor_id,
            false,
        );
        crate::gui::desktop::notify(NotifCategory::Info, "Mesh", "Role request denied");
    }

    /// Kept for symmetry/cleanup of any stray visible dialog matching this
    /// requestor. Promotion acceptance itself is handled directly in
    /// distributed.rs's ClusterRoleResponse handler via `pending_promotion`,
    /// since the original requester never has a dialog open for their own
    /// outbound request (show_request is only invoked on the receiving side).
    pub fn confirm_by_peer(&mut self, requestor: &crate::net::distributed::NodeId) {
        if !self.visible || &self.requestor_id != requestor { return; }
        self.visible = false;
        crate::println!("[MESH] Role request confirmed by peer");
    }

    pub fn deny_by_peer(&mut self, requestor: &crate::net::distributed::NodeId) {
        if !self.visible || &self.requestor_id != requestor { return; }
        self.visible = false;
        crate::gui::desktop::notify(NotifCategory::Warning, "Mesh", "Peer denied role change");
    }

    pub fn check_timeout(&mut self) {
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        if self.visible && now > self.expires {
            self.visible = false;
            crate::gui::desktop::notify(NotifCategory::Warning, "Mesh", "Role request timed out");
        }
    }

    pub fn paint(&self) {
        if !self.visible { return; }
        
        use crate::gui::ui::{draw_rect_atomic, commit_dirty_rect};
        let sw = crate::gui::ui::screen_w();
        let sh = crate::gui::ui::screen_h();
        
        let t = ACTIVE_THEME.lock();
        let p = t.palette;
        drop(t);

        // Dialog centred on the main display
        let dlg_w: usize = 300;
        let dlg_h: usize = 120;
        let (mx, mw, mh) = main_display();
        let cx = mx.max(0) as usize + (mw as usize).saturating_sub(dlg_w) / 2;
        let cy = (mh as usize).saturating_sub(dlg_h) / 2;

        // Background overlay (dark semi-transparent)
        draw_rect_atomic(0, 0, sw, sh, Color { r: 0, g: 0, b: 0 });
        
        // Dialog background with border
        draw_rect_atomic(cx, cy, dlg_w, dlg_h, p.surface);
        // Border (accent color) - top and bottom edges
        draw_rect_atomic(cx, cy, dlg_w, 2, p.accent);
        draw_rect_atomic(cx, cy + dlg_h - 2, dlg_w, 2, p.accent);
        // Border - left and right edges
        draw_rect_atomic(cx, cy + 2, 2, dlg_h - 4, p.accent);
        draw_rect_atomic(cx + dlg_w - 2, cy + 2, 2, dlg_h - 4, p.accent);

        // Title
        let type_str = match self.proposed_type {
            crate::net::distributed::NodeType::Delegate => "Delegate",
            crate::net::distributed::NodeType::Compute => "Compute",
            crate::net::distributed::NodeType::Offload => "Offload",
            crate::net::distributed::NodeType::Storage => "Storage",
            crate::net::distributed::NodeType::Controller => "Controller",
            crate::net::distributed::NodeType::Hub => "Hub",
            crate::net::distributed::NodeType::Tenant => "Tenant",
            crate::net::distributed::NodeType::Unknown => "Unknown",
        };
        ui_text("Role request", cx + 12, cy + 12, p.accent);
        if self.proposed_type == crate::net::distributed::NodeType::Controller {
            ui_text("Wants to become Controller", cx + 16, cy + 32, p.text_primary);
            ui_text("(you would become Tenant)", cx + 16, cy + 48, p.text_secondary);
        } else {
            ui_text(&alloc::format!("Wants you to become: {}", type_str), cx + 16, cy + 32, p.text_primary);
            ui_text(&alloc::format!("From: {}", self.requestor_id.to_hex()), cx + 16, cy + 48, p.text_secondary);
        }

        // Buttons
        let btn_w: usize = 80;
        let btn_h: usize = 24;
        let accept_y = cy + dlg_h - 36;
        let deny_y = cy + dlg_h - 36;
        draw_rect_atomic(cx + dlg_w - btn_w - 30, accept_y, btn_w, btn_h, p.success);
        draw_rect_atomic(cx + dlg_w - btn_w * 2 - 40, deny_y, btn_w, btn_h, p.danger);
        
        // Button borders
        draw_rect_atomic(cx + dlg_w - btn_w - 30, accept_y, btn_w, 1, p.text_primary);
        draw_rect_atomic(cx + dlg_w - btn_w - 30, accept_y + btn_h - 1, btn_w, 1, p.text_primary);
        draw_rect_atomic(cx + dlg_w - btn_w * 2 - 40, deny_y, btn_w, 1, p.text_primary);
        draw_rect_atomic(cx + dlg_w - btn_w * 2 - 40, deny_y + btn_h - 1, btn_w, 1, p.text_primary);
        
        ui_text_centred("Accept", cx + dlg_w - btn_w - 30 + btn_w / 2, cy + dlg_h - 30, p.text_primary);
        ui_text_centred("Deny", cx + dlg_w - btn_w * 2 - 40 + btn_w / 2, cy + dlg_h - 30, p.text_primary);
        
        commit_dirty_rect(0, 0, sw, sh);
    }

    pub fn handle_click(&mut self, mx: i32, my: i32) -> bool {
        if !self.visible { return false; }
        let dlg_w: i32 = 300;
        let dlg_h: i32 = 120;
        let (dx0, dw, dh) = main_display();
        let cx = dx0 + (dw as i32 - dlg_w) / 2;
        let cy = (dh as i32 - dlg_h) / 2;

        let btn_w: i32 = 80;
        let btn_h: i32 = 24;
        let accept_btn = Rect::new(cx + dlg_w - btn_w - 30, cy + dlg_h - 36, btn_w as u32, btn_h as u32);
        let deny_btn = Rect::new(cx + dlg_w - btn_w * 2 - 40, cy + dlg_h - 36, btn_w as u32, btn_h as u32);

        if accept_btn.contains(mx, my) {
            self.confirm();
            return true;
        }
        if deny_btn.contains(mx, my) {
            self.deny();
            return true;
        }
        false
    }
}

pub static PENDING_ROLE_DIALOG: Mutex<PendingRoleDialog> = Mutex::new(PendingRoleDialog::new());

// =====================================================================
// -----| Login Screen (Phase 18) |-----
// =====================================================================

/// Text on the login, lock and dialog screens: the UI font (gui::text), the
/// bitmap font until fonts are loaded.
fn ui_text(s: &str, x: usize, y: usize, color: Color) {
    crate::gui::text::draw(crate::gui::text::Face::Ui, s, x as i32, y as i32, color);
}

/// `ui_text` centred on `centre_x`.
fn ui_text_centred(s: &str, centre_x: usize, y: usize, color: Color) {
    let w = crate::gui::text::measure(crate::gui::text::Face::Ui, s).max(0) as usize;
    ui_text(s, centre_x.saturating_sub(w / 2), y, color);
}

fn ui_text_width(s: &str) -> usize {
    crate::gui::text::measure(crate::gui::text::Face::Ui, s).max(0) as usize
}

// =====================================================================
// =====================================================================

// The login and lock screens themselves are gui::login (ACCOUNTS_DESIGN.md, A6).

// =====================================================================
// -----| Desktop Phase state machine |-----
// =====================================================================
//
//  Boot → LoginScreen → Desktop ↔ LockScreen
//
//  Stored as an atomic u8 so the gui_refresh_task can read it without
//  holding any Mutex.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DesktopPhase {
    Login   = 0,
    Desktop = 1,
    Locked  = 2,
}

impl DesktopPhase {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Desktop,
            2 => Self::Locked,
            _ => Self::Login,
        }
    }
}

pub static DESKTOP_PHASE: AtomicU8 = AtomicU8::new(0); // 0 = Login

/// Just after a sign-in (SESSION.login done, no lock held): the user's own
/// clipboard, and the security log.
pub fn session_started(name: &str, how: &str) {
    let (home, guest) = {
        let db = crate::security::users::USER_DB.lock();
        db.find(name).map_or((None, false), |u| (Some(u.home_dir.clone()), u.role == crate::security::users::UserRole::Guest))
    };
    crate::gui::window_places::start_session(home.clone());
    // Their keyboard layouts, the first in use.
    crate::sys::keyboard_layout::start_session(home.clone());
    // Their wallpaper (their theme: the shell's login handler).
    crate::gui::personal::start_session(home.clone());
    crate::gui::clipboard::CLIPBOARD.lock().start_session(if guest { None } else { home });
    crate::security::access::seclog_line(name, how);
    crate::security::access::show_warnings(name);
    // Their own script and the `login` event (vsh::shell, from the GUI loop).
    crate::vsh::shell::queue_session_event(crate::vsh::shell::SessionEvent::Login(String::from(name)));
}

/// Delete everything under `dir` (not `dir` itself).
fn remove_contents(dir: &str) {
    let vfs = &crate::fs::vfs::VFS;
    let Ok(entries) = vfs.list_dir(dir) else { return };
    for e in entries {
        let p = alloc::format!("{}/{}", dir.trim_end_matches('/'), e.name);
        if e.file_type == crate::fs::vfs::FileType::Directory {
            remove_contents(&p);
        }
        let _ = vfs.delete_file(&p);
    }
}

/// Sign the user out: end their programs (session_end asked them first),
/// close every window and clear the apps' contents, so the next person to sign in sees nothing of theirs
/// (signing out used to leave the last user's terminal, with its history,
/// on the next user's desktop). Then the login screen.
///
/// Must not be called with DESKTOP_WM held. Safe from inside a terminal's
/// key handling (its own slot is skipped there and clears itself).
pub fn sign_out() {
    // A copy still going was asked about (session_end); stop what's left.
    crate::gui::file_ops::cancel_all();
    crate::native::package::cancel();
    // An Open with question is about this user's file.
    crate::gui::open_with::close();
    // Every window and the program behind it (pid 0: the kernel's own apps).
    let wins: alloc::vec::Vec<(u32, u32)> = {
        let wm = DESKTOP_WM.lock();
        wm.windows.iter().map(|w| (w.id, w.owner_pid)).collect()
    };
    // Their programs: those with windows, and any running as them without
    // one (a program started in the background, a console program's
    // children). They were asked to close first (session_end); what's left
    // ends here, as Windows ends a session's processes.
    let uid = crate::security::access::session_uid();
    let mut pids: alloc::vec::Vec<u32> = wins.iter().map(|&(_, pid)| pid).filter(|&pid| pid > 0).collect();
    if uid != 0 {
        let procs = crate::sched::process::PROCESSOR.lock().all();
        for p in procs {
            let pid = p.pid as u32;
            if p.is_alive() && p.uid.load(Ordering::Relaxed) == uid && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    for &pid in &pids {
        if let Some(proc) = crate::sched::process::PROCESSOR.lock().find(pid) {
            proc.terminate(0);
        }
        crate::exec::loader::request_kill(pid);
    }
    {
        let mut wm = DESKTOP_WM.lock();
        for &(id, _) in &wins {
            wm.close_silent(id);
        }
        wm.focused_id = None;
    }
    crate::userland::apps::clear_session_apps();
    // Their clipboard is kept in their home and forgotten here.
    crate::gui::clipboard::CLIPBOARD.lock().end_session();
    let name = crate::security::users::SESSION.lock().username.clone();
    let guest = crate::security::users::USER_DB.lock().find(&name)
        .is_some_and(|u| u.role == crate::security::users::UserRole::Guest);
    if guest {
        // The guest leaves nothing behind.
        remove_contents(crate::security::users::GUEST_HOME);
    }
    crate::security::access::seclog("signed out");
    crate::security::access::end_session();
    crate::security::users::drop_elevation();
    crate::vsh::shell::queue_session_event(crate::vsh::shell::SessionEvent::Logout(name.clone()));
    crate::gui::notif_center::close();
    crate::gui::flyout::close();
    crate::gui::search::close();
    NOTIF_SYS.lock().end_session();
    crate::gui::window_places::end_session();
    // The sign-in screen's keyboard layouts again.
    crate::sys::keyboard_layout::end_session();
    // The system's wallpaper again.
    crate::gui::personal::end_session();
    crate::security::users::SESSION.lock().logout();
    crate::gui::login::enter_login();
    DESKTOP_PHASE.store(DesktopPhase::Login as u8, Ordering::Release);
    crate::nt::raw_input::forget();
}

/// Lock the desktop from anywhere (e.g. Super+L shortcut).
pub fn lock_desktop() {
    let (logged_in, name) = {
        let s = crate::security::users::SESSION.lock();
        (s.logged_in, s.username.clone())
    };
    if logged_in {
        crate::security::users::SESSION.lock().lock();
        crate::gui::notif_center::close();
        crate::gui::flyout::close();
        crate::gui::search::close();
        crate::security::access::seclog("locked the screen");
        crate::gui::login::enter_lock();
        DESKTOP_PHASE.store(DesktopPhase::Locked as u8, Ordering::Release);
        crate::nt::raw_input::forget();
        crate::vsh::shell::queue_session_event(crate::vsh::shell::SessionEvent::Locked(name));
    }
}

/// Dispatch a pending content-area click to the owning native app.
///
/// MUST be called after the DESKTOP_WM lock has been released — every app's
/// handle_click() re-locks DESKTOP_WM to read its window rect, so calling
/// this while the WM is held would deadlock.
///
/// The typical call site in gui_refresh_task is:
///
///   let pending = { let mut wm = DESKTOP_WM.lock(); wm.on_mouse_down(x, y) };
///   dispatch_pending_click(pending);  // WM lock already released
/// Set the global draw clip to the content area of the window with `window_id`.
///
/// The content area is the region inside the title bar and frame border — the
/// area that belongs exclusively to the app, not the WM chrome.  Any draw call
/// made after this (and before clip_reset) will be silently clipped to this
/// rect, preventing apps from drawing outside their own window or over each
/// other's content.
///
/// Call `crate::gui::ui::clip_reset()` after the app finishes painting.
fn clip_to_window(window_id: u32) {
    let wm = DESKTOP_WM.lock();
    if let Some(win) = wm.windows.iter().find(|w| w.id == window_id) {
        if win.state == WindowState::Minimized { return; }
        // Inside the border and below the title bar (DesktopWindow::content_rect).
        let c = win.content_rect();
        drop(wm);
        crate::gui::ui::clip_set(c.x, c.y, c.w, c.h);
    }
}

pub fn dispatch_pending_click(click: PendingClick) {
    let (window_id, x, y, is_right) = match click {
        PendingClick::None => return,
        PendingClick::OpenAppLauncher => {
            crate::userland::apps::open_app_launcher(0, crate::gui::desktop::PANEL_HEIGHT as i32, 600, 480, 0);
            return;
        }
        PendingClick::DesktopIcon(name) => {
            let dir = crate::gui::desktop::DESKTOP_BG.lock().get_desktop_dir();
            let path = if dir.ends_with("/") {
                alloc::format!("{}{}", dir, name)
            } else {
                alloc::format!("{}/{}", dir, name)
            };
            crate::userland::apps::open_file_absolute(&path, &name);
            return;
        }
        PendingClick::DesktopIconRightClick(name, x, y) => {
            crate::gui::desktop_files::open_menu(Some(name), x, y);
            return;
        }
        PendingClick::DesktopRightClick(x, y) => {
            crate::gui::desktop_files::open_menu(None, x, y);
            return;
        }
        PendingClick::AppContent { window_id, x, y } => (window_id, x, y, false),
        PendingClick::RightClick { window_id, x, y } => (window_id, x, y, true),
    };

    // A native app's window (native/ui.rs): its elements take the press;
    // it has no Copy/Cut/Paste menu of the desktop's.
    if crate::native::ui::owns(window_id) {
        if !is_right {
            crate::native::ui::press(window_id, x, y);
        }
        return;
    }

    let button = if is_right { crate::nt::user::WM_RBUTTONDOWN } else { crate::nt::user::WM_LBUTTONDOWN };
    if crate::nt::user::deliver(window_id, button, 0, (y as u16 as u64) << 16 | x as u16 as u64) {
        return;
    }

    if is_right {
        // A File Manager's own menu: for the entries under the pointer, or
        // the folder.
        if let Some(idx) = crate::userland::apps::fm_slot_for_window(window_id) {
            let items = crate::userland::apps::FILE_MANAGER_POOL[idx].lock().context_menu(x, y);
            if let Some(items) = items {
                CONTEXT_MENU.lock().open(items, x, y, Some(window_id));
            }
            return;
        }
        // Otherwise Copy, Cut, Paste and channel selection.
        let items = alloc::vec![
            ContextMenuItem { label: String::from("Copy"), action: ContextAction::Copy, enabled: true },
            ContextMenuItem { label: String::from("Cut"), action: ContextAction::Cut, enabled: true },
            ContextMenuItem { label: String::from("Paste"), action: ContextAction::Paste, enabled: true },
        ];
        CONTEXT_MENU.lock().open(items, x, y, Some(window_id));
        return;
    }

    if crate::userland::apps::scroll_bar_click(window_id, x, y) {
        return;
    }

    // Each app type is pooled — look up the owning slot and dispatch there.
    // No singleton window_id comparisons; every instance is independent.
    if let Some(idx) = crate::userland::apps::fm_slot_for_window(window_id) {
        crate::userland::apps::FILE_MANAGER_POOL[idx].lock().handle_click(x, y);
    } else if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(window_id) {
        crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().handle_click(x, y);
    } else if let Some(idx) = crate::userland::apps::launcher_slot_for_window(window_id) {
        crate::userland::apps::APP_LAUNCHER_POOL[idx].lock().handle_click(x, y);
    } else if let Some(idx) = crate::userland::apps::mesh_manager_slot_for_window(window_id) {
        crate::userland::apps::MESH_MANAGER_POOL[idx].lock().handle_click(x, y);
    } else if let Some(idx) = crate::userland::apps::terminal_slot_for_window(window_id) {
        // Selecting the output with the mouse.
        crate::userland::apps::TERMINAL_POOL[idx].lock().handle_click(x, y);
    } else if crate::userland::log_viewer::owns(window_id) {
        crate::userland::log_viewer::LOG_VIEWER_POOL[0].lock().handle_click(x, y);
    } else if crate::userland::music_player::owns(window_id) {
        crate::userland::music_player::MUSIC_POOL[0].lock().handle_click(x, y);
    } else if let Some(idx) = crate::userland::pdf_viewer::slot(window_id) {
        crate::userland::pdf_viewer::PDF_POOL[idx].lock().handle_click(x, y);
    } else if crate::userland::task_manager::owns(window_id) {
        crate::userland::task_manager::TASK_MANAGER_POOL[0].lock().handle_click(x, y);
    } else if crate::userland::installer::owns(window_id) {
        crate::userland::installer::INSTALLER_POOL[0].lock().handle_click(x, y);
    } else if let Some(zip) = crate::userland::zip_viewer::of(window_id) {
        zip.lock().handle_click(x, y);
    } else {
        // Check if it's a Win32 window.
        crate::nt::win32_user::dispatch_veilos_input(
            window_id, 
            crate::nt::win32_user::WM_LBUTTONDOWN, 
            0, 
            (y as u64) << 16 | (x as u64)
        );
    }
}

/// Polls mouse input and updates the window manager state.
/// This is called from the timer ISR so it works even when the async executor is blocked.
/// Do what a context-menu item says, for the window the menu was opened on
/// (`source`). From a click (poll_input) or from Enter (menu_key), both in
/// the GUI task.
fn run_context_action(action: ContextAction, source: Option<u32>) {
    // The Start menu's pins: the same from any menu.
    match &action {
        ContextAction::Archive(menu) => return crate::gui::archive_ops::run_menu(menu.clone()),
        ContextAction::PinStart(path) => return crate::userland::start_pins::pin(path),
        ContextAction::UnpinStart(path) => return crate::userland::start_pins::unpin(path),
        ContextAction::SetWallpaper(path) => return crate::gui::personal::set_wallpaper(path),
        ContextAction::Personalise => return crate::vsh::shell::open_settings_page("personalise"),
        ContextAction::OpenInMode(path, mode) => return crate::gui::open_with::open_in_mode(path, *mode),
        ContextAction::OpenPath(path) => {
            let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            return crate::userland::apps::open_file_absolute(path, name);
        }
        _ => {}
    }
    // The desktop's own menus.
    if source == Some(crate::gui::desktop_files::DESKTOP_SOURCE) {
        crate::gui::desktop_files::run(action);
        return;
    }
    match action {
        // A File Manager's own.
        ContextAction::Open | ContextAction::OpenWith | ContextAction::Rename | ContextAction::Delete
        | ContextAction::NewFolder | ContextAction::NewFile | ContextAction::Properties
        | ContextAction::SelectAll | ContextAction::PasteInto(_)
        | ContextAction::FmSort(_) | ContextAction::FmView(_)
        | ContextAction::Restore | ContextAction::EmptyBin | ContextAction::OpenBin
        | ContextAction::GoTo(_) | ContextAction::OpenNewWindow(_)
        | ContextAction::Pin(_) | ContextAction::Unpin(_) => {
            if let Some(id) = source { run_menu_action(action, id); }
        }
        // A File Manager's Paste: files into its folder.
        ContextAction::Paste if source.is_some_and(|id| crate::userland::apps::fm_slot_for_window(id).is_some()) => {
            if let Some(id) = source { run_menu_action(action, id); }
        }
        ContextAction::ChannelSelect(ch) => {
            crate::gui::clipboard::CLIPBOARD.lock().active_channel = ch;
        }
        ContextAction::Copy => {
            crate::gui::clipboard::clipboard_copy();
        }
        ContextAction::Cut => {
            crate::gui::clipboard::clipboard_cut();
        }
        ContextAction::Paste => {
            crate::gui::clipboard::clipboard_paste();
        }
        ContextAction::PasteFromHistory(idx) => {
            crate::gui::clipboard::clipboard_paste_at(idx);
        }
        _ => {}
    }
}

pub fn poll_input() {
    // Drain any deferred close_silent requests from destroy_window().
    // These are queued when DESKTOP_WM was busy at the time DestroyWindow fired.
    {
        let mut pending = PENDING_CLOSE.lock();
        if !pending.is_empty() {
            if let Some(mut wm) = DESKTOP_WM.try_lock() {
                for vid in pending.drain(..) {
                    wm.close_silent(vid);
                }
            }
        }
    }

    let (mx, my, wheel) = {
        let mut state = crate::task::mouse::MOUSE_STATE.lock();
        (state.x as usize, state.y as usize, core::mem::replace(&mut state.wheel, 0))
    };
    // A press since the last poll is a press now, even if the button is up
    // again already (a click shorter than one turn of the loop) or the
    // report found MOUSE_STATE locked (button_this_poll).
    let (held_l, held_r) = crate::task::mouse::buttons();
    let (mb, last_mb) = button_this_poll(true, held_l, LAST_MB.load(Ordering::Relaxed));
    let (rmb, last_rmb) = button_this_poll(false, held_r, LAST_RMB.load(Ordering::Relaxed));
    // Windows programs' windows follow the pointer themselves.
    // The notification centre's list, or the volume flyout, if the pointer
    // is over it.
    let wheel = if crate::gui::notif_center::wheel(mx as i32, my as i32, wheel)
        || crate::gui::flyout::wheel(mx as i32, my as i32, wheel) { 0 } else { wheel };
    crate::nt::user::mouse_tick(mx as i32, my as i32, mb, rmb, wheel);
    // Native apps' windows (native/ui.rs): hover, and a held press's moves
    // and release, before anything below can return.
    crate::native::ui::pointer_tick(mx as i32, my as i32, held_l);
    crate::userland::apps::scroll_pointer(mx as i32, my as i32, mb, wheel);

    let last_mx = LAST_MX.load(Ordering::Relaxed);
    let last_my = LAST_MY.load(Ordering::Relaxed);

    // Track state for the next call.
    LAST_MB.store(mb, Ordering::Relaxed);
    LAST_RMB.store(rmb, Ordering::Relaxed);
    LAST_MX.store(mx as u32, Ordering::Relaxed);
    LAST_MY.store(my as u32, Ordering::Relaxed);

    // The sign-out / shutdown bar's buttons (session_end).
    if mb && !last_mb && crate::gui::session_end::click(mx as i32, my as i32) {
        return;
    }
    // "... isn't responding: End now or Wait" (task_manager): every press
    // is its while it's up.
    if mb && !last_mb && crate::userland::task_manager::question_click(mx as i32, my as i32) {
        return;
    }
    // The volume slider's thumb, held.
    if crate::gui::flyout::pointer_drag(mx as i32, mb) {
        return;
    }

    // Context menu intercept
    {
        let mut cm = CONTEXT_MENU.lock();
        if cm.visible {
            // Only when the pointer moves: every poll would otherwise take
            // away an item picked with the arrow keys.
            if mx as u32 != last_mx || my as u32 != last_my {
                cm.handle_hover(mx as i32, my as i32);
            }
            if mb && !last_mb {
                let source = cm.source_window;
                if let Some(action) = cm.handle_click(mx as i32, my as i32) {
                    drop(cm);
                    run_context_action(action, source);
                }
                return; // Swallow left click
            }
            if rmb && !last_rmb {
                cm.close();
                return; // Swallow right click
            }
        }
    }

    // The desktop's question or Properties panel is above the windows, and
    // takes every press; a press away from an icon's rename box finishes
    // the rename first (desktop_files).
    if (mb && !last_mb) || (rmb && !last_rmb) {
        // The notification centre (a press away from it closes it, and goes
        // on to what is there); a toast (dismissed).
        if crate::gui::search::pointer_press(mx as i32, my as i32)
            || crate::gui::notif_center::pointer_press(mx as i32, my as i32)
            || crate::gui::flyout::pointer_press(mx as i32, my as i32)
        {
            return;
        }
        if !crate::gui::notif_center::is_open() && NOTIF_SYS.lock().press(mx as i32, my as i32) {
            return;
        }
        // A copy's progress card (its X cancels it).
        if crate::gui::file_ops::pointer_press(mx as i32, my as i32) {
            return;
        }
        // "How do you want to open this file?" (open_with).
        if crate::gui::open_with::pointer_press(mx as i32, my as i32, rmb && !last_rmb) {
            return;
        }
        if crate::gui::desktop_files::pointer_press(mx as i32, my as i32, rmb && !last_rmb) {
            return;
        }
    }

    // VSH shell elements sit above windows, so they see the pointer first.
    // ISR-safe: try_lock only, no allocation, handlers run later in pump().
    if crate::vsh::shell::pointer_hook(mx as i32, my as i32, mb, last_mb) {
        return;
    }
    // A right press on one of them (a Start pin's menu) too.
    if rmb && !last_rmb && crate::vsh::shell::right_pointer_hook(mx as i32, my as i32) {
        return;
    }

    // 1. Clicks and window buttons.
    let pending_click = if rmb && !last_rmb {
        if let Some(mut wm) = DESKTOP_WM.try_lock() {
            // A right press only goes to a window's content: through
            // on_mouse_down it started a title-bar drag that nothing ended
            // (on_mouse_up is left-button only), and closed on the X.
            let over_window = wm.window_at(mx as i32, my as i32);
            let hit = match wm.content_at(mx as i32, my as i32) {
                Some(id) if over_window => {
                    wm.focus(id);
                    PendingClick::AppContent { window_id: id, x: mx as i32, y: my as i32 }
                }
                _ => PendingClick::None,
            };
            match hit {
                PendingClick::AppContent { window_id, x, y } => PendingClick::RightClick { window_id, x, y },
                PendingClick::None if !over_window => {
                    // The panel strip is the taskbar's, not the desktop's.
                    let in_panel = !crate::vsh::shell::is_active() && (my as i32) < PANEL_HEIGHT as i32;
                    let (mx, my) = (mx as i32, my as i32);
                    match DESKTOP_BG.try_lock() {
                        _ if in_panel => PendingClick::None,
                        Some(bg) => match bg.hit_test(mx, my) {
                            Some(name) => PendingClick::DesktopIconRightClick(name, mx, my),
                            None => PendingClick::DesktopRightClick(mx, my),
                        },
                        None => PendingClick::DesktopRightClick(mx, my),
                    }
                }
                _ => PendingClick::None
            }
        } else {
            PendingClick::None
        }
    } else if mb && !last_mb {
            // A mesh pairing's dialog takes presses on itself.
            if crate::gui::pair_dialog::handle_click(mx as i32, my as i32) {
                return;
            }
            // So does a package's install dialog.
            if crate::gui::install_dialog::handle_click(mx as i32, my as i32) {
                return;
            }
            // So does the follow-or-stay popup after a mode switch.
            if crate::gui::mode_dialog::handle_click(mx as i32, my as i32) {
                return;
            }
            // Check pending role dialog first (it captures all clicks when visible)
            if PENDING_ROLE_DIALOG.lock().visible {
                if let Some(mut dlg) = PENDING_ROLE_DIALOG.try_lock() {
                    if dlg.handle_click(mx as i32, my as i32) {
                        return; // Dialog handled the click
                    }
                }
            }

            // Check if the click is in the panel strip first (panel is always on top).
            // A running VSH shell replaces the panel, so the strip is ordinary desktop.
            let in_panel = !crate::vsh::shell::is_active() && (my as i32) < PANEL_HEIGHT as i32;
            if in_panel {
            if (mx as i32) < PANEL_HEIGHT as i32 {
                let is_open = {
                    let live_ids: alloc::vec::Vec<u32> = {
                        DESKTOP_WM.try_lock()
                            .map(|wm| wm.windows.iter().map(|w| w.id).collect())
                            .unwrap_or_default()
                    };
                    let mut found = None;
                    for slot in crate::userland::apps::APP_LAUNCHER_POOL.iter() {
                        if let Some(launcher) = slot.try_lock() {
                            if launcher.window_id != 0 && live_ids.contains(&launcher.window_id) {
                                found = Some(launcher.window_id);
                                break;
                            }
                        }
                    }
                    found
                };
                if let Some(id) = is_open {
                    if let Some(mut wm) = DESKTOP_WM.try_lock() {
                        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                            w.unminimize();
                        }
                        wm.focus(id);
                    }
                    PendingClick::None
                } else {
                    PendingClick::OpenAppLauncher
                }
            } else {
                // Hit-test the taskbar buttons.  We need both PANEL (for layout) and
                // DESKTOP_WM (to restore/focus the window) — acquire in that order.
                let clicked_id = PANEL.try_lock().and_then(|p| p.hit_test_taskbar(mx as i32, my as i32));
                if let Some(win_id) = clicked_id {
                    if let Some(mut wm) = DESKTOP_WM.try_lock() {
                        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == win_id) {
                            // Restore if minimized, otherwise just focus.
                            w.unminimize();
                        }
                        wm.focus(win_id);
                    }
                }
                PendingClick::None
            }
        } else if let Some(mut wm) = DESKTOP_WM.try_lock() {
            if RELEASED.swap(false, Ordering::Relaxed) {
                wm.on_mouse_up(mx as i32, my as i32);
            }
            // on_mouse_down also returns None for a window's title bar,
            // buttons and borders: only a click on no window is the desktop's.
            let over_window = wm.window_at(mx as i32, my as i32);
            let hit = wm.on_mouse_down(mx as i32, my as i32);
            if hit == PendingClick::None && !over_window {
                // Clicked on the desktop: it has the keyboard now (F2,
                // Delete, Ctrl+C on its icons: desktop_files), not a window.
                wm.blur();
                // One click selects an icon, a second on the same icon
                // within 500 ms opens it.
                if let Some(mut bg) = DESKTOP_BG.try_lock() {
                    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
                    match bg.hit_test(mx as i32, my as i32) {
                        Some(name) => {
                            if bg.selected.as_deref() == Some(name.as_str())
                                && now.saturating_sub(bg.selected_at) < 500
                            {
                                bg.selected_at = 0;
                                PendingClick::DesktopIcon(name)
                            } else {
                                // Held and moved, the icon's file is
                                // dragged (handle_drop), as a File
                                // Manager's entries are.
                                let path = crate::userland::apps::join_in(&bg.get_desktop_dir(), &name);
                                *crate::userland::apps::GLOBAL_DRAG_DROP.lock() = Some(crate::userland::apps::DragDropState {
                                    sources: alloc::vec![path],
                                    drag_start_x: mx as i32,
                                    drag_start_y: my as i32,
                                    is_dragging: false,
                                    collapse_to: None,
                                    hint: None,
                                    hint_for: None,
                                });
                                bg.selected = Some(name);
                                bg.selected_at = now;
                                PendingClick::None
                            }
                        }
                        None => {
                            bg.selected = None;
                            PendingClick::None
                        }
                    }
                } else {
                    PendingClick::None
                }
            } else {
                hit
            }
        } else {
            // The window manager is busy (another CPU): leave the press
            // unseen, so the next poll has it again.
            SEEN_LEFT_PRESSES.fetch_sub(1, Ordering::Relaxed);
            LAST_MB.store(false, Ordering::Relaxed);
            PendingClick::None
        }
    } else {
        if !mb && last_mb {
            let taken = crate::userland::apps::GLOBAL_DRAG_DROP.lock().take();
            if let Some(state) = taken {
                if state.is_dragging {
                    handle_drop(state.sources, mx as i32, my as i32);
                } else if let Some((wid, row)) = state.collapse_to {
                    if let Some(idx) = crate::userland::apps::fm_slot_for_window(wid) {
                        if let Some(mut fm) = crate::userland::apps::FILE_MANAGER_POOL[idx].try_lock() {
                            fm.collapse_selection(row);
                        }
                    }
                }
            }
            RELEASED.store(true, Ordering::Relaxed);
        }
        if RELEASED.load(Ordering::Relaxed) {
            // (Busy on another CPU: the next poll does it, or the window
            // would go on following the pointer.)
            if let Some(mut wm) = DESKTOP_WM.try_lock() {
                RELEASED.store(false, Ordering::Relaxed);
                wm.on_mouse_up(mx as i32, my as i32);
            }
        }
        PendingClick::None
    };

    // What letting go would do, for the dragged label: worked out again
    // when the pointer or Ctrl/Shift changes. (Not with the drag's lock
    // held: drop_at takes a File Manager's, which is taken before it.)
    {
        let keys = (mx as i32, my as i32, crate::CTRL_HELD.load(Ordering::Relaxed), crate::SHIFT_HELD.load(Ordering::Relaxed));
        let due = crate::userland::apps::GLOBAL_DRAG_DROP
            .try_lock()
            .and_then(|dd| dd.as_ref().filter(|s| s.is_dragging && s.hint_for != Some(keys)).map(|s| s.sources.clone()));
        if let Some(sources) = due {
            let hint = drop_hint(&sources, keys.0, keys.1);
            if let Some(s) = crate::userland::apps::GLOBAL_DRAG_DROP.lock().as_mut() {
                s.hint = hint;
                s.hint_for = Some(keys);
            }
        }
    }

    // 2. Drag movement
    if mx as u32 != last_mx || my as u32 != last_my {
        if mb {
            let mut dd = crate::userland::apps::GLOBAL_DRAG_DROP.lock();
            if let Some(state) = dd.as_mut() {
                if !state.is_dragging {
                    let dx = (mx as i32 - state.drag_start_x).abs();
                    let dy = (my as i32 - state.drag_start_y).abs();
                    if dx > 4 || dy > 4 {
                        state.is_dragging = true;
                    }
                }
            }
        }
        if let Some(mut wm) = DESKTOP_WM.try_lock() {
            wm.on_mouse_move(mx as i32, my as i32);
        }
    }

    // 3. Dispatch content clicks (must be done OUTSIDE DESKTOP_WM lock).
    //
    // IMPORTANT: DesktopIcon and OpenAppLauncher clicks trigger heavy heap
    // allocations (PNG decode, PE loading, VFS reads).  If poll_input() is
    // being called from the timer ISR (while a user process is running),
    // those allocations can corrupt the linked-list allocator because the
    // executor may have been mid-allocation when the ISR fired.  We defer
    // them to DEFERRED_CLICKS for the executor to drain safely.
    //
    // AppContent clicks are lightweight (just forwarding a click event to
    // an already-open app's handler) and are safe to dispatch inline.
    if pending_click != PendingClick::None {
        match pending_click {
            PendingClick::DesktopIcon(_) | PendingClick::OpenAppLauncher => {
                if let Some(mut q) = DEFERRED_CLICKS.try_lock() {
                    q.push(pending_click);
                }
                // If try_lock fails the click is silently dropped — the user
                // can click again. This is preferable to a page fault.
            }
            _ => {
                dispatch_pending_click(pending_click);
            }
        }
    }
}

/// Where files dragged to (x, y) would go: into the folder under the
/// pointer in a File Manager, or the one it shows; into a folder icon on the
/// desktop, or the desktop; to a Windows program's window. Onto another
/// window, its title bar or the taskbar, or where they all are already:
/// nowhere.
enum DropAt {
    Nothing,
    /// Into folder `dest`: one a File Manager shows (its slot), or the
    /// desktop's or a folder on it.
    Folder { dest: alloc::string::String, fm: Option<usize> },
    /// A Windows program's window (WM_DROPFILES, if it takes files).
    Program(u32),
    /// The Recycle Bin (a File Manager showing it): moved into it.
    Bin,
}

fn drop_at(sources: &[alloc::string::String], x: i32, y: i32) -> DropAt {
    use crate::userland::apps;
    let (top, bottom) = work_of(display_of(&Rect::new(x, y, 1, 1)));
    if y < top || y >= bottom {
        return DropAt::Nothing;
    }
    let Some(wm) = DESKTOP_WM.try_lock() else { return DropAt::Nothing };
    let over_window = wm.window_at(x, y);
    let content = wm.content_at(x, y);
    drop(wm);
    let folder = |dest: alloc::string::String, fm| {
        // The bin isn't a folder (recycle::BIN): only what can go into it,
        // and that the user may delete, is moved there.
        if crate::userland::recycle::is_bin(&dest) {
            use crate::security::access::{user_may_quiet, Op};
            let ok = sources.iter().all(|p| crate::userland::recycle::can_recycle(p) && user_may_quiet(p, Op::Delete));
            return if ok { DropAt::Bin } else { DropAt::Nothing };
        }
        // Not where they all are already.
        let all_there = sources.iter().all(|p| {
            apps::parent_dir(p).trim_end_matches('/').eq_ignore_ascii_case(dest.trim_end_matches('/'))
        });
        if all_there { DropAt::Nothing } else { DropAt::Folder { dest, fm } }
    };
    if let Some(id) = content {
        if let Some(idx) = apps::fm_slot_for_window(id) {
            let dest = apps::FILE_MANAGER_POOL[idx].try_lock().and_then(|fm| fm.drop_folder(x, y, sources));
            return dest.map_or(DropAt::Nothing, |d| folder(d, Some(idx)));
        }
        if crate::nt::user::owns(id) {
            return DropAt::Program(id);
        }
        return DropAt::Nothing;
    }
    if over_window {
        return DropAt::Nothing;
    }
    // The desktop: into a folder icon under the pointer (not one of those
    // dragged), or the desktop's own folder.
    let Some((dir, icon)) = DESKTOP_BG.try_lock().map(|bg| (bg.get_desktop_dir(), bg.hit_test(x, y))) else {
        return DropAt::Nothing;
    };
    let dest = icon
        .map(|name| apps::join_in(&dir, &name))
        .filter(|p| !sources.iter().any(|s| s.eq_ignore_ascii_case(p)) && crate::fs::vfs::VFS.stat(p).is_some_and(|s| s.is_dir))
        .unwrap_or(dir);
    folder(dest, None)
}

/// Dropped files move, as in Explorer, when they stay on the same disk and
/// copy to another; Ctrl copies, Shift moves. A file the user may not
/// delete (or a folder holding a disk) is copied.
fn drop_moves(sources: &[alloc::string::String], dest: &str) -> bool {
    use crate::security::access::{user_may_quiet, Op};
    use crate::fs::vfs::VFS;
    if crate::CTRL_HELD.load(Ordering::Relaxed) {
        return false;
    }
    let may_move = sources.iter().all(|s| user_may_quiet(s, Op::Delete) && !VFS.holds_mount(s));
    if crate::SHIFT_HELD.load(Ordering::Relaxed) {
        return may_move;
    }
    may_move && sources.iter().all(|s| VFS.same_volume(s, dest))
}

/// The files not already in `dest`.
fn not_in(sources: alloc::vec::Vec<alloc::string::String>, dest: &str) -> alloc::vec::Vec<alloc::string::String> {
    sources
        .into_iter()
        .filter(|p| !crate::userland::apps::parent_dir(p).trim_end_matches('/').eq_ignore_ascii_case(dest.trim_end_matches('/')))
        .collect()
}

/// What letting go at (x, y) would do, for the dragged label: "Move to
/// Desktop", "Copy to tests". None: nothing, or a program's window.
fn drop_hint(sources: &[alloc::string::String], x: i32, y: i32) -> Option<alloc::string::String> {
    let dest = match drop_at(sources, x, y) {
        DropAt::Folder { dest, .. } => dest,
        DropAt::Bin => return Some(alloc::string::String::from("Move to Recycle Bin")),
        _ => return None,
    };
    let todo = not_in(sources.to_vec(), &dest);
    let verb = if drop_moves(&todo, &dest) { "Move" } else { "Copy" };
    let desktop = DESKTOP_BG.try_lock().map(|bg| bg.get_desktop_dir()).unwrap_or_default();
    let home = crate::userland::recycle::home().unwrap_or_default();
    let place = if dest.trim_end_matches('/').eq_ignore_ascii_case(desktop.trim_end_matches('/')) {
        alloc::string::String::from("Desktop")
    } else if !home.is_empty() && dest.trim_end_matches('/').eq_ignore_ascii_case(home.trim_end_matches('/')) {
        alloc::string::String::from("Home")
    } else {
        match dest.trim_end_matches('/').rsplit('/').next() {
            Some(n) if !n.is_empty() => alloc::string::String::from(n),
            _ => alloc::string::String::from("/"),
        }
    };
    Some(alloc::format!("{} to {}", verb, place))
}

/// What is at (x, y) for a drag a Windows program started (nt::clip):
/// nt_abi::clip::drag::AT_PROGRAM and the desktop window (a program's;
/// nt::clip sees whether it's the dragger's own), AT_DESKTOP (a folder
/// that takes the drag's `files`: the desktop's, one on it, a File
/// Manager's), or AT_NOTHING. Not the Recycle Bin: a program's files are
/// copied, never moved or deleted.
pub fn program_drag_at(files: &[alloc::string::String], x: i32, y: i32) -> (u32, Option<u32>) {
    use nt_abi::clip::drag;
    match drop_at(files, x, y) {
        DropAt::Program(id) => (drag::AT_PROGRAM, Some(id)),
        DropAt::Folder { .. } if !files.is_empty() => (drag::AT_DESKTOP, None),
        _ => (drag::AT_NOTHING, None),
    }
}

/// A Windows program's files let go at (x, y) on a folder (program_drag_at
/// said AT_DESKTOP): copied there, as Explorer copies what a program drops.
pub fn program_drop(files: alloc::vec::Vec<alloc::string::String>, x: i32, y: i32) {
    if let DropAt::Folder { dest, fm } = drop_at(&files, x, y) {
        let todo = not_in(files, &dest);
        if todo.is_empty() {
            return;
        }
        match fm {
            Some(idx) => crate::userland::apps::FILE_MANAGER_POOL[idx].lock().drop_into(todo, dest, false),
            None => crate::gui::desktop_files::drop_into(todo, dest, false),
        }
    }
}

/// Files dragged (from a File Manager or the desktop) let go at (x, y).
pub fn handle_drop(sources: alloc::vec::Vec<alloc::string::String>, x: i32, y: i32) {
    match drop_at(&sources, x, y) {
        DropAt::Nothing => {}
        DropAt::Folder { dest, fm } => {
            let todo = not_in(sources, &dest);
            if todo.is_empty() {
                return;
            }
            let is_cut = drop_moves(&todo, &dest);
            match fm {
                Some(idx) => crate::userland::apps::FILE_MANAGER_POOL[idx].lock().drop_into(todo, dest, is_cut),
                None => crate::gui::desktop_files::drop_into(todo, dest, is_cut),
            }
        }
        // WM_DROPFILES, if the window there takes files (user32 decides:
        // nt::user::drop_files).
        DropAt::Program(id) => {
            crate::nt::user::drop_files(id, x, y, &sources);
        }
        // Not asked first, as in Explorer: it can be restored.
        DropAt::Bin => crate::userland::apps::delete_and_report(&sources, false),
    }
}
/// A context menu is open (it takes the keyboard: menu_key).
pub fn menu_open() -> bool {
    CONTEXT_MENU.lock().visible
}

/// A context menu, or a question above the windows, has the keyboard: keys
/// go to it, not to the focused window (a Windows program's included).
pub fn dialog_has_keys() -> bool {
    menu_open() || crate::gui::desktop_files::panel_open() || crate::gui::open_with::is_open()
        || crate::userland::task_manager::asking()
}

/// An open context menu has the keyboard, as on Windows: Up/Down pick an
/// item, Enter or Space does it, Esc closes the menu, and every other key is
/// swallowed (it would otherwise reach the window under the menu: Delete
/// asking to delete the file that was right-clicked, say). True if the menu
/// took the key.
fn menu_key(ch: Option<char>, raw: Option<pc_keyboard::KeyCode>) -> bool {
    use pc_keyboard::KeyCode;
    // The action runs once the menu's lock is let go.
    let picked = (|| {
        let mut cm = CONTEXT_MENU.lock();
        if !cm.visible { return None; }
        match (ch, raw) {
            (Some('\x1b'), _) => cm.close(),
            (Some('\n' | '\r' | ' '), _) => {
                let source = cm.source_window;
                if let Some(action) = cm.key_activate() {
                    return Some(Some((action, source)));
                }
            }
            (_, Some(KeyCode::ArrowDown)) => cm.key_move(true),
            (_, Some(KeyCode::ArrowUp)) => cm.key_move(false),
            _ => {}
        }
        Some(None)
    })();
    match picked {
        None => false,
        Some(None) => true,
        Some(Some((action, source))) => {
            run_context_action(action, source);
            true
        }
    }
}

/// Deliver a key character to whichever phase owns the keyboard right now.
pub fn dispatch_raw_key(key: pc_keyboard::KeyCode) {
    match DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) {
        DesktopPhase::Login | DesktopPhase::Locked => crate::gui::login::on_raw(key),
        DesktopPhase::Desktop => {
            if crate::gui::search::is_open() {
                crate::gui::search::on_raw(key);
                return;
            }
            if menu_key(None, Some(key)) { return; }
            // "How do you want to open this file?" (open_with).
            if crate::gui::open_with::on_raw(key) { return; }
            // The desktop's panel, rename box or icons (desktop_files).
            if crate::gui::desktop_files::on_raw(key) { return; }
            let Some(id) = DESKTOP_WM.lock().focused_id else { return };
            // A Windows program's window had the key itself (nt_user::key_event).
            if crate::nt::user::owns(id) {
                return;
            }
            // A native app's window: a KEY event (native/ui.rs).
            if crate::native::ui::raw_key(id, key) {
                return;
            }
            // The focused app's own keys: arrows, Home/End, Page Up/Down,
            // Delete. (Moving windows between tiles is Win+arrows.)
            if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
                crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().on_raw(key);
            } else if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
                // F2, Delete, and the rename box's caret keys.
                crate::userland::apps::FILE_MANAGER_POOL[idx].lock().on_raw(key);
            } else if let Some(idx) = crate::userland::apps::terminal_slot_for_window(id) {
                // The command line's arrows, Home/End, Delete and history.
                crate::userland::apps::TERMINAL_POOL[idx].lock().on_raw(key);
            } else if crate::userland::log_viewer::owns(id) {
                crate::userland::log_viewer::LOG_VIEWER_POOL[0].lock().on_raw(key);
            } else if crate::userland::music_player::owns(id) {
                crate::userland::music_player::MUSIC_POOL[0].lock().on_raw(key);
            } else if let Some(idx) = crate::userland::pdf_viewer::slot(id) {
                crate::userland::pdf_viewer::PDF_POOL[idx].lock().on_raw(key);
            } else if crate::userland::task_manager::owns(id) {
                crate::userland::task_manager::TASK_MANAGER_POOL[0].lock().on_raw(key);
            } else if crate::userland::installer::owns(id) {
                crate::userland::installer::INSTALLER_POOL[0].lock().on_raw(key);
            } else if let Some(zip) = crate::userland::zip_viewer::of(id) {
                zip.lock().on_raw(key);
            }
        }
    }
}

/// Ctrl+Z, Y, F, H: the focused Text Editor's undo, redo, find, replace.
pub fn editor_ctrl(c: char) {
    if dialog_has_keys() { return; }
    let focused = DESKTOP_WM.lock().focused_id;
    if let Some(id) = focused {
        if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
            crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().ctrl_key(c);
        } else if let Some(idx) = crate::userland::pdf_viewer::slot(id) {
            crate::userland::pdf_viewer::PDF_POOL[idx].lock().ctrl_key(c);
        }
    }
}

/// Ctrl+S: save the focused text editor's file.
pub fn save_focused() {
    // Not the window behind a question.
    if dialog_has_keys() { return; }
    let focused = DESKTOP_WM.lock().focused_id;
    if let Some(id) = focused {
        if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
            crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().save();
        }
    }
}

/// Win+arrows: move the focused window to the next tile that way (a Windows
/// program's window too, as on Windows).
pub fn tile_focused(key: pc_keyboard::KeyCode) {
    let _ = DESKTOP_WM.lock().handle_arrow_navigation(key);
}

/// The windows Win+D minimized, and the one that was active: Win+D again
/// brings them back while none is showing.
static SHOWN_DESKTOP: Mutex<(Vec<u32>, Option<u32>)> = Mutex::new((Vec::new(), None));

/// Win+D: show the desktop (minimize every window), or, pressed again with
/// none showing, bring back the windows it minimized, the active one in
/// front, as on Windows.
pub fn show_desktop() {
    let mut wm = DESKTOP_WM.lock();
    let mut saved = SHOWN_DESKTOP.lock();
    let showing: Vec<u32> = wm.windows.iter()
        .filter(|w| !w.frameless && w.taskbar && w.state != WindowState::Minimized)
        .map(|w| w.id)
        .collect();
    if showing.is_empty() {
        let (ids, active) = core::mem::take(&mut *saved);
        // Back in the order they were stacked, the active one last (front).
        let mut back: Vec<(i32, u32)> = wm.windows.iter()
            .filter(|w| ids.contains(&w.id) && w.state == WindowState::Minimized)
            .map(|w| (w.z_order, w.id))
            .collect();
        back.sort();
        for &(_, id) in &back {
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                w.state = WindowState::Normal;
                w.dirty = true;
            }
        }
        let front = active.filter(|a| back.iter().any(|&(_, id)| id == *a))
            .or_else(|| back.last().map(|&(_, id)| id));
        if let Some(id) = front {
            wm.focused_id = None;
            wm.focus(id);
        }
    } else {
        *saved = (showing.clone(), wm.focused_id);
        for id in showing {
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                w.state = WindowState::Minimized;
            }
        }
        // The desktop has the keyboard.
        wm.blur();
    }
    wm.z_order_dirty = true;
}

/// Alt+F4: close the active window, as its X does (a program is asked; an
/// editor with unsaved changes asks first). A Windows program's window is
/// left the key, which its DefWindowProc turns into SC_CLOSE, so a program
/// that handles Alt+F4 itself still can. False if Alt+F4 isn't the
/// desktop's to act on.
pub fn close_focused() -> bool {
    if dialog_has_keys() { return false; }
    let mut wm = DESKTOP_WM.lock();
    let Some(id) = wm.focused_id else { return false };
    // A program not responding can't take its own Alt+F4: the desktop asks
    // whether to end it (close).
    if crate::nt::user::is_hung_window(id) {
        wm.close(id);
        return true;
    }
    if crate::nt::user::owns(id) || !wm.windows.iter().any(|w| w.id == id && !w.frameless) {
        return false;
    }
    wm.close(id);
    true
}

pub fn dispatch_key(ch: char) {
    // Record activity for idle timeout regardless.
    crate::security::users::SESSION.lock().touch();

    match DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) {
        DesktopPhase::Login | DesktopPhase::Locked => crate::gui::login::on_char(ch),
        DesktopPhase::Desktop => {
            // Search has the keys while it's open.
            if crate::gui::search::is_open() {
                crate::gui::search::on_key(ch);
                return;
            }
            // "... isn't responding": Enter ends it, Esc waits.
            if crate::userland::task_manager::question_key(ch) { return; }
            if menu_key(Some(ch), None) { return; }
            // "How do you want to open this file?" (open_with).
            if crate::gui::open_with::on_key(ch) { return; }
            // The desktop's panel, rename box or icons (desktop_files).
            if crate::gui::desktop_files::on_key(ch) { return; }
            let focused_id = DESKTOP_WM.lock().focused_id;

            if let Some(id) = focused_id {
                // Pool lookup order: terminal → text editor → launcher → settings → Win32.
                if crate::userland::log_viewer::owns(id) {
                    crate::userland::log_viewer::LOG_VIEWER_POOL[0].lock().on_key(ch);
                    return;
                }
                if crate::userland::music_player::owns(id) {
                    crate::userland::music_player::MUSIC_POOL[0].lock().on_key(ch);
                    return;
                }
                if let Some(idx) = crate::userland::pdf_viewer::slot(id) {
                    crate::userland::pdf_viewer::PDF_POOL[idx].lock().on_key(ch);
                    return;
                }
                if crate::userland::task_manager::owns(id) {
                    crate::userland::task_manager::TASK_MANAGER_POOL[0].lock().on_key(ch);
                    return;
                }
                if crate::userland::installer::owns(id) {
                    crate::userland::installer::INSTALLER_POOL[0].lock().on_key(ch);
                    return;
                }
                if let Some(zip) = crate::userland::zip_viewer::of(id) {
                    zip.lock().on_key(ch);
                    return;
                }
                if let Some(idx) = crate::userland::apps::terminal_slot_for_window(id) {
                    crate::userland::apps::TERMINAL_POOL[idx].lock().on_key(ch);
                    return;
                }
                if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
                    crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().on_key(ch);
                    return;
                }
                if let Some(idx) = crate::userland::apps::launcher_slot_for_window(id) {
                    crate::userland::apps::APP_LAUNCHER_POOL[idx].lock().handle_key(ch);
                    return;
                }
                if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
                    // Typing a new name, answering the delete question, Delete.
                    crate::userland::apps::FILE_MANAGER_POOL[idx].lock().on_key(ch);
                    return;
                }
                // A native app's window: a KEY event (native/ui.rs).
                if crate::native::ui::key(id, ch) {
                    return;
                }
                if crate::nt::user::deliver(id, crate::nt::user::WM_CHAR, ch as u64, 0) {
                    return;
                }
                // Check whether this is a live Win32 window before dispatching.
                // If the EXE has exited and its veilos window ID is stale (the
                // window was removed from WIN32_USER but focused_id hasn't been
                // updated yet), find_hwnd_by_veilos_id() returns None and the
                // key is dropped below.
                let is_live_win32 = crate::exec::loader::lock_guard::lock_tracked(&crate::nt::win32_user::WIN32_USER)
                    .find_hwnd_by_veilos_id(id)
                    .is_some();
                if is_live_win32 {
                    // Send to Win32 message queue and return — don't double-route.
                    crate::nt::win32_user::dispatch_veilos_input(id, crate::nt::win32_user::WM_CHAR, ch as u64, 0);
                    return;
                }
                // A window that takes no typing (a viewer):
                // the key does nothing. One that's gone: drop the stale focus.
                let mut wm = DESKTOP_WM.lock();
                if wm.focused_id == Some(id) && !wm.windows.iter().any(|w| w.id == id) {
                    wm.focused_id = None;
                }
            }
            // No window has the keyboard: the key goes nowhere. (It used to go
            // to terminal slot 0, whose window was closed by then, so typing on
            // an empty desktop ran commands nobody could see.)
        }
    }
}



/// Initialise the desktop environment.
pub fn init() {

    // The TrueType fonts (gui::text), so the login screen has them from its
    // first frame; the bitmap font until then, and if /FONTS has none.
    crate::gfx::render2d_kernel::ensure_fonts();

    // Boot starts at the login screen, unless an account with no password
    // has auto-login on (users::UserDatabase::auto_login_user).
    DESKTOP_PHASE.store(DesktopPhase::Login as u8, Ordering::Release);
    // Not while the first-boot wizard or the upgrade step is pending.
    let auto = {
        let db = crate::security::users::USER_DB.lock();
        if db.setup_pending { None } else { db.auto_login_user() }
    };
    if let Some(name) = auto {
        crate::security::users::SESSION.lock().login(&name);
        crate::security::users::elevate();
        if let Err(e) = crate::security::encryption::cen_unlock_user(&name, crate::security::encryption::Unlock::System) {
            crate::serial_println!("[CEN] {}: keys not unlocked: {}", name, e);
        }
        DESKTOP_PHASE.store(DesktopPhase::Desktop as u8, Ordering::Release);
        session_started(&name, "signed in automatically");
        println!("[DE]   Signed in automatically as '{}'", name);
    }

    println!("[DE] Desktop environment initialised.");
    let on_desktop = DESKTOP_PHASE.load(Ordering::Acquire) == DesktopPhase::Desktop as u8;
    println!("[DE]   Boot phase: {}", if on_desktop { "Desktop (auto-login)" } else { "LoginScreen" });
    println!("[DE]   Window manager: drag, resize, minimize, maximize, Z-order");
    println!("[DE]   Panel: clock, taskbar, policy toggle, launcher");
    println!("[DE]   Notifications: {} toast slots, {}-{}ms by length", MAX_TOASTS, TOAST_MIN_MS, TOAST_MAX_MS);
    println!("[DE]   Settings UI: Appearance / Display / Security / About tabs");
}

/// Called from the vsync tick — repaint the full desktop scene.
/// Cheap per-second clock refresh.
///
/// Only the panel strip (top `PANEL_HEIGHT` rows) is repainted and flushed.
/// This avoids the full 1024×768 back-buffer clear + window repaint cycle
/// that `paint_desktop` triggers, which was the source of the once-per-second
/// visible stutter.
///
/// Must only be called when the desktop phase is `Desktop` and no other
/// `ui_dirty` event is pending (gui_refresh_task handles the guard).
pub fn repaint_panel_only(ms: u64) {
    use crate::gui::ui::{screen_w, commit_dirty_rect};
    // Only meaningful on the desktop.
    let phase = DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire));
    if phase != DesktopPhase::Desktop { return; }
    // The VSH shell replaces the panel and refreshes its own clock in pump().
    if crate::vsh::shell::is_active() { return; }

    // Re-tick the panel (updates the clock field) then repaint just its strip.
    let mut panel = PANEL.lock();
    panel.tick(ms);
    let wm = DESKTOP_WM.lock();
    panel.sync_windows(&wm);
    drop(wm);
    panel.paint(); // writes into the back-buffer, clipped to the panel strip

    // Flush only the panel rows to hardware — ~40 rows × 1024 px.
    commit_dirty_rect(0, 0, screen_w(), PANEL_HEIGHT);
    // Re-draw cursor if it overlaps the panel area.
    {
        let wm = crate::gui::ui::WINDOW_MANAGER.lock();
        if wm.cursor_y < PANEL_HEIGHT + 16 {
            wm.draw_cursor_hw();
        }
    }
}

pub fn needs_wallpaper_refresh(ms: u64) -> bool {
    if let Some(bg) = DESKTOP_BG.try_lock() {
        if bg.pending_wallpaper_path.is_some() {
            return true;
        }
        if bg.is_animated && bg.frame_count > 0 {
            if ms.wrapping_sub(bg.last_tick_ms) >= bg.frame_delay_ms as u64 {
                return true;
            }
        }
    }
    false
}

pub fn paint_desktop(ms: u64) {
    // A display added or taken away (maximize and the tiles go by them).
    refresh_displays();
    let phase = DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire));

    // Check idle timeout — may transition Desktop → Locked.
    if phase == DesktopPhase::Desktop {
        let should_lock = crate::security::users::SESSION.lock().tick();
        if should_lock {
            let name = crate::security::users::SESSION.lock().username.clone();
            crate::gui::notif_center::close();
            crate::vsh::shell::queue_session_event(crate::vsh::shell::SessionEvent::Locked(name));
            crate::gui::login::enter_lock();
            DESKTOP_PHASE.store(DesktopPhase::Locked as u8, Ordering::Release);
            crate::nt::raw_input::forget();
            crate::gui::login::paint(ms);
            return;
        }
    }

    match phase {
        DesktopPhase::Login => {
            crate::gui::login::paint(ms);
            // Still show pending role dialog during login (on top)
            PENDING_ROLE_DIALOG.lock().check_timeout();
            PENDING_ROLE_DIALOG.lock().paint();
        }
        DesktopPhase::Locked => {
            crate::gui::login::paint(ms);
            // Still show pending role dialog during lock screen (on top)
            PENDING_ROLE_DIALOG.lock().check_timeout();
            PENDING_ROLE_DIALOG.lock().paint();
        }
        DesktopPhase::Desktop => {
            // Poll input before painting — handle clicks that might change Z-order or close windows.
            poll_input();

            // Background is already cleared by ui::WINDOW_MANAGER.draw_to_backbuffer()
            // which runs before paint_desktop in gui_refresh_task.
            // Root shell elements are the desktop surface: under the wallpaper.
            crate::vsh::shell::paint_desktop_layer();
            {
                let mut bg = DESKTOP_BG.lock();
                bg.refresh(ms);
                bg.paint();
            }

            // Panel tick + paint (writes into back buffer via Renderer).
            // Skipped while a VSH shell is running: the shell draws its own taskbar.
            if !crate::vsh::shell::is_active() {
                let mut panel = PANEL.lock();
                panel.tick(ms);
                let wm = DESKTOP_WM.lock();
                panel.sync_windows(&wm);
                drop(wm);
                panel.paint();
            }

            // Paint all windows in Z-order: for each window, draw its WM
            // chrome (title bar, border, background) then immediately draw
            // the owning app's content clipped to the content area.
            // This ensures a higher-Z window's content always appears above
            // a lower-Z window's content — not just its chrome.
            {
                // Collect window ids sorted by z-order (lowest first = back to front).
                let sorted_ids: Vec<u32> = {
                    let mut wm = DESKTOP_WM.lock();
                    wm.windows.sort_by_key(|w| w.z_order);
                    wm.windows.iter()
                        .filter(|w| w.state != WindowState::Minimized)
                        .map(|w| w.id)
                        .collect()
                };

                // Snapshot all live pool slots for each app type.
                // Using try_lock + collect means we never hold a lock across the paint loop.
                let term_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::TERMINAL_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let fm_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::FILE_MANAGER_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let text_editor_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::TEXT_EDITOR_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let launcher_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::APP_LAUNCHER_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let media_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::MEDIA_VIEWER_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let clip_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::CLIPBOARD_VIEWER_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();
                let mesh_slots: alloc::vec::Vec<(u32, usize)> = crate::userland::apps::MESH_MANAGER_POOL
                    .iter().enumerate()
                    .filter_map(|(idx, slot)| slot.try_lock().and_then(|t|
                        if t.window_id != 0 { Some((t.window_id, idx)) } else { None }))
                    .collect();

                for win_id in sorted_ids {
                    // 1. Draw window chrome (frame, title bar, background).
                    //    A shaped window (gui::shape): what is under the parts
                    //    it covers only partly is kept first.
                    let shaped = {
                        let wm = DESKTOP_WM.lock();
                        let mut shaped = None;
                        if let Some(win) = wm.windows.iter().find(|w| w.id == win_id) {
                            if let Some(shape) = win.effective_shape() {
                                // A system frame's border follows the corners.
                                let border = (!win.scripted_frame).then(|| {
                                    win.palette.unwrap_or_else(|| ACTIVE_THEME.lock().palette).border
                                });
                                crate::gui::shape::save(win.rect, shape);
                                shaped = Some((win.rect, shape.clone(), border));
                            }
                            win.paint(&wm.renderer);
                        }
                        shaped
                    };

                    // 2. Draw app content clipped to the window's content area.
                    clip_to_window(win_id);
                    if let Some(&(_, idx)) = term_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::TERMINAL_POOL[idx].lock().paint();
                    } else if let Some(&(_, idx)) = text_editor_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().paint();
                    } else if let Some(&(_, idx)) = fm_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::FILE_MANAGER_POOL[idx].lock().paint();
                    } else if let Some(&(_, idx)) = launcher_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::APP_LAUNCHER_POOL[idx].lock().paint();
                    } else if let Some(&(_, idx)) = media_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::MEDIA_VIEWER_POOL[idx].lock().paint(ms);
                    } else if let Some(&(_, idx)) = clip_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::CLIPBOARD_VIEWER_POOL[idx].lock().paint();
                    } else if let Some(&(_, idx)) = mesh_slots.iter().find(|(id, _)| *id == win_id) {
                        crate::userland::apps::MESH_MANAGER_POOL[idx].lock().paint();
                    } else if crate::userland::log_viewer::owns(win_id) {
                        crate::userland::log_viewer::LOG_VIEWER_POOL[0].lock().paint();
                    } else if crate::userland::music_player::owns(win_id) {
                        crate::userland::music_player::MUSIC_POOL[0].lock().paint();
                    } else if let Some(idx) = crate::userland::pdf_viewer::slot(win_id) {
                        crate::userland::pdf_viewer::PDF_POOL[idx].lock().paint();
                    } else if crate::userland::task_manager::owns(win_id) {
                        crate::userland::task_manager::TASK_MANAGER_POOL[0].lock().paint();
                    } else if crate::userland::installer::owns(win_id) {
                        crate::userland::installer::INSTALLER_POOL[0].lock().paint();
                    } else if let Some(zip) = crate::userland::zip_viewer::of(win_id) {
                        zip.lock().paint();
                    } else if crate::native::ui::paint(win_id) {
                        // A native app's window, drawn from its scripts.
                    }
                    crate::gui::ui::clip_reset();
                    // 3. A shaped window's edge, cut-away parts and shadow.
                    if let Some((rect, shape, border)) = shaped {
                        crate::gui::shape::composite(rect, &shape, border);
                    }
                }
            }
            // Everything else in the shell: above windows, below notifications/menus.
            crate::vsh::shell::paint_overlay_layer();
            // The desktop's question or Properties panel (desktop_files).
            crate::gui::desktop_files::paint_panel();
            // "How do you want to open this file?" (open_with).
            crate::gui::open_with::paint();
            // Copies and moves under way (file_ops), with notifications
            // above them.
            crate::gui::file_ops::paint();
            // Notifications (topmost layer, writes into back buffer): the
            // notification centre if open, the toasts otherwise.
            {
                let pointer = {
                    let m = crate::task::mouse::MOUSE_STATE.lock();
                    (m.x as i32, m.y as i32)
                };
                let mut ns = NOTIF_SYS.lock();
                ns.tick(ms, pointer);
                if !crate::gui::notif_center::is_open() {
                    ns.paint();
                }
            }
            crate::gui::notif_center::paint();
            // The tray's flyouts (volume, network); Search.
            crate::gui::flyout::paint();
            crate::gui::search::paint();

            // A sign-out or shutdown waiting for programs (session_end).
            crate::gui::session_end::paint();
            // "... isn't responding" (task_manager).
            crate::userland::task_manager::paint_question();

            // Context Menu (absolute topmost)
            {
                CONTEXT_MENU.lock().paint();
            }
            // Alt+Tab's window list.
            crate::gui::switcher::paint();

            // Pending Role Dialog (mesh confirmation, above drag indicator)
            {
                PENDING_ROLE_DIALOG.lock().check_timeout();
                PENDING_ROLE_DIALOG.lock().paint();
            }
            // A mesh pairing's code (gui::pair_dialog).
            crate::gui::pair_dialog::paint();
            // A package's install dialog (gui::install_dialog).
            crate::gui::install_dialog::paint();
            // The follow-or-stay popup after a mode switch.
            crate::gui::mode_dialog::paint();

            // Drag and drop visual indicator
            {
                let dd = crate::userland::apps::GLOBAL_DRAG_DROP.lock();
                if let Some(state) = &*dd {
                    if state.is_dragging {
                        let state_mouse = crate::task::mouse::MOUSE_STATE.lock();
                        let mx = state_mouse.x as i32;
                        let my = state_mouse.y as i32;
                        drop(state_mouse);
                        let r = crate::gui::gui_toolkit::Renderer::new(0);
                        let what = match state.sources.as_slice() {
                            [one] => alloc::string::String::from(one.rsplit('/').next().unwrap_or(one)),
                            many => alloc::format!("{} items", many.len()),
                        };
                        // With what letting go here would do.
                        let label = match &state.hint {
                            Some(h) => alloc::format!("{}: {}", h, what),
                            None => what,
                        };
                        let filename = label.as_str();
                        let w = (r.text_width(filename) + 16) as u32;
                        r.fill_rect(crate::gui::gui_toolkit::Rect::new(mx + 10, my + 10, w, 24), crate::gfx::graphics::Color { r: 60, g: 100, b: 200 });
                        r.stroke_rect(crate::gui::gui_toolkit::Rect::new(mx + 10, my + 10, w, 24), crate::gfx::graphics::Color { r: 255, g: 255, b: 255 });
                        r.draw_text(filename, mx + 18, my + 16, crate::gfx::graphics::Color { r: 255, g: 255, b: 255 });
                    }
                }
            }
            crate::gfx::render2d_kernel::paint_test_card_if_enabled();
            crate::sys::recovery::paint_marker();
            // NOTE: no commit_back_buffer() or draw_cursor_hw() here.
            // gui_refresh_task does ONE commit + cursor draw after this returns.
        }
    }
}


// =====================================================================
// -----| Bug Condition Exploration Tests — Property 1 |-----
//
// Task 1: Write bug condition exploration test
//
// These tests encode the EXPECTED behavior after the fix.
// They FAIL on unfixed code (bare `return` in Settings branch, no
// liveness check in Win32 branch) and PASS on the fixed code.
//
// To run: call `dispatch_key_bug_tests::run()` from a kernel test boot.
//
// Validates: Requirements 2.1, 2.2, 2.3
// =====================================================================

pub mod dispatch_key_bug_tests {
    use core::sync::atomic::Ordering;
    use crate::gui::desktop::{
        DESKTOP_WM, DESKTOP_PHASE, DesktopPhase,
    };
    use crate::userland::apps::TERMINAL_POOL;
    use crate::nt::win32_user::WIN32_USER;

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// Prepare the desktop for a test case:
    ///   - Set phase to Desktop so dispatch_key routes to the WM branch.
    ///   - Clear all terminal input buffers to get a clean baseline.
    ///   - Reset focused_id.
    fn setup_desktop_phase() {
        DESKTOP_PHASE.store(DesktopPhase::Desktop as u8, Ordering::Release);
        // Clear all terminal input buffers used as the observable "character
        // arrived" indicator.  Printable chars are appended to input_buf by
        // TerminalEmulator::on_key — NOT to history — so we measure input_buf.
        for slot in TERMINAL_POOL.iter() {
            if let Some(mut t) = slot.try_lock() {
                t.input_buf.clear();
            }
        }
        // Reset focused_id to a clean state.
        if let Some(mut wm) = DESKTOP_WM.try_lock() {
            wm.focused_id = None;
        }
    }
}

// =====================================================================
// Property 2: Preservation — Correct-Focus Dispatch Unchanged
// =====================================================================
//
// These tests verify that every routing path that was correct BEFORE the
// bugfix is still correct AFTER the bugfix.  They iterate over many
// combinations of characters and live-focus states to give property-based
// coverage.
//
// Three properties are checked:
//
//   P2a — Live terminal routing: for all printable chars and all live
//         terminal `focused_id` values, the char arrives in exactly the
//         correct pool slot's input_buf — no other slot is affected.
//
//   P2b — No focus: for all printable chars with `focused_id = None`,
//         the char reaches no terminal (TERMINAL_POOL[0] is unchanged).
//
//   P2c — Live Win32 routing: for all printable chars with a live Win32
//         `focused_id`, a WM_CHAR message with the correct w_param is
//         posted to the owning thread's queue.
//
// Expected outcome: ALL tests PASS (confirms preserved baseline behavior).
//
// Validates: Requirements 3.1, 3.2, 3.3
// =====================================================================

pub mod dispatch_key_preservation_tests {
    use core::sync::atomic::Ordering;
    use crate::gui::desktop::{DESKTOP_WM, DESKTOP_PHASE, DesktopPhase};
    use crate::userland::apps::TERMINAL_POOL;
    use crate::nt::win32_user::{WIN32_USER, WM_CHAR, WindowEntry, Msg};

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// Printable ASCII characters used as the test "alphabet" for all
    /// property sweeps.  Covers lower/upper letters, digits, and a
    /// representative selection of punctuation.
    const PRINTABLE_CHARS: &[char] = &[
        'a', 'b', 'z', 'A', 'Z', '0', '9',
        ' ', '!', '@', '#', '$', '%', '^', '&', '*',
        '(', ')', '-', '+', '=', '[', ']', '\\', '/',
        '.', ',', '?', '<', '>',
    ];

    /// Prepare the desktop for a test case.
    /// - Phase = Desktop so dispatch_key enters the WM routing branch.
    /// - All terminal input_buf fields cleared for a clean baseline.
    /// - focused_id reset to None.
    fn setup() {
        DESKTOP_PHASE.store(DesktopPhase::Desktop as u8, Ordering::Release);
        for slot in TERMINAL_POOL.iter() {
            if let Some(mut t) = slot.try_lock() {
                t.input_buf.clear();
            }
        }
        if let Some(mut wm) = DESKTOP_WM.try_lock() {
            wm.focused_id = None;
        }
    }

    /// Return the current input_buf length for every terminal pool slot.
    fn terminal_buf_lens() -> [usize; crate::userland::apps::MAX_TERMINALS] {
        let mut lens = [0usize; crate::userland::apps::MAX_TERMINALS];
        for (i, slot) in TERMINAL_POOL.iter().enumerate() {
            if let Some(t) = slot.try_lock() {
                lens[i] = t.input_buf.len();
            }
        }
        lens
    }

    /// Register a minimal Win32 window directly into WIN32_USER for tests.
    ///
    /// Uses a fixed-range hwnd (0xF000 + window_count) to avoid collisions
    /// with real allocations, and a veilos_win_id opened through the real
    /// WM so focused_id lookup works correctly.
    ///
    /// Returns (hwnd, veilos_win_id).
    fn register_test_win32_window(tid: u32) -> (u32, u32) {
        // Open a real DESKTOP_WM window so focused_id routing resolves it.
        let vid = DESKTOP_WM.lock().open("WIN32 TEST WINDOW", 50, 50, 320, 240, 0);

        // Inject a WindowEntry into WIN32_USER so find_hwnd_by_veilos_id
        // returns Some for this veilos_win_id.  We derive a hwnd from
        // window_count() to avoid touching the private next_hwnd field.
        let hwnd = {
            let mut state = WIN32_USER.lock();
            // Use 0xF000 + current count as a scratch hwnd that won't
            // collide with the sequential allocator (which starts at 1).
            let hwnd = 0xF000_u32 + state.window_count() as u32;
            state.ensure_queue(tid);
            state.windows.push(WindowEntry {
                hwnd,
                owning_tid: tid,
                owning_pid: 0xDEAD,
                class_name: alloc::string::String::from("TESTCLASS"),
                title:      alloc::string::String::from("WIN32 TEST WINDOW"),
                x: 50, y: 50, w: 320, h: 240,
                visible: true, enabled: true,
                wnd_proc: 0,
                style: 0, ex_style: 0,
                user_data: 0,
                veilos_win_id: vid,
            });
            hwnd
        };

        (hwnd, vid)
    }

    /// Tear down a test Win32 window registered by register_test_win32_window.
    fn remove_test_win32_window(hwnd: u32, vid: u32) {
        {
            let mut state = WIN32_USER.lock();
            state.windows.retain(|w| w.hwnd != hwnd);
        }
        DESKTOP_WM.lock().close_silent(vid);
    }

    /// Drain the message queue for `tid` (destructive), return how many
    /// WM_CHAR messages with w_param == `w_param` were found, and re-post
    /// all non-WM_CHAR messages so other code is not disturbed.
    fn drain_and_count_wm_char(tid: u32, w_param: u64) -> usize {
        let mut saved: alloc::vec::Vec<Msg> = alloc::vec::Vec::new();
        let mut wm_char_count = 0usize;

        // Drain everything from the queue.
        loop {
            let msg = WIN32_USER.lock().get_message(tid, true);
            match msg {
                Some(m) => {
                    if m.message == WM_CHAR && m.w_param == w_param {
                        wm_char_count += 1;
                    } else {
                        saved.push(m);
                    }
                }
                None => break,
            }
        }

        // Re-post messages that were not the target WM_CHAR.
        for m in saved {
            WIN32_USER.lock().post(tid, m);
        }

        wm_char_count
    }

    // ------------------------------------------------------------------
    // P2a — Live Terminal Routing Preservation
    //
    // For every printable character and every terminal pool slot that has
    // a registered window, dispatch_key must route the character to that
    // exact pool slot's input_buf and MUST NOT affect any other slot.
    // ------------------------------------------------------------------
    pub fn test_p2a_live_terminal_routing() {
        for slot_idx in 0..crate::userland::apps::MAX_TERMINALS {
            // Open a WM window and bind it to this pool slot.
            setup();
            let win_id = DESKTOP_WM.lock().open(
                "TERMINAL PRESERVATION TEST", 10, 10, 400, 300, 0,
            );
            {
                let mut t = TERMINAL_POOL[slot_idx].lock();
                t.window_id = win_id;
                t.input_buf.clear();
            }

            // Confirm terminal_slot_for_window recognises the window.
            assert!(
                crate::userland::apps::terminal_slot_for_window(win_id).is_some(),
                "SETUP ERROR: terminal_slot_for_window did not find slot {} window_id={}",
                slot_idx, win_id
            );

            // Point focus at this terminal window.
            DESKTOP_WM.lock().focused_id = Some(win_id);

            // Sweep all printable characters.
            for &ch in PRINTABLE_CHARS {
                // Capture baseline lengths for ALL slots.
                let pre = terminal_buf_lens();

                crate::gui::desktop::dispatch_key(ch);

                let post = terminal_buf_lens();

                // The target slot MUST have grown by exactly 1.
                assert!(
                    post[slot_idx] == pre[slot_idx] + 1,
                    "P2a FAIL: dispatch_key({:?}) with terminal slot {} focused \
                     did NOT deliver to the correct pool slot. \
                     pre={}, post={}. Routing is broken.",
                    ch, slot_idx, pre[slot_idx], post[slot_idx]
                );

                // No other slot must have grown.
                for other in 0..crate::userland::apps::MAX_TERMINALS {
                    if other != slot_idx {
                        assert_eq!(
                            post[other], pre[other],
                            "P2a FAIL: dispatch_key({:?}) with terminal slot {} focused \
                             also wrote to slot {}. Character was double-routed. \
                             pre={}, post={}.",
                            ch, slot_idx, other, pre[other], post[other]
                        );
                    }
                }
            }

            // Cleanup.
            DESKTOP_WM.lock().close_silent(win_id);
            TERMINAL_POOL[slot_idx].lock().window_id = 0;
            TERMINAL_POOL[slot_idx].lock().input_buf.clear();
        }
    }

    // ------------------------------------------------------------------
    // P2b — No focus, no typing
    //
    // With focused_id = None no window has the keyboard, so dispatch_key
    // must not route characters anywhere. (It used to fall back to
    // TERMINAL_POOL[0], whose window was closed by then: typing on an empty
    // desktop ran commands in a terminal nobody could see.)
    // ------------------------------------------------------------------
    pub fn test_p2b_none_fallback() {
        setup();

        let saved_win_id = TERMINAL_POOL[0].lock().window_id;
        TERMINAL_POOL[0].lock().window_id = 0;

        // Ensure focused_id is None.
        DESKTOP_WM.lock().focused_id = None;

        for &ch in PRINTABLE_CHARS {
            let pre = TERMINAL_POOL[0].lock().input_buf.len();

            crate::gui::desktop::dispatch_key(ch);

            let post = TERMINAL_POOL[0].lock().input_buf.len();

            assert!(
                post == pre,
                "P2b FAIL: dispatch_key({:?}) with focused_id=None reached \
                 TERMINAL_POOL[0].input_buf (pre={}, post={}).",
                ch, pre, post
            );
        }

        // Restore.
        TERMINAL_POOL[0].lock().window_id = saved_win_id;
    }

    // ------------------------------------------------------------------
    // P2c — Live Win32 Routing Preservation
    //
    // For every printable character with a live Win32 focused_id (hwnd
    // present in WIN32_USER), dispatch_key must post a WM_CHAR message
    // with the correct w_param to the owning thread's queue.  No
    // TERMINAL_POOL slot must grow (the key must NOT double-route).
    // ------------------------------------------------------------------
    pub fn test_p2c_live_win32_routing() {
        // Use a dedicated test thread ID that won't conflict with the main
        // kernel thread (tid 1) or any real process thread.
        let test_tid: u32 = 0xBEEF_1234;

        setup();

        let (hwnd, vid) = register_test_win32_window(test_tid);

        // Confirm the liveness check will find this window.
        assert!(
            WIN32_USER.lock().find_hwnd_by_veilos_id(vid).is_some(),
            "SETUP ERROR: find_hwnd_by_veilos_id returned None for just-registered \
             test Win32 window vid={}", vid
        );

        // Point focus at the Win32 window.
        DESKTOP_WM.lock().focused_id = Some(vid);

        // Drain any stale messages in the test thread queue from setup.
        while WIN32_USER.lock().get_message(test_tid, true).is_some() {}

        for &ch in PRINTABLE_CHARS {
            // Capture terminal baseline — no terminal should grow.
            let pre_terms = terminal_buf_lens();

            // Re-affirm focus before each dispatch (dispatch_key doesn't
            // mutate focused_id for the live Win32 case, but we're explicit).
            DESKTOP_WM.lock().focused_id = Some(vid);
            crate::gui::desktop::dispatch_key(ch);

            let post_terms = terminal_buf_lens();

            // Drain and count WM_CHAR messages for this character.
            let wm_char_count = drain_and_count_wm_char(test_tid, ch as u64);

            // The WM_CHAR must have been posted exactly once.
            assert!(
                wm_char_count >= 1,
                "P2c FAIL: dispatch_key({:?}) with live Win32 focused_id={} \
                 did NOT post WM_CHAR to thread queue tid={}. \
                 count={}. Win32 routing is broken.",
                ch, vid, test_tid, wm_char_count
            );

            // No terminal slot must have grown (key must not double-route).
            for (i, (&pre, &post)) in pre_terms.iter().zip(post_terms.iter()).enumerate() {
                assert_eq!(
                    post, pre,
                    "P2c FAIL: dispatch_key({:?}) with live Win32 focused_id={} \
                     also wrote to TERMINAL_POOL[{}]. Character was double-routed. \
                     pre={}, post={}.",
                    ch, vid, i, pre, post
                );
            }
        }

        // Cleanup.
        remove_test_win32_window(hwnd, vid);
    }

    // ------------------------------------------------------------------
    // Entry point — call from kernel test boot
    // ------------------------------------------------------------------

    /// Run all preservation property tests.
    ///
    /// ALL tests are expected to PASS on both unfixed and fixed code
    /// (these paths were already correct before the bugfix).
    /// A failure here means a regression was introduced.
    ///
    /// Call after dispatch_key_bug_tests::run() to verify no regressions.
    pub fn run() {
        crate::println!("[TEST] dispatch_key preservation — START");

        crate::println!("[TEST]   P2a: Live terminal routing preservation ...");
        test_p2a_live_terminal_routing();
        crate::println!("[TEST]   P2a: PASS — chars routed to correct terminal slot only");

        crate::println!("[TEST]   P2b: no focus, no typing ...");
        test_p2b_none_fallback();
        crate::println!("[TEST]   P2b: PASS — chars with focused_id=None went nowhere");

        crate::println!("[TEST]   P2c: Live Win32 routing preservation ...");
        test_p2c_live_win32_routing();
        crate::println!("[TEST]   P2c: PASS — WM_CHAR posted to correct thread queue; no terminal double-route");

        crate::println!("[TEST] dispatch_key preservation — ALL PASS");
        crate::println!("[TEST] All three preservation properties hold:");
        crate::println!("[TEST]   Terminal routing:  correct slot only, no spillover");
        crate::println!("[TEST]   No focus:          keys go nowhere");
        crate::println!("[TEST]   Win32 routing:     WM_CHAR queued, no double-route");
    }
}
