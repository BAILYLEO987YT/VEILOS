//! Install VEILOS: putting the running system on another disk, or updating
//! the VEILOS on one, in a window (sys::install does the work; `INSTALL` and
//! `UPDATE` in the terminal are the same). Administrators only.
//!
//! - Choose: every disk but the one VEILOS is running from (that one isn't
//!   offered, and sys::install refuses it), with its model, size, how it is
//!   connected and what is on it. One that can't be used says why.
//! - Confirm: erasing lists what will be lost and takes a tick in a box that
//!   names the disk; Back has the keyboard first. Updating says what is
//!   replaced and what stays.
//! - Progress: what it is doing, and how far. Closing the window doesn't
//!   stop it (a notification says how it ended); a restart waits for it
//!   (gui::session_end).
//! - The end: what to do next and Restart, or what went wrong and what state
//!   the disk is in.
//!
//! Clicks and keys only record what is wanted: reading the disks and
//! starting happen in `tick`, from the desktop loop.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gui::desktop::{NotifCategory, DESKTOP_WM};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::sys::install::{self, Job, Progress, Target};
use crate::userland::apps::{ScrollArea, Scrollable, BAR_W};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Choose,
    Confirm(Job),
}

/// Everything that can be pressed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Refresh,
    Update,
    Install,
    Tick,
    Back,
    Go,
    Cancel,
    Restart,
    Close,
    Disks,
}

struct Placed {
    button: Button,
    rect: Rect,
    label: String,
    enabled: bool,
}

enum Want {
    Refresh,
    Start(Job),
    Forget,
}

pub struct Installer {
    pub window_id: u32,
    page: Page,
    targets: Vec<Target>,
    /// Disks not offered, and why.
    left_out: Vec<String>,
    /// Why nothing can be installed at all.
    problem: Option<String>,
    picked: Option<usize>,
    ticked: bool,
    /// Why the job asked for didn't start.
    refused: Option<String>,
    /// The button the keyboard is on (an index into `buttons`), or
    /// `NOWHERE` until Tab.
    focus: usize,
    progress: Option<Progress>,
    want: Option<Want>,
    top: usize,
    grab: Option<i32>,
}

/// While a job runs: Enter, still held from starting it, mustn't cancel it.
const NOWHERE: usize = usize::MAX;

const PAD: i32 = 16;
const LINE: i32 = 20;
const ROW_H: i32 = 64;
const BUTTON_H: i32 = 28;
/// Lines for a disk's problem, under the list.
const FOOT_LINES: usize = 3;

pub static INSTALLER_POOL: [Mutex<Installer>; 1] = [Mutex::new(Installer::new())];
/// Its window, readable without the lock.
static WINDOW: AtomicU32 = AtomicU32::new(0);
static LAST_TICK: AtomicU64 = AtomicU64::new(0);
/// A job was running at the last tick.
static WAS_BUSY: AtomicBool = AtomicBool::new(false);

pub fn owns(id: u32) -> bool {
    id != 0 && WINDOW.load(Ordering::Acquire) == id
}

/// Open Install VEILOS, or bring it to the front.
pub fn open() {
    let existing = WINDOW.load(Ordering::Acquire);
    let live = existing != 0 && DESKTOP_WM.lock().windows.iter().any(|w| w.id == existing);
    if live {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == existing) {
            if w.state == crate::gui::desktop::WindowState::Minimized {
                w.state = crate::gui::desktop::WindowState::Normal;
            }
            w.dirty = true;
        }
        wm.focus(existing);
        return;
    }
    let id = DESKTOP_WM.lock().open_cascaded("installer", "Install VEILOS", 150, 80, 660, 500, 0);
    WINDOW.store(id, Ordering::Release);
    let mut app = INSTALLER_POOL[0].lock();
    *app = Installer::new();
    app.window_id = id;
    app.refresh();
}

/// From the desktop loop: does what was asked for, and follows a job. True
/// if there is something to draw.
pub fn tick(ms: u64) -> bool {
    let id = WINDOW.load(Ordering::Acquire);
    let busy = install::busy();
    let ended = WAS_BUSY.swap(busy, Ordering::AcqRel) && !busy;
    if id == 0 && !ended {
        return false;
    }
    let open = id != 0 && DESKTOP_WM.lock().windows.iter().any(|w| w.id == id);
    if !open {
        if id != 0 {
            WINDOW.store(0, Ordering::Release);
        }
        if ended {
            if let Some((p, o)) = install::progress().and_then(|p| p.outcome.clone().map(|o| (p, o))) {
                let (kind, title, body) = match (o, p.job) {
                    (Ok(m), Job::Install) => (NotifCategory::Success, "VEILOS is installed", m),
                    (Ok(m), Job::Update) => (NotifCategory::Success, "VEILOS is updated", m),
                    (Err(e), Job::Install) => (NotifCategory::Error, "VEILOS wasn't installed", e),
                    (Err(e), Job::Update) => (NotifCategory::Error, "The update failed", e),
                };
                crate::gui::desktop::notify(kind, title, &capital(&body));
            }
            return true;
        }
        return false;
    }
    let mut app = INSTALLER_POOL[0].lock();
    let mut changed = ended;
    if let Some(want) = app.want.take() {
        match want {
            Want::Refresh => app.refresh(),
            Want::Start(job) => app.begin(job),
            Want::Forget => {
                install::clear_outcome();
                app.refresh();
            }
        }
        changed = true;
    }
    if changed || (busy && ms.saturating_sub(LAST_TICK.load(Ordering::Relaxed)) >= 250) {
        LAST_TICK.store(ms, Ordering::Relaxed);
        let stage = |p: &Option<Progress>| p.as_ref().map(|p| p.outcome.is_some());
        let before = stage(&app.progress);
        app.progress = install::progress();
        if stage(&app.progress) != before {
            // The harmless button, or none while it runs.
            app.focus = if stage(&app.progress) == Some(false) { NOWHERE } else { 0 };
        }
        drop(app);
        if let Some(w) = DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == id) {
            w.dirty = true;
        }
        return true;
    }
    false
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// `text` in lines at most `width` pixels wide, broken at spaces.
fn wrap(r: &Renderer, text: &str, width: i32) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let longer = if line.is_empty() { String::from(word) } else { format!("{} {}", line, word) };
        if !line.is_empty() && r.text_width(&longer) > width {
            out.push(core::mem::replace(&mut line, String::from(word)));
        } else {
            line = longer;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// "D1, WDC WD10EZEX, 931 GiB, SATA".
fn describe(t: &Target) -> String {
    let model = if t.model.is_empty() { String::from("Unnamed disk") } else { t.model.clone() };
    format!("{}: {}, {}, {}", t.name, model, install::size_text(t.bytes), t.bus)
}

impl Installer {
    pub const fn new() -> Self {
        Installer {
            window_id: 0, page: Page::Choose, targets: Vec::new(), left_out: Vec::new(), problem: None,
            picked: None, ticked: false, refused: None, focus: 0, progress: None, want: None, top: 0, grab: None,
        }
    }

    /// Read the disks again.
    fn refresh(&mut self) {
        self.progress = install::progress();
        self.page = Page::Choose;
        self.ticked = false;
        self.refused = None;
        self.focus = 0;
        self.targets.clear();
        self.left_out.clear();
        self.problem = match crate::security::users::authorize(crate::security::users::Action::AdminTask) {
            Err(_) => Some(String::from("Only an administrator can install or update VEILOS. Sign in as one to go on.")),
            Ok(()) => install::source_problem(),
        };
        if self.problem.is_some() || install::busy() {
            self.picked = None;
            return;
        }
        let was = self.picked_name();
        self.targets = install::disks();
        self.left_out = install::left_out();
        self.picked = self.targets.iter().position(|t| Some(&t.name) == was.as_ref());
    }

    fn picked_name(&self) -> Option<String> {
        self.picked().map(|t| t.name.clone())
    }

    fn picked(&self) -> Option<&Target> {
        self.picked.and_then(|p| self.targets.get(p))
    }

    /// Start `job` on the disk picked, if it is still the one shown.
    fn begin(&mut self, job: Job) {
        let result = match self.picked() {
            None => Err(String::from("no disk is chosen")),
            Some(t) if !crate::fs::block::disks().iter().any(|d| Arc::ptr_eq(d, &t.disk) && d.present()) =>
                Err(format!("{} is no longer connected", t.name)),
            Some(t) => crate::security::users::authorize(crate::security::users::Action::AdminTask)
                .map_err(String::from)
                .and_then(|_| if job == Job::Install { install::start(&t.name) } else { install::start_update(&t.name) }),
        };
        self.refused = result.err();
    }

    // -----| where things are |-----

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    fn content(win: Rect) -> Rect {
        Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38))
    }

    /// The buttons on show, in the keyboard's order: the harmless one first.
    fn buttons(&self, win: Rect) -> Vec<Placed> {
        let c = Self::content(win);
        let y = c.y + c.h as i32 - PAD - BUTTON_H;
        let r = Renderer::new(0);
        let mut out: Vec<Placed> = Vec::new();
        let mut right = c.x + c.w as i32 - PAD;
        // From the right edge, the main one first.
        let mut place = |button: Button, label: &str, enabled: bool| {
            let w = r.text_width(label) + 32;
            right -= w;
            out.push(Placed { button, rect: Rect::new(right, y, w as u32, BUTTON_H as u32), label: String::from(label), enabled });
            right -= 8;
        };
        match (&self.progress, self.page) {
            (Some(p), _) => match &p.outcome {
                None => {
                    // An update stopped halfway leaves a VEILOS someone uses
                    // unable to start: not offered. An install's disk is
                    // blank either way.
                    if p.job == Job::Install {
                        place(Button::Cancel, "Cancel", true);
                    }
                }
                Some(Ok(_)) => {
                    place(Button::Restart, "Restart now", true);
                    place(Button::Close, "Close", true);
                }
                Some(Err(_)) => {
                    place(Button::Disks, "Back to the disks", true);
                    place(Button::Close, "Close", true);
                }
            },
            (None, Page::Choose) => {
                if self.problem.is_some() {
                    place(Button::Close, "Close", true);
                } else {
                    let t = self.picked();
                    place(Button::Install, "Erase and install...", t.is_some_and(|t| t.install.is_ok()));
                    place(Button::Update, "Update...", t.is_some_and(|t| matches!(t.update, Some(Ok(())))));
                    place(Button::Refresh, "Refresh", true);
                }
            }
            (None, Page::Confirm(job)) => {
                if job == Job::Install {
                    place(Button::Go, "Erase and install", self.ticked);
                } else {
                    place(Button::Go, "Update", true);
                }
                place(Button::Back, "Back", true);
                if job == Job::Install {
                    if let Some(t) = self.picked() {
                        out.push(Placed {
                            button: Button::Tick,
                            rect: Rect::new(c.x + PAD, y - 40, (c.w as i32 - 2 * PAD) as u32, 24),
                            label: format!("Erase everything on {} ({})", t.name, if t.model.is_empty() { "unnamed disk" } else { &t.model }),
                            enabled: true,
                        });
                    }
                }
            }
        }
        out.reverse();
        // The tick box after Back: Enter there must not tick it.
        if matches!((&self.progress, self.page), (None, Page::Confirm(Job::Install))) && out.len() == 3 {
            out.swap(0, 1);
        }
        out
    }

    // -----| input |-----

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        let buttons = self.buttons(win);
        if let Some(i) = buttons.iter().position(|b| b.rect.contains(x, y)) {
            if buttons[i].enabled {
                self.focus = i;
                self.press(buttons[i].button);
            }
            return;
        }
        if self.progress.is_none() && self.page == Page::Choose {
            let a = self.area(win);
            if x >= win.x + PAD && x < a.right - BAR_W && y >= a.y && y < a.y + a.rows as i32 * ROW_H {
                let row = self.top(a.rows) + ((y - a.y) / ROW_H) as usize;
                if row < self.targets.len() {
                    self.picked = Some(row);
                }
            }
        }
    }

    fn press(&mut self, b: Button) {
        match b {
            Button::Refresh => self.want = Some(Want::Refresh),
            Button::Install | Button::Update => {
                self.page = Page::Confirm(if b == Button::Install { Job::Install } else { Job::Update });
                self.ticked = false;
                self.refused = None;
                self.focus = 0;
            }
            Button::Tick => self.ticked = !self.ticked,
            Button::Back => {
                self.page = Page::Choose;
                self.ticked = false;
                self.refused = None;
                self.focus = 0;
            }
            Button::Go => {
                if let Page::Confirm(job) = self.page {
                    self.want = Some(Want::Start(job));
                }
            }
            Button::Cancel => install::cancel(),
            Button::Restart => crate::gui::session_end::request(crate::gui::session_end::Action::Restart),
            Button::Close => {
                install::clear_outcome();
                DESKTOP_WM.lock().close(self.window_id);
            }
            Button::Disks => self.want = Some(Want::Forget),
        }
    }

    pub fn on_key(&mut self, ch: char) {
        let Some(win) = self.win_rect() else { return };
        let buttons = self.buttons(win);
        match ch {
            '\t' => {
                // To the next one that can be pressed.
                let from = if self.focus == NOWHERE { 0 } else { self.focus + 1 };
                for step in 0..buttons.len() {
                    let i = (from + step) % buttons.len();
                    if buttons[i].enabled {
                        self.focus = i;
                        break;
                    }
                }
            }
            '\n' | '\r' | ' ' => {
                if let Some(b) = buttons.get(self.focus).filter(|b| b.enabled) {
                    self.press(b.button);
                }
            }
            '\x1b' if self.progress.is_none() && self.page != Page::Choose => self.press(Button::Back),
            _ => {}
        }
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        if self.progress.is_some() || self.page != Page::Choose || self.targets.is_empty() {
            return;
        }
        let last = self.targets.len() - 1;
        let to = match key {
            K::ArrowDown => self.picked.map_or(0, |p| (p + 1).min(last)),
            K::ArrowUp => self.picked.map_or(0, |p| p.saturating_sub(1)),
            K::Home => 0,
            K::End => last,
            _ => return,
        };
        self.picked = Some(to);
        if let Some(win) = self.win_rect() {
            let rows = self.area(win).rows;
            if to < self.top {
                self.top = to;
            } else if to >= self.top + rows {
                self.top = to + 1 - rows;
            }
        }
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let c = Self::content(win);
        r.fill_rect(c, p.background);
        let x = c.x + PAD;
        let width = c.w as i32 - 2 * PAD;
        let mut y = c.y + PAD;
        // Lines of text, one after the other.
        let mut say = |text: &str, colour| {
            for line in wrap(&r, text, width) {
                r.draw_text(&line, x, y, colour);
                y += LINE;
            }
            y
        };

        match (&self.progress, self.page) {
            (Some(job), _) => {
                let disk = if job.model.is_empty() { job.disk.clone() } else { format!("{} ({})", job.disk, job.model) };
                match &job.outcome {
                    None => {
                        say(&match job.job {
                            Job::Install => format!("Installing VEILOS on {}", disk),
                            Job::Update => format!("Updating the VEILOS on {}", disk),
                        }, p.text_primary);
                        let by = say(&format!("{}...", job.step), p.text_secondary) + 8;
                        let bar = Rect::new(x, by, width as u32, 14);
                        r.fill_rect(bar, p.surface);
                        // The total is known once the files are counted.
                        let share = if job.total == 0 { 0 } else { (job.done.min(job.total) as u128 * 1000 / job.total as u128) as i32 };
                        r.fill_rect(Rect::new(x, by, (width * share / 1000) as u32, 14), p.accent);
                        r.stroke_rect(bar, p.border);
                        r.draw_text(&format!("{}%", share / 10), x, by + 24, p.text_primary);
                        let note = "Keep the PC on and both disks connected. You can close this window or use VEILOS meanwhile: \
                                    a notification says when it is done.";
                        for (k, line) in wrap(&r, note, width).iter().enumerate() {
                            r.draw_text(line, x, by + 60 + k as i32 * LINE, p.text_secondary);
                        }
                    }
                    Some(Ok(m)) => {
                        say(if job.job == Job::Install { "VEILOS is installed" } else { "VEILOS is updated" }, p.success);
                        say(&capital(m), p.text_primary);
                    }
                    Some(Err(e)) => {
                        say(if job.job == Job::Install { "VEILOS wasn't installed" } else { "The update didn't finish" }, p.danger);
                        say(&capital(e), p.text_primary);
                    }
                }
            }
            (None, Page::Choose) => {
                if let Some(why) = &self.problem {
                    say(&capital(why), p.warning);
                } else {
                    say("Choose a disk for VEILOS. This system is copied to it, with its users, files and settings, \
                         and the PC can then start from it.", p.text_secondary);
                    let a = self.area(win);
                    if self.targets.is_empty() {
                        r.draw_text("There is no other disk. Connect one, then press Refresh.", x, a.y + 12, p.text_primary);
                    }
                    for (k, t) in self.targets.iter().enumerate().skip(self.top(a.rows)).take(a.rows) {
                        let row = Rect::new(x, a.y + (k - self.top(a.rows)) as i32 * ROW_H, (a.right - BAR_W - 4 - x) as u32, ROW_H as u32 - 4);
                        r.fill_rect(row, if self.picked == Some(k) { p.selection } else { p.surface });
                        r.stroke_rect(row, p.border);
                        let w = row.w as i32 - 20;
                        r.draw_text(&r.fit_text(&describe(t), w), row.x + 10, row.y + 6, p.text_primary);
                        r.draw_text(&r.fit_text(&format!("On it: {}", t.contents.join("; ")), w), row.x + 10, row.y + 24, p.text_secondary);
                        let (note, colour) = match (&t.install, &t.update) {
                            (_, Some(Ok(()))) => (String::from("Its VEILOS can be updated, or the disk erased"), p.success),
                            (_, Some(Err(e))) => (format!("Its VEILOS can't be updated: {}", e), p.warning),
                            (Err(e), _) => (capital(e), p.warning),
                            (Ok(()), None) => (String::from("Can be erased for VEILOS"), p.text_secondary),
                        };
                        r.draw_text(&r.fit_text(&note, w), row.x + 10, row.y + 42, colour);
                    }
                    self.draw_bar(&r, a, p.surface, p.border, p.accent);
                    // Why the disk picked can't be used, in full; or the disks
                    // that aren't listed.
                    let why = self.picked().and_then(|t| match (&t.update, &t.install) {
                        (Some(Err(e)), _) | (_, Err(e)) => Some(format!("{}.", capital(e))),
                        _ => None,
                    });
                    let (text, colour) = match why {
                        Some(w) => (w, p.warning),
                        None if self.left_out.is_empty() => (String::new(), p.text_secondary),
                        None => (format!("Not offered: {}.", self.left_out.join("; ")), p.text_secondary),
                    };
                    for (k, line) in wrap(&r, &text, width).iter().take(FOOT_LINES).enumerate() {
                        r.draw_text(line, x, a.y + a.h as i32 + 6 + k as i32 * LINE, colour);
                    }
                }
            }
            (None, Page::Confirm(job)) => {
                if let Some(t) = self.picked() {
                    match job {
                        Job::Install => {
                            say(&format!("Erase {} and install VEILOS on it?", t.name), p.danger);
                            say(&describe(t), p.text_primary);
                            say("Copy what you want to keep somewhere else first. Your other disks aren't changed.", p.text_secondary);
                            let at = say("Everything on this disk will be gone for good:", p.text_primary);
                            // As many as fit above the tick box, then how many more.
                            let foot = c.y + c.h as i32 - PAD - BUTTON_H - 40;
                            let room = ((foot - at) / LINE).max(1) as usize;
                            let show = if t.contents.len() <= room { t.contents.len() } else { room - 1 };
                            for line in t.contents.iter().take(show) {
                                say(&format!("-  {}", line), p.warning);
                            }
                            if show < t.contents.len() {
                                say(&format!("-  and {} more", t.contents.len() - show), p.warning);
                            }
                        }
                        Job::Update => {
                            say(&format!("Update the VEILOS on {}?", t.name), p.text_primary);
                            say(&describe(t), p.text_primary);
                            say("Replaced by this VEILOS's: the bootloader, the kernel, and the system's programs and files.", p.text_secondary);
                            say("Kept as they are: its users, their home folders, settings and Wi-Fi networks.", p.text_secondary);
                            say("Don't turn the PC off while it runs: a disk only partly updated may not start.", p.text_secondary);
                        }
                    }
                    if let Some(why) = &self.refused {
                        say(&format!("It wasn't started: {}.", why.trim_end_matches('.')), p.danger);
                    }
                }
            }
        }

        for (i, b) in self.buttons(win).iter().enumerate() {
            if b.button == Button::Tick {
                let bx = Rect::new(b.rect.x, b.rect.y + 4, 16, 16);
                r.fill_rect(bx, p.surface);
                r.stroke_rect(bx, p.border);
                if self.ticked {
                    r.fill_rect(bx.inset(4), p.accent);
                }
                r.draw_text(&r.fit_text(&b.label, b.rect.w as i32 - 26), b.rect.x + 26, b.rect.y + 5, p.text_primary);
            } else {
                let erases = b.button == Button::Go && self.page == Page::Confirm(Job::Install);
                r.fill_rect(b.rect, if erases && b.enabled { p.danger } else { p.surface });
                r.stroke_rect(b.rect, p.border);
                let colour = if b.enabled { p.text_primary } else { p.text_disabled };
                r.draw_text(&b.label, b.rect.x + (b.rect.w as i32 - r.text_width(&b.label)) / 2, b.rect.y + 7, colour);
            }
            if i == self.focus {
                r.draw_focus_ring(b.rect);
            }
        }
    }
}

impl Scrollable for Installer {
    fn window_id(&self) -> u32 { self.window_id }
    /// The list of disks: below two lines of text, above `FOOT_LINES` and
    /// the buttons.
    fn area(&self, win: Rect) -> ScrollArea {
        let c = Self::content(win);
        let y = c.y + PAD + 2 * LINE + 8;
        let bottom = c.y + c.h as i32 - PAD - BUTTON_H - FOOT_LINES as i32 * LINE - 14;
        let h = (bottom - y).max(ROW_H);
        // Whole rows, so the foot follows the last one.
        let rows = (h / ROW_H).max(1);
        ScrollArea { right: c.x + c.w as i32 - PAD, y, h: (rows * ROW_H) as u32, rows: rows as usize }
    }
    fn total(&self) -> usize {
        if self.progress.is_none() && self.page == Page::Choose { self.targets.len() } else { 0 }
    }
    fn raw_top(&self) -> usize { self.top }
    fn set_top(&mut self, top: usize, _max: usize) { self.top = top; }
    fn grab(&self) -> Option<i32> { self.grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.grab = grab; }
}
