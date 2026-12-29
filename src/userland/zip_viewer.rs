//! A zip, opened: its folders and files to look through, and extract all of
//! them or those picked, into the folder typed below the list.
//!
//! The archive's list is read on a thread of its own, so a large one
//! doesn't hold up the desktop, and kept while the window is open; the
//! extracting is gui::archive_ops's, with its card and Cancel. Files aren't
//! opened from inside the archive: they're extracted first.
//!
//! Click, Ctrl+click and Shift+click pick; a double-click or Enter opens a
//! folder, Backspace goes back up; Tab goes to the path box and back.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use crate::gui::archive_ops::{self, Extract, Into, Only, ZipFile};
use crate::gui::desktop::{notify, NotifCategory, WindowState, DESKTOP_WM};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::sys::archive::names;
use crate::sys::archive::read::Archive;
use crate::userland::apps::{self, NameEdit, ScrollArea, Scrollable, BAR_W};

/// The most files listed, and the memory for their names: a larger archive
/// is extracted without being looked through.
const MAX_FILES: usize = 100_000;
const MAX_NAMES: usize = 8 << 20;

const WINDOWS: usize = 4;
const BAR_H: i32 = 34;
const HEADER_H: i32 = 22;
const ROW_H: i32 = 22;
const FOOT_H: i32 = 84;
const DOUBLE_CLICK_MS: u64 = 500;

/// A file or folder in the archive.
struct Item {
    /// Its path there: "docs/a.txt".
    path: String,
    is_dir: bool,
    size: u64,
    packed: u64,
    /// A FILETIME; 0: not known.
    mtime: i64,
}

type List = Result<Vec<Item>, String>;

/// A line of the list: something in the folder shown.
struct Row {
    name: String,
    is_dir: bool,
    /// A folder's: of everything in it.
    size: u64,
    packed: u64,
    mtime: i64,
}

pub struct ZipViewer {
    pub window_id: u32,
    archive: String,
    /// None: still being read.
    items: Option<List>,
    /// The folder shown, from the archive's top.
    folder: Vec<String>,
    rows: Vec<Row>,
    /// Picked rows; `at` is where the keyboard is, and Shift picks from.
    picked: BTreeSet<usize>,
    at: usize,
    top: usize,
    grab: Option<i32>,
    last_click: Option<(usize, u64)>,
    /// The folder to extract to; `typing`: it has the keyboard.
    dest: Option<NameEdit>,
    typing: bool,
}

pub static ZIP_VIEWER_POOL: [Mutex<ZipViewer>; WINDOWS] = [const { Mutex::new(ZipViewer::new()) }; WINDOWS];
/// Their windows, readable without the locks.
static IDS: [AtomicU32; WINDOWS] = [const { AtomicU32::new(0) }; WINDOWS];
/// Lists read, for the windows they're for.
static READ: Mutex<Vec<(u32, List)>> = Mutex::new(Vec::new());

/// The window `id`, if it is one of these.
pub fn of(id: u32) -> Option<&'static Mutex<ZipViewer>> {
    let i = IDS.iter().position(|w| id != 0 && w.load(Ordering::Acquire) == id)?;
    Some(&ZIP_VIEWER_POOL[i])
}

/// Open the zip at `path` (a window that has it comes to the front).
pub fn open(path: &str) {
    if !crate::security::access::user_may(path, crate::security::access::Op::Read) {
        return;
    }
    let live: Vec<u32> = DESKTOP_WM.lock().windows.iter().map(|w| w.id).collect();
    let mut free = None;
    for (i, slot) in IDS.iter().enumerate() {
        let id = slot.load(Ordering::Acquire);
        if !live.contains(&id) {
            free = free.or(Some(i));
        } else if ZIP_VIEWER_POOL[i].lock().archive.eq_ignore_ascii_case(path) {
            let mut wm = DESKTOP_WM.lock();
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                if w.state == WindowState::Minimized {
                    w.state = WindowState::Normal;
                }
                w.dirty = true;
            }
            wm.focus(id);
            return;
        }
    }
    let Some(i) = free else {
        notify(NotifCategory::Warning, "Zip", &format!("{} archives are open already: close one first", WINDOWS));
        return;
    };
    let title = path.rsplit('/').next().unwrap_or(path);
    let id = DESKTOP_WM.lock().open_cascaded("zip", title, 110, 70, 640, 440, 0);
    let mut v = ZIP_VIEWER_POOL[i].lock();
    *v = ZipViewer::new();
    v.window_id = id;
    v.archive = String::from(path);
    v.dest = Some(NameEdit::for_path(&archive_ops::folder_for(path)));
    IDS[i].store(id, Ordering::Release);
    drop(v);
    let archive = String::from(path);
    crate::gui::file_ops::spawn_away("zip list", move || {
        let list = read(&archive);
        crate::serial_println!("[ZIP] {}: {}", archive, match &list {
            Ok(l) => format!("{} entries", l.len()),
            Err(e) => e.clone(),
        });
        READ.lock().push((id, list));
    });
}

/// From the desktop's loop (file_ops::poll): lists that have been read go
/// to their windows, and what closed windows held is given back. True if
/// something changed.
pub fn poll() -> bool {
    for (i, slot) in IDS.iter().enumerate() {
        let id = slot.load(Ordering::Acquire);
        if id != 0 && !DESKTOP_WM.lock().windows.iter().any(|w| w.id == id) {
            slot.store(0, Ordering::Release);
            *ZIP_VIEWER_POOL[i].lock() = ZipViewer::new();
        }
    }
    let read = match READ.try_lock() {
        Some(mut r) if !r.is_empty() => core::mem::take(&mut *r),
        _ => return false,
    };
    for (id, list) in read {
        if let Some(v) = of(id) {
            let mut v = v.lock();
            v.items = Some(list);
            v.show(Vec::new());
        }
    }
    true
}

/// The archive's list, or why it can't be shown.
fn read(path: &str) -> List {
    let name = path.rsplit('/').next().unwrap_or(path);
    let why = |e: &str| format!("{} {}", name, e);
    let src = ZipFile::open(path).map_err(|e| why(&e))?;
    let archive = Archive::open(&src).map_err(|e| why(e.text()))?;
    let mut out: Vec<Item> = Vec::new();
    let mut held = 0;
    for e in archive.entries() {
        let e = e.map_err(|e| why(e.text()))?;
        let p = names::safe_path(&e.name).map_err(|f| match f {
            names::Fault::Escapes => why("isn't safe to open: a name in it leads out of the folder it would be extracted to"),
            names::Fault::TooLong => why("can't be opened: a path in it is too long"),
        })?;
        if p.parts.is_empty() {
            continue;
        }
        let path = p.parts.join("/");
        held += path.len();
        if out.len() == MAX_FILES || held > MAX_NAMES || out.try_reserve(1).is_err() {
            return Err(why("has too many files to list. Extract to folder, on its menu, extracts all of them"));
        }
        out.push(Item { path, is_dir: e.is_dir, size: e.size, packed: e.packed, mtime: archive_ops::filetime(e.time) });
    }
    Ok(out)
}

struct Layout {
    up: Rect,
    /// The list, without its headings.
    list: Rect,
    dest: Rect,
    all: Rect,
    some: Rect,
}

fn layout(win: Rect) -> Layout {
    let c = Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38));
    let (right, bottom) = (c.x + c.w as i32, c.y + c.h as i32);
    let foot = bottom - FOOT_H;
    let y = c.y + BAR_H + HEADER_H;
    Layout {
        up: Rect::new(c.x + 8, c.y + 6, 44, 22),
        list: Rect::new(c.x, y, c.w, (foot - y).max(ROW_H) as u32),
        dest: Rect::new(c.x + 88, foot + 12, (c.w as i32 - 96).max(60) as u32, 20),
        some: Rect::new(right - 8 - 104 - 8 - 132, foot + 44, 132, 26),
        all: Rect::new(right - 8 - 104, foot + 44, 104, 26),
    }
}

impl ZipViewer {
    const fn new() -> ZipViewer {
        ZipViewer {
            window_id: 0,
            archive: String::new(),
            items: None,
            folder: Vec::new(),
            rows: Vec::new(),
            picked: BTreeSet::new(),
            at: 0,
            top: 0,
            grab: None,
            last_click: None,
            dest: None,
            typing: false,
        }
    }

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    /// Show the archive's folder `folder`.
    fn show(&mut self, folder: Vec<String>) {
        let mut prefix = folder.join("/");
        if !prefix.is_empty() {
            prefix.push('/');
        }
        // A folder needn't have an entry of its own: files in it say it's
        // there.
        let mut folders: BTreeMap<&str, Row> = BTreeMap::new();
        let mut rows = Vec::new();
        if let Some(Ok(items)) = &self.items {
            for i in items {
                let Some(rest) = i.path.strip_prefix(&prefix[..]).filter(|r| !r.is_empty()) else { continue };
                let (name, below) = rest.split_once('/').map_or((rest, false), |(n, _)| (n, true));
                if !below && !i.is_dir {
                    rows.push(Row { name: String::from(name), is_dir: false, size: i.size, packed: i.packed, mtime: i.mtime });
                    continue;
                }
                let d = folders.entry(name).or_insert_with(|| Row { name: String::from(name), is_dir: true, size: 0, packed: 0, mtime: 0 });
                if below {
                    d.size = d.size.saturating_add(i.size);
                    d.packed = d.packed.saturating_add(i.packed);
                } else {
                    d.mtime = i.mtime;
                }
            }
            rows.extend(folders.into_values());
            rows.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| apps::natural_cmp(&a.name, &b.name)));
        }
        self.rows = rows;
        self.folder = folder;
        self.picked.clear();
        self.at = 0;
        self.top = 0;
        self.last_click = None;
    }

    fn up(&mut self) {
        let mut folder = self.folder.clone();
        if let Some(from) = folder.pop() {
            self.show(folder);
            // Where we were.
            if let Some(i) = self.rows.iter().position(|r| r.is_dir && r.name == from) {
                self.pick(i);
            }
        }
    }

    /// A double-click, or Enter.
    fn open_row(&mut self, i: usize) {
        let Some(r) = self.rows.get(i) else { return };
        if r.is_dir {
            let mut folder = self.folder.clone();
            folder.push(r.name.clone());
            self.show(folder);
        } else {
            notify(NotifCategory::Info, "Zip", &format!("Extract {} first, then open it", r.name));
        }
    }

    fn pick(&mut self, i: usize) {
        self.picked.clear();
        if i < self.rows.len() {
            self.picked.insert(i);
            self.at = i;
            if let Some(win) = self.win_rect() {
                let rows = self.area(win).rows;
                self.top = self.top.clamp((i + 1).saturating_sub(rows), i);
            }
        }
    }

    /// Extract everything, or (`picked`) what's picked.
    fn extract(&mut self, picked: bool) {
        if !matches!(self.items, Some(Ok(_))) {
            return;
        }
        if picked && self.picked.is_empty() {
            notify(NotifCategory::Info, "Zip", "Pick the files and folders to extract first");
            return;
        }
        let typed = self.dest.as_ref().map(|d| crate::userland::file_prefs::typed_path(&d.text())).unwrap_or_default();
        let typed = typed.trim().trim_end_matches('/');
        if !typed.starts_with('/') {
            notify(NotifCategory::Warning, "Zip", "Type the whole path of a folder to extract to, from /");
            self.typing = true;
            return;
        }
        if typed.split('/').any(|p| p == ".." || p == ".") {
            notify(NotifCategory::Warning, "Zip", "A path with . or .. in it can't be used here");
            self.typing = true;
            return;
        }
        let mut x = Extract::new(self.archive.clone(), String::from(typed), Into::Wanted);
        if picked {
            x.only = Some(Only {
                base: self.folder.clone(),
                names: self.picked.iter().filter_map(|&i| self.rows.get(i)).map(|r| r.name.clone()).collect(),
            });
        }
        x.start();
    }

    // -----| input |-----

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        let l = layout(win);
        self.typing = l.dest.contains(x, y);
        if self.typing {
            if let Some(d) = self.dest.as_mut() {
                d.place_caret(l.dest, x);
            }
        } else if l.up.contains(x, y) {
            self.up();
        } else if l.all.contains(x, y) {
            self.extract(false);
        } else if l.some.contains(x, y) {
            self.extract(true);
        } else if l.list.contains(x, y) {
            let i = self.top(self.area(win).rows) + ((y - l.list.y) / ROW_H) as usize;
            self.click_row(i);
        }
    }

    fn click_row(&mut self, i: usize) {
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let ctrl = crate::CTRL_HELD.load(Ordering::Relaxed);
        let shift = crate::SHIFT_HELD.load(Ordering::Relaxed);
        if i >= self.rows.len() {
            if !ctrl && !shift {
                self.picked.clear();
            }
            self.last_click = None;
            return;
        }
        if shift {
            if !ctrl {
                self.picked.clear();
            }
            self.picked.extend(self.at.min(i)..=self.at.max(i));
            self.last_click = None;
        } else if ctrl {
            if !self.picked.remove(&i) {
                self.picked.insert(i);
            }
            self.at = i;
            self.last_click = None;
        } else if self.last_click.is_some_and(|(row, at)| row == i && now.saturating_sub(at) < DOUBLE_CLICK_MS) {
            self.last_click = None;
            self.open_row(i);
        } else {
            self.pick(i);
            self.last_click = Some((i, now));
        }
    }

    pub fn on_key(&mut self, ch: char) {
        match ch {
            '\t' => self.typing = !self.typing,
            '\x1b' => self.typing = false,
            '\n' | '\r' if self.typing => self.extract(false),
            '\n' | '\r' => {
                if self.picked.len() == 1 {
                    self.open_row(self.at);
                }
            }
            c if self.typing => {
                if let Some(d) = self.dest.as_mut() {
                    d.type_char(c);
                }
            }
            '\x08' => self.up(),
            _ => {}
        }
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        if self.typing {
            if let Some(d) = self.dest.as_mut() {
                d.raw_key(key);
            }
            return;
        }
        let Some(win) = self.win_rect() else { return };
        let page = self.area(win).rows;
        let last = self.rows.len().saturating_sub(1);
        let none = self.picked.is_empty();
        let to = match key {
            K::ArrowDown if none => 0,
            K::ArrowDown => self.at + 1,
            K::ArrowUp => self.at.saturating_sub(1),
            K::PageDown => self.at + page,
            K::PageUp => self.at.saturating_sub(page),
            K::Home => 0,
            K::End => last,
            _ => return,
        };
        self.pick(to.min(last));
    }

    /// Ctrl+A.
    pub fn select_all(&mut self) {
        if !self.typing {
            self.picked = (0..self.rows.len()).collect();
        } else if let Some(d) = self.dest.as_mut() {
            d.select_all();
        }
    }

    /// The path box, if it has the keyboard (a paste goes into it).
    pub fn edit_box(&mut self) -> Option<&mut NameEdit> {
        self.dest.as_mut().filter(|_| self.typing)
    }

    /// Over the path box (the pointer's I-beam).
    pub fn over_text(&self, win: Rect, x: i32, y: i32) -> bool {
        layout(win).dest.contains(x, y)
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let l = layout(win);
        let c = Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38));
        r.fill_rect(c, p.background);
        let button = |b: Rect, label: &str, main: bool, on: bool| {
            r.fill_rect(b, if main && on { p.accent } else { p.surface });
            r.stroke_rect(b, p.border);
            let colour = if !on { p.text_secondary } else if main { p.titlebar_text } else { p.text_primary };
            r.draw_text(label, b.x + (b.w as i32 - r.text_width(label)) / 2, b.y + (b.h as i32 - 8) / 2, colour);
        };

        // Where we are.
        button(l.up, "Up", false, !self.folder.is_empty());
        let mut path = String::from(self.archive.rsplit('/').next().unwrap_or(""));
        for f in &self.folder {
            path.push_str(" / ");
            path.push_str(f);
        }
        let x = l.up.x + l.up.w as i32 + 10;
        r.draw_text(&r.fit_text(&path, c.x + c.w as i32 - x - 8), x, c.y + 13, p.text_primary);

        // The columns: the sizes and the date take what they need.
        let right = c.x + c.w as i32 - BAR_W - 8;
        let date_w = r.text_width("0000-00-00 00:00") + 16;
        let size_w = r.text_width("0000.0 MB") + 16;
        let wide = c.w as i32 >= 420;
        let (date_x, packed_r) = if wide { (right - date_w, right - date_w - 12) } else { (right, right) };
        let size_r = if wide { packed_r - size_w } else { right };
        let name_x = c.x + 32;
        let name_w = size_r - size_w - name_x;
        let hy = l.list.y - HEADER_H;
        r.fill_rect(Rect::new(c.x, hy, c.w, HEADER_H as u32), p.surface);
        let to_right = |t: &str, x: i32, y: i32| r.draw_text(t, x - r.text_width(t), y, p.text_secondary);
        r.draw_text("Name", c.x + 8, hy + 7, p.text_secondary);
        to_right("Size", size_r, hy + 7);
        if wide {
            to_right("Packed", packed_r, hy + 7);
            r.draw_text("Modified", date_x, hy + 7, p.text_secondary);
        }

        // The list.
        let a = self.area(win);
        let note = match &self.items {
            None => Some(String::from("Reading the archive...")),
            Some(Err(e)) => Some(e.clone()),
            Some(Ok(_)) if self.rows.is_empty() => Some(String::from("Nothing is in here.")),
            _ => None,
        };
        if let Some(note) = note {
            // On as many lines as it needs.
            let (mut line, mut y) = (String::new(), a.y + 14);
            for word in note.split(' ') {
                let longer = if line.is_empty() { String::from(word) } else { format!("{} {}", line, word) };
                if r.text_width(&longer) > c.w as i32 - 32 && !line.is_empty() {
                    r.draw_text(&line, c.x + 16, y, p.text_secondary);
                    y += 18;
                    line = String::from(word);
                } else {
                    line = longer;
                }
            }
            r.draw_text(&line, c.x + 16, y, p.text_secondary);
        }
        let start = self.top(a.rows);
        for (i, row) in self.rows.iter().enumerate().skip(start).take(a.rows) {
            let y = a.y + (i - start) as i32 * ROW_H;
            if self.picked.contains(&i) {
                r.fill_rect(Rect::new(c.x, y, c.w - BAR_W as u32, ROW_H as u32), p.selection);
            }
            crate::gui::file_icons::draw(&r, crate::gui::file_icons::kind_of(&row.name, row.is_dir), c.x + 8, y + 3, 16, p);
            r.draw_text(&r.fit_text(&row.name, name_w), name_x, y + 6, p.text_primary);
            to_right(&apps::list_size(row.size), size_r, y + 6);
            if wide {
                to_right(&apps::list_size(row.packed), packed_r, y + 6);
                if row.mtime > 0 {
                    r.draw_text(&apps::filetime_text(row.mtime), date_x, y + 6, p.text_secondary);
                }
            }
        }
        self.draw_bar(&r, a, p.surface, p.border, p.accent);

        // Where to, and the buttons.
        let foot = l.list.y + l.list.h as i32;
        r.fill_rect(Rect::new(c.x, foot, c.w, (c.y + c.h as i32 - foot).max(0) as u32), p.surface);
        r.fill_rect(Rect::new(c.x, foot, c.w, 1), p.border);
        r.draw_text("Extract to", c.x + 10, l.dest.y + 5, p.text_secondary);
        let ready = matches!(self.items, Some(Ok(_)));
        button(l.all, "Extract all", true, ready);
        button(l.some, "Extract selected", false, ready && !self.picked.is_empty());
        let count = match (&self.items, self.picked.len()) {
            (Some(Ok(_)), 0) if self.rows.len() == 1 => String::from("1 item"),
            (Some(Ok(_)), 0) => format!("{} items", self.rows.len()),
            (Some(Ok(_)), n) => format!("{} of {} selected", n, self.rows.len()),
            _ => String::new(),
        };
        r.draw_text(&r.fit_text(&count, l.some.x - c.x - 18), c.x + 10, l.some.y + 9, p.text_secondary);
        if let Some(d) = &self.dest {
            if self.typing {
                // (Resets the clip: nothing is drawn after it.)
                apps::paint_edit_box(&r, d, l.dest, p);
            } else {
                r.fill_rect(l.dest, p.background);
                r.stroke_rect(l.dest, p.border);
                r.draw_text(&r.fit_text(&d.text(), l.dest.w as i32 - 8), l.dest.x + 4, l.dest.y + 5, p.text_primary);
            }
        }
    }
}

impl Scrollable for ZipViewer {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let l = layout(win).list;
        ScrollArea { right: l.x + l.w as i32, y: l.y, h: l.h, rows: ((l.h as i32 / ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize { self.rows.len() }
    fn raw_top(&self) -> usize { self.top }
    fn set_top(&mut self, top: usize, _max: usize) { self.top = top; }
    fn grab(&self) -> Option<i32> { self.grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.grab = grab; }
}
