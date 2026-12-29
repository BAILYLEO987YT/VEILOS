//! Updating VEILOS from inside VEILOS (UPDATE_DESIGN.md).
//!
//! An administrator asks for each step (terminal UPDATE CHECK, DOWNLOAD,
//! APPLY; Settings, System); nothing is looked up, downloaded or installed
//! otherwise:
//!
//!   check     read the release's description (manifest.rs) over HTTPS
//!             (net/https), compare its build with this one
//!   download  the package, resumed where it stopped, its SHA-256 checked;
//!             then unpacked and checked beside the installed system (files.rs)
//!   apply     marks it for the next start. Then `at_boot`, in the old
//!             kernel, before anything else reads the volume: the new files go
//!             in place, the boot record gives the new kernel one try, restart
//!
//! The new kernel's try ends well with a good start, which is sys/recovery's
//! to say (`proved`). If it ends any other way than by shutting down or
//! restarting properly, the boot selector is already back on the old kernel,
//! whose `at_boot` puts the old files back.

pub mod bootslot;
mod files;
mod journal;
mod manifest;
#[allow(dead_code)]
mod record;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use sha2::Digest;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::net::https;
use crate::{println, serial_println};
use journal::{Phase, State};
pub use journal::DIR;
pub use manifest::hex;
use manifest::Manifest;
use record::Name;

pub const COMMIT: &str = env!("VEILOS_COMMIT");
pub const DATE: &str = env!("VEILOS_DATE");

/// When this build's commit was made (Unix time; 0: unknown).
pub fn built() -> u64 {
    env!("VEILOS_BUILT").parse().unwrap_or(0)
}

const SERVER: &str = "https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/";
/// Another server, for testing or a private one: "server=https://.../" and
/// "ca=/path/to/ca.der". Only root can write in /etc.
const CONFIG: &str = "/etc/update.conf";
const DESCRIPTION: &str = "VEILOS-update.txt";
const SIGNATURE: &str = "VEILOS-update.sig";
const PACKAGE: &str = "/var/update/package.zip";

/// A new build that isn't at the sign-in screen after this long is stuck.
const START_MS: u64 = 5 * 60_000;
/// Applying was started this often and never finished: give up on it.
const ATTEMPTS: u32 = 3;
/// A dropped connection is tried again this often without anything new coming.
const RETRIES: u32 = 5;

// -----| what is known now |-----

struct Live {
    /// The release found, if it is newer.
    offer: Option<Manifest>,
    /// What to tell people.
    text: String,
}

static LIVE: Mutex<Live> = Mutex::new(Live { offer: None, text: String::new() });
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// The state's phase, for those who can't read the disk: the painter.
static PHASE: AtomicU8 = AtomicU8::new(0);

fn say(text: String) {
    serial_println!("[UPDATE] {}", text);
    LIVE.lock().text = text;
}

fn note_phase(p: Phase) {
    PHASE.store(match p { Phase::Idle => 0, Phase::Downloading => 1, Phase::Ready => 2, Phase::Scheduled => 3, _ => 4 }, Ordering::Release);
}

fn save(s: &mut State) -> Result<(), String> {
    s.save()?;
    note_phase(s.phase);
    Ok(())
}

/// This build, for people.
pub fn version() -> String {
    format!("{} ({})", COMMIT, DATE)
}

fn stopped() -> bool {
    STOP.load(Ordering::Acquire)
}

// -----| the server |-----

struct Server {
    base: String,
    trust: https::Trust,
    own: bool,
}

/// What to do when it can't be found out whether the server's certificate was
/// revoked. (One known to be revoked is always refused.)
///
/// Until releases are signed, the certificate is all that says an update is
/// VEILOS's. Whoever has a revoked one and sits in the way can also keep the
/// answer from coming, so no answer refuses: an update can wait, and nothing
/// but the update waits for it. Once releases are signed, a server that isn't
/// the right one can't make an update VEILOS takes, and it goes on.
///
/// A certificate that names nobody to ask passes either way. Only the
/// authority that issued it can leave that out, as is done for ones that last
/// a few days.
fn revocation_policy() -> https::Policy {
    https::Policy { ignore_no_source: true, ignore_offline: manifest::root_key().is_some() }
}

fn server() -> Result<Server, String> {
    let text = VFS.read_file(CONFIG).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
    let get = |k: &str| text.lines().map(str::trim).find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().to_string());
    let base = get("server");
    let ca = match get("ca") {
        Some(p) => Some(VFS.read_file(&p).map_err(|e| format!("{} names a CA that can't be read, {} ({:?})", CONFIG, p, e))?),
        None => None,
    };
    let own = base.is_some() || ca.is_some();
    let trust = https::Trust::new(ca.as_deref(), revocation_policy()).map_err(|e| e.to_string())?;
    let mut base = base.unwrap_or_else(|| SERVER.into());
    if !base.ends_with('/') {
        base.push('/');
    }
    Ok(Server { base, trust, own })
}

/// The release's description, its signature checked if VEILOS has a key.
fn fetch() -> Result<Manifest, String> {
    let s = server()?;
    if s.own {
        serial_println!("[UPDATE] server from {}: {}", CONFIG, s.base);
    }
    let text = https::get_small(&format!("{}{}", s.base, DESCRIPTION), 8192, &s.trust, &stopped).map_err(|e| e.to_string())?;
    if let Some(root) = manifest::root_key() {
        let sig = https::get_small(&format!("{}{}", s.base, SIGNATURE), 8192, &s.trust, &stopped)
            .map_err(|e| match e {
                https::Error::Http(e) => format!("the release isn't signed, and this VEILOS only takes signed ones ({})", e),
                e => format!("the release's signature couldn't be fetched: {}", e),
            })?;
        manifest::check_signature(&root, &text, &sig, https::unix_now())?;
    }
    Manifest::parse(&text)
}

// -----| the steps |-----

/// Run `f` on a thread of its own; what it returns is what people are told.
fn job(f: impl FnOnce() -> Result<String, String> + Send + 'static) -> Result<(), String> {
    if ON_TRIAL.load(Ordering::Acquire) {
        return Err("this build is still being tried; wait until it has been up for a moment".into());
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("an update is already being worked on (UPDATE STATUS)".into());
    }
    STOP.store(false, Ordering::Release);
    crate::sched::kthread::spawn("update", move || {
        match f() {
            Ok(s) => say(s),
            Err(e) => {
                say(format!("Failed: {}", e));
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Update", &e);
            }
        }
        BUSY.store(false, Ordering::Release);
    });
    Ok(())
}

/// Look for a newer build.
pub fn check() -> Result<(), String> {
    job(|| {
        say("Looking for a newer VEILOS...".into());
        LIVE.lock().offer = None;
        let m = fetch()?;
        if built() == 0 {
            return Err(format!("this build doesn't know its own age, so it can't tell whether {} is newer", m.commit));
        }
        if m.built <= built() || m.commit == COMMIT {
            return Ok(format!("VEILOS is up to date: {}. The latest release is {} ({}).", version(), m.commit, m.date));
        }
        let text = format!("VEILOS {} ({}) is available: {} to download. This is {}.", m.commit, m.date, crate::vsh::system_api::size_text(m.size), version());
        LIVE.lock().offer = Some(m);
        Ok(text)
    })
}

/// Download and check the update found, and get it ready beside this system.
pub fn download() -> Result<(), String> {
    let m = LIVE.lock().offer.clone().ok_or("look for an update first (UPDATE CHECK)")?;
    // Say why it couldn't be installed before fetching it.
    bootslot::read()?;
    if VFS.root_mount().is_none_or(|r| !r.fs.fs_name().starts_with("FAT")) {
        return Err("VEILOS's volume isn't FAT32, which the PC's firmware needs to start an update".into());
    }
    job(move || {
        let mut s = State::load();
        if !(s.phase == Phase::Downloading && s.sha256 == m.sha256) {
            if !s.to.is_empty() {
                files::clear();
                files::remove_tree(&bootslot::dir(&s.to));
            }
            s = State {
                seq: s.seq, phase: Phase::Downloading, to: m.commit.clone(), to_date: m.date.clone(), to_built: m.built,
                from: COMMIT.into(), from_built: built(), sha256: m.sha256, size: m.size, ..State::idle("")
            };
            save(&mut s)?;
        }
        let have = VFS.stat(PACKAGE).map_or(0, |f| f.size);
        // The rest of it, unpacked, a backup of all it replaces, and room to
        // put the files in place.
        let need = m.size.saturating_sub(have) + 2 * m.unpacked + (32 << 20);
        if let Some(free) = VFS.free_bytes("/") {
            if free < need {
                return Err(format!("the disk is too full: the update needs {} free and there is {}",
                    crate::vsh::system_api::size_text(need), crate::vsh::system_api::size_text(free)));
            }
        }
        transfer(&m)?;
        say("Checking the update and getting it ready...".into());
        let plan = files::prepare(PACKAGE, &m.commit, &stopped, &|done, all| {
            LIVE.lock().text = format!("Getting the update ready: {}%", done * 100 / all.max(1));
        });
        match plan {
            Ok(p) => s.plan = p,
            Err(e) => {
                files::clear();
                files::remove_tree(&bootslot::dir(&m.commit));
                s = State { seq: s.seq, ..State::idle("") };
                save(&mut s)?;
                return Err(e);
            }
        }
        s.phase = Phase::Ready;
        save(&mut s)?;
        let _ = VFS.delete_file(PACKAGE);
        Ok(format!("VEILOS {} ({}) is ready. Nothing is installed until you say so.", m.commit, m.date))
    })
}

/// Get the package, going on from what is already there; checked whole.
fn transfer(m: &Manifest) -> Result<(), String> {
    const SYNC: u64 = 1 << 20;
    let s = server()?;
    let url = format!("{}{}", s.base, m.file);
    let mut again = false;
    loop {
        if VFS.stat(PACKAGE).is_none() {
            VFS.write_file(PACKAGE, &[]).map_err(|e| format!("the disk can't take the download ({:?})", e))?;
        }
        let f = VFS.open(PACKAGE).map_err(|e| format!("{}: {:?}", PACKAGE, e))?;
        let (mut have, mut tries) = (f.len(), 0);
        if have > m.size {
            f.set_len(0).map_err(|e| format!("{}: {:?}", PACKAGE, e))?;
            have = 0;
        }
        if have > 0 {
            serial_println!("[UPDATE] going on from {} of {} bytes", have, m.size);
        }
        while have < m.size {
            let (start, mut synced) = (have, have);
            let r = https::get(&url, have, m.size, &s.trust, &stopped, &mut |at, data| {
                f.write_at(at, data).map_err(|e| format!("the disk can't take the download ({:?}; is it full?)", e))?;
                have = at + data.len() as u64;
                if have >= synced + SYNC || have < synced {
                    f.sync().map_err(|e| format!("the disk can't take the download ({:?})", e))?;
                    synced = have;
                }
                LIVE.lock().text = format!("Downloading VEILOS {}: {}% of {}", m.commit, have * 100 / m.size, crate::vsh::system_api::size_text(m.size));
                Ok(())
            });
            let _ = f.sync();
            match r {
                Ok(()) if have < m.size => return Err("the server's file is shorter than the release says".into()),
                Ok(()) => {}
                Err(https::Error::Stopped) => return Err("stopped; UPDATE DOWNLOAD goes on from here".into()),
                Err(https::Error::Network(e)) => {
                    tries = if have > start { 0 } else { tries + 1 };
                    if tries >= RETRIES {
                        return Err(format!("{}; what came is kept, and UPDATE DOWNLOAD goes on from there", e));
                    }
                    say(format!("The connection dropped at {}% ({}); trying again", have * 100 / m.size, e));
                    let until = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + 1000 * (1 + tries as u64);
                    while crate::arch::interrupts::TICKS.load(Ordering::Relaxed) < until && !stopped() {
                        crate::sched::kthread::prepare_block();
                        crate::sched::kthread::block(Some(until));
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        say("Checking the download...".into());
        let got: files::Hash = files::hash_open(&f, m.size)?.finalize().into();
        if got == m.sha256 {
            serial_println!("[UPDATE] the package's SHA-256 is right");
            return Ok(());
        }
        drop(f);
        let _ = VFS.delete_file(PACKAGE);
        // A part kept from before (a power cut) may be what is wrong: once
        // more from the start, then it is the server's.
        if again {
            return Err("the download isn't what the release says (its SHA-256 is wrong), so it was thrown away".into());
        }
        again = true;
        say("The download isn't what the release says; once more from the start".into());
    }
}

/// Install it at the next start.
pub fn schedule() -> Result<String, String> {
    if BUSY.load(Ordering::Acquire) {
        return Err("an update is still being worked on (UPDATE STATUS)".into());
    }
    let mut s = State::load();
    match s.phase {
        Phase::Ready => {}
        Phase::Scheduled => return Ok(waiting(&s)),
        _ => return Err("there is no update ready to install (UPDATE CHECK, then UPDATE DOWNLOAD)".into()),
    }
    bootslot::read()?;
    s.phase = Phase::Scheduled;
    s.attempts = 0;
    save(&mut s)?;
    say(waiting(&s));
    Ok(waiting(&s))
}

fn waiting(s: &State) -> String {
    format!("VEILOS {} ({}) is installed when VEILOS next starts. It restarts once more by itself.", s.to, s.to_date)
}

/// Stop what's under way, or forget what was downloaded.
pub fn cancel() -> Result<String, String> {
    if BUSY.load(Ordering::Acquire) {
        STOP.store(true, Ordering::Release);
        return Ok("Stopping.".into());
    }
    let mut s = State::load();
    match s.phase {
        Phase::Downloading | Phase::Ready | Phase::Scheduled => {
            files::clear();
            files::remove_tree(&bootslot::dir(&s.to));
            s = State { seq: s.seq, ..State::idle("") };
            save(&mut s)?;
            say("The update was thrown away. Nothing was installed.".into());
            Ok("The update was thrown away. Nothing was installed.".into())
        }
        _ => Err("there is no update to cancel".into()),
    }
}

/// UPDATE STATUS, for online updates.
pub fn status() -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("This is VEILOS {}.", version()));
    let (text, offer) = {
        let l = LIVE.lock();
        (l.text.clone(), l.offer.is_some())
    };
    out.push(if text.is_empty() { "Not looked for an update since VEILOS started.".into() } else { text });
    if !BUSY.load(Ordering::Acquire) {
        out.push(match PHASE.load(Ordering::Acquire) {
            1 => "A download was begun: UPDATE CHECK and UPDATE DOWNLOAD go on with it.".into(),
            2 => "Ready: UPDATE APPLY installs it at the next start; UPDATE CANCEL throws it away.".into(),
            3 => "Restart to install it; UPDATE CANCEL throws it away.".into(),
            _ if offer => "UPDATE DOWNLOAD gets it.".into(),
            _ => String::new(),
        });
    }
    if let Ok(s) = server() {
        if s.own {
            out.push(format!("Server ({}): {}", CONFIG, s.base));
        }
    }
    out.push(match manifest::root_key() {
        Some(_) => "Releases must be signed.".into(),
        None => "Releases aren't signed yet: an update is as safe as GitHub's account and HTTPS.".into(),
    });
    out.retain(|l| !l.is_empty());
    out
}

/// For Settings: what to show, and what the button does next ("" none).
pub fn summary() -> (String, &'static str) {
    let l = LIVE.lock();
    let text = if l.text.is_empty() { "VEILOS looks for updates only when you ask.".into() } else { l.text.clone() };
    let next = if BUSY.load(Ordering::Acquire) {
        "stop"
    } else {
        match PHASE.load(Ordering::Acquire) {
            2 => "install",
            3 => "restart",
            4 => "",
            _ if l.offer.is_some() => "download",
            _ => "check",
        }
    };
    (text, next)
}

/// Settings' button.
pub fn step(what: &str) -> Result<(), String> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    match what {
        "check" => check(),
        "download" => download(),
        "install" => schedule().map(|_| ()),
        "stop" | "cancel" => cancel().map(|_| ()),
        _ => Err("nothing to do".into()),
    }
}

// -----| starting |-----

static ON_TRIAL: AtomicBool = AtomicBool::new(false);
static WENT_BACK: AtomicBool = AtomicBool::new(false);

/// Restart from here, where accounts and settings aren't loaded and so
/// mustn't be saved (power::reboot would).
fn restart() -> ! {
    crate::fs::block::flush_all();
    crate::fs::vfs::VFS.settle_all();
    crate::sys::power::reset(crate::sys::power::Method::Any)
}

/// Early in every start, the volume mounted and nothing read from it: go on
/// with an update, or put the old system back.
pub fn at_boot() {
    if VFS.stat(DIR).is_none() {
        return;
    }
    let mut s = State::load();
    note_phase(s.phase);
    if s.phase == Phase::Idle {
        if !s.note.is_empty() {
            LIVE.lock().text = s.note.clone();
        }
        return tidy();
    }
    let here = (COMMIT, built());
    let from = (s.from.as_str(), s.from_built) == here;
    let to = (s.to.as_str(), s.to_built) == here;
    serial_println!("[UPDATE] {:?}: {} -> {}; this is {} from {}", s.phase, s.from, s.to, COMMIT,
        if bootslot::running().is_empty() { "the boot partition".into() } else { bootslot::dir(&bootslot::running()) });
    if !from && !to {
        // UPDATE <disk> or an install replaced the system meanwhile: these
        // files are another build's.
        serial_println!("[UPDATE] left over from another system: thrown away");
        files::clear();
        let _ = bootslot::change(|r| {
            r.trial = Name::NONE;
            r.tries = 0;
        });
        let _ = save(&mut State { seq: s.seq, ..State::idle("") });
        return;
    }
    match s.phase {
        // F8: the recovery screen first. The update waits for the next start.
        Phase::Scheduled if from && crate::sys::recovery::wanted() => {
            serial_println!("[UPDATE] F8 was pressed: installed at the next start instead");
            LIVE.lock().text = waiting(&s);
        }
        Phase::Scheduled | Phase::Applying if from => {
            s.attempts += 1;
            if s.attempts > ATTEMPTS {
                return back(s, "it couldn't be put in place");
            }
            println!("\nInstalling VEILOS {}. Don't turn off the PC.", s.to);
            s.phase = Phase::Applying;
            if let Err(e) = save(&mut s) {
                return failed(s, &e);
            }
            match files::apply(&s.plan) {
                Ok(n) => serial_println!("[UPDATE] {} files in place", n),
                Err(e) => return back(s, &e),
            }
            s.phase = Phase::Trial;
            if let Err(e) = save(&mut s) {
                return back(s, &e);
            }
            try_new(s)
        }
        // The files are in place, but the new kernel never got its try.
        Phase::Trial if from && bootslot::read().is_ok_and(|r| r.trial.as_str() != s.to) => try_new(s),
        Phase::Trial if from => {
            let why = match bootslot::read() {
                Ok(r) if r.result == record::RESULT_NOT_LOADED => "the PC's firmware couldn't load it",
                _ => "it didn't get to a working desktop",
            };
            back(s, why)
        }
        Phase::Trial => {
            if bootslot::read().is_ok_and(|r| r.good.as_str() == s.to && r.trial.is_none()) {
                // The power went between the two writes of `confirm`.
                return confirmed(s);
            }
            println!("\nVEILOS {} is starting for the first time.", s.to);
            ON_TRIAL.store(true, Ordering::Release);
            LIVE.lock().text = format!("VEILOS {} is being tried: it stays once the desktop has been up for a moment.", s.to);
            #[cfg(feature = "update-test-panic")]
            panic!("update-test-panic: this build is made to fail");
            #[cfg(feature = "update-test-stall")]
            loop {
                core::hint::spin_loop();
            }
        }
        Phase::RollingBack if from => back(s, ""),
        // Downloading, ready: they wait for the administrator.
        _ => {
            LIVE.lock().text = match s.phase {
                Phase::Ready => format!("VEILOS {} ({}) is ready.", s.to, s.to_date),
                Phase::Downloading => format!("The download of VEILOS {} was interrupted.", s.to),
                _ => String::new(),
            };
        }
    }
}

/// The files are in place: the new kernel's one try, now.
fn try_new(s: State) {
    let set = Name::new(&s.to).ok_or_else(|| String::from("a build's name that can't be used")).and_then(|name| {
        bootslot::change(|r| {
            r.trial = name;
            r.tries = 1;
            r.result = record::RESULT_NONE;
        })
    });
    match set {
        Ok(_) => {
            println!("Restarting into VEILOS {}.", s.to);
            serial_println!("[UPDATE] restarting into {}", s.to);
            restart()
        }
        Err(e) => back(s, &e),
    }
}

/// Put the old system's files back; this kernel is the old one.
fn back(mut s: State, why: &str) {
    println!("\nThe update to VEILOS {} didn't work. Putting VEILOS {} back.", s.to, s.from);
    if !why.is_empty() {
        s.note = why.into();
    }
    s.phase = Phase::RollingBack;
    // Even unsaved: rolling back again does no harm.
    if let Err(e) = save(&mut s) {
        serial_println!("[UPDATE] {}", e);
    }
    // The new kernel must not be started on the old files.
    if let Err(e) = bootslot::change(|r| {
        r.trial = Name::NONE;
        r.tries = 0;
    }) {
        serial_println!("[UPDATE] {}", e);
    }
    WENT_BACK.store(true, Ordering::Release);
    match files::roll_back(&s.plan) {
        Ok(n) => {
            serial_println!("[UPDATE] {} files put back", n);
            let why = s.note.clone();
            failed(s, &why);
        }
        Err(e) => {
            // The backups stay, and the next start tries again.
            serial_println!("[UPDATE] {}", e);
            tell(true, &format!("The update to VEILOS {} failed, and not everything could be put back: {}. VEILOS tries again when it next starts.", s.to, e));
        }
    }
}

fn failed(s: State, why: &str) {
    let text = format!("VEILOS {} wasn't installed: {}. This is VEILOS {}, as before.", s.to, why, version());
    let slot = bootslot::dir(&s.to);
    files::clear();
    files::remove_tree(&slot);
    let _ = save(&mut State { seq: s.seq, ..State::idle(&text) });
    tell(true, &text);
}

fn tell(bad: bool, text: &str) {
    use crate::gui::desktop::NotifCategory;
    say(text.into());
    crate::gui::desktop::notify(if bad { NotifCategory::Warning } else { NotifCategory::Success }, "Update", text);
}

/// Slots nothing points to: old kernels, and those of updates thrown away.
fn tidy() {
    let Ok(r) = bootslot::read() else { return };
    let Ok(list) = VFS.list_dir(bootslot::SLOTS) else { return };
    let running = bootslot::running();
    for e in list {
        if e.file_type == crate::fs::vfs::FileType::Directory && ![r.good.as_str(), r.trial.as_str(), &running].iter().any(|k| e.name.eq_ignore_ascii_case(k)) {
            serial_println!("[UPDATE] removing the old kernel in {}", bootslot::dir(&e.name));
            files::remove_tree(&bootslot::dir(&e.name));
        }
    }
}

/// Is this a new build that hasn't proved itself?
pub fn on_trial() -> bool {
    ON_TRIAL.load(Ordering::Acquire)
}

/// Was an update taken back at this start (its files, and the boot record)?
pub fn went_back() -> bool {
    WENT_BACK.load(Ordering::Acquire)
}

/// A good start (sys/recovery decides what that is): a new build on trial
/// has proved itself.
pub fn proved() {
    if ON_TRIAL.swap(false, Ordering::AcqRel) {
        crate::sched::kthread::spawn("update", confirm);
    }
}

/// The new build works. The boot record decides; the rest is tidying.
fn confirm() {
    let s = State::load();
    let done = Name::new(&s.to).ok_or_else(|| String::from("a build's name that can't be used")).and_then(|name| {
        bootslot::change(|r| {
            r.good = name;
            r.trial = Name::NONE;
            r.tries = 0;
            r.result = record::RESULT_NONE;
        })
    });
    match done {
        Ok(_) => confirmed(s),
        Err(e) => tell(true, &format!("VEILOS {} works, but that couldn't be noted ({}): the next start goes back to {}.", s.to, e, s.from)),
    }
}

fn confirmed(s: State) {
    let text = format!("VEILOS was updated from {} to {} ({}).", s.from, s.to, s.to_date);
    files::keep_list();
    files::clear();
    let _ = save(&mut State { seq: s.seq, ..State::idle(&text) });
    tidy();
    tell(false, &text);
}

/// Does a new build on trial get another try if this start ends here?
/// sys/recovery says so when it is ended on purpose (at the sign-in screen or
/// later, or for the recovery screen), and takes it back when starting goes
/// on from that screen.
pub fn keep_try(keep: bool) {
    if !on_trial() {
        return;
    }
    let r = bootslot::change(|r| {
        if !r.trial.is_none() {
            r.tries = keep as u32;
        }
    });
    match r {
        Ok(_) if keep => serial_println!("[UPDATE] ending here isn't the new build's fault: it gets another try"),
        Ok(_) => serial_println!("[UPDATE] the new build is on its try again"),
        Err(e) => serial_println!("[UPDATE] {}", e),
    }
}

/// From the other CPU's timer (sys/watchdog): a new build that doesn't get to
/// the sign-in screen is stuck. Restarting goes back to the old one.
pub fn watch(now_ms: u64) {
    if on_trial() && !crate::sys::recovery::gui_up() && now_ms > START_MS {
        ON_TRIAL.store(false, Ordering::Release);
        serial_println!("[UPDATE] no sign-in screen after {} s: back to the old system", START_MS / 1000);
        crate::sys::power::reset(crate::sys::power::Method::Any);
    }
}

/// From the panic handler, the report shown and saved: a new build that
/// crashed restarts by itself, into the old one.
pub fn after_panic() {
    if on_trial() {
        serial_println!("[UPDATE] the new build crashed: back to the old system");
        crate::arch::time::delay_ms(8000);
        crate::sys::power::reset(crate::sys::power::Method::Any);
    }
}
