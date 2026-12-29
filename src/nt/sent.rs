// Messages one program sends another's window, and the message-only windows
// they're mostly sent to (VEIL_USER_SENT; nt_abi::sent).
//
// SendMessage to a window of another process is a message with a token in
// that window's thread's queue (VEIL_SENT); user32 there calls the window's
// procedure the next time the thread looks for messages, whatever it's
// looking for, and hands back what it returned, which wakes the sender
// (VEIL_ANSWERED). The kernel carries the data of a WM_COPYDATA. Every other
// message goes as two numbers, so user32 sends only those without pointers.
//
// A message to a window of another thread of the same program goes the same
// way (ASK_THREAD), pointers and all: a window's procedure runs on the thread
// that made it, whose message queue it reads.
//
// A message-only window (HWND_MESSAGE) is user32's own, but others find it by
// its class and title: a second Chrome finds the first by its profile folder
// this way and asks it for a window, rather than starting on the same profile.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use nt_abi::sent::{self, Sent};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::arch::usercopy;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::process::read_wide;
use crate::nt::user;
use crate::nt::winsta::Desktop;
use crate::sched::process::Process;

/// The longest class name or title kept, in UTF-16 units.
const MAX_NAME: usize = 1024;
/// The most a WM_COPYDATA carries.
const MAX_DATA: usize = 16 << 20;

struct MessageWindow {
    hwnd: u32,
    pid: u32,
    tid: u32,
    class: String,
    title: String,
    /// Only programs on the same desktop find it.
    desktop: Arc<Desktop>,
}

/// In the order they were made.
static WINDOWS: Mutex<Vec<MessageWindow>> = Mutex::new(Vec::new());

enum Stage {
    Waiting,
    Answered(u64),
}

struct Pending {
    token: u32,
    /// The window's process.
    to: u32,
    /// The window's thread.
    to_tid: u32,
    /// Who's waiting for the answer: (pid, tid), if anyone.
    from: Option<(u32, u32)>,
    message: Sent,
    data: Vec<u8>,
    stage: Stage,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
static NEXT_TOKEN: AtomicU32 = AtomicU32::new(1);

/// The process and thread of a program's window, top-level or message-only.
fn owner(hwnd: u64) -> Option<(u32, u32)> {
    let own = WINDOWS.lock().iter().find(|w| w.hwnd as u64 == hwnd).map(|w| (w.pid, w.tid));
    own.or_else(|| user::owner_of(hwnd))
}

/// VEIL_USER_SENT(op, a, b, c, [d]).
pub fn call(proc: &Process, op: u64, a: u64, b: u64, c: u64) -> NtStatus {
    let pid = proc.pid as u32;
    match op {
        sent::NAME => name(proc, a, b, c, stack(4).unwrap_or(0)),
        sent::GONE => {
            WINDOWS.lock().retain(|w| w.hwnd as u64 != a || w.pid != pid);
            status::SUCCESS
        }
        sent::FIND => find(proc, a, b, c, stack(4).unwrap_or(0)),
        sent::OWNER => match owner(a) {
            Some((pid, tid)) => put(b, [pid, tid, user::is_hung_process(pid) as u32]),
            None => status::INVALID_HANDLE,
        },
        sent::ASK => ask(pid, a, b, c),
        sent::ASK_THREAD => ask_thread(proc, a, b, c, stack(4).unwrap_or(0) as u32),
        sent::TAKE => take(pid, a, b, c),
        sent::ANSWER => answer(pid, a, b),
        sent::RESULT => result(pid, a, b),
        sent::FORGET => {
            PENDING.lock().retain(|p| p.token as u64 != a || p.from.is_none_or(|f| f.0 != pid));
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}

fn put<T: Copy>(at: u64, v: T) -> NtStatus {
    if out_ok(at, core::mem::size_of::<T>()) && usercopy::put(at, v) { status::SUCCESS } else { status::ACCESS_VIOLATION }
}

/// NAME: a window of the calling thread's, or its new title.
fn name(proc: &Process, hwnd: u64, class: u64, title: u64, out: u64) -> NtStatus {
    let title = read_wide(title, MAX_NAME).unwrap_or_default();
    if hwnd != 0 {
        let mut windows = WINDOWS.lock();
        let Some(w) = windows.iter_mut().find(|w| w.hwnd as u64 == hwnd && w.pid == proc.pid as u32) else { return status::INVALID_HANDLE };
        w.title = title;
        return status::SUCCESS;
    }
    let class = read_wide(class, MAX_NAME).unwrap_or_default();
    let desktop = crate::nt::winsta::current_desktop(proc);
    let hwnd = user::new_hwnd();
    WINDOWS.lock().push(MessageWindow { hwnd, pid: proc.pid as u32, tid: user::current_tid(), class, title, desktop });
    put(out, hwnd as u64)
}

/// FIND: another process's, after window `after` (0: from the first).
fn find(proc: &Process, after: u64, class: u64, title: u64, out: u64) -> NtStatus {
    let class = (class != 0).then(|| read_wide(class, MAX_NAME).unwrap_or_default());
    let title = (title != 0).then(|| read_wide(title, MAX_NAME).unwrap_or_default());
    let desktop = crate::nt::winsta::current_desktop(proc);
    let same = |want: &Option<String>, has: &String| want.as_ref().is_none_or(|w| w.eq_ignore_ascii_case(has));
    let found = {
        let windows = WINDOWS.lock();
        let from = if after == 0 { 0 } else { windows.iter().position(|w| w.hwnd as u64 == after).map_or(windows.len(), |i| i + 1) };
        windows[from..]
            .iter()
            .find(|w| w.pid != proc.pid as u32 && Arc::ptr_eq(&w.desktop, &desktop) && same(&class, &w.class) && same(&title, &w.title))
            .map(|w| w.hwnd as u64)
    };
    found.map_or(status::OBJECT_NAME_NOT_FOUND, |h| put(out, h))
}

/// ASK: put a message to window `hwnd`; its token (0 there: nobody waits for
/// an answer).
fn ask(pid: u32, hwnd: u64, message: u64, token_out: u64) -> NtStatus {
    if !ptr_ok(message, core::mem::size_of::<Sent>()) {
        return status::ACCESS_VIOLATION;
    }
    let Some(message) = usercopy::get::<Sent>(message) else { return status::ACCESS_VIOLATION };
    let Some((to, tid)) = owner(hwnd) else { return status::INVALID_HANDLE };
    if crate::security::secure_input::owner().is_some_and(|o| o != pid && o == to) {
        crate::security::secure_input::refused(pid, "sending to the program taking a password");
        return status::ACCESS_DENIED;
    }
    // (Which would have a pointer of this program's taken for one of its own.)
    let message = Sent { flags: 0, ..message };
    let len = message.len as usize;
    if len > MAX_DATA {
        return status::INVALID_PARAMETER;
    }
    let mut data = vec![0; len];
    if len > 0 && !(ptr_ok(message.data, len) && usercopy::read(message.data, &mut data)) {
        return status::ACCESS_VIOLATION;
    }
    put_to(pid, (to, tid), hwnd, message, data, token_out)
}

/// ASK_THREAD.
fn ask_thread(proc: &Process, hwnd: u64, message: u64, token_out: u64, tid: u32) -> NtStatus {
    if !ptr_ok(message, core::mem::size_of::<Sent>()) {
        return status::ACCESS_VIOLATION;
    }
    let Some(message) = usercopy::get::<Sent>(message) else { return status::ACCESS_VIOLATION };
    if !proc.threads.lock().iter().any(|t| t.tid == tid && !t.done.load(Ordering::Acquire)) {
        return status::INVALID_HANDLE;
    }
    let pid = proc.pid as u32;
    let st = put_to(pid, (pid, tid), hwnd, message, Vec::new(), token_out);
    // (It may have ended in between, and been too early for `thread_exited`.)
    if !proc.threads.lock().iter().any(|t| t.tid == tid && !t.done.load(Ordering::Acquire)) {
        thread_exited(tid);
    }
    st
}

/// Put `message` in that thread's queue.
fn put_to(pid: u32, (to, tid): (u32, u32), hwnd: u64, message: Sent, data: Vec<u8>, token_out: u64) -> NtStatus {
    let len = data.len();
    let mut token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if token == 0 {
        token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    }
    if token_out != 0 {
        let st = put(token_out, token as u64);
        if st != status::SUCCESS {
            return st;
        }
    }
    let from = (token_out != 0).then(|| (pid, user::current_tid()));
    PENDING.lock().push(Pending { token, to, to_tid: tid, from, message, data, stage: Stage::Waiting });
    user::post_to(tid, hwnd, sent::VEIL_SENT, token as u64, len as u64);
    status::SUCCESS
}

/// TAKE: what a VEIL_SENT is about, for the process it's for; its data goes
/// to `buf`, which has room for what the VEIL_SENT said.
fn take(pid: u32, token: u64, out: u64, buf: u64) -> NtStatus {
    let (message, data) = {
        let mut pending = PENDING.lock();
        let Some(p) = pending.iter_mut().find(|p| p.token as u64 == token && p.to == pid) else { return status::INVALID_HANDLE };
        (p.message, core::mem::take(&mut p.data))
    };
    if !data.is_empty() && !(out_ok(buf, data.len()) && usercopy::write(buf, &data)) {
        return status::ACCESS_VIOLATION;
    }
    put(out, message)
}

/// ANSWER: what the window's procedure returned.
fn answer(pid: u32, token: u64, result: u64) -> NtStatus {
    let waiting = {
        let mut pending = PENDING.lock();
        let Some(i) = pending.iter().position(|p| p.token as u64 == token && p.to == pid) else { return status::INVALID_HANDLE };
        match pending[i].from {
            Some((_, tid)) => {
                pending[i].stage = Stage::Answered(result);
                Some(tid)
            }
            None => {
                pending.remove(i);
                None
            }
        }
    };
    if let Some(tid) = waiting {
        user::post_to(tid, 0, sent::VEIL_ANSWERED, token, 0);
    }
    status::SUCCESS
}

/// RESULT: the answer, if it has come (it's forgotten then).
fn result(pid: u32, token: u64, out: u64) -> NtStatus {
    let answer = {
        let mut pending = PENDING.lock();
        let Some(i) = pending.iter().position(|p| p.token as u64 == token && p.from.is_some_and(|f| f.0 == pid)) else { return status::INVALID_HANDLE };
        match pending[i].stage {
            Stage::Waiting => return status::PENDING,
            Stage::Answered(r) => {
                pending.remove(i);
                r
            }
        }
    };
    put(out, answer)
}

/// Thread `tid` has ended: who waits for an answer from it needn't.
pub fn thread_exited(tid: u32) {
    let mut wake = Vec::new();
    PENDING.lock().retain(|p| {
        let gone = p.to_tid == tid && matches!(p.stage, Stage::Waiting);
        if gone {
            wake.extend(p.from.map(|f| (f.1, p.token)));
        }
        !gone
    });
    for (tid, token) in wake {
        user::post_to(tid, 0, sent::VEIL_ANSWERED, token as u64, 0);
    }
}

/// Process `pid` has ended: its windows are gone, and who waits for an answer
/// from it needn't.
pub fn process_exited(pid: u32) {
    WINDOWS.lock().retain(|w| w.pid != pid);
    let mut wake = Vec::new();
    PENDING.lock().retain(|p| {
        if p.to == pid && matches!(p.stage, Stage::Waiting) {
            wake.extend(p.from.map(|f| (f.1, p.token)));
            return false;
        }
        p.from.is_none_or(|f| f.0 != pid)
    });
    for (tid, token) in wake {
        user::post_to(tid, 0, sent::VEIL_ANSWERED, token as u64, 0);
    }
}
