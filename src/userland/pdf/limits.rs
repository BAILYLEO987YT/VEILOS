//! What keeps an untrusted PDF from taking the machine with it: every large
//! allocation is asked for first and may be refused, every piece of work is
//! charged against an allowance, and long work gives the host a chance to
//! run something else or to call it off.
//!
//! The host (the kernel, or the test tool) installs two callbacks:
//!   set_memory_check  may this many more bytes be taken?
//!   set_checkpoint    called every so often while working
//! and each document has a flag that calls off what it's doing.

use alloc::vec::Vec;
use core::cell::Cell;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Why something couldn't be read or drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a PDF, or too damaged to find anything in.
    NotPdf,
    /// Data that breaks the format's rules.
    Damaged,
    /// Needs a password (or a different one).
    Password,
    /// Encrypted in a way that isn't known.
    Encryption,
    /// A feature that isn't implemented (its name).
    Unsupported(&'static str),
    /// Would need more memory than may be used.
    Memory,
    /// More work than a page is allowed.
    TooComplex,
    /// Called off by the host.
    Cancelled,
}

pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    /// Work must stop, rather than carry on past the part that failed.
    pub fn is_fatal(self) -> bool {
        matches!(self, Error::TooComplex | Error::Cancelled)
    }

    pub fn describe(self) -> &'static str {
        match self {
            Error::NotPdf => "This isn't a PDF, or it's too damaged to read",
            Error::Damaged => "This part of the file is damaged",
            Error::Password => "This PDF is protected by a password",
            Error::Encryption => "This PDF is encrypted in a way VEILOS can't open",
            Error::Unsupported(what) => what,
            Error::Memory => "There isn't enough memory for this",
            Error::TooComplex => "This is too complex to finish drawing",
            Error::Cancelled => "Cancelled",
        }
    }
}

// -----| memory |-----

/// Allocations smaller than this aren't asked about.
const SMALL: usize = 32 * 1024;

static MEMORY_CHECK: AtomicUsize = AtomicUsize::new(0);
static CHECKPOINT: AtomicUsize = AtomicUsize::new(0);

/// `f(bytes)`: may this many more bytes be allocated now?
pub fn set_memory_check(f: fn(usize) -> bool) {
    MEMORY_CHECK.store(f as usize, Ordering::Release);
}

/// `f()` runs every so often during long work, with no lock held.
pub fn set_checkpoint(f: fn()) {
    CHECKPOINT.store(f as usize, Ordering::Release);
}

pub fn may_take(bytes: usize) -> bool {
    if bytes < SMALL {
        return true;
    }
    let p = MEMORY_CHECK.load(Ordering::Acquire);
    if p == 0 {
        return true;
    }
    // SAFETY: only `set_memory_check` stores here, a fn(usize) -> bool.
    let f = unsafe { core::mem::transmute::<usize, fn(usize) -> bool>(p) };
    f(bytes)
}

fn checkpoint() {
    let p = CHECKPOINT.load(Ordering::Acquire);
    if p != 0 {
        // SAFETY: only `set_checkpoint` stores here, a fn().
        let f = unsafe { core::mem::transmute::<usize, fn()>(p) };
        f();
    }
}

/// An empty Vec with room for exactly `n`.
pub fn room_for<T>(n: usize) -> Result<Vec<T>> {
    let bytes = n.checked_mul(core::mem::size_of::<T>().max(1)).ok_or(Error::Memory)?;
    if !may_take(bytes) {
        return Err(Error::Memory);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Memory)?;
    Ok(v)
}

/// `n` copies of `value`.
pub fn filled<T: Clone>(n: usize, value: T) -> Result<Vec<T>> {
    let mut v = room_for(n)?;
    v.resize(n, value);
    Ok(v)
}

/// Vec growth that can be refused.
pub trait Grow<T> {
    fn add(&mut self, x: T) -> Result<()>;
    fn add_all(&mut self, xs: &[T]) -> Result<()>
    where
        T: Clone;
    /// Make sure of room for `n` more.
    fn more_room(&mut self, n: usize) -> Result<()>;
}

impl<T> Grow<T> for Vec<T> {
    #[inline]
    fn add(&mut self, x: T) -> Result<()> {
        if self.len() == self.capacity() {
            self.more_room(1)?;
        }
        self.push(x);
        Ok(())
    }

    #[inline]
    fn add_all(&mut self, xs: &[T]) -> Result<()>
    where
        T: Clone,
    {
        if self.capacity() - self.len() < xs.len() {
            self.more_room(xs.len())?;
        }
        self.extend_from_slice(xs);
        Ok(())
    }

    #[cold]
    fn more_room(&mut self, n: usize) -> Result<()> {
        let need = self.len().checked_add(n).ok_or(Error::Memory)?;
        if need <= self.capacity() {
            return Ok(());
        }
        // Half as much again (twice, while small): the old and new buffers
        // are both held while it moves.
        let grown = if self.capacity() < 4096 { self.capacity() * 2 } else { self.capacity() + self.capacity() / 2 };
        let cap = need.max(grown).max(4);
        let bytes = cap.checked_mul(core::mem::size_of::<T>().max(1)).ok_or(Error::Memory)?;
        if !may_take(bytes) {
            return Err(Error::Memory);
        }
        self.try_reserve_exact(cap - self.len()).map_err(|_| Error::Memory)
    }
}

// -----| work |-----

/// Units of work between checkpoints. A unit is a few dozen instructions.
const CHECK_EVERY: u32 = 20_000;

/// The work one job (a page, opening a file) may still do.
pub struct Fuel {
    left: Cell<u64>,
    until_check: Cell<u32>,
    stopped: Cell<Option<Error>>,
    cancel: Arc<AtomicBool>,
}

impl Fuel {
    /// Work stops soon after `cancel` is set.
    pub fn new(cancel: Arc<AtomicBool>) -> Fuel {
        Fuel { left: Cell::new(0), until_check: Cell::new(CHECK_EVERY), stopped: Cell::new(None), cancel }
    }

    /// A new job, allowed `units`.
    pub fn fill(&self, units: u64) {
        self.left.set(units);
        self.until_check.set(CHECK_EVERY);
        self.stopped.set(None);
    }

    /// Charge `units` of work. Once it fails it keeps failing until `fill`.
    #[inline]
    pub fn burn(&self, units: usize) -> Result<()> {
        let left = self.left.get();
        if (units as u64) < left && (units as u64) < self.until_check.get() as u64 {
            self.left.set(left - units as u64);
            self.until_check.set(self.until_check.get() - units as u32);
            return Ok(());
        }
        self.burn_slow(units as u64)
    }

    #[cold]
    fn burn_slow(&self, units: u64) -> Result<()> {
        if let Some(e) = self.stopped.get() {
            return Err(e);
        }
        let e = if units >= self.left.get() {
            self.left.set(0);
            Error::TooComplex
        } else {
            self.left.set(self.left.get() - units);
            self.until_check.set(CHECK_EVERY);
            checkpoint();
            if !self.cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            Error::Cancelled
        };
        self.left.set(0);
        self.stopped.set(Some(e));
        Err(e)
    }
}
