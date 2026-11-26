// =============================================================================
// VEILOS: the kernel log, kept in memory
// =============================================================================
//
// Everything `serial_println!` writes is also kept here, the last 4 MiB of
// it, so it can be read on a machine with no serial port: the terminal's
// `DMESG [TEXT]` shows the last lines (those containing TEXT). On a real PC
// that is how a driver's start-up gets reported back.
//
// Written with try_lock from wherever serial output comes from (interrupt
// handlers too): a line that finds the log busy is only missed here, never
// on the serial port.

use alloc::{string::String, vec::Vec};
use spin::Mutex;

const SIZE: usize = 4 * 1024 * 1024;

pub struct Ring {
    buf: [u8; SIZE],
    /// Next byte written.
    head: usize,
    /// The buffer has wrapped at least once.
    full: bool,
}

pub static KLOG: Mutex<Ring> = Mutex::new(Ring { buf: [0; SIZE], head: 0, full: false });

impl core::fmt::Write for Ring {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            self.buf[self.head] = b;
            self.head += 1;
            if self.head == SIZE {
                self.head = 0;
                self.full = true;
            }
        }
        Ok(())
    }
}

/// From `_serial_print`.
pub fn record(args: core::fmt::Arguments) {
    use core::fmt::Write;
    if let Some(mut ring) = KLOG.try_lock() {
        let _ = ring.write_fmt(args);
    }
}

/// All of the log (what is kept of it), oldest first.
pub fn text() -> String {
    let ring = KLOG.lock();
    let mut bytes = Vec::with_capacity(SIZE);
    if ring.full {
        bytes.extend_from_slice(&ring.buf[ring.head..]);
    }
    bytes.extend_from_slice(&ring.buf[..ring.head]);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The last `max` lines containing `filter` (any case; empty: every line).
pub fn lines(filter: &str, max: usize) -> Vec<String> {
    let text = text();
    let filter = filter.to_ascii_lowercase();
    let mut out: Vec<String> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && (filter.is_empty() || l.to_ascii_lowercase().contains(&filter)))
        .map(String::from)
        .collect();
    if out.len() > max {
        out.drain(..out.len() - max);
    }
    out
}

/// Status lines logged every second or so, left out of a crash report so
/// what led to the crash fits.
const CHATTER: &[&[u8]] = &[b"[DIST/", b"[MESH] Active peers", b"[GUI] perf:"];

/// The end of the log, whole lines and at most `max` bytes of them (each
/// cut at 255), into `w`, without the CHATTER. For the crash report: no
/// allocation, and a log left locked by what was interrupted (a hang's
/// NMI) is read anyway.
pub fn write_tail(w: &mut dyn core::fmt::Write, max: usize) {
    if KLOG.try_lock().is_none() {
        unsafe { KLOG.force_unlock() };
    }
    let Some(ring) = KLOG.try_lock() else { return };
    let have = if ring.full { SIZE } else { ring.head };
    let first = (ring.head + SIZE - have) % SIZE;
    let byte = |i: usize| ring.buf[(first + i) % SIZE];
    // The line [s, e) (e at its '\n' or the end): is it chatter?
    let chatter = |s: usize, e: usize| {
        CHATTER.iter().any(|c| e - s >= c.len() && (0..c.len()).all(|k| byte(s + k) == c[k]))
    };
    // Backwards: the earliest line start that keeps the kept lines in max.
    let mut used = 0usize;
    let mut from = have;
    let mut e = have;
    while e > 0 {
        let mut s = e - 1;
        while s > 0 && byte(s - 1) != b'\n' {
            s -= 1;
        }
        // A line cut by the ring's wrap isn't whole.
        if s == 0 && ring.full {
            break;
        }
        let len = (e - s).min(256);
        if !chatter(s, e) {
            if used + len > max {
                break;
            }
            used += len;
        }
        from = s;
        e = s;
    }
    // Forwards from there.
    let mut line = [0u8; 256];
    let mut s = from;
    while s < have {
        let mut e = s;
        while e < have && byte(e) != b'\n' {
            e += 1;
        }
        if !chatter(s, e) {
            let mut k = 0;
            for i in s..e {
                if k == 255 {
                    break;
                }
                let b = byte(i);
                line[k] = if (0x20..0x7F).contains(&b) { b } else { b'?' };
                k += 1;
            }
            line[k] = b'\n';
            let _ = w.write_str(core::str::from_utf8(&line[..=k]).unwrap_or(""));
        }
        s = e + 1;
    }
}
