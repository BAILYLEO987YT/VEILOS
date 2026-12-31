// -----| VEILOS Native Applications |-----
//
// Phase 9 roadmap items implemented here:
//
//   [x] File manager
//   [x] Terminal emulator
//   [x] App launcher
//   [x] Settings app (UI backed by desktop.rs SettingsApp)

#![allow(dead_code)]

use alloc::vec::Vec;
use alloc::string::String;
use spin::Mutex;
use crate::println;
use crate::fs::vfs::VFS;
use crate::gfx::graphics::Color;
use crate::gui::desktop::{DESKTOP_WM, notify, NotifCategory};
use crate::gui::look::{self, Kind};
use crate::gui::gui_toolkit::{Renderer, Rect, ACTIVE_THEME};
use crate::task::command_line;

// =====================================================================
// -----| Text Editor |-----
// =====================================================================

// -----| Scrolling |-----

pub(crate) const BAR_W: i32 = 12;
const MIN_THUMB: i32 = 20;
const WHEEL_ROWS: i32 = 3;

/// The part of a window that scrolls, and the track beside it.
#[derive(Clone, Copy)]
pub(crate) struct ScrollArea {
    pub right: i32,
    pub y: i32,
    pub h: u32,
    /// Whole rows that fit, at least one.
    pub rows: usize,
}

/// An app whose content is longer than its window: the wheel, and a scroll bar
/// that can be dragged and clicked. Scrolling is in whole rows; `top` is the
/// first on show, kept in range there as the window can grow and the content
/// can shrink after scrolling.
pub(crate) trait Scrollable {
    fn window_id(&self) -> u32;
    fn area(&self, win: Rect) -> ScrollArea;
    fn total(&self) -> usize;
    fn raw_top(&self) -> usize;
    fn set_top(&mut self, top: usize, max: usize);
    /// The thumb being dragged: where in it the pointer took hold.
    fn grab(&self) -> Option<i32>;
    fn set_grab(&mut self, grab: Option<i32>);

    fn max_top(&self, rows: usize) -> usize {
        self.total().saturating_sub(rows)
    }
    fn top(&self, rows: usize) -> usize {
        self.raw_top().min(self.max_top(rows))
    }
    /// The thumb's top and height, if the content needs a bar.
    fn thumb(&self, a: ScrollArea) -> Option<(i32, i32)> {
        let total = self.total();
        let max = self.max_top(a.rows);
        if max == 0 {
            return None;
        }
        let track = a.h as i32;
        let h = (track as i64 * a.rows as i64 / total as i64).max(MIN_THUMB as i64).min(track as i64) as i32;
        Some((a.y + ((track - h) as i64 * self.top(a.rows) as i64 / max as i64) as i32, h))
    }
    /// Positive goes towards the end.
    fn scroll_rows(&mut self, by: i32, rows: usize) {
        let max = self.max_top(rows);
        let to = (self.top(rows) as i64 + by as i64).clamp(0, max as i64);
        self.set_top(to as usize, max);
    }
    /// The thumb's top moved to `y`.
    fn drag_thumb(&mut self, a: ScrollArea, y: i32) {
        let max = self.max_top(a.rows);
        let Some((_, h)) = self.thumb(a) else { return };
        let span = (a.h as i32 - h).max(1) as i64;
        let at = ((y - a.y) as i64).clamp(0, span);
        self.set_top(((at * max as i64 + span / 2) / span) as usize, max);
    }
    /// A click at (x, y): true if the scroll bar took it, the thumb to drag or
    /// the track to go a page.
    fn bar_click(&mut self, a: ScrollArea, x: i32, y: i32) -> bool {
        let Some((thumb_y, thumb_h)) = self.thumb(a) else { return false };
        if x < a.right - BAR_W || y < a.y || y >= a.y + a.h as i32 {
            return false;
        }
        if y >= thumb_y && y < thumb_y + thumb_h {
            self.set_grab(Some(y - thumb_y));
        } else {
            let page = a.rows as i32;
            self.scroll_rows(if y < thumb_y { -page } else { page }, a.rows);
        }
        true
    }
    fn draw_bar(&self, r: &Renderer, a: ScrollArea, track: Color, thumb: Color, held: Color) {
        let Some((y, h)) = self.thumb(a) else { return };
        let x = a.right - BAR_W;
        r.fill_rect(Rect::new(x, a.y, BAR_W as u32, a.h), track);
        r.fill_rect(Rect::new(x + 2, y, BAR_W as u32 - 4, h as u32), if self.grab().is_some() { held } else { thumb });
    }
}

fn wheel_in<T: Scrollable>(pool: &[Mutex<T>], id: u32, rect: Rect, by: i32) -> bool {
    for slot in pool {
        if let Some(mut app) = slot.try_lock() {
            if app.window_id() == id {
                let rows = app.area(rect).rows;
                app.scroll_rows(by, rows);
                return true;
            }
        }
    }
    false
}

fn drag_in<T: Scrollable>(pool: &[Mutex<T>], y: i32, left: bool) {
    for slot in pool {
        let Some(mut app) = slot.try_lock() else { continue };
        let Some(grab) = app.grab() else { continue };
        if !left {
            app.set_grab(None);
            continue;
        }
        let id = app.window_id();
        let rect = DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect));
        if let Some(rect) = rect {
            let a = app.area(rect);
            app.drag_thumb(a, y - grab);
        }
    }
}

fn click_in<T: Scrollable>(pool: &[Mutex<T>], id: u32, rect: Rect, x: i32, y: i32) -> bool {
    for slot in pool {
        if let Some(mut app) = slot.try_lock() {
            if app.window_id() == id {
                let a = app.area(rect);
                return app.bar_click(a, x, y);
            }
        }
    }
    false
}

/// The wheel and scroll bar thumbs, from the input poll. May run in the timer
/// interrupt: try_lock only, and nothing is held across the two kinds.
pub fn scroll_pointer(x: i32, y: i32, left: bool, wheel: i32) {
    if wheel != 0 {
        let under = DESKTOP_WM.try_lock().and_then(|wm| {
            let id = wm.content_at(x, y)?;
            let rect = wm.windows.iter().find(|w| w.id == id)?.rect;
            Some((id, rect))
        });
        if let Some((id, rect)) = under {
            let by = wheel * WHEEL_ROWS;
            // Logs' details pane scrolls by itself.
            let details = crate::userland::log_viewer::owns(id)
                && crate::userland::log_viewer::LOG_VIEWER_POOL[0].try_lock().is_some_and(|mut lv| lv.wheel_details(rect, x, y, by));
            let scrolled = details
                || crate::userland::pdf_viewer::wheel(id, wheel)
                || wheel_in(&FILE_MANAGER_POOL, id, rect, by)
                || wheel_in(&TEXT_EDITOR_POOL, id, rect, by)
                || wheel_in(&TERMINAL_POOL, id, rect, by)
                || wheel_in(&CLIPBOARD_VIEWER_POOL, id, rect, by)
                || wheel_in(&crate::userland::log_viewer::LOG_VIEWER_POOL, id, rect, by)
                || wheel_in(&crate::userland::music_player::MUSIC_POOL, id, rect, by)
                || wheel_in(&crate::userland::task_manager::TASK_MANAGER_POOL, id, rect, by)
                || wheel_in(&crate::userland::zip_viewer::ZIP_VIEWER_POOL, id, rect, by)
                || wheel_in(&crate::userland::installer::INSTALLER_POOL, id, rect, by);
            if scrolled {
                crate::gui::damage::window(id);
            }
        }
    }
    drag_in(&FILE_MANAGER_POOL, y, left);
    for slot in &TEXT_EDITOR_POOL {
        let Some(mut ed) = slot.try_lock() else { continue };
        if !ed.selecting { continue; }
        let id = ed.window_id;
        let rect = if left {
            match DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect)) {
                Some(r) => r,
                None => continue,
            }
        } else {
            Rect::new(0, 0, 0, 0) // Not used once the button is up.
        };
        // (The pointer may be standing still: the drag scrolls the text.)
        if ed.drag_select(rect, x, y, left) {
            crate::gui::damage::window(id);
        }
    }
    drag_in(&TERMINAL_POOL, y, left);
    for slot in &TERMINAL_POOL {
        let Some(mut term) = slot.try_lock() else { continue };
        if !term.selecting { continue; }
        let id = term.window_id;
        let rect = if left {
            match DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect)) {
                Some(r) => Some(r),
                None => continue,
            }
        } else {
            None
        };
        if term.drag_select(rect, x, y) {
            crate::gui::damage::window(id);
        }
    }
    drag_in(&CLIPBOARD_VIEWER_POOL, y, left);
    drag_in(&crate::userland::log_viewer::LOG_VIEWER_POOL, y, left);
    drag_in(&crate::userland::music_player::MUSIC_POOL, y, left);
    crate::userland::music_player::drag(x, left);
    drag_in(&crate::userland::pdf_viewer::PDF_POOL, y, left);
    crate::userland::pdf_viewer::drag(x, y, left);
    drag_in(&crate::userland::task_manager::TASK_MANAGER_POOL, y, left);
    drag_in(&crate::userland::installer::INSTALLER_POOL, y, left);
    drag_in(&crate::userland::zip_viewer::ZIP_VIEWER_POOL, y, left);
}

/// A click in a window's content: true if a scroll bar took it.
pub fn scroll_bar_click(id: u32, x: i32, y: i32) -> bool {
    let Some(rect) = DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect)) else { return false };
    click_in(&FILE_MANAGER_POOL, id, rect, x, y)
        || click_in(&TEXT_EDITOR_POOL, id, rect, x, y)
        || click_in(&TERMINAL_POOL, id, rect, x, y)
        || click_in(&CLIPBOARD_VIEWER_POOL, id, rect, x, y)
        || click_in(&crate::userland::log_viewer::LOG_VIEWER_POOL, id, rect, x, y)
        || click_in(&crate::userland::music_player::MUSIC_POOL, id, rect, x, y)
        || click_in(&crate::userland::pdf_viewer::PDF_POOL, id, rect, x, y)
        || click_in(&crate::userland::task_manager::TASK_MANAGER_POOL, id, rect, x, y)
        || click_in(&crate::userland::installer::INSTALLER_POOL, id, rect, x, y)
        || click_in(&crate::userland::zip_viewer::ZIP_VIEWER_POOL, id, rect, x, y)
}

pub use crate::userland::text_editor::TextEditorState;

/// Security Mode to Performance Mode (asked for: it relaxes protections) or
/// back (the launcher's Policy Toggle, and search).
pub fn toggle_policy_mode() {
    let mode = crate::security::policy::POLICY.lock().get_mode();
    // Performance relaxes protections: policy.switch only
    // (users::authorize locks SESSION and USER_DB, so
    // POLICY is not held across it).
    if mode == crate::security::policy::PolicyMode::Security {
        if let Err(e) = crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
            notify(NotifCategory::Warning, "Mode not changed", e);
            return;
        }
    }
    let mut pol = crate::security::policy::POLICY.lock();
    match pol.get_mode() {
        crate::security::policy::PolicyMode::Security => {
            pol.set_mode(crate::security::policy::PolicyMode::Performance);
            drop(pol);
            crate::security::access::seclog("switched to Performance Mode");
            notify(NotifCategory::Warning, "Mode changed", "Switched to Performance");
        }
        crate::security::policy::PolicyMode::Performance => {
            pol.set_mode(crate::security::policy::PolicyMode::Security);
            drop(pol);
            crate::security::access::seclog("switched to Security Mode");
            notify(NotifCategory::Success, "Mode changed", "Switched to Security");
        }
    }
}


/// Every slot of an app's pool is in use: close the window just opened for
/// it and say so. (Taking over slot 0 instead used to put the new window's
/// contents in an open one: an unsaved file, a running console program.)
fn pool_full(id: u32, what: &str) -> Option<(u32, usize)> {
    crate::gui::desktop::DESKTOP_WM.lock().close_silent(id);
    notify(NotifCategory::Warning, what, "Too many open: close one first");
    None
}

/// The most Text Editors open at once.
pub const MAX_TEXT_EDITORS: usize = 16;
pub static TEXT_EDITOR_POOL: [Mutex<TextEditorState>; MAX_TEXT_EDITORS] =
    [const { Mutex::new(TextEditorState::new_const()) }; MAX_TEXT_EDITORS];

pub fn open_text_editor(x: i32, y: i32, w: u32, h: u32, z: u32, path: &str) -> Option<(u32, usize)> {
    let id = crate::gui::desktop::DESKTOP_WM.lock().open_cascaded("editor", &TextEditorState::title_of(path, false), x, y, w, h, z);
    let live_ids: alloc::vec::Vec<u32> = {
        crate::gui::desktop::DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect()
    };

    for (idx, slot) in TEXT_EDITOR_POOL.iter().enumerate() {
        if let Some(mut ed) = slot.try_lock() {
            if ed.window_id == 0 || !live_ids.contains(&ed.window_id) {
                *ed = TextEditorState::new_const();
                ed.take_defaults();
                ed.window_id = id;
                ed.path = String::from(path);
                EDITOR_WINDOWS[idx].store(id, core::sync::atomic::Ordering::Release);
                return Some((id, idx));
            }
        }
    }
    pool_full(id, "Text editors")
}

/// Each editor slot's window, readable without its lock (DesktopWindowManager
/// ::close runs from the pointer, maybe in the timer interrupt, while an
/// editor is being drawn).
static EDITOR_WINDOWS: [core::sync::atomic::AtomicU32; MAX_TEXT_EDITORS] = [const { core::sync::atomic::AtomicU32::new(0) }; MAX_TEXT_EDITORS];

/// Window `id` is to close (its X): true unless it's a Text Editor with
/// unsaved changes, which asks first and closes itself once answered, or
/// one busy right now (the click can be tried again; its text isn't lost).
pub fn text_editor_may_close(id: u32) -> bool {
    use core::sync::atomic::Ordering;
    let Some(idx) = EDITOR_WINDOWS.iter().position(|w| id != 0 && w.load(Ordering::Acquire) == id) else { return true };
    match TEXT_EDITOR_POOL[idx].try_lock() {
        Some(mut ed) if ed.window_id == id => ed.may_close(),
        Some(_) => true,
        None => false,
    }
}

/// The Text Editors with unsaved changes, as (window id, title), for a
/// sign-out or shutdown (session_end).
pub fn unsaved_editors() -> Vec<(u32, String)> {
    let live: Vec<u32> = DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect();
    TEXT_EDITOR_POOL.iter()
        .map(|slot| slot.lock())
        .filter(|ed| ed.modified && ed.window_id != 0 && live.contains(&ed.window_id))
        .map(|ed| (ed.window_id, TextEditorState::title_of(&ed.path, true)))
        .collect()
}

/// A sign-out or shutdown asks editor window `id` about its unsaved
/// changes: the question shows (unless it's being answered) and the window
/// comes to the front.
pub fn ask_editor_to_save(id: u32) {
    let Some(idx) = EDITOR_WINDOWS.iter().position(|w| w.load(core::sync::atomic::Ordering::Acquire) == id) else { return };
    let asked_now = {
        let mut ed = TEXT_EDITOR_POOL[idx].lock();
        ed.window_id == id && !ed.answering() && !ed.may_close()
    };
    if asked_now {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
            w.unminimize();
            w.dirty = true;
        }
        wm.focus(id);
    }
}

/// Is (x, y), in window `id` (its frame `rect`), on text that can be typed
/// in or selected, for the pointer's I-beam (gui::pointer)? None if the
/// app is busy right now.
pub fn pointer_over_text(id: u32, rect: Rect, x: i32, y: i32) -> Option<bool> {
    use core::sync::atomic::Ordering;
    // Over the scroll bar, if the content has one.
    fn on_bar<T: Scrollable>(app: &T, a: ScrollArea, x: i32, y: i32) -> bool {
        app.thumb(a).is_some() && x >= a.right - BAR_W && y >= a.y && y < a.y + a.h as i32
    }
    if let Some(idx) = EDITOR_WINDOWS.iter().position(|w| w.load(Ordering::Acquire) == id) {
        let ed = TEXT_EDITOR_POOL[idx].try_lock()?;
        if ed.window_id != id || ed.ask_close {
            return Some(false);
        }
        let a = ed.area(rect);
        if y >= a.y {
            return Some(y < a.y + a.h as i32 && !on_bar(&*ed, a, x, y));
        }
        // The header's path while Save as types there; the find bar's
        // boxes.
        return Some(ed.over_text_box(rect, x, y));
    }
    for slot in TERMINAL_POOL.iter() {
        let Some(term) = slot.try_lock() else { continue };
        if term.window_id != id {
            continue;
        }
        if term.hosted.is_some() {
            if term.text_at.is_some_and(|a| a.contains(x, y)) {
                return Some(true);
            }
            continue;
        }
        // The output (selectable) and the command line.
        let a = term.area(rect);
        return Some(y >= a.y && !on_bar(&*term, a, x, y));
    }
    if crate::userland::log_viewer::owns(id) {
        return Some(crate::userland::log_viewer::LOG_VIEWER_POOL[0].try_lock()?.over_text(rect, x, y));
    }
    if let Some(idx) = crate::userland::pdf_viewer::slot(id) {
        return Some(crate::userland::pdf_viewer::PDF_POOL[idx].try_lock()?.over_text(rect, x, y));
    }
    if let Some(zip) = crate::userland::zip_viewer::of(id) {
        return Some(zip.try_lock()?.over_text(rect, x, y));
    }
    if let Some(idx) = fm_slot_for_window(id) {
        let fm = FILE_MANAGER_POOL[idx].try_lock()?;
        if fm.pick_name_rect(rect).contains(x, y) || fm.path_rect(rect).contains(x, y) && fm.crumb_at(rect, x, y).is_none() {
            return Some(true);
        }
        let list = fm.area(rect);
        let lw = fm.list_win(rect);
        let renaming = fm.rename.is_some()
            && fm.rename_row().and_then(|row| fm.rename_rect(lw, &list, row)).is_some_and(|f| f.contains(x, y));
        return Some(renaming);
    }
    Some(false)
}

pub fn text_editor_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in TEXT_EDITOR_POOL.iter().enumerate() {
        if let Some(ed) = slot.try_lock() {
            if ed.window_id == id { return Some(idx); }
        }
    }
    None
}

// =====================================================================
// -----| Media Viewer |-----
// =====================================================================

pub struct MediaViewer {
    pub window_id:    u32,
    pub path:         String,
    pub media_data:   Vec<u8>,
    // -----| animation / video state |-----
    pub gif_frames:   Option<Vec<crate::gfx::gif_decoder::GifFrame>>,
    pub static_pixels: Option<(i32, i32, usize, Vec<u8>)>, // (w, h, channels, pixels)
    pub current_frame: u32,
    pub frame_count:   u32,
    pub frame_delay_ms: u16,   // per-frame delay (GIF) or derived from FPS (VMV)
    pub last_tick_ms:  u64,    // timestamp of last frame advance
    pub is_animated:   bool,
}

impl MediaViewer {
    pub const fn new() -> Self {
        Self {
            window_id: 0,
            path: String::new(),
            media_data: Vec::new(),
            gif_frames: None,
            static_pixels: None,
            current_frame: 0,
            frame_count: 0,
            frame_delay_ms: 100,
            last_tick_ms: 0,
            is_animated: false,
        }
    }

    /// Call this after loading media_data to pre-decode animated formats.
    pub fn prepare(&mut self) {
        let upper = self.path.to_uppercase();
        if upper.ends_with(".GIF") {
            if let Some(decoded) = crate::gfx::gif_decoder::decode_gif(&self.media_data, crate::mm::allocator::heap_size() / 16) {
                if !decoded.complete {
                    crate::serial_println!("[MEDIA] {}: only its first {} frames fit in memory", self.path, decoded.frames.len());
                }
                self.frame_count = decoded.frames.len() as u32;
                self.is_animated = self.frame_count > 1;
                if self.is_animated {
                    // Use the first frame's delay; fall back to 100ms
                    self.frame_delay_ms = if decoded.frames[0].delay_ms > 0 {
                        decoded.frames[0].delay_ms
                    } else {
                        100
                    };
                }
                self.gif_frames = Some(decoded.frames);
            }
        } else if upper.ends_with(".VMV") {
            if let Some((_, _, fps, fc, _)) = crate::gui::ui::vmv_parse_header(&self.media_data) {
                self.frame_count = fc;
                self.is_animated = fc > 1;
                self.frame_delay_ms = if fps > 0 { 1000 / fps } else { 33 }; // default ~30fps
            }
        } else if upper.ends_with(".JPG") || upper.ends_with(".JPEG") {
            self.static_pixels = crate::gui::ui::decode_jpeg(&self.media_data);
        } else if upper.ends_with(".PNG") {
            self.static_pixels = crate::gui::ui::decode_png(&self.media_data);
        }
    }
    
    /// Paint the current media content.  For animated media, also advances the
    /// frame if enough time has passed since the last advance.
    /// The next frame, if this one has been shown long enough. True if it
    /// moved on.
    fn advance(&mut self, ms: u64) -> bool {
        if !self.is_animated || self.frame_count == 0 || ms.wrapping_sub(self.last_tick_ms) < self.frame_delay_ms as u64 {
            return false;
        }
        self.current_frame = (self.current_frame + 1) % self.frame_count;
        self.last_tick_ms = ms;
        // Update per-frame delay for GIF (each frame can have different timing)
        if let Some(ref frames) = self.gif_frames {
            if let Some(f) = frames.get(self.current_frame as usize) {
                if f.delay_ms > 0 { self.frame_delay_ms = f.delay_ms; }
            }
        }
        true
    }

    pub fn paint(&mut self) {
        let wm = crate::gui::desktop::DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        
        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);
        drop(wm);
        
        let r = crate::gui::gui_toolkit::Renderer::new(0);
        r.fill_rect(Rect::new(cx, cy, cw, ch), Color { r: 10, g: 10, b: 10 });

        if !self.media_data.is_empty() {
            let target_w = Some(cw.saturating_sub(8) as i32);
            let target_h = Some(ch.saturating_sub(8) as i32);

            let upper = self.path.to_uppercase();
            if upper.ends_with(".BMP") {
                r.draw_bmp(&self.media_data, cx + 4, cy + 4, target_w, target_h);
            } else if upper.ends_with(".TGA") {
                crate::gui::ui::draw_tga_atomic(&self.media_data, cx + 4, cy + 4, target_w, target_h);
            } else if upper.ends_with(".JPG") || upper.ends_with(".JPEG") || upper.ends_with(".PNG") {
                if let Some((w, h, channels, ref pixels)) = self.static_pixels {
                    crate::gui::ui::draw_decoded_rgb(pixels, w, h, channels, cx + 4, cy + 4, target_w, target_h);
                } else {
                    r.draw_text("Decode failed or caching.", cx + 10, cy + 20, Color { r: 200, g: 50, b: 50 });
                }
            } else if upper.ends_with(".GIF") {
                if let Some(ref frames) = self.gif_frames {
                    let idx = self.current_frame as usize;
                    if idx < frames.len() {
                        crate::gui::ui::draw_gif_frame_atomic(&frames[idx], cx + 4, cy + 4, target_w, target_h);
                    }
                } else {
                    r.draw_text("GIF decode failed.", cx + 10, cy + 20, Color { r: 200, g: 50, b: 50 });
                }
            } else if upper.ends_with(".VMV") {
                crate::gui::ui::draw_vmv_frame_atomic(&self.media_data, self.current_frame, cx + 4, cy + 4, target_w, target_h);
                // Show playback info
                let info_str = alloc::format!("Frame {}/{}", self.current_frame + 1, self.frame_count);
                r.draw_text(&info_str, cx + 4, cy + ch as i32 - 16, Color { r: 150, g: 150, b: 170 });
            } else {
                r.draw_text("Unsupported media format.", cx + 10, cy + 20, Color { r: 200, g: 50, b: 50 });
            }
        } else {
            r.draw_text("Failed to load media or empty file.", cx + 10, cy + 20, Color { r: 200, g: 50, b: 50 });
        }
    }
}

pub static MEDIA_VIEWER_POOL: [Mutex<MediaViewer>; 4] = [
    Mutex::new(MediaViewer::new()),
    Mutex::new(MediaViewer::new()),
    Mutex::new(MediaViewer::new()),
    Mutex::new(MediaViewer::new()),
];

pub fn open_media_viewer(path: &str, data: Vec<u8>) -> Option<(u32, usize)> {
    let id = crate::gui::desktop::DESKTOP_WM.lock().open_cascaded("media", &alloc::format!("Media Viewer - {}", path.split('/').last().unwrap_or("file")), 120, 120, 600, 480, 0);
    let live_ids: alloc::vec::Vec<u32> = {
        crate::gui::desktop::DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect()
    };

    for (idx, slot) in MEDIA_VIEWER_POOL.iter().enumerate() {
        if let Some(mut mv) = slot.try_lock() {
            if mv.window_id == 0 || !live_ids.contains(&mv.window_id) {
                *mv = MediaViewer::new();
                mv.window_id = id;
                mv.path = String::from(path);
                mv.media_data = data;
                mv.prepare();
                return Some((id, idx));
            }
        }
    }
    pool_full(id, "Viewers")
}

/// `release_closed`, once a second.
pub fn release_closed_tick(ms: u64) {
    use core::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    if ms.wrapping_sub(LAST.load(Ordering::Relaxed)) >= 1000 {
        LAST.store(ms, Ordering::Relaxed);
        release_closed();
    }
}

/// Let go of what closed picture viewers and Text Editors held: a decoded
/// picture (15 MB for the wallpaper) or a file's text stayed until another
/// window took the slot, through a sign-out too. From the desktop's loop
/// (release_closed_tick) and at sign-out. Call holding neither the window
/// manager's lock nor a slot's.
pub fn release_closed() {
    // The slots before the windows: one that opens in between isn't taken
    // for closed, as its window is made first.
    let used: alloc::vec::Vec<(bool, usize, u32)> = MEDIA_VIEWER_POOL.iter().enumerate()
        .filter_map(|(i, s)| Some((true, i, s.try_lock()?.window_id)))
        .chain(TEXT_EDITOR_POOL.iter().enumerate().filter_map(|(i, s)| Some((false, i, s.try_lock()?.window_id))))
        .filter(|u| u.2 != 0)
        .collect();
    if used.is_empty() {
        return;
    }
    let live: alloc::vec::Vec<u32> = crate::gui::desktop::DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect();
    for (media, i, id) in used {
        if live.contains(&id) {
            continue;
        }
        if media {
            if let Some(mut v) = MEDIA_VIEWER_POOL[i].try_lock().filter(|v| v.window_id == id) {
                *v = MediaViewer::new();
            }
        } else if let Some(mut e) = TEXT_EDITOR_POOL[i].try_lock().filter(|e| e.window_id == id) {
            *e = TextEditorState::new_const();
        }
    }
}

pub fn media_viewer_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in MEDIA_VIEWER_POOL.iter().enumerate() {
        if let Some(mv) = slot.try_lock() {
            if mv.window_id == id { return Some(idx); }
        }
    }
    None
}

/// Set when a program writes to its console window (console.rs), so the
/// desktop draws the terminals again (tick_animations).
pub static TERMINAL_OUTPUT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Each pass of the desktop's loop: what terminals were sent since the last,
/// and the next frame of animated pictures (the focused viewer's in time, the
/// others' twice a second: `half`). A hidden one waits.
pub fn tick_animations(ms: u64, half: bool) {
    use crate::gui::damage;
    if TERMINAL_OUTPUT.swap(false, core::sync::atomic::Ordering::AcqRel) {
        for slot in &TERMINAL_POOL {
            match slot.try_lock() {
                Some(t) if t.window_id != 0 => damage::window(t.window_id),
                Some(_) => {}
                // Being written to: whichever window it is.
                None => damage::all(),
            }
        }
    }
    let focused = DESKTOP_WM.lock().focused_id;
    for slot in MEDIA_VIEWER_POOL.iter() {
        let Some(mut mv) = slot.try_lock() else { continue };
        if mv.window_id != 0 && mv.is_animated && (half || focused == Some(mv.window_id))
            && damage::window_shown(mv.window_id) && mv.advance(ms)
        {
            damage::window(mv.window_id);
            // A film (not a moving picture) being watched: no lock.
            if mv.gif_frames.is_none() {
                crate::sys::awake::touch_display();
            }
        }
    }
}

/// The open windows of apps that show something that changes by itself and
/// don't say when (the mesh's PCs, the logs, the clipboard, the volume, an
/// archive being read): drawn twice a second where they can be seen
/// (gui::damage).
pub fn live_windows() -> Vec<u32> {
    fn ids<T>(pool: &[Mutex<T>], id: impl Fn(&T) -> u32, out: &mut Vec<u32>) {
        out.extend(pool.iter().filter_map(|s| s.try_lock().map(|a| id(&a))).filter(|id| *id != 0));
    }
    let mut out = Vec::new();
    ids(&APP_LAUNCHER_POOL, |a| a.window_id, &mut out);
    ids(&CLIPBOARD_VIEWER_POOL, |a| a.window_id, &mut out);
    ids(&MESH_MANAGER_POOL, |a| a.window_id, &mut out);
    ids(&crate::userland::log_viewer::LOG_VIEWER_POOL, |a| a.window_id(), &mut out);
    ids(&crate::userland::zip_viewer::ZIP_VIEWER_POOL, |a| a.window_id(), &mut out);
    out
}

// =====================================================================
// -----| File Manager |-----
// =====================================================================

pub struct FileManagerState {
    pub window_id: u32,
    pub cwd:       String,
    pub entries:   Vec<FileEntry>,
    pub selected:  Option<usize>,
    pub scroll_y:  u32,
    /// The selected entries when there is more than one, or one chosen
    /// with Ctrl+click (Ctrl+click toggles, Shift+click takes a range from
    /// `selected`, Ctrl+A all). Empty: just `selected` is.
    pub multi_selected: Vec<usize>,
    /// Drag-and-drop state.
    pub dragging_entry: Option<usize>,
    pub drag_start_x: i32,
    pub drag_start_y: i32,
    pub is_dragging: bool,
    pub last_click_ms: u64,
    pub last_click_row: Option<usize>,
    thumb_grab: Option<i32>,
    /// Why the folder shows no files (no access, unreadable, empty): drawn
    /// in the list, not a row, so it can't be opened, copied or dragged.
    pub notice: Option<&'static str>,
    /// An entry being renamed in place (F2, or Rename in its menu).
    pub rename: Option<NameEdit>,
    /// "Delete these?", waiting for an answer.
    pub confirm_delete: Option<DeleteAsk>,
    /// The Properties panel: its title and (label, value) rows.
    pub properties: Option<(String, Vec<(String, String)>)>,
    /// A path being typed in the address bar (a click on it, Alt+D, F4).
    pub path_edit: Option<NameEdit>,
    /// Folders shown before (Back) and after (Forward) this one.
    back: Vec<String>,
    forward: Vec<String>,
    /// The entry the arrow keys move from, when Shift has grown a selection
    /// away from `selected` (the anchor); None: `selected`.
    cursor: Option<usize>,
    /// Letters typed to find an entry by name, and when the last was.
    find: String,
    find_ms: u64,
    /// Files to paste or drop where some names are taken, waiting for
    /// Replace, Keep both, Skip or Cancel.
    pub confirm_replace: Option<Transfer>,
    /// The column the list is sorted by, and which way.
    pub sort: SortBy,
    pub sort_desc: bool,
    /// Icons (with pictures' thumbnails) in a grid, rather than the list.
    pub icons_view: bool,
    /// The window's width when its list was last laid out (area): how many
    /// icons a line of the icon view holds, for Scrollable::total, which
    /// isn't given the window.
    view_w: core::cell::Cell<u32>,
    /// In a window VSH lays out (userland::files_app): where its parts are,
    /// from the window's top left. None: this draws all of its window itself.
    pub embed: core::cell::Cell<Option<Embed>>,
    /// A program is choosing files here (userland::file_picker).
    pub pick: Option<Pick>,
    /// "Replace it?", for a file an app of VEILOS's own is to save over
    /// (userland::file_picker): its path.
    pub confirm_save: Option<String>,
    /// The icon being chosen for something here.
    pub icon_panel: Option<crate::userland::icon_panel::IconPanel>,
}

/// Where a File Manager's parts are in a window it doesn't draw all of,
/// from the window's top left. An empty one isn't shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Embed {
    pub files: Rect,
    pub places: Rect,
    pub address: Rect,
    /// The box for the name of the file a program opens or saves (Pick).
    pub name: Rect,
}

/// What a program's Open or Save As lets be chosen (userland::file_picker).
pub struct Pick {
    /// Only folders are listed, and one is chosen.
    pub folders: bool,
    /// More than one file may be.
    pub multi: bool,
    /// The kinds of file offered: what each is called, and the names listed
    /// ("*.png"; none: all). `filter` is the one chosen.
    pub filters: Vec<(String, Vec<String>)>,
    pub filter: usize,
    /// The file's name, and whether typing goes there.
    pub name: NameEdit,
    pub name_focus: bool,
    /// A file was opened (a double-click, Enter): it's the answer.
    pub opened: bool,
    /// The file `confirm_save` asked about: it may be replaced.
    pub agreed: Option<String>,
}

impl Pick {
    fn lists(&self, name: &str, is_dir: bool) -> bool {
        let patterns = self.filters.get(self.filter).map_or(&[][..], |f| &f.1);
        is_dir || !self.folders && (patterns.is_empty() || patterns.iter().any(|p| crate::gui::icon_rules::glob(p, name)))
    }
}

/// One of a File Manager's parts (FileManagerState::paint_part).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part { Files, Places, Address, Name }

/// Where a File Manager's list and sidebar are on the screen.
struct Frame {
    /// The list's part of the window: only its left, and its width with a
    /// pixel of border either side, count.
    list: Rect,
    /// From the headings' (or the icons') top to the list's bottom.
    top: i32,
    bottom: i32,
    side: Option<Rect>,
}

/// Files going into a folder (a paste or a drop), for
/// FileManagerState::transfer.
pub struct Transfer {
    pub paths: Vec<String>,
    pub dest: String,
    pub is_cut: bool,
    /// The notification's title and verb ("CLIPBOARD", "Pasted").
    pub title: &'static str,
    pub verb: &'static str,
    /// The names already taken in `dest`.
    pub clashes: Vec<String>,
}

/// Room either side of a folder's name in the address bar, and between two.
const CRUMB_PAD: i32 = 6;
const CRUMB_GAP: i32 = 10;

/// How many folders Back remembers.
const FM_HISTORY: usize = 50;

/// A name being typed in place of an entry's (renaming, or naming a new
/// folder): the characters, a caret, and a selection from `anchor` to the
/// caret.
pub struct NameEdit {
    /// The entry's name now (for the address bar, the folder shown).
    pub original: String,
    pub chars: Vec<char>,
    pub caret: usize,
    pub anchor: usize,
    /// A path typed in the address bar: '/', '\' and ':' are allowed.
    pub path: bool,
    /// What a program is asked to open: a name, a path, several names in
    /// quotes or "*.png". Every character is allowed.
    pub free: bool,
    /// The end of the name that isn't shown, and stays: a shortcut's ".lnk".
    kept: String,
}

/// Characters a file name can't hold (FAT, as on Windows).
const BAD_NAME_CHARS: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// A character a name can't hold was typed or pasted: say which can't.
pub fn bad_name_notice() {
    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Rename",
        "A name can't contain any of these characters: \\ / : * ? \" < > |");
}

/// The same for a path typed in the address bar (path: true) or a name.
pub fn refused_notice(path: bool) {
    if path {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "File Manager",
            "A path can't contain any of these characters: * ? \" < > |");
    } else {
        bad_name_notice();
    }
}

impl NameEdit {
    /// Editing `name`, with the part before its extension selected (all of
    /// a folder's name), as Explorer starts a rename.
    pub fn new(name: &str, is_dir: bool) -> Self {
        let shown = crate::gui::shortcuts::shown_name(name, is_dir);
        let kept = String::from(&name[shown.len()..]);
        let chars: Vec<char> = shown.chars().collect();
        let stem = if is_dir || !kept.is_empty() { chars.len() } else { chars.iter().rposition(|&c| c == '.').filter(|&i| i > 0).unwrap_or(chars.len()) };
        NameEdit { original: String::from(name), chars, caret: stem, anchor: 0, path: false, free: false, kept }
    }

    /// The address bar's path, all of it selected (typing replaces it).
    pub fn for_path(path: &str) -> Self {
        let chars: Vec<char> = path.chars().collect();
        NameEdit { original: String::from(path), caret: chars.len(), chars, anchor: 0, path: true, free: false, kept: String::new() }
    }

    /// A box that takes anything (`free`), holding `text`, all of it selected.
    pub fn for_anything(text: &str) -> Self {
        NameEdit { free: true, ..Self::for_path(text) }
    }

    pub fn text(&self) -> String { self.chars.iter().collect() }

    fn selection(&self) -> (usize, usize) { (self.anchor.min(self.caret), self.anchor.max(self.caret)) }

    /// Take out the selection; false if there was none.
    fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        if lo == hi { return false; }
        self.chars.drain(lo..hi);
        self.caret = lo;
        self.anchor = lo;
        true
    }

    /// Type `s` over the selection. Characters a name can't hold are left
    /// out: false if any were.
    pub fn insert_str(&mut self, s: &str) -> bool {
        self.delete_selection();
        let mut clean = true;
        let limit = if self.path { 1024 } else { 255 };
        for c in s.chars() {
            if c.is_control() || (!self.free && BAD_NAME_CHARS.contains(&c) && !(self.path && matches!(c, '/' | '\\' | ':'))) {
                clean = false;
                continue;
            }
            if self.chars.len() >= limit { break; }
            self.chars.insert(self.caret, c);
            self.caret += 1;
        }
        self.anchor = self.caret;
        clean
    }

    pub fn selected_text(&self) -> String {
        let (lo, hi) = self.selection();
        self.chars[lo..hi].iter().collect()
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.chars.len();
    }

    fn backspace(&mut self) {
        if !self.delete_selection() && self.caret > 0 {
            self.caret -= 1;
            self.chars.remove(self.caret);
            self.anchor = self.caret;
        }
    }

    fn delete(&mut self) {
        if !self.delete_selection() && self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }

    /// Move the caret to `to`; with Shift the selection grows, otherwise it
    /// goes.
    fn move_to(&mut self, to: usize, shift: bool) {
        self.caret = to.min(self.chars.len());
        if !shift { self.anchor = self.caret; }
    }

    /// How far the text in a box `field_w` wide is scrolled left, so the
    /// caret shows.
    fn scroll(&self, field_w: i32) -> i32 {
        let r = Renderer::new(0);
        let caret_x = r.text_width(&self.chars[..self.caret].iter().collect::<String>());
        (caret_x - (field_w - 12)).max(0)
    }

    /// A click in the box at `f`: the caret goes to the nearest gap between
    /// characters (Shift: the selection grows to it).
    pub fn place_caret(&mut self, f: Rect, x: i32) {
        let r = Renderer::new(0);
        let at = x - (f.x + 4) + self.scroll(f.w as i32);
        let mut best = (0usize, i32::MAX);
        for i in 0..=self.chars.len() {
            let d = (r.text_width(&self.chars[..i].iter().collect::<String>()) - at).abs();
            if d < best.1 { best = (i, d); }
        }
        let shift = crate::native::builtin::held().1;
        self.move_to(best.0, shift);
    }

    /// A typed character other than Enter and Esc: Backspace, Delete (DEL,
    /// as pc-keyboard decodes it), or one to insert (a character the box
    /// can't hold is refused, saying so).
    pub fn type_char(&mut self, ch: char) {
        match ch {
            '\x08' => self.backspace(),
            '\x7f' => self.delete(),
            c if !c.is_control() => {
                let mut buf = [0u8; 4];
                if !self.insert_str(c.encode_utf8(&mut buf)) { refused_notice(self.path); }
            }
            _ => {}
        }
    }

    /// A key without a character: the caret keys (Shift selects), Delete.
    pub fn raw_key(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let shift = crate::native::builtin::held().1;
        match key {
            K::ArrowLeft => {
                let (lo, hi) = self.selection();
                let to = if lo != hi && !shift { lo } else { self.caret.saturating_sub(1) };
                self.move_to(to, shift);
            }
            K::ArrowRight => {
                let (lo, hi) = self.selection();
                let to = if lo != hi && !shift { hi } else { self.caret + 1 };
                self.move_to(to, shift);
            }
            K::Home => self.move_to(0, shift),
            K::End => self.move_to(self.chars.len(), shift),
            K::Delete => self.delete(),
            _ => {}
        }
    }
}

/// A text box being typed in, at `f`: the text, its selection and the
/// caret, scrolled so the caret shows.
pub fn paint_edit_box(r: &Renderer, edit: &NameEdit, f: Rect, p: crate::gui::gui_toolkit::ColorPalette) {
    paint_text_box(r, edit, f, true, p);
}

/// The same; without `focused`, as a box typing doesn't go to.
fn paint_text_box(r: &Renderer, edit: &NameEdit, f: Rect, focused: bool, p: crate::gui::gui_toolkit::ColorPalette) {
    look::field(f, focused, &p);
    let x0 = f.x + 4 - edit.scroll(f.w as i32);
    let text_y = f.y + ((f.h as i32 - 9) / 2).max(0);
    let width_to = |i: usize| r.text_width(&edit.chars[..i].iter().collect::<String>());
    // The text stays inside the box.
    let clip = ClipTo::new(Rect::new(f.x + 2, f.y, f.w.saturating_sub(4), f.h));
    let (lo, hi) = edit.selection();
    if lo != hi && focused {
        let (a, b) = (x0 + width_to(lo), x0 + width_to(hi));
        r.fill_rect(Rect::new(a, f.y + 2, (b - a).max(1) as u32, f.h.saturating_sub(4)), p.selection);
    }
    r.draw_text(&edit.text(), x0, text_y, p.text_primary);
    if focused { r.fill_rect(Rect::new(x0 + width_to(edit.caret), f.y + 3, 1, f.h.saturating_sub(6)), p.cursor); }
    drop(clip);
}

/// While it lives, drawing is kept to a rectangle as well as to what it was
/// kept to before.
struct ClipTo([i32; 4]);

impl ClipTo {
    fn new(to: Rect) -> Self {
        use crate::gui::ui::{CLIP_X, CLIP_X2, CLIP_Y, CLIP_Y2};
        use core::sync::atomic::Ordering::Relaxed;
        let old = [CLIP_X.load(Relaxed), CLIP_Y.load(Relaxed), CLIP_X2.load(Relaxed), CLIP_Y2.load(Relaxed)];
        Self::set([old[0].max(to.x), old[1].max(to.y), old[2].min(to.x + to.w as i32), old[3].min(to.y + to.h as i32)]);
        ClipTo(old)
    }

    fn set(c: [i32; 4]) {
        crate::gui::ui::clip_set(c[0], c[1], (c[2] - c[0]).max(0) as u32, (c[3] - c[1]).max(0) as u32);
    }
}

impl Drop for ClipTo {
    fn drop(&mut self) { Self::set(self.0); }
}

// -----| Questions and panels (a File Manager's, and the desktop's) |-----

/// The delete question's height.
pub const CONFIRM_H: u32 = 118;

/// The Properties panel's height for `rows` rows.
pub fn properties_height(rows: usize) -> u32 { 48 + rows as u32 * 22 + 46 }

/// A panel's buttons, from the right: [0] the rightmost.
pub fn panel_button(panel: Rect, from_right: i32) -> Rect {
    Rect::new(panel.x + panel.w as i32 - 100 - from_right * 96, panel.y + panel.h as i32 - 38, 88, 26)
}

/// "Replace or skip?": its panel, `place(h)` giving it at height h, and its
/// buttons in the order Replace, Keep both, Skip, Cancel, on as many rows
/// as the panel's width needs.
pub fn replace_layout_with(place: impl Fn(u32) -> Rect) -> (Rect, [Rect; 4]) {
    buttons_layout_with::<4>(place)
}

/// A question with two lines of text and N buttons: its panel, `place(h)`
/// giving it at height h, and the buttons in reading order, right-aligned
/// on as many rows as the panel's width needs.
pub fn buttons_layout_with<const N: usize>(place: impl Fn(u32) -> Rect) -> (Rect, [Rect; N]) {
    let probe = place(0);
    let per_row = (((probe.w as i32 - 16) / 92).max(1) as usize).min(N);
    let rows = (N + per_row - 1) / per_row;
    let panel = place(86 + rows as u32 * 34);
    let mut b = [Rect::new(0, 0, 0, 0); N];
    for (i, r) in b.iter_mut().enumerate() {
        let (row, col) = (i / per_row, i % per_row);
        let in_row = (N - row * per_row).min(per_row);
        // Right-aligned, in reading order.
        let x = panel.x + panel.w as i32 - 12 - (in_row - col) as i32 * 92 + 4;
        let y = panel.y + 80 + row as i32 * 34;
        *r = Rect::new(x, y, 86, 26);
    }
    (panel, b)
}

pub(crate) fn panel_button_paint(b: Rect, label: &str, kind: Kind, p: crate::gui::gui_toolkit::ColorPalette) {
    look::button(b, label, kind, &p);
}

/// Can't `paths` be deleted at all (a folder holding a disk, or on a
/// read-only disk)? Then says why, and true: there's nothing to ask.
pub fn refuse_delete(paths: &[String]) -> bool {
    use crate::gui::desktop::{notify, NotifCategory::Warning};
    let name = |p: &str| String::from(p.rsplit('/').next().unwrap_or(p));
    if let Some(p) = paths.iter().find(|p| VFS.holds_mount(p)) {
        notify(Warning, "Delete", &alloc::format!("{} holds a disk, so it can't be deleted", name(p)));
        return true;
    }
    if let Some(p) = paths.iter().find(|p| VFS.is_read_only(p)) {
        notify(Warning, "Delete", &alloc::format!("{} is on a read-only disk, so it can't be deleted", name(p)));
        return true;
    }
    if let Some(p) = paths.iter().find(|p| crate::security::access::is_needed(p)) {
        notify(Warning, "Delete", &crate::security::access::needed_text(p));
        return true;
    }
    false
}

/// How a Delete goes (DeleteAsk).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeleteHow {
    /// Delete: into the Recycle Bin, what can go there (recycle::can_recycle);
    /// the rest for good.
    Recycle,
    /// Shift+Delete: for good.
    Permanent,
    /// Delete in the Recycle Bin: out of it, for good.
    FromBin,
    /// Empty Recycle Bin.
    EmptyBin,
}

/// "Delete these?", waiting for an answer.
pub struct DeleteAsk {
    /// What goes (in the bin: where it's kept there).
    pub paths: Vec<String>,
    /// Their names, as the question says them (in the bin: the names they had).
    pub names: Vec<String>,
    pub how: DeleteHow,
    /// With Recycle: how many of `paths` would go into the bin (asked when
    /// the question was, not each time it's drawn).
    pub to_bin: usize,
    /// Any of them is a folder.
    pub any_dir: bool,
    /// With Recycle, why the first that can't go into the bin can't.
    pub why_not: Option<&'static str>,
}

impl DeleteAsk {
    /// Delete (or with `permanent`, Shift+Delete) `paths`.
    pub fn new(paths: Vec<String>, permanent: bool) -> Self {
        let names = paths.iter().map(|p| String::from(p.rsplit('/').next().unwrap_or(p))).collect();
        let how = if permanent { DeleteHow::Permanent } else { DeleteHow::Recycle };
        let why: Vec<Option<&'static str>> = if permanent { Vec::new() } else { paths.iter().map(|p| crate::userland::recycle::why_not(p)).collect() };
        let to_bin = why.iter().filter(|w| w.is_none()).count();
        let why_not = why.iter().find_map(|w| *w);
        let any_dir = paths.iter().any(|p| VFS.stat(p).is_some_and(|s| s.is_dir));
        DeleteAsk { paths, names, how, to_bin, any_dir, why_not }
    }

    /// Out of the Recycle Bin: `items`, or with `empty`, everything.
    pub fn from_bin(items: &[crate::userland::recycle::Item], empty: bool) -> Self {
        DeleteAsk {
            paths: items.iter().filter_map(|i| crate::userland::recycle::stored_path(&i.id)).collect(),
            names: items.iter().map(|i| String::from(i.name())).collect(),
            how: if empty { DeleteHow::EmptyBin } else { DeleteHow::FromBin },
            to_bin: 0,
            any_dir: items.iter().any(|i| i.is_dir),
            why_not: None,
        }
    }

    /// The question and the line under it.
    fn text(&self) -> (String, String) {
        let n = self.names.len();
        let one = crate::gui::shortcuts::shown_name(self.names.first().map(String::as_str).unwrap_or(""), self.any_dir);
        let gone = if self.any_dir { "Folders go with everything in them. This can't be undone." } else { "This can't be undone." };
        match self.how {
            DeleteHow::Recycle if self.to_bin == n => (
                if n == 1 { alloc::format!("Move {} to the Recycle Bin?", one) } else { alloc::format!("Move these {} items to the Recycle Bin?", n) },
                String::from(if n == 1 { "You can restore it from there." } else { "You can restore them from there." }),
            ),
            DeleteHow::Recycle if self.to_bin == 0 => (
                if n == 1 { alloc::format!("Permanently delete {}?", one) } else { alloc::format!("Permanently delete these {} items?", n) },
                if n == 1 {
                    // "It's on another disk, so it can't go ..."
                    let why = self.why_not.unwrap_or("it can't be moved");
                    let mut w = String::from(why);
                    if let Some(c) = w.get(0..1) { let up = c.to_uppercase(); w.replace_range(0..1, &up); }
                    alloc::format!("{}, so it can't go in the Recycle Bin. This can't be undone.", w)
                } else {
                    String::from("They can't go in the Recycle Bin. This can't be undone.")
                },
            ),
            DeleteHow::Recycle => {
                let left = n - self.to_bin;
                (
                    alloc::format!("Delete these {} items?", n),
                    alloc::format!("{} to the Recycle Bin; {} can't go there and will be deleted permanently.",
                        if self.to_bin == 1 { String::from("1 goes") } else { alloc::format!("{} go", self.to_bin) },
                        if left == 1 { String::from("1") } else { alloc::format!("{}", left) }),
                )
            }
            DeleteHow::Permanent | DeleteHow::FromBin => (
                if n == 1 { alloc::format!("Permanently delete {}?", one) } else { alloc::format!("Permanently delete these {} items?", n) },
                String::from(gone),
            ),
            DeleteHow::EmptyBin => (
                String::from("Empty the Recycle Bin?"),
                alloc::format!("{} will be deleted permanently. This can't be undone.",
                    if n == 1 { String::from("1 item") } else { alloc::format!("All {} items", n) }),
            ),
        }
    }

    /// The answer was Delete (or Empty).
    pub fn run(self) {
        use crate::userland::recycle;
        match self.how {
            DeleteHow::Recycle | DeleteHow::Permanent => delete_and_report(&self.paths, self.how == DeleteHow::Permanent),
            DeleteHow::FromBin | DeleteHow::EmptyBin => {
                let items: Vec<recycle::Item> = self.paths.iter().filter_map(|p| recycle::item_at(p)).collect();
                let kept = items.iter().filter(|i| !recycle::purge(i)).count();
                if self.how == DeleteHow::EmptyBin && kept == 0 {
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Recycle Bin", "Emptied the Recycle Bin");
                } else {
                    report_deleted(self.names.first().map(String::as_str).unwrap_or(""), 0, items.len() - kept, kept);
                }
            }
        }
        recycle::refresh_views();
    }
}

/// "Delete X?" (or "Move X to the Recycle Bin?") with Delete and Cancel.
pub fn paint_delete_panel(r: &Renderer, panel: Rect, ask: &DeleteAsk, p: crate::gui::gui_toolkit::ColorPalette) {
    look::panel(panel, &p);
    let inner = panel.w as i32 - 32;
    let (question, detail) = ask.text();
    look::title(&question, panel.x + 16, panel.y + 16, inner, &p);
    // The detail on two lines if it needs them (there's room above the
    // buttons), broken between words.
    let mut first = String::new();
    let mut rest = "";
    for (i, _) in detail.match_indices(' ').chain(core::iter::once((detail.len(), ""))) {
        if r.text_width(&detail[..i]) > inner { break; }
        first = String::from(&detail[..i]);
        rest = detail[i..].trim_start();
    }
    if first.is_empty() { first = r.fit_text(&detail, inner); rest = ""; }
    r.draw_text(&first, panel.x + 16, panel.y + 40, p.text_secondary);
    if !rest.is_empty() {
        r.draw_text(&r.fit_text(rest, inner), panel.x + 16, panel.y + 58, p.text_secondary);
    }
    let label = if ask.how == DeleteHow::EmptyBin { "Empty" } else { "Delete" };
    panel_button_paint(panel_button(panel, 1), label, Kind::Danger, p);
    panel_button_paint(panel_button(panel, 0), "Cancel", Kind::Plain, p);
}

/// "X is already in FOLDER": Replace, Keep both, Skip, Cancel (at `b`).
pub fn paint_replace_panel(r: &Renderer, panel: Rect, b: &[Rect; 4], t: &Transfer, p: crate::gui::gui_toolkit::ColorPalette) {
    look::panel(panel, &p);
    let inner = panel.w as i32 - 32;
    let folder = t.dest.rsplit('/').find(|s| !s.is_empty()).unwrap_or("/");
    let question = if t.clashes.len() == 1 {
        alloc::format!("{} is already in {}", t.clashes[0], folder)
    } else {
        alloc::format!("{} files with these names are already in {}", t.clashes.len(), folder)
    };
    look::title(&question, panel.x + 16, panel.y + 16, inner, &p);
    let ask = if t.clashes.len() == 1 { "Replace it, keep both, or skip it?" } else { "Replace them, keep both, or skip them?" };
    r.draw_text(&r.fit_text(ask, inner), panel.x + 16, panel.y + 40, p.text_secondary);
    panel_button_paint(b[0], "Replace", Kind::Danger, p);
    panel_button_paint(b[1], "Keep both", Kind::Main, p);
    panel_button_paint(b[2], "Skip", Kind::Plain, p);
    panel_button_paint(b[3], "Cancel", Kind::Plain, p);
}

/// The Properties panel: its title, (label, value) rows, and OK.
pub fn paint_properties_panel(r: &Renderer, panel: Rect, title: &str, rows: &[(String, String)], p: crate::gui::gui_toolkit::ColorPalette) {
    look::panel(panel, &p);
    look::title(title, panel.x + 16, panel.y + 16, panel.w as i32 - 32, &p);
    let value_x = panel.x + 110;
    let value_w = panel.x + panel.w as i32 - 16 - value_x;
    let bottom = panel.y + panel.h as i32 - 46;
    for (i, (k, v)) in rows.iter().enumerate() {
        let y = panel.y + 46 + i as i32 * 22;
        if y + 16 > bottom { break; }
        r.draw_text(k, panel.x + 16, y, p.text_secondary);
        r.draw_text(&r.fit_text(v, value_w), value_x, y, p.text_primary);
    }
    panel_button_paint(panel_button(panel, 0), "OK", Kind::Main, p);
}

/// Bytes for people: "512 bytes", "12.3 KB".
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return if n == 1 { String::from("1 byte") } else { alloc::format!("{} bytes", n) };
    }
    // In tenths of the unit, in integers (no floating point here).
    let mut div: u64 = 1024;
    let mut u = 0;
    while n / div >= 1024 && u < UNITS.len() - 1 {
        div *= 1024;
        u += 1;
    }
    let tenths = (n as u128 * 10 / div as u128) as u64;
    if tenths >= 1000 { alloc::format!("{} {}", tenths / 10, UNITS[u]) } else { alloc::format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[u]) }
}

/// "12,345": digits grouped in threes.
fn grouped(n: u64) -> String {
    let d = alloc::format!("{}", n);
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 { out.push(','); }
        out.push(c);
    }
    out
}

/// A FILETIME (100 ns since 1601, UTC) as "2026-12-05 13:02", local time.
pub(crate) fn filetime_text(ft: i64) -> String {
    let secs = crate::sys::timezone::utc_to_local(ft / 10_000_000) - 11_644_473_600;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil_from_days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    alloc::format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, rem / 3600, rem % 3600 / 60)
}

/// Delete `path`, and first everything in it if it's a folder. Every
/// entry needs the signed-in user's leave to delete (security::access): the
/// top one says why not in a notification, the rest are counted quietly.
/// False if anything stayed (so the folder did too).
pub(crate) fn delete_tree(path: &str, top: bool) -> bool {
    use crate::security::access::{user_may, user_may_quiet, Op};
    let allowed = if top { user_may(path, Op::Delete) } else { user_may_quiet(path, Op::Delete) };
    if !allowed { return false; }
    if VFS.holds_mount(path) { return false; }
    let mut ok = true;
    if VFS.stat(path).is_some_and(|s| s.is_dir) {
        match VFS.list_dir(path) {
            Ok(list) => {
                for e in list {
                    if e.name == "." || e.name == ".." { continue; }
                    let child = alloc::format!("{}/{}", path.trim_end_matches('/'), e.name);
                    ok &= delete_tree(&child, false);
                }
            }
            Err(_) => ok = false,
        }
    }
    ok && VFS.delete_file(path).is_ok()
}

/// What became of a rename (rename_entry).
pub enum Renamed {
    /// To this name.
    Done(String),
    /// The name typed is the one it had.
    Same,
    /// The name can't be used (said why): the box stays open.
    Refused,
    /// The disk wouldn't (said why).
    Failed,
}

/// Rename the entry `edit` was opened on, in folder `dir`, to the name
/// typed in it.
pub fn rename_entry(dir: &str, edit: &NameEdit) -> Renamed {
    use crate::gui::desktop::{notify, NotifCategory::Warning};
    let typed = edit.text();
    // Leading and trailing spaces, and trailing dots, go (as on Windows).
    let shown = typed.trim().trim_end_matches('.').trim_end();
    let name = alloc::format!("{}{}", shown, if shown.is_empty() { "" } else { edit.kept.as_str() });
    if name == edit.original { return Renamed::Same; }
    if name.is_empty() {
        notify(Warning, "Rename", "A name can't be empty");
        return Renamed::Refused;
    }
    let (from, to) = (join_in(dir, &edit.original), join_in(dir, &name));
    // Only a change of case may find the entry itself.
    if !name.eq_ignore_ascii_case(&edit.original) && VFS.stat(&to).is_some() {
        notify(Warning, "Rename", &alloc::format!("There's already something named {} here", shown));
        return Renamed::Refused;
    }
    if !crate::security::mode::user_may_change(&from, true) || !crate::security::mode::user_may_change(&to, false) {
        return Renamed::Same;
    }
    let owner = crate::security::access::ownership(&from);
    match VFS.rename(&from, &to) {
        Ok(()) => {
            crate::gui::file_ops::renamed(&from, &to, owner);
            Renamed::Done(name)
        }
        Err(e) => {
            let why = match e {
                crate::fs::vfs::VfsError::ReadOnly => ": the disk is read-only",
                crate::fs::vfs::VfsError::FileNotFound => ": it isn't there any more",
                _ => "",
            };
            notify(Warning, "Rename", &alloc::format!("{} couldn't be renamed{}", edit.original, why));
            Renamed::Failed
        }
    }
}

/// `name` in folder `dir`.
pub fn join_in(dir: &str, name: &str) -> String {
    if dir == "/" { alloc::format!("/{}", name) } else { alloc::format!("{}/{}", dir.trim_end_matches('/'), name) }
}

/// Delete `paths` (folders with everything in them): into the Recycle Bin
/// what can go there, unless `permanent`; the rest for good. Says how it
/// went, and every window on the folders involved reads them again.
pub fn delete_and_report(paths: &[String], permanent: bool) {
    use crate::gui::desktop::{notify, NotifCategory};
    use crate::userland::recycle::{self, Refused};
    let (mut binned, mut deleted, mut failed) = (0usize, 0usize, 0usize);
    let mut folders: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for p in paths {
        let ok = if !permanent && recycle::can_recycle(p) {
            match recycle::recycle(p) {
                Ok(id) => { binned += 1; ids.push(id); true }
                Err(Refused::Said) => false,
                Err(Refused::Because(why)) => {
                    // One alone says why; several are counted below.
                    if paths.len() == 1 {
                        notify(NotifCategory::Warning, "Delete", &alloc::format!(
                            "{} couldn't be moved to the Recycle Bin{}{}", p.rsplit('/').next().unwrap_or(p),
                            if why.is_empty() { "" } else { ": " }, why));
                        return;
                    }
                    false
                }
            }
        } else if delete_tree(p, true) {
            deleted += 1;
            true
        } else {
            false
        };
        if !ok { failed += 1; }
        let dir = parent_dir(p);
        if !folders.iter().any(|f| f.eq_ignore_ascii_case(&dir)) { folders.push(dir); }
    }
    let one = paths.first().map(|p| p.rsplit('/').next().unwrap_or(p)).unwrap_or("");
    report_deleted(one, binned, deleted, failed);
    crate::gui::file_ops::deleted(ids);
    for f in folders { refresh_file_managers_in(&f); }
    recycle::refresh_views();
}

/// Put `items` from the Recycle Bin back where they were, saying how it
/// went; the folders they go back to, and the bin, are read again.
pub fn restore_and_report(items: &[crate::userland::recycle::Item]) {
    use crate::gui::desktop::{notify, NotifCategory};
    use crate::userland::recycle::{self, Refused};
    let (mut done, mut failed, mut renames) = (0usize, 0usize, 0usize);
    let mut renamed: Option<String> = None;
    let mut folders: Vec<String> = Vec::new();
    for item in items {
        match recycle::restore(item) {
            Ok(to) => {
                done += 1;
                if !to.eq_ignore_ascii_case(&item.origin) {
                    renames += 1;
                    renamed = Some(String::from(to.rsplit('/').next().unwrap_or(&to)));
                }
                let dir = parent_dir(&to);
                if !folders.iter().any(|f| f.eq_ignore_ascii_case(&dir)) { folders.push(dir); }
            }
            Err(Refused::Said) => failed += 1,
            Err(Refused::Because(why)) => {
                failed += 1;
                if items.len() == 1 {
                    notify(NotifCategory::Warning, "Recycle Bin", &alloc::format!(
                        "{} couldn't be restored{}{}", item.name(), if why.is_empty() { "" } else { ": " }, why));
                }
            }
        }
    }
    let what = |n: usize| if n == 1 { String::from("1 item") } else { alloc::format!("{} items", n) };
    if failed == 0 && done == 1 {
        let item = &items[0];
        let name = crate::gui::shortcuts::shown_name(item.name(), item.is_dir);
        let text = match renamed {
            Some(n) => alloc::format!("Restored {} to {} as {}, as its name was taken", name, item.folder(), crate::gui::shortcuts::shown_name(&n, item.is_dir)),
            None => alloc::format!("Restored {} to {}", name, item.folder()),
        };
        notify(NotifCategory::Success, "Recycle Bin", &text);
    } else if failed == 0 {
        // Those whose names were taken came back as "name (2)".
        let note = match renames {
            0 => String::new(),
            1 => String::from("; 1 was renamed, as its name was taken"),
            n => alloc::format!("; {} were renamed, as their names were taken", n),
        };
        notify(NotifCategory::Success, "Recycle Bin", &alloc::format!("Restored {}{}", what(done), note));
    } else if items.len() > 1 {
        notify(NotifCategory::Warning, "Recycle Bin", &alloc::format!("Restored {}; {} couldn't be", what(done), what(failed)));
    }
    for f in folders { refresh_file_managers_in(&f); }
    recycle::refresh_views();
}

/// The notification after a delete: `binned` moved to the Recycle Bin,
/// `deleted` for good, `failed` that stayed (`one`: the name, if just one
/// was asked for).
fn report_deleted(one: &str, binned: usize, deleted: usize, failed: usize) {
    use crate::gui::desktop::{notify, NotifCategory};
    let what = |n: usize| if n == 1 { String::from("1 item") } else { alloc::format!("{} items", n) };
    let total = binned + deleted + failed;
    if total == 0 { return; }
    let one = crate::gui::shortcuts::shown_name(one, false);
    if failed == 0 {
        let text = match (binned, deleted) {
            (1, 0) if total == 1 => alloc::format!("Moved {} to the Recycle Bin", one),
            (0, 1) if total == 1 => alloc::format!("Deleted {}", one),
            (b, 0) => alloc::format!("Moved {} to the Recycle Bin", what(b)),
            (0, d) => alloc::format!("Deleted {}", what(d)),
            (b, d) => alloc::format!("Moved {} to the Recycle Bin and deleted {}", what(b), what(d)),
        };
        notify(NotifCategory::Success, "Delete", &text);
    } else if total == 1 {
        // Said why already (security::access), or it just wouldn't go.
        notify(NotifCategory::Warning, "Delete", &alloc::format!("{} couldn't be deleted", one));
    } else {
        notify(NotifCategory::Warning, "Delete", &alloc::format!("Deleted {}; {} couldn't be", what(binned + deleted), what(failed)));
    }
}

/// New folder / New text file in `dir`, with the next free name: that
/// name, or None (said why).
pub fn new_item_in(dir: &str, folder: bool) -> Option<String> {
    use crate::gui::desktop::{notify, NotifCategory::Warning};
    let (stem, ext) = if folder { ("New folder", "") } else { ("New text document", ".txt") };
    let name = (1..1000)
        .map(|n| if n == 1 { alloc::format!("{}{}", stem, ext) } else { alloc::format!("{} ({}){}", stem, n, ext) })
        .find(|n| VFS.stat(&join_in(dir, n)).is_none())?;
    let path = join_in(dir, &name);
    if !crate::security::mode::user_may_change(&path, false) { return None; }
    let made = if folder { VFS.create_dir(&path) } else { VFS.write_file(&path, &[]) };
    match made {
        Ok(()) => {
            crate::security::access::note_created(crate::security::access::session_uid(), &path);
            Some(name)
        }
        Err(e) => {
            let why = if e == crate::fs::vfs::VfsError::ReadOnly { ": the disk is read-only" } else { "" };
            notify(Warning, if folder { "New folder" } else { "New file" },
                &alloc::format!("Couldn't make {} here{}", name, why));
            None
        }
    }
}

/// The Properties panel's title and (label, value) rows: for `paths`, or
/// with none, for the folder `cwd`.
pub fn properties_of(paths: Vec<String>, cwd: &str) -> (String, Vec<(String, String)>) {
    let size_text = |b: u64| if b < 1024 { human_size(b) } else { alloc::format!("{} ({} bytes)", human_size(b), grouped(b)) };
    let count = |n: u64, one: &str, many: &str| if n == 1 { alloc::format!("1 {}", one) } else { alloc::format!("{} {}", n, many) };
    let parent = |p: &str| match p.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(i) => String::from(&p[..i]),
    };
    let mut rows: Vec<(String, String)> = Vec::new();
    let row = |rows: &mut Vec<(String, String)>, k: &str, v: String| rows.push((String::from(k), v));
    let title;
    if paths.len() > 1 {
        title = alloc::format!("{} items", paths.len());
        let (mut files, mut dirs, mut bytes, mut cut) = (0u64, 0u64, 0u64, false);
        for p in &paths {
            match VFS.stat(p) {
                Some(s) if s.is_dir => {
                    let (f, d, b, c) = tally(p);
                    dirs += 1 + d;
                    files += f;
                    bytes += b;
                    cut |= c;
                }
                Some(s) => { files += 1; bytes += s.size; }
                None => {}
            }
        }
        row(&mut rows, "Location", crate::userland::file_prefs::show_path(cwd));
        row(&mut rows, "Contains", alloc::format!("{}, {}", count(files, "file", "files"), count(dirs, "folder", "folders")));
        row(&mut rows, "Size", alloc::format!("{}{}", size_text(bytes), if cut { " or more" } else { "" }));
    } else {
        let path = paths.into_iter().next().unwrap_or_else(|| String::from(cwd));
        let name = if path == "/" { String::from("/") } else { String::from(path.rsplit('/').next().unwrap_or(&path)) };
        let st = VFS.stat(&path);
        let is_dir = path == "/" || st.is_some_and(|s| s.is_dir);
        let shown = crate::gui::shortcuts::shown_name(&name, is_dir);
        title = alloc::format!("{} properties", shown);
        row(&mut rows, "Name", String::from(shown));
        let kind = if is_dir {
            String::from(if VFS.holds_mount(&path) && path != "/" { "Folder (holds a disk)" } else { "Folder" })
        } else {
            match name.rfind('.').filter(|&i| i > 0 && i + 1 < name.len()) {
                Some(_) if shown.len() < name.len() => String::from("Shortcut"),
                Some(i) => alloc::format!("{} file", name[i + 1..].to_uppercase()),
                None => String::from("File"),
            }
        };
        row(&mut rows, "Type", kind);
        if shown.len() < name.len() {
            for (k, v) in crate::gui::shortcuts::properties(&path) { row(&mut rows, k, v); }
        }
        if path != "/" { row(&mut rows, "Location", crate::userland::file_prefs::show_path(&parent(&path))); }
        if is_dir {
            let (f, d, b, cut) = tally(&path);
            row(&mut rows, "Size", alloc::format!("{}{}", size_text(b), if cut { " or more" } else { "" }));
            row(&mut rows, "Contains", alloc::format!("{}, {}{}", count(f, "file", "files"), count(d, "folder", "folders"), if cut { " (or more)" } else { "" }));
        } else if let Some(s) = st {
            row(&mut rows, "Size", size_text(s.size));
        }
        if let Some(s) = st.filter(|s| s.mtime != 0) {
            row(&mut rows, "Modified", filetime_text(s.mtime));
        }
        let (owner, grants) = crate::security::access::describe(&path);
        row(&mut rows, "Owner", owner);
        if !grants.is_empty() {
            let list: Vec<String> = grants.iter()
                .map(|(who, rw)| alloc::format!("{} ({})", who, if *rw { "can change" } else { "can read" }))
                .collect();
            row(&mut rows, "Shared with", list.join(", "));
        }
    }
    (title, rows)
}

/// Copy (or move) a paste or drop's files with `clash` deciding names
/// already taken, then every File Manager on the folders involved (and the
/// desktop, if it's one) reads them again.
pub fn finish_transfer_to(t: &Transfer, clash: crate::gui::clipboard::Clash) {
    // On a worker thread, with a progress card; the folders involved are
    // read again as it goes and when it's done (gui::file_ops).
    crate::gui::file_ops::start(t.paths.clone(), t.dest.clone(), t.is_cut, clash, t.title, t.verb);
}

/// What's in a folder, counted for Properties: (files, folders, bytes,
/// stopped early). Only so many entries are counted, so a huge tree can't
/// hold up the desktop.
pub(crate) fn tally(root: &str) -> (u64, u64, u64, bool) {
    const LIMIT: usize = 5000;
    let (mut files, mut dirs, mut bytes, mut seen) = (0u64, 0u64, 0u64, 0usize);
    let mut stack = alloc::vec![String::from(root)];
    while let Some(dir) = stack.pop() {
        let Ok(list) = VFS.list_dir(&dir) else { continue };
        for e in list {
            if e.name == "." || e.name == ".." { continue; }
            seen += 1;
            if seen > LIMIT { return (files, dirs, bytes, true); }
            if e.file_type == crate::fs::vfs::FileType::Directory {
                dirs += 1;
                stack.push(alloc::format!("{}/{}", dir.trim_end_matches('/'), e.name));
            } else {
                files += 1;
                bytes += e.size;
            }
        }
    }
    (files, dirs, bytes, false)
}

/// Every File Manager showing `dir` but the one at `except`, read again.
/// Every File Manager showing folder `dir` reads it again.
pub fn refresh_file_managers_in(dir: &str) {
    refresh_file_managers_at(dir, None);
}

fn refresh_file_managers_at(dir: &str, except: Option<usize>) {
    // The desktop shows its folder too (not while its own code has it
    // locked: that code reads it again itself).
    if let Some(mut bg) = crate::gui::desktop::DESKTOP_BG.try_lock() {
        if bg.get_desktop_dir().trim_end_matches('/').eq_ignore_ascii_case(dir.trim_end_matches('/')) {
            bg.reload();
        }
    }
    for (i, slot) in FILE_MANAGER_POOL.iter().enumerate() {
        if Some(i) == except { continue; }
        if let Some(mut fm) = slot.try_lock() {
            if fm.window_id != 0 && fm.cwd.eq_ignore_ascii_case(dir) { fm.refresh(); }
        }
    }
}

/// Folders that changed, still to be read again (`refresh_changed`).
static STALE: Mutex<(Vec<String>, bool)> = Mutex::new((Vec::new(), false));

/// Read again what shows a folder something changed in (a program, the
/// terminal or another PC saved a file there): the File Managers and the
/// desktop. At most twice a second, and never while someone is in the middle
/// of something there: rows would move under the mouse. True: draw again.
pub fn refresh_changed(button_down: bool) -> bool {
    use core::sync::atomic::Ordering;
    use crate::arch::interrupts::TICKS;
    static LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    const EVERY_MS: u64 = 500;
    const DOUBLE_CLICK_MS: u64 = 600;
    let now = TICKS.load(Ordering::Relaxed);
    if button_down || now.saturating_sub(LAST.load(Ordering::Relaxed)) < EVERY_MS {
        return false;
    }
    LAST.store(now, Ordering::Relaxed);
    let mut stale = STALE.lock();
    let (new, more) = crate::fs::vfs::take_changed();
    crate::userland::programs::folders_changed(&new, more);
    // (How files are listed changed: every window's are.)
    stale.1 |= more | crate::userland::file_prefs::take_changed();
    for d in new {
        if !stale.0.iter().any(|s| s.eq_ignore_ascii_case(&d)) { stale.0.push(d); }
    }
    if stale.0.is_empty() && !stale.1 { return false; }
    let (dirs, all) = core::mem::take(&mut *stale);
    let changed = |dir: &str| {
        let dir = if dir.len() > 1 { dir.trim_end_matches('/') } else { dir };
        all || dirs.iter().any(|d| d.eq_ignore_ascii_case(dir))
    };
    let mut shown = false;
    let mut later = |dir: &str| if !stale.0.iter().any(|s| s.eq_ignore_ascii_case(dir)) { stale.0.push(String::from(dir)) };
    match crate::gui::desktop::DESKTOP_BG.try_lock() {
        Some(mut bg) => {
            let dir = bg.get_desktop_dir();
            if changed(&dir) {
                if bg.rename.is_some() || bg.panel.is_some() || now.saturating_sub(bg.selected_at) < DOUBLE_CLICK_MS {
                    later(&dir);
                } else {
                    bg.reload();
                    shown = true;
                }
            }
        }
        None => dirs.iter().for_each(|d| later(d)),
    }
    for slot in FILE_MANAGER_POOL.iter() {
        let Some(mut fm) = slot.try_lock() else {
            dirs.iter().for_each(|d| later(d));
            continue;
        };
        if fm.window_id == 0 || fm.in_bin() || !changed(&fm.cwd) { continue; }
        if fm.modal() || fm.thumb_grab.is_some() || now.saturating_sub(fm.last_click_ms) < DOUBLE_CLICK_MS {
            later(&fm.cwd);
        } else {
            fm.refresh();
            shown = true;
        }
    }
    shown
}

const FM_ROW_H: i32 = 22;
const FM_ADDRESS_H: u32 = 28;
const FM_STATUS_H: u32 = 20;
/// The list's column headings (not in the icon view).
const FM_HEADER_H: u32 = 22;
/// The icon view's cells, and its icons.
const FM_CELL_W: i32 = 96;
const FM_CELL_H: i32 = 104;
const FM_BIG_ICON: i32 = 64;
/// The address bar's view button (Icons / Details).
const FM_VIEW_W: i32 = 72;
/// The Quick Access sidebar: its width, shown in windows at least
/// FM_SIDE_MIN wide (a narrower one keeps its room for the list), and a
/// place's line.
const FM_SIDE_W: i32 = 148;
const FM_SIDE_MIN: u32 = 460;
const FM_PLACE_H: i32 = 24;

/// Where a File Manager's list columns are: the name from `name_x`,
/// `name_w` wide; the date and type where there's room for them; the size
/// right-aligned to `size_r`.
struct Cols {
    name_x: i32,
    name_w: i32,
    date_x: Option<i32>,
    type_x: Option<i32>,
    owner_x: Option<i32>,
    size_x: i32,
    size_r: i32,
}

impl Cols {
    /// For content from `cx`, `cw` wide, less `bar_room` for the scroll bar,
    /// the list sorted by `sorted`. With `owner`, whose each file is, where
    /// there's room for that too.
    fn new(cx: i32, cw: u32, bar_room: i32, sorted: SortBy, owner: bool) -> Self {
        const SIZE_W: i32 = 76;
        const TYPE_W: i32 = 176;
        const DATE_W: i32 = 132;
        const OWNER_W: i32 = 96;
        let size_r = cx + cw as i32 - 8 - bar_room;
        let size_x = size_r - SIZE_W;
        let name_x = cx + 30;
        let room = size_x - name_x;
        // The name keeps at least 120 px beside one of them, 140 beside
        // both. Where only one fits it's the date, unless the list is
        // sorted by type: the column sorted by stays in view.
        let both = room - DATE_W - TYPE_W >= 140;
        let (show_date, show_type) = if sorted == SortBy::Type {
            (both, room - TYPE_W >= 120)
        } else {
            (room - DATE_W >= 120, both)
        };
        let owner_x = (owner && room - DATE_W - TYPE_W - OWNER_W >= 180).then_some(size_x - OWNER_W);
        let type_x = show_type.then_some(owner_x.unwrap_or(size_x) - TYPE_W);
        let date_x = show_date.then(|| type_x.unwrap_or(size_x) - DATE_W);
        let name_end = date_x.or(type_x).unwrap_or(size_x) - 8;
        Cols { name_x, name_w: (name_end - name_x).max(40), date_x, type_x, owner_x, size_x, size_r }
    }

    /// The column a heading click at x is on (None: one that isn't sorted by).
    fn at(&self, x: i32) -> Option<SortBy> {
        Some(if x >= self.size_x { SortBy::Size }
        else if self.owner_x.is_some_and(|o| x >= o) { return None }
        else if self.type_x.is_some_and(|t| x >= t) { SortBy::Type }
        else if self.date_x.is_some_and(|d| x >= d) { SortBy::Date }
        else { SortBy::Name })
    }
}

impl Scrollable for FileManagerState {
    fn window_id(&self) -> u32 { self.window_id }
    /// In the icon view a "row" is a line of cells.
    fn area(&self, win: Rect) -> ScrollArea {
        // The list's width: the window's, less the sidebar.
        let f = self.frame(win);
        self.view_w.set(f.list.w);
        let header = if self.icons_view { 0 } else { FM_HEADER_H as i32 };
        let h = (f.bottom - f.top - header).max(0) as u32;
        let line_h = if self.icons_view { FM_CELL_H } else { FM_ROW_H };
        ScrollArea { right: f.list.x + f.list.w as i32 - 1, y: f.top + header, h, rows: ((h as i32 / line_h) as usize).max(1) }
    }
    fn total(&self) -> usize {
        let per = self.per_line();
        (self.entries.len() + per - 1) / per
    }
    fn raw_top(&self) -> usize { self.scroll_y as usize }
    fn set_top(&mut self, top: usize, _max: usize) { self.scroll_y = top as u32; }
    fn grab(&self) -> Option<i32> { self.thumb_grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.thumb_grab = grab; }
}

#[derive(Clone)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    /// Last write, as a FILETIME (0: not known); in the Recycle Bin, when
    /// it was deleted.
    pub mtime: i64,
    /// In the Recycle Bin: what it is there (`name` is the name it had).
    pub bin: Option<crate::userland::recycle::Item>,
}

/// What a File Manager's list is sorted by (a click on a column's heading).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy { Name, Date, Type, Size }

/// Names as people read them: letters without regard to case, and runs of
/// digits by their value ("file2" before "file10").
pub fn natural_cmp(a: &str, b: &str) -> core::cmp::Ordering {
    use core::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut core::iter::Peekable<core::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(&c) = it.peek() {
                        if !c.is_ascii_digit() { break; }
                        digits.push(c);
                        it.next();
                    }
                    digits
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m0, n0) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let ord = m0.len().cmp(&n0.len()).then_with(|| m0.cmp(n0));
                if ord != Ordering::Equal { return ord; }
            }
            (Some(c), Some(d)) => {
                let ord = c.to_lowercase().cmp(d.to_lowercase());
                if ord != Ordering::Equal { return ord; }
                x.next();
                y.next();
            }
        }
    }
}

/// The icon view's margin, for FileManagerState::index_at: empty space.
const FM_EMPTY: usize = usize::MAX;
/// From one line of an icon's label to the next.
pub const LABEL_LINE_H: i32 = 15;

/// A size for the list's Size column: KB from 1 KB, as Explorer shows it,
/// MB and GB with a decimal under 10.
pub(crate) fn list_size(n: u64) -> String {
    const K: u64 = 1024;
    if n < K { return alloc::format!("{} B", n); }
    if n < K * K { return alloc::format!("{} KB", (n + K - 1) / K); }
    let (unit, div) = if n < K * K * K { ("MB", K * K) } else { ("GB", K * K * K) };
    let tenths = n * 10 / div;
    if tenths < 100 { alloc::format!("{}.{} {}", tenths / 10, tenths % 10, unit) } else { alloc::format!("{} {}", n / div, unit) }
}

/// An icon's label in up to two lines of `w` pixels: broken after a space,
/// '.', '-' or '_' where one falls on the first line, else where it's full;
/// the second line ends with an ellipsis if it's still too long.
pub fn label_lines(r: &Renderer, name: &str, w: i32) -> (String, Option<String>) {
    if r.text_width(name) <= w { return (String::from(name), None); }
    let chars: Vec<char> = name.chars().collect();
    let mut fit = 0;
    let mut line = String::new();
    for (k, &c) in chars.iter().enumerate() {
        line.push(c);
        if r.text_width(&line) > w { break; }
        fit = k + 1;
    }
    let fit = fit.max(1);
    let brk = chars[..fit].iter().rposition(|&c| c == ' ' || c == '.' || c == '-' || c == '_')
        .filter(|&k| k > 0 && k + 1 < chars.len())
        .map_or(fit, |k| k + 1);
    let one: String = chars[..brk].iter().collect();
    let rest: String = chars[brk..].iter().collect();
    (String::from(one.trim_end()), Some(r.fit_text(rest.trim_start(), w)))
}

/// Sort `entries` by `by` (reversed with `desc`), folders before files as
/// Explorer has them; ties go by name. A ".." first stays first.
pub fn sort_entries(entries: &mut [FileEntry], by: SortBy, desc: bool) {
    let from = usize::from(entries.first().is_some_and(|e| e.name == ".."));
    entries[from..].sort_by(|a, b| {
        let key = match by {
            SortBy::Name => core::cmp::Ordering::Equal,
            SortBy::Date => a.mtime.cmp(&b.mtime),
            SortBy::Size => a.size.cmp(&b.size),
            // In the Recycle Bin, that column is where it came from.
            SortBy::Type => match (&a.bin, &b.bin) {
                (Some(x), Some(y)) => x.folder().to_lowercase().cmp(&y.folder().to_lowercase()),
                _ => crate::gui::file_icons::type_label(&a.name, a.is_dir)
                    .to_lowercase().cmp(&crate::gui::file_icons::type_label(&b.name, b.is_dir).to_lowercase()),
            },
        };
        let within = key.then_with(|| natural_cmp(&a.name, &b.name));
        b.is_dir.cmp(&a.is_dir).then(if desc { within.reverse() } else { within })
    });
}

/// The folder `path` is in ("/" for "/" and its entries).
pub fn parent_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(i) => String::from(&path[..i]),
    }
}

/// A path typed in the address bar, from folder `cwd`: absolute, or
/// relative to it, with "." and ".." (and "\" read as "/"). Each name is
/// matched as the folder spells it, so "/fonts" finds "/FONTS". The full
/// path and whether it is a folder; None if there's no such entry.
pub(crate) fn resolve_path(cwd: &str, typed: &str) -> Option<(String, bool)> {
    let typed = typed.replace('\\', "/");
    let mut parts: Vec<String> = if typed.starts_with('/') {
        Vec::new()
    } else {
        cwd.split('/').filter(|s| !s.is_empty()).map(String::from).collect()
    };
    for comp in typed.split('/') {
        match comp.trim() {
            "" | "." => {}
            ".." => { parts.pop(); }
            c => parts.push(String::from(c)),
        }
    }
    let mut path = String::from("/");
    let mut is_dir = true;
    for comp in &parts {
        if !is_dir { return None; }
        let joined = |name: &str| if path == "/" { alloc::format!("/{}", name) } else { alloc::format!("{}/{}", path, name) };
        let listed = VFS.list_dir(&path).ok().and_then(|list| {
            list.iter()
                .find(|e| e.name == *comp)
                .or_else(|| list.iter().find(|e| e.name.eq_ignore_ascii_case(comp)))
                .map(|e| (e.name.clone(), e.file_type == crate::fs::vfs::FileType::Directory))
        });
        let (name, dir) = match listed {
            Some(found) => found,
            // A mount point need not be listed in its parent.
            None => {
                let st = VFS.stat(&joined(comp))?;
                (comp.clone(), st.is_dir)
            }
        };
        path = joined(&name);
        is_dir = dir;
    }
    Some((path, is_dir))
}

impl FileManagerState {
    /// Const-safe empty state for static initialisation.
    pub const fn new_const() -> Self {
        Self {
            window_id: 0,
            cwd:       String::new(),
            entries:   Vec::new(),
            selected:  None,
            scroll_y:  0,
            multi_selected: Vec::new(),
            dragging_entry: None,
            drag_start_x: 0,
            drag_start_y: 0,
            is_dragging: false,
            last_click_ms: 0,
            last_click_row: None,
            notice: None,
            thumb_grab: None,
            rename: None,
            confirm_delete: None,
            properties: None,
            path_edit: None,
            back: Vec::new(),
            forward: Vec::new(),
            cursor: None,
            find: String::new(),
            find_ms: 0,
            confirm_replace: None,
            sort: SortBy::Name,
            sort_desc: false,
            icons_view: false,
            view_w: core::cell::Cell::new(0),
            embed: core::cell::Cell::new(None),
            pick: None,
            confirm_save: None,
            icon_panel: None,
        }
    }

    /// Entry `i` is selected (drawn highlighted; copied, cut and dragged).
    pub fn is_selected(&self, i: usize) -> bool {
        if self.multi_selected.is_empty() { self.selected == Some(i) } else { self.multi_selected.contains(&i) }
    }

    /// The selected entries' full paths, in list order (not "..").
    pub fn selected_paths(&self) -> Vec<String> {
        (0..self.entries.len())
            .filter(|&i| self.is_selected(i) && self.entries[i].name != "..")
            .map(|i| self.entry_path(i))
            .collect()
    }

    /// Entry `i`'s path (in the Recycle Bin, where it's kept there).
    fn entry_path(&self, i: usize) -> String {
        if let Some(item) = self.entries[i].bin.as_ref() {
            return crate::userland::recycle::stored_path(&item.id).unwrap_or_default();
        }
        let name = &self.entries[i].name;
        if self.cwd == "/" { alloc::format!("/{}", name) } else { alloc::format!("{}/{}", self.cwd, name) }
    }

    /// Is this window showing the Recycle Bin?
    pub fn in_bin(&self) -> bool {
        crate::userland::recycle::is_bin(&self.cwd)
    }

    /// The selected entries of the Recycle Bin.
    fn selected_bin_items(&self) -> Vec<crate::userland::recycle::Item> {
        (0..self.entries.len())
            .filter(|&i| self.is_selected(i))
            .filter_map(|i| self.entries[i].bin.clone())
            .collect()
    }

    /// Show the Recycle Bin.
    pub fn open_bin(&mut self) {
        if self.modal() { return; }
        self.go_to(String::from(crate::userland::recycle::BIN), true);
    }

    /// Ctrl+A: every entry but "..".
    pub fn select_all(&mut self) {
        self.cursor = None;
        self.multi_selected = (0..self.entries.len()).filter(|&i| self.entries[i].name != "..").collect();
        if self.selected.is_none() { self.selected = self.multi_selected.first().copied(); }
    }

    pub fn refresh(&mut self) {
        // Set default cwd if not yet initialised.
        if self.cwd.is_empty() { self.cwd = String::from("/"); }
        // Rows are numbered by place in the list, which can change: the
        // selected entries are found again by name afterwards.
        let multi: Vec<String> = self.multi_selected.iter()
            .filter_map(|&i| self.entries.get(i))
            .map(|e| e.name.clone())
            .collect();
        let anchor = self.selected.and_then(|i| self.entries.get(i)).map(|e| e.name.clone());
        self.cursor = None;
        self.entries.clear();
        self.list_entries();
        self.selected = anchor.and_then(|n| self.entries.iter().position(|e| e.name == n));
        self.multi_selected = (0..self.entries.len()).filter(|&i| multi.contains(&self.entries[i].name)).collect();
    }

    /// refresh: read the folder into `entries` (and the notice).
    fn list_entries(&mut self) {
        self.notice = None;
        if crate::userland::recycle::is_bin(&self.cwd) {
            for item in crate::userland::recycle::list() {
                self.entries.push(FileEntry {
                    name: String::from(item.name()),
                    size: item.size,
                    is_dir: item.is_dir,
                    mtime: item.deleted,
                    bin: Some(item),
                });
            }
            if self.entries.is_empty() { self.notice = Some("The Recycle Bin is empty"); }
            sort_entries(&mut self.entries, self.sort, self.sort_desc);
            return;
        }
        let prefs = crate::userland::file_prefs::get();
        // Windows has no row for the folder above (Up is in the bar).
        if self.cwd != "/" && !prefs.windows {
            self.entries.push(FileEntry { name: String::from(".."), size: 0, is_dir: true, mtime: 0, bin: None });
        }
        // Another user's folder (security::access): shown as no access.
        if !crate::security::access::user_may_quiet(&self.cwd, crate::security::access::Op::Read) {
            self.notice = Some("You don't have access to this folder");
            return;
        }
        match VFS.list_dir(&self.cwd) {
            Ok(list) => {
                // The Recycle Bin's folder is shown as the bin, not here.
                let list: Vec<_> = list.into_iter()
                    .filter(|e| !(e.name.eq_ignore_ascii_case(".recycle") && crate::userland::recycle::in_bin_folder(&self.join(&e.name))))
                    .collect();
                let any = !list.is_empty();
                if !any { self.notice = Some("This folder is empty"); }
                for e in list {
                    if !prefs.hidden && (e.name.starts_with('.') || crate::userland::home_folders::is_own(&self.cwd, &e.name)) { continue; }
                    // What a program can't use isn't offered to it.
                    let is_dir = e.file_type == crate::fs::vfs::FileType::Directory;
                    if self.pick.as_ref().is_some_and(|k| !k.lists(&e.name, is_dir)) { continue; }
                    self.entries.push(FileEntry {
                        name:   e.name.clone(),
                        size:   e.size,
                        is_dir: e.file_type == crate::fs::vfs::FileType::Directory,
                        mtime:  e.mtime,
                        bin:    None,
                    });
                }
                if any && !self.entries.iter().any(|e| e.name != "..") {
                    self.notice = Some(if self.pick.is_some() { "Nothing here is of this kind" } else { "Everything in this folder is hidden" });
                }
                sort_entries(&mut self.entries, self.sort, self.sort_desc);
            }
            Err(_) => self.notice = Some("This folder can't be read"),
        }
    }

    /// Into the entry `name` of this folder, or ".." to its parent.
    pub fn navigate(&mut self, name: &str) {
        let to = if name == ".." {
            parent_dir(&self.cwd)
        } else {
            self.join(name)
        };
        self.go_to(to, true);
    }

    /// Show folder `to`; with `record`, the folder left is remembered for
    /// Back (and Forward is forgotten), as Explorer does. Coming up out of a
    /// folder selects it.
    fn go_to(&mut self, to: String, record: bool) {
        let from = core::mem::replace(&mut self.cwd, to);
        if record && from != self.cwd {
            self.back.push(from.clone());
            if self.back.len() > FM_HISTORY { self.back.remove(0); }
            self.forward.clear();
        }
        self.path_edit = None;
        self.selected = None;
        self.cursor = None;
        self.multi_selected.clear();
        self.scroll_y = 0;
        self.thumb_grab = None;
        self.last_click_row = None;
        self.refresh();
        // The child of the new folder that the old one was in, if any.
        let prefix = if self.cwd == "/" { String::from("/") } else { alloc::format!("{}/", self.cwd) };
        if from.len() > prefix.len() && from.starts_with(&prefix) {
            let child = from[prefix.len()..].split('/').next().unwrap_or("");
            if let Some(i) = self.entries.iter().position(|e| e.name == child) {
                self.selected = Some(i);
                self.scroll_to(i);
            }
        }
    }

    /// Show folder `path`, as a program wants (userland::file_picker).
    pub fn show_folder(&mut self, path: &str) { self.go_to(String::from(path), true); }

    /// Back (Backspace, Alt+Left, the < button).
    pub fn go_back(&mut self) {
        let Some(to) = self.back.pop() else { return };
        let here = self.cwd.clone();
        self.forward.push(here);
        self.go_to(to, false);
    }

    /// Forward (Alt+Right, the > button).
    pub fn go_forward(&mut self) {
        let Some(to) = self.forward.pop() else { return };
        let here = self.cwd.clone();
        self.back.push(here);
        self.go_to(to, false);
    }

    /// Whether there's somewhere to go: Back, Forward and Up.
    pub fn can_go(&self) -> [bool; 3] {
        [!self.back.is_empty(), !self.forward.is_empty(), self.cwd != "/" && !self.in_bin()]
    }

    /// The wheel over the files.
    pub fn wheel(&mut self, by: i32) {
        if let Some((_, list)) = self.geometry() { self.scroll_rows(by * WHEEL_ROWS, list.rows); }
    }

    /// Up to the parent folder (Alt+Up, the ^ button).
    pub fn go_up(&mut self) {
        if self.cwd != "/" && !self.in_bin() {
            let to = parent_dir(&self.cwd);
            self.go_to(to, true);
        }
    }

    /// The text box that has the keyboard: the rename box or the address
    /// bar (clipboard keys edit its text).
    pub fn edit_box(&mut self) -> Option<&mut NameEdit> {
        if self.rename.is_some() {
            self.rename.as_mut()
        } else if self.path_edit.is_some() {
            self.path_edit.as_mut()
        } else {
            self.pick.as_mut().filter(|k| k.name_focus).map(|k| &mut k.name)
        }
    }

    pub fn edit_box_ref(&self) -> Option<&NameEdit> {
        self.rename.as_ref().or(self.path_edit.as_ref()).or(self.pick.as_ref().filter(|k| k.name_focus).map(|k| &k.name))
    }

    /// Alt+D, F4, or a click on the address bar: type a path there.
    pub fn begin_path_edit(&mut self) {
        if self.modal() { return; }
        self.path_edit = Some(NameEdit::for_path(&crate::userland::file_prefs::show_path(&self.cwd)));
    }

    /// Enter in the address bar: go to the folder typed, or open the file;
    /// if there's no such thing, say so and leave the text to be put right.
    fn commit_path(&mut self) {
        let Some(edit) = self.path_edit.as_ref() else { return };
        let typed = edit.text();
        if self.go_typed(&typed) { self.path_edit = None; }
    }

    /// Go to the path typed (as either style writes it), or open the file it
    /// is. False if there's no such thing (said so).
    pub fn go_typed(&mut self, typed: &str) -> bool {
        let typed = crate::userland::file_prefs::typed_path(typed);
        let typed = typed.as_str();
        if typed.is_empty() || typed == self.cwd { return true; }
        if typed.eq_ignore_ascii_case(crate::userland::recycle::BIN) {
            self.go_to(String::from(crate::userland::recycle::BIN), true);
            return true;
        }
        // A path typed in the bin starts from the top.
        let base = if self.in_bin() { String::from("/") } else { self.cwd.clone() };
        match resolve_path(&base, typed) {
            Some((path, true)) => {
                // user_may says why not, and the box stays.
                let may = crate::security::access::user_may(&path, crate::security::access::Op::Read);
                if may { self.go_to(path, true); }
                may
            }
            Some((path, false)) => {
                let name = String::from(path.rsplit('/').next().unwrap_or(&path));
                open_file_absolute(&path, &name);
                true
            }
            None => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "File Manager",
                    &alloc::format!("Can't find \"{}\". Check the spelling and try again.", typed));
                false
            }
        }
    }

    /// All of the window.
    pub fn paint(&self) { self.paint_part(None, None); }

    /// The window, or with `part`, that part of it where VSH has put it
    /// (embed), in `palette`'s colours.
    pub fn paint_part(&self, part: Option<Part>, palette: Option<crate::gui::gui_toolkit::ColorPalette>) {
        let wm = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let rect = win.rect;
        let list = self.area(rect);
        // The list's part of the window (right of the sidebar).
        let lw = self.list_win(rect);
        // Files being dragged over this window: the folder they'd go into
        // is outlined (drop_files), in the list or the sidebar.
        let (mx, my) = {
            let m = crate::task::mouse::MOUSE_STATE.lock();
            (m.x as i32, m.y as i32)
        };
        let over = wm.content_at(mx, my) == Some(self.window_id);
        drop(wm);
        let sources = if over {
            GLOBAL_DRAG_DROP.try_lock().and_then(|d| d.as_ref().filter(|s| s.is_dragging).map(|s| s.sources.clone()))
        } else {
            None
        };
        let (drop_row, drop_place) = match sources {
            Some(src) if self.in_side(rect, mx, my) => (None, self.place_at(rect, mx, my).filter(|pl| Self::place_takes(pl, &src))),
            Some(src) => (self.drop_row(lw, &list, mx, my, &src), None),
            None => (None, None),
        };
        let r  = Renderer::new(0);
        let t  = ACTIVE_THEME.lock();
        let p  = palette.unwrap_or(t.palette);
        drop(t);

        // One of its parts, in a window VSH draws the rest of.
        if let Some(part) = part {
            match part {
                Part::Files => self.paint_list(&r, lw, &list, drop_row, p),
                Part::Places => self.paint_side(&r, rect, drop_place.as_ref(), p),
                Part::Address => self.paint_address(&r, rect, p),
                Part::Name => if let Some(pick) = self.pick.as_ref() {
                    paint_text_box(&r, &pick.name, self.pick_name_rect(rect), pick.name_focus && self.path_edit.is_none() && !self.modal(), p);
                }
            }
            return;
        }

        let cx = rect.x + 1;
        let cy = rect.y + 36;
        let cw = rect.w.saturating_sub(2);

        // Address bar: Back, Forward, Up, the path (typed over in
        // paint_edit while path_edit is open), and the view button.
        r.fill_rect(Rect::new(cx, cy, cw, FM_ADDRESS_H), p.surface);
        r.stroke_rect(Rect::new(cx, cy, cw, FM_ADDRESS_H), p.border);
        let can = self.can_go();
        for (i, label) in ["<", ">", "^"].iter().enumerate() {
            let b = Self::nav_button(rect, i as i32);
            r.fill_rect(b, p.background);
            r.stroke_rect(b, p.border);
            let w = r.text_width(label);
            let tc = if can[i] { p.text_primary } else { p.text_secondary };
            r.draw_text(label, b.x + (b.w as i32 - w) / 2, b.y + 5, tc);
        }
        {
            let b = Self::view_button(rect);
            r.fill_rect(b, p.background);
            r.stroke_rect(b, p.border);
            // What a click changes to.
            let label = if self.icons_view { "Details" } else { "Icons" };
            let w = r.text_width(label);
            r.draw_text(label, b.x + (b.w as i32 - w) / 2, b.y + 5, p.text_primary);
        }
        self.paint_address(&r, rect, p);

        self.paint_side(&r, rect, drop_place.as_ref(), p);
        self.paint_list(&r, lw, &list, drop_row, p);

        r.fill_rect(Rect::new(cx, list.y + list.h as i32, cw, FM_STATUS_H), p.surface);
        r.draw_text(&alloc::format!("  {}", self.status()), cx + 4, list.y + list.h as i32 + 4, p.text_secondary);
    }

    /// The address bar's box: the path being typed, or the folder shown. In
    /// the Windows style each folder on the way there is a place to click.
    fn paint_address(&self, r: &Renderer, win: Rect, p: crate::gui::gui_toolkit::ColorPalette) {
        let field = self.path_rect(win);
        if let Some(edit) = self.path_edit.as_ref() {
            paint_edit_box(r, edit, field, p);
            return;
        }
        r.fill_rect(field, p.background);
        r.stroke_rect(field, p.border);
        let _clip = ClipTo::new(Rect::new(field.x + 1, field.y, field.w.saturating_sub(2), field.h));
        let y = field.y + ((field.h as i32 - 9) / 2).max(0);
        let crumbs = self.crumbs(win);
        if !crumbs.is_empty() {
            let (mx, my) = {
                let m = crate::task::mouse::MOUSE_STATE.lock();
                (m.x as i32, m.y as i32)
            };
            if parent_dir(&crumbs[0].1) != crumbs[0].1 {
                // More on the way than fits.
                r.draw_text("...", field.x + 6, y, p.text_secondary);
            }
            for (i, (label, _, at)) in crumbs.iter().enumerate() {
                if at.contains(mx, my) { r.fill_rect(Rect::new(at.x, at.y + 2, at.w, at.h.saturating_sub(4)), p.selection); }
                r.draw_text(label, at.x + CRUMB_PAD, y, p.text_primary);
                if i + 1 < crumbs.len() {
                    // A small arrow, pointing on.
                    let (ax, ay) = (at.x + at.w as i32 + CRUMB_GAP / 2 - 2, field.y + field.h as i32 / 2);
                    for k in 0..4 { r.fill_rect(Rect::new(ax + k, ay - 3 + k, 1, (7 - 2 * k) as u32), p.text_secondary); }
                }
            }
            return;
        }
        // A long path shows its end, the folder you're in.
        let room = field.w as i32 - 12;
        let path = crate::userland::file_prefs::show_path(&self.cwd);
        let mut shown: &str = &path;
        let mut cut = false;
        while r.text_width(shown) + if cut { r.text_width("...") } else { 0 } > room && !shown.is_empty() {
            let next = shown.char_indices().nth(1).map_or(shown.len(), |(i, _)| i);
            shown = &shown[next..];
            cut = true;
        }
        let text = if cut { alloc::format!("...{}", shown) } else { String::from(shown) };
        r.draw_text(&text, field.x + 6, y, p.text_primary);
    }

    /// The folders from the disk to the one shown, as the Windows style's
    /// address bar has them: name, path and place. The last ones, if they
    /// don't all fit; none in the Unix style and the Recycle Bin.
    fn crumbs(&self, win: Rect) -> Vec<(String, String, Rect)> {
        if self.in_bin() || !crate::userland::file_prefs::get().windows { return Vec::new(); }
        let r = Renderer::new(0);
        let field = self.path_rect(win);
        let mut all = alloc::vec![(String::from("C:"), String::from("/"))];
        let mut path = String::new();
        for part in self.cwd.split('/').filter(|x| !x.is_empty()) {
            path.push('/');
            path.push_str(part);
            all.push((String::from(part), path.clone()));
        }
        // From the end, as many as there's room for (with "..." before them).
        let cut_w = r.text_width("...") + 8;
        let most = (field.w as i32 - 24).max(40);
        let widths: Vec<i32> = all.iter().map(|c| r.text_width(&c.0).min(most - 2 * CRUMB_PAD) + 2 * CRUMB_PAD).collect();
        let mut first = all.len() - 1;
        let mut used = widths[first];
        while first > 0 {
            let more = used + widths[first - 1] + CRUMB_GAP;
            if more + if first > 1 { cut_w } else { 0 } > most { break; }
            used = more;
            first -= 1;
        }
        let mut x = field.x + 2 + if first > 0 { cut_w } else { 0 };
        let mut out = Vec::new();
        for (i, (label, path)) in all.into_iter().enumerate().skip(first) {
            let label = r.fit_text(&label, widths[i] - 2 * CRUMB_PAD);
            out.push((label, path, Rect::new(x, field.y + 1, widths[i] as u32, field.h.saturating_sub(2))));
            x += widths[i] + CRUMB_GAP;
        }
        out
    }

    /// The folder at (x, y) in the address bar, if its folders are there to
    /// click.
    fn crumb_at(&self, win: Rect, x: i32, y: i32) -> Option<String> {
        if self.path_edit.is_some() { return None; }
        self.crumbs(win).into_iter().find(|c| c.2.contains(x, y)).map(|c| c.1)
    }

    /// The box for the name of the file a program opens or saves.
    fn pick_name_rect(&self, win: Rect) -> Rect {
        let n = self.embed.get().map_or(Rect::new(0, 0, 0, 0), |e| e.name);
        Rect::new(win.x + n.x, win.y + n.y, n.w, n.h)
    }

    /// "12 items", and how many are selected (".." isn't an item in the
    /// folder).
    pub fn status(&self) -> String {
        let real = |i: &usize| self.entries[*i].name != "..";
        let count = (0..self.entries.len()).filter(real).count();
        let chosen = (0..self.entries.len()).filter(real).filter(|&i| self.is_selected(i)).count();
        let mut status = if count == 1 { String::from("1 item") } else { alloc::format!("{} items", count) };
        if chosen > 0 { status.push_str(&alloc::format!("     {} selected", chosen)); }
        status
    }

    /// The list (or icons), what's being asked over it, and its scroll bar,
    /// for a list at `lw`.
    fn paint_list(&self, r: &Renderer, lw: Rect, list: &ScrollArea, drop_row: Option<usize>,
                  p: crate::gui::gui_toolkit::ColorPalette) {
        r.fill_rect(Rect::new(lw.x + 1, list.y, lw.w.saturating_sub(2), list.h), p.background);
        let rename_row = self.rename_row();
        if self.icons_view {
            self.paint_icons(r, lw, list, drop_row, rename_row, p);
        } else {
            self.paint_details(r, lw, list, drop_row, rename_row, p);
        }

        if let Some(notice) = self.notice {
            // Below the ".." entry, if there is one.
            let ny = if self.icons_view {
                list.y + if self.entries.is_empty() { 0 } else { FM_CELL_H } + 10
            } else {
                list.y + (self.entries.len().saturating_sub(self.top(list.rows))) as i32 * FM_ROW_H + 10
            };
            r.draw_text(notice, lw.x + 17, ny, p.text_secondary);
        }

        self.draw_bar(r, *list, p.surface, p.border, p.accent);
        if let (Some(edit), Some(f)) = (self.rename.as_ref(), rename_row.and_then(|row| self.rename_rect(lw, list, row))) {
            paint_edit_box(r, edit, f, p);
        }
        self.paint_panels(r, lw, list, p);
    }

    /// The list's columns, for a window at `win`.
    fn cols(&self, win: Rect, list: &ScrollArea) -> Cols {
        let bar_room = if self.thumb(*list).is_some() { BAR_W } else { 0 };
        Cols::new(win.x + 1, win.w.saturating_sub(2), bar_room, self.sort, !self.in_bin() && !crate::userland::file_prefs::get().windows)
    }

    /// The details view: headings to sort by, then a row for each entry
    /// with its icon, name, date, type and size.
    fn paint_details(&self, r: &Renderer, win: Rect, list: &ScrollArea, drop_row: Option<usize>,
                     rename_row: Option<usize>, p: crate::gui::gui_toolkit::ColorPalette) {
        let cx = win.x + 1;
        let cw = win.w.saturating_sub(2);
        let cols = self.cols(win, list);

        // Headings, the one sorted by with an arrow: up, A to Z (or oldest,
        // smallest, first); down, the other way.
        let hy = list.y - FM_HEADER_H as i32;
        r.fill_rect(Rect::new(cx, hy, cw, FM_HEADER_H), p.surface);
        r.fill_rect(Rect::new(cx, hy + FM_HEADER_H as i32 - 1, cw, 1), p.border);
        let size_label = "Size";
        let size_lx = cols.size_r - r.text_width(size_label);
        let mut heads = alloc::vec![(SortBy::Name, "Name", cx + 8)];
        // In the Recycle Bin: when each was deleted, and where from.
        let bin = self.in_bin();
        if let Some(x) = cols.date_x { heads.push((SortBy::Date, if bin { "Date deleted" } else { "Date modified" }, x)); }
        if let Some(x) = cols.type_x { heads.push((SortBy::Type, if bin { "Original location" } else { "Type" }, x)); }
        heads.push((SortBy::Size, size_label, size_lx));
        if let Some(x) = cols.owner_x {
            r.fill_rect(Rect::new(x - 6, hy + 4, 1, FM_HEADER_H - 8), p.border);
            r.draw_text("Owner", x, hy + 5, p.text_secondary);
        }
        for &(by, label, x) in heads.iter() {
            if by != SortBy::Name {
                // A divider before each column but the first.
                let dx = if by == SortBy::Size { cols.size_x } else { x - 6 };
                r.fill_rect(Rect::new(dx, hy + 4, 1, FM_HEADER_H - 8), p.border);
            }
            r.draw_text(label, x, hy + 5, p.text_secondary);
            if by == self.sort {
                // Right of the label; left of the right-aligned Size.
                let ax = if by == SortBy::Size { x - 12 } else { x + r.text_width(label) + 6 };
                let ay = hy + FM_HEADER_H as i32 / 2 - 2;
                for k in 0..4 {
                    // Up: narrow at the top; down: narrow at the bottom.
                    let row = if self.sort_desc { 3 - k } else { k };
                    r.fill_rect(Rect::new(ax + 3 - row, ay + k, (row * 2 + 1) as u32, 1), p.text_secondary);
                }
            }
        }

        let start = self.top(list.rows);
        for (i, entry) in self.entries.iter().enumerate().skip(start).take(list.rows) {
            let ey     = list.y + (i - start) as i32 * FM_ROW_H;
            let row_bg = if self.is_selected(i)  { p.selection }
                         else if i % 2 == 0           { p.background }
                         else                          { p.surface };
            r.fill_rect(Rect::new(cx, ey, cw, FM_ROW_H as u32), row_bg);
            if drop_row == Some(i) {
                r.stroke_rect(Rect::new(cx + 1, ey, cw.saturating_sub(2), FM_ROW_H as u32), p.accent);
            }
            crate::gui::file_icons::draw_entry(r, || self.entry_path(i), &entry.name, entry.is_dir, entry.size, entry.mtime, false, cx + 8, ey + 3, 16, p);
            // The rename box covers the name while renaming.
            if rename_row != Some(i) {
                let name = r.fit_text(crate::gui::shortcuts::shown_name(&entry.name, entry.is_dir), cols.name_w);
                r.draw_text(&name, cols.name_x, ey + 6, p.text_primary);
            }
            if entry.name == ".." { continue; }
            if let Some(x) = cols.date_x {
                if entry.mtime > 0 {
                    r.draw_text(&filetime_text(entry.mtime), x, ey + 6, p.text_secondary);
                }
            }
            if let Some(x) = cols.type_x {
                let label = match entry.bin.as_ref() {
                    Some(item) => item.folder(),
                    None => crate::gui::file_icons::type_label(&entry.name, entry.is_dir),
                };
                let ty = r.fit_text(&label, cols.owner_x.unwrap_or(cols.size_x) - x - 8);
                r.draw_text(&ty, x, ey + 6, p.text_secondary);
            }
            if let Some(x) = cols.owner_x {
                let (owner, _) = crate::security::access::describe(&self.entry_path(i));
                let owner = owner.split(" (").next().unwrap_or("");
                r.draw_text(&r.fit_text(owner, cols.size_x - x - 8), x, ey + 6, p.text_secondary);
            }
            // A folder's size is known in the bin (counted when deleted).
            if !entry.is_dir || entry.bin.is_some() {
                let size = list_size(entry.size);
                r.draw_text(&size, cols.size_r - r.text_width(&size), ey + 6, p.text_secondary);
            }
        }
    }

    /// The icon view: a grid of cells, each a big icon (a picture's
    /// thumbnail, once made) over its name in up to two lines. The line cut
    /// off at the bottom shows as far as it fits.
    fn paint_icons(&self, r: &Renderer, win: Rect, list: &ScrollArea, drop_row: Option<usize>,
                   rename_row: Option<usize>, p: crate::gui::gui_toolkit::ColorPalette) {
        // Drawing is kept to the list (the part-shown line).
        let _clip = ClipTo::new(Rect::new(win.x + 1, list.y, win.w.saturating_sub(2), list.h));
        let per = self.per_line();
        let first = self.top(list.rows) * per;
        let shown = (list.rows + 1) * per;
        for (i, entry) in self.entries.iter().enumerate().skip(first).take(shown) {
            let Some(c) = self.item_rect(win, list, i) else { continue };
            let inner = Rect::new(c.x + 2, c.y + 2, c.w - 4, c.h - 4);
            if self.is_selected(i) { r.fill_rect(inner, p.selection); }
            if drop_row == Some(i) { r.stroke_rect(inner, p.accent); }
            let (ix, iy) = (c.x + (FM_CELL_W - FM_BIG_ICON) / 2, c.y + 4);
            crate::gui::file_icons::draw_entry(r, || self.entry_path(i), &entry.name, entry.is_dir, entry.size, entry.mtime, true, ix, iy, FM_BIG_ICON, p);
            if rename_row == Some(i) { continue; }
            let (one, two) = label_lines(r, crate::gui::shortcuts::shown_name(&entry.name, entry.is_dir), FM_CELL_W - 8);
            let ly = iy + FM_BIG_ICON + 4;
            r.draw_text(&one, c.x + (FM_CELL_W - r.text_width(&one)) / 2, ly, p.text_primary);
            if let Some(two) = two {
                r.draw_text(&two, c.x + (FM_CELL_W - r.text_width(&two)) / 2, ly + LABEL_LINE_H, p.text_primary);
            }
        }
    }

    /// Icons on a line of the icon view (1 in the details view): as many
    /// cells as fit beside the scroll bar.
    fn per_line(&self) -> usize {
        if !self.icons_view { return 1; }
        let cw = self.view_w.get().saturating_sub(2) as i32;
        ((cw - 8 - BAR_W) / FM_CELL_W).max(1) as usize
    }

    /// The entry under (x, y) in the list: Some(i) with i past the last
    /// entry (FM_EMPTY in the icon view's margin, and in the strip under
    /// the details view's last whole row) for empty space in it, None
    /// outside it.
    fn index_at(&self, win: Rect, list: &ScrollArea, x: i32, y: i32) -> Option<usize> {
        if y < list.y || y >= list.y + list.h as i32 { return None; }
        let top = self.top(list.rows);
        if !self.icons_view {
            let line = ((y - list.y) / FM_ROW_H) as usize;
            return Some(if line < list.rows { top + line } else { FM_EMPTY });
        }
        let per = self.per_line();
        let gx = win.x + 1 + 4;
        let col = (x - gx).div_euclid(FM_CELL_W);
        if x < gx || col as usize >= per { return Some(FM_EMPTY); }
        Some((top + ((y - list.y) / FM_CELL_H) as usize) * per + col as usize)
    }

    /// Entry `i`'s row (details) or cell (icons), if it's on show: in the
    /// icon view, also the line cut off at the bottom.
    fn item_rect(&self, win: Rect, list: &ScrollArea, i: usize) -> Option<Rect> {
        let top = self.top(list.rows);
        if !self.icons_view {
            if i < top || i >= top + list.rows { return None; }
            return Some(Rect::new(win.x + 1, list.y + (i - top) as i32 * FM_ROW_H, win.w.saturating_sub(2), FM_ROW_H as u32));
        }
        let per = self.per_line();
        let line = i / per;
        if line < top || line > top + list.rows { return None; }
        Some(Rect::new(win.x + 1 + 4 + (i % per) as i32 * FM_CELL_W, list.y + (line - top) as i32 * FM_CELL_H,
            FM_CELL_W as u32, FM_CELL_H as u32))
    }

    /// Sort by `by`: the column already sorted by goes the other way.
    pub fn set_sort(&mut self, by: SortBy) {
        if self.sort == by {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort = by;
            self.sort_desc = false;
        }
        self.resort();
    }

    /// Sort the entries again, keeping what's selected selected.
    fn resort(&mut self) {
        let name = |s: &Self, i: Option<usize>| i.and_then(|i| s.entries.get(i)).map(|e| e.name.clone());
        let anchor = name(self, self.selected);
        let cursor = name(self, self.cursor);
        let multi: Vec<String> = self.multi_selected.iter().filter_map(|&i| self.entries.get(i).map(|e| e.name.clone())).collect();
        sort_entries(&mut self.entries, self.sort, self.sort_desc);
        let find = |s: &Self, n: Option<String>| n.and_then(|n| s.entries.iter().position(|e| e.name == n));
        self.selected = find(self, anchor);
        self.cursor = find(self, cursor);
        let mut set: Vec<usize> = multi.into_iter().filter_map(|n| self.entries.iter().position(|e| e.name == n)).collect();
        set.sort_unstable();
        self.multi_selected = set;
        self.last_click_row = None;
        self.dragging_entry = None;
        if let Some(i) = self.cursor.or(self.selected) { self.scroll_to(i); }
    }

    /// The icon view (`icons`) or the details view: what was at the top
    /// stays in view, and so does the selection.
    pub fn set_view(&mut self, icons: bool) {
        if self.icons_view == icons { return; }
        let first = self.geometry().map_or(0, |(_, list)| self.top(list.rows) * self.per_line());
        self.icons_view = icons;
        // The new layout's width (area records it).
        let _ = self.geometry();
        self.scroll_y = (first / self.per_line()) as u32;
        if let Some(i) = self.cursor.or(self.selected) { self.scroll_to(i); }
    }

    /// The delete question and the Properties panel, over the list.
    fn paint_panels(&self, r: &Renderer, win: Rect, list: &ScrollArea, p: crate::gui::gui_toolkit::ColorPalette) {
        if let Some(ask) = self.confirm_delete.as_ref() {
            paint_delete_panel(r, Self::confirm_rect(win, list), ask, p);
        }
        if let Some(t) = self.confirm_replace.as_ref() {
            let (panel, b) = Self::replace_layout(win, list);
            paint_replace_panel(r, panel, &b, t, p);
        }
        if let Some(path) = self.confirm_save.as_ref() {
            let panel = Self::confirm_rect(win, list);
            look::panel(panel, &p);
            let inner = panel.w as i32 - 32;
            let name = path.rsplit('/').next().unwrap_or(path);
            look::title(&alloc::format!("Replace {}?", name), panel.x + 16, panel.y + 16, inner, &p);
            r.draw_text(&r.fit_text("There is a file with this name. What's in it now is lost.", inner), panel.x + 16, panel.y + 40, p.text_secondary);
            panel_button_paint(Self::panel_button(panel, 1), "Replace", Kind::Danger, p);
            panel_button_paint(Self::panel_button(panel, 0), "Cancel", Kind::Plain, p);
        }
        if let Some((title, rows)) = self.properties.as_ref() {
            paint_properties_panel(r, self.properties_rect(win, list), title, rows, p);
        }
        if let Some(panel) = self.icon_panel.as_ref() {
            panel.paint(r, Self::panel_rect(win, list, panel.height(list.h.saturating_sub(8))), p);
        }
    }

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let rect = win.rect;
        let list = self.area(rect);
        let lw = self.list_win(rect);
        drop(wm);
        // A rename, the delete question or Properties takes the click.
        if self.modal_click(x, y, lw, &list) {
            *GLOBAL_DRAG_DROP.lock() = None;
            return;
        }
        self.cursor = None;
        let address_end = self.frame(rect).top;
        if if self.embed.get().is_some() { self.path_rect(rect).contains(x, y) } else { y >= rect.y + 36 && y < address_end } {
            *GLOBAL_DRAG_DROP.lock() = None;
            self.address_click(x, y, rect);
            return;
        }
        // A click anywhere else leaves the path typed unused, as in Explorer.
        self.path_edit = None;
        let name_rect = self.pick_name_rect(rect);
        if let Some(pick) = self.pick.as_mut() {
            // Typing goes to the name while it was the last thing clicked.
            pick.name_focus = name_rect.contains(x, y);
            if pick.name_focus {
                *GLOBAL_DRAG_DROP.lock() = None;
                pick.name.place_caret(name_rect, x);
                return;
            }
        }
        if self.in_side(rect, x, y) {
            // The sidebar: go to the place clicked.
            *GLOBAL_DRAG_DROP.lock() = None;
            if let Some(place) = self.place_at(rect, x, y) { self.go_place(&place.path); }
            return;
        }
        if y >= address_end && y < list.y {
            // A column's heading: sort by it.
            *GLOBAL_DRAG_DROP.lock() = None;
            if !self.icons_view {
                if let Some(by) = self.cols(lw, &list).at(x) { self.set_sort(by); }
            }
            return;
        }
        let Some(row) = self.index_at(lw, &list, x, y) else { return };
        let ctrl = crate::native::builtin::held().0;
        let shift = crate::native::builtin::held().1;
        let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);

        if row >= self.entries.len() {
            // Below the last entry: a plain click selects nothing.
            if !ctrl && !shift {
                self.selected = None;
                self.multi_selected.clear();
            }
            *GLOBAL_DRAG_DROP.lock() = None;
            self.last_click_row = None;
            return;
        }

        if ctrl || shift {
            if shift {
                // Shift: from the anchor (the entry last clicked) to here;
                // Ctrl+Shift adds that range to the selection.
                let anchor = self.selected.unwrap_or(row);
                let (lo, hi) = (anchor.min(row), anchor.max(row));
                let mut set: Vec<usize> = if ctrl {
                    (0..self.entries.len()).filter(|&i| self.is_selected(i)).collect()
                } else {
                    Vec::new()
                };
                for i in lo..=hi {
                    if self.entries[i].name != ".." && !set.contains(&i) { set.push(i); }
                }
                set.sort_unstable();
                self.selected = Some(anchor);
                self.multi_selected = set;
            } else {
                // Ctrl: this entry in or out of the selection.
                let mut set: Vec<usize> = (0..self.entries.len()).filter(|&i| self.is_selected(i)).collect();
                match set.iter().position(|&i| i == row) {
                    Some(at) => { set.remove(at); }
                    None => { set.push(row); set.sort_unstable(); }
                }
                self.selected = if set.is_empty() { None } else { Some(row) };
                self.multi_selected = set;
            }
            // A modifier click neither drags nor counts towards a double-click.
            *GLOBAL_DRAG_DROP.lock() = None;
            self.last_click_ms = now;
            self.last_click_row = None;
            return;
        }

        if self.selected == Some(row) && self.last_click_row == Some(row) && now.saturating_sub(self.last_click_ms) < 500 {
            // Double-click: open it. This may call refresh() and clear
            // entries, so take what's needed first. Nothing is dragged.
            // Opening may call refresh() and clear entries, so take what's
            // needed first.
            let name   = self.entries[row].name.clone();
            let is_dir = self.entries[row].is_dir;
            *GLOBAL_DRAG_DROP.lock() = None;
            self.last_click_row = None;
            self.multi_selected.clear();
            // In the Recycle Bin, as in Explorer's: its Properties (where it
            // came from, when it was deleted).
            if self.in_bin() { self.show_properties(); return; }
            if is_dir { self.navigate(&name); } else { self.open_file(&name); }
            return;
        }

        // A press on an entry of a multiple selection keeps it, so all of
        // it can be dragged; otherwise the selection is just this entry.
        let in_multi = self.multi_selected.len() > 1 && self.multi_selected.contains(&row);
        if !in_multi { self.multi_selected.clear(); }
        self.selected = Some(row);
        // What's in the Recycle Bin isn't dragged out: Restore puts it back.
        // Nor anything out of a program's Open or Save As.
        let sources = if self.in_bin() || self.pick.is_some() {
            Vec::new()
        } else if in_multi {
            self.selected_paths()
        } else if self.entries[row].name != ".." {
            alloc::vec![self.entry_path(row)]
        } else {
            Vec::new()
        };
        let state = crate::task::mouse::MOUSE_STATE.lock();
        *GLOBAL_DRAG_DROP.lock() = if sources.is_empty() { None } else {
            Some(DragDropState {
                sources,
                drag_start_x: state.x as i32,
                drag_start_y: state.y as i32,
                is_dragging: false,
                collapse_to: if in_multi { Some((self.window_id, row)) } else { None },
                hint: None,
                hint_for: None,
            })
        };
        drop(state);
        self.last_click_ms  = now;
        self.last_click_row = Some(row);
    }

    /// A press on one entry of a multiple selection was let go without a
    /// drag: the selection becomes just that entry.
    pub fn collapse_selection(&mut self, row: usize) {
        self.multi_selected.clear();
        if row < self.entries.len() { self.selected = Some(row); }
    }

    /// The address bar's Back, Forward and Up buttons (`i` 0, 1, 2). Clear
    /// of the window's resize border (6 px in from each side: hit_test).
    fn nav_button(win: Rect, i: i32) -> Rect {
        Rect::new(win.x + 8 + i * 28, win.y + 36 + 3, 26, FM_ADDRESS_H - 6)
    }

    /// The address bar's path box: between the Up and view buttons, or where
    /// VSH has put it.
    fn path_rect(&self, win: Rect) -> Rect {
        if let Some(e) = self.embed.get() {
            return Rect::new(win.x + e.address.x, win.y + e.address.y, e.address.w, e.address.h);
        }
        let x = win.x + 8 + 3 * 28 + 2;
        Rect::new(x, win.y + 36 + 3, (Self::view_button(win).x - 4 - x).max(40) as u32, FM_ADDRESS_H - 6)
    }

    /// The address bar's Icons / Details button, at its right end.
    fn view_button(win: Rect) -> Rect {
        Rect::new(win.x + win.w as i32 - 8 - FM_VIEW_W, win.y + 36 + 3, FM_VIEW_W as u32, FM_ADDRESS_H - 6)
    }

    /// A click on the address bar: Back, Forward, Up, or the path box to
    /// type in.
    fn address_click(&mut self, x: i32, y: i32, win: Rect) {
        let field = self.path_rect(win);
        if field.contains(x, y) {
            if let Some(path) = self.crumb_at(win, x, y) {
                if path != self.cwd { self.go_place(&path); }
                return;
            }
            match self.path_edit.as_mut() {
                Some(edit) => edit.place_caret(field, x),
                None => self.begin_path_edit(),
            }
            return;
        }
        self.path_edit = None;
        if self.embed.get().is_some() { return; }
        if Self::nav_button(win, 0).contains(x, y) {
            self.go_back();
        } else if Self::nav_button(win, 1).contains(x, y) {
            self.go_forward();
        } else if Self::nav_button(win, 2).contains(x, y) {
            self.go_up();
        } else if Self::view_button(win).contains(x, y) {
            self.set_view(!self.icons_view);
        }
    }

    // -----| Open, Rename, Delete, New folder, Properties |-----

    // -----| The Quick Access sidebar |-----

    /// Where everything is, for a window at `win`: the list right of the
    /// sidebar, if the window is wide enough for one, or both where VSH has
    /// put them.
    fn frame(&self, win: Rect) -> Frame {
        if let Some(e) = self.embed.get() {
            let at = |r: Rect| Rect::new(win.x + r.x, win.y + r.y, r.w, r.h);
            let (files, places) = (at(e.files), at(e.places));
            return Frame {
                list: Rect::new(files.x - 1, files.y, files.w + 2, files.h),
                top: files.y,
                bottom: files.y + files.h as i32,
                side: (places.w > 0 && places.h > 0).then_some(places),
            };
        }
        let side = if win.w >= FM_SIDE_MIN { FM_SIDE_W } else { 0 };
        let top = win.y + 36 + FM_ADDRESS_H as i32;
        let bottom = (win.y + win.h as i32 - 2 - FM_STATUS_H as i32).max(top);
        Frame {
            list: Rect::new(win.x + side, win.y, win.w - side as u32, win.h),
            top,
            bottom,
            side: (side > 0).then(|| Rect::new(win.x, top, side as u32, (bottom - top) as u32)),
        }
    }

    /// The part of a window at `win` that the list (and its headings and
    /// panels) has.
    pub fn list_win(&self, win: Rect) -> Rect { self.frame(win).list }

    /// Is (x, y) in the sidebar?
    fn in_side(&self, win: Rect, x: i32, y: i32) -> bool {
        self.frame(win).side.is_some_and(|s| s.contains(x, y))
    }

    /// The sidebar's places and where each is drawn (those that fit), for
    /// a window at `win`.
    fn place_rects(&self, win: Rect) -> Vec<(crate::userland::quick_access::Place, Rect)> {
        use crate::userland::quick_access::{self, Kind};
        let Some(side) = self.frame(win).side else { return Vec::new() };
        let desktop = crate::gui::desktop::DESKTOP_BG.try_lock()
            .map(|bg| bg.get_desktop_dir())
            .unwrap_or_else(|| String::from("/desktop"));
        let bottom = side.y + side.h as i32;
        let mut y = side.y + 6;
        let mut out = Vec::new();
        let mut last = None;
        for place in quick_access::places(&desktop) {
            // Nothing in the bin is a file for a program.
            if self.pick.is_some() && place.kind == Kind::Bin { continue; }
            // A gap before the Recycle Bin and before the disks.
            if last.is_some_and(|k| k != place.kind) && matches!(place.kind, Kind::Bin | Kind::Disk) { y += 8; }
            if y + FM_PLACE_H > bottom { break; }
            last = Some(place.kind);
            out.push((place, Rect::new(side.x + 4, y, side.w.saturating_sub(8), FM_PLACE_H as u32)));
            y += FM_PLACE_H;
        }
        out
    }

    /// The place at (x, y) in the sidebar, if any.
    fn place_at(&self, win: Rect, x: i32, y: i32) -> Option<crate::userland::quick_access::Place> {
        self.place_rects(win).into_iter().find(|(_, r)| r.contains(x, y)).map(|(p, _)| p)
    }

    /// Can files being dragged (`sources`) be dropped on `place`? Into the
    /// Recycle Bin only what can go there; into a folder, unless it's one
    /// of them.
    fn place_takes(place: &crate::userland::quick_access::Place, sources: &[String]) -> bool {
        use crate::userland::recycle;
        if recycle::is_bin(&place.path) {
            use crate::security::access::{user_may_quiet, Op};
            return sources.iter().all(|p| recycle::can_recycle(p) && user_may_quiet(p, Op::Delete));
        }
        !sources.iter().any(|s| s.eq_ignore_ascii_case(&place.path))
    }

    /// Go to place `path` (a click in the sidebar): a folder, or the bin.
    fn go_place(&mut self, path: &str) {
        use crate::gui::desktop::{notify, NotifCategory};
        if self.modal() { return; }
        if crate::userland::recycle::is_bin(path) { self.open_bin(); return; }
        if !VFS.stat(path).is_some_and(|s| s.is_dir) {
            let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
            let pinned = crate::userland::quick_access::is_pinned(path);
            notify(NotifCategory::Warning, "Quick Access", &alloc::format!("{} isn't there any more{}", name,
                if pinned { ". You can unpin it from its menu." } else { "" }));
            return;
        }
        if crate::security::access::user_may(path, crate::security::access::Op::Read) {
            self.go_to(String::from(path), true);
        }
    }

    /// The sidebar: each place (the one shown highlighted, the one files
    /// dragged would go into outlined: `drop`).
    fn paint_side(&self, r: &Renderer, win: Rect, drop: Option<&crate::userland::quick_access::Place>,
                  p: crate::gui::gui_toolkit::ColorPalette) {
        use crate::userland::quick_access::Kind;
        use crate::gui::file_icons::{self, Kind as Icon};
        let Some(side) = self.frame(win).side else { return };
        // (Not over the window's own border.)
        let x = if self.embed.get().is_some() { side.x } else { side.x + 1 };
        let end = side.x + side.w as i32;
        r.fill_rect(Rect::new(x, side.y, (end - x) as u32, side.h), p.surface);
        r.fill_rect(Rect::new(end - 1, side.y, 1, side.h), p.border);
        for (place, rect) in self.place_rects(win) {
            if place.path.eq_ignore_ascii_case(&self.cwd) { r.fill_rect(rect, p.selection); }
            if drop.is_some_and(|d| d.path == place.path) { r.stroke_rect(rect, p.accent); }
            let (ix, iy) = (rect.x + 4, rect.y + 4);
            match place.kind {
                Kind::Bin => {
                    // A bin: a lid with a handle, over a body.
                    r.fill_rect(Rect::new(ix + 6, iy, 4, 2), p.text_secondary);
                    r.fill_rect(Rect::new(ix + 1, iy + 2, 14, 2), p.text_secondary);
                    r.stroke_rect(Rect::new(ix + 3, iy + 5, 10, 11), p.text_secondary);
                    for k in 0..2 { r.fill_rect(Rect::new(ix + 6 + k * 3, iy + 7, 1, 7), p.text_secondary); }
                }
                Kind::Disk => file_icons::draw(r, Icon::Disk, ix, iy, 16, p),
                _ => {
                    let name = place.path.rsplit('/').next().unwrap_or("");
                    file_icons::draw_entry(r, || place.path.clone(), name, true, 0, 0, false, ix, iy, 16, p);
                }
            }
            let label = r.fit_text(&place.label, rect.w as i32 - 30);
            r.draw_text(&label, rect.x + 26, rect.y + 7, p.text_primary);
        }
    }

    /// The window's whole rectangle.
    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    /// The window's rectangle and its list.
    fn geometry(&self) -> Option<(Rect, ScrollArea)> {
        let wm = DESKTOP_WM.lock();
        let win = wm.windows.iter().find(|w| w.id == self.window_id)?;
        // The list's part of the window, right of the sidebar.
        Some((self.list_win(win.rect), self.area(win.rect)))
    }

    /// `name` in the folder shown.
    fn join(&self, name: &str) -> String {
        if self.cwd == "/" { alloc::format!("/{}", name) } else { alloc::format!("{}/{}", self.cwd, name) }
    }

    /// The one entry selected (not ".."), if exactly one is.
    fn single_selected(&self) -> Option<usize> {
        let mut it = (0..self.entries.len()).filter(|&i| self.is_selected(i) && self.entries[i].name != "..");
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }

    /// A rename, a question or the Properties panel has this window's input.
    pub fn modal(&self) -> bool {
        self.rename.is_some() || self.confirm_delete.is_some() || self.properties.is_some()
            || self.confirm_replace.is_some() || self.icon_panel.is_some() || self.confirm_save.is_some()
    }

    /// "Replace it?" was answered.
    fn answer_save(&mut self, replace: bool) {
        let Some(path) = self.confirm_save.take() else { return };
        if let Some(pick) = self.pick.as_mut().filter(|_| replace) {
            pick.agreed = Some(path);
            pick.opened = true;
        }
    }

    // -----| Pasting and dropping files in |-----

    /// Copy (or with `is_cut`, move) `paths` into folder `dest`: at once if
    /// no name there is taken, otherwise once Replace, Keep both or Skip is
    /// chosen (Cancel: nothing happens).
    pub fn transfer(&mut self, paths: Vec<String>, dest: String, is_cut: bool, title: &'static str, verb: &'static str) {
        // Nothing is pasted into the Recycle Bin (as in Explorer): Delete
        // puts things there. A cut stays to be pasted somewhere else.
        if crate::userland::recycle::is_bin(&dest) {
            if is_cut { crate::gui::clipboard::CLIPBOARD.lock().restore_cut(&paths); }
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, title,
                "Files can't be pasted into the Recycle Bin. Delete them to put them there.");
            return;
        }
        let clashes = crate::gui::clipboard::clashes(&paths, &dest);
        let t = Transfer { paths, dest, is_cut, title, verb, clashes };
        if t.clashes.is_empty() || self.modal() {
            // A question already open: keep both, as before there was a question.
            self.finish_transfer(t, crate::gui::clipboard::Clash::KeepBoth);
        } else {
            self.path_edit = None;
            self.confirm_replace = Some(t);
        }
    }

    fn finish_transfer(&mut self, t: Transfer, clash: crate::gui::clipboard::Clash) {
        finish_transfer_to(&t, clash);
        // This window's slot is locked here, so finish_transfer_to passed it.
        self.refresh();
    }

    /// Cancel on "Replace or skip?": nothing is copied, and a cut can be
    /// pasted again.
    fn cancel_transfer(&mut self) {
        if let Some(t) = self.confirm_replace.take() {
            if t.is_cut { crate::gui::clipboard::CLIPBOARD.lock().restore_cut(&t.paths); }
        }
    }

    /// Files dropped on this window, into folder `dest` (drop_folder):
    /// moved (`is_cut`) or copied, as desktop::handle_drop decided.
    pub fn drop_into(&mut self, paths: Vec<String>, dest: String, is_cut: bool) {
        self.transfer(paths, dest, is_cut, "File Manager", if is_cut { "Moved" } else { "Copied" });
    }

    /// The entry a drop at (x, y) would go into: a folder (not one of the
    /// files dragged), if the pointer is over one. None: no such entry.
    fn drop_row(&self, win: Rect, list: &ScrollArea, x: i32, y: i32, sources: &[String]) -> Option<usize> {
        // A folder in the Recycle Bin isn't one to drop into.
        if self.in_bin() { return None; }
        let row = self.index_at(win, list, x, y)?;
        let e = self.entries.get(row)?;
        if !e.is_dir { return None; }
        if e.name == ".." { return (self.cwd != "/").then_some(row); }
        let path = self.entry_path(row);
        (!sources.iter().any(|s| s.eq_ignore_ascii_case(&path))).then_some(row)
    }

    /// The folder a drop at (x, y) goes into.
    pub fn drop_folder(&self, x: i32, y: i32, sources: &[String]) -> Option<String> {
        let (win, list) = self.geometry()?;
        if self.win_rect().is_some_and(|full| self.in_side(full, x, y)) {
            // A place in the sidebar (recycle::BIN for the Recycle Bin).
            let full = self.win_rect()?;
            return self.place_at(full, x, y).filter(|pl| Self::place_takes(pl, sources)).map(|pl| pl.path);
        }
        Some(match self.drop_row(win, &list, x, y, sources) {
            Some(row) if self.entries[row].name == ".." => parent_dir(&self.cwd),
            Some(row) => self.entry_path(row),
            None => self.cwd.clone(),
        })
    }

    /// "Replace or skip?": its panel, and its buttons in the order
    /// Replace, Keep both, Skip, Cancel, on as many rows as the panel's
    /// width needs.
    fn replace_layout(win: Rect, list: &ScrollArea) -> (Rect, [Rect; 4]) {
        replace_layout_with(|h| Self::panel_rect(win, list, h))
    }

    /// Scroll so that entry `i` is in view (its line, in the icon view).
    fn scroll_to(&mut self, i: usize) {
        let Some((_, list)) = self.geometry() else { return };
        let i = i / self.per_line();
        let top = self.top(list.rows);
        if i < top {
            self.scroll_y = i as u32;
        } else if i >= top + list.rows {
            self.scroll_y = (i + 1 - list.rows) as u32;
        }
    }

    /// The delete question or the Properties panel: `h` high, centred on
    /// the list.
    fn panel_rect(win: Rect, list: &ScrollArea, h: u32) -> Rect {
        let cw = win.w.saturating_sub(2);
        let w = cw.saturating_sub(24).clamp(200, 440);
        let x = win.x + 1 + (cw as i32 - w as i32) / 2;
        let y = list.y + ((list.h as i32 - h as i32) / 2).max(4);
        Rect::new(x, y, w, h)
    }

    /// A panel's buttons, from the right: [0] the rightmost.
    fn panel_button(panel: Rect, from_right: i32) -> Rect { panel_button(panel, from_right) }

    fn confirm_rect(win: Rect, list: &ScrollArea) -> Rect { Self::panel_rect(win, list, CONFIRM_H) }

    fn properties_rect(&self, win: Rect, list: &ScrollArea) -> Rect {
        let rows = self.properties.as_ref().map_or(0, |p| p.1.len());
        Self::panel_rect(win, list, properties_height(rows).min(list.h.max(120)))
    }

    /// The rename box over entry `row`'s name: the name column's width in
    /// the details view, the cell's under an icon (if it's all on show).
    fn rename_rect(&self, win: Rect, list: &ScrollArea, row: usize) -> Option<Rect> {
        let c = self.item_rect(win, list, row)?;
        if self.icons_view {
            let y = c.y + 4 + FM_BIG_ICON + 1;
            if y + FM_ROW_H > list.y + list.h as i32 { return None; }
            return Some(Rect::new(c.x + 1, y, c.w - 2, FM_ROW_H as u32 - 2));
        }
        let cols = self.cols(win, list);
        Some(Rect::new(cols.name_x - 4, c.y + 1, (cols.name_w + 8) as u32, FM_ROW_H as u32 - 2))
    }

    /// The row being renamed.
    fn rename_row(&self) -> Option<usize> {
        let edit = self.rename.as_ref()?;
        self.entries.iter().position(|e| e.name == edit.original)
    }

    /// Right-click at y: what's under the pointer is selected (a right
    /// click inside the selection keeps it), and its menu: the entries' or,
    /// on empty space, the folder's. None: no menu (outside the list, or a
    /// question is open).
    pub fn context_menu(&mut self, x: i32, y: i32) -> Option<Vec<crate::gui::desktop::ContextMenuItem>> {
        use crate::gui::desktop::{ContextAction as A, ContextMenuItem};
        use crate::security::access::{user_may_quiet, Op};
        use crate::userland::file_prefs::Menu;
        if self.confirm_delete.is_some() || self.properties.is_some() || self.confirm_replace.is_some() || self.icon_panel.is_some() || self.confirm_save.is_some() { return None; }
        self.path_edit = None;
        self.cursor = None;
        // A right click away from the rename box ends it, as a left click
        // does; if the name is refused, the box stays and there's no menu.
        if self.rename.is_some() {
            self.commit_rename();
            if self.rename.is_some() { return None; }
        }
        let (win, list) = self.geometry()?;
        let item = |label: &str, action: A, enabled: bool| ContextMenuItem { label: String::from(label), action, enabled };
        let full = self.win_rect()?;
        if self.in_side(full, x, y) {
            // A place in the sidebar.
            use crate::userland::quick_access::Kind;
            let place = self.place_at(full, x, y)?;
            *GLOBAL_DRAG_DROP.lock() = None;
            let mut items = alloc::vec![
                item("Open", A::GoTo(place.path.clone()), true),
                item("Open in new window", A::OpenNewWindow(place.path.clone()), true),
            ];
            match place.kind {
                Kind::Pinned => items.push(item("Unpin from Quick Access", A::Unpin(place.path.clone()), true)),
                Kind::Bin => items.push(item("Empty Recycle Bin", A::EmptyBin, !crate::userland::recycle::list().is_empty())),
                _ => {}
            }
            return Some(items);
        }
        let row = self.index_at(win, &list, x, y)?;
        let over = (row < self.entries.len() && self.entries[row].name != "..").then_some(row);
        match over {
            Some(r) if !self.is_selected(r) => {
                self.selected = Some(r);
                self.multi_selected.clear();
            }
            Some(_) => {}
            None => {
                self.selected = None;
                self.multi_selected.clear();
            }
        }
        *GLOBAL_DRAG_DROP.lock() = None;
        self.last_click_row = None;

        let has_files = crate::gui::clipboard::CLIPBOARD.lock().has_files(0);
        let mut items = Vec::new();
        // Pin or unpin folder `dir` (none for one the sidebar always lists).
        let pin_item = |dir: String| {
            if crate::userland::quick_access::always_listed(&dir) {
                None
            } else if crate::userland::quick_access::is_pinned(&dir) {
                Some(ContextMenuItem { label: String::from("Unpin from Quick Access"), action: A::Unpin(dir), enabled: true })
            } else {
                Some(ContextMenuItem { label: String::from("Pin to Quick Access"), action: A::Pin(dir), enabled: true })
            }
        };
        if self.in_bin() {
            if over.is_some() {
                let known = self.selected_bin_items().iter().all(|i| !i.origin.is_empty());
                items.push(item("Restore", A::Restore, known));
                items.push(item("Delete permanently", A::Delete, true));
                items.push(item("Properties", A::Properties, true));
            } else {
                let any = !self.entries.is_empty();
                items.push(item("Empty Recycle Bin", A::EmptyBin, any));
                items.push(item("Select all", A::SelectAll, any));
                items.push(item(if self.icons_view { "View as details" } else { "View as icons" }, A::FmView(!self.icons_view), true));
                for (by, label, up, down) in [
                    (SortBy::Name, "Sort by name", "A to Z", "Z to A"),
                    (SortBy::Date, "Sort by date deleted", "oldest first", "newest first"),
                    (SortBy::Type, "Sort by original location", "A to Z", "Z to A"),
                    (SortBy::Size, "Sort by size", "smallest first", "largest first"),
                ] {
                    let text = if by == self.sort {
                        alloc::format!("{} ({})", label, if self.sort_desc { down } else { up })
                    } else {
                        String::from(label)
                    };
                    items.push(ContextMenuItem { label: text, action: A::FmSort(by), enabled: true });
                }
            }
            return Some(items);
        }
        if over.is_some() {
            let paths = self.selected_paths();
            let single = self.single_selected();
            let may_delete = paths.iter().all(|p| user_may_quiet(p, Op::Delete) && !VFS.holds_mount(p));
            items.push(item("Open", A::Open, single.is_some()));
            if single.is_some_and(|i| crate::gui::open_with::can_choose(&self.entry_path(i))) {
                items.push(item("Open with...", A::OpenWith, true));
            }
            if let Some(i) = single {
                items.extend(crate::gui::open_with::mode_item(&self.entry_path(i)));
            }
            if let Some(i) = single.filter(|&i| !self.entries[i].is_dir && crate::gui::personal::is_wallpaper(&self.entries[i].name)) {
                items.push(item("Set as wallpaper", A::SetWallpaper(self.entry_path(i)), true));
            }
            items.extend(crate::gui::archive_ops::menu_items(&paths));
            items.push(item("Cut", A::Cut, may_delete));
            items.push(item("Copy", A::Copy, true));
            if let Some(i) = single.filter(|&i| self.entries[i].is_dir) {
                let dir = self.entry_path(i);
                let may = has_files && user_may_quiet(&dir, Op::Write);
                items.push(item("Paste into folder", A::PasteInto(dir.clone()), may));
                items.extend(pin_item(dir));
            }
            if let Some(i) = single {
                items.extend(crate::gui::shortcuts::menu_items(&self.entry_path(i)));
                items.extend(crate::userland::start_pins::menu_item(self.entry_path(i)));
            }
            items.push(item("Rename", A::Rename, single.is_some() && may_delete));
            items.push(item("Delete", A::Delete, may_delete));
            items.push(item("Change icon...", A::Files(Menu::Icon), single.is_some()));
            items.push(item("Properties", A::Properties, true));
        } else {
            let may_write = user_may_quiet(&self.cwd, Op::Write);
            items.push(item("Paste", A::Paste, has_files && may_write));
            if let Some(undo) = crate::gui::file_ops::undo_label() { items.push(item(undo, A::UndoFiles, true)); }
            items.push(item("New folder", A::NewFolder, may_write));
            items.push(item("New text file", A::NewFile, may_write));
            items.push(item("Select all", A::SelectAll, self.entries.iter().any(|e| e.name != "..")));
            items.extend(pin_item(self.cwd.clone()));
            items.push(item(if self.icons_view { "View as details" } else { "View as icons" }, A::FmView(!self.icons_view), true));
            let prefs = crate::userland::file_prefs::get();
            items.push(item(if prefs.windows { "Unix style" } else { "Windows style" }, A::Files(Menu::Windows(!prefs.windows)), true));
            items.push(item(if prefs.hidden { "Hide hidden files" } else { "Show hidden files" }, A::Files(Menu::Hidden(!prefs.hidden)), true));
            // The order sorted by now, and which way a click on it would go.
            for (by, label, up, down) in [
                (SortBy::Name, "Sort by name", "A to Z", "Z to A"),
                (SortBy::Date, "Sort by date", "oldest first", "newest first"),
                (SortBy::Type, "Sort by type", "A to Z", "Z to A"),
                (SortBy::Size, "Sort by size", "smallest first", "largest first"),
            ] {
                let text = if by == self.sort {
                    alloc::format!("{} ({})", label, if self.sort_desc { down } else { up })
                } else {
                    String::from(label)
                };
                items.push(ContextMenuItem { label: text, action: A::FmSort(by), enabled: true });
            }
            items.push(item("Properties", A::Properties, true));
        }
        Some(items)
    }

    /// One of this window's menu actions (desktop::run_menu_action).
    pub fn run_action(&mut self, action: &crate::gui::desktop::ContextAction) {
        use crate::gui::desktop::ContextAction as A;
        match action {
            A::Open => self.open_selected(),
            A::OpenWith => {
                if let Some(i) = self.single_selected() {
                    crate::gui::open_with::open_with(&self.entry_path(i), &self.entries[i].name);
                }
            }
            A::Rename => self.begin_rename(),
            A::Delete => self.ask_delete(false),
            A::Restore => self.restore_selected(),
            A::GoTo(path) => self.go_place(path),
            A::OpenNewWindow(path) => open_folder(path),
            A::Pin(path) => crate::userland::quick_access::pin(path),
            A::Unpin(path) => crate::userland::quick_access::unpin(path),
            A::EmptyBin => self.ask_empty_bin(),
            A::OpenBin => self.open_bin(),
            A::NewFolder => self.new_item(true),
            A::NewFile => self.new_item(false),
            A::Properties => self.show_properties(),
            A::SelectAll => self.select_all(),
            A::FmSort(by) => self.set_sort(*by),
            A::FmView(icons) => self.set_view(*icons),
            A::Files(menu) => self.run_prefs(menu),
            _ => {}
        }
    }

    /// How files look (userland::file_prefs::Menu).
    fn run_prefs(&mut self, menu: &crate::userland::file_prefs::Menu) {
        use crate::userland::file_prefs::{self, Menu};
        match menu {
            Menu::Windows(on) => file_prefs::set_windows(*on),
            Menu::Hidden(on) => file_prefs::set_hidden(*on),
            Menu::Type(i) => if let Some(k) = self.pick.as_mut() { k.filter = *i; },
            Menu::Icon => {
                if self.modal() || self.in_bin() { return; }
                let Some(i) = self.single_selected() else { return };
                self.icon_panel = Some(crate::userland::icon_panel::IconPanel::new(self.entry_path(i), self.entries[i].name.clone(), self.entries[i].is_dir));
                return;
            }
        }
        // The others read theirs again soon (refresh_changed).
        self.refresh();
    }

    fn open_selected(&mut self) {
        if self.in_bin() { self.show_properties(); return; }
        let Some(i) = self.single_selected() else { return };
        let (name, is_dir) = (self.entries[i].name.clone(), self.entries[i].is_dir);
        if is_dir { self.navigate(&name); } else { self.open_file(&name); }
    }

    /// F2, or Rename: type a new name over the selected entry's.
    pub fn begin_rename(&mut self) {
        if self.modal() || self.in_bin() { return; }
        let Some(i) = self.single_selected() else { return };
        let path = self.entry_path(i);
        if VFS.holds_mount(&path) {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Rename",
                &alloc::format!("{} holds a disk, so it can't be renamed", self.entries[i].name));
            return;
        }
        if !crate::security::access::user_may(&path, crate::security::access::Op::Delete) { return; }
        self.rename = Some(NameEdit::new(&self.entries[i].name, self.entries[i].is_dir));
        self.scroll_to(i);
    }

    /// Enter, or a click away: rename to what was typed. A name that can't
    /// be used keeps the box open, saying why.
    pub fn commit_rename(&mut self) {
        let Some(edit) = self.rename.take() else { return };
        match rename_entry(&self.cwd.clone(), &edit) {
            Renamed::Same => {}
            Renamed::Refused => self.rename = Some(edit),
            Renamed::Failed => self.refresh(),
            Renamed::Done(name) => {
                self.refresh();
                self.multi_selected.clear();
                self.selected = self.entries.iter().position(|e| e.name == name);
                if let Some(i) = self.selected { self.scroll_to(i); }
                refresh_file_managers_at(&self.cwd.clone(), None);
            }
        }
    }

    /// Delete, or the Delete key (with `permanent`, Shift+Delete): ask
    /// first. In the Recycle Bin, out of it for good.
    pub fn ask_delete(&mut self, permanent: bool) {
        if self.modal() { return; }
        if self.in_bin() {
            let items = self.selected_bin_items();
            if !items.is_empty() { self.confirm_delete = Some(DeleteAsk::from_bin(&items, false)); }
            return;
        }
        let paths = self.selected_paths();
        if paths.is_empty() { return; }
        if refuse_delete(&paths) { return; }
        self.confirm_delete = Some(DeleteAsk::new(paths, permanent));
    }

    /// Empty Recycle Bin: ask first.
    pub fn ask_empty_bin(&mut self) {
        if self.modal() { return; }
        let items = crate::userland::recycle::list();
        if !items.is_empty() { self.confirm_delete = Some(DeleteAsk::from_bin(&items, true)); }
    }

    /// The answer was Delete. This window's slot is locked here, so the
    /// windows read again by DeleteAsk::run pass it: it reads itself again.
    fn delete_paths(&mut self, ask: DeleteAsk) {
        self.selected = None;
        self.multi_selected.clear();
        ask.run();
        self.refresh();
    }

    /// Restore: what's selected in the Recycle Bin goes back where it was.
    pub fn restore_selected(&mut self) {
        if self.modal() { return; }
        let items = self.selected_bin_items();
        if items.is_empty() { return; }
        self.selected = None;
        self.multi_selected.clear();
        restore_and_report(&items);
        self.refresh();
    }

    /// New folder / New text file: made with the next free name, then
    /// renamed in place.
    fn new_item(&mut self, folder: bool) {
        if self.modal() || self.in_bin() { return; }
        let Some(name) = new_item_in(&self.cwd.clone(), folder) else { return };
        self.refresh();
        self.multi_selected.clear();
        self.selected = self.entries.iter().position(|e| e.name == name);
        if let Some(i) = self.selected {
            self.scroll_to(i);
            self.rename = Some(NameEdit::new(&name, folder));
        }
        refresh_file_managers_at(&self.cwd.clone(), None);
    }

    /// Properties: of the selection, or of the folder shown.
    pub fn show_properties(&mut self) {
        if self.modal() { return; }
        if self.in_bin() {
            let items = self.selected_bin_items();
            let items = if items.is_empty() { crate::userland::recycle::list() } else { items };
            self.properties = Some(crate::userland::recycle::properties(&items));
            return;
        }
        self.properties = Some(properties_of(self.selected_paths(), &self.cwd.clone()));
    }

    /// A click while a rename, the question or the panel is open. True:
    /// it was theirs.
    fn modal_click(&mut self, x: i32, y: i32, win: Rect, list: &ScrollArea) -> bool {
        if let Some(panel) = self.icon_panel.as_mut() {
            if panel.click(Self::panel_rect(win, list, panel.height(list.h.saturating_sub(8))), x, y) { self.icon_panel = None; }
            return true;
        }
        if self.confirm_save.is_some() {
            let panel = Self::confirm_rect(win, list);
            if Self::panel_button(panel, 1).contains(x, y) {
                self.answer_save(true);
            } else if Self::panel_button(panel, 0).contains(x, y) {
                self.answer_save(false);
            }
            return true;
        }
        if self.confirm_replace.is_some() {
            use crate::gui::clipboard::Clash;
            let (_, b) = Self::replace_layout(win, list);
            if b[3].contains(x, y) {
                self.cancel_transfer();
            } else {
                let pick = [Clash::Replace, Clash::KeepBoth, Clash::Skip].into_iter()
                    .zip(b.iter()).find(|(_, r)| r.contains(x, y)).map(|(c, _)| c);
                if let Some(c) = pick {
                    if let Some(t) = self.confirm_replace.take() { self.finish_transfer(t, c); }
                }
            }
            return true;
        }
        if self.properties.is_some() {
            if Self::panel_button(self.properties_rect(win, list), 0).contains(x, y) {
                self.properties = None;
            }
            return true;
        }
        if self.confirm_delete.is_some() {
            let panel = Self::confirm_rect(win, list);
            if Self::panel_button(panel, 1).contains(x, y) {
                if let Some(ask) = self.confirm_delete.take() { self.delete_paths(ask); }
            } else if Self::panel_button(panel, 0).contains(x, y) {
                self.confirm_delete = None;
            }
            return true;
        }
        if self.rename.is_some() {
            let field = self.rename_row().and_then(|row| self.rename_rect(win, list, row));
            match field {
                Some(f) if f.contains(x, y) => {
                    if let Some(edit) = self.rename.as_mut() { edit.place_caret(f, x); }
                }
                _ => self.commit_rename(),
            }
            return true;
        }
        false
    }

    /// A typed key (desktop::dispatch_key).
    pub fn on_key(&mut self, ch: char) {
        if let Some(panel) = self.icon_panel.as_mut() {
            if panel.key(ch) { self.icon_panel = None; }
            return;
        }
        if self.confirm_save.is_some() {
            match ch {
                '\n' | '\r' | 'y' | 'Y' | 'r' | 'R' => self.answer_save(true),
                '\x1b' | 'n' | 'N' => self.answer_save(false),
                _ => {}
            }
            return;
        }
        if self.confirm_replace.is_some() {
            use crate::gui::clipboard::Clash;
            let pick = match ch {
                'r' | 'R' => Some(Clash::Replace),
                'k' | 'K' | '\n' | '\r' => Some(Clash::KeepBoth),
                's' | 'S' => Some(Clash::Skip),
                '\x1b' => { self.cancel_transfer(); None }
                _ => None,
            };
            if let Some(c) = pick {
                if let Some(t) = self.confirm_replace.take() { self.finish_transfer(t, c); }
            }
            return;
        }
        if self.properties.is_some() {
            if matches!(ch, '\n' | '\r' | '\x1b' | ' ') { self.properties = None; }
            return;
        }
        if self.confirm_delete.is_some() {
            match ch {
                '\n' | '\r' | 'y' | 'Y' => {
                    if let Some(ask) = self.confirm_delete.take() { self.delete_paths(ask); }
                }
                '\x1b' | 'n' | 'N' => self.confirm_delete = None,
                _ => {}
            }
            return;
        }
        // The rename box, or a path typed in the address bar.
        let path = self.rename.is_none();
        if self.rename.is_some() || self.path_edit.is_some() {
            match ch {
                '\n' | '\r' => if path { self.commit_path() } else { self.commit_rename() },
                '\x1b' => if path { self.path_edit = None } else { self.rename = None },
                _ => if let Some(edit) = self.edit_box() { edit.type_char(ch) },
            }
            return;
        }
        let alt = crate::native::builtin::held().2;
        match ch {
            '\n' | '\r' => self.open_selection(),
            // Backspace is Back, as in Explorer.
            '\x08' => self.go_back(),
            // Shift+Delete: for good (in the bin, Delete always is).
            '\x7f' => self.ask_delete(crate::native::builtin::held().1),
            'd' | 'D' if alt => self.begin_path_edit(),
            c if !alt && !c.is_control() => self.find_typed(c),
            _ => {}
        }
    }

    /// A key without a character (desktop::dispatch_raw_key).
    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let shift = crate::native::builtin::held().1;
        let alt = crate::native::builtin::held().2;
        if self.properties.is_some() || self.confirm_delete.is_some() || self.confirm_replace.is_some() || self.icon_panel.is_some() || self.confirm_save.is_some() { return; }
        if let Some(edit) = self.edit_box() {
            edit.raw_key(key);
            return;
        }
        if self.modal() { return; }
        // Up and Down go a line (of icons, in the icon view), a page all
        // the lines but one on show.
        let line = self.per_line() as isize;
        let page = self.geometry().map_or(1, |(_, list)| list.rows.saturating_sub(1).max(1)) as isize * line;
        match key {
            K::ArrowLeft if alt => self.go_back(),
            K::ArrowRight if alt => self.go_forward(),
            K::ArrowUp if alt => self.go_up(),
            K::ArrowLeft if self.icons_view => self.move_cursor(-1, shift),
            K::ArrowRight if self.icons_view => self.move_cursor(1, shift),
            K::ArrowUp if self.icons_view => self.move_line(false, shift),
            K::ArrowDown if self.icons_view => self.move_line(true, shift),
            K::ArrowUp => self.move_cursor(-1, shift),
            K::ArrowDown => self.move_cursor(1, shift),
            K::PageUp => self.move_cursor(-page, shift),
            K::PageDown => self.move_cursor(page, shift),
            K::Home if !self.entries.is_empty() => self.move_to_row(0, shift),
            K::End if !self.entries.is_empty() => self.move_to_row(self.entries.len() - 1, shift),
            K::F2 => self.begin_rename(),
            K::F4 => self.begin_path_edit(),
            K::F5 => self.refresh(),
            K::Delete => self.ask_delete(shift),
            _ => {}
        }
    }

    /// Enter: open what's selected. One entry opens (a folder is gone
    /// into); several open each of their files, as Explorer does.
    pub(crate) fn open_selection(&mut self) {
        if self.in_bin() {
            if !self.selected_bin_items().is_empty() { self.show_properties(); }
            return;
        }
        if self.single_selected().is_some() {
            self.open_selected();
            return;
        }
        if self.multi_selected.is_empty() {
            if self.selected.and_then(|i| self.entries.get(i)).is_some_and(|e| e.name == "..") {
                self.navigate("..");
            }
            return;
        }
        let files: Vec<String> = (0..self.entries.len())
            .filter(|&i| self.is_selected(i) && !self.entries[i].is_dir)
            .map(|i| self.entries[i].name.clone())
            .collect();
        for name in files { self.open_file(&name); }
    }

    /// Just entry `i` selected, scrolled into view.
    fn select_only(&mut self, i: usize) {
        self.selected = Some(i);
        self.cursor = None;
        self.multi_selected.clear();
        self.last_click_row = None;
        self.scroll_to(i);
    }

    /// Up/Down/Page Up/Page Down: `delta` entries from where the keys
    /// last were (from the top or bottom if nothing is selected).
    fn move_cursor(&mut self, delta: isize, shift: bool) {
        let n = self.entries.len();
        if n == 0 { return; }
        let to = match self.cursor.or(self.selected) {
            None => if delta > 0 { 0 } else { n - 1 },
            Some(i) => (i as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.move_to_row(to, shift);
    }

    /// Up or Down in the icon view: the icon above or below; from a line
    /// with none below it, Down goes to the last icon, and nothing moves
    /// from the first line up or the last down, as in Explorer.
    fn move_line(&mut self, down: bool, shift: bool) {
        let (per, n) = (self.per_line(), self.entries.len());
        let Some(i) = self.cursor.or(self.selected).filter(|&i| i < n) else {
            self.move_cursor(if down { 1 } else { -1 }, shift);
            return;
        };
        let to = if down {
            if i / per == (n - 1) / per { return; }
            (i + per).min(n - 1)
        } else {
            if i < per { return; }
            i - per
        };
        self.move_to_row(to, shift);
    }

    /// Select entry `to`; with Shift, everything from the anchor
    /// (`selected`, kept) to it.
    fn move_to_row(&mut self, to: usize, shift: bool) {
        if !shift {
            self.select_only(to);
            return;
        }
        let anchor = self.selected.unwrap_or(to);
        let (lo, hi) = (anchor.min(to), anchor.max(to));
        self.multi_selected = (lo..=hi).filter(|&i| self.entries[i].name != "..").collect();
        self.selected = Some(anchor);
        self.cursor = Some(to);
        self.last_click_row = None;
        self.scroll_to(to);
    }

    /// A letter typed with nothing else to take it: the next entry whose
    /// name starts with the letters typed in the last second; one letter
    /// again goes on to the next entry with it, as in Explorer.
    fn find_typed(&mut self, c: char) {
        let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        if now.saturating_sub(self.find_ms) > 1000 { self.find.clear(); }
        if c == ' ' && self.find.is_empty() { return; }
        self.find_ms = now;
        self.find.extend(c.to_lowercase());
        let n = self.entries.len();
        let Some(first) = self.find.chars().next() else { return };
        let repeat = self.find.chars().all(|x| x == first);
        let needle = if repeat { first.to_lowercase().collect::<String>() } else { self.find.clone() };
        let here = self.cursor.or(self.selected);
        let start = match here { Some(i) if repeat => i + 1, Some(i) => i, None => 0 };
        for k in 0..n {
            let i = (start + k) % n;
            let name = &self.entries[i].name;
            if name != ".." && name.to_lowercase().starts_with(&needle) {
                self.select_only(i);
                return;
            }
        }
    }

    // -----| file viewing |-----

    /// Open a file by reading it from VFS and displaying its contents
    /// in a new terminal window.
    fn open_file(&mut self, name: &str) {
        // A shortcut to a folder: there, in this window.
        let path = join_in(&self.cwd, name);
        if let Some(to) = crate::gui::shortcuts::folder_of(&path) {
            if crate::security::access::user_may(&to, crate::security::access::Op::Read) { self.go_to(to, true); }
            return;
        }
        if let Some(pick) = self.pick.as_mut() {
            // Chosen, for the program that asked: what a shortcut is to, not
            // the shortcut.
            if let Some(crate::gui::shortcuts::Place::Path { path, .. }) = crate::gui::shortcuts::follow(&path).map(|l| l.place) {
                pick.name = NameEdit::for_anything(&crate::userland::file_prefs::windows_path(&path));
            }
            pick.opened = true;
            return;
        }
        open_file_absolute(&path, name);
    }
}

pub struct DragDropState {
    /// The files being dragged: a File Manager's selection.
    pub sources: Vec<String>,
    pub drag_start_x: i32,
    pub drag_start_y: i32,
    pub is_dragging: bool,
    /// The press was on one entry of a multiple selection, which stays for
    /// the drag; released without dragging, the selection becomes just that
    /// entry (window id, row), as in Explorer.
    pub collapse_to: Option<(u32, usize)>,
    /// What letting go here would do ("Move to Desktop"), and the pointer
    /// and Ctrl/Shift it was worked out for (desktop::poll_input).
    pub hint: Option<String>,
    pub hint_for: Option<(i32, i32, bool, bool)>,
}

pub static GLOBAL_DRAG_DROP: Mutex<Option<DragDropState>> = Mutex::new(None);

pub struct FrequentFiles {
    pub files: alloc::vec::Vec<(String, usize)>,
}
impl FrequentFiles {
    pub const fn new() -> Self { Self { files: alloc::vec::Vec::new() } }
    pub fn record(&mut self, path: &str) {
        // What a shortcut leads to counts, once it's opened.
        if crate::gui::shortcuts::is_shortcut(path) { return; }
        if let Some(entry) = self.files.iter_mut().find(|(p, _)| p == path) {
            entry.1 += 1;
        } else {
            self.files.push((String::from(path), 1));
        }
        self.files.sort_by(|a, b| b.1.cmp(&a.1));
        if self.files.len() > 10 {
            self.files.truncate(10);
        }
    }
}
pub static FREQUENT_FILES: Mutex<FrequentFiles> = Mutex::new(FrequentFiles::new());

/// Open the file or folder at `path` (`name` is its name): a folder in a
/// File Manager, a program runs, and anything else in the app its kind of
/// file opens with, asking which when nothing does (gui::open_with).
pub fn open_file_absolute(path: &str, name: &str) {
    // Opening or running it needs read access (security::access).
    if !crate::security::access::user_may(path, crate::security::access::Op::Read) {
        return;
    }
    // A folder (on the desktop, or a path typed) opens in a File Manager:
    // read as a file, it said "Cannot read".
    if VFS.stat(path).is_some_and(|s| s.is_dir) {
        open_folder(path);
        return;
    }
    FREQUENT_FILES.lock().record(path);
    crate::gui::open_with::open(path, name);
}

/// Start the Windows program at `exe` with `args` after its name on the
/// command line; `label` names it in the notifications. A console program
/// gets a terminal window for its output. False if it couldn't start.
pub fn run_program(exe: &str, args: &str, label: &str) -> bool {
    run_program_in(exe, args, label, None)
}

/// The same, held in `mode` (Open in Security/Performance Mode); None: in
/// the system's mode. Performance Mode needs the right to enter it.
pub fn run_program_in(exe: &str, args: &str, label: &str, mode: Option<crate::security::policy::PolicyMode>) -> bool {
    run_program_at(exe, args, label, mode, None)
}

/// The same, starting in folder `folder` (None: the program's own).
pub fn run_program_at(exe: &str, args: &str, label: &str, mode: Option<crate::security::policy::PolicyMode>, folder: Option<&str>) -> bool {
    if mode == Some(crate::security::policy::PolicyMode::Performance) {
        if let Err(e) = crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
            notify(NotifCategory::Warning, "Couldn't start", &alloc::format!("{} in Performance Mode: {}", label, e));
            return false;
        }
    }
    let mut frame_allocator = crate::mm::memory::GlobalFrameAllocator;
    match crate::exec::loader::load_and_spawn_pe_in(exe, args, mode, folder, &mut frame_allocator) {
        Ok(process) => {
            crate::gui::desktop::notify_passing(NotifCategory::Success, "Started", label);
            // A console program's window: its output appears here. The
            // program hasn't run yet (it's queued on the executor this
            // code runs on), so nothing it writes is missed.
            if let Some(console) = &process.console {
                let Some((_id, idx)) = open_terminal(120, 100, 560, 400, 0) else {
                    // No terminal for its output: end it, as closing
                    // its window would (STATUS_CONTROL_C_EXIT).
                    process.terminate(0xC000_013Au32 as i32);
                    crate::exec::loader::request_kill(process.pid);
                    return false;
                };
                let mut term = TERMINAL_POOL[idx].lock();
                term.history.clear();
                term.history.push(alloc::format!("=== {} ===", label));
                term.console = Some(console.clone());
                let (cols, rows) = term.grid_size();
                drop(term);
                console.attach(idx, cols, rows);
            }
            true
        }
        Err(e) => {
            notify(NotifCategory::Warning, "Couldn't start", &alloc::format!("{}: {}", label, e));
            false
        }
    }
}

pub static FILE_MANAGER: Mutex<FileManagerState> = Mutex::new(FileManagerState::new_const());

// =====================================================================
// -----| File Manager Pool |-----
// =====================================================================

/// The most File Managers open at once, programs' Open and Save windows
/// among them.
pub const MAX_FILE_MANAGERS: usize = 16;

pub static FILE_MANAGER_POOL: [Mutex<FileManagerState>; MAX_FILE_MANAGERS] =
    [const { Mutex::new(FileManagerState::new_const()) }; MAX_FILE_MANAGERS];

/// A pool slot no window has.
pub fn free_file_manager() -> Option<usize> {
    let live_ids: alloc::vec::Vec<u32> = DESKTOP_WM.lock().windows.iter().map(|win| win.id).collect();
    FILE_MANAGER_POOL.iter().position(|slot| slot.try_lock().is_some_and(|fm| fm.window_id == 0 || !live_ids.contains(&fm.window_id)))
}

/// Open a new File Manager window and bind it to a free pool slot: the one
/// VSH lays out (userland::files_app), or if that can't be made, the plain
/// one at (x, y).
pub fn open_file_manager(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    // The user's own files, not VEILOS's.
    let home = crate::userland::recycle::home().filter(|h| VFS.stat(h).is_some_and(|s| s.is_dir));
    open_file_manager_at(&home.unwrap_or_else(|| String::from("/")), x, y, w, h, z)
}

fn open_file_manager_at(cwd: &str, x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    if let Some(made) = crate::userland::files_app::open(cwd) { return Some(made); }
    let id = DESKTOP_WM.lock().open_cascaded("files", "File Manager", x, y, w, h, z);
    let Some(idx) = free_file_manager() else { return pool_full(id, "File managers") };
    let mut fm = FILE_MANAGER_POOL[idx].lock();
    *fm = FileManagerState::new_const();
    fm.window_id = id;
    fm.cwd = String::from(cwd);
    fm.refresh();
    Some((id, idx))
}

/// A File Manager window showing folder `path`.
pub fn open_folder(path: &str) {
    open_file_manager_at(path, 50, 60, 480, 360, 0);
}

/// Find the pool slot whose `window_id` matches `id`.
pub fn fm_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in FILE_MANAGER_POOL.iter().enumerate() {
        if let Some(fm) = slot.try_lock() {
            if fm.window_id == id { return Some(idx); }
        }
    }
    None
}

// =====================================================================
// -----| Terminal Emulator |-----
// =====================================================================

/// The Terminal with tabs, defined by VSH (/system/apps/terminal): it shows
/// these same terminals. The window here is the fallback.
#[path = "terminal_app.rs"]
pub mod terminal_app;

pub struct TerminalEmulator {
    pub window_id:    u32,
    pub history:      Vec<String>,
    pub input_buf:    String,
    /// Where typing goes in `input_buf`, in characters.
    cursor:           usize,
    /// Lines run here, oldest first (Up and Down bring them back), and while
    /// going through them, which one shows and the line being typed before.
    commands:         Vec<String>,
    recall:           Option<usize>,
    draft:            String,
    /// The first line on show when scrolled back; None follows the output.
    /// `history` grows at the end, so a line number keeps its place until
    /// `trim_history` drops lines, which moves this and the selection too.
    pub scroll_anchor: Option<usize>,
    thumb_grab:       Option<i32>,
    pub cursor_blink: bool,
    pub blink_tick:   u64,
    /// Selection state: (row, col) of start and end: a line of `history`
    /// and a character in it, or while a console program runs (`sel_console`)
    /// a row and column of its screen buffer. The end is a place between
    /// characters: the selection is start..end.
    pub selection_start: Option<(usize, usize)>,
    pub selection_end:   Option<(usize, usize)>,
    /// The selection is in a console program's buffer, not `history`.
    sel_console: bool,
    /// The left button went down in the output and is still held: moving
    /// the pointer extends the selection (scroll_pointer).
    selecting: bool,
    /// When a drag past the top or bottom of the output last scrolled a row.
    auto_scroll_ms: u64,
    /// This terminal's TERMINAL_POOL slot.
    pub slot: usize,
    /// The console of the program running in this terminal: while it runs,
    /// typed lines go to it instead of the command line (console.rs).
    pub console: Option<alloc::sync::Arc<crate::nt::console::Console>>,
    /// Scrolled back into the console's history: the buffer line at the
    /// top; None shows the console's window.
    pub console_view: Option<usize>,
    /// The grid size the console was last given (the window's, in cells).
    grid: (usize, usize),
    /// Asking for passwords (PASSWD, USERADD, KEYS RELINK): typed input is
    /// shown as `*` and never reaches the history.
    secret: Option<SecretPrompt>,
    /// Shown by terminal_app, in a grid of this many columns and rows: its
    /// window's other terminals have the same `window_id`.
    hosted: Option<(usize, usize)>,
    /// Hosted, and another of its window's terminals has the keyboard.
    background: bool,
    /// Hosted and on show: where its text is on the screen.
    text_at: Option<Rect>,
    /// The cursor blinked, and terminal_app hasn't marked it yet.
    blinked: bool,
    /// The folder lines are run in (empty: `/`), what lines before have set
    /// (an environment block; None: the system's) and the last errorlevel.
    folder: String,
    environment: Option<Vec<u16>>,
    level: i32,
}

/// Where a terminal's output is on screen (TerminalEmulator::sel_geometry).
struct SelGeometry {
    /// The top of the output's first row.
    y: i32,
    /// Rows on show, and the first one's number (in `history`, or the
    /// console's buffer).
    rows: usize,
    top: usize,
    console: Option<ConsoleGeometry>,
}

/// A console program's buffer: its window's left column and width, the
/// buffer's size, and the window's top row.
struct ConsoleGeometry {
    left: usize,
    cols: usize,
    width: usize,
    height: usize,
    window_top: usize,
}

/// Lines of output a terminal keeps, and how many go at once past that
/// (moving the rest down each time a line came would cost more).
const TERM_HISTORY: usize = 10_000;
const TERM_HISTORY_DROP: usize = 1_000;

const TERM_ROW_H: i32 = 16;
/// A console cell's width: draw_text's pen moves 9 pixels a character.
/// The terminal's character cell: the mono face's (gui::text).
const TERM_CELL_W: i32 = crate::gui::text::MONO_CELL_W;

/// The character console cell (x, y) shows, `left` being the first column
/// on show: None for the second cell of a wide character (its first draws
/// it across both); `control` for a control character; a space for a second
/// half whose first was written over or is off to the left.
fn shown_cell(b: &crate::nt::conbuf::ScreenBuffer, x: usize, y: usize, left: usize, control: char) -> Option<char> {
    let c = b.cell(x, y);
    if c.is_trail() {
        let paired = x > left && {
            let p = b.cell(x - 1, y);
            p.attr & crate::nt::conbuf::LEAD != 0 && p.ch == c.ch
        };
        // Its first half is on show: it draws it.
        return if paired { None } else { Some(' ') };
    }
    Some(if c.ch < 0x20 { control } else { char::from_u32(c.ch).unwrap_or('?') })
}
/// The prompt's line and the margins round the output.
const TERM_RESERVED_H: u32 = 28;

impl Scrollable for TerminalEmulator {
    // One terminal_app shows is scrolled there: 0 is no window's id.
    fn window_id(&self) -> u32 { if self.hosted.is_some() { 0 } else { self.window_id } }
    // While a console program runs, scrolling is through its buffer: the
    // lines down to its window's last, its history above.
    fn area(&self, win: Rect) -> ScrollArea {
        if let Some(c) = self.live_console() {
            let rows = c.active().buf.lock().window.3.max(1);
            return ScrollArea { right: win.x + win.w as i32 - 1, y: win.y + 36 + 4, h: (rows as i32 * TERM_ROW_H) as u32, rows };
        }
        let h = win.h.saturating_sub(38 + TERM_RESERVED_H);
        ScrollArea { right: win.x + win.w as i32 - 1, y: win.y + 36 + 4, h, rows: ((h as i32 / TERM_ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize {
        match self.live_console() {
            Some(c) => {
                let a = c.active();
                let b = a.buf.lock();
                b.window.1 + b.window.3
            }
            None => self.history.len(),
        }
    }
    fn raw_top(&self) -> usize {
        let anchor = if self.live_console().is_some() { self.console_view } else { self.scroll_anchor };
        anchor.unwrap_or(usize::MAX)
    }
    fn set_top(&mut self, top: usize, max: usize) {
        let to = if top >= max { None } else { Some(top) };
        if self.live_console().is_some() {
            self.console_view = to;
        } else {
            self.scroll_anchor = to;
        }
    }
    fn grab(&self) -> Option<i32> { self.thumb_grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.thumb_grab = grab; }
}

impl TerminalEmulator {
    /// Const-safe empty state for static initialisation.
    pub const fn new_const() -> Self {
        Self {
            window_id:    0,
            history:      Vec::new(),
            input_buf:    String::new(),
            cursor:       0,
            commands:     Vec::new(),
            recall:       None,
            draft:        String::new(),
            scroll_anchor: None,
            thumb_grab:   None,
            cursor_blink: true,
            blink_tick:   0,
            selection_start: None,
            selection_end: None,
            sel_console: false,
            selecting: false,
            auto_scroll_ms: 0,
            slot: 0,
            console: None,
            console_view: None,
            grid: (0, 0),
            secret: None,
            hosted: None,
            background: false,
            text_at: None,
            blinked: false,
            folder: String::new(),
            environment: None,
            level: 0,
        }
    }

    pub fn folder(&self) -> &str {
        if self.folder.is_empty() { "/" } else { &self.folder }
    }

    /// EXIT is typed, and to no program and no password question.
    pub fn says_exit(&self) -> bool {
        self.live_console().is_none() && self.secret.is_none() && self.input_buf.trim().eq_ignore_ascii_case("exit")
    }

    /// What's before the line being typed: the folder, once it isn't `/`.
    pub fn prompt(&self) -> String {
        if self.folder() == "/" { String::from("> ") } else { alloc::format!("{}> ", self.folder) }
    }

    /// /SYSTEM/cmd.exe has run a line (Console::finish).
    pub fn line_over(&mut self, level: i32, folder: String, environment: Option<Vec<u16>>) {
        self.level = level;
        self.folder = folder;
        if environment.is_some() {
            self.environment = environment;
        }
    }

    /// Run `line` by /SYSTEM/cmd.exe, which knows Windows' commands and batch
    /// files. False if it can't be started.
    fn run_line(&mut self, line: &str) -> bool {
        const SHELL: &str = "/SYSTEM/cmd.exe";
        if !VFS.stat(SHELL).is_some_and(|s| !s.is_dir) {
            return false;
        }
        let command = alloc::format!("\"C:\\SYSTEM\\cmd.exe\" /d /s /c \"{}\"", line);
        let Ok(process) = self.start_here(SHELL, command, None, true) else { return false };
        match &process.console {
            Some(console) => console.one_line(self.level),
            None => return false,
        }
        self.show_console(&process);
        true
    }

    /// Start a program with what lines before have set, in the folder they
    /// went to (`here`, or once it isn't `/`; else the program's own).
    fn start_here(&self, path: &str, command: String, mode: Option<crate::security::policy::PolicyMode>, here: bool) -> Result<alloc::sync::Arc<crate::sched::process::Process>, &'static str> {
        let folder = (here || self.folder() != "/").then(|| alloc::format!("C:{}", self.folder().replace('/', "\\")));
        let options = crate::exec::loader::LaunchOptions {
            command_line: Some(command), mode, current_dir: folder, environment: self.environment.clone(),
            ..Default::default()
        };
        crate::exec::loader::load_and_spawn_pe_with(path, options, &mut crate::mm::memory::GlobalFrameAllocator)
    }

    /// A program just started shows here. (It hasn't run yet: it's queued on
    /// the executor this runs on, so nothing it writes is missed.)
    fn show_console(&mut self, process: &crate::sched::process::Process) -> bool {
        let Some(console) = &process.console else { return false };
        let (cols, rows) = self.grid_size();
        console.attach(self.slot, cols, rows);
        self.console = Some(console.clone());
        true
    }

    fn live_console(&self) -> Option<&alloc::sync::Arc<crate::nt::console::Console>> {
        self.console.as_ref().filter(|c| c.is_live())
    }

    /// RUN: start a Windows program. A console program runs in this
    /// terminal (its output appears here, typed lines go to it); a GUI
    /// program opens its own window.
    /// RUN [SECURITY|PERFORMANCE] path args: `mode` held in that mode (as
    /// Open in Security/Performance Mode), else the system's.
    fn run_program(&mut self, path: &str, args: &str, mode: Option<crate::security::policy::PolicyMode>) {
        if !crate::security::access::user_may(path, crate::security::access::Op::Read) {
            self.history.push(alloc::format!("ERROR: '{}': permission denied", path));
            return;
        }
        if mode == Some(crate::security::policy::PolicyMode::Performance) {
            if let Err(e) = crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
                self.history.push(alloc::format!("  RUN PERFORMANCE: {}", e));
                return;
            }
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let dos = alloc::format!("C:{}", path.replace('/', "\\"));
        let command = if args.is_empty() { alloc::format!("\"{}\"", dos) } else { alloc::format!("\"{}\" {}", dos, args) };
        match self.start_here(path, command, mode, false) {
            Ok(process) => {
                if !self.show_console(&process) {
                    self.history.push(alloc::format!("  started {}", name));
                }
            }
            Err(e) => self.history.push(alloc::format!("  RUN {}: {}", path, e)),
        }
    }

    /// A path typed where a command goes: a program runs here, as RUN runs
    /// it, and any other file opens as a double-click opens it.
    fn open_typed(&mut self, typed: &str, args: &str) {
        let Some(rest) = command_line::without_drive(typed) else {
            self.history.push(alloc::format!("  {}: there is no such drive", typed));
            return;
        };
        let mut path = crate::fs::vfs::clean_path(&command_line::in_folder(rest, self.folder()));
        // First, so that it doesn't say what another user has.
        if !crate::security::access::user_may_quiet(&path, crate::security::access::Op::Read) {
            self.history.push(alloc::format!("ERROR: '{}': permission denied", path));
            return;
        }
        // Without its .exe, as Windows' command line takes it.
        if VFS.stat(&path).is_none() {
            let exe = alloc::format!("{}.exe", path);
            if VFS.stat(&exe).is_some_and(|s| !s.is_dir) {
                path = exe;
            }
        }
        match VFS.stat(&path) {
            None => self.history.push(alloc::format!("  {}: no such file", path)),
            Some(s) if s.is_dir => self.history.push(alloc::format!("  {} is a folder (LS {} lists it)", path, path)),
            Some(_) if crate::gui::open_with::is_program(&path) => self.run_program(&path, args, None),
            Some(_) => {
                let name = String::from(path.rsplit('/').next().unwrap_or(&path));
                self.history.push(alloc::format!("  opening {}", path));
                open_file_absolute(&path, &name);
            }
        }
    }

    /// Populate the welcome message (called from init(), after heap is ready).
    pub fn populate_welcome(&mut self) {
        if self.history.is_empty() {
            self.history.push(String::from("VEILOS Terminal v2.0"));
            self.history.push(String::from("Type HELP for commands"));
            self.history.push(String::from(""));
        }
    }

    /// Columns and rows of a console's grid in this terminal's window.
    pub fn grid_size(&self) -> (usize, usize) {
        if let Some(size) = self.hosted {
            return size;
        }
        let wm = DESKTOP_WM.lock();
        let Some(win) = wm.windows.iter().find(|w| w.id == self.window_id) else {
            return (crate::nt::console::DEFAULT_COLUMNS, crate::nt::console::DEFAULT_ROWS);
        };
        let cols = (win.rect.w.saturating_sub(2 + 16 + 12) / TERM_CELL_W as u32) as usize;
        let rows = (win.rect.h.saturating_sub(38 + 8) as i32 / TERM_ROW_H) as usize;
        (cols.max(10), rows.max(2))
    }

    /// A console program's screen: its active buffer's window, in colour,
    /// with the cursor.
    fn paint_console(&self, r: &Renderer, console: &crate::nt::console::Console, cx: i32, cy: i32) {
        let buf = console.active();
        let b = buf.buf.lock();
        let (l, window_top, w, h) = b.window;
        // Scrolled back, the history above the window shows instead.
        let t = self.console_view.map_or(window_top, |v| v.min(window_top));
        let (x0, y0) = (cx + 8, cy + 4);
        for row in 0..h {
            let y = t + row;
            if y >= b.height {
                break;
            }
            let py = y0 + row as i32 * TERM_ROW_H;
            let mut x = 0;
            while x < w && l + x < b.width {
                let attr = b.cell(l + x, y).colours();
                let mut text = String::new();
                let mut end = x;
                while end < w && l + end < b.width && b.cell(l + end, y).colours() == attr {
                    if let Some(c) = shown_cell(&b, l + end, y, l, '?') {
                        text.push(c);
                    }
                    end += 1;
                }
                let (fg, bg) = console_colours(attr);
                if attr & 0xF0 != 0 || attr & 0x4000 != 0 {
                    r.fill_rect(Rect::new(x0 + x as i32 * TERM_CELL_W, py, (end - x) as u32 * TERM_CELL_W as u32, TERM_ROW_H as u32), bg);
                }
                r.draw_mono(&text, x0 + x as i32 * TERM_CELL_W, py + 2, fg);
                if attr & 0x8000 != 0 {
                    r.fill_rect(Rect::new(x0 + x as i32 * TERM_CELL_W, py + TERM_ROW_H - 2, (end - x) as u32 * TERM_CELL_W as u32, 1), fg);
                }
                x = end;
            }
        }
        // The selection: inverse video, as Windows' console shows it.
        if let Some((lo, hi)) = self.sel_range() {
            for row in 0..h {
                let y = t + row;
                if y >= b.height { break; }
                let Some((from, to)) = Self::sel_cols(lo, hi, y, b.width) else { continue };
                let (from, to) = (from.max(l), to.min(l + w));
                if from >= to { continue; }
                let mut text = String::new();
                for x in from..to {
                    if let Some(c) = shown_cell(&b, x, y, from, ' ') {
                        text.push(c);
                    }
                }
                let px = x0 + (from - l) as i32 * TERM_CELL_W;
                let py = y0 + row as i32 * TERM_ROW_H;
                r.fill_rect(Rect::new(px, py, (to - from) as u32 * TERM_CELL_W as u32, TERM_ROW_H as u32), Color { r: 204, g: 204, b: 204 });
                r.draw_mono(&text, px, py + 2, Color { r: 12, g: 12, b: 12 });
            }
        }
        let (cx_, cy_) = b.cursor;
        if b.cursor_visible && self.cursor_blink && cx_ >= l && cx_ < l + w && cy_ >= t && cy_ < t + h {
            let (fg, _) = console_colours(b.attr);
            let px = x0 + (cx_ - l) as i32 * TERM_CELL_W;
            let py = y0 + (cy_ - t) as i32 * TERM_ROW_H;
            r.fill_rect(Rect::new(px, py + TERM_ROW_H - 4, TERM_CELL_W as u32, 2), fg);
        }
    }

    /// Where the output is on screen for a window at `rect`, without
    /// waiting on any lock (the drag runs from the input poll, which may be
    /// the timer interrupt). None if the console's buffer is busy.
    fn sel_geometry(&self, rect: Rect) -> Option<SelGeometry> {
        let y = rect.y + 36 + 4;
        match self.live_console() {
            Some(c) => {
                let a = c.try_active()?;
                let b = a.buf.try_lock()?;
                let (l, window_top, w, h) = b.window;
                let rows = h.max(1);
                Some(SelGeometry {
                    y, rows, top: self.console_view.map_or(window_top, |v| v.min(window_top)),
                    console: Some(ConsoleGeometry { left: l, cols: w, width: b.width, height: b.height, window_top }),
                })
            }
            None => {
                let a = self.area(rect);
                Some(SelGeometry { y, rows: a.rows, top: self.top(a.rows), console: None })
            }
        }
    }

    /// The place between characters nearest (x, y): a row and a column of
    /// `history`, or of the console's buffer. Above or below the output it
    /// is on the row just out of view, so a drag there selects on into it.
    fn place_at(&self, rect: Rect, g: &SelGeometry, x: i32, y: i32) -> (usize, usize) {
        let off = if y < g.y {
            -1
        } else if y >= g.y + g.rows as i32 * TERM_ROW_H {
            g.rows as i64
        } else {
            ((y - g.y) / TERM_ROW_H) as i64
        };
        let row = (g.top as i64 + off).max(0) as usize;
        let dx = x - (rect.x + 1 + 8);
        let col = if dx <= 0 { 0 } else { ((dx + TERM_CELL_W / 2) / TERM_CELL_W) as usize };
        match &g.console {
            Some(c) => (row.min(c.height.saturating_sub(1)), (c.left + col).min(c.left + c.cols).min(c.width)),
            None => {
                let row = row.min(self.history.len().saturating_sub(1));
                // The column to a character (a wide one takes two).
                let at = self.history.get(row).map_or(0, |l| crate::gui::text::char_at_col(l, col));
                (row, at)
            }
        }
    }

    /// The selection, ordered and not empty, if there is one in the output
    /// on show now (a console program's selection goes when it ends).
    fn sel_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let (a, b) = (self.selection_start?, self.selection_end?);
        if a == b || self.sel_console != self.live_console().is_some() {
            return None;
        }
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    /// The columns of `row` inside the selection (lo..hi), with `len`
    /// columns in the row.
    fn sel_cols(lo: (usize, usize), hi: (usize, usize), row: usize, len: usize) -> Option<(usize, usize)> {
        if row < lo.0 || row > hi.0 { return None; }
        let from = if row == lo.0 { lo.1 } else { 0 };
        let to = if row == hi.0 { hi.1 } else { len };
        let to = to.min(len);
        if from < to { Some((from, to)) } else { None }
    }

    /// The selected text (Ctrl+C; Ctrl+Shift+C while a console program
    /// runs). A console row's trailing blanks are left out, as Windows'
    /// console does.
    pub fn selected_text(&self) -> Option<String> {
        let (lo, hi) = self.sel_range()?;
        let mut out = String::new();
        match self.live_console() {
            Some(c) => {
                let a = c.active();
                let b = a.buf.lock();
                for row in lo.0..=hi.0.min(b.height.saturating_sub(1)) {
                    let mut line = String::new();
                    if let Some((from, to)) = Self::sel_cols(lo, hi, row, b.width) {
                        for x in from..to {
                            if let Some(c) = shown_cell(&b, x, row, from, ' ') {
                                line.push(c);
                            }
                        }
                    }
                    out.push_str(line.trim_end_matches(' '));
                    if row < hi.0 { out.push('\n'); }
                }
            }
            None => {
                for row in lo.0..=hi.0.min(self.history.len().saturating_sub(1)) {
                    let line = &self.history[row];
                    if let Some((from, to)) = Self::sel_cols(lo, hi, row, line.chars().count()) {
                        out.extend(line.chars().skip(from).take(to - from));
                    }
                    if row < hi.0 { out.push('\n'); }
                }
            }
        }
        Some(out)
    }

    /// Ctrl+A: all the output (a console program's whole buffer).
    pub fn select_all(&mut self) {
        let end = match self.live_console() {
            Some(c) => {
                let a = c.active();
                let b = a.buf.lock();
                (b.height.saturating_sub(1), b.width)
            }
            None => {
                let last = self.history.len().saturating_sub(1);
                (last, self.history.get(last).map_or(0, |l| l.chars().count()))
            }
        };
        self.sel_console = self.live_console().is_some();
        self.selection_start = Some((0, 0));
        self.selection_end = Some(end);
        self.selecting = false;
    }

    pub fn clear_selection(&mut self) {
        self.selection_start = None;
        self.selection_end = None;
        self.selecting = false;
    }

    /// A click in the window's content: in the output it starts a selection
    /// there (Shift: the selection runs on from where it started).
    pub fn handle_click(&mut self, x: i32, y: i32) {
        let rect = {
            let wm = DESKTOP_WM.lock();
            match wm.windows.iter().find(|w| w.id == self.window_id) { Some(w) => w.rect, None => return }
        };
        let console = self.live_console().is_some();
        let g = match console {
            // Not in the drag: here the buffer can be waited for.
            true => {
                let Some(c) = self.live_console() else { return };
                let a = c.active();
                let b = a.buf.lock();
                let (l, window_top, w, h) = b.window;
                SelGeometry {
                    y: rect.y + 36 + 4, rows: h.max(1), top: self.console_view.map_or(window_top, |v| v.min(window_top)),
                    console: Some(ConsoleGeometry { left: l, cols: w, width: b.width, height: b.height, window_top }),
                }
            }
            false => match self.sel_geometry(rect) { Some(g) => g, None => return },
        };
        // The native prompt's line below the output doesn't select.
        if y < g.y || y >= g.y + g.rows as i32 * TERM_ROW_H {
            self.clear_selection();
            return;
        }
        let at = self.place_at(rect, &g, x, y);
        let keep = crate::SHIFT_HELD.load(core::sync::atomic::Ordering::Relaxed)
            && self.selection_start.is_some()
            && self.sel_console == console;
        if !keep {
            self.selection_start = Some(at);
        }
        self.selection_end = Some(at);
        self.sel_console = console;
        self.selecting = true;
    }

    /// The pointer moved with the left button held after a click in the
    /// output: the selection follows it, scrolling a row at a time (every
    /// 60 ms) while it is past the top or bottom. True if anything changed.
    fn drag_select(&mut self, rect: Option<Rect>, x: i32, y: i32) -> bool {
        if !self.selecting { return false; }
        let Some(rect) = rect else {
            // The button is up.
            self.selecting = false;
            if self.sel_range().is_none() {
                self.selection_start = None;
                self.selection_end = None;
            }
            return false;
        };
        let Some(g) = self.sel_geometry(rect) else { return false };
        let now = crate::arch::time::now_ms();
        let mut scrolled = false;
        let past = if y < g.y { -1 } else if y >= g.y + g.rows as i32 * TERM_ROW_H { 1 } else { 0 };
        if past != 0 && now.wrapping_sub(self.auto_scroll_ms) >= 60 {
            self.auto_scroll_ms = now;
            match &g.console {
                Some(c) => {
                    let to = (g.top as i64 + past).clamp(0, c.window_top as i64) as usize;
                    scrolled = to != g.top;
                    self.console_view = if to >= c.window_top { None } else { Some(to) };
                }
                None => {
                    self.scroll_rows(past as i32, g.rows);
                    scrolled = self.top(g.rows) != g.top;
                }
            }
        }
        let g = if scrolled { match self.sel_geometry(rect) { Some(g) => g, None => return true } } else { g };
        let at = self.place_at(rect, &g, x, y);
        let moved = self.selection_end != Some(at);
        self.selection_end = Some(at);
        moved || scrolled
    }

    /// Drop the oldest lines past TERM_HISTORY: nothing else did, so a
    /// terminal left open grew with everything run in it.
    fn trim_history(&mut self) {
        if self.history.len() <= TERM_HISTORY + TERM_HISTORY_DROP {
            return;
        }
        let n = self.history.len() - TERM_HISTORY;
        self.history.drain(..n);
        self.scroll_anchor = self.scroll_anchor.map(|a| a.saturating_sub(n));
        if self.sel_console {
            return;
        }
        if let (Some(a), Some(b)) = (self.selection_start, self.selection_end) {
            if a.0 < n || b.0 < n {
                self.selection_start = None;
                self.selection_end = None;
                self.selecting = false;
            } else {
                self.selection_start = Some((a.0 - n, a.1));
                self.selection_end = Some((b.0 - n, b.1));
            }
        }
    }

    pub fn tick(&mut self, ms: u64) {
        // A DRIVER LOAD finished in the background (terminal.rs).
        // (Not into a tab nobody sees.)
        let mut done = Vec::new();
        if !self.background {
            done = crate::task::terminal::take_driver_output();
            // A PKG INFO or INSTALL finished (native/package.rs).
            done.extend(crate::native::package::take_lines());
        }
        if !done.is_empty() {
            self.history.extend(done);
            TERMINAL_OUTPUT.store(true, core::sync::atomic::Ordering::Release);
        }
        self.trim_history();
        if ms.wrapping_sub(self.blink_tick) >= 500 {
            self.cursor_blink = !self.cursor_blink;
            self.blink_tick   = ms;
            self.draw_cursor_again();
        }
        // The window was resized: the console follows (and its program hears
        // of it, WINDOW_BUFFER_SIZE_EVENT).
        if let Some(console) = self.live_console().cloned() {
            if let Some(size) = self.try_grid_size() {
                if size != self.grid {
                    self.grid = size;
                    console.resize(size.0, size.1);
                    TERMINAL_OUTPUT.store(true, core::sync::atomic::Ordering::Release);
                }
            }
        } else {
            self.console_view = None;
        }
    }

    /// The cursor blinked: the command line's strip (a console program's
    /// cursor may be anywhere in the window).
    fn draw_cursor_again(&mut self) {
        use crate::gui::damage;
        if self.live_console().is_some() {
            return damage::window(self.window_id);
        }
        // In the VSH window (terminal_app) the command line may be on any
        // line, and a tab that isn't shown has none.
        if self.hosted.is_some() {
            // Its window marks it, once it knows where that is now: `text_at`
            // is where it was, if the window just opened or moved.
            self.blinked = true;
            return;
        }
        let rect = DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect));
        match rect {
            Some(r) => damage::window_part(self.window_id,
                crate::gfx::render2d::IRect::new(r.x + 1, r.y + r.h as i32 - 2 - TERM_ROW_H - 4, r.w as i32 - 2, TERM_ROW_H + 2)),
            None => damage::window(self.window_id),
        }
    }

    /// grid_size, without waiting for the window manager.
    fn try_grid_size(&self) -> Option<(usize, usize)> {
        if self.hosted.is_some() {
            return self.hosted;
        }
        let wm = DESKTOP_WM.try_lock()?;
        let win = wm.windows.iter().find(|w| w.id == self.window_id)?;
        let cols = (win.rect.w.saturating_sub(2 + 16 + 12) / TERM_CELL_W as u32) as usize;
        let rows = (win.rect.h.saturating_sub(38 + 8) as i32 / TERM_ROW_H) as usize;
        Some((cols.max(10), rows.max(2)))
    }

    pub fn paint(&self) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let r     = Renderer::new(0);
        let t     = ACTIVE_THEME.lock();
        let p     = t.palette;
        drop(t);

        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);

        r.fill_rect(Rect::new(cx, cy, cw, ch), Color { r: 8, g: 12, b: 8 });
        if let Some(console) = self.console.as_ref().filter(|c| c.is_live()) {
            let rect = win.rect;
            drop(wm);
            r.fill_rect(Rect::new(cx, cy, cw, ch), Color { r: 12, g: 12, b: 12 });
            self.paint_console(&r, console, cx, cy);
            self.draw_bar(&r, self.area(rect), Color { r: 24, g: 24, b: 24 }, Color { r: 90, g: 90, b: 90 }, Color { r: 160, g: 160, b: 160 });
            return;
        }

        let row_h  = TERM_ROW_H;
        let area   = self.area(win.rect);
        let start  = self.top(area.rows);

        let text_c = Color { r: 0, g: 240, b: 60 };
        let sel = self.sel_range();
        for (i, line) in self.history.iter().enumerate().skip(start).take(area.rows) {
            // The row's band is ly..ly + row_h, which the mouse selects by;
            // text centres its capitals on y + 4, so y = ly + 4 centres it.
            let ly = area.y + (i - start) as i32 * row_h;
            r.draw_mono(line, cx + 8, ly + 4, text_c);
            // The selection: inverse video.
            if let Some((from, to)) = sel.and_then(|(lo, hi)| Self::sel_cols(lo, hi, i, line.chars().count())) {
                // Characters to columns: a wide one takes two (text::cols).
                let (c0, c1) = (crate::gui::text::col_of_char(line, from), crate::gui::text::col_of_char(line, to));
                let sx = cx + 8 + c0 as i32 * TERM_CELL_W;
                r.fill_rect(Rect::new(sx, ly, (c1 - c0) as u32 * TERM_CELL_W as u32, row_h as u32), text_c);
                let part: String = line.chars().skip(from).take(to - from).collect();
                r.draw_mono(&part, sx, ly + 4, Color { r: 8, g: 12, b: 8 });
            }
        }
        self.draw_bar(&r, area, Color { r: 10, g: 18, b: 10 }, Color { r: 0, g: 120, b: 40 }, text_c);

        // Prompt + input
        let prompt_y = cy + ch as i32 - row_h - 4;
        r.fill_rect(Rect::new(cx, prompt_y, cw, row_h as u32 + 2), Color { r: 10, g: 18, b: 10 });
        // Asking for a password: its question instead of "> ", and `*`s.
        let (label, shown) = match &self.secret {
            Some(sp) => (alloc::format!("{}: ", sp.question()), "*".repeat(self.input_buf.chars().count())),
            None => (self.prompt(), self.input_buf.clone()),
        };
        let input_x = cx + 8 + label.chars().count() as i32 * TERM_CELL_W;
        r.draw_mono(&label, cx + 8, prompt_y + 2, text_c);
        // A line wider than the window scrolls so the cursor stays in view
        // (one cell kept for the cursor at the end).
        let room = ((cx + cw as i32 - 8 - input_x) / TERM_CELL_W).max(1) as usize;
        let cursor = self.cursor.min(shown.chars().count());
        let first = (cursor + 1).saturating_sub(room);
        let visible: String = shown.chars().skip(first).take(room).collect();
        r.draw_mono(&visible, input_x, prompt_y + 2, Color { r: 255, g: 255, b: 255 });

        if self.cursor_blink {
            let before: String = visible.chars().take(cursor - first).collect();
            let cursor_x = input_x + crate::gui::text::cols(&before) as i32 * TERM_CELL_W;
            // A bar under the character, so the character stays readable.
            r.fill_rect(Rect::new(cursor_x, prompt_y + 13, TERM_CELL_W as u32, 2), text_c);
        }
        let _ = p; // suppress unused warning
    }

    /// Pasted text, typed in: to the console program running here, or the
    /// command line (each line break runs the line before it, as typing it
    /// would). Line ends become Enter; other control characters are left
    /// out, so pasted text can't act as Backspace or Esc.
    pub fn paste(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') { chars.next(); }
                    self.on_key('\n');
                }
                '\n' => self.on_key(c),
                // Not Tab completion: a pasted tab is a space.
                '\t' => self.on_key(' '),
                c if c.is_control() => {}
                c => self.on_key(c),
            }
        }
    }

    pub fn on_key(&mut self, ch: char) {
        // Typing brings the prompt's latest output back into view, and ends
        // a selection.
        self.scroll_anchor = None;
        self.clear_selection();
        // A program is running here: keys go to its console, which edits
        // and echoes lines itself (console.rs).
        if let Some(console) = self.console.clone().filter(|c| c.is_live()) {
            let (vk, unit) = match ch {
                '\n' | '\r' => (0x0D, 0x0D),
                '\x08' => (0x08, 0x08),
                '\t' => (0x09, 0x09),
                '\x1b' => (0x1B, 0x1B),
                ' ' => (0x20, 0x20),
                c if c.is_ascii_alphanumeric() => (c.to_ascii_uppercase() as u16, c as u16),
                c if (c as u32) < 0x10000 => (0, c as u16),
                _ => return,
            };
            console.push_input(&[
                crate::nt::console::key_record(true, vk, unit, 0),
                crate::nt::console::key_record(false, vk, unit, 0),
            ]);
            return;
        }
        // Answering a password question: hidden, Esc cancels.
        if self.secret.is_some() {
            self.secret_key(ch);
            return;
        }
        match ch {
            '\n' | '\r' => {
                // PASSWD, USERADD <name> [role], KEYS RELINK: ask for the
                // passwords instead of taking them on the command line.
                if let Some(start) = secret_prompt_for(&self.input_buf) {
                    // The command (no password is on its line).
                    self.remember();
                    self.history.push(alloc::format!("{}{}", self.prompt(), self.input_buf.trim()));
                    match start {
                        Ok(sp) => {
                            self.history.push(String::from("  (typing is hidden; Esc cancels)"));
                            self.secret = Some(sp);
                        }
                        Err(msg) => self.history.push(msg),
                    }
                    self.input_buf.clear();
                    self.cursor = 0;
                    return;
                }
                // The line as typed: the shell capitalises the command word
                // and keywords itself, and paths, names and text keep their
                // case. Passwords are hidden in the echoed line.
                let cmd = String::from(self.input_buf.trim());
                let first = cmd.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                let mut echo = self.input_buf.clone();
                if let Some(masked) = account_command(&self.input_buf) {
                    echo = masked;
                }
                // WIFI CONNECT: the password hidden in the echoed line.
                if first == "WIFI" && cmd.split_whitespace().nth(1).is_some_and(|w| w.eq_ignore_ascii_case("CONNECT")) {
                    echo = mask_wifi_password(&self.input_buf);
                }
                // Kept for Up and Down unless it holds a password (shown
                // masked, so it can't be run again as recalled).
                if echo == self.input_buf {
                    self.remember();
                } else {
                    self.recall = None;
                }
                self.history.push(alloc::format!("{}{}", self.prompt(), echo));
                if first == "RUN" && cmd.len() > 4 {
                    // As typed: arguments keep their case.
                    let mut rest = String::from(self.input_buf.trim()[4..].trim());
                    // RUN SECURITY|PERFORMANCE path: held in that mode.
                    use crate::security::policy::PolicyMode;
                    let mut mode = None;
                    for (word, m) in [("SECURITY", PolicyMode::Security), ("PERFORMANCE", PolicyMode::Performance)] {
                        let first = rest.split_whitespace().next().unwrap_or("");
                        if first.eq_ignore_ascii_case(word) && rest.len() > word.len() {
                            mode = Some(m);
                            rest = String::from(rest[word.len()..].trim());
                        }
                    }
                    let (path, args) = command_line::split_first(&rest);
                    let mut path = path.to_ascii_lowercase();
                    let there = command_line::in_folder(&path, self.folder());
                    if VFS.stat(&there).is_some() { path = there; }
                    self.run_program(&path, args, mode);
                } else if first == "HELP" {
                    self.history.extend(command_line::help(self.grid_size().0));
                } else if first == "PWD" && cmd.len() == 3 {
                    self.history.push(String::from(self.folder()));
                } else if !cmd.is_empty() {
                    use command_line::Runs;
                    match command_line::who_runs(&cmd, self.folder(), crate::task::terminal::COMMANDS) {
                        Runs::Own(cmd) => crate::task::terminal::execute_command_pub(&cmd, &mut self.history),
                        Runs::Path => {
                            let (path, args) = command_line::split_first(&cmd);
                            self.open_typed(path, args);
                        }
                        Runs::Spaces => self.history.push(alloc::format!("  {}: give the whole path, from /", first)),
                        Runs::Shell => if !self.run_line(&cmd) {
                            // (Without it, what VEILOS's commands can do.)
                            crate::task::terminal::execute_command_pub(&cmd, &mut self.history);
                        },
                    }
                }
                self.input_buf.clear();
                self.cursor = 0;
                // LOGOUT ran here: desktop::sign_out couldn't clear this
                // terminal (its lock is held while it runs), so it clears
                // itself; its window is already closed.
                if !crate::security::users::SESSION.lock().logged_in {
                    *self = TerminalEmulator::new_const();
                }
            }
            '\x08' => self.backspace(),
            // Delete, as some layouts decode it.
            '\x7f' => self.delete_forward(),
            // Esc clears the line, as in cmd.
            '\x1b' => {
                self.set_line(String::new());
                self.recall = None;
            }
            '\t' => self.complete(),
            c if !c.is_control() => self.insert(c),
            _ => {}
        }
    }

    /// The line's byte offset of character `n`.
    fn byte_at(&self, n: usize) -> usize {
        self.input_buf.char_indices().nth(n).map_or(self.input_buf.len(), |(b, _)| b)
    }

    fn line_len(&self) -> usize {
        self.input_buf.chars().count()
    }

    /// Replace the line, the cursor at its end.
    fn set_line(&mut self, line: String) {
        self.input_buf = line;
        self.cursor = self.line_len();
    }

    // An edit ends going through the lines run before: the line is the
    // user's own now, and the next Up starts again from the latest, keeping
    // it for Down.
    fn insert(&mut self, c: char) {
        self.recall = None;
        let at = self.byte_at(self.cursor.min(self.line_len()));
        self.input_buf.insert(at, c);
        self.cursor += 1;
    }

    fn backspace(&mut self) {
        let n = self.cursor.min(self.line_len());
        if n == 0 { return; }
        self.recall = None;
        let at = self.byte_at(n - 1);
        self.input_buf.remove(at);
        self.cursor = n - 1;
    }

    fn delete_forward(&mut self) {
        let n = self.cursor.min(self.line_len());
        if n < self.line_len() {
            self.recall = None;
            let at = self.byte_at(n);
            self.input_buf.remove(at);
        }
    }

    /// The line just run, kept for Up and Down (not twice in a row; the
    /// latest 100).
    fn remember(&mut self) {
        self.recall = None;
        let line = self.input_buf.trim();
        if line.is_empty() || self.commands.last().is_some_and(|l| l == line) {
            return;
        }
        if self.commands.len() >= 100 {
            self.commands.remove(0);
        }
        self.commands.push(String::from(line));
    }

    /// Up (`older`) or Down: the line run before, or after, in place of the
    /// one typed; Down past the latest brings back what was being typed.
    fn recall_step(&mut self, older: bool) {
        if self.commands.is_empty() { return; }
        let next = match (self.recall, older) {
            (None, true) => {
                self.draft = self.input_buf.clone();
                Some(self.commands.len() - 1)
            }
            (None, false) => return,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) if i + 1 < self.commands.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        self.recall = next;
        let line = match next {
            Some(i) => self.commands[i].clone(),
            None => core::mem::take(&mut self.draft),
        };
        self.set_line(line);
    }

    /// Ctrl+Left or Ctrl+Right: to the start of the word before, or after.
    fn word_step(&mut self, back: bool) {
        let chars: Vec<char> = self.input_buf.chars().collect();
        let mut i = self.cursor.min(chars.len());
        if back {
            while i > 0 && chars[i - 1].is_whitespace() { i -= 1; }
            while i > 0 && !chars[i - 1].is_whitespace() { i -= 1; }
        } else {
            while i < chars.len() && !chars[i].is_whitespace() { i += 1; }
            while i < chars.len() && chars[i].is_whitespace() { i += 1; }
        }
        self.cursor = i;
    }

    /// The command line's own keys: the arrows, Home, End and Delete edit
    /// the line, Up and Down bring back lines run before. (A console
    /// program running here has its keys from main.rs's console_key.)
    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        if self.console.as_ref().is_some_and(|c| c.is_live()) { return; }
        self.scroll_anchor = None;
        let ctrl = crate::CTRL_HELD.load(core::sync::atomic::Ordering::Relaxed);
        let len = self.line_len();
        self.cursor = self.cursor.min(len);
        match key {
            K::ArrowLeft if ctrl => self.word_step(true),
            K::ArrowRight if ctrl => self.word_step(false),
            K::ArrowLeft => self.cursor = self.cursor.saturating_sub(1),
            K::ArrowRight => self.cursor = (self.cursor + 1).min(len),
            K::Home => self.cursor = 0,
            K::End => self.cursor = len,
            K::Delete => self.delete_forward(),
            // Not while a password is asked for: it would put a command
            // line in its place.
            K::ArrowUp if self.secret.is_none() => self.recall_step(true),
            K::ArrowDown if self.secret.is_none() => self.recall_step(false),
            _ => {}
        }
    }

    /// Tab: complete the word before the cursor. The first word is a
    /// command, unless it has a slash; any other a path (from the folder it's in, as the commands
    /// read it). One match is filled in; several fill in what they share,
    /// and if that adds nothing they are listed.
    fn complete(&mut self) {
        let chars: Vec<char> = self.input_buf.chars().collect();
        let end = self.cursor.min(chars.len());
        let mut start = end;
        while start > 0 && !chars[start - 1].is_whitespace() { start -= 1; }
        let word: String = chars[start..end].iter().collect();
        let first_word = chars[..start].iter().all(|c| c.is_whitespace());

        // (completion, is a folder)
        let mut found: Vec<(String, bool)> = Vec::new();
        if first_word && !command_line::is_path(&word) {
            if word.is_empty() { return; }
            // In the case typed: "ls" completes to lower case.
            let lower = word.chars().all(|c| !c.is_ascii_uppercase());
            for c in crate::task::terminal::COMMANDS {
                if c.len() >= word.len() && c[..word.len()].eq_ignore_ascii_case(&word) {
                    found.push((if lower { c.to_ascii_lowercase() } else { String::from(*c) }, false));
                }
            }
        } else {
            // The folder part as typed, and the name begun in it.
            let (dir_typed, name) = match word.rfind('/') {
                Some(i) => (&word[..=i], &word[i + 1..]),
                None => ("", word.as_str()),
            };
            let dir = command_line::in_folder(dir_typed, self.folder());
            let dir_path = if dir.len() > 1 { dir.trim_end_matches('/') } else { "/" };
            if !crate::security::access::user_may_quiet(dir_path, crate::security::access::Op::Read) { return; }
            let Ok(entries) = VFS.list_dir(dir_path) else { return };
            for e in entries {
                if e.name == "." || e.name == ".." || e.name.contains(char::is_whitespace) { continue; }
                if e.name.len() >= name.len() && e.name.is_char_boundary(name.len())
                    && e.name[..name.len()].eq_ignore_ascii_case(name)
                {
                    let is_dir = matches!(e.file_type, crate::fs::vfs::FileType::Directory);
                    found.push((alloc::format!("{}{}", dir_typed, e.name), is_dir));
                }
            }
            found.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
        }
        if found.is_empty() { return; }

        let replace = |me: &mut Self, with: String| {
            me.recall = None;
            let tail: String = chars[end..].iter().collect();
            let head: String = chars[..start].iter().collect();
            me.cursor = head.chars().count() + with.chars().count();
            me.input_buf = alloc::format!("{}{}{}", head, with, tail);
        };
        if found.len() == 1 {
            let (text, is_dir) = found.remove(0);
            // A folder goes on with its contents; anything else is done.
            let with = if is_dir { alloc::format!("{}/", text) } else { alloc::format!("{} ", text) };
            replace(self, with);
            return;
        }
        // What every match starts with (letter case aside).
        let mut common: Vec<char> = found[0].0.chars().collect();
        for (f, _) in &found[1..] {
            let n = common.iter().zip(f.chars())
                .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                .count();
            common.truncate(n);
        }
        if common.len() > word.chars().count() {
            replace(self, common.into_iter().collect());
            return;
        }
        // Nothing more to fill in: list them.
        self.history.push(alloc::format!("{}{}", self.prompt(), self.input_buf));
        let names: Vec<String> = found.iter().map(|(f, d)| {
            let short = f.rsplit('/').next().unwrap_or(f);
            if *d { alloc::format!("{}/", short) } else { String::from(short) }
        }).collect();
        let mut line = String::from(" ");
        for n in names.iter().take(60) {
            if line.chars().count() + n.chars().count() + 2 > 64 {
                self.history.push(core::mem::replace(&mut line, String::from(" ")));
            }
            line.push(' ');
            line.push_str(n);
        }
        if line.trim().len() > 0 { self.history.push(line); }
        if names.len() > 60 {
            self.history.push(alloc::format!("  ({} more)", names.len() - 60));
        }
    }

    /// A key while a password question is up.
    fn secret_key(&mut self, ch: char) {
        match ch {
            '\n' | '\r' => {
                let answer = core::mem::take(&mut self.input_buf);
                self.cursor = 0;
                let Some(sp) = self.secret.as_mut() else { return };
                self.history.push(alloc::format!("  {}: (hidden)", sp.question()));
                sp.answers.push(answer);
                if sp.answers.len() == sp.questions().len() {
                    if let Some(sp) = self.secret.take() {
                        let lines = sp.finish();
                        self.history.extend(lines);
                    }
                }
            }
            '\x1b' => {
                if let Some(mut sp) = self.secret.take() {
                    sp.wipe();
                }
                wipe(&mut self.input_buf);
                self.cursor = 0;
                self.history.push(String::from("  cancelled; nothing changed"));
            }
            '\x08' => self.backspace(),
            '\x7f' => self.delete_forward(),
            c if !c.is_control() => {
                if self.input_buf.chars().count() < crate::security::users::PASSWORD_MAX {
                    self.insert(c);
                }
            }
            _ => {}
        }
    }
}

/// The most terminals open at once: windows, and terminal_app's tabs.
pub const MAX_TERMINALS: usize = 16;

/// Pool of independent terminal instances.
/// Each call to `open_terminal()` claims a free slot (none if all are taken:
/// the window isn't opened). Instances are completely isolated — they have their own
/// history, input buffer, cursor state and window ID.
/// At sign-out (desktop::sign_out): end console programs still running in
/// terminals and empty the terminals, text editors and file managers, so
/// nothing of one user's is left for the next. A slot that is busy (the
/// terminal running LOGOUT) is skipped; it clears itself (on_key).
pub fn clear_session_apps() {
    for slot in &TERMINAL_POOL {
        if let Some(mut t) = slot.try_lock() {
            if let Some(console) = t.console.clone().filter(|c| c.is_live()) {
                if let Some(proc) = crate::sched::process::PROCESSOR.lock().find(console.pid()) {
                    proc.terminate(0xC000_013Au32 as i32);
                }
                crate::exec::loader::request_kill(console.pid());
            }
            *t = TerminalEmulator::new_const();
        }
    }
    for slot in &TEXT_EDITOR_POOL {
        if let Some(mut e) = slot.try_lock() {
            *e = TextEditorState::new_const();
        }
    }
    for slot in &FILE_MANAGER_POOL {
        if let Some(mut f) = slot.try_lock() {
            *f = FileManagerState::new_const();
        }
    }
    release_closed();
}

pub static TERMINAL_POOL: [Mutex<TerminalEmulator>; MAX_TERMINALS] =
    [const { Mutex::new(TerminalEmulator::new_const()) }; MAX_TERMINALS];

/// Legacy alias kept so existing callers that reference `TERMINAL_EMU` still
/// compile. They operate on slot 0, which is the initial/boot terminal.
pub static TERMINAL_EMU: Mutex<TerminalEmulator> = Mutex::new(TerminalEmulator::new_const());

/// Open a new terminal window and bind it to a free pool slot.
/// Returns the pool index so the caller can route input/paint to that slot.
/// A terminal with `line` typed in; `run`: press Enter (VSH
/// request_password_change runs PASSWD, so its hidden prompts start).
pub fn open_terminal_with(line: &str, run: bool) {
    let Some((_id, idx)) = open_terminal(80, 80, 550, 380, 0) else { return };
    let mut term = TERMINAL_POOL[idx].lock();
    term.set_line(String::from(line));
    if run {
        term.on_key('\n');
    }
}

/// A new terminal: a tab of the Terminal window (or a new one of those), or
/// the plain window if its scripts can't be used (terminal_app).
pub fn open_terminal(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    match terminal_app::open() {
        Ok(opened) => opened,
        Err(_) => open_plain_terminal(x, y, w, h, z),
    }
}

/// The plain terminal window: one terminal, drawn here.
pub fn open_plain_terminal(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    let id = crate::gui::desktop::DESKTOP_WM.lock().open_cascaded("terminal", "Terminal", x, y, w, h, z);
    match claim_terminal(id, None) {
        Some(idx) => Some((id, idx)),
        None => pool_full(id, "Terminals"),
    }
}

/// Take a free TERMINAL_POOL slot (never used, or its window has gone) for
/// window `id`. The plain window's lines come with it; `hosted`: shown by
/// terminal_app, in the background until it says otherwise.
fn claim_terminal(id: u32, hosted: Option<(usize, usize)>) -> Option<usize> {
    let live_ids: alloc::vec::Vec<u32> = {
        let wm = crate::gui::desktop::DESKTOP_WM.lock();
        wm.windows.iter().map(|w| w.id).collect()
    };
    for (idx, slot) in TERMINAL_POOL.iter().enumerate() {
        if let Some(mut term) = slot.try_lock() {
            let owned = term.window_id;
            if owned == 0 || !live_ids.contains(&owned) {
                *term = TerminalEmulator::new_const();
                term.window_id = id;
                term.slot = idx;
                term.hosted = hosted;
                term.background = hosted.is_some();
                term.populate_welcome();
                return Some(idx);
            }
        }
    }
    None
}

/// Find the pool index whose `window_id` matches `id`, if any.
/// The last character each key made going down, for its key-up record
/// (Windows' carry it too).
static KEY_CHARS: [core::sync::atomic::AtomicU16; 256] = [const { core::sync::atomic::AtomicU16::new(0) }; 256];

/// A key went down or up while a terminal running a console program has the
/// keyboard: it becomes key events for that console, with the key's VK,
/// scan code, character and the modifiers held, as a Windows keyboard makes
/// them. False if no such terminal has the keyboard.
///
/// `decoded` is the character the key types (none for a dead key, which
/// waits for the next); `before`, a dead key's own character to come
/// first, when the key after it didn't go with it (sys::keyboard_layout).
pub fn console_key(key: pc_keyboard::KeyCode, state: pc_keyboard::KeyState, decoded: Option<char>, before: Option<char>) -> bool {
    // These wait rather than try: a program drawing holds the terminal's lock
    // often, and a key that doesn't get through here is lost.
    let Some(id) = crate::gui::desktop::DESKTOP_WM.lock().focused_id else { return false };
    let Some(idx) = TERMINAL_POOL.iter().position(|slot| {
        let term = slot.lock();
        term.window_id == id && !term.background
    }) else { return false };
    let Some(console) = TERMINAL_POOL[idx].lock().console.clone().filter(|c| c.is_live()) else { return false };
    let Some((vk, scan, ext)) = crate::nt::user::console_key_code(key) else { return true };
    let mods = crate::nt::user::control_key_state(ext);
    let ctrl = mods & 0x0C != 0;
    let alt = mods & 0x03 != 0;
    let ch: u16 = match vk {
        0x0D => 0x0D,
        0x08 => 0x08,
        0x09 => 0x09,
        0x1B => 0x1B,
        0x2E => 0, // Delete makes no character
        // Ctrl with a letter: the control character (Ctrl+C is 3).
        0x41..=0x5A if ctrl && !alt => vk - 0x40,
        // Ctrl+Alt: AltGr's character where the layout has AltGr (below);
        // nothing where it hasn't, as on Windows.
        _ if ctrl && alt && !crate::sys::keyboard_layout::info().altgr => 0,
        // Ctrl+Space, Ctrl+[, ], backslash: NUL, ESC, GS, FS.
        0x20 if ctrl => 0,
        0xDB if ctrl => 0x1B,
        0xDD if ctrl => 0x1D,
        0xDC if ctrl => 0x1C,
        _ => match decoded {
            Some(c) if (c as u32) < 0x10000 && c as u32 != 0x7F => c as u16,
            _ => 0,
        },
    };
    let mut records = alloc::vec::Vec::new();
    // The dead key's character, as a press and release of the key, first.
    if let Some(b) = before.filter(|&b| (b as u32) < 0x10000) {
        records.push(crate::nt::console::key_record_scan(true, vk, scan, b as u16, mods));
        records.push(crate::nt::console::key_record_scan(false, vk, scan, b as u16, mods));
    }
    let mut push = |down: bool| {
        let c = if down {
            KEY_CHARS[vk as usize & 0xFF].store(ch, core::sync::atomic::Ordering::Relaxed);
            ch
        } else {
            KEY_CHARS[vk as usize & 0xFF].load(core::sync::atomic::Ordering::Relaxed)
        };
        records.push(crate::nt::console::key_record_scan(down, vk, scan, c, mods));
    };
    match state {
        pc_keyboard::KeyState::Down => push(true),
        pc_keyboard::KeyState::Up => push(false),
        pc_keyboard::KeyState::SingleShot => {
            push(true);
            push(false);
        }
    }
    // Typing brings the program's latest output back into view and ends a
    // selection; a modifier alone (Shift, Ctrl, Alt, Windows, Caps Lock)
    // does neither, so Ctrl+Shift+C still has the selection to copy.
    if state != pc_keyboard::KeyState::Up && !matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5) {
        let mut term = TERMINAL_POOL[idx].lock();
        term.console_view = None;
        term.clear_selection();
    }
    console.typed(&records);
    true
}

/// The focused window is a terminal running a console program (which then
/// takes the keyboard, console_key).
pub fn console_has_keyboard() -> bool {
    let Some(id) = crate::gui::desktop::DESKTOP_WM.lock().focused_id else { return false };
    TERMINAL_POOL.iter().any(|slot| {
        let term = slot.lock();
        term.window_id == id && !term.background && term.live_console().is_some()
    })
}

/// The terminal of window `id` that has its keyboard.
pub fn terminal_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in TERMINAL_POOL.iter().enumerate() {
        if let Some(term) = slot.try_lock() {
            if term.window_id == id && !term.background {
                return Some(idx);
            }
        }
    }
    None
}

// =====================================================================
// -----| App Launcher |-----
// =====================================================================

pub struct AppEntry {
    pub name:        &'static str,
    pub description: &'static str,
    /// The app whose icon it has (gui::shortcuts::draw_app).
    pub icon:        &'static str,
}

/// Path data (gfx::vecicon) drawn as lines, `size` pixels square.
fn draw_vector(path: &str, x: i32, y: i32, size: i32, c: Color) {
    let Ok(icon) = crate::gfx::vecicon::Icon::parse(path) else { return };
    let rgba = icon.mask(size, 461).iter().flat_map(|&a| [c.r, c.g, c.b, a]).collect();
    crate::gui::thumbs::draw(&crate::gui::thumbs::Thumb { rgba, w: size, h: size }, x, y, size);
}

/// Whether an app's name holds what's typed in the search box, in any case
/// (an empty search shows every app).
fn app_matches(name: &str, search: &str) -> bool {
    search.is_empty() || name.to_ascii_uppercase().contains(&search.to_ascii_uppercase())
}

const APP_ENTRIES: &[AppEntry] = &[
    AppEntry { name: "File Manager",  description: "Browse and manage files",     icon: "files" },
    AppEntry { name: "Terminal",      description: "Command line shell",           icon: "terminal" },
    AppEntry { name: "Policy Toggle", description: "Switch Security/Performance",  icon: "settings" },
    AppEntry { name: "Profile",       description: "Performance profiler",         icon: "taskmgr" },
    AppEntry { name: "Packages",      description: "Package manager",              icon: "installer" },
    AppEntry { name: "Clipboard",     description: "Clipboard History Viewer",     icon: "clipboard" },
    AppEntry { name: "Mesh Manager",  description: "VEIL-MESH Cluster Management", icon: "mesh" },
];

#[derive(PartialEq, Clone, Copy)]
pub enum QuickSettingOverlay {
    None,
    Volume,
    Brightness,
    Network,
}

pub struct AppLauncher {
    pub window_id: u32,
    pub search:    String,
    pub hovered:   Option<usize>,
    pub overlay:   QuickSettingOverlay,
}

impl AppLauncher {
    pub const fn new() -> Self {
        Self { window_id: 0, search: String::new(), hovered: None, overlay: QuickSettingOverlay::None }
    }

    pub fn paint(&self) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let r = Renderer::new(0);
        let t = ACTIVE_THEME.lock();
        let p = t.palette;
        drop(t);

        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);

        r.fill_rect(Rect::new(cx, cy, cw, ch), p.background);

        // Quick Settings at bottom
        let qs_y = cy + ch as i32 - 44;
        r.fill_rect(Rect::new(cx, qs_y, cw, 44), p.surface);
        r.stroke_rect(Rect::new(cx, qs_y, cw, 44), p.border);
        let qs_buttons = [
            ("Power", p.danger, "M12 3v9M7 6.6a8 8 0 1 0 10 0"),
            ("Volume", p.text_primary, "M4 9.5v5h3.5L12 19V5L7.5 9.5zM15.5 9a4 4 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11"),
            ("Brightness", p.text_primary, "M12 8a4 4 0 1 0 .01 0zM12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M18.7 5.3l-1.4 1.4M6.7 17.3l-1.4 1.4"),
            ("Network", p.text_primary, "M5 4h14v10h-3v3H8v-3H5zM12 17v4M9 7v3M12 7v3M15 7v3"),
            ("Lock", p.text_primary, "M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3"),
            ("Sign out", p.text_primary, "M14 4H5v16h9M10 12h11M17.5 8.5L21 12l-3.5 3.5"),
        ];
        let qs_btn_w = cw / qs_buttons.len() as u32;
        for (i, (lbl, col, icon)) in qs_buttons.iter().enumerate() {
            let bx = cx + (i as u32 * qs_btn_w) as i32;
            draw_vector(icon, bx + (qs_btn_w as i32 - 20) / 2, qs_y + 4, 20, *col);
            r.draw_text(lbl, bx + (qs_btn_w as i32 - r.text_width(lbl)) / 2, qs_y + 28, p.text_primary);
        }

        // Search box
        r.fill_rect(Rect::new(cx + 16, cy + 12, 280, 30), p.surface);
        r.stroke_rect(Rect::new(cx + 16, cy + 12, 280, 30), p.accent);
        r.draw_text(&alloc::format!("Search: {}", self.search), cx + 24, cy + 20, p.text_secondary);

        // App grid (2 columns)
        let icon_size: u32 = 48;
        let cols = 2u32;
        let cell_w = 140;
        let cell_h: u32 = 80;

        let filter_str = self.search.as_str();
        let filtered: Vec<&AppEntry> = APP_ENTRIES.iter()
            .filter(|a| app_matches(a.name, filter_str))
            .collect();

        // Only the rows that fit above Quick Settings (a tiled launcher is
        // shorter than the grid); the last cell then says what's left out.
        let slots = Self::grid_slots(cy, qs_y);
        let shown = if filtered.len() > slots { slots - 1 } else { filtered.len() };
        if filtered.len() > shown {
            let i = shown as u32;
            let ax = cx + 16 + ((i % cols) * cell_w) as i32;
            let ay = cy + 56 + ((i / cols) * cell_h) as i32;
            let more = alloc::format!("+{} more:", filtered.len() - shown);
            r.draw_text(&more, ax + 8, ay + 20, p.text_secondary);
            r.draw_text("type to search", ax + 8, ay + 40, p.text_secondary);
        }
        for (i, app) in filtered.iter().enumerate().take(shown) {
            let col  = (i as u32) % cols;
            let row  = (i as u32) / cols;
            let ax   = cx + 16 + (col * cell_w) as i32;
            let ay   = cy + 56 + (row * cell_h) as i32;

            r.fill_rect(Rect::new(ax, ay, cell_w - 8, cell_h - 8), p.surface);
            r.stroke_rect(Rect::new(ax, ay, cell_w - 8, cell_h - 8), p.border);

            crate::gui::shortcuts::draw_app(&r, app.icon, ax + (cell_w as i32 - 8 - 32) / 2, ay + 8, 32, p);
            r.draw_text(app.name, ax + (cell_w as i32 - 8 - r.text_width(app.name)) / 2, ay + icon_size as i32 - 4, p.text_primary);
        }

        // Right side: Frequent files or Overlay
        let rx = cx + 320;
        let ry = cy + 12;

        match self.overlay {
            QuickSettingOverlay::None => {
                r.draw_text("Frequent files", rx, ry, p.accent);
                r.fill_rect(Rect::new(rx, ry + 20, cw.saturating_sub(336), 2), p.border);

                let freq = FREQUENT_FILES.lock();
                for (i, (path, count)) in freq.files.iter().enumerate() {
                    let fy = ry + 30 + (i as i32 * 24);
                    let mut label = path.clone();
                    if label.chars().count() > 24 { label = label.chars().take(21).collect(); label.push_str("..."); }
                    r.draw_text(&alloc::format!("{} ({})", label, count), rx, fy, p.text_primary);
                }
            }
            QuickSettingOverlay::Volume => {
                r.draw_text("Volume", rx, ry, p.accent);
                let vol = crate::drivers::audio::get_volume() as u32;
                let slider_w = cw.saturating_sub(352);
                r.fill_rect(Rect::new(rx, ry + 30, slider_w, 20), p.surface);
                r.fill_rect(Rect::new(rx, ry + 30, (vol * slider_w) / 100, 20), p.accent);
                r.draw_text(&alloc::format!("{}%", vol), rx, ry + 54, p.text_primary);
            }
            QuickSettingOverlay::Brightness => {
                r.draw_text("Brightness", rx, ry, p.warning);
                let bri = crate::gui::desktop::BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed) as u32;
                let slider_w = cw.saturating_sub(352);
                r.fill_rect(Rect::new(rx, ry + 30, slider_w, 20), p.surface);
                r.fill_rect(Rect::new(rx, ry + 30, (bri * slider_w) / 100, 20), p.warning);
                r.draw_text(&alloc::format!("{}%", bri), rx, ry + 54, p.text_primary);
            }
            QuickSettingOverlay::Network => {
                // What's really there: the wired connection and its
                // adapters (the list used to be made-up Wi-Fi names).
                r.draw_text("Network", rx, ry, p.success);
                r.fill_rect(Rect::new(rx, ry + 20, cw.saturating_sub(336), 2), p.border);
                let mut lines: alloc::vec::Vec<(String, crate::gfx::graphics::Color)> = alloc::vec::Vec::new();
                if crate::net::network::is_ready() {
                    let cfg = crate::net::network::NETWORK_CONFIG.lock();
                    lines.push((String::from("Wired: connected"), p.success));
                    lines.push((alloc::format!("Address {}/{}", cfg.ip.address(), cfg.ip.prefix_len()), p.text_primary));
                    if let Some(gw) = cfg.gateway {
                        lines.push((alloc::format!("Gateway {}", gw), p.text_secondary));
                    }
                    drop(cfg);
                } else {
                    lines.push((String::from("Wired: not connected"), p.danger));
                }
                lines.push((String::from("Wi-Fi: no adapter"), p.text_secondary));
                for (i, (text, colour)) in lines.iter().enumerate().take(8) {
                    let mut t = text.clone();
                    if t.chars().count() > 40 { t = t.chars().take(37).collect(); t.push_str("..."); }
                    r.draw_text(&t, rx, ry + 30 + (i as i32 * 22), *colour);
                }
            }
        }
    }

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);
        drop(wm);

        // Check Quick Settings
        let qs_y = cy + ch as i32 - 44;
        if y >= qs_y && y < qs_y + 44 {
            let qs_btn_w = cw / 6;
            let idx = (x - cx) / qs_btn_w as i32;
            match idx {
                0 => {
                    if crate::gui::desktop::confirm_twice("Shut down", "Click Power again to shut down") {
                        crate::gui::session_end::request(crate::gui::session_end::Action::Shutdown);
                    }
                }
                1 => { 
                    if self.overlay == QuickSettingOverlay::Volume { self.overlay = QuickSettingOverlay::None; }
                    else { self.overlay = QuickSettingOverlay::Volume; }
                }
                2 => {
                    if self.overlay == QuickSettingOverlay::Brightness { self.overlay = QuickSettingOverlay::None; }
                    else { self.overlay = QuickSettingOverlay::Brightness; }
                }
                3 => {
                    if self.overlay == QuickSettingOverlay::Network { self.overlay = QuickSettingOverlay::None; }
                    else { self.overlay = QuickSettingOverlay::Network; }
                }
                4 => {
                    crate::gui::desktop::lock_desktop();
                }
                5 => {
                    if crate::gui::desktop::confirm_twice("Sign out", "Click Sign out again to sign out") {
                        crate::gui::session_end::request(crate::gui::session_end::Action::SignOut);
                    }
                }
                _ => {}
            }
            return;
        }

        // Check Overlay interactions
        let rx = cx + 320;
        let ry = cy + 12;
        let slider_w = cw.saturating_sub(352);

        match self.overlay {
            QuickSettingOverlay::None => {
                // Check frequent files
                if x >= rx && y >= ry + 30 && y < qs_y {
                    let idx = (y - (ry + 30)) / 24;
                    let freq = FREQUENT_FILES.lock();
                    if idx >= 0 && (idx as usize) < freq.files.len() {
                        let path = freq.files[idx as usize].0.clone();
                        drop(freq);
                        let name = path.split('/').last().unwrap_or("FILE");
                        open_file_absolute(&path, name);
                        return;
                    }
                }
            }
            QuickSettingOverlay::Volume => {
                if x >= rx && x <= rx + slider_w as i32 && y >= ry + 30 && y <= ry + 50 {
                    let mut pct = ((x - rx) * 100) / slider_w as i32;
                    if pct < 0 { pct = 0; }
                    if pct > 100 { pct = 100; }
                    crate::drivers::audio::set_volume(pct as u8);
                    return;
                }
            }
            QuickSettingOverlay::Brightness => {
                if x >= rx && x <= rx + slider_w as i32 && y >= ry + 30 && y <= ry + 50 {
                    let mut pct = ((x - rx) * 100) / slider_w as i32;
                    if pct < 0 { pct = 0; }
                    if pct > 100 { pct = 100; }
                    crate::gui::desktop::BRIGHTNESS.store(pct, core::sync::atomic::Ordering::Relaxed);
                    return;
                }
            }
            // The network panel only shows the connection as it is. (Its rows
            // used to answer a click with "Connected to network", left from
            // when they were a made-up Wi-Fi list.)
            QuickSettingOverlay::Network => {}
        }

        // Check App grid
        let ax_start = cx + 16;
        let ay_start = cy + 56;
        let cell_w = 140i32;
        let cell_h = 80i32;
        let cols = 2i32;

        if x >= ax_start && x < ax_start + cols * cell_w && y >= ay_start && y < qs_y {
            let col = (x - ax_start) / cell_w;
            let row = (y - ay_start) / cell_h;
            let idx = (row * cols + col) as usize;
            
            let filter_str = self.search.as_str();
            let filtered: Vec<&AppEntry> = APP_ENTRIES.iter()
                .filter(|a| app_matches(a.name, filter_str))
                .collect();
                
            let slots = Self::grid_slots(cy, qs_y);
            let shown = if filtered.len() > slots { slots - 1 } else { filtered.len() };
            if idx < shown {
                match filtered[idx].name {
                    "File Manager" => {
                        open_file_manager(100, 60, 520, 400, 0);
                    }
                    "Terminal" => {
                        open_terminal(80, 80, 550, 380, 0);
                    }
                    "Policy Toggle" => toggle_policy_mode(),
                    "Profile" => {
                        let mut prof = crate::sys::debugger::PROFILER.lock();
                        prof.enabled = !prof.enabled;
                        let state = prof.enabled;
                        drop(prof);
                        notify(NotifCategory::Info, "Profiler", if state { "Started" } else { "Stopped" });
                    }
                    "Packages" => {
                        match crate::native::package::list() {
                            Ok(l) => {
                                let n = l.iter().filter(|r| r.installed).count();
                                notify(NotifCategory::Info, "Packages", &alloc::format!("{} app(s) installed for you", n));
                            }
                            Err(e) => {
                                notify(NotifCategory::Info, "Packages", &e);
                            }
                        }
                    }
                    "Clipboard" => {
                        open_clipboard_viewer(200, 150, 400, 500, 0);
                    }
                    "Mesh Manager" => {
                        open_mesh_manager(150, 100, 600, 450, 0);
                    }
                    _ => {}
                }
            }
        }
    }

    /// How many app cells fit between the search box and Quick Settings
    /// (2 columns of 80-pixel rows; at least one row).
    fn grid_slots(cy: i32, qs_y: i32) -> usize {
        let rows = ((qs_y - (cy + 56) + 8) / 80).max(1);
        rows as usize * 2
    }

    pub fn handle_key(&mut self, ch: char) {
        match ch {
            '\x08' => { self.search.pop(); }
            c if !c.is_control() => { self.search.push(c); }
            _ => {}
        }
    }
}

pub static APP_LAUNCHER: Mutex<AppLauncher> = Mutex::new(AppLauncher::new());

// =====================================================================
// -----| App Launcher Pool |-----
// =====================================================================

pub const MAX_LAUNCHERS: usize = 4;

pub static APP_LAUNCHER_POOL: [Mutex<AppLauncher>; MAX_LAUNCHERS] = [
    Mutex::new(AppLauncher::new()),
    Mutex::new(AppLauncher::new()),
    Mutex::new(AppLauncher::new()),
    Mutex::new(AppLauncher::new()),
];

/// An open launcher's (window id, pool slot), if there is one.
pub fn live_launcher() -> Option<(u32, usize)> {
    let live: Vec<u32> = DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect();
    APP_LAUNCHER_POOL.iter().enumerate().find_map(|(idx, slot)| {
        let l = slot.lock();
        (l.window_id != 0 && live.contains(&l.window_id)).then_some((l.window_id, idx))
    })
}

pub fn open_app_launcher(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    let id = DESKTOP_WM.lock().open("App Launcher", x, y, w, h, z);
    let live_ids: alloc::vec::Vec<u32> = {
        let wm = DESKTOP_WM.lock();
        wm.windows.iter().map(|win| win.id).collect()
    };
    for (idx, slot) in APP_LAUNCHER_POOL.iter().enumerate() {
        if let Some(mut launcher) = slot.try_lock() {
            if launcher.window_id == 0 || !live_ids.contains(&launcher.window_id) {
                *launcher = AppLauncher::new();
                launcher.window_id = id;
                return Some((id, idx));
            }
        }
    }
    pool_full(id, "Launchers")
}

pub fn launcher_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in APP_LAUNCHER_POOL.iter().enumerate() {
        if let Some(launcher) = slot.try_lock() {
            if launcher.window_id == id { return Some(idx); }
        }
    }
    None
}

// =====================================================================
// -----| Clipboard Viewer |-----
// =====================================================================

pub struct ClipboardViewerApp {
    pub window_id: u32,
    pub scroll_y: usize,
    thumb_grab: Option<i32>,
}

/// Scrolling is by this much; the heading and cards are taller.
const CLIP_ROW_H: i32 = 20;
const CLIP_HEADING_H: i32 = 28;
const CLIP_CARD_H: i32 = 40;

impl Scrollable for ClipboardViewerApp {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let h = win.h.saturating_sub(38);
        ScrollArea { right: win.x + win.w as i32 - 1, y: win.y + 36, h, rows: ((h as i32 / CLIP_ROW_H) as usize).max(1) }
    }
    /// With the clipboard busy this answers as if empty, and `scroll_rows`
    /// leaves the view alone.
    fn total(&self) -> usize {
        let Some(clip) = crate::gui::clipboard::CLIPBOARD.try_lock() else { return 0 };
        let cards = clip.history.iter().filter(|e| !e.consumed).count() as i32;
        ((CLIP_HEADING_H + cards * CLIP_CARD_H + CLIP_ROW_H - 1) / CLIP_ROW_H) as usize
    }
    fn raw_top(&self) -> usize { self.scroll_y }
    fn set_top(&mut self, top: usize, _max: usize) { self.scroll_y = top; }
    fn grab(&self) -> Option<i32> { self.thumb_grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.thumb_grab = grab; }
}

impl ClipboardViewerApp {
    pub const fn new() -> Self {
        Self { window_id: 0, scroll_y: 0, thumb_grab: None }
    }

    pub fn paint(&self) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let r = Renderer::new(0);
        let t = ACTIVE_THEME.lock();
        let p = t.palette;
        drop(t);

        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);

        r.fill_rect(Rect::new(cx, cy, cw, ch), p.background);

        // Before taking the clipboard: these ask it too.
        let area = self.area(win.rect);
        let top = self.top(area.rows);
        let bar_room = if self.thumb(area).is_some() { BAR_W as u32 } else { 0 };
        self.draw_bar(&r, area, p.surface, p.border, p.accent);

        let clip = crate::gui::clipboard::CLIPBOARD.lock();
        let mut y = cy + 4 - (top as i32 * CLIP_ROW_H);

        r.draw_text("Clipboard history", cx + 8, y, p.text_secondary);
        y += 24;

        if clip.history.is_empty() {
            r.draw_text("No items in clipboard.", cx + 8, y, p.text_primary);
            return;
        }

        for entry in &clip.history {
            if entry.consumed { continue; }
            if y > cy + ch as i32 { break; }
            if y + 40 > cy {
                r.fill_rect(Rect::new(cx + 4, y, cw - 8 - bar_room, 36), p.surface);
                r.stroke_rect(Rect::new(cx + 4, y, cw - 8 - bar_room, 36), p.border);
                
                let chan_color = match entry.channel {
                    crate::gui::clipboard::ClipboardChannel::Public => p.text_primary,
                    crate::gui::clipboard::ClipboardChannel::Private => p.accent,
                    crate::gui::clipboard::ClipboardChannel::Sensitive => Color { r: 255, g: 100, b: 100 },
                    crate::gui::clipboard::ClipboardChannel::AppRestricted => Color { r: 200, g: 100, b: 255 },
                };
                
                r.draw_text(entry.channel.as_str(), cx + 8, y + 4, chan_color);
                
                let preview = entry.data.preview(30);
                r.draw_text(&preview, cx + 8, y + 20, p.text_primary);
            }
            y += 40;
        }
    }
}

pub const MAX_CLIPBOARD_VIEWERS: usize = 2;
pub static CLIPBOARD_VIEWER_POOL: [Mutex<ClipboardViewerApp>; MAX_CLIPBOARD_VIEWERS] = [
    Mutex::new(ClipboardViewerApp::new()),
    Mutex::new(ClipboardViewerApp::new()),
];

pub fn open_clipboard_viewer(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    let id = DESKTOP_WM.lock().open_cascaded("clipboard", "Clipboard", x, y, w, h, z);
    let live_ids: alloc::vec::Vec<u32> = {
        let wm = DESKTOP_WM.lock();
        wm.windows.iter().map(|win| win.id).collect()
    };
    for (idx, slot) in CLIPBOARD_VIEWER_POOL.iter().enumerate() {
        if let Some(mut app) = slot.try_lock() {
            if app.window_id == 0 || !live_ids.contains(&app.window_id) {
                *app = ClipboardViewerApp::new();
                app.window_id = id;
                return Some((id, idx));
            }
        }
    }
    pool_full(id, "Clipboard viewers")
}

pub fn clipboard_viewer_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in CLIPBOARD_VIEWER_POOL.iter().enumerate() {
        if let Some(app) = slot.try_lock() {
            if app.window_id == id { return Some(idx); }
        }
    }
    None
}

// =====================================================================
// -----| Mesh Manager |-----
// =====================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MeshButton {
    Scan,
    Pair,
    Disconnect,
    /// The selected node's role.
    Role(crate::net::distributed::NodeType),
    /// This PC's MESH SHARE and MESH GAIN, a step at a time.
    Share,
    Gain,
    /// MESH SLEEP, a step at a time.
    Sleep,
}

impl MeshButton {
    fn label(self) -> alloc::string::String {
        use crate::sched::scheduler::OffloadPolicy;
        match self {
            Self::Scan => "Scan".into(),
            Self::Pair => "Pair".into(),
            Self::Disconnect => "Disconnect".into(),
            Self::Role(r) => alloc::format!("Set {:?}", r),
            Self::Share => match crate::net::mesh_kernel::policy() {
                OffloadPolicy::Ask => "Share: ask".into(),
                OffloadPolicy::Always => "Share: all".into(),
                OffloadPolicy::Disabled => "Share: off".into(),
            },
            Self::Gain => match crate::net::mesh_config::gain() {
                0 => "Gain: any".into(),
                g => alloc::format!("Gain: {}%", g),
            },
            Self::Sleep => match crate::net::mesh_config::sleep_after() {
                0 => "Sleep: never".into(),
                m => alloc::format!("Sleep: {} min", m),
            },
        }
    }
}

pub struct MeshManagerState {
    pub window_id: u32,
    /// The node the buttons act on; None is this PC.
    pub selected_node: Option<crate::net::distributed::NodeId>,
}

impl MeshManagerState {
    pub const fn new() -> Self {
        Self { window_id: 0, selected_node: None }
    }

    /// The sidebar's buttons, for painting and for clicks.
    fn buttons(cx: i32, cy: i32) -> [(Rect, MeshButton); 11] {
        use crate::net::distributed::NodeType;
        let all = [
            MeshButton::Scan,
            MeshButton::Pair,
            MeshButton::Disconnect,
            MeshButton::Role(NodeType::Compute),
            MeshButton::Role(NodeType::Storage),
            MeshButton::Role(NodeType::Delegate),
            MeshButton::Role(NodeType::Tenant),
            MeshButton::Role(NodeType::Controller),
            MeshButton::Share,
            MeshButton::Gain,
            MeshButton::Sleep,
        ];
        let mut i = 0;
        all.map(|b| {
            i += 1;
            // (The three settings beside the nodes, so a tiled window's height
            // is enough.)
            if i > 8 {
                (Rect::new(cx + 380, cy + 36 + (i - 9) * 34, 110, 24), b)
            } else {
                (Rect::new(cx + 5, cy + 10 + (i - 1) * 34, 110, 24), b)
            }
        })
    }

    pub fn press(&mut self, b: MeshButton) {
        use crate::net::distributed::NODE_MESH;
        use crate::sched::scheduler::OffloadPolicy;
        if matches!(b, MeshButton::Role(_) | MeshButton::Share | MeshButton::Gain | MeshButton::Sleep) {
            if let Err(e) = crate::net::mesh_pair::may_manage() {
                notify(NotifCategory::Warning, "Mesh", &alloc::format!("Can't change that: {}.", e));
                return;
            }
        }
        match b {
            MeshButton::Scan => {
                let mesh = NODE_MESH.lock();
                let count = mesh.peer_count();
                mesh.search_cluster();
                drop(mesh);
                notify(NotifCategory::Info, "Mesh", &alloc::format!("Scanning... {} peers known", count));
            }
            MeshButton::Pair => {
                // Pair with the selected node (net/mesh_pair.rs): both machines
                // then show a code (gui/pair_dialog.rs).
                let node = self.selected_node.and_then(|id| NODE_MESH.lock().peers.get(&id).map(|n| (n.ip, n.identity.map(|k| k.dh))));
                match node {
                    None => { notify(NotifCategory::Warning, "Mesh", "Select a node to pair with."); }
                    Some((ip, key)) => {
                        if let Err(e) = crate::net::mesh_pair::start(ip, key) {
                            notify(NotifCategory::Warning, "Mesh", &alloc::format!("Can't pair: {}.", e));
                        }
                    }
                }
            }
            MeshButton::Disconnect => match self.selected_node {
                Some(target) => {
                    NODE_MESH.lock().send_cluster_disconnect(&target);
                    notify(NotifCategory::Info, "Mesh", "Disconnect sent.");
                }
                None => { notify(NotifCategory::Warning, "Mesh", "Select another node first."); }
            },
            // The rules (who may change what, and that a Controller is
            // always left) are change_role's.
            MeshButton::Role(role) => {
                let r = NODE_MESH.lock().change_role(self.selected_node, role);
                match r {
                    Ok(m) => notify(NotifCategory::Info, "Mesh", &m),
                    Err(e) => notify(NotifCategory::Warning, "Mesh", &e),
                };
            }
            MeshButton::Share => {
                let next = match crate::net::mesh_kernel::policy() {
                    OffloadPolicy::Ask => OffloadPolicy::Always,
                    OffloadPolicy::Always => OffloadPolicy::Disabled,
                    OffloadPolicy::Disabled => OffloadPolicy::Ask,
                };
                notify(NotifCategory::Info, "Mesh", crate::task::terminal::set_mesh_share(next));
            }
            MeshButton::Gain => {
                let next = match crate::net::mesh_config::gain() {
                    0..=9 => 10,
                    10..=19 => 20,
                    20..=29 => 30,
                    30..=49 => 50,
                    50..=99 => 100,
                    _ => 0,
                };
                notify(NotifCategory::Info, "Mesh", &crate::task::terminal::set_mesh_gain(next));
            }
            MeshButton::Sleep => {
                let next = match crate::net::mesh_config::sleep_after() {
                    0 => 5,
                    1..=14 => 15,
                    15..=29 => 30,
                    30..=59 => 60,
                    _ => 0,
                };
                notify(NotifCategory::Info, "Mesh", &crate::task::terminal::set_mesh_sleep(next));
            }
        }
    }

    pub fn paint(&self) {
        let wm  = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) {
            Some(w) => w, None => return,
        };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;

        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        let cw = win.rect.w.saturating_sub(2);
        let ch = win.rect.h.saturating_sub(38);

        r.fill_rect(Rect::new(cx, cy, cw, ch), p.background);

        // Sidebar with buttons
        let sb_w = 120i32;
        r.fill_rect(Rect::new(cx, cy, sb_w as u32, ch), p.surface);
        r.stroke_rect(Rect::new(cx, cy, sb_w as u32, ch), p.border);

        // Buttons. Those that can't act on the selected node are dimmed.
        let (mine, controller, target) = {
            let mesh = crate::net::distributed::NODE_MESH.lock();
            let target = match self.selected_node {
                None => alloc::string::String::from("This PC"),
                Some(id) => mesh.peers.get(&id).map(|p| p.hostname.clone()).unwrap_or_else(|| alloc::string::String::from("(gone)")),
            };
            (self.selected_node.is_none(), mesh.local_type == crate::net::distributed::NodeType::Controller, target)
        };
        for (rect, b) in Self::buttons(cx, cy) {
            let on = match b {
                MeshButton::Role(_) => mine || controller,
                MeshButton::Pair | MeshButton::Disconnect => !mine,
                _ => true,
            };
            let label = b.label();
            r.fill_rect(rect, if on { p.accent } else { p.background });
            r.draw_text(&label, rect.x + (rect.w as i32 - r.text_width(&label)) / 2, rect.y + 8, if on { p.text_primary } else { p.text_secondary });
        }
        r.draw_text("Acting on:", cx + 10, cy + 286, p.text_secondary);
        r.draw_text(&target, cx + 10, cy + 302, p.text_primary);

        // Main content area - Node Visualization
        let mc_x = cx + sb_w;
        let mc_y = cy;

        r.draw_text("VEIL-MESH network", mc_x + 10, mc_y + 10, p.text_primary);

        let mesh = crate::net::distributed::NODE_MESH.lock();
        
        // Draw Local Node
        let l_id = mesh.local_id.to_hex();
        let lr = Rect::new(mc_x + 10, mc_y + 36, 240, 50);
        r.fill_rect(lr, if self.selected_node.is_none() { p.selection } else { p.surface });
        r.stroke_rect(lr, p.border);
        r.draw_text(&alloc::format!("This PC: {:?}", mesh.local_type), lr.x + 5, lr.y + 5, p.text_primary);
        r.draw_text(&mesh.hostname, lr.x + 5, lr.y + 20, p.text_secondary);
        r.draw_text(&l_id, lr.x + 5, lr.y + 35, p.text_secondary);

        // Draw Peers
        let mut py = mc_y + 100;
        for (id, peer) in mesh.peers.iter() {
            let pr = Rect::new(mc_x + 10, py, 240, 50);
            
            // Highlight selected
            if Some(*id) == self.selected_node {
                r.fill_rect(pr, p.selection);
            } else {
                r.fill_rect(pr, p.surface);
            }
            r.stroke_rect(pr, p.border);

            r.draw_text(&alloc::format!("{:?}", peer.node_type), pr.x + 5, pr.y + 5, p.text_primary);
            let (trust, tc) = if peer.paired { ("paired", p.success) } else { ("not paired", p.warning) };
            r.draw_text(trust, pr.x + pr.w as i32 - r.text_width(trust) - 5, pr.y + 5, tc);
            r.draw_text(&peer.hostname, pr.x + 5, pr.y + 20, p.text_primary);
            r.draw_text(&id.to_hex(), pr.x + 5, pr.y + 35, p.text_secondary);
            
            py += 60;
        }
        drop(mesh);

        // Paired PCs asleep: a click wakes one.
        for s in crate::net::mesh_sleep::sleepers() {
            let pr = Rect::new(mc_x + 10, py, 240, 50);
            r.fill_rect(pr, p.background);
            r.stroke_rect(pr, p.border);
            r.draw_text(&s.name, pr.x + 5, pr.y + 5, p.text_secondary);
            let state = crate::net::mesh_sleep::state_of(&s);
            r.draw_text(state, pr.x + pr.w as i32 - r.text_width(state) - 5, pr.y + 5, p.text_secondary);
            r.draw_text("Click to wake it", pr.x + 5, pr.y + 20, p.text_secondary);
            py += 60;
        }
    }

    pub fn handle_click(&mut self, mx: i32, my: i32) {
        let wm = DESKTOP_WM.lock();
        let win = match wm.windows.iter().find(|w| w.id == self.window_id) { Some(w) => w, None => return };
        let cx = win.rect.x + 1;
        let cy = win.rect.y + 36;
        drop(wm);

        if let Some((_, b)) = Self::buttons(cx, cy).into_iter().find(|(r, _)| r.contains(mx, my)) {
            self.press(b);
            return;
        }

        // Selection logic
        let sb_w = 120;
        let mc_x = cx + sb_w;
        let mc_y = cy;
        
        if Rect::new(mc_x + 10, mc_y + 36, 240, 50).contains(mx, my) {
            self.selected_node = None;
            return;
        }
        let mesh = crate::net::distributed::NODE_MESH.lock();
        let mut py = mc_y + 100;
        for (id, _) in mesh.peers.iter() {
            let pr = Rect::new(mc_x + 10, py, 240, 50);
            if pr.contains(mx, my) {
                self.selected_node = Some(*id);
                return;
            }
            py += 60;
        }
        drop(mesh);
        for s in crate::net::mesh_sleep::sleepers() {
            if Rect::new(mc_x + 10, py, 240, 50).contains(mx, my) {
                crate::net::mesh_sleep::wake(s.id);
                return;
            }
            py += 60;
        }
    }
}

pub const MAX_MESH_MANAGERS: usize = 2;
pub static MESH_MANAGER_POOL: [Mutex<MeshManagerState>; MAX_MESH_MANAGERS] = [
    Mutex::new(MeshManagerState::new()),
    Mutex::new(MeshManagerState::new()),
];

pub fn open_mesh_manager(x: i32, y: i32, w: u32, h: u32, z: u32) -> Option<(u32, usize)> {
    // The map (mesh_manager.rs); this plain window when it can't be made.
    if let Some(id) = crate::userland::mesh_manager::open() {
        return Some((id, usize::MAX));
    }
    let id = DESKTOP_WM.lock().open_cascaded("mesh", "Mesh Manager", x, y, w, h, z);
    let live_ids: alloc::vec::Vec<u32> = {
        let wm = DESKTOP_WM.lock();
        wm.windows.iter().map(|win| win.id).collect()
    };
    for (idx, slot) in MESH_MANAGER_POOL.iter().enumerate() {
        if let Some(mut app) = slot.try_lock() {
            if app.window_id == 0 || !live_ids.contains(&app.window_id) {
                *app = MeshManagerState::new();
                app.window_id = id;
                return Some((id, idx));
            }
        }
    }
    pool_full(id, "Mesh managers")
}

pub fn mesh_manager_slot_for_window(id: u32) -> Option<usize> {
    for (idx, slot) in MESH_MANAGER_POOL.iter().enumerate() {
        if let Some(app) = slot.try_lock() {
            if app.window_id == id { return Some(idx); }
        }
    }
    None
}

/// Initialise all native applications and open the launcher.
pub fn init() {
    // NOTE: /config.vsh is NOT loaded here because apps::init() runs before
    // the AHCI disk is probed and the VFS has no mounts yet.
    // The config is loaded lazily on the first Desktop phase tick in
    // gui_refresh_task() (main.rs) once the filesystem is confirmed live.
    println!("[APPS] Native applications initialised.");
}

/// Load and execute /config.vsh, then fire the 'start' event.
/// Called exactly once from gui_refresh_task() after the VFS is mounted.
pub fn load_config_vsh() {
    if crate::sys::recovery::safe_mode() {
        return crate::sys::recovery::start_safe_shell();
    }
    let config_bytes = crate::fs::vfs::VFS.read_file("/config.vsh");
    match config_bytes {
        Ok(bytes) => {
            match core::str::from_utf8(&bytes) {
                Ok(script) => {
                    // What it sets is the system's look (gui::personal).
                    crate::gui::personal::config_starting();
                    let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
                    let errs = eng.execute_named("/config.vsh", script);
                    for e in &errs {
                        crate::serial_println!("[VSCRIPT] {}", e);
                    }
                    // Its own `start` only: a user's script (loaded at sign-in,
                    // which can come first) has had its `start` already.
                    let errs2 = eng.trigger_source("/config.vsh", "start");
                    for e in &errs2 {
                        crate::serial_println!("[VSCRIPT] start: {}", e);
                    }
                    drop(eng);
                    crate::gui::personal::config_done();
                    // The shell it chose is the system's (sign-out returns to it).
                    crate::vsh::shell::mark_system_shell();
                    crate::serial_println!("[VSCRIPT] /config.vsh loaded and 'start' event fired.");
                    crate::println!("[VSCRIPT] Desktop configured from /config.vsh");
                }
                Err(e) => crate::serial_println!("[VSCRIPT] /config.vsh is not valid UTF-8: {}", e),
            }
        }
        Err(_) => {
            crate::serial_println!("[VSCRIPT] /config.vsh not found — using defaults.");
        }
    }
}

/// A console attribute's foreground and background, in the colours Windows'
/// terminal shows (its Campbell scheme). COMMON_LVB_REVERSE_VIDEO swaps them.
fn console_colours(attr: u16) -> (Color, Color) {
    const P: [(u8, u8, u8); 16] = [
        (12, 12, 12), (0, 55, 218), (19, 161, 14), (58, 150, 221), (197, 15, 31), (136, 23, 152), (193, 156, 0), (204, 204, 204),
        (118, 118, 118), (59, 120, 255), (22, 198, 12), (97, 214, 214), (231, 72, 86), (180, 0, 158), (249, 241, 165), (242, 242, 242),
    ];
    let c = |i: u16| { let (r, g, b) = P[(i & 0xF) as usize]; Color { r, g, b } };
    let (fg, bg) = (c(attr), c(attr >> 4));
    if attr & 0x4000 != 0 { (bg, fg) } else { (fg, bg) }
}

/// The line to echo for an account command, with any password typed on
/// it hidden; None for any other command, which is echoed as typed.
/// Passwords are asked for with hidden input (secret_prompt_for), not typed
/// on the command line; if one is typed there anyway (an old habit) it is
/// still hidden in the echo:
///
///   USERADD <name> <password> <role>      password hidden
///   PASSWD <a> <b>                        both hidden
///   KEYS RELINK <old> <current>           both hidden
fn account_command(line: &str) -> Option<String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let first = words.first()?.to_ascii_uppercase();
    // How many leading words are the command, and which arguments to hide.
    let (head, hidden): (usize, &[usize]) = match first.as_str() {
        "USERADD" if words.len() >= 4 => (1, &[2]),
        "PASSWD" if words.len() >= 3 => (1, &[1, 2]),
        "USERADD" | "PASSWD" | "USERDEL" | "UNLOCK" | "USERMOD" => (1, &[]),
        "KEYS" if words.get(1).is_some_and(|w| w.eq_ignore_ascii_case("RELINK")) => (2, &[2, 3]),
        _ => return None,
    };
    let mut echo = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let word = if i < head { w.to_ascii_uppercase() } else { String::from(*w) };
        echo.push(if hidden.contains(&i) { "*".repeat(w.chars().count()) } else { word });
    }
    Some(echo.join(" "))
}

/// Overwrite a secret's bytes before it is dropped (zero bytes are valid
/// UTF-8, so the String stays well-formed).
fn wipe(s: &mut String) {
    // SAFETY: zeroes are valid UTF-8.
    unsafe { s.as_bytes_mut().fill(0) };
    s.clear();
}

/// What a password question is for.
enum SecretFlow {
    /// PASSWD: your own password.
    OwnPassword,
    /// PASSWD <name>: an admin sets another account's (its stored name).
    Reset(String),
    /// USERADD <name> [role]: the new account's password (empty: none).
    Create(String, crate::security::users::UserRole),
    /// KEYS RELINK: the old and current passwords.
    Relink,
    /// KEYS RECOVER: the recovery key and the current password.
    Recover,
    /// KEYS RECOVERY|ADMINSLOT ON|OFF: the user's password.
    KeySlot(crate::task::terminal::KeySlotChange),
    /// ELEVATE: the user's password (or another sign-in method).
    Elevate,
    /// KEYS OPEN: the user's password.
    KeysOpen,
    /// SIGNIN ADD <method>: the user's password, then the method's own
    /// input (typed methods; a device method just waits for Enter).
    MethodAdd(String, crate::security::signin::Prompt, String),
    /// SIGNIN DROP <method>: the user's password.
    MethodDrop(String),
}

/// A command waiting for its passwords, asked one at a time with hidden
/// input. The account_* functions in task/terminal.rs do the work.
struct SecretPrompt {
    flow: SecretFlow,
    answers: Vec<String>,
}

impl SecretPrompt {
    fn new(flow: SecretFlow) -> Self {
        Self { flow, answers: Vec::new() }
    }

    fn questions(&self) -> Vec<String> {
        match &self.flow {
            SecretFlow::OwnPassword => alloc::vec![
                String::from("Current password (Enter if none)"),
                String::from("New password"),
                String::from("Repeat the new password"),
            ],
            SecretFlow::Reset(t) => alloc::vec![alloc::format!("New password for {}", t), String::from("Repeat it")],
            SecretFlow::Create(n, _) => alloc::vec![alloc::format!("Password for {} (Enter for none)", n), String::from("Repeat it")],
            SecretFlow::Relink => alloc::vec![String::from("Old password"), String::from("Current password")],
            SecretFlow::Recover => alloc::vec![String::from("Recovery key"), String::from("Current password (Enter if none)")],
            SecretFlow::KeySlot(_) | SecretFlow::KeysOpen | SecretFlow::MethodDrop(_) => alloc::vec![String::from("Your password (Enter if none)")],
            SecretFlow::Elevate => alloc::vec![String::from("Your password or PIN (Enter: a device method)")],
            SecretFlow::MethodAdd(_, prompt, label) => alloc::vec![
                String::from("Your password"),
                match prompt {
                    crate::security::signin::Prompt::Text => alloc::format!("{} (what you'll type to sign in)", label),
                    crate::security::signin::Prompt::Device => alloc::format!("Get {} ready, then press Enter", label),
                },
            ],
        }
    }

    /// The question being answered now.
    fn question(&self) -> String {
        self.questions().get(self.answers.len()).cloned().unwrap_or_default()
    }

    /// All answered: do it, and return the lines to show.
    fn finish(mut self) -> Vec<String> {
        use crate::task::terminal as t;
        let a = &self.answers;
        let mismatch = || alloc::vec![String::from("  the two passwords don't match; nothing changed")];
        let out = match &self.flow {
            SecretFlow::OwnPassword if a[1] != a[2] => mismatch(),
            SecretFlow::OwnPassword => t::account_change_own_password(&a[0], &a[1]),
            SecretFlow::Reset(_) | SecretFlow::Create(..) if a[0] != a[1] => mismatch(),
            SecretFlow::Reset(target) => t::account_reset_password(target, &a[0]),
            SecretFlow::Create(name, role) => t::account_create(name, *role, &a[0]),
            SecretFlow::Relink => t::account_relink_keys(&a[0], &a[1]),
            SecretFlow::Recover => t::account_recover_keys(&a[0], &a[1]),
            SecretFlow::KeySlot(change) => t::account_key_slot(*change, &a[0]),
            SecretFlow::Elevate => t::account_elevate(&a[0]),
            SecretFlow::KeysOpen => t::account_open_keys(&a[0]),
            SecretFlow::MethodAdd(method, prompt, _) => {
                // A device method takes nothing typed.
                let input = if *prompt == crate::security::signin::Prompt::Device { "" } else { a[1].as_str() };
                t::signin_add(method, &a[0], input)
            }
            SecretFlow::MethodDrop(method) => t::signin_drop(method, &a[0]),
        };
        self.wipe();
        out
    }

    fn wipe(&mut self) {
        for s in self.answers.iter_mut() {
            wipe(s);
        }
    }
}

/// Does this command line ask for passwords? None: no, run it as usual.
/// Some(Err): refused before asking (not allowed, bad name).
fn secret_prompt_for(line: &str) -> Option<Result<SecretPrompt, String>> {
    use crate::task::terminal as t;
    let w: Vec<&str> = line.split_whitespace().collect();
    let first = w.first()?.to_ascii_uppercase();
    match (first.as_str(), w.len()) {
        ("PASSWD", 1) => Some(Ok(SecretPrompt::new(SecretFlow::OwnPassword))),
        ("ELEVATE", 1) => Some(Ok(SecretPrompt::new(SecretFlow::Elevate))),
        ("PASSWD", 2) => {
            let me = crate::security::users::SESSION.lock().username.clone();
            if w[1].eq_ignore_ascii_case(&me) {
                Some(Ok(SecretPrompt::new(SecretFlow::OwnPassword)))
            } else {
                Some(t::account_prepare_reset(w[1]).map(|target| SecretPrompt::new(SecretFlow::Reset(target))))
            }
        }
        ("USERADD", 2 | 3) => Some(t::account_prepare_create(w[1], w.get(2).copied())
            .map(|(name, role)| SecretPrompt::new(SecretFlow::Create(name, role)))),
        ("KEYS", 2) if w[1].eq_ignore_ascii_case("RELINK") => Some(Ok(SecretPrompt::new(SecretFlow::Relink))),
        ("KEYS", 2) if w[1].eq_ignore_ascii_case("RECOVER") => Some(Ok(SecretPrompt::new(SecretFlow::Recover))),
        ("KEYS", 2) if w[1].eq_ignore_ascii_case("OPEN") => Some(Ok(SecretPrompt::new(SecretFlow::KeysOpen))),
        ("SIGNIN", 3) if w[1].eq_ignore_ascii_case("ADD") => Some(t::signin_prepare_add(w[2])
            .map(|(m, prompt, label)| SecretPrompt::new(SecretFlow::MethodAdd(m, prompt, label)))),
        ("SIGNIN", 3) if w[1].eq_ignore_ascii_case("DROP") => Some(Ok(SecretPrompt::new(SecretFlow::MethodDrop(w[2].to_ascii_lowercase())))),
        ("KEYS", 3) => {
            use crate::task::terminal::KeySlotChange as K;
            let change = match (w[1].to_ascii_uppercase().as_str(), w[2].to_ascii_uppercase().as_str()) {
                ("RECOVERY", "ON") => K::RecoveryOn,
                ("RECOVERY", "OFF") => K::RecoveryOff,
                ("ADMINSLOT", "ON") => K::AdminSlotOn,
                ("ADMINSLOT", "OFF") => K::AdminSlotOff,
                _ => return None,
            };
            Some(Ok(SecretPrompt::new(SecretFlow::KeySlot(change))))
        }
        _ => None,
    }
}

/// "WIFI CONNECT <ssid> <password>" with the password as asterisks (the
/// SSID may be "quoted" and contain spaces).
fn mask_wifi_password(line: &str) -> String {
    let t = line.trim_start();
    let mut i = 0;
    // Skip "WIFI" and "CONNECT".
    for _ in 0..2 {
        i += t[i..].find(|c: char| !c.is_whitespace()).unwrap_or(t.len() - i);
        i += t[i..].find(char::is_whitespace).unwrap_or(t.len() - i);
    }
    i += t[i..].find(|c: char| !c.is_whitespace()).unwrap_or(t.len() - i);
    // The SSID: quoted or one word.
    if t[i..].starts_with('"') {
        i += 1 + t[i + 1..].find('"').map_or(t.len() - i - 1, |q| q + 1);
    } else {
        i += t[i..].find(char::is_whitespace).unwrap_or(t.len() - i);
    }
    let rest = t[i..].trim();
    if rest.is_empty() {
        return String::from(t);
    }
    alloc::format!("{} {}", t[..i].trim_end(), "*".repeat(rest.chars().count()))
}
