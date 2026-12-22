// =============================================================================
// VEILOS: sleeping until woken on an address (veil_wait / veil_wake)
// =============================================================================
//
// A thread waits on a key (an address in a process, or a kernel object's
// address) while a condition holds, and sleeps (kthread::block) until
// another thread wakes that key, its deadline passes, or it is asked to stop.
// No wake can be lost: the condition is checked and the waiter recorded
// under the key's bucket lock, which a waker takes too, and a wake that comes
// before the waiter is asleep makes its sleep return at once
// (kthread::prepare_block). A waiter removed from its bucket by a waker was
// woken; one still there when it wakes timed out, was asked to stop, or woke
// for no reason and sleeps again.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

use crate::sched::kthread;

/// What is waited on: an address in process `space` (a pid), or with space
/// 0 an address in the kernel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub space: u32,
    pub addr: u64,
}

struct Waiter {
    key: Key,
    cpu: usize,
    thread: u64,
    ticket: u64,
}

const BUCKETS: usize = 64;
static TABLE: [Mutex<Vec<Waiter>>; BUCKETS] = [const { Mutex::new(Vec::new()) }; BUCKETS];
static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

fn bucket(key: Key) -> &'static Mutex<Vec<Waiter>> {
    let h = (key.addr >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (key.space as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    &TABLE[(h >> 58) as usize % BUCKETS]
}

/// How a wait ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waited {
    /// A `wake` on the key.
    Woken,
    /// The condition no longer held when the wait began.
    Changed,
    TimedOut,
    /// The thread was asked to stop (kill): the caller acts on it.
    Stopped,
}

/// Sleep on `key` while `holds()` (run under the key's lock, so a waker
/// can't slip in between) says Some(true), until a `wake` on the key,
/// TICKS reaching `until`, or a kill. None from `holds` (it couldn't look)
/// is returned as Err. Call holding no spinlock.
pub fn wait(key: Key, holds: impl FnOnce() -> Option<bool>, until: Option<u64>) -> Result<Waited, ()> {
    let (cpu, thread) = kthread::current_ident();
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    kthread::prepare_block();
    // Asked to stop before the wait began: don't sleep at all. (A kill
    // from here on leaves a wake pending, so `block` returns at once.)
    if kthread::kill_pending() {
        return Ok(Waited::Stopped);
    }
    let b = bucket(key);
    let queued = without_interrupts(|| {
        let mut q = b.lock();
        match holds() {
            None => Err(()),
            Some(false) => Ok(false),
            Some(true) => {
                q.push(Waiter { key, cpu, thread, ticket });
                Ok(true)
            }
        }
    })?;
    if !queued {
        return Ok(Waited::Changed);
    }
    loop {
        kthread::block(until);
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let timed_out = until.is_some_and(|u| now >= u);
        let stopping = kthread::kill_pending();
        let ended = without_interrupts(|| {
            let mut q = b.lock();
            match q.iter().position(|w| w.ticket == ticket) {
                None => Some(Waited::Woken),
                Some(i) if timed_out || stopping => {
                    q.remove(i);
                    Some(if stopping { Waited::Stopped } else { Waited::TimedOut })
                }
                Some(_) => None,
            }
        });
        if let Some(how) = ended {
            return Ok(how);
        }
    }
}

/// Wake up to `count` threads waiting on `key`, longest waiting first.
/// Returns how many.
pub fn wake(key: Key, count: u32) -> u32 {
    if count == 0 {
        return 0;
    }
    let mut woken: Vec<(usize, u64)> = Vec::new();
    without_interrupts(|| {
        let mut q = bucket(key).lock();
        let mut i = 0;
        while i < q.len() && woken.len() < count as usize {
            if q[i].key == key {
                let w = q.remove(i);
                woken.push((w.cpu, w.thread));
            } else {
                i += 1;
            }
        }
    });
    for &(cpu, thread) in &woken {
        kthread::unblock(cpu, thread);
    }
    woken.len() as u32
}
