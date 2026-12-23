//! sec.self_check (NATIVE_ABI_DESIGN.md §10, §11): an app asks whether it
//! is the package it was installed from, to refuse secrets if it isn't.
//!
//! - Which install: the exe the app was started from must be the entry
//!   program of the app installed under its own ID in the apps folder it
//!   is in (`/home/<user>/apps/<id>/<entry>`), by the kernel's record of it
//!   (native/package.rs, in `/etc`, which only root changes). Else the
//!   answer is NOT_INSTALLED.
//! - What's compared: every file in the record, read again and hashed
//!   (BLAKE3) against the hash the signed package gave it; and every file
//!   code runs from in the process (its images and executable file views,
//!   nt/demand.rs), which must be one of those files, or /SYSTEM's. A
//!   program file renamed away while it runs and the genuine one put back
//!   at its path is still caught: the running file is no longer in the
//!   folder.
//! - Files code runs from are sealed while it runs (fs/vfs.rs), from before
//!   the loader reads them: an INTACT answer holds for them until the app
//!   ends. Its other files can change after the call.
//!
//! The files are read on the calling thread, which gives up the CPU between
//! pieces; no lock is held meanwhile.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use veil_abi::{ability, self_check, status, SelfCheck, Status};

use super::{App, VeilSubsystem};
use crate::nt::file::SharedFile;
use crate::sched::process::Process;

/// How much is read and hashed at a time.
const CHUNK: usize = 64 * 1024;
/// Changed files named in the activity log and the security log.
const NAMED: usize = 8;

/// veil_self_check(out).
pub fn call(sub: &VeilSubsystem, proc: &Process, out: u64) -> Result<Status, Status> {
    let size: u32 = super::get(out)?;
    if (size as usize) < core::mem::size_of::<SelfCheck>() {
        return Err(status::TOO_SMALL);
    }
    sub.need(proc, ability::SEC_SELF_CHECK, "checking itself")?;
    let (answer, said, seclog) = check(&sub.app, proc.cr3);
    super::log::grant(proc, &sub.app, said);
    if let Some((user, line)) = seclog {
        crate::security::access::seclog_line(&user, &line);
    }
    super::put(out, answer).map(|()| status::OK)
}

/// `path` inside `folder` (case aside): the rest of it.
fn inside<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    let n = folder.len();
    (path.len() > n + 1 && path.is_char_boundary(n) && path[..n].eq_ignore_ascii_case(folder) && path.as_bytes()[n] == b'/')
        .then(|| &path[n + 1..])
}

/// The user, app ID and entry program of an exe in an apps folder.
fn place(exe: &str) -> Option<(&str, &str, &str)> {
    let rest = inside(exe, "/home")?;
    let (user, rest) = rest.split_once('/')?;
    let (apps, rest) = rest.split_once('/')?;
    if !apps.eq_ignore_ascii_case("apps") {
        return None;
    }
    let (id, entry) = rest.split_once('/')?;
    (!user.is_empty() && !id.is_empty() && !entry.is_empty()).then_some((user, id, entry))
}

/// BLAKE3 of the first `len` bytes of `file`, if it has them all; `bytes`
/// counts what was read.
fn hash(file: &SharedFile, len: u64, bytes: &mut u64) -> Option<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    let mut buf = alloc::vec![0u8; CHUNK];
    let mut off = 0u64;
    while off < len {
        let want = (len - off).min(CHUNK as u64) as usize;
        let n = file.read_at(off, &mut buf[..want]).ok()?;
        if n == 0 {
            return None;
        }
        h.update(&buf[..n]);
        off += n as u64;
        *bytes += n as u64;
        crate::sched::kthread::yield_if_slice_used(4);
    }
    Some(*h.finalize().as_bytes())
}

/// The answer, the activity log's line, and the security log's (the user
/// and the line) when something didn't match.
fn check(app: &App, cr3: u64) -> (SelfCheck, String, Option<(String, String)>) {
    let mut r = SelfCheck { size: core::mem::size_of::<SelfCheck>() as u32, result: self_check::NOT_INSTALLED, ..SelfCheck::default() };
    let not = |r: SelfCheck, why: &str| (r, format!("sec.self_check: not installed ({})", why), None);
    let Some((user, id, entry)) = place(&app.exe) else { return not(r, "not started from an apps folder") };
    if !id.eq_ignore_ascii_case(&app.id) {
        return not(r, "its folder isn't its ID's");
    }
    let Some(inst) = super::package::installed(user, id) else { return not(r, "no install record") };
    if !inst.entry.eq_ignore_ascii_case(entry) {
        return not(r, "not its entry program");
    }
    r.fingerprint = inst.fingerprint;
    r.files = inst.files.len() as u32;

    let mut changed: Vec<String> = Vec::new();
    // What code runs from: each must be one of the package's files (then
    // hashed below, as the same file) or /SYSTEM's.
    let mut running: Vec<(usize, Arc<SharedFile>)> = Vec::new();
    for f in crate::nt::demand::code_files(cr3) {
        let path = f.path();
        if inside(&path, "/system").is_some() {
            continue;
        }
        match inside(&path, &inst.folder).and_then(|rel| inst.files.iter().position(|(p, _, _)| p.eq_ignore_ascii_case(rel))) {
            Some(i) => running.push((i, f)),
            None => changed.push(format!("{} (runs, not from the package)", path)),
        }
    }
    for (i, (rel, size, want)) in inst.files.iter().enumerate() {
        let path = format!("{}/{}", inst.folder, rel);
        // The file open at that path is the one running, if it runs
        // (nt/file.rs keeps one per path, and it follows renames).
        let same = match crate::nt::file::open_mapped(&path) {
            Ok(f) if running.iter().any(|(j, g)| *j == i && !Arc::ptr_eq(g, &f)) => false,
            Ok(f) if f.len() == *size => hash(&f, *size, &mut r.bytes).is_some_and(|got| got == *want),
            _ => false,
        };
        if !same {
            changed.push(path);
        }
    }

    r.changed = changed.len() as u32;
    if changed.is_empty() {
        r.result = self_check::INTACT;
        return (r, format!("sec.self_check: intact ({} files, {} bytes)", r.files, r.bytes), None);
    }
    r.result = self_check::CHANGED;
    let mut named = changed.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if changed.len() > NAMED {
        named.push_str(&format!(" and {} more", changed.len() - NAMED));
    }
    let line = format!("self-check: {} isn't as installed: {}", app.id, named);
    (r, format!("sec.self_check: changed: {}", named), Some((String::from(user), line)))
}
