// =============================================================================
// VEILOS: locks on parts of files (WIN32_DESIGN.md, I/O)
// =============================================================================
//
// NtLockFile and NtUnlockFile. A lock belongs to the open file (the file
// object, whichever of its handles), the process and the key it was taken
// with, and goes with the last handle. Shared locks may overlap each other;
// an exclusive one overlaps nothing. Reads and writes through any other
// handle stop at them, as on Windows. A request that can't be granted yet waits as a pending
// `Request` (nt/io.rs), so it can be cancelled.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::nt::io::{Ended, Request};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    /// The file object's id.
    pub file: u64,
    pub pid: u32,
    pub key: u32,
}

#[derive(Clone, Copy)]
pub struct Range {
    pub owner: Owner,
    pub from: u64,
    pub len: u64,
    pub exclusive: bool,
}

/// Do they share a byte? (One of no length is between two bytes: it's in
/// the way only of what has both.)
fn overlap(a: &Range, b: &Range) -> bool {
    let end = |r: &Range| r.from as u128 + r.len as u128;
    match (a.len, b.len) {
        (0, 0) => false,
        (0, _) => a.from > b.from && (a.from as u128) < end(b),
        (_, 0) => b.from > a.from && (b.from as u128) < end(a),
        _ => (a.from as u128) < end(b) && (b.from as u128) < end(a),
    }
}

#[derive(Default)]
struct State {
    held: Vec<Range>,
    waiting: VecDeque<(Range, Arc<Request>)>,
}

impl State {
    fn free(&self, want: &Range) -> bool {
        // (A shared one may be laid over the owner's own exclusive one.)
        !self.held.iter().any(|h| overlap(h, want) && (want.exclusive || h.exclusive && h.owner != want.owner))
    }

    /// Something was let go: who gets what they waited for.
    fn grant(&mut self) -> Vec<Ended> {
        let mut ended = Vec::new();
        let mut i = 0;
        while i < self.waiting.len() {
            if !self.free(&self.waiting[i].0) {
                i += 1;
                continue;
            }
            let Some((range, request)) = self.waiting.remove(i) else { break };
            if request.claim() {
                self.held.push(range);
                ended.push(Ended { request, status: status::SUCCESS, information: 0, data: None });
            }
        }
        ended
    }
}

#[derive(Default)]
pub struct Locks {
    state: Mutex<State>,
    /// How many are held, so I/O on a file without any needn't look.
    count: AtomicUsize,
}

pub enum Taken {
    Granted,
    Refused,
    Waits,
}

impl Locks {
    /// Take `range` for `request`, or let it wait for it, or fail at once
    /// (`now`). Claims the request unless it waits.
    pub fn take(&self, range: Range, request: &Arc<Request>, now: bool) -> Taken {
        let mut s = self.state.lock();
        let free = s.free(&range);
        let r = if !free && !now {
            s.waiting.push_back((range, request.clone()));
            Taken::Waits
        } else if !request.claim() {
            Taken::Waits // (Cancelled already, which has ended it.)
        } else if free {
            s.held.push(range);
            Taken::Granted
        } else {
            Taken::Refused
        };
        self.count.store(s.held.len(), Ordering::Release);
        r
    }

    /// Let go of exactly this range (the exclusive one first, if the owner
    /// has both). Requests this ended are for the caller to finish.
    pub fn release(&self, owner: Owner, from: u64, len: u64) -> Result<Vec<Ended>, NtStatus> {
        let mut s = self.state.lock();
        let same = |h: &Range| h.owner == owner && h.from == from && h.len == len;
        let i = s.held.iter().position(|h| same(h) && h.exclusive).or_else(|| s.held.iter().position(same));
        let Some(i) = i else { return Err(status::RANGE_NOT_LOCKED) };
        s.held.remove(i);
        let ended = s.grant();
        self.count.store(s.held.len(), Ordering::Release);
        Ok(ended)
    }

    /// The file object `file` has gone, and its locks and requests with it.
    pub fn closed(&self, file: u64) -> Vec<Ended> {
        let mut s = self.state.lock();
        if s.held.is_empty() && s.waiting.is_empty() {
            return Vec::new();
        }
        s.held.retain(|h| h.owner.file != file);
        let (gone, kept): (VecDeque<_>, VecDeque<_>) = core::mem::take(&mut s.waiting).into_iter().partition(|w| w.0.owner.file == file);
        s.waiting = kept;
        let mut ended = s.grant();
        for (_, request) in gone {
            if request.claim() {
                ended.push(Ended { request, status: status::CANCELLED, information: 0, data: None });
            }
        }
        self.count.store(s.held.len(), Ordering::Release);
        ended
    }

    /// May `pid`, through file object `file`, read or write there?
    pub fn allows(&self, file: u64, pid: u32, from: u64, len: usize, writing: bool) -> bool {
        if len == 0 || self.count.load(Ordering::Acquire) == 0 {
            return true;
        }
        let owner = Owner { file, pid, key: 0 };
        let io = Range { owner, from, len: len as u64, exclusive: writing };
        !self.state.lock().held.iter().any(|h| {
            let own = h.owner.file == file && h.owner.pid == pid;
            // (Nobody writes under a shared lock, whoever holds it.)
            overlap(h, &io) && if h.exclusive { !own } else { writing }
        })
    }

    pub fn forget(&self, request: &Arc<Request>) {
        self.state.lock().waiting.retain(|w| !Arc::ptr_eq(&w.1, request));
    }
}
