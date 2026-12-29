// =====================================================================
// -----| Ending a session: sign-out, shut down, restart |-----
// =====================================================================
//
// As on Windows, programs are asked before the session ends, and can say no:
//
//   1. Each Windows program's top-level window gets WM_QUERYENDSESSION, one
//      at a time (lParam ENDSESSION_LOGOFF when signing out). A program with
//      unsaved work asks the user here (Notepad: "Save changes?"), and
//      answers FALSE to stop it (Cancel). The answer comes back through
//      user32 (nt::user::ask / VEIL_USER_REPLY).
//   2. A program that doesn't answer in HUNG_MS shows the bar at the top of
//      the screen: "Waiting for <window>", with "<Sign out> anyway" and
//      "Cancel" (Windows' "This app is preventing ..." screen).
//   3. Once all have agreed (or the user chose "anyway"), the ones that
//      agreed get WM_ENDSESSION(TRUE), and console programs that don't use
//      user32 or gdi32 get CTRL_LOGOFF_EVENT / CTRL_SHUTDOWN_EVENT (kernel32
//      runs their handlers, then they exit). Up to END_MS is given for that.
//   4. Then the session ends: sign_out() ends what is still running, or the
//      machine powers off or restarts (both save first).
//
// Then each Text Editor with unsaved changes asks "Save changes to X?" in
// its window, one at a time, while the bar waits for it: Save or Don't save
// closes it and the session goes on; Cancel there cancels the session.
//
// A file copy or move under way (gui::file_ops) holds it up too, after the
// programs have answered: "Waiting for a file copy to finish", with
// "<Sign out> anyway", which cancels the copy (the file half written is
// deleted), and Cancel. From the lock screen the copy is cancelled.
//
// A request from the login or lock screen (nobody can answer a program's
// prompt there) still asks, but a program that hasn't answered within
// HUNG_MS, or says no, doesn't stop it: as Windows forces a shutdown chosen
// from the lock screen.
//
// Requests are only recorded here (request() is called from click handlers
// that may run in the timer interrupt): the work is done by tick(), from the
// desktop loop.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use spin::Mutex;

use crate::gui::gui_toolkit::{Rect, Renderer};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    SignOut,
    Shutdown,
    Restart,
}

impl Action {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Action::SignOut),
            2 => Some(Action::Shutdown),
            3 => Some(Action::Restart),
            _ => None,
        }
    }
    fn code(self) -> u8 {
        match self {
            Action::SignOut => 1,
            Action::Shutdown => 2,
            Action::Restart => 3,
        }
    }
    /// "Signing out", for the bar.
    fn doing(self) -> &'static str {
        match self {
            Action::SignOut => "Signing out",
            Action::Shutdown => "Shutting down",
            Action::Restart => "Restarting",
        }
    }
    /// "Sign out anyway"'s first words.
    fn verb(self) -> &'static str {
        match self {
            Action::SignOut => "Sign out",
            Action::Shutdown => "Shut down",
            Action::Restart => "Restart",
        }
    }
}

const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
/// lParam of both: the user is signing out (not the machine shutting down).
const ENDSESSION_LOGOFF: u64 = 0x8000_0000;
const CTRL_LOGOFF_EVENT: u32 = 5;
const CTRL_SHUTDOWN_EVENT: u32 = 6;

/// A program that takes longer than this to answer is shown as holding the
/// session up (Windows' HungAppTimeout).
const HUNG_MS: u64 = 5000;
/// How long programs get to finish after WM_ENDSESSION / the console event
/// (Windows' WaitToKillAppTimeout).
const END_MS: u64 = 5000;

/// A requested action not yet started (Action::code; 0 none), and whether
/// it came from the desktop (someone can answer programs' prompts).
static REQUEST: AtomicU8 = AtomicU8::new(0);
static REQUEST_INTERACTIVE: AtomicBool = AtomicBool::new(false);
/// The bar's buttons, from the pointer (click()): handled by tick().
static ANYWAY: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
/// What the bar shows, for click() without the lock: shown at all, and with
/// its buttons.
static SHOWN: AtomicBool = AtomicBool::new(false);
static BUTTONS: AtomicBool = AtomicBool::new(false);
/// A Text Editor window whose question was answered Cancel (declined()).
static DECLINED: AtomicU32 = AtomicU32::new(0);

struct Asked {
    hwnd: u32,
    title: String,
}

#[derive(PartialEq, Eq)]
enum Stage {
    /// Asking `windows[at]` (WM_QUERYENDSESSION).
    Query,
    /// WM_ENDSESSION and the console events went out; waiting for programs
    /// to finish.
    End,
}

struct Ending {
    action: Action,
    interactive: bool,
    stage: Stage,
    windows: Vec<Asked>,
    at: usize,
    /// The question out to `windows[at]` (Query) and when it went.
    token: Option<u32>,
    since: u64,
    /// The windows that agreed (they get WM_ENDSESSION).
    agreed: Vec<u32>,
    /// End: the WM_ENDSESSION questions still unanswered, and the console
    /// programs told to end.
    ending: Vec<(u32, u32)>,
    consoles: Vec<u32>,
    /// Who is being waited for (shown once it's taken HUNG_MS).
    waiting_for: Option<String>,
    /// The Text Editor window asked about its unsaved changes.
    editor: Option<u32>,
}

static STATE: Mutex<Option<Ending>> = Mutex::new(None);

fn now_ms() -> u64 {
    crate::arch::time::now_ms()
}

/// Sign out, shut down or restart, asking programs first. Safe from
/// anywhere, the timer interrupt included: the work starts at the next
/// tick(). While one is under way, another request is ignored.
pub fn request(action: Action) {
    let on_desktop = crate::gui::desktop::DesktopPhase::from_u8(
        crate::gui::desktop::DESKTOP_PHASE.load(Ordering::Acquire),
    ) == crate::gui::desktop::DesktopPhase::Desktop;
    if REQUEST.compare_exchange(0, action.code(), Ordering::AcqRel, Ordering::Acquire).is_ok() {
        REQUEST_INTERACTIVE.store(on_desktop, Ordering::Release);
    }
}

/// Is a sign-out, shutdown or restart under way?
pub fn in_progress() -> bool {
    REQUEST.load(Ordering::Acquire) != 0 || STATE.try_lock().map_or(true, |s| s.is_some())
}

/// From the desktop loop, every pass (any phase). True when the bar changed.
pub fn tick() -> bool {
    let mut guard = STATE.lock();
    if guard.is_none() {
        let Some(action) = Action::from_u8(REQUEST.load(Ordering::Acquire)) else { return false };
        *guard = Some(start(action, REQUEST_INTERACTIVE.load(Ordering::Acquire)));
        DECLINED.store(0, Ordering::Release);
        ANYWAY.store(false, Ordering::Release);
        CANCEL.store(false, Ordering::Release);
        SHOWN.store(guard.as_ref().is_some_and(|e| e.interactive), Ordering::Release);
        BUTTONS.store(false, Ordering::Release);
        crate::serial_println!("[SESSION] {:?}: asking {} window(s){}", action, guard.as_ref().map_or(0, |e| e.windows.len()),
            if REQUEST_INTERACTIVE.load(Ordering::Acquire) { "" } else { " (not from the desktop: nobody to answer)" });
    }
    let e = guard.as_mut().unwrap();
    let before = (e.stage == Stage::End, e.waiting_for.clone());
    match step(e) {
        Next::Wait => {
            let changed = before != (e.stage == Stage::End, e.waiting_for.clone());
            BUTTONS.store(e.interactive && e.stage == Stage::Query && e.waiting_for.is_some(), Ordering::Release);
            changed
        }
        Next::Cancelled(why) => {
            let action = e.action;
            *guard = None;
            finish_flags();
            drop(guard);
            crate::sys::recovery::safe_next(false);
            crate::serial_println!("[SESSION] {:?} cancelled", action);
            let title = alloc::format!("{} cancelled", action.verb());
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, &title, &why);
            true
        }
        Next::Go => {
            let action = e.action;
            *guard = None;
            finish_flags();
            drop(guard);
            crate::serial_println!("[SESSION] {:?}: programs done", action);
            match action {
                Action::SignOut => crate::gui::desktop::sign_out(),
                Action::Shutdown => crate::vsh::shell::power_off(),
                Action::Restart => crate::sys::power::reboot(crate::sys::power::Method::Any),
            }
            true
        }
    }
}

/// The user answered Cancel to a Text Editor's "Save changes?" (or Esc
/// while typing where to save it): a sign-out or shutdown waiting on that
/// window is cancelled. Nothing happens if none is.
pub fn declined(window: u32) {
    if in_progress() {
        DECLINED.store(window, Ordering::Release);
    }
}

fn finish_flags() {
    DECLINED.store(0, Ordering::Release);
    SHOWN.store(false, Ordering::Release);
    BUTTONS.store(false, Ordering::Release);
    ANYWAY.store(false, Ordering::Release);
    CANCEL.store(false, Ordering::Release);
    REQUEST.store(0, Ordering::Release);
}

fn start(action: Action, interactive: bool) -> Ending {
    let titles: Vec<(u32, String)> = {
        let wm = crate::gui::desktop::DESKTOP_WM.lock();
        wm.windows.iter().map(|w| (w.id, w.title.clone())).collect()
    };
    let session = crate::security::access::session_uid();
    let windows = crate::nt::user::top_windows()
        .into_iter()
        // Signing out ends this user's programs only.
        .filter(|&(_, pid, _)| action != Action::SignOut || process_uid(pid).is_some_and(|u| u == session))
        .map(|(hwnd, _, vid)| Asked {
            hwnd,
            title: titles.iter().find(|(id, _)| *id == vid).map(|(_, t)| t.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| String::from("a program")),
        })
        .collect();
    Ending {
        action,
        interactive,
        stage: Stage::Query,
        windows,
        at: 0,
        token: None,
        since: now_ms(),
        agreed: Vec::new(),
        ending: Vec::new(),
        consoles: Vec::new(),
        waiting_for: None,
        editor: None,
    }
}

fn process_uid(pid: u32) -> Option<u32> {
    crate::sched::process::PROCESSOR.lock().find(pid).map(|p| p.uid.load(Ordering::Relaxed))
}

enum Next {
    Wait,
    Cancelled(String),
    Go,
}

fn lparam(action: Action) -> u64 {
    if action == Action::SignOut { ENDSESSION_LOGOFF } else { 0 }
}

fn step(e: &mut Ending) -> Next {
    let now = now_ms();
    if CANCEL.swap(false, Ordering::AcqRel) && e.stage == Stage::Query {
        let who = e.windows.get(e.at).map(|w| w.title.clone()).or_else(|| e.waiting_for.clone()).unwrap_or_default();
        cancel(e);
        return Next::Cancelled(alloc::format!("Still waiting for {}", who));
    }
    let anyway = ANYWAY.swap(false, Ordering::AcqRel);
    match e.stage {
        Stage::Query => {
            if anyway {
                if let Some(t) = e.token.take() {
                    crate::nt::user::forget(t);
                }
                crate::gui::file_ops::cancel_all();
                if e.action != Action::SignOut {
                    crate::sys::install::cancel();
                }
                crate::native::package::cancel();
                begin_end(e);
                return Next::Wait;
            }
            loop {
                let Some(w) = e.windows.get(e.at) else {
                    // Every program has answered. The Text Editors with
                    // unsaved changes are asked, one at a time; nobody can
                    // answer from the lock screen, so then they aren't.
                    if e.interactive {
                        if let Some((id, title)) = crate::userland::apps::unsaved_editors().into_iter().next() {
                            if DECLINED.swap(0, Ordering::AcqRel) == id {
                                cancel(e);
                                return Next::Cancelled(alloc::format!("{} has unsaved changes", title));
                            }
                            if e.editor != Some(id) {
                                crate::serial_println!("[SESSION] asking a Text Editor about unsaved changes");
                                e.editor = Some(id);
                            }
                            crate::userland::apps::ask_editor_to_save(id);
                            e.waiting_for = Some(title);
                            return Next::Wait;
                        }
                        e.editor = None;
                    }
                    // A copy still going holds it up until it ends, or
                    // "anyway" cancels it.
                    if crate::gui::file_ops::busy() {
                        if !e.interactive {
                            crate::serial_println!("[SESSION] a file copy is cancelled");
                            crate::gui::file_ops::cancel_all();
                        } else {
                            if e.waiting_for.is_none() {
                                crate::serial_println!("[SESSION] waiting for a file copy");
                            }
                            e.waiting_for = Some(String::from("work on files to finish"));
                            return Next::Wait;
                        }
                    }
                    // So does a package being checked or installed
                    // (native/package.rs): a check stops at its next chunk;
                    // putting the files in place is quick and finishes.
                    if crate::native::package::busy() {
                        if !e.interactive {
                            crate::serial_println!("[SESSION] a package check is cancelled");
                            crate::native::package::cancel();
                        } else {
                            if e.waiting_for.is_none() {
                                crate::serial_println!("[SESSION] waiting for a package install");
                            }
                            e.waiting_for = Some(String::from("an app's install to finish"));
                            return Next::Wait;
                        }
                    }
                    // So does an install or update of another disk (sys::install):
                    // stopped halfway, that disk doesn't start.
                    // Signing out doesn't stop it.
                    if e.action != Action::SignOut && crate::sys::install::busy() {
                        if e.interactive {
                            e.waiting_for = Some(String::from("VEILOS to finish installing"));
                            return Next::Wait;
                        }
                        crate::sys::install::cancel();
                    }
                    begin_end(e);
                    return Next::Wait;
                };
                let (hwnd, title) = (w.hwnd, w.title.clone());
                let token = match e.token {
                    Some(t) => t,
                    None => match crate::nt::user::ask(hwnd, WM_QUERYENDSESSION, 0, lparam(e.action)) {
                        Some(t) => {
                            e.token = Some(t);
                            e.since = now;
                            e.waiting_for = None;
                            t
                        }
                        // Closed meanwhile: nothing to ask.
                        None => {
                            e.at += 1;
                            continue;
                        }
                    },
                };
                match crate::nt::user::answer(token) {
                    Some(yes) => {
                        crate::nt::user::forget(token);
                        e.token = None;
                        e.waiting_for = None;
                        if yes != 0 || !e.interactive {
                            e.agreed.push(hwnd);
                            e.at += 1;
                            continue;
                        }
                        cancel(e);
                        return Next::Cancelled(alloc::format!("{} asked to stay open", title));
                    }
                    None if !crate::nt::user::window_alive(hwnd) => {
                        // It closed (or its program ended) instead of answering.
                        crate::nt::user::forget(token);
                        e.token = None;
                        e.at += 1;
                        continue;
                    }
                    None => {
                        if now.saturating_sub(e.since) >= HUNG_MS {
                            if !e.interactive {
                                // Nobody can answer it: go on without it.
                                crate::nt::user::forget(token);
                                e.token = None;
                                e.at += 1;
                                continue;
                            }
                            e.waiting_for = Some(title);
                        }
                        return Next::Wait;
                    }
                }
            }
        }
        Stage::End => {
            e.ending.retain(|&(token, hwnd)| {
                let done = crate::nt::user::answer(token).is_some() || !crate::nt::user::window_alive(hwnd);
                if done {
                    crate::nt::user::forget(token);
                }
                !done
            });
            e.consoles.retain(|&pid| {
                crate::sched::process::PROCESSOR.lock().find(pid).is_some_and(|p| p.is_alive())
            });
            // A cancelled copy stops within a chunk (file_ops), a cancelled
            // package check too (native/package.rs).
            let copying = crate::gui::file_ops::busy() || crate::native::package::busy()
                || (e.action != Action::SignOut && crate::sys::install::busy());
            if (e.ending.is_empty() && e.consoles.is_empty() && !copying) || anyway || now.saturating_sub(e.since) >= END_MS {
                for &(token, _) in &e.ending {
                    crate::nt::user::forget(token);
                }
                return Next::Go;
            }
            Next::Wait
        }
    }
}

/// The session ends after all: WM_ENDSESSION(TRUE) to the windows that
/// agreed, and the console event to console programs.
fn begin_end(e: &mut Ending) {
    e.stage = Stage::End;
    e.since = now_ms();
    e.waiting_for = None;
    let lp = lparam(e.action);
    for &hwnd in &e.agreed {
        if let Some(t) = crate::nt::user::ask(hwnd, WM_ENDSESSION, 1, lp) {
            e.ending.push((t, hwnd));
        }
    }
    // Console programs: Windows sends these only to those that load neither
    // user32 nor gdi32 (the others hear through their windows, if any).
    let session = crate::security::access::session_uid();
    let event = if e.action == Action::SignOut { CTRL_LOGOFF_EVENT } else { CTRL_SHUTDOWN_EVENT };
    let procs = crate::sched::process::PROCESSOR.lock().all();
    for p in procs {
        if !p.is_alive() || (e.action == Action::SignOut && p.uid.load(Ordering::Relaxed) != session) {
            continue;
        }
        let Some(console) = p.current_console() else { continue };
        // (Not from its linker, which it may hold for long: this holds STATE.)
        let gui = crate::nt::demand::code_files(p.cr3).iter().any(|f| {
            let path = f.path().to_ascii_lowercase();
            path.ends_with("/user32.dll") || path.ends_with("/gdi32.dll")
        });
        if gui {
            continue;
        }
        if console.ctrl_event(event, p.pid as u32) {
            e.consoles.push(p.pid as u32);
        }
    }
}

/// Not ending after all: the windows that agreed hear WM_ENDSESSION(FALSE),
/// as on Windows; a question still out is forgotten.
fn cancel(e: &mut Ending) {
    if let Some(t) = e.token.take() {
        crate::nt::user::forget(t);
    }
    let lp = lparam(e.action);
    for &hwnd in &e.agreed {
        if let Some(t) = crate::nt::user::ask(hwnd, WM_ENDSESSION, 0, lp) {
            // Nothing waits for this answer.
            crate::nt::user::forget(t);
        }
    }
}

// -----| the bar |-----

const BAR_W: i32 = 520;
const BAR_H: i32 = 84;
const BTN_W: i32 = 150;
const BTN_H: i32 = 26;

fn bar_rect() -> Rect {
    // On the main display.
    let (mx, sw, _) = crate::gui::desktop::main_display();
    let sw = sw as i32;
    Rect::new(mx + (sw - BAR_W) / 2, 12, BAR_W as u32, BAR_H as u32)
}

/// "... anyway" and Cancel.
fn button_rects() -> (Rect, Rect) {
    let b = bar_rect();
    let y = b.y + BAR_H - BTN_H - 10;
    let cancel = Rect::new(b.x + BAR_W - 12 - 100, y, 100, BTN_H as u32);
    let anyway = Rect::new(cancel.x - 10 - BTN_W, y, BTN_W as u32, BTN_H as u32);
    (anyway, cancel)
}

/// Above everything on the desktop, while a session is ending.
pub fn paint() {
    if !SHOWN.load(Ordering::Acquire) {
        return;
    }
    let Some(g) = STATE.try_lock() else { return };
    let Some(e) = g.as_ref() else { return };
    let p = crate::gui::gui_toolkit::ACTIVE_THEME.lock().palette;
    let r = Renderer::new(0);
    let b = bar_rect();
    r.fill_rect(b, p.surface);
    r.stroke_rect(b, p.accent);
    r.draw_text(&alloc::format!("{}...", e.action.doing()), b.x + 14, b.y + 10, p.text_primary);
    let line = match (&e.stage, &e.waiting_for) {
        (Stage::Query, Some(who)) => alloc::format!("Waiting for {}", who),
        (Stage::Query, None) => String::from("Asking programs to close"),
        (Stage::End, _) => String::from("Closing programs"),
    };
    let line = r.fit_text(&line, BAR_W - 28);
    r.draw_text(&line, b.x + 14, b.y + 30, p.text_secondary);
    if e.stage == Stage::Query && e.waiting_for.is_some() {
        let (anyway, cancel) = button_rects();
        r.fill_rect(anyway, p.danger);
        r.stroke_rect(anyway, p.border);
        let label = alloc::format!("{} anyway", e.action.verb());
        let tw = r.text_width(&label);
        r.draw_text(&label, anyway.x + (anyway.w as i32 - tw) / 2, anyway.y + 8, p.text_primary);
        r.fill_rect(cancel, p.background);
        r.stroke_rect(cancel, p.border);
        let tw = r.text_width("Cancel");
        r.draw_text("Cancel", cancel.x + (cancel.w as i32 - tw) / 2, cancel.y + 8, p.text_primary);
    }
}

/// A left press at (x, y), from the input poll (may be the timer interrupt:
/// no locks waited for, nothing allocated). True if the bar took it.
pub fn click(x: i32, y: i32) -> bool {
    if !SHOWN.load(Ordering::Acquire) || !bar_rect().contains(x, y) {
        return false;
    }
    if BUTTONS.load(Ordering::Acquire) {
        let (anyway, cancel) = button_rects();
        if anyway.contains(x, y) {
            ANYWAY.store(true, Ordering::Release);
        } else if cancel.contains(x, y) {
            CANCEL.store(true, Ordering::Release);
        }
    }
    true
}
