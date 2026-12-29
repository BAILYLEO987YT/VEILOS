//! "Change icon...": the question a File Manager, or the desktop, asks over
//! its files. Which files it's for (this one, all with its extension, or all
//! of its kind), an icon (one of VEILOS's, or a picture from the user's
//! `icons` folder) and a colour. What's chosen is kept as an icon rule
//! (gui::icon_rules, userland::file_prefs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::VFS;
use crate::gfx::graphics::Color;
use crate::gui::file_icons::{self, Kind};
use crate::gui::gui_toolkit::{ColorPalette, Rect, Renderer};
use crate::gui::icon_rules::{self, Icon, Look, What, ICONS};
use crate::userland::{apps, file_prefs, recycle};

/// The colours offered (none first: the icon's own).
const COLORS: &[Option<(u8, u8, u8)>] = &[
    None,
    Some((0xE0, 0x5A, 0x50)), Some((0xF0, 0x8A, 0x3C)), Some((0xF0, 0xC8, 0x46)), Some((0x5A, 0xB4, 0x64)),
    Some((0x3C, 0xB4, 0xB4)), Some((0x50, 0x8C, 0xE6)), Some((0x96, 0x6E, 0xDC)), Some((0xDC, 0x6E, 0xAA)), Some((0x8C, 0x94, 0xA0)),
];

/// The buttons at the bottom, and a line of colours over them.
const BUTTONS_H: i32 = 48;
const COLORS_H: i32 = 28;
/// Pictures offered, at most: two lines of them.
const MAX_PICTURES: usize = 20;
/// The panel is as wide as a File Manager's other questions, at most this.
const PER_LINE: i32 = 10;

/// Where things are, from the panel's top.
struct Layout {
    title_y: i32,
    /// The first line of the scopes, and each one's height.
    scopes_y: i32,
    scope_h: i32,
    icons_y: i32,
    /// A line of icons' height, and an icon's size in it.
    cell: i32,
    icon: i32,
    /// The pictures' first line, or None: they follow the icons, in the
    /// same lines.
    pictures_y: Option<i32>,
    /// The pictures there's room for.
    pictures: usize,
    colors_y: i32,
    color_h: i32,
    height: i32,
}

struct Scope {
    label: String,
    what: What,
}

pub struct IconPanel {
    title: String,
    scopes: Vec<Scope>,
    scope: usize,
    /// The icon chosen, and the colour; `usual` is the kind's own.
    icon: Icon,
    color: Option<(u8, u8, u8)>,
    usual: Kind,
    /// Pictures in the user's `icons` folder: path, size, time.
    pictures: Vec<(String, u64, i64)>,
}

impl IconPanel {
    /// For the file or folder at `path`.
    pub fn new(path: String, name: String, is_dir: bool) -> IconPanel {
        let usual = file_icons::kind_of(&name, is_dir);
        let mut scopes = alloc::vec![Scope { label: String::from(if is_dir { "Only this folder" } else { "Only this file" }), what: What::Path(path.clone()) }];
        if is_dir {
            scopes.push(Scope { label: format!("Every folder named {}", name), what: What::Name { pattern: name.clone(), folders: true } });
            scopes.push(Scope { label: String::from("All folders"), what: What::Kind(Kind::Folder) });
        } else {
            if let Some((_, ext)) = name.rsplit_once('.').filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty()) {
                scopes.push(Scope { label: format!("All .{} files", ext.to_lowercase()), what: What::Name { pattern: format!("*.{}", ext.to_lowercase()), folders: false } });
            }
            if usual != Kind::Other {
                let label = ICONS.iter().find(|i| i.2 == usual).map_or("", |i| i.1);
                scopes.push(Scope { label: format!("All files of this kind ({})", label), what: What::Kind(usual) });
            }
        }
        // As it looks now.
        let now = file_prefs::get();
        let look = icon_rules::look(&now.rules, &path, &name, usual).cloned().unwrap_or_default();
        IconPanel {
            title: format!("Icon for {}", name),
            scopes,
            scope: 0,
            icon: look.icon.unwrap_or(Icon::Builtin(usual)),
            color: look.color,
            usual,
            pictures: own_pictures(),
        }
    }

    /// With room for `room` pixels: everything well apart, or in a small
    /// window closer together, with as many of the pictures as fit.
    fn layout(&self, room: i32) -> Layout {
        let lines = |n: usize| (n as i32 + PER_LINE - 1) / PER_LINE;
        let scopes = self.scopes.len() as i32;
        let icons_y = 40 + scopes * 22 + 8;
        let pictures_y = icons_y + lines(ICONS.len()) * 40 + 4;
        // A line of text where there are no pictures yet.
        let colors_y = pictures_y + if self.pictures.is_empty() { 24 } else { lines(self.pictures.len()) * 40 + 6 };
        let full = Layout {
            title_y: 14, scopes_y: 40, scope_h: 22, icons_y, cell: 40, icon: 32,
            pictures_y: Some(pictures_y), pictures: self.pictures.len(),
            colors_y, color_h: 22, height: colors_y + COLORS_H + BUTTONS_H,
        };
        if full.height <= room { return full; }
        let icons_y = 26 + scopes * 18 + 3;
        let rest = icons_y + 3 + 24 + 40;
        let shown = lines(ICONS.len() + self.pictures.len()).min((room - rest) / 27).max(lines(ICONS.len()));
        let colors_y = icons_y + shown * 27 + 3;
        Layout {
            title_y: 8, scopes_y: 26, scope_h: 18, icons_y, cell: 27, icon: 24,
            pictures_y: None, pictures: self.pictures.len().min((shown * PER_LINE) as usize - ICONS.len()),
            colors_y, color_h: 18, height: colors_y + 24 + 40,
        }
    }

    /// The panel's height, where there's room for `room`.
    pub fn height(&self, room: u32) -> u32 {
        self.layout(room as i32).height as u32
    }

    /// How far apart cells are, so that a line of them fits `panel`.
    fn step(panel: Rect, l: &Layout) -> i32 {
        ((panel.w as i32 - 24) / PER_LINE).min(l.cell.max(32))
    }

    fn cell_at(panel: Rect, l: &Layout, y: i32, i: usize) -> Rect {
        let s = Self::step(panel, l);
        Rect::new(panel.x + 12 + (i as i32 % PER_LINE) * s, panel.y + y + (i as i32 / PER_LINE) * l.cell, s as u32 - 2, l.cell as u32 - 2)
    }

    fn icon_cell(panel: Rect, l: &Layout, i: usize) -> Rect {
        Self::cell_at(panel, l, l.icons_y, i)
    }

    fn picture_cell(panel: Rect, l: &Layout, i: usize) -> Rect {
        match l.pictures_y {
            Some(y) => Self::cell_at(panel, l, y, i),
            None => Self::icon_cell(panel, l, ICONS.len() + i),
        }
    }

    fn color_cell(panel: Rect, l: &Layout, i: usize) -> Rect {
        let s = Self::step(panel, l).min(28);
        Rect::new(panel.x + 12 + i as i32 * s, panel.y + l.colors_y, s as u32 - 6, l.color_h as u32)
    }

    fn scope_row(panel: Rect, l: &Layout, i: usize) -> Rect {
        Rect::new(panel.x + 12, panel.y + l.scopes_y + i as i32 * l.scope_h, panel.w - 24, l.scope_h as u32)
    }

    fn tint(&self) -> Option<Color> {
        self.color.map(|(r, g, b)| Color { r, g, b })
    }

    pub fn paint(&self, r: &Renderer, panel: Rect, p: ColorPalette) {
        let l = self.layout(panel.h as i32);
        r.fill_rect(panel, p.surface);
        r.stroke_rect(panel, p.accent);
        r.draw_text(&r.fit_text(&self.title, panel.w as i32 - 32), panel.x + 16, panel.y + l.title_y, p.text_primary);
        for (i, s) in self.scopes.iter().enumerate() {
            let row = Self::scope_row(panel, &l, i);
            let b = Rect::new(row.x + 4, row.y + (l.scope_h - 13) / 2, 13, 13);
            r.stroke_rect(b, if i == self.scope { p.accent } else { p.border });
            if i == self.scope { r.fill_rect(Rect::new(b.x + 3, b.y + 3, 7, 7), p.accent); }
            r.draw_text(&r.fit_text(&s.label, row.w as i32 - 30), row.x + 26, row.y + (l.scope_h - 9) / 2, p.text_primary);
        }
        let cell = |c: Rect, on: bool| {
            if on {
                r.fill_rect(c, p.selection);
                r.stroke_rect(c, p.accent);
            }
            (c.x + (c.w as i32 - l.icon) / 2, c.y + (c.h as i32 - l.icon) / 2)
        };
        for (i, (_, _, kind)) in ICONS.iter().enumerate() {
            let (x, y) = cell(Self::icon_cell(panel, &l, i), self.icon == Icon::Builtin(*kind));
            file_icons::draw_tinted(r, *kind, self.tint(), x, y, l.icon, p);
        }
        for (i, (path, size, mtime)) in self.pictures.iter().take(l.pictures).enumerate() {
            let c = Self::picture_cell(panel, &l, i);
            let (x, y) = cell(c, matches!(&self.icon, Icon::Picture(q) if q == path));
            match crate::gui::thumbs::get(path, *size, *mtime) {
                Some(t) => crate::gui::thumbs::draw_small(&t, x, y, l.icon),
                None => r.stroke_rect(Rect::new(x, y, l.icon as u32, l.icon as u32), p.border),
            }
        }
        if let Some(y) = l.pictures_y.filter(|_| self.pictures.is_empty()) {
            r.draw_text(&r.fit_text("Put pictures in the icons folder in Home to use them here", panel.w as i32 - 32),
                panel.x + 16, panel.y + y + 4, p.text_secondary);
        }
        for (i, c) in COLORS.iter().enumerate() {
            let b = Self::color_cell(panel, &l, i);
            match c {
                Some((cr, g, bl)) => r.fill_rect(b, Color { r: *cr, g: *g, b: *bl }),
                None => {
                    // No colour: a line across.
                    r.fill_rect(b, p.background);
                    for k in 0..b.h as i32 { r.fill_rect(Rect::new(b.x + k * (b.w as i32 - 1) / b.h as i32, b.y + b.h as i32 - 1 - k, 1, 1), p.danger); }
                }
            }
            let on = *c == self.color;
            r.stroke_rect(b, if on { p.text_primary } else { p.border });
            if on { r.stroke_rect(Rect::new(b.x - 2, b.y - 2, b.w + 4, b.h + 4), p.accent); }
        }
        apps::panel_button_paint(r, apps::panel_button(panel, 2), "Usual icon", p.background, p.text_primary, p);
        apps::panel_button_paint(r, apps::panel_button(panel, 1), "Use", p.accent, p.titlebar_text, p);
        apps::panel_button_paint(r, apps::panel_button(panel, 0), "Cancel", p.background, p.text_primary, p);
    }

    /// A click at (x, y). True: the panel is done with.
    pub fn click(&mut self, panel: Rect, x: i32, y: i32) -> bool {
        let l = self.layout(panel.h as i32);
        if let Some(i) = (0..self.scopes.len()).find(|&i| Self::scope_row(panel, &l, i).contains(x, y)) {
            self.scope = i;
        } else if let Some(i) = (0..ICONS.len()).find(|&i| Self::icon_cell(panel, &l, i).contains(x, y)) {
            self.icon = Icon::Builtin(ICONS[i].2);
        } else if let Some(i) = (0..l.pictures).find(|&i| Self::picture_cell(panel, &l, i).contains(x, y)) {
            self.icon = Icon::Picture(self.pictures[i].0.clone());
        } else if let Some(i) = (0..COLORS.len()).find(|&i| Self::color_cell(panel, &l, i).contains(x, y)) {
            self.color = COLORS[i];
        } else if apps::panel_button(panel, 2).contains(x, y) {
            file_prefs::set_icon(self.scopes[self.scope].what.clone(), None);
            return true;
        } else if apps::panel_button(panel, 1).contains(x, y) {
            self.keep();
            return true;
        } else if apps::panel_button(panel, 0).contains(x, y) {
            return true;
        }
        false
    }

    /// A typed key. True: the panel is done with.
    pub fn key(&mut self, ch: char) -> bool {
        match ch {
            '\n' | '\r' => {
                self.keep();
                true
            }
            '\x1b' => true,
            _ => false,
        }
    }

    fn keep(&self) {
        // A picture has its own colours.
        let color = if matches!(self.icon, Icon::Picture(_)) { None } else { self.color };
        // The kind's own icon and colour for a file its kind's rule is for
        // is still said: a wider rule may be in force that it's to win over.
        let icon = (self.icon != Icon::Builtin(self.usual) || color.is_none()).then(|| self.icon.clone());
        file_prefs::set_icon(self.scopes[self.scope].what.clone(), Some(Look { icon, color }));
    }
}

/// The pictures in the user's `icons` folder, by name.
fn own_pictures() -> Vec<(String, u64, i64)> {
    let Some(dir) = recycle::home().map(|h| apps::join_in(&h, "icons")) else { return Vec::new() };
    let mut out: Vec<(String, u64, i64)> = VFS.list_dir(&dir).unwrap_or_default().into_iter()
        .filter(|e| e.file_type != crate::fs::vfs::FileType::Directory && crate::gui::thumbs::is_picture(&e.name))
        .map(|e| (apps::join_in(&dir, &e.name), e.size, e.mtime))
        .collect();
    out.sort_by(|a, b| apps::natural_cmp(&a.0, &b.0));
    out.truncate(MAX_PICTURES);
    out
}
