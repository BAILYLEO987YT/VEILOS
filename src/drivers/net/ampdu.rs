//! Received 802.11n and ac data put back in order, and taken apart. An access
//! point sends many frames at once (an A-MPDU) and sends again the ones that
//! got lost, so they arrive out of order: `Reorder` holds the later ones until
//! the gap is filled, as the standard asks of the receiver. A frame may also
//! have several packets in it (an A-MSDU): `packets`. Nothing here touches a
//! card.

use alloc::vec::Vec;

/// How long a gap may hold up what came after it.
const GAP_MS: u64 = 100;
/// Sequence numbers have 12 bits.
const SN: u16 = 0xFFF;

/// Is `a` before `b`, going round?
pub fn before(a: u16, b: u16) -> bool {
    a.wrapping_sub(b) & SN > SN / 2
}

pub struct Reorder<T> {
    /// The number to hand on next.
    next: u16,
    slots: Vec<Option<T>>,
    held: usize,
    /// When what is held began to wait for `next`.
    since: u64,
}

impl<T> Reorder<T> {
    /// A window of `size` frames (1 to 64) from number `start`.
    pub fn new(start: u16, size: u16) -> Self {
        let size = size.clamp(1, 64) as usize;
        Self { next: start & SN, slots: (0..size).map(|_| None).collect(), held: 0, since: 0 }
    }

    fn step(&mut self, out: &mut Vec<T>) {
        let i = self.next as usize % self.slots.len();
        if let Some(f) = self.slots[i].take() {
            self.held -= 1;
            out.push(f);
        }
        self.next = (self.next + 1) & SN;
    }

    /// What follows on from the last one handed on.
    fn run(&mut self, now: u64, out: &mut Vec<T>) {
        while self.slots[self.next as usize % self.slots.len()].is_some() {
            self.step(out);
        }
        self.since = now;
    }

    /// Frame number `sn`; into `out` goes what is now in order.
    pub fn put(&mut self, sn: u16, frame: T, now: u64, out: &mut Vec<T>) {
        let sn = sn & SN;
        if before(sn, self.next) {
            return; // had it, or gave up on it
        }
        let size = self.slots.len() as u16;
        if sn.wrapping_sub(self.next) & SN >= size {
            // Past the window, which moves: what falls out of it goes on.
            self.skip_to(sn.wrapping_sub(size - 1), now, out);
        }
        let i = sn as usize % self.slots.len();
        if self.slots[i].is_some() {
            return; // sent twice
        }
        if self.held == 0 {
            self.since = now;
        }
        self.slots[i] = Some(frame);
        self.held += 1;
        if sn == self.next {
            self.run(now, out);
        }
    }

    /// The access point won't send anything before `sn` any more.
    pub fn skip_to(&mut self, sn: u16, now: u64, out: &mut Vec<T>) {
        let sn = sn & SN;
        if !before(self.next, sn) {
            return;
        }
        while self.held > 0 && self.next != sn {
            self.step(out);
        }
        self.next = sn;
        self.run(now, out);
    }

    /// Called now and then: a gap that has lasted too long is given up on.
    pub fn tick(&mut self, now: u64, out: &mut Vec<T>) {
        if self.held == 0 || now.saturating_sub(self.since) < GAP_MS {
            return;
        }
        while self.slots[self.next as usize % self.slots.len()].is_none() {
            self.next = (self.next + 1) & SN;
        }
        self.run(now, out);
    }

    /// All that is held (the end of the session).
    pub fn rest(&mut self, out: &mut Vec<T>) {
        while self.held > 0 {
            self.step(out);
        }
    }
}

/// The packets in an A-MSDU's body: (to, from, LLC header and payload). Ends
/// at the first that isn't whole.
pub fn packets(mut body: &[u8]) -> impl Iterator<Item = ([u8; 6], [u8; 6], &[u8])> {
    core::iter::from_fn(move || {
        let head: &[u8; 14] = body.get(..14)?.try_into().ok()?;
        let len = u16::from_be_bytes([head[12], head[13]]) as usize;
        let data = body.get(14..14 + len)?;
        // Each but the last is filled up to 4 bytes.
        body = body.get((14 + len).next_multiple_of(4)..).unwrap_or(&[]);
        Some((head[..6].try_into().ok()?, head[6..12].try_into().ok()?, data))
    })
}
