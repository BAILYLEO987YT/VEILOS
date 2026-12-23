//! The boot record, /etc/boot.state: how the last start ended, how many
//! failed in a row, and which build they were.
//!
//! One 512-byte sector of text, `key=value` a line, with a CRC. It is
//! written in place, straight to its sector (`Disk::write_through`): a start
//! that dies half way through a write leaves the old record or the new one,
//! and a start that is going wrong changes nothing else on the volume.
//! /etc is the system's: accounts can read it, only the kernel writes it.
//!
//! ```text
//! VEILOS BOOT 1
//! crc=0123abcd            CRC-32 of every line after this one
//! phase=starting          how far the start got (Phase)
//! step=Windows driver x   what it was doing
//! at=2026-12-23 15:52:35  when it started (the clock chip's time)
//! starts=1                failures in a row before the sign-in screen
//! desktops=0              failures in a row after it
//! next=normal             the next start, once: normal, safe or recovery
//! build=df8aea6|1|none    this build: id, failures in a row, how far it ever got
//! before=c1c337d|0|desktop   the build that ran before this one
//! fail=WHEN|BUILD|WHAT    the last failures, newest first (at most KEPT)
//! ```

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE: &str = "/etc/boot.state";
const HEADER: &str = "VEILOS BOOT 1\n";
const SECTOR: usize = 512;
/// Failures remembered.
const KEPT: usize = 3;
/// The longest description of one, in bytes.
const WHAT_MAX: usize = 100;

/// How far a start got. What the next start finds here decides whether it
/// counts as a failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// No record.
    None,
    /// Between the root volume and the sign-in screen: ending here failed.
    Starting,
    /// The sign-in screen is up. Turning the PC off here is no failure; a
    /// crash report is.
    SignIn,
    /// Someone signed in and the desktop hasn't been up long: ending here
    /// failed.
    Desktop,
    /// The desktop was up and stayed up.
    Good,
    /// Restarted or shut down on purpose before that, or stopped at the
    /// recovery screen.
    Closed,
    /// As Starting and SignIn, in safe mode.
    SafeStarting,
    Safe,
}

const PHASES: [(Phase, &str); 8] = [
    (Phase::None, "none"),
    (Phase::Starting, "starting"),
    (Phase::SignIn, "signin"),
    (Phase::Desktop, "desktop"),
    (Phase::Good, "good"),
    (Phase::Closed, "closed"),
    (Phase::SafeStarting, "safe-starting"),
    (Phase::Safe, "safe"),
];

/// What the next start is to be, once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    Normal,
    Safe,
    /// The recovery screen.
    Recovery,
}

const NEXTS: [(Next, &str); 3] = [(Next::Normal, "normal"), (Next::Safe, "safe"), (Next::Recovery, "recovery")];

/// The furthest a build ever got.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Reached {
    Nothing,
    SignIn,
    Desktop,
}

const REACHED: [(Reached, &str); 3] = [(Reached::Nothing, "none"), (Reached::SignIn, "signin"), (Reached::Desktop, "desktop")];

#[derive(Clone, Debug)]
pub struct Build {
    pub id: String,
    /// Starts of it that failed since the last that didn't.
    pub failed: u32,
    pub reached: Reached,
}

impl Build {
    pub fn new(id: &str) -> Build {
        Build { id: String::from(id), failed: 0, reached: Reached::Nothing }
    }

    fn text(&self) -> String {
        let reached = REACHED.iter().find(|r| r.0 == self.reached).map_or("none", |r| r.1);
        format!("{}|{}|{}", self.id, self.failed, reached)
    }

    fn parse(s: &str) -> Option<Build> {
        let mut f = s.split('|');
        let id = String::from(f.next().filter(|i| !i.is_empty())?);
        let failed = f.next()?.parse().ok()?;
        let reached = f.next()?;
        Some(Build { id, failed, reached: REACHED.iter().find(|r| r.1 == reached)?.0 })
    }
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub when: String,
    pub build: String,
    pub what: String,
}

#[derive(Clone, Debug)]
pub struct Record {
    pub phase: Phase,
    pub step: String,
    pub at: String,
    pub starts: u32,
    pub desktops: u32,
    pub next: Next,
    pub build: Build,
    pub before: Option<Build>,
    pub failures: Vec<Failure>,
}

/// `s` as one field: a line, no separators, at most `max` bytes.
fn field(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = if c == '|' || c.is_control() { ' ' } else { c };
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

impl Record {
    pub fn new(build: &str) -> Record {
        Record {
            phase: Phase::None, step: String::new(), at: String::new(), starts: 0, desktops: 0, next: Next::Normal,
            build: Build::new(build), before: None, failures: Vec::new(),
        }
    }

    /// Remember a failure of the build that ran then (`self.build`).
    pub fn note_failure(&mut self, what: &str) {
        let f = Failure { when: self.at.clone(), build: self.build.id.clone(), what: field(what, WHAT_MAX) };
        self.failures.insert(0, f);
        self.failures.truncate(KEPT);
    }

    fn sector(&self) -> [u8; SECTOR] {
        let phase = PHASES.iter().find(|p| p.0 == self.phase).map_or("none", |p| p.1);
        let next = NEXTS.iter().find(|n| n.0 == self.next).map_or("normal", |n| n.1);
        let mut body = format!("phase={}\nstep={}\nat={}\nstarts={}\ndesktops={}\nnext={}\nbuild={}\n",
            phase, field(&self.step, 48), field(&self.at, 19), self.starts.min(999), self.desktops.min(999), next, self.build.text());
        if let Some(b) = &self.before {
            body.push_str(&format!("before={}\n", b.text()));
        }
        let room = SECTOR - HEADER.len() - "crc=00000000\n".len();
        for f in &self.failures {
            let line = format!("fail={}|{}|{}\n", field(&f.when, 19), f.build, f.what);
            if body.len() + line.len() > room {
                break;
            }
            body.push_str(&line);
        }
        let text = format!("{}crc={:08x}\n{}", HEADER, crc32(body.as_bytes()), body);
        let mut s = [0u8; SECTOR];
        let n = text.len().min(SECTOR);
        s[..n].copy_from_slice(&text.as_bytes()[..n]);
        s
    }

    fn parse(bytes: &[u8]) -> Option<Record> {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = core::str::from_utf8(&bytes[..end]).ok()?;
        let (crc, body) = text.strip_prefix(HEADER)?.strip_prefix("crc=")?.split_once('\n')?;
        if u32::from_str_radix(crc, 16).ok()? != crc32(body.as_bytes()) {
            return None;
        }
        let mut r = Record::new("");
        for line in body.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "phase" => r.phase = PHASES.iter().find(|p| p.1 == v)?.0,
                "step" => r.step = String::from(v),
                "at" => r.at = String::from(v),
                "starts" => r.starts = v.parse().ok()?,
                "desktops" => r.desktops = v.parse().ok()?,
                "next" => r.next = NEXTS.iter().find(|n| n.1 == v)?.0,
                "build" => r.build = Build::parse(v)?,
                "before" => r.before = Build::parse(v),
                "fail" => {
                    let mut f = v.splitn(3, '|');
                    if let (Some(when), Some(build), Some(what)) = (f.next(), f.next(), f.next()) {
                        r.failures.push(Failure { when: String::from(when), build: String::from(build), what: String::from(what) });
                    }
                }
                _ => {}
            }
        }
        Some(r)
    }

    /// The record on the disk; None if there is none, or it is damaged (it
    /// then starts again: a damaged record is no evidence of a failed start).
    pub fn load() -> Option<Record> {
        let bytes = crate::fs::vfs::VFS.read_file(FILE).ok()?;
        let r = Record::parse(&bytes);
        if r.is_none() {
            crate::serial_println!("[RECOVERY] {} is damaged: starting a new one", FILE);
        }
        r
    }

    /// Write it to its sector. False if it isn't kept (a read-only volume).
    pub fn save(&self) -> bool {
        let vfs = &crate::fs::vfs::VFS;
        let sector = self.sector();
        // Where the file is, looked up each time: writing to where it was
        // once would write into another file if it had moved.
        let place = || vfs.file_sectors(FILE).filter(|(_, l)| l.len() == 1);
        let mut at = place();
        if at.is_none() {
            // The first time: make it, and have its place on the disk before
            // it is written behind the filesystem's back.
            let _ = vfs.create_dir("/etc");
            if vfs.write_file(FILE, &sector).is_err() {
                return false;
            }
            crate::fs::block::flush_all();
            at = place();
        }
        match at {
            Some((disk, lbas)) => disk.write_through(lbas[0], &sector),
            // A filesystem that can't say where: the ordinary write above
            // or here.
            None => vfs.write_file(FILE, &sector).is_ok(),
        }
    }
}
