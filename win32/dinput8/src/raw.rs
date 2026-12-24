//! The kernel's input events, and the thread behind SetEventNotification.

use alloc::boxed::Box;
use alloc::vec::Vec;

use nt_abi::raw_input::{Batch, FROM_NOW, GRAB, GRAB_WIN_KEY, READ};

use crate::device::Device;
use crate::dllrt::Lock;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilUserQuery(what: u64, out: *mut u8) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateThread(attrs: usize, stack: usize, start: unsafe extern "system" fn(usize) -> u32, arg: usize, flags: u32, tid: *mut u32) -> usize;
    fn CloseHandle(h: usize) -> i32;
    fn Sleep(ms: u32);
}

/// The events after number `since` (None: only the state now).
pub fn read(since: Option<u32>) -> Option<Box<Batch>> {
    let mut b: Box<Batch> = Box::new(unsafe { core::mem::zeroed() });
    let what = match since {
        Some(n) => READ as u64 | (n as u64) << 32,
        None => (READ | FROM_NOW) as u64,
    };
    (unsafe { VeilUserQuery(what, &mut *b as *mut Batch as *mut u8) } >= 0).then_some(b)
}

/// What each acquired device keeps to itself (nt_abi::raw_input::GRAB_*).
static KEPT: Lock<Vec<(usize, u32)>> = Lock::new(Vec::new());

/// Device `d` keeps `what` from now on (0: nothing more). False, changing
/// nothing, if another of the program's devices has any of it.
pub fn keep(d: *const Device, what: u32) -> bool {
    {
        let mut k = KEPT.lock();
        // The Windows key can be off for two.
        if k.iter().any(|&(o, w)| o != d as usize && w & what & !GRAB_WIN_KEY != 0) {
            return false;
        }
        k.retain(|e| e.0 != d as usize);
        if what != 0 {
            k.push((d as usize, what));
        }
    }
    renew();
    true
}

/// Ask the kernel for all of it again: it lets go after a second.
pub fn renew() {
    static ASKED: Lock<u32> = Lock::new(0);
    let what = KEPT.lock().iter().fold(0, |a, e| a | e.1);
    if core::mem::replace(&mut *ASKED.lock(), what) == 0 && what == 0 {
        return;
    }
    let mut v = [0u32; 2];
    unsafe { VeilUserQuery((GRAB | what << 8) as u64, v.as_mut_ptr() as *mut u8) };
}

/// Every device there is, for the notification thread.
static DEVICES: Lock<Vec<usize>> = Lock::new(Vec::new());
static WATCHING: Lock<bool> = Lock::new(false);

pub fn add(d: *const Device) {
    DEVICES.lock().push(d as usize);
}

/// After this returns the thread no longer has the device in hand.
pub fn remove(d: *const Device) {
    DEVICES.lock().retain(|&x| x != d as usize);
}

/// Call `f` for each device; none is freed meanwhile.
pub fn each(mut f: impl FnMut(&Device)) {
    for &d in DEVICES.lock().iter() {
        f(unsafe { &*(d as *const Device) });
    }
}

/// How often the thread looks for new events.
const WATCH_MS: u32 = 4;

/// A device with a notification event was acquired: have the thread watch.
/// Without one, events are fetched when the program asks for them.
pub fn watch() {
    let mut w = WATCHING.lock();
    if *w {
        return;
    }
    let h = unsafe { CreateThread(0, 0, watcher, 0, 0, core::ptr::null_mut()) };
    if h != 0 {
        *w = true;
        unsafe { CloseHandle(h) };
    }
}

unsafe extern "system" fn watcher(_: usize) -> u32 {
    loop {
        unsafe { Sleep(WATCH_MS) };
        // Held while deciding to stop, so a `watch` meanwhile starts anew.
        let mut w = WATCHING.lock();
        let mut any = false;
        each(|d| any |= d.notify());
        if !any {
            *w = false;
            return 0;
        }
    }
}
