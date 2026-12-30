//! The recovery screen. It runs in kernel_main, before the desktop, any
//! display or network driver and any file but the boot record has been
//! touched: characters from the kernel's own font, straight on the
//! framebuffer the firmware set up, in whatever pixel format it has.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use pc_keyboard::{DecodedKey, HandleControl, KeyCode, Keyboard, ScancodeSet1};

use super::repair::{self, Admin};
use super::state::Record;
use crate::gfx::vga_buffer::{self, FirmwareFb};
use crate::sys::keyboard_layout;

const BG: u32 = 0x0F1A2B;
const TEXT: u32 = 0xE8EEF8;
const DIM: u32 = 0x93A4BE;
const BAR: u32 = 0x3B6FE0;
const WARN: u32 = 0xF0B428;

/// A character cell, in font pixels.
const CELL_W: usize = 8;
const CELL_H: usize = 11;
/// Columns the text is laid out for.
const WANT_COLS: usize = 64;

/// Signed in here and no key pressed for this long: signed out.
const IDLE_MS: u64 = 5 * 60 * 1000;

#[derive(Clone, Copy, Debug)]
pub enum Why {
    /// F8.
    Key,
    /// This many starts in a row failed.
    Failed(u32),
    /// Safe mode itself didn't start.
    SafeFailed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Up,
    Down,
    Enter,
    Esc,
    Back,
    Tab,
    Layout,
    Char(char),
}

struct Screen {
    fb: FirmwareFb,
    scale: usize,
    left: usize,
    cols: usize,
    rows: usize,
    keys: Keyboard<keyboard_layout::Active, ScancodeSet1>,
    /// The row the next line goes on.
    row: usize,
    last_key: u64,
}

impl Screen {
    fn new(fb: FirmwareFb) -> Screen {
        let scale = (fb.width / (WANT_COLS * CELL_W)).clamp(1, 6);
        let cols = (fb.width / (scale * CELL_W)).min(WANT_COLS + 16);
        Screen {
            fb,
            scale,
            left: (fb.width - cols * scale * CELL_W) / 2,
            cols,
            rows: fb.height / (scale * CELL_H),
            keys: Keyboard::new(ScancodeSet1::new(), keyboard_layout::Active, HandleControl::Ignore),
            row: 0,
            last_key: crate::arch::time::now_ms(),
        }
    }

    fn fill(&self, x: usize, y: usize, w: usize, h: usize, c: u32) {
        for py in y..y + h {
            for px in x..x + w {
                vga_buffer::put_pixel(&self.fb, px, py, c);
            }
        }
    }

    fn text(&self, col: usize, row: usize, s: &str, c: u32) {
        let (cw, ch) = (CELL_W * self.scale, CELL_H * self.scale);
        for (i, chr) in s.chars().take(self.cols.saturating_sub(col)).enumerate() {
            let glyph = crate::gui::ui::glyph(if chr.is_ascii() { chr } else { '?' });
            for (dy, bits) in glyph.iter().enumerate() {
                for dx in (0..8).filter(|dx| bits & (0x80 >> dx) != 0) {
                    self.fill(self.left + (col + i) * cw + dx * self.scale, row * ch + (dy + 1) * self.scale, self.scale, self.scale, c);
                }
            }
        }
    }

    fn begin(&mut self, title: &str) {
        self.fill(0, 0, self.fb.width, self.fb.height, BG);
        self.fill(0, 0, self.fb.width, 3 * CELL_H * self.scale, 0x182844);
        self.text(2, 1, title, TEXT);
        self.row = 4;
    }

    /// A line, broken at spaces where it is too long.
    fn line(&mut self, s: &str, c: u32) {
        let room = self.cols - 4;
        for part in s.split('\n') {
            let mut line = String::new();
            for word in part.split(' ') {
                let mut word = word;
                if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > room {
                    self.put(&core::mem::take(&mut line), c);
                }
                while word.chars().count() > room {
                    let at = word.char_indices().nth(room).map_or(word.len(), |(i, _)| i);
                    self.put(&word[..at], c);
                    word = &word[at..];
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            self.put(&line, c);
        }
    }

    fn put(&mut self, s: &str, c: u32) {
        if self.row + 2 < self.rows {
            self.text(2, self.row, s, c);
        }
        self.row += 1;
    }

    fn item(&mut self, s: &str, chosen: bool) {
        let (cw, ch) = (CELL_W * self.scale, CELL_H * self.scale);
        if chosen && self.row + 2 < self.rows {
            self.fill(self.left + cw, self.row * ch, (self.cols - 2) * cw, ch, BAR);
        }
        self.put(s, TEXT);
    }

    fn foot(&self, s: &str) {
        self.text(2, self.rows - 1, s, DIM);
    }

    /// Wait for a key. None: idle for IDLE_MS.
    fn key(&mut self) -> Option<Key> {
        loop {
            // USB keyboards put their keys in the same queue. As in power.rs,
            // with interrupts off: the timer's poll takes the same lock.
            x86_64::instructions::interrupts::without_interrupts(crate::drivers::usb::poll);
            let now = crate::arch::time::now_ms();
            // The sign-in delays go by TICKS, which the slow boot timer may
            // not be moving yet.
            crate::arch::interrupts::TICKS.fetch_max(now, core::sync::atomic::Ordering::Relaxed);
            if crate::sys::power::take_button_press() {
                shut_down();
            }
            if let Some(b) = crate::task::keyboard::pop_scancode() {
                self.last_key = now;
                let Some(e) = self.keys.add_byte(b).ok().flatten() else { continue };
                let code = e.code;
                let key = match self.keys.process_keyevent(e) {
                    Some(DecodedKey::RawKey(k)) => match k {
                        KeyCode::ArrowUp => Key::Up,
                        KeyCode::ArrowDown => Key::Down,
                        KeyCode::F4 => Key::Layout,
                        _ => continue,
                    },
                    Some(DecodedKey::Unicode(c)) => match c {
                        '\n' | '\r' => Key::Enter,
                        '\x1b' => Key::Esc,
                        '\x08' => Key::Back,
                        '\t' => Key::Tab,
                        c if c.is_control() => continue,
                        // Dead keys, as at the sign-in screen: a password
                        // can hold the letters they make.
                        c => match keyboard_layout::typed(code, c).1 {
                            Some(c) => Key::Char(c),
                            None => continue,
                        },
                    },
                    None => continue,
                };
                return Some(key);
            }
            if now.saturating_sub(self.last_key) >= IDLE_MS {
                self.last_key = now;
                return None;
            }
            crate::arch::time::delay_ms(5);
        }
    }

    /// Show `lines` and wait for Enter or Esc.
    fn message(&mut self, title: &str, lines: &[(&str, u32)]) {
        self.begin(title);
        for (s, c) in lines {
            self.line(s, *c);
            self.row += 1;
        }
        self.foot("Enter: back");
        while !matches!(self.key(), Some(Key::Enter | Key::Esc)) {}
    }
}

/// The recovery screen, until a way of starting is chosen: the mode to start
/// in. None: there is no framebuffer to show it on.
pub fn run(why: Why, record: &Record) -> Option<u8> {
    let fb = vga_buffer::firmware_framebuffer()?;
    vga_buffer::stop_drawing();
    // The queue keys go in; main.rs sets it up much later.
    crate::task::keyboard::initialize();
    let mut s = Screen::new(fb);
    let mode = menu(&mut s, why, record);
    vga_buffer::resume_drawing();
    Some(mode)
}

fn menu(s: &mut Screen, why: Why, record: &Record) -> u8 {
    let mut items: Vec<String> = [
        "Start VEILOS normally",
        "Start in safe mode",
        "Start in safe mode with networking",
        "Why VEILOS didn't start",
        "Turn a driver off or on (administrators)",
        "Put default settings files back (administrators)",
        "Restart",
        "Shut down",
    ].map(String::from).into();
    // This is a test build. No sign-in: whoever restarts the PC a few times
    // while it starts goes back too (sys/update).
    const BACK: usize = 8;
    if let Some(p) = crate::sys::update::previous() {
        items.push(format!("Go back to VEILOS {}, from before this test build", p));
    }
    let mut at = if matches!(why, Why::Key) { 0 } else if items.len() > BACK { BACK } else { 1 };
    loop {
        s.begin("VEILOS RECOVERY");
        match why {
            Why::Key => s.line("F8 was pressed while VEILOS was starting.", TEXT),
            Why::Failed(n) => {
                s.line(&format!("VEILOS didn't get to a working desktop the last {} times it started.", n), WARN);
                if let Some(f) = record.failures.first() {
                    s.line(&format!("Last time: {}", f.what), DIM);
                }
            }
            Why::SafeFailed => s.line("Safe mode didn't start last time.", WARN),
        }
        s.row += 1;
        for (i, item) in items.iter().enumerate() {
            s.item(&format!("{}  {}", i + 1, item), i == at);
        }
        s.row += 1;
        s.line(match at {
            0 => "Everything as usual.",
            1 | 2 => "Only what VEILOS needs: the firmware's picture, the built-in desktop and theme, no Windows drivers and no scripts of yours. Your files and accounts are as always. For this start only.",
            3 => "The last failed starts and the last crash.",
            4 => "A driver turned off isn't started until it is turned on again.",
            5 => "Your files are copied to a folder first.",
            BACK => "Your files, programs and settings stay. The PC restarts.",
            _ => "",
        }, DIM);
        s.foot(&format!("Up/Down or 1-{}: choose   Enter: go", items.len()));
        let go = match s.key() {
            Some(Key::Up) => { at = (at + items.len() - 1) % items.len(); false }
            Some(Key::Down | Key::Tab) => { at = (at + 1) % items.len(); false }
            Some(Key::Char(c)) => match c.to_digit(10) {
                Some(d) if (1..=items.len()).contains(&(d as usize)) => { at = d as usize - 1; false }
                _ => false,
            },
            Some(Key::Enter) => true,
            _ => false,
        };
        if !go {
            continue;
        }
        match at {
            0 => return super::NORMAL,
            1 => return super::SAFE,
            2 => return super::SAFE_NETWORK,
            3 => reasons(s, record),
            4 => {
                if let Some(admin) = sign_in(s) {
                    drivers(s, &admin);
                }
            }
            5 => {
                if let Some(admin) = sign_in(s) {
                    defaults(s, &admin);
                }
            }
            6 => restart(),
            BACK => match crate::sys::update::go_back() {
                Ok(_) => restart(),
                Err(e) => s.message("GO BACK", &[(&e, WARN)]),
            },
            _ => {
                shut_down();
                s.message("SHUT DOWN", &[("This PC can't be turned off from here. Hold its power button.", WARN)]);
            }
        }
    }
}

fn restart() -> ! {
    crate::serial_println!("[RECOVERY] restart");
    super::close_disks();
    crate::sys::power::reset(crate::sys::power::Method::Any)
}

/// Power off; returns if the PC can't.
fn shut_down() {
    crate::serial_println!("[RECOVERY] shut down");
    super::close_disks();
    crate::sys::power::acpi_power_off();
}

/// Why it failed. Anyone can read this without signing in, so it shows no
/// more of a crash report than the crash screen did.
fn reasons(s: &mut Screen, record: &Record) {
    s.begin("WHY VEILOS DIDN'T START");
    if record.failures.is_empty() {
        s.line("No failed starts are recorded.", TEXT);
    } else {
        s.line("Failed starts, newest first (the clock chip's time):", DIM);
        s.row += 1;
    }
    for f in &record.failures {
        s.line(&format!("{}  build {}", f.when, f.build), DIM);
        s.line(&f.what, TEXT);
        s.row += 1;
    }
    if let Some(c) = repair::newest_crash() {
        s.row += 1;
        s.line("The last crash report:", DIM);
        s.line(&c.head, TEXT);
        s.row += 1;
        s.line("All of it is in Logs, under Crash reports, once VEILOS has started.", DIM);
    }
    s.foot("Enter: back");
    while !matches!(s.key(), Some(Key::Enter | Key::Esc)) {}
}

/// What was typed, wiped when dropped.
struct Typed(String);

impl Drop for Typed {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8.
        unsafe { self.0.as_bytes_mut().fill(0) };
    }
}

/// An administrator signs in; None: they gave up.
fn sign_in(s: &mut Screen) -> Option<Admin> {
    // Only now: a sign-in needs the keyboard layouts and the time zone (for
    // the security log), and nothing before it reads a settings file.
    keyboard_layout::load();
    crate::sys::timezone::load();
    const STEPS_MAX: usize = 4;
    // Whole passwords fit without the buffer moving (and leaving a copy).
    let field = || Typed(String::with_capacity(4 * crate::security::users::PASSWORD_MAX));
    let mut fields: Vec<Typed> = Vec::with_capacity(1 + STEPS_MAX);
    fields.push(field());
    fields.push(field());
    let mut at = 0;
    let mut error = String::new();
    loop {
        s.begin("ADMINISTRATOR SIGN-IN");
        s.line("This changes the system, so an administrator has to sign in.", TEXT);
        s.row += 1;
        for (i, f) in fields.iter().enumerate() {
            let label = match i {
                0 => String::from("Username"),
                1 => String::from("Password or PIN"),
                n => format!("Sign-in step {}", n),
            };
            let shown: String = if i == 0 { f.0.clone() } else { f.0.chars().map(|_| '*').collect() };
            let room = s.cols - 26;
            let skip = shown.chars().count().saturating_sub(room);
            let shown: String = shown.chars().skip(skip).collect();
            s.item(&format!("{:<17} {}{}", label, shown, if i == at { "_" } else { "" }), i == at);
            s.row += 1;
        }
        s.line(&format!("Keyboard: {}{}", keyboard_layout::info().name,
            if keyboard_layout::list().len() > 1 { " (F4 to change)" } else { "" }), DIM);
        if fields.len() <= STEPS_MAX {
            s.line("An account with more than one sign-in step: Down in the last field adds one.", DIM);
        }
        if !error.is_empty() {
            s.row += 1;
            s.line(&error, WARN);
        }
        s.foot("Tab: next field   Enter: sign in   Esc: back");
        match s.key()? {
            Key::Esc => return None,
            Key::Layout => {
                keyboard_layout::next();
            }
            Key::Tab => at = (at + 1) % fields.len(),
            Key::Up => at = at.saturating_sub(1),
            Key::Down if at + 1 < fields.len() => at += 1,
            Key::Down if fields.len() <= STEPS_MAX => {
                fields.push(field());
                at += 1;
            }
            Key::Down => {}
            Key::Back => {
                fields[at].0.pop();
            }
            Key::Char(c) => {
                if fields[at].0.chars().count() < crate::security::users::PASSWORD_MAX {
                    fields[at].0.push(c);
                }
            }
            Key::Enter if at == 0 => at = 1,
            Key::Enter => {
                s.foot("Checking...                                          ");
                let secrets: Vec<&str> = fields[1..].iter().map(|f| f.0.as_str()).collect();
                match Admin::sign_in(fields[0].0.trim(), &secrets) {
                    Ok(a) => return Some(a),
                    Err(e) => error = e,
                }
                for f in fields[1..].iter_mut() {
                    *f = field();
                }
                at = 1;
            }
        }
    }
}

fn drivers(s: &mut Screen, admin: &Admin) {
    let mut at = 0;
    let mut said = String::new();
    loop {
        let list = repair::drivers();
        s.begin("DRIVERS");
        if list.is_empty() {
            s.line("There is no driver here that can be turned off.", TEXT);
        }
        for (i, d) in list.iter().enumerate() {
            s.item(&format!("[{}] {}: {}", if d.off { "off" } else { "on " }, d.name, d.about), i == at);
        }
        s.row += 1;
        s.line("The disk and USB drivers can't be turned off: VEILOS starts from them.", DIM);
        if !said.is_empty() {
            s.row += 1;
            s.line(&said, WARN);
        }
        s.foot("Up/Down: choose   Space: off or on   Esc: done");
        match s.key() {
            None | Some(Key::Esc) => return,
            Some(Key::Up) if !list.is_empty() => at = (at + list.len() - 1) % list.len(),
            Some(Key::Down | Key::Tab) if !list.is_empty() => at = (at + 1) % list.len(),
            Some(Key::Char(' ') | Key::Enter) => {
                if let Some(d) = list.get(at) {
                    said = match repair::set_driver(admin, d.kind, &d.name, !d.off) {
                        Ok(()) => format!("{} is now {}.", d.name, if d.off { "on" } else { "off" }),
                        Err(e) => e,
                    };
                }
            }
            _ => {}
        }
    }
}

fn defaults(s: &mut Screen, admin: &Admin) {
    let list = repair::settings_files();
    // The scripts that differ from the shipped ones: what usually breaks a
    // desktop. The rest are only offered.
    let mut picked: Vec<bool> = list.iter().map(|f| f.changed && repair::shipped(f.path).is_some()).collect();
    let mut at = 0;
    loop {
        s.begin("DEFAULT SETTINGS FILES");
        s.line("Marked files go back to how VEILOS ships them. Copies of yours are kept in a folder in /etc/recovery.", TEXT);
        s.row += 1;
        for (i, f) in list.iter().enumerate() {
            s.item(&format!("[{}] {:<26} {}{}", if picked[i] { 'x' } else { ' ' }, f.path, f.about,
                if f.changed { "" } else { " (default now)" }), i == at);
        }
        s.foot("Space: mark   Enter: put the marked files back   Esc: back");
        match s.key() {
            None | Some(Key::Esc) => return,
            Some(Key::Up) => at = (at + list.len() - 1) % list.len(),
            Some(Key::Down | Key::Tab) => at = (at + 1) % list.len(),
            Some(Key::Char(' ')) => picked[at] = !picked[at] && list[at].changed,
            Some(Key::Enter) => {
                let paths: Vec<&'static str> = list.iter().zip(&picked).filter(|(_, p)| **p).map(|(f, _)| f.path).collect();
                if paths.is_empty() {
                    s.message("DEFAULT SETTINGS FILES", &[("No file is marked, so nothing was changed.", TEXT)]);
                    continue;
                }
                match repair::restore(admin, &paths) {
                    Ok(folder) => s.message("DEFAULT SETTINGS FILES", &[
                        (&format!("{} file(s) are back to their defaults.", paths.len()), TEXT),
                        (&format!("Yours are in {}", folder), TEXT),
                    ]),
                    Err(e) => s.message("DEFAULT SETTINGS FILES", &[(&e, WARN)]),
                }
                return;
            }
            _ => {}
        }
    }
}
