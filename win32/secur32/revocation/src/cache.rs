//! Answers kept for a while: OCSP responses and CRLs as they came. They are
//! checked again in full each time they're used, so the cache is trusted for
//! nothing; it only saves the asking. Also servers that just failed, so a
//! program opening many connections doesn't wait for each one again.

use alloc::string::String;
use alloc::vec::Vec;

/// At most this many answers, and this many bytes of them.
pub const ENTRIES: usize = 64;
pub const BYTES: usize = 16 << 20;
/// A server that didn't answer isn't asked again for this long.
const FAILED_MS: u64 = 60_000;
const FAILURES: usize = 64;

struct Entry {
    key: Vec<u8>,
    data: Vec<u8>,
    /// Unix seconds; it's no use after.
    until: u64,
    used: u64,
}

#[derive(Default)]
pub struct Cache {
    entries: Vec<Entry>,
    failed: Vec<(String, u64)>,
    clock: u64,
}

impl Cache {
    pub const fn new() -> Self {
        Cache { entries: Vec::new(), failed: Vec::new(), clock: 0 }
    }
    pub fn get(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        self.clock += 1;
        let e = self.entries.iter_mut().find(|e| e.key == key)?;
        e.used = self.clock;
        Some(e.data.clone())
    }
    pub fn put(&mut self, key: Vec<u8>, data: Vec<u8>, until: u64, now: u64) {
        self.entries.retain(|e| e.key != key && e.until >= now);
        if key.len() + data.len() > BYTES {
            return;
        }
        let size = |e: &Entry| e.key.len() + e.data.len();
        while self.entries.len() >= ENTRIES || self.entries.iter().map(size).sum::<usize>() + key.len() + data.len() > BYTES {
            let Some(oldest) = (0..self.entries.len()).min_by_key(|&i| self.entries[i].used) else { break };
            self.entries.swap_remove(oldest);
        }
        self.clock += 1;
        self.entries.push(Entry { key, data, until, used: self.clock });
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// `at` in the environment's milliseconds.
    pub fn failed_lately(&self, url: &str, at: u64) -> bool {
        self.failed.iter().any(|(u, until)| u == url && at < *until)
    }
    pub fn set_failed(&mut self, url: &str, at: u64) {
        self.failed.retain(|(u, until)| u != url && at < *until);
        if self.failed.len() >= FAILURES {
            self.failed.remove(0);
        }
        self.failed.push((String::from(url), at + FAILED_MS));
    }
}
