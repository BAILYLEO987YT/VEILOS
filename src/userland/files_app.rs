//! The File Manager in a window VSH lays out (native::builtin): its look is
//! /system/apps/files/ui.vsh, restyled by /home/<user>/apps/org.veilos.files.vsh.
//!
//! What it does is the File Manager's own (apps::FileManagerState, in the
//! same pool): this gives that its input, and has it paint its files, places
//! and address bar where the scripts put them (FileManagerState::embed). So
//! everything that finds a File Manager by its window (dropping files, the
//! clipboard, Undo, menus) finds these too.
//!
//! Without a usable script, or in safe mode, apps::open_file_manager opens
//! the plain window, which draws everything itself.
//!
//! The window a Windows program opens or saves files with is one too
//! (userland::file_picker): the same scripts with `picking` true.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use pc_keyboard::KeyCode;

use crate::gui::desktop::{ContextAction, ContextMenuItem, CONTEXT_MENU, DESKTOP_WM};
use crate::gui::gui_toolkit::{ColorPalette, Rect};
use crate::native::builtin::{self, Def, Event, Program, Win};
use crate::userland::apps::{self, Embed, FileManagerState, Part, Pick, FILE_MANAGER_POOL, GLOBAL_DRAG_DROP};
use crate::userland::file_picker::{self, Did};
use crate::userland::file_prefs::{self, Menu};
use crate::vsh::vsh_lang::VValue;

static FILES: Def = Def {
    id: file_prefs::APP,
    name: "File Manager",
    folder: "/system/apps/files",
    scripts: &["ui.vsh"],
    views: &["files"],
    place: "files",
    at: (60, 60),
    size: (760, 480),
    min: (0, 0),
    takes_tab: false,
};

/// The window a program chooses files in.
static PICKER: Def = Def {
    views: &["files", "name"],
    place: "file_picker",
    at: (110, 80),
    size: (780, 500),
    // Tab goes between the name and the files.
    takes_tab: true,
    ..FILES
};

/// Narrower than this, the window has no sidebar.
const SIDEBAR_FROM: u32 = 500;

/// A File Manager showing `cwd`: its window and pool slot. None if one can't
/// be made here (the plain one can).
pub fn open(cwd: &str) -> Option<(u32, usize)> {
    open_with(&FILES, None, cwd)
}

/// The window the program with dialog `hwnd` chooses files in.
pub fn open_picker(hwnd: u64, title: &str, pick: Pick, cwd: &str) -> Option<(u32, usize)> {
    let made = open_with(&PICKER, Some((hwnd, pick)), cwd)?;
    // In the middle, unless the user has put one somewhere (another window
    // opens in a free part of the screen, which is small for this).
    let placed = crate::gui::window_places::recall(PICKER.place).is_some();
    if let Some(w) = DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == made.0) {
        w.title = String::from(title);
        w.dirty = true;
        if !placed {
            let (dx, dw, _) = crate::gui::desktop::main_display();
            let (top, bottom) = crate::gui::desktop::work_area();
            let (width, height) = (PICKER.size.0.min(dw.saturating_sub(40)), PICKER.size.1.min((bottom - top - 40).max(200) as u32));
            w.rect = Rect::new(dx + (dw - width) as i32 / 2, top + (bottom - top - height as i32) / 2, width, height);
        }
    }
    Some(made)
}

fn open_with(def: &'static Def, pick: Option<(u64, Pick)>, cwd: &str) -> Option<(u32, usize)> {
    if crate::sys::recovery::safe_mode() { return None; }
    let slot = apps::free_file_manager()?;
    let dialog = pick.as_ref().map(|p| p.0);
    let app = App { slot, id: 0, dialog, last_sync: 0, may_write: (String::new(), false), over_address: false };
    let id = builtin::open(def, Box::new(app)).ok()?;
    let mut fm = FILE_MANAGER_POOL[slot].lock();
    *fm = FileManagerState::new_const();
    fm.window_id = id;
    // (Its parts' places come with the first event or frame.)
    let none = Rect::new(0, 0, 0, 0);
    fm.embed.set(Some(Embed { files: none, places: none, address: none, name: none }));
    fm.pick = pick.map(|p| p.1);
    fm.cwd = String::from(cwd);
    fm.refresh();
    Some((id, slot))
}

struct App {
    /// Its FILE_MANAGER_POOL slot.
    slot: usize,
    /// Its window (0 before the first turn).
    id: u32,
    /// The program's dialog this chooses files for.
    dialog: Option<u64>,
    last_sync: u64,
    /// The folder last asked about, and whether it can be written to.
    may_write: (String, bool),
    /// The pointer is over the address bar (its folders light up).
    over_address: bool,
}

/// Where the parts are now, from the window's top left. False if the window
/// has gone.
fn place(win: &Win, fm: &FileManagerState) -> bool {
    let id = win.id();
    let Some(w) = DESKTOP_WM.lock().windows.iter().find(|w| w.id == id).map(|w| w.rect) else { return false };
    let at = |view: &str| match win.view_rect(view) {
        Some(r) => Rect::new(r.x - w.x, r.y - w.y, r.w, r.h),
        None => Rect::new(0, 0, 0, 0),
    };
    fm.embed.set(Some(Embed { files: at("files"), places: at("places"), address: at("address"), name: at("name") }));
    true
}

fn text(s: &str) -> VValue { VValue::String(String::from(s)) }

impl App {
    /// The File Manager, if it's still this window's.
    fn with<R>(&self, win: &Win, f: impl FnOnce(&mut FileManagerState) -> R) -> Option<R> {
        let mut fm = FILE_MANAGER_POOL[self.slot].lock();
        (fm.window_id == win.id() && place(win, &fm)).then(|| f(&mut fm))
    }

    /// What the scripts show: written when it's another.
    fn sync(&mut self, win: &Win) {
        let may = &mut self.may_write;
        let mut fm = FILE_MANAGER_POOL[self.slot].lock();
        if fm.window_id != win.id() { return; }
        if may.0 != fm.cwd {
            let ok = !fm.in_bin() && crate::security::access::user_may_quiet(&fm.cwd, crate::security::access::Op::Write);
            *may = (fm.cwd.clone(), ok);
        }
        let can = fm.can_go();
        let sidebar = win.option_bool("sidebar", true) && DESKTOP_WM.lock().windows.iter().any(|w| w.id == fm.window_id && w.rect.w >= SIDEBAR_FROM);
        let prefs = file_prefs::get();
        win.set("can_back", VValue::Boolean(can[0]));
        win.set("can_forward", VValue::Boolean(can[1]));
        win.set("can_up", VValue::Boolean(can[2]));
        win.set("can_new", VValue::Boolean(may.1));
        win.set("folder", text(&file_prefs::show_path(&fm.cwd)));
        win.set("status", text(&fm.status()));
        win.set("icons_view", VValue::Boolean(fm.icons_view));
        win.set("windows", VValue::Boolean(prefs.windows));
        win.set("sidebar", VValue::Boolean(sidebar));
        if let Some(dialog) = self.dialog {
            file_picker::note(dialog, &mut fm);
            if let Some(pick) = fm.pick.as_ref() {
                win.set("type_label", text(pick.filters.get(pick.filter).map_or("", |f| f.0.as_str())));
                win.set("can_ok", VValue::Boolean(!file_picker::busy(dialog)));
            }
        }
    }

    fn emit(&mut self, win: &Win, name: &str, value: &VValue) {
        let word = match value { VValue::String(s) => Some(s.as_str()), _ => None };
        // What is asked for here is done after the File Manager is let go.
        let mut menu = None;
        self.with(win, |fm| {
            // A question in the window is answered first.
            if name != "cancel" && fm.modal() { return; }
            match name {
                "back" => fm.go_back(),
                "forward" => fm.go_forward(),
                "up" => fm.go_up(),
                "refresh" => fm.refresh(),
                "new_folder" => fm.run_action(&ContextAction::NewFolder),
                "view" => {
                    let icons = word.map_or(!fm.icons_view, |w| w == "icons");
                    fm.set_view(icons);
                }
                "style" => {
                    let windows = word.map_or(!file_prefs::get().windows, |w| w == "windows");
                    fm.run_action(&ContextAction::Files(Menu::Windows(windows)));
                }
                "hidden" => fm.run_action(&ContextAction::Files(Menu::Hidden(!file_prefs::get().hidden))),
                "types" => menu = fm.pick.as_ref().map(|k| {
                    k.filters.iter().enumerate()
                        .map(|(i, f)| ContextMenuItem { label: f.0.clone(), action: ContextAction::Files(Menu::Type(i)), enabled: true })
                        .collect::<Vec<_>>()
                }),
                "ok" | "cancel" => {}
                other => crate::serial_println!("[FILES] a script emitted \"{}\", which means nothing here", other),
            }
        });
        if let Some(items) = menu.filter(|m| !m.is_empty()) {
            let (x, y) = pointer();
            CONTEXT_MENU.lock().open(items, x, y, Some(win.id()));
        }
        if let Some(dialog) = self.dialog {
            match name {
                "ok" => self.answer(win, dialog, Did::Ok),
                "cancel" => self.answer(win, dialog, Did::Cancel),
                _ => {}
            }
        }
    }

    /// The program's dialog has its answer (it may still say no: a file
    /// that isn't there, or one to replace).
    fn answer(&self, win: &Win, dialog: u64, did: Did) {
        self.with(win, |fm| {
            if did == Did::Cancel || !fm.modal() { file_picker::answer(dialog, fm, did); }
        });
    }

    /// A click on view `view`, at (x, y) in it.
    fn press(&mut self, win: &Win, view: &str, x: i32, y: i32) {
        let Some(at) = win.view_rect(view) else { return };
        let (x, y) = (at.x + x, at.y + y);
        // (Its place first: the scroll bar's is worked out from it.)
        if self.with(win, |_| ()).is_none() { return; }
        if apps::scroll_bar_click(win.id(), x, y) { return; }
        self.with(win, |fm| fm.handle_click(x, y));
        // Let go already (this comes a frame after the press): not a drag.
        if !crate::task::mouse::MOUSE_STATE.lock().left_button {
            let held = GLOBAL_DRAG_DROP.lock().take();
            if let Some((id, row)) = held.and_then(|h| h.collapse_to) {
                self.with(win, |fm| if fm.window_id == id { fm.collapse_selection(row) });
            }
        }
        self.opened(win);
    }

    /// If a file was opened in a program's window, it's the answer.
    fn opened(&self, win: &Win) {
        let Some(dialog) = self.dialog else { return };
        let opened = self.with(win, |fm| fm.pick.as_mut().is_some_and(|k| core::mem::take(&mut k.opened)));
        if opened == Some(true) { self.answer(win, dialog, Did::Ok); }
    }

    fn char(&mut self, win: &Win, ch: char) {
        let Some(dialog) = self.dialog else {
            self.with(win, |fm| fm.on_key(ch));
            return;
        };
        // What to do once the File Manager is let go.
        let did = self.with(win, |fm| {
            if fm.modal() || fm.path_edit.is_some() {
                fm.on_key(ch);
                return None;
            }
            let alt = crate::native::builtin::held().2;
            let typing = fm.pick.as_ref().is_some_and(|k| k.name_focus) && !alt;
            match ch {
                '\x1b' => return Some(Did::Cancel),
                '\t' => if let Some(k) = fm.pick.as_mut() {
                    k.name_focus = !k.name_focus;
                    if k.name_focus { k.name.select_all(); }
                },
                '\n' | '\r' if typing => return Some(Did::Ok),
                '\n' | '\r' => {
                    // A folder is gone into; a file, or the folder shown if
                    // nothing is selected, is the answer.
                    let folder = fm.selected.and_then(|i| fm.entries.get(i)).is_some_and(|e| e.is_dir || crate::gui::shortcuts::folder_of(&apps::join_in(&fm.cwd, &e.name)).is_some()) && fm.multi_selected.len() < 2;
                    if !folder { return Some(Did::Ok); }
                    fm.on_key(ch);
                }
                c if typing => if let Some(k) = fm.pick.as_mut() { k.name.type_char(c) },
                // Nothing here is deleted by a key meant for the name.
                '\x7f' => {}
                c => fm.on_key(c),
            }
            None
        }).flatten();
        if let Some(did) = did { self.answer(win, dialog, did); }
        self.opened(win);
    }

    fn key(&mut self, win: &Win, key: KeyCode) {
        self.with(win, |fm| {
            let alt = crate::native::builtin::held().2;
            let typing = fm.path_edit.is_some() || fm.modal();
            if let Some(k) = fm.pick.as_mut().filter(|_| !typing) {
                // The name has only the keys that move in it.
                let in_name = !alt && matches!(key, KeyCode::ArrowLeft | KeyCode::ArrowRight | KeyCode::Home | KeyCode::End | KeyCode::Delete);
                if k.name_focus && !in_name { k.name_focus = false; }
                if !k.name_focus && key == KeyCode::Delete { return; }
            }
            fm.on_raw(key);
        });
    }
}

fn pointer() -> (i32, i32) {
    let m = crate::task::mouse::MOUSE_STATE.lock();
    (m.x as i32, m.y as i32)
}

impl Program for App {
    fn opening(&mut self, win: &Win) {
        let Some(dialog) = self.dialog else { return };
        let (ok, label) = file_picker::labels(dialog);
        win.set("picking", VValue::Boolean(true));
        win.set("ok_label", text(&ok));
        win.set("name_label", text(&label));
    }

    fn event(&mut self, win: &Win, ev: Event) {
        match ev {
            Event::Emit(name, value, _) => {
                win.keys_after_click();
                self.emit(win, &name, &value);
            }
            Event::Char(c) => self.char(win, c),
            Event::Key(k) => self.key(win, k),
            Event::Press { view, x, y } => {
                win.focus("");
                self.press(win, &view, x, y);
            }
            Event::RightPress { view, x, y } => {
                let Some(at) = win.view_rect(&view).filter(|_| view != "name" && view != "address") else { return };
                let (x, y) = (at.x + x, at.y + y);
                if let Some(items) = self.with(win, |fm| fm.context_menu(x, y)).flatten() {
                    CONTEXT_MENU.lock().open(items, x, y, Some(win.id()));
                }
            }
            Event::Wheel { view, by, ctrl, .. } if view == "files" => {
                self.with(win, |fm| {
                    if ctrl {
                        // Up: bigger.
                        if !fm.modal() { fm.set_view(by < 0); }
                    } else {
                        fm.wheel(by);
                    }
                });
            }
            Event::Hover { view, .. } => {
                let over = view == "address";
                if over || self.over_address { win.redraw(); }
                self.over_address = over;
                return;
            }
            Event::Drag { .. } | Event::Release { .. } | Event::Wheel { .. } | Event::Field { .. } => return,
            Event::Resized { .. } | Event::Reloaded => {}
        }
        self.sync(win);
        win.redraw();
    }

    fn paint(&mut self, win: &Win, view: &str, _area: Rect, palette: &ColorPalette) {
        let part = match view {
            "files" => Part::Files,
            "places" => Part::Places,
            "address" => Part::Address,
            "name" => Part::Name,
            _ => return,
        };
        self.with(win, |fm| fm.paint_part(Some(part), Some(*palette)));
    }

    /// Its folder can change by itself, and its preferences elsewhere.
    fn tick(&mut self, win: &Win, ms: u64) -> bool {
        self.id = win.id();
        if ms.wrapping_sub(self.last_sync) >= 250 {
            self.last_sync = ms;
            self.sync(win);
        }
        false
    }

    fn shortcut(&mut self, win: &Win, _key: KeyCode, letter: Option<char>, shift: bool) -> bool {
        let took = match (letter, shift) {
            (Some('l'), false) => self.with(win, |fm| fm.begin_path_edit()),
            (Some('h'), false) => self.with(win, |fm| if !fm.modal() { fm.run_action(&ContextAction::Files(Menu::Hidden(!file_prefs::get().hidden))) }),
            (Some('n'), true) => self.with(win, |fm| if !fm.modal() { fm.run_action(&ContextAction::NewFolder) }),
            _ => None,
        };
        if took.is_some() {
            win.focus("");
            self.sync(win);
            win.redraw();
        }
        took.is_some()
    }

    fn closing(&mut self, win: &Win) -> bool {
        if let Some(dialog) = self.dialog { self.answer(win, dialog, Did::Cancel); }
        true
    }

    fn closed(&mut self) {
        let mut fm = FILE_MANAGER_POOL[self.slot].lock();
        // (A window that never had a turn: its slot is taken again later.)
        if self.id != 0 && fm.window_id == self.id { *fm = FileManagerState::new_const(); }
    }
}
