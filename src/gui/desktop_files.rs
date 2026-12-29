//! The desktop's files: the right-click menus on an icon and on empty
//! desktop, and what they start: renaming an icon in place, the delete
//! question, Properties, and "Replace or skip?" when a paste or a drop finds
//! names taken. The desktop shows a folder (DesktopBackground::get_desktop_dir),
//! so these share their work with a File Manager's (userland::apps).
//!
//! The desktop has the keyboard when no window has focus (a click on the
//! desktop takes it from them, as on Windows): Enter opens the selected icon,
//! F2 renames it, Delete asks to delete it, F5 reads the folder again, and
//! Ctrl+C, Ctrl+X and Ctrl+V copy, cut and paste files.
//!
//! Everything here runs in the GUI task (desktop::poll_input and the key
//! dispatch). DESKTOP_BG is only held for short reads and writes: the File
//! Manager code called from here try_locks it to read the desktop again.

use alloc::string::String;
use alloc::vec::Vec;
use crate::fs::vfs::VFS;
use crate::gui::clipboard::{Clash, CLIPBOARD};
use crate::gui::desktop::{ContextAction as A, ContextMenuItem, CONTEXT_MENU, DESKTOP_BG, DESKTOP_WM, notify, NotifCategory, work_area};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::security::access::{user_may, user_may_quiet, Op};
use crate::userland::apps::{self, NameEdit, Renamed, Transfer};

/// The context menu's `source_window` for the desktop's own menus.
pub const DESKTOP_SOURCE: u32 = u32::MAX;

/// A question or panel the desktop shows over everything, in the middle of
/// the screen.
pub enum DeskPanel {
    /// "Delete X?" (or "Move X to the Recycle Bin?").
    Delete(apps::DeleteAsk),
    /// Names taken where files are pasted or dropped.
    Replace(Transfer),
    /// Properties: a title and (label, value) rows.
    Properties(String, Vec<(String, String)>),
    /// Change icon.
    Icon(crate::userland::icon_panel::IconPanel),
    /// Add app shortcuts.
    Apps(crate::gui::shortcuts::AppPanel),
}

fn desktop_dir() -> String {
    DESKTOP_BG.lock().get_desktop_dir()
}

/// The selected icon's path and name.
fn selected() -> Option<(String, String)> {
    let bg = DESKTOP_BG.lock();
    let name = bg.selected.clone()?;
    let dir = bg.get_desktop_dir();
    drop(bg);
    Some((apps::join_in(&dir, &name), name))
}

/// The desktop's question or panel is open (it has the keyboard).
pub fn panel_open() -> bool {
    DESKTOP_BG.lock().panel.is_some()
}

/// A question or panel is open, or a name is being typed.
fn busy() -> bool {
    let bg = DESKTOP_BG.lock();
    bg.panel.is_some() || bg.rename.is_some()
}

/// Ctrl+Z with no window focused: what was last moved, renamed or deleted
/// goes back.
pub fn undo_key() {
    if !busy() { crate::gui::file_ops::undo(); }
}

/// No window has the keyboard: the desktop does.
pub fn take_keyboard() {
    DESKTOP_WM.lock().blur();
}

fn desktop_has_keyboard() -> bool {
    DESKTOP_WM.lock().focused_id.is_none()
}

// -----| The menus |-----

/// A right click on the desktop: on the icon `icon` (which is selected
/// first) or on empty space, at (x, y).
pub fn open_menu(icon: Option<String>, x: i32, y: i32) {
    take_keyboard();
    // A right click away from the rename box ends it, as a left click
    // does; a name that can't be used keeps the box, and there's no menu.
    if !finish_rename() { return; }
    {
        let mut bg = DESKTOP_BG.lock();
        if bg.panel.is_some() { return; }
        bg.selected = icon.clone();
        bg.selected_at = 0;
    }
    let dir = desktop_dir();
    let has_files = CLIPBOARD.lock().has_files(0);
    let item = |label: &str, action: A, enabled: bool| ContextMenuItem { label: String::from(label), action, enabled };
    let mut items = Vec::new();
    match icon {
        Some(name) => {
            let path = apps::join_in(&dir, &name);
            let is_dir = VFS.stat(&path).is_some_and(|s| s.is_dir);
            let may_delete = user_may_quiet(&path, Op::Delete) && !VFS.holds_mount(&path);
            items.push(item("Open", A::Open, true));
            if crate::gui::open_with::can_choose(&path) {
                items.push(item("Open with...", A::OpenWith, true));
            }
            items.extend(crate::gui::open_with::mode_item(&path));
            if !is_dir && crate::gui::personal::is_wallpaper(&name) {
                items.push(item("Set as wallpaper", A::SetWallpaper(path.clone()), true));
            }
            items.extend(crate::gui::archive_ops::menu_items(core::slice::from_ref(&path)));
            items.push(item("Cut", A::Cut, may_delete));
            items.push(item("Copy", A::Copy, true));
            if is_dir {
                let may = has_files && user_may_quiet(&path, Op::Write);
                items.push(item("Paste into folder", A::PasteInto(path.clone()), may));
            }
            items.extend(crate::gui::shortcuts::menu_items(&path));
            items.extend(crate::userland::start_pins::menu_item(path));
            items.push(item("Rename", A::Rename, may_delete));
            items.push(item("Delete", A::Delete, may_delete));
            items.push(item("Change icon...", A::Files(crate::userland::file_prefs::Menu::Icon), true));
            items.push(item("Properties", A::Properties, true));
        }
        None => {
            let may_write = user_may_quiet(&dir, Op::Write);
            items.push(item("Paste", A::Paste, has_files && may_write));
            if let Some(undo) = crate::gui::file_ops::undo_label() { items.push(item(undo, A::UndoFiles, true)); }
            items.push(item("New folder", A::NewFolder, may_write));
            items.push(item("New text file", A::NewFile, may_write));
            items.push(item("Add app shortcuts...", A::AddApps, may_write));
            items.push(item("Refresh", A::Refresh, true));
            items.push(item("Open in File Manager", A::OpenFolder, true));
            items.push(item("Open Recycle Bin", A::OpenBin, crate::userland::recycle::folder().is_some()));
            items.push(item("Personalise", A::Personalise, true));
            items.push(item("Properties", A::Properties, true));
        }
    }
    CONTEXT_MENU.lock().open(items, x, y, Some(DESKTOP_SOURCE));
}

/// One of the desktop menus' actions (desktop::run_context_action).
pub fn run(action: A) {
    match action {
        A::Open => open_selected(),
        A::OpenWith => {
            if busy() { return; }
            if let Some((path, name)) = selected() { crate::gui::open_with::open_with(&path, &name); }
        }
        A::Copy => copy_selected(false),
        A::Cut => copy_selected(true),
        A::Paste => paste_into(desktop_dir()),
        A::PasteInto(dir) => paste_into(dir),
        A::Rename => begin_rename(),
        A::Delete => ask_delete(false),
        A::Properties => show_properties(),
        A::Files(crate::userland::file_prefs::Menu::Icon) => {
            if busy() { return; }
            let Some((path, name)) = selected() else { return };
            let is_dir = VFS.stat(&path).is_some_and(|s| s.is_dir);
            let panel = crate::userland::icon_panel::IconPanel::new(path, name, is_dir);
            DESKTOP_BG.lock().panel = Some(DeskPanel::Icon(panel));
        }
        A::AddApps => {
            if busy() { return; }
            let panel = crate::gui::shortcuts::AppPanel::new();
            DESKTOP_BG.lock().panel = Some(DeskPanel::Apps(panel));
        }
        A::NewFolder => new_item(true),
        A::NewFile => new_item(false),
        A::Refresh => DESKTOP_BG.lock().reload(),
        A::OpenFolder => apps::open_folder(&desktop_dir()),
        A::OpenBin => apps::open_folder(crate::userland::recycle::BIN),
        _ => {}
    }
}

fn open_selected() {
    if busy() { return; }
    if let Some((path, name)) = selected() { apps::open_file_absolute(&path, &name); }
}

/// Copy, or Cut (`cut`), the selected icon's file to the clipboard.
fn copy_selected(cut: bool) {
    if busy() { return; }
    let Some((path, _)) = selected() else { return };
    if cut {
        if VFS.holds_mount(&path) { return; }
        if !user_may(&path, Op::Delete) { return; }
    }
    CLIPBOARD.lock().copy_files(alloc::vec![path], 0, cut);
}

/// Paste the clipboard's files into folder `dest` (the desktop's, or a
/// folder on it).
fn paste_into(dest: String) {
    if DESKTOP_BG.lock().panel.is_some() { return; }
    let files = CLIPBOARD.lock().paste_files(0);
    if let Some((paths, is_cut)) = files {
        transfer(paths, dest, is_cut, "Clipboard", if is_cut { "Moved" } else { "Pasted" });
    }
}

/// Copy (or with `is_cut`, move) `paths` into folder `dest`: at once if no
/// name there is taken, otherwise once Replace, Keep both or Skip is chosen
/// (Cancel: nothing happens, and a cut can be pasted again).
pub fn transfer(paths: Vec<String>, dest: String, is_cut: bool, title: &'static str, verb: &'static str) {
    let clashes = crate::gui::clipboard::clashes(&paths, &dest);
    let t = Transfer { paths, dest, is_cut, title, verb, clashes };
    let asking = DESKTOP_BG.lock().panel.is_some();
    if t.clashes.is_empty() || asking {
        // A question already open: keep both, as before there was a question.
        apps::finish_transfer_to(&t, Clash::KeepBoth);
    } else {
        DESKTOP_BG.lock().panel = Some(DeskPanel::Replace(t));
    }
}

/// Files dragged onto the desktop or a folder on it, into folder `dest`:
/// moved (`is_cut`) or copied, as desktop::handle_drop decided.
pub fn drop_into(paths: Vec<String>, dest: String, is_cut: bool) {
    transfer(paths, dest, is_cut, "Desktop", if is_cut { "Moved" } else { "Copied" });
}

// -----| Rename, Delete, New, Properties |-----

/// F2, or Rename: type a new name under the selected icon.
fn begin_rename() {
    if busy() { return; }
    let Some((path, name)) = selected() else { return };
    if VFS.holds_mount(&path) {
        notify(NotifCategory::Warning, "Rename", &alloc::format!("{} holds a disk, so it can't be renamed", name));
        return;
    }
    if !user_may(&path, Op::Delete) { return; }
    let is_dir = VFS.stat(&path).is_some_and(|s| s.is_dir);
    DESKTOP_BG.lock().rename = Some(NameEdit::new(&name, is_dir));
}

/// Enter, or a click away from the box: rename to the name typed. False if
/// the name can't be used: the box stays open (and says why).
pub fn finish_rename() -> bool {
    let Some(edit) = DESKTOP_BG.lock().rename.take() else { return true };
    let dir = desktop_dir();
    match apps::rename_entry(&dir, &edit) {
        Renamed::Same => {}
        Renamed::Refused => {
            DESKTOP_BG.lock().rename = Some(edit);
            return false;
        }
        Renamed::Failed => DESKTOP_BG.lock().reload(),
        Renamed::Done(name) => {
            {
                let mut bg = DESKTOP_BG.lock();
                bg.reload();
                bg.selected = Some(name);
                bg.selected_at = 0;
            }
            apps::refresh_file_managers_in(&dir);
        }
    }
    true
}

/// Delete, or the Delete key (with `permanent`, Shift+Delete): ask first.
fn ask_delete(permanent: bool) {
    if busy() { return; }
    let Some((path, _)) = selected() else { return };
    let paths = alloc::vec![path];
    if apps::refuse_delete(&paths) { return; }
    let ask = apps::DeleteAsk::new(paths, permanent);
    DESKTOP_BG.lock().panel = Some(DeskPanel::Delete(ask));
}

/// The answer was Delete. DeleteAsk::run reads the folders involved again
/// (the desktop's, and File Managers on it).
fn delete_paths(ask: apps::DeleteAsk) {
    DESKTOP_BG.lock().selected = None;
    ask.run();
    DESKTOP_BG.lock().reload();
}

/// New folder / New text file on the desktop: made with the next free
/// name, selected, and renamed in place.
fn new_item(folder: bool) {
    if busy() { return; }
    let dir = desktop_dir();
    let Some(name) = apps::new_item_in(&dir, folder) else { return };
    {
        let mut bg = DESKTOP_BG.lock();
        bg.reload();
        bg.selected = Some(name.clone());
        bg.selected_at = 0;
        bg.rename = Some(NameEdit::new(&name, folder));
    }
    apps::refresh_file_managers_in(&dir);
}

/// Properties: of the selected icon, or of the desktop's folder.
fn show_properties() {
    if busy() { return; }
    let paths: Vec<String> = selected().map(|(p, _)| p).into_iter().collect();
    let (title, rows) = apps::properties_of(paths, &desktop_dir());
    DESKTOP_BG.lock().panel = Some(DeskPanel::Properties(title, rows));
}

// -----| The panels: where they are, drawing, clicks and keys |-----

/// A panel `h` high, in the middle of the desktop.
fn panel_rect(h: u32) -> Rect {
    // On the main display.
    let (mx, sw, _) = crate::gui::desktop::main_display();
    let sw = sw as i32;
    let (top, bottom) = work_area();
    let w = (sw - 24).clamp(200, 440);
    let h = (h as i32).min((bottom - top - 8).max(60));
    Rect::new(mx + (sw - w) / 2, top + (bottom - top - h) / 2, w as u32, h as u32)
}

fn delete_rect() -> Rect { panel_rect(apps::CONFIRM_H) }

fn properties_rect(rows: usize) -> Rect { panel_rect(apps::properties_height(rows)) }

fn apps_rect(panel: &crate::gui::shortcuts::AppPanel) -> Rect { panel_rect(panel.height(panel_rect(i32::MAX as u32).h)) }

fn replace_layout() -> (Rect, [Rect; 4]) { apps::replace_layout_with(panel_rect) }

/// The open panel, drawn above the windows (desktop::paint_desktop).
pub fn paint_panel() {
    let bg = DESKTOP_BG.lock();
    let Some(panel) = bg.panel.as_ref() else { return };
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    match panel {
        DeskPanel::Delete(ask) => apps::paint_delete_panel(&r, delete_rect(), ask, p),
        DeskPanel::Replace(t) => {
            let (rect, b) = replace_layout();
            apps::paint_replace_panel(&r, rect, &b, t, p);
        }
        DeskPanel::Properties(title, rows) => apps::paint_properties_panel(&r, properties_rect(rows.len()), title, rows, p),
        DeskPanel::Icon(panel) => panel.paint(&r, panel_rect(panel.height(panel_rect(i32::MAX as u32).h)), p),
        DeskPanel::Apps(panel) => panel.paint(&r, apps_rect(panel), p),
    }
}

/// A button pressed at (x, y) (`right`: the right one). True if the
/// desktop's panel or rename box took it: a panel takes every click (one
/// outside it is Cancel); a click away from the rename box finishes the
/// rename, and goes on to what it was on unless the name was refused.
pub fn pointer_press(x: i32, y: i32, right: bool) -> bool {
    let panel = DESKTOP_BG.lock().panel.take();
    if let Some(panel) = panel {
        let keep = |panel: DeskPanel| DESKTOP_BG.lock().panel = Some(panel);
        match panel {
            DeskPanel::Delete(ask) => {
                let rect = delete_rect();
                if !rect.contains(x, y) {
                    // Cancel.
                } else if !right && apps::panel_button(rect, 1).contains(x, y) {
                    delete_paths(ask);
                } else if right || !apps::panel_button(rect, 0).contains(x, y) {
                    keep(DeskPanel::Delete(ask));
                }
            }
            DeskPanel::Replace(t) => {
                let (rect, b) = replace_layout();
                let pick = [Clash::Replace, Clash::KeepBoth, Clash::Skip].into_iter()
                    .zip(b.iter()).find(|(_, r)| r.contains(x, y)).map(|(c, _)| c);
                match pick {
                    Some(c) if !right => apps::finish_transfer_to(&t, c),
                    _ if rect.contains(x, y) && (right || !b[3].contains(x, y)) => keep(DeskPanel::Replace(t)),
                    _ => cancel_transfer(t),
                }
            }
            DeskPanel::Properties(title, rows) => {
                let rect = properties_rect(rows.len());
                if rect.contains(x, y) && (right || !apps::panel_button(rect, 0).contains(x, y)) {
                    keep(DeskPanel::Properties(title, rows));
                }
            }
            DeskPanel::Icon(mut panel) => {
                let rect = panel_rect(panel.height(panel_rect(i32::MAX as u32).h));
                if rect.contains(x, y) && (right || !panel.click(rect, x, y)) { keep(DeskPanel::Icon(panel)); }
            }
            DeskPanel::Apps(mut panel) => {
                let rect = apps_rect(&panel);
                if rect.contains(x, y) && (right || !panel.click(rect, x, y)) { keep(DeskPanel::Apps(panel)); }
            }
        }
        return true;
    }
    // The box is on the desktop, under any window over it.
    let over_window = DESKTOP_WM.lock().window_at(x, y);
    let field = {
        let mut bg = DESKTOP_BG.lock();
        let field = bg.rename_rect().filter(|_| !over_window);
        match (bg.rename.as_mut(), field) {
            (None, _) => return false,
            (Some(edit), Some(f)) if f.contains(x, y) => {
                if !right { edit.place_caret(f, x); }
                true
            }
            _ => false,
        }
    };
    if field { return true; }
    !finish_rename()
}

/// Cancel on "Replace or skip?": nothing is copied, and a cut can be
/// pasted again.
fn cancel_transfer(t: Transfer) {
    if t.is_cut { CLIPBOARD.lock().restore_cut(&t.paths); }
}

/// A typed key. True if the desktop took it: an open panel takes every
/// key; the rename box, and the desktop's own keys, only while no window
/// has the keyboard.
pub fn on_key(ch: char) -> bool {
    let panel = DESKTOP_BG.lock().panel.take();
    if let Some(panel) = panel {
        let keep = |panel: DeskPanel| DESKTOP_BG.lock().panel = Some(panel);
        match panel {
            DeskPanel::Delete(ask) => match ch {
                '\n' | '\r' | 'y' | 'Y' => delete_paths(ask),
                '\x1b' | 'n' | 'N' => {}
                _ => keep(DeskPanel::Delete(ask)),
            },
            DeskPanel::Replace(t) => match ch {
                'r' | 'R' => apps::finish_transfer_to(&t, Clash::Replace),
                'k' | 'K' | '\n' | '\r' => apps::finish_transfer_to(&t, Clash::KeepBoth),
                's' | 'S' => apps::finish_transfer_to(&t, Clash::Skip),
                '\x1b' => cancel_transfer(t),
                _ => keep(DeskPanel::Replace(t)),
            },
            DeskPanel::Properties(title, rows) => {
                if !matches!(ch, '\n' | '\r' | '\x1b' | ' ') { keep(DeskPanel::Properties(title, rows)); }
            }
            DeskPanel::Icon(mut panel) => if !panel.key(ch) { keep(DeskPanel::Icon(panel)); }
            DeskPanel::Apps(mut panel) => if !panel.key(ch) { keep(DeskPanel::Apps(panel)); }
        }
        return true;
    }
    if !desktop_has_keyboard() { return false; }
    let renaming = DESKTOP_BG.lock().rename.is_some();
    if renaming {
        match ch {
            '\n' | '\r' => { finish_rename(); }
            '\x1b' => DESKTOP_BG.lock().rename = None,
            _ => if let Some(edit) = DESKTOP_BG.lock().rename.as_mut() { edit.type_char(ch) },
        }
        return true;
    }
    match ch {
        '\n' | '\r' => open_selected(),
        // pc-keyboard decodes Delete as DEL (0x7F).
        '\x7f' => ask_delete(crate::SHIFT_HELD.load(core::sync::atomic::Ordering::Relaxed)),
        '\x1b' => DESKTOP_BG.lock().selected = None,
        _ => return false,
    }
    true
}

/// A key without a character: as on_key.
pub fn on_raw(key: pc_keyboard::KeyCode) -> bool {
    use pc_keyboard::KeyCode as K;
    if let Some(panel) = DESKTOP_BG.lock().panel.as_mut() {
        if let DeskPanel::Apps(panel) = panel {
            let rect = apps_rect(panel);
            panel.raw_key(key, rect);
        }
        return true;
    }
    if !desktop_has_keyboard() { return false; }
    {
        let mut bg = DESKTOP_BG.lock();
        if let Some(edit) = bg.rename.as_mut() {
            edit.raw_key(key);
            return true;
        }
    }
    match key {
        K::F2 => begin_rename(),
        K::Delete => ask_delete(crate::SHIFT_HELD.load(core::sync::atomic::Ordering::Relaxed)),
        K::F5 => DESKTOP_BG.lock().reload(),
        _ => return false,
    }
    true
}

/// Ctrl+C, Ctrl+X, Ctrl+V or Ctrl+A with no window focused: the rename
/// box's text while it's open, otherwise the selected icon's file (Ctrl+A:
/// nothing, as the desktop selects one icon at a time).
pub fn clipboard_key(key: char) {
    if DESKTOP_BG.lock().panel.is_some() { return; }
    let renaming = DESKTOP_BG.lock().rename.is_some();
    if renaming && key == 'v' {
        // Typed over the selection, on one line; characters a name can't
        // hold are left out.
        let text = CLIPBOARD.lock().paste_text(0);
        if let Some(text) = text {
            let line = text.lines().next().unwrap_or("");
            let clean = DESKTOP_BG.lock().rename.as_mut().map(|e| e.insert_str(line));
            if clean == Some(false) { apps::bad_name_notice(); }
        }
        return;
    }
    let text_op = {
        let mut bg = DESKTOP_BG.lock();
        match bg.rename.as_mut() {
            None => None,
            Some(edit) => Some(match key {
                'c' => { let t = edit.selected_text(); (t, false) }
                'x' => {
                    let t = edit.selected_text();
                    if !t.is_empty() { edit.insert_str(""); }
                    (t, true)
                }
                'a' => { edit.select_all(); return; }
                _ => return,
            }),
        }
    };
    if let Some((text, cut)) = text_op {
        if !text.is_empty() { CLIPBOARD.lock().copy_text(text, 0, cut); }
        return;
    }
    match key {
        'c' => copy_selected(false),
        'x' => copy_selected(true),
        'v' => paste_into(desktop_dir()),
        _ => {}
    }
}
