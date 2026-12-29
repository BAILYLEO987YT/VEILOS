//! Messages to and from other programs' windows, and the message-only
//! windows they're found by (nt_abi::sent; the kernel's side is
//! src/nt/sent.rs).

use alloc::vec::Vec;
use nt_abi::sent::{self, Sent, VEIL_ANSWERED, VEIL_SENT};
use nt_abi::{status, Msg};

use crate::message::{call, WM_CLOSE, WM_SYSCOMMAND};
use crate::{Bool, Hwnd, Name, VeilUserSent, ERROR_INVALID_WINDOW_HANDLE};

const WM_NULL: u32 = 0;
const WM_COPYDATA: u32 = 0x004A;
const WM_COMMAND: u32 = 0x0111;
const WM_USER: u32 = 0x0400;

const SMTO_BLOCK: u32 = 1;
const SMTO_ABORTIFHUNG: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_TIMEOUT: u32 = 1460;

/// COPYDATASTRUCT.
#[repr(C)]
#[derive(Clone, Copy)]
struct CopyData {
    what: u64,
    len: u32,
    data: u64,
}

fn terminated(s: &[u16]) -> Vec<u16> {
    s.iter().copied().chain([0]).collect()
}

/// A handle for a new message-only window of the calling thread's.
pub fn new_window(class: &[u16]) -> Option<Hwnd> {
    let (class, mut hwnd) = (terminated(class), 0u64);
    let st = unsafe { VeilUserSent(sent::NAME, 0, class.as_ptr() as u64, 0, &mut hwnd as *mut u64 as u64) };
    (st == 0).then_some(hwnd)
}

pub fn retitle(hwnd: Hwnd, title: &[u16]) {
    let title = terminated(title);
    unsafe { VeilUserSent(sent::NAME, hwnd, 0, title.as_ptr() as u64, 0) };
}

pub fn window_destroyed(hwnd: Hwnd) {
    unsafe { VeilUserSent(sent::GONE, hwnd, 0, 0, 0) };
}

/// Another program's message-only window with this class and title (None:
/// any), after window `after`.
pub fn find(after: Hwnd, class: &Option<Name>, title: &Option<Vec<u16>>) -> Hwnd {
    let class = match class {
        Some(Name::Text(t)) => Some(terminated(t)),
        // An atom is this program's own.
        Some(Name::Atom(_)) => return 0,
        None => None,
    };
    let title = title.as_ref().map(|t| terminated(t));
    let at = |s: &Option<Vec<u16>>| s.as_ref().map_or(0, |s| s.as_ptr() as u64);
    let mut found = 0u64;
    let st = unsafe { VeilUserSent(sent::FIND, after, at(&class), at(&title), &mut found as *mut u64 as u64) };
    if st == 0 { found } else { 0 }
}

/// The process and thread of any program's window, and whether the program
/// isn't responding.
pub fn owner(hwnd: Hwnd) -> Option<(u32, u32, bool)> {
    let mut o = [0u32; 3];
    (hwnd != 0 && unsafe { VeilUserSent(sent::OWNER, hwnd, o.as_mut_ptr() as u64, 0, 0) } == 0).then_some((o[0], o[1], o[2] != 0))
}

fn ask(hwnd: Hwnd, msg: u32, wp: u64, lp: i64, token: u64) -> Result<(), u32> {
    let mut m = Sent { message: msg, wparam: wp, lparam: lp as u64, ..Default::default() };
    match msg {
        WM_COPYDATA if lp != 0 => {
            let c = unsafe { *(lp as *const CopyData) };
            (m.lparam, m.data, m.len) = (c.what, c.data, if c.data != 0 { c.len as u64 } else { 0 });
        }
        // Two numbers. Windows carries what the others point to, too; they
        // fail here.
        WM_NULL | WM_CLOSE | WM_COMMAND | WM_SYSCOMMAND | WM_USER.. => {}
        _ => return Err(ERROR_ACCESS_DENIED),
    }
    match unsafe { VeilUserSent(sent::ASK, hwnd, &m as *const Sent as u64, token, 0) } {
        0 => Ok(()),
        status::INVALID_HANDLE => Err(ERROR_INVALID_WINDOW_HANDLE),
        _ => Err(ERROR_ACCESS_DENIED),
    }
}

/// SendNotifyMessage to another program's window.
pub fn notify(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> Result<(), u32> {
    // Its data could be gone by the time it's read (as on Windows).
    if msg == WM_COPYDATA {
        return Err(ERROR_ACCESS_DENIED);
    }
    ask(hwnd, msg, wp, lp, 0)
}

/// SendMessage to another program's window: what its procedure returned, or
/// the error. Messages others send this thread meanwhile are handled (unless
/// SMTO_BLOCK), so two that send each other something both get their answer.
pub fn send(hwnd: Hwnd, msg: u32, wp: u64, lp: i64, flags: u32, ms: Option<u32>) -> Result<i64, u32> {
    let mut token = 0u64;
    ask(hwnd, msg, wp, lp, &mut token as *mut u64 as u64)?;
    answer_to(token, hwnd, flags, ms)
}

/// SendMessage to a window of another thread of this program: its procedure
/// runs there, the next time that thread looks for messages. None if the
/// thread has ended.
pub fn send_thread(tid: u32, hwnd: Hwnd, msg: u32, wp: u64, lp: i64, unicode: bool, flags: u32, ms: Option<u32>) -> Option<Result<i64, u32>> {
    let mut token = 0u64;
    ask_thread(tid, hwnd, msg, wp, lp, unicode, &mut token as *mut u64 as u64).then(|| answer_to(token, hwnd, flags, ms))
}

/// SendNotifyMessage to one: false if its thread has ended.
pub fn notify_thread(tid: u32, hwnd: Hwnd, msg: u32, wp: u64, lp: i64, unicode: bool) -> bool {
    ask_thread(tid, hwnd, msg, wp, lp, unicode, 0)
}

fn ask_thread(tid: u32, hwnd: Hwnd, msg: u32, wp: u64, lp: i64, unicode: bool, token: u64) -> bool {
    let flags = sent::OWN | if unicode { 0 } else { sent::ANSI };
    let m = Sent { message: msg, flags, wparam: wp, lparam: lp as u64, ..Default::default() };
    unsafe { VeilUserSent(sent::ASK_THREAD, hwnd, &m as *const Sent as u64, token, tid as u64) == 0 }
}

/// Wait for what the window's procedure returns.
fn answer_to(token: u64, hwnd: Hwnd, flags: u32, ms: Option<u32>) -> Result<i64, u32> {
    let start = unsafe { crate::info::GetTickCount() };
    let first = if flags & SMTO_BLOCK != 0 { VEIL_ANSWERED } else { VEIL_SENT };
    loop {
        // (Asked each time: a VEIL_ANSWERED may have been taken by a send
        // that began during this one.)
        let mut result = 0u64;
        match unsafe { VeilUserSent(sent::RESULT, token, &mut result as *mut u64 as u64, 0, 0) } {
            0 => return Ok(result as i64),
            status::PENDING => {}
            _ => return Err(ERROR_INVALID_WINDOW_HANDLE),
        }
        let left = ms.map(|ms| ms.saturating_sub(unsafe { crate::info::GetTickCount() }.wrapping_sub(start)));
        let hung = flags & SMTO_ABORTIFHUNG != 0 && owner(hwnd).is_some_and(|o| o.2);
        if left == Some(0) || hung {
            unsafe { VeilUserSent(sent::FORGET, token, 0, 0, 0) };
            return Err(ERROR_TIMEOUT);
        }
        let mut wait = left.unwrap_or(u32::MAX);
        if flags & SMTO_ABORTIFHUNG != 0 {
            wait = wait.min(1000);
        }
        let mut m = Msg::default();
        if unsafe { crate::VeilUserGetMessage(&mut m, wait, 1 | 2, 0, first, VEIL_ANSWERED) } == 0 {
            received(&m);
        }
    }
}

/// The messages from other programs and threads being handled: (thread, token, answered).
static HANDLING: crate::dllrt::Lock<Vec<(u32, u64, bool)>> = crate::dllrt::Lock::new(Vec::new());

/// Was `m`, taken (or only looked at) with every other kind of message, one of
/// these? It came after `handle_all` had looked, and is no message of the
/// program's: given to it, the sender would wait for its answer for ever.
pub fn late(m: &Msg, taken: bool) -> bool {
    let one = matches!(m.message, VEIL_SENT | VEIL_ANSWERED);
    if one && taken {
        received(m);
    }
    one
}

/// Handle what other programs have sent this thread.
pub fn handle_all() {
    let mut m = Msg::default();
    while unsafe { crate::VeilUserGetMessage(&mut m, 0, 1 | 2, 0, VEIL_SENT, VEIL_ANSWERED) } == 0 {
        received(&m);
    }
}

fn received(m: &Msg) {
    if m.message != VEIL_SENT {
        // (An answer nobody waits for any more, or `send` will look.)
        return;
    }
    let token = m.wparam;
    let mut s = Sent::default();
    let mut data: Vec<u64> = alloc::vec![0; (m.lparam as usize).div_ceil(8)];
    // Given up on already?
    if unsafe { VeilUserSent(sent::TAKE, token, &mut s as *mut Sent as u64, data.as_mut_ptr() as u64, 0) } != 0 {
        return;
    }
    let tid = unsafe { crate::GetCurrentThreadId() };
    HANDLING.lock().push((tid, token, false));
    let copy = CopyData { what: s.lparam, len: m.lparam as u32, data: if m.lparam != 0 { data.as_ptr() as u64 } else { 0 } };
    let own = s.flags & sent::OWN != 0;
    let lp = if s.message == WM_COPYDATA && !own { &copy as *const CopyData as i64 } else { s.lparam as i64 };
    // (0 if the window is gone.)
    let r = if crate::state().get(m.hwnd).is_some() { call(m.hwnd, s.message, s.wparam, lp, s.flags & sent::ANSI == 0) } else { 0 };
    let answered = {
        let mut h = HANDLING.lock();
        let i = h.iter().rposition(|x| x.0 == tid && x.1 == token);
        i.is_some_and(|i| h.remove(i).2)
    };
    if !answered {
        unsafe { VeilUserSent(sent::ANSWER, token, r as u64, 0, 0) };
    }
}

/// Is this thread handling a message another program sent?
#[no_mangle]
pub extern "system" fn InSendMessage() -> Bool {
    let tid = unsafe { crate::GetCurrentThreadId() };
    HANDLING.lock().iter().any(|h| h.0 == tid) as Bool
}

/// How the message being handled now came: from another program's SendMessage
/// (ISMEX_SEND), and whether it has its answer already (ISMEX_REPLIED).
#[no_mangle]
pub extern "system" fn InSendMessageEx(_reserved: usize) -> u32 {
    const ISMEX_SEND: u32 = 1;
    const ISMEX_REPLIED: u32 = 8;
    let tid = unsafe { crate::GetCurrentThreadId() };
    HANDLING.lock().iter().rev().find(|h| h.0 == tid).map_or(0, |h| if h.2 { ISMEX_SEND | ISMEX_REPLIED } else { ISMEX_SEND })
}

/// Has the window's program stopped taking its messages?
#[no_mangle]
pub extern "system" fn IsHungAppWindow(hwnd: Hwnd) -> Bool {
    owner(hwnd).is_some_and(|o| o.2) as Bool
}

/// Answer the message being handled now, before its procedure returns.
#[no_mangle]
pub extern "system" fn ReplyMessage(result: i64) -> Bool {
    let tid = unsafe { crate::GetCurrentThreadId() };
    let token = {
        let mut h = HANDLING.lock();
        match h.iter_mut().rev().find(|h| h.0 == tid) {
            Some(h) if !h.2 => {
                h.2 = true;
                h.1
            }
            _ => return 0,
        }
    };
    unsafe { VeilUserSent(sent::ANSWER, token, result as u64, 0, 0) };
    1
}
