// -----| the native apps' activity log |-----
//
// NATIVE_ABI_DESIGN.md §7: what a native app does outside its own windows,
// memory and folder gets a line in /etc/log/apps.log: time, user, app, pid,
// allowed or refused, the ability and its target. A repeat of the line
// before it is counted on that line ("(x3)") rather than written again.
// Refusals also go to the security log (security::access::seclog_line), and
// the first refusal of each ability for a process is shown as a notification.
// The app's start (with the abilities it has) and its end are logged too, so
// an app's history reads whole.
//
// System calls only queue lines; the main loop writes them (`flush`, as
// security::mode::flush_audit does), so no call waits on the disk, and the
// user's name (which needs the user database) is looked up there.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use super::App;
use crate::sched::process::Process;

pub const LOG_PATH: &str = "/etc/log/apps.log";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Started,
    Allowed,
    Refused,
    Ended,
    Placed,
    Mode,
    Grant,
}

struct Entry {
    /// When it happened, already as text.
    time: String,
    uid: u32,
    pid: u32,
    app: String,
    kind: Kind,
    /// "files.read /home/ann/notes.txt"
    what: String,
    /// Why, for a refusal.
    why: &'static str,
    count: u32,
}

/// Lines not yet written, and how many were dropped since the last write
/// (an app refused in a tight loop can't fill the kernel's memory).
static PENDING: Mutex<(Vec<Entry>, u32)> = Mutex::new((Vec::new(), 0));
const PENDING_MAX: usize = 4096;

/// (pid, ability bit) already shown as a notification.
static NOTIFIED: Mutex<BTreeSet<(u32, u64)>> = Mutex::new(BTreeSet::new());

/// Process `pid` ended (loader::on_process_exit): pids aren't given twice, so
/// what it was told about is never looked up again.
pub fn process_exited(pid: u32) {
    NOTIFIED.lock().retain(|&(p, _)| p != pid);
}

/// The time now as text: the shell's clock reading (the clock chip isn't read
/// here, where any CPU may be), or before it has one, the milliseconds since
/// start.
fn now_text() -> String {
    match crate::vsh::shell::wall_clock_cached() {
        Some(t) => alloc::format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second),
        None => alloc::format!("+{}ms", crate::arch::time::now_ms()),
    }
}

fn push(proc: &Process, app: &App, kind: Kind, what: String, why: &'static str) {
    push_as(proc, &app.id, kind, what, why);
}

/// `push` for a program known only by `app` (a Windows program without a
/// manifest: its file name).
fn push_as(proc: &Process, app: &str, kind: Kind, what: String, why: &'static str) {
    let uid = proc.uid.load(core::sync::atomic::Ordering::Relaxed);
    let mut p = PENDING.lock();
    let (list, dropped) = &mut *p;
    if let Some(last) = list.last_mut() {
        if last.pid == proc.pid && last.kind == kind && last.what == what && last.why == why {
            last.count = last.count.saturating_add(1);
            return;
        }
    }
    if list.len() >= PENDING_MAX {
        *dropped = dropped.saturating_add(1);
        return;
    }
    list.push(Entry { time: now_text(), uid, pid: proc.pid, app: String::from(app), kind, what, why, count: 1 });
}

fn ability_name(bit: u64) -> &'static str {
    veil_abi::ability::name(bit).unwrap_or("ability")
}

/// What the log says of an app's start, made while the loader still has
/// its manifest; `started` writes it once the process exists.
pub struct StartNote {
    id: String,
    what: String,
    /// A mesh kernel run: counted on the line before when that's the same.
    merge: bool,
}

pub fn start_note(app: &App) -> StartNote {
    let what = alloc::format!(
        "\"{}\" {} in {}, {} Mode, abilities: {}",
        app.name,
        if app.version.is_empty() { "-" } else { &app.version },
        app.folder,
        if app.performance() { "Performance" } else { "Security" },
        super::ability_names(app.abilities()),
    );
    StartNote { id: app.id.clone(), what, merge: false }
}

/// Add where the app starts (native/hw.rs) to its start line.
pub fn note_placement(note: &mut StartNote, what: &str) {
    note.what.push_str(", placed on ");
    note.what.push_str(what);
}

/// What the log says of a mesh kernel run for another node: its one line
/// (its end isn't logged, so a job's many pieces read as one line, counted).
pub fn kernel_note(app: &App, export: &str, from: &str) -> StartNote {
    StartNote { id: app.id.clone(), what: alloc::format!("mesh kernel {} for {} (no abilities)", export, from), merge: true }
}

/// What the log says of a cell's start (sec.cells): its function, its app
/// and what it may do.
pub fn cell_note(app: &App, export: &str, app_pid: u32) -> StartNote {
    let what = alloc::format!("cell {} of pid {}, {} Mode, abilities: {}", export, app_pid,
        if app.performance() { "Performance" } else { "Security" }, super::ability_names(app.abilities()));
    StartNote { id: app.id.clone(), what, merge: false }
}

/// The app started (loader, once nothing more can fail).
pub fn started(proc: &Process, note: StartNote) {
    let uid = proc.uid.load(core::sync::atomic::Ordering::Relaxed);
    let mut p = PENDING.lock();
    if note.merge {
        if let Some(last) = p.0.last_mut().filter(|l| l.kind == Kind::Started && l.app == note.id && l.what == note.what) {
            last.count = last.count.saturating_add(1);
            return;
        }
    }
    if p.0.len() >= PENDING_MAX {
        p.1 = p.1.saturating_add(1);
        return;
    }
    p.0.push(Entry { time: now_text(), uid, pid: proc.pid, app: note.id, kind: Kind::Started, what: note.what, why: "", count: 1 });
}

/// The app ended, however it ended (loader::on_process_exit).
pub fn ended(proc: &Process, app: &App) {
    let code = (*proc.exit_code.lock()).unwrap_or(0);
    push(proc, app, Kind::Ended, alloc::format!("code {}", code), "");
}

/// The app chose where it runs (veil_hw_place): `what` is the set granted.
pub fn placed(proc: &Process, app: &App, what: String) {
    push(proc, app, Kind::Placed, what, "");
}

/// The app's mode changed (mode.rs): `what` says from what to what and how
/// ("Security to Performance, answered in 12 ms").
pub fn mode(proc: &Process, app: &App, what: String) {
    push(proc, app, Kind::Mode, what, "");
}

/// The app used `bit` on `target` (outside its own folder).
pub fn allowed(proc: &Process, app: &App, bit: u64, target: &str) {
    push(proc, app, Kind::Allowed, alloc::format!("{} {}", ability_name(bit), target), "");
}

/// The app was refused `bit` on `target`, because `why`. `notify`: show
/// it (once per process and ability); false where security::mode already
/// has (the user's own limits).
pub fn refused(proc: &Process, app: &App, bit: u64, target: &str, why: &'static str, notify: bool) {
    let name = ability_name(bit);
    crate::serial_println!("[NATIVE] pid {} ({}): refused {} {} ({})", proc.pid, app.id, name, target, why);
    push(proc, app, Kind::Refused, alloc::format!("{} {}", name, target), why);
    if !notify {
        return;
    }
    let first = {
        let mut n = NOTIFIED.lock();
        if n.len() > 4096 {
            n.clear();
        }
        n.insert((proc.pid, bit))
    };
    if first {
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Security",
            &alloc::format!("{} was refused {} ({})", app.name_or_id(), name, why),
        );
    }
}

/// A Windows program without a `.veil` manifest made a native call
/// (NATIVE_ABI_DESIGN.md §8): refused, logged under its file name, and shown
/// once per process.
pub fn refused_no_manifest(proc: &Process, program: &str, id: u64) {
    let call = veil_abi::CALLS.iter().find(|c| c.number == id).map_or("an unknown native call", |c| c.export);
    let why = "a Windows program without a manifest (veilpack pack --windows)";
    crate::serial_println!("[NATIVE] pid {} ({}): refused {} ({})", proc.pid, program, call, why);
    push_as(proc, program, Kind::Refused, alloc::format!("native call {}", call), why);
    // Keyed apart from every ability bit.
    let first = {
        let mut n = NOTIFIED.lock();
        if n.len() > 4096 {
            n.clear();
        }
        n.insert((proc.pid, u64::MAX))
    };
    if first {
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Security",
            &alloc::format!("{} was refused native calls: it has no manifest", program),
        );
    }
}

/// A grant used (NATIVE_ABI_DESIGN.md §10): "sec.drop: files.write" and
/// the like.
pub fn grant(proc: &Process, app: &App, what: String) {
    crate::serial_println!("[NATIVE] pid {} ({}): {}", proc.pid, app.id, what);
    push(proc, app, Kind::Grant, what, "");
}

/// Writable and executable memory refused (W^X, Security Mode).
pub fn refused_wx(proc: &Process, app: &App) {
    crate::serial_println!("[NATIVE] pid {} ({}): writable and executable memory refused (W^X)", proc.pid, app.id);
    push(proc, app, Kind::Refused, String::from("memory writable and executable"), "W^X in Security Mode");
}

fn user_name(uid: u32) -> String {
    if uid == 0 {
        String::from("kernel")
    } else {
        crate::security::access::Owner::User(uid).describe()
    }
}

fn line(e: &Entry, user: &str) -> String {
    let mut s = alloc::format!("{} {} pid {} user {}: ", e.time, e.app, e.pid, user);
    match e.kind {
        Kind::Started => s.push_str("started "),
        Kind::Allowed => s.push_str("allowed "),
        Kind::Refused => s.push_str("refused "),
        Kind::Ended => s.push_str("ended, "),
        Kind::Placed => s.push_str("placed on "),
        Kind::Mode => s.push_str("mode "),
        Kind::Grant => s.push_str("grant "),
    }
    s.push_str(&e.what);
    if !e.why.is_empty() {
        s.push_str(" (");
        s.push_str(e.why);
        s.push(')');
    }
    if e.count > 1 {
        s.push_str(&alloc::format!(" (x{})", e.count));
    }
    s.push('\n');
    s
}

/// From the main loop (at most every 2 s), and with `now_ms` 0 whenever the
/// log must be complete (power-off, APPLOG): write what has collected.
pub fn flush(now_ms: u64) {
    static LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    use core::sync::atomic::Ordering;
    if now_ms != 0 && now_ms.wrapping_sub(LAST.load(Ordering::Relaxed)) < 2_000 {
        return;
    }
    LAST.store(now_ms, Ordering::Relaxed);
    let (entries, dropped) = match PENDING.try_lock() {
        Some(mut p) if !p.0.is_empty() || p.1 != 0 => (core::mem::take(&mut p.0), core::mem::take(&mut p.1)),
        _ => return,
    };
    let mut text = String::new();
    let mut names: Vec<(u32, String)> = Vec::new();
    for e in &entries {
        let user = match names.iter().find(|(u, _)| *u == e.uid) {
            Some((_, n)) => n.clone(),
            None => {
                let n = user_name(e.uid);
                names.push((e.uid, n.clone()));
                n
            }
        };
        let l = line(e, &user);
        if e.kind == Kind::Refused {
            let times = if e.count > 1 { alloc::format!(" (x{})", e.count) } else { String::new() };
            crate::security::access::seclog_line(&user, &alloc::format!("app {} (pid {}) refused {} ({}){}", e.app, e.pid, e.what, e.why, times));
        }
        text.push_str(&l);
    }
    if dropped != 0 {
        text.push_str(&alloc::format!("{} (activity log) {} lines dropped: too many at once\n", now_text(), dropped));
    }
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir(crate::security::access::SECURITY_LOG_DIR);
    let ok = match vfs.open(LOG_PATH) {
        Ok(f) => {
            let at = f.len();
            f.write_at(at, text.as_bytes()).and_then(|_| f.sync()).is_ok()
        }
        Err(_) => vfs.write_file(LOG_PATH, text.as_bytes()).is_ok(),
    };
    if !ok {
        crate::serial_println!("[NATIVE] activity log not written ({} bytes)", text.len());
    }
}

/// APPLOG: the log's lines for the app whose id is `app` or ends in
/// `.app` (any case), or every line if `app` is empty; at most `max`, the
/// latest.
pub fn lines_for(app: &str, max: usize) -> Vec<String> {
    flush(0);
    let data = crate::fs::vfs::VFS.read_file(LOG_PATH).unwrap_or_default();
    let text = String::from_utf8_lossy(&data);
    let want = app.to_ascii_lowercase();
    let suffix = alloc::format!(".{}", want);
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| {
            if want.is_empty() {
                return true;
            }
            // "<date> <time> <app> pid ..." (a clock-less time is one word).
            let words: Vec<&str> = l.split(' ').collect();
            let at = if words.first().is_some_and(|w| w.starts_with('+')) { 1 } else { 2 };
            words.get(at).is_some_and(|id| {
                let id = id.to_ascii_lowercase();
                id == want || id.ends_with(&suffix)
            })
        })
        .map(String::from)
        .collect();
    let skip = out.len().saturating_sub(max);
    out.drain(..skip);
    out
}
