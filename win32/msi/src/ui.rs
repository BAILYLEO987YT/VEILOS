//! What a person sees of an installation. The package's own windows (its
//! Dialog tables) aren't shown: it's asked whether to install, how far it is,
//! and said how it ended.

use alloc::string::{String, ToString};

use core::cell::{Cell, RefCell};

use crate::win::wide;

#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    /// Nothing is shown.
    None,
    /// How far it is, and nothing's asked.
    Basic,
    Full,
}

pub struct Ui {
    pub level: Level,
    title: RefCell<String>,
    window: Cell<u64>,
    label: Cell<u64>,
    bar: Cell<u64>,
    cancel: Cell<bool>,
    shown: Cell<u32>,
    at: Cell<u32>,
    /// What part of the bar the action at hand has.
    span: Cell<(u32, u32)>,
    /// What went wrong first.
    pub why: RefCell<String>,
}

#[repr(C)]
struct Class {
    style: u32,
    procedure: unsafe extern "system" fn(u64, u32, u64, i64) -> i64,
    extra: [i32; 2],
    instance: u64,
    icon: u64,
    cursor: u64,
    brush: u64,
    menu: *const u16,
    name: *const u16,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MessageBoxW(window: u64, text: *const u16, title: *const u16, kind: u32) -> i32;
    fn RegisterClassW(class: *const Class) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u64, id: u64, instance: u64, param: u64) -> u64;
    fn DestroyWindow(window: u64) -> i32;
    fn DefWindowProcW(window: u64, message: u32, w: u64, l: i64) -> i64;
    fn PeekMessageW(message: *mut [u64; 6], window: u64, first: u32, last: u32, remove: u32) -> i32;
    fn IsDialogMessageW(window: u64, message: *mut [u64; 6]) -> i32;
    fn TranslateMessage(message: *const [u64; 6]) -> i32;
    fn DispatchMessageW(message: *const [u64; 6]) -> i64;
    fn SendMessageW(window: u64, message: u32, w: u64, l: i64) -> i64;
    fn SendMessageTimeoutW(window: u64, message: u32, w: u64, l: *const u16, flags: u32, ms: u32, result: *mut u64) -> i64;
    fn SetWindowTextW(window: u64, text: *const u16) -> i32;
    fn SetWindowLongPtrW(window: u64, index: i32, value: i64) -> i64;
    fn GetWindowLongPtrW(window: u64, index: i32) -> i64;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SystemParametersInfoW(what: u32, n: u32, data: *mut u8, flags: u32) -> i32;
    fn LoadCursorW(instance: u64, name: usize) -> u64;
    fn EnableWindow(window: u64, on: i32) -> i32;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
    fn GetModuleHandleW(name: *const u16) -> u64;
}
#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFontIndirectW(font: *const u8) -> u64;
}
#[link(name = "comctl32", kind = "raw-dylib")]
unsafe extern "system" {
    fn InitCommonControls();
}

const USER_DATA: i32 = -21;
/// The bar goes to this.
const WHOLE: u32 = 1000;

/// The window asks to stop: its button, Escape, or its X.
unsafe extern "system" fn procedure(window: u64, message: u32, w: u64, l: i64) -> i64 {
    const WM_CLOSE: u32 = 0x10;
    const WM_COMMAND: u32 = 0x111;
    if message == WM_CLOSE || message == WM_COMMAND && w as u16 == 2 {
        let ui = unsafe { GetWindowLongPtrW(window, USER_DATA) } as *const Ui;
        if let Some(ui) = unsafe { ui.as_ref() } {
            ui.cancel.set(true);
            unsafe { EnableWindow(l as u64, 0) };
        }
        return 0;
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

impl Ui {
    pub fn new(level: Level) -> Ui {
        Ui {
            level, title: RefCell::new("Windows Installer".to_string()), window: Cell::new(0), label: Cell::new(0), bar: Cell::new(0), cancel: Cell::new(false),
            shown: Cell::new(0), at: Cell::new(0), span: Cell::new((0, 0)), why: RefCell::new(String::new()),
        }
    }

    pub fn name(&self, title: &str) {
        self.title.replace(title.to_string());
    }

    /// Ask; 1 is OK, 2 cancel, 6 yes, 7 no.
    pub fn ask(&self, text: &str, kind: u32) -> i32 {
        let title = wide(&self.title.borrow());
        unsafe { MessageBoxW(self.window.get(), wide(text).as_ptr(), title.as_ptr(), kind) }
    }

    /// Something went wrong: kept, to be said once at the end.
    pub fn problem(&self, why: &str) {
        let mut w = self.why.borrow_mut();
        if w.is_empty() {
            *w = why.to_string();
        }
    }

    /// Show how far it is from now on. (`self` stays where it is: it's in an
    /// Rc.)
    pub fn open(&self, text: &str) {
        if self.level == Level::None || self.window.get() != 0 {
            return;
        }
        unsafe {
            InitCommonControls();
            let instance = GetModuleHandleW(core::ptr::null());
            let name = wide("VeilosInstaller");
            let class = Class { style: 3, procedure, extra: [0; 2], instance, icon: 0, cursor: LoadCursorW(0, 32512), brush: 16, menu: core::ptr::null(), name: name.as_ptr() };
            RegisterClassW(&class);
            let (w, h) = (420, 150);
            let (x, y) = ((GetSystemMetrics(0) - w) / 2, (GetSystemMetrics(1) - h) / 3);
            // A caption and a menu with Close.
            let window = CreateWindowExW(0x0001_0000, name.as_ptr(), wide(&self.title.borrow()).as_ptr(), 0x10C8_0000, x, y, w, h, 0, 0, instance, 0);
            SetWindowLongPtrW(window, USER_DATA, self as *const Ui as i64);
            // NONCLIENTMETRICS: the message boxes' font is at its end.
            let mut metrics = [0u8; 504];
            metrics[..4].copy_from_slice(&504u32.to_le_bytes());
            SystemParametersInfoW(0x29, 504, metrics.as_mut_ptr(), 0);
            let font = CreateFontIndirectW(metrics.as_ptr().add(408));
            let child = |class: &str, text: &str, style: u32, x, y, w, h, id| {
                let c = CreateWindowExW(0, wide(class).as_ptr(), wide(text).as_ptr(), 0x5000_0000 | style, x, y, w, h, window, id, instance, 0);
                SendMessageW(c, 0x30, font, 1);
                c
            };
            self.label.set(child("Static", text, 0x4000, 16, 14, 380, 20, 0));
            self.bar.set(child("msctls_progress32", "", 0, 16, 42, 380, 18, 0));
            child("Button", "Cancel", 0x1_0000, 306, 74, 90, 26, 2);
            SendMessageW(self.bar.get(), 0x406, 0, WHOLE as i64);
            self.window.set(window);
        }
        self.pump();
    }

    pub fn close(&self) {
        let w = self.window.replace(0);
        if w != 0 {
            unsafe { DestroyWindow(w) };
        }
    }

    /// Let the window draw and be clicked.
    fn pump(&self) {
        let w = self.window.get();
        if w == 0 {
            return;
        }
        let mut m = [0u64; 6];
        unsafe {
            while PeekMessageW(&mut m, 0, 0, 0, 1) != 0 {
                if IsDialogMessageW(w, &mut m) == 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
    }

    pub fn cancelled(&self) -> bool {
        self.pump();
        self.cancel.get()
    }

    pub fn doing(&self, text: &str) {
        if self.window.get() != 0 && !text.is_empty() {
            unsafe { SetWindowTextW(self.label.get(), wide(text).as_ptr()) };
            self.pump();
        }
    }

    fn show(&self, at: u32) {
        // (Never back, and not more often than can be seen.)
        let now = unsafe { GetTickCount() };
        if self.window.get() == 0 || at <= self.at.get() || at < WHOLE && now.wrapping_sub(self.shown.get()) < 40 {
            return;
        }
        self.at.set(at);
        self.shown.set(now);
        unsafe { SendMessageW(self.bar.get(), 0x402, at as u64, 0) };
        self.pump();
    }

    /// An action begins that has this part of the bar, of `total`.
    pub fn step(&self, from: usize, to: usize, total: usize) {
        let edge = |i: usize| (i * WHOLE as usize / total.max(1)) as u32;
        self.span.set((edge(from), edge(to)));
        self.show(edge(from));
    }

    /// So much of the action at hand is done.
    pub fn part(&self, done: u64, total: u64) {
        let (a, b) = self.span.get();
        self.show(a + ((b - a) as u64 * done.min(total) / total.max(1)) as u32);
    }
}

/// Tell the programs that are running that environment variables changed.
pub fn environment_changed() {
    let mut r = 0;
    unsafe { SendMessageTimeoutW(0xFFFF, 0x1A, 0, wide("Environment").as_ptr(), 2, 1000, &mut r) };
}

