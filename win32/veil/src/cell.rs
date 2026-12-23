//! `veil_cell_send` / `veil_cell_recv` (sec.cells, NATIVE_ABI_DESIGN.md
//! §10): messages between an app and one of its cells, through the channel
//! the kernel mapped into both (`veil_abi::cell` has the layout).
//!
//! Each direction is a pipe: a byte ring of `pipe_size` bytes with a head
//! the receiver moves and a tail the sender moves, both free-running u32
//! byte counts. A message is a frame (`len`, `tag`) and its bytes, padded to
//! 8; a frame never wraps, so where one wouldn't fit before the end, a
//! filler frame (`TAG_PAD`) takes the rest and the message starts at 0.
//!
//! The other side can write anything into the shared pages at any time, so:
//! - each end keeps its own index in its own memory (`VeilCellChannel.sent`
//!   and `.taken`, never the shared copy, which it only publishes);
//! - the other side's index is read once per look and checked: an amount
//!   that isn't a whole number of 8-byte units or is more than the pipe
//!   holds, a frame longer than the largest message or running past the end
//!   of the data, a filler that doesn't reach the end: `VEIL_BROKEN`;
//! - a message's length is read once, checked, and its bytes are copied to
//!   the caller's buffer before anything looks at them.
//!
//! Sleeping: a side with nothing to do sets its waiting flag, fences, looks
//! again, and sleeps in `veil_wait` on the other side's index (the kernel
//! keys a wait on the channel by the channel, so either process's wake
//! reaches it). A side that moves its index fences, then wakes the other if
//! its flag is set. Either the sleeper sees the new index, or the mover sees
//! the flag; and `veil_wait` compares the index under the kernel's lock, so
//! no wake is lost. A flag the other side clears or sets on purpose only
//! costs this side a timeout or a needless wake. When the cell ends the
//! kernel marks the channel `VEIL_CELL_GONE` and wakes every index.

use core::sync::atomic::{fence, AtomicU32, Ordering};

use veil_abi::{cell, cell_side, cell_state, status, CellChannel, Status, WAIT_FOREVER};

use crate::sys;

/// One pipe as this end sees it.
struct Pipe {
    head: *const AtomicU32,
    recv_waits: *const AtomicU32,
    tail: *const AtomicU32,
    send_waits: *const AtomicU32,
    data: *mut u8,
}

impl Pipe {
    fn at(base: u64, size: u32, to_cell: bool) -> Pipe {
        let w = |off: u64| (base + off) as *const AtomicU32;
        if to_cell {
            Pipe {
                head: w(cell::TO_CELL_HEAD),
                recv_waits: w(cell::TO_CELL_RECV_WAITS),
                tail: w(cell::TO_CELL_TAIL),
                send_waits: w(cell::TO_CELL_SEND_WAITS),
                data: (base + cell::DATA_OFFSET) as *mut u8,
            }
        } else {
            Pipe {
                head: w(cell::TO_APP_HEAD),
                recv_waits: w(cell::TO_APP_RECV_WAITS),
                tail: w(cell::TO_APP_TAIL),
                send_waits: w(cell::TO_APP_SEND_WAITS),
                data: (base + cell::DATA_OFFSET + size as u64) as *mut u8,
            }
        }
    }
}

fn word(p: *const AtomicU32) -> &'static AtomicU32 {
    unsafe { &*p }
}

/// The channel's pipes (this end's sending one, its receiving one) and
/// its state word, if `ch` describes a channel at all.
fn pipes(ch: &CellChannel) -> Result<(Pipe, Pipe, &'static AtomicU32), Status> {
    let size = ch.pipe_size;
    let ok = size.is_power_of_two()
        && (cell::PIPE_MIN..=cell::PIPE_MAX).contains(&size)
        && ch.base != 0
        && ch.base & 0xFFF == 0
        && (ch.side == cell_side::APP || ch.side == cell_side::CELL);
    if !ok {
        return Err(status::INVALID_ARGUMENT);
    }
    let app = ch.side == cell_side::APP;
    let to_cell = Pipe::at(ch.base, size, true);
    let to_app = Pipe::at(ch.base, size, false);
    let state = word((ch.base + cell::STATE) as *const AtomicU32);
    Ok(if app { (to_cell, to_app, state) } else { (to_app, to_cell, state) })
}

fn gone(state: &AtomicU32) -> bool {
    state.load(Ordering::Acquire) & cell_state::GONE != 0
}

/// When a wait of `timeout_ms` from now ends, in the clock's ns (None:
/// never).
fn deadline(timeout_ms: u64) -> Option<u64> {
    if timeout_ms == WAIT_FOREVER {
        return None;
    }
    Some(sys::clock().saturating_add(timeout_ms.saturating_mul(1_000_000)))
}

/// The ms left before `deadline`, rounded up; 0 when it has passed.
fn left_ms(deadline: Option<u64>) -> u64 {
    match deadline {
        None => WAIT_FOREVER,
        Some(d) => {
            let now = sys::clock();
            if now >= d { 0 } else { (d - now).div_ceil(1_000_000) }
        }
    }
}

/// Sleep on `index` while it still reads `seen` and the cell hasn't ended,
/// with this side's `flag` up meanwhile. False: no time was left.
fn sleep_on(index: &AtomicU32, seen: u32, flag: &AtomicU32, state: &AtomicU32, deadline: Option<u64>) -> bool {
    let ms = left_ms(deadline);
    if ms == 0 {
        return false;
    }
    flag.store(1, Ordering::Relaxed);
    fence(Ordering::SeqCst);
    if index.load(Ordering::Acquire) == seen && !gone(state) {
        sys::wait(index, seen, ms);
    }
    flag.store(0, Ordering::Relaxed);
    true
}

/// Publish this side's index and wake the other side if it said it waits.
fn publish(index: &AtomicU32, value: u32, other_waits: &AtomicU32) {
    index.store(value, Ordering::Release);
    fence(Ordering::SeqCst);
    if other_waits.load(Ordering::Relaxed) != 0 {
        sys::wake(index, 1);
    }
}

/// Bytes of a frame holding `len` bytes.
fn frame_of(len: u64) -> u64 {
    cell::FRAME + len.next_multiple_of(8)
}

pub fn send(ch: *mut CellChannel, tag: u32, data: *const u8, len: u64, timeout_ms: u64) -> Status {
    if ch.is_null() {
        return status::BAD_POINTER;
    }
    let ch = unsafe { &mut *ch };
    let (pipe, _, state) = match pipes(ch) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if tag == cell::TAG_PAD {
        return status::INVALID_ARGUMENT;
    }
    let size = ch.pipe_size as u64;
    if len > cell::message_max(ch.pipe_size) {
        return status::TOO_SMALL;
    }
    if len != 0 && data.is_null() {
        return status::BAD_POINTER;
    }
    let frame = frame_of(len);
    let head_w = word(pipe.head);
    let tail_w = word(pipe.tail);
    let until = deadline(timeout_ms);
    loop {
        if gone(state) {
            return status::GONE;
        }
        let head = head_w.load(Ordering::Acquire);
        let tail = ch.sent;
        let used = tail.wrapping_sub(head) as u64;
        if used > size || used % 8 != 0 {
            return status::BROKEN;
        }
        let off = tail as u64 & (size - 1);
        let to_end = size - off;
        let need = if frame <= to_end { frame } else { to_end + frame };
        if need <= size - used {
            let mut tail = tail;
            let mut off = off;
            if frame > to_end {
                unsafe { write_frame(pipe.data.add(off as usize), (to_end - cell::FRAME) as u32, cell::TAG_PAD) };
                tail = tail.wrapping_add(to_end as u32);
                off = 0;
            }
            unsafe {
                let at = pipe.data.add(off as usize);
                write_frame(at, len as u32, tag);
                if len != 0 {
                    core::ptr::copy_nonoverlapping(data, at.add(cell::FRAME as usize), len as usize);
                }
            }
            tail = tail.wrapping_add(frame as u32);
            ch.sent = tail;
            publish(tail_w, tail, word(pipe.recv_waits));
            return status::OK;
        }
        if !sleep_on(head_w, head, word(pipe.send_waits), state, until) {
            return status::TIMEOUT;
        }
    }
}

unsafe fn write_frame(at: *mut u8, len: u32, tag: u32) {
    unsafe {
        core::ptr::write_volatile(at as *mut u32, len);
        core::ptr::write_volatile(at.add(4) as *mut u32, tag);
    }
}

pub fn recv(ch: *mut CellChannel, tag: *mut u32, buf: *mut u8, cap: u64, len: *mut u64, timeout_ms: u64) -> Status {
    if ch.is_null() || tag.is_null() || len.is_null() {
        return status::BAD_POINTER;
    }
    let ch = unsafe { &mut *ch };
    let (_, pipe, state) = match pipes(ch) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let size = ch.pipe_size as u64;
    let head_w = word(pipe.head);
    let tail_w = word(pipe.tail);
    let until = deadline(timeout_ms);
    loop {
        let tail = tail_w.load(Ordering::Acquire);
        let head = ch.taken;
        let avail = tail.wrapping_sub(head) as u64;
        if avail > size || avail % 8 != 0 {
            return status::BROKEN;
        }
        if avail != 0 {
            let off = head as u64 & (size - 1);
            let to_end = size - off;
            let at = unsafe { pipe.data.add(off as usize) };
            // Read once each: what is checked is what is used.
            let flen = unsafe { core::ptr::read_volatile(at as *const u32) } as u64;
            let ftag = unsafe { core::ptr::read_volatile(at.add(4) as *const u32) };
            if ftag == cell::TAG_PAD {
                if flen != to_end - cell::FRAME || to_end > avail {
                    return status::BROKEN;
                }
                let head = head.wrapping_add(to_end as u32);
                ch.taken = head;
                publish(head_w, head, word(pipe.send_waits));
                continue;
            }
            if flen > cell::message_max(ch.pipe_size) {
                return status::BROKEN;
            }
            let frame = frame_of(flen);
            if frame > to_end || frame > avail {
                return status::BROKEN;
            }
            unsafe {
                *len = flen;
                *tag = ftag;
            }
            if flen > cap {
                return status::TOO_SMALL;
            }
            if flen != 0 {
                if buf.is_null() {
                    return status::BAD_POINTER;
                }
                unsafe { core::ptr::copy_nonoverlapping(at.add(cell::FRAME as usize), buf, flen as usize) };
            }
            let head = head.wrapping_add(frame as u32);
            ch.taken = head;
            publish(head_w, head, word(pipe.send_waits));
            return status::OK;
        }
        // Empty. The kernel marks the cell gone only after its last thread
        // stopped, so a look at the tail after seeing the mark sees all it
        // sent.
        if gone(state) {
            if tail_w.load(Ordering::Acquire) == tail {
                return status::GONE;
            }
            continue;
        }
        if !sleep_on(tail_w, tail, word(pipe.recv_waits), state, until) {
            return status::TIMEOUT;
        }
    }
}
