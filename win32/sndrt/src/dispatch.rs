//! Calls back into the program from a thread of their own, in order: a
//! program may hold its own locks when it changes a volume or registers for
//! news, so the news never comes from inside its call.

use alloc::boxed::Box;
use alloc::collections::VecDeque;

use crate::lock::Lock;
use crate::sys;
use crate::Handle;

type Job = Box<dyn FnOnce() + Send>;

struct State {
    jobs: VecDeque<Job>,
    wake: Handle,
}

static STATE: Lock<State> = Lock::new(State { jobs: VecDeque::new(), wake: 0 });

unsafe extern "system" fn run(wake: usize) -> u32 {
    loop {
        let job = STATE.lock().jobs.pop_front();
        match job {
            Some(f) => f(),
            None => {
                unsafe { sys::WaitForSingleObject(wake as Handle, sys::INFINITE) };
            }
        }
    }
}

/// Run `f` on the callback thread, after what was posted before it.
pub fn post(f: impl FnOnce() + Send + 'static) {
    let mut s = STATE.lock();
    s.jobs.push_back(Box::new(f));
    if s.wake == 0 {
        s.wake = unsafe { sys::CreateEventW(0, 0, 0, core::ptr::null()) };
        let t = unsafe { sys::CreateThread(0, 0, run, s.wake as usize, 0, core::ptr::null_mut()) };
        unsafe { sys::CloseHandle(t) };
    }
    unsafe { sys::SetEvent(s.wake) };
}
