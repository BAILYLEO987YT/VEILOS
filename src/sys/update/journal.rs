//! What an update in progress has done, on the VEILOS volume.
//!
//! `/var/update/state.0` and `.1`, written in turn with a sequence number and
//! a CRC: a power cut while one is written leaves the other.

use alloc::format;
use alloc::string::{String, ToString};

use super::manifest::{hex, unhex};
use crate::fs::vfs::VFS;

pub const DIR: &str = "/var/update";
const FILES: [&str; 2] = ["/var/update/state.0", "/var/update/state.1"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Nothing under way. `note` may say how the last one ended.
    Idle,
    /// The package is (partly) downloaded.
    Downloading,
    /// Checked and unpacked, backups made; nothing installed is changed.
    Ready,
    /// The administrator said: at the next start.
    Scheduled,
    /// The old kernel is putting the new files in place.
    Applying,
    /// The new files are in place; the new kernel gets its try.
    Trial,
    /// The old files are being put back.
    RollingBack,
}

const PHASES: [(Phase, &str); 7] = [
    (Phase::Idle, "idle"),
    (Phase::Downloading, "downloading"),
    (Phase::Ready, "ready"),
    (Phase::Scheduled, "scheduled"),
    (Phase::Applying, "applying"),
    (Phase::Trial, "trial"),
    (Phase::RollingBack, "rolling-back"),
];

#[derive(Clone, Debug)]
pub struct State {
    pub seq: u32,
    pub phase: Phase,
    /// The build coming, and the one it comes from.
    pub to: String,
    pub to_date: String,
    pub to_built: u64,
    pub from: String,
    pub from_built: u64,
    /// The package's hash and size.
    pub sha256: [u8; 32],
    pub size: u64,
    /// The plan's hash.
    pub plan: [u8; 32],
    /// How often applying was started.
    pub attempts: u32,
    pub note: String,
}

impl State {
    pub fn idle(note: &str) -> State {
        State {
            seq: 0, phase: Phase::Idle, to: String::new(), to_date: String::new(), to_built: 0, from: String::new(), from_built: 0,
            sha256: [0; 32], size: 0, plan: [0; 32], attempts: 0, note: note.to_string(),
        }
    }

    fn parse(bytes: &[u8]) -> Option<State> {
        let text = core::str::from_utf8(bytes).ok()?;
        let (crc, body) = text.strip_prefix("VEILOS UPDATE STATE 1\ncrc=")?.split_once('\n')?;
        if u32::from_str_radix(crc, 16).ok()? != crate::sys::archive::crc32(0, body.as_bytes()) {
            return None;
        }
        let mut s = State::idle("");
        for l in body.lines() {
            let (k, v) = l.split_once('=')?;
            match k {
                "seq" => s.seq = v.parse().ok()?,
                "phase" => s.phase = PHASES.iter().find(|p| p.1 == v)?.0,
                "to" => s.to = v.into(),
                "to-date" => s.to_date = v.into(),
                "to-built" => s.to_built = v.parse().ok()?,
                "from" => s.from = v.into(),
                "from-built" => s.from_built = v.parse().ok()?,
                "sha256" => s.sha256 = unhex(v)?,
                "size" => s.size = v.parse().ok()?,
                "plan" => s.plan = unhex(v)?,
                "attempts" => s.attempts = v.parse().ok()?,
                "note" => s.note = v.into(),
                _ => {}
            }
        }
        Some(s)
    }

    /// The newer good one; idle if there is none.
    pub fn load() -> State {
        let read = |f: &str| VFS.read_file(f).ok().and_then(|b| State::parse(&b));
        match (read(FILES[0]), read(FILES[1])) {
            (Some(a), Some(b)) => if (b.seq.wrapping_sub(a.seq) as i32) > 0 { b } else { a },
            (a, b) => a.or(b).unwrap_or_else(|| State::idle("")),
        }
    }

    /// Keep it, on the disk before this returns.
    pub fn save(&mut self) -> Result<(), String> {
        self.seq = self.seq.wrapping_add(1);
        let phase = PHASES.iter().find(|p| p.0 == self.phase).map_or("idle", |p| p.1);
        let body = format!(
            "seq={}\nphase={}\nto={}\nto-date={}\nto-built={}\nfrom={}\nfrom-built={}\nsha256={}\nsize={}\nplan={}\nattempts={}\nnote={}\n",
            self.seq, phase, self.to, self.to_date, self.to_built, self.from, self.from_built, hex(&self.sha256), self.size, hex(&self.plan),
            self.attempts, self.note.replace(['\n', '\r'], " "),
        );
        let text = format!("VEILOS UPDATE STATE 1\ncrc={:08x}\n{}", crate::sys::archive::crc32(0, body.as_bytes()), body);
        let _ = VFS.create_dir("/var");
        let _ = VFS.create_dir(DIR);
        VFS.write_file(FILES[(self.seq % 2) as usize], text.as_bytes()).map_err(|e| format!("the update's state can't be written ({:?})", e))?;
        if !crate::fs::block::flush_all() {
            return Err("the disk didn't confirm a write".into());
        }
        Ok(())
    }
}
