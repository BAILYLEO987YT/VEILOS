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
//!
//! Test builds (`set_test`) come from a place of their own, only for who asks
//! for them, and can be taken back after they have proved themselves too: the
//! build before stays the boot record's `good` one, with the test build on
//! trial for ever, STARTS tries at a time (`rearm`). `PREVIOUS` below.

pub mod bootslot;
mod files;
mod journal;
mod manifest;
#[allow(dead_code)]
mod record;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use sha2::Digest;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::net::https;
use crate::{println, serial_println};
use files::Area;
use journal::{Phase, State};
pub use journal::DIR;
pub use manifest::hex;
use manifest::Manifest;
use record::Name;

pub const COMMIT: &str = env!("VEILOS_COMMIT");
pub const DATE: &str = env!("VEILOS_DATE");
/// Is this a test build?
pub const TEST: bool = matches!(env!("VEILOS_CHANNEL").as_bytes(), b"test");

/// When this build's commit was made (Unix time; 0: unknown).
pub fn built() -> u64 {
    env!("VEILOS_BUILT").parse().unwrap_or(0)
}

const SERVER: &str = "https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/";
/// Test builds (.github/workflows/test-build.yml): a prerelease, which
/// "latest" never is.
const TEST_SERVER: &str = "https://github.com/BAILYLEO987YT/VEILOS/releases/download/test-build/";
/// "channel=test": test builds, please. And another server, for testing or a
/// private one: "server=https://.../" (its test builds are in test/) and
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
/// A test build that proved itself, and then fails to start this often in a
/// row, is taken back. One more than brings up the recovery screen, which
/// offers that too.
const STARTS: u32 = crate::sys::recovery::LIMIT + 1;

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
/// Test builds are wanted (CONFIG); for those who can't read the disk.
static WANT_TEST: AtomicBool = AtomicBool::new(false);

/// The update that brought this test build, if it can be taken back: `from`
/// is what it goes back to.
static PREVIOUS: Mutex<Option<State>> = Mutex::new(None);
/// This is that test build, and is to go on being started: `rearm` may give
/// it its tries back. Not set once going back was asked for.
static ARMED: AtomicBool = AtomicBool::new(false);
/// The tries the boot record had left when this start began.
static LEFT: AtomicU32 = AtomicU32::new(0);
/// Going back was asked for, and is done at the next start.
static GOING_BACK: AtomicBool = AtomicBool::new(false);
/// In the kept state's note: going back was asked for (else the build failed).
const ASKED: &str = "asked";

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
    format!("{} ({}{})", COMMIT, DATE, if TEST { ", a test build" } else { "" })
}

fn stopped() -> bool {
    STOP.load(Ordering::Acquire)
}

// -----| the server |-----

struct Server {
    base: String,
    trust: https::Trust,
    own: bool,
    /// Test builds were asked for.
    test: bool,
}

/// Must an update be signed? Every release, once VEILOS has a key. Not test
/// builds: any branch can make one, so whatever signs them can't be kept from
/// a branch, and must not be a key that releases are taken by. They are as
/// safe as GitHub's account and HTTPS, for who chose them; the way back to
/// releases asks for the signature again.
fn needs_signature(test: bool) -> Option<[u8; 32]> {
    if test { None } else { manifest::root_key() }
}

fn config() -> String {
    VFS.read_file(CONFIG).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default()
}

fn setting<'a>(text: &'a str, k: &str) -> Option<&'a str> {
    text.lines().map(str::trim).find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim)
}

/// What to do when it can't be found out whether the server's certificate was
/// revoked. (One known to be revoked is always refused.)
///
/// Without a signature, the certificate is all that says an update is
/// VEILOS's. Whoever has a revoked one and sits in the way can also keep the
/// answer from coming, so no answer refuses: an update can wait, and nothing
/// but the update waits for it. With one, a server that isn't the right one
/// can't make an update VEILOS takes, and it goes on.
///
/// A certificate that names nobody to ask passes either way. Only the
/// authority that issued it can leave that out, as is done for ones that last
/// a few days.
fn revocation_policy(test: bool) -> https::Policy {
    https::Policy { ignore_no_source: true, ignore_offline: needs_signature(test).is_some() }
}

fn server() -> Result<Server, String> {
    let text = config();
    let test = setting(&text, "channel") == Some("test");
    let base = setting(&text, "server").map(String::from);
    let ca = match setting(&text, "ca") {
        Some(p) => Some(VFS.read_file(p).map_err(|e| format!("{} names a CA that can't be read, {} ({:?})", CONFIG, p, e))?),
        None => None,
    };
    let own = base.is_some() || ca.is_some();
    let trust = https::Trust::new(ca.as_deref(), revocation_policy(test)).map_err(|e| e.to_string())?;
    let base = match base {
        None => String::from(if test { TEST_SERVER } else { SERVER }),
        Some(b) => format!("{}/{}", b.trim_end_matches('/'), if test { "test/" } else { "" }),
    };
    Ok(Server { base, trust, own, test })
}

/// The release's (or test build's) description, its signature checked if it
/// needs one.
fn fetch() -> Result<Manifest, String> {
    let s = server()?;
    if s.own {
        serial_println!("[UPDATE] server from {}: {}", CONFIG, s.base);
    }
    let text = https::get_small(&format!("{}{}", s.base, DESCRIPTION), 8192, &s.trust, &stopped).map_err(|e| match e {
        https::Error::Http(e) if s.test => format!("there is no test build to get just now ({})", e),
        e => e.to_string(),
    })?;
    if let Some(root) = needs_signature(s.test) {
        let sig = https::get_small(&format!("{}{}", s.base, SIGNATURE), 8192, &s.trust, &stopped)
            .map_err(|e| match e {
                https::Error::Http(e) => format!("the release isn't signed, and this VEILOS only takes signed ones ({})", e),
                e => format!("the release's signature couldn't be fetched: {}", e),
            })?;
        manifest::check_signature(&root, &text, &sig, https::unix_now())?;
    }
    let m = Manifest::parse(&text)?;
    match (s.test, m.test) {
        // Neither is ever passed off as the other.
        (true, false) => Err("what is there isn't a test build".into()),
        (false, true) => Err("what is there is a test build, not a release".into()),
        _ => Ok(m),
    }
}

/// Test builds from now on, or releases again. What was got from the other
/// place is thrown away; what is installed stays until the next update.
pub fn set_test(on: bool) -> Result<String, String> {
    if BUSY.load(Ordering::Acquire) {
        return Err("an update is still being worked on (UPDATE STATUS)".into());
    }
    if on {
        // Say so now, not after the first download.
        bootslot::read()?;
    }
    let mut text: String = config().lines().filter(|l| !l.trim().starts_with("channel=")).map(|l| format!("{}\n", l)).collect();
    if on {
        text.push_str("channel=test\n");
    }
    VFS.write_file(CONFIG, text.as_bytes()).map_err(|e| format!("{} can't be written ({:?})", CONFIG, e))?;
    if !crate::fs::block::flush_all() {
        return Err("the disk didn't confirm a write".into());
    }
    let changed = WANT_TEST.swap(on, Ordering::AcqRel) != on;
    if changed {
        LIVE.lock().offer = None;
        if matches!(State::load().phase, Phase::Downloading | Phase::Ready | Phase::Scheduled) {
            throw_away()?;
        }
    }
    let said = if on {
        "Test builds are on. They are newer and less tested; the VEILOS you have now stays on the disk, to go back to."
    } else if TEST {
        "Test builds are off. This one stays until you update to the latest release, or go back."
    } else {
        "Test builds are off."
    };
    say(said.into());
    Ok(said.into())
}

pub fn wants_test() -> bool {
    WANT_TEST.load(Ordering::Acquire)
}

// -----| the steps |-----

/// Run `f` on a thread of its own; what it returns is what people are told.
fn job(f: impl FnOnce() -> Result<String, String> + Send + 'static) -> Result<(), String> {
    if ON_TRIAL.load(Ordering::Acquire) {
        return Err("this build is still being tried; wait until it has been up for a moment".into());
    }
    if GOING_BACK.load(Ordering::Acquire) {
        return Err("VEILOS goes back to the build before at the next start (UPDATE CANCEL: it doesn't)".into());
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
        let kind = if m.test { "test build" } else { "release" };
        // From release to release only a newer one. To or from a test build,
        // whichever is there now: it needn't be newer than this one.
        if m.commit == COMMIT || (!m.test && !TEST && m.built <= built()) {
            return Ok(format!("VEILOS is up to date: {}. The latest {} is {} ({}).", version(), kind, m.commit, m.date));
        }
        if PREVIOUS.lock().as_ref().is_some_and(|p| p.from == m.commit) {
            return Ok(format!("The latest {} is VEILOS {}, which this PC had before this test build: go back to it, nothing has to be downloaded (UPDATE BACK).", kind, m.commit));
        }
        let text = format!("VEILOS {} ({}{}) is available: {} to download. This is {}{}.", m.commit, m.date, if m.test { ", a test build" } else { "" },
            crate::vsh::system_api::size_text(m.size), version(), if m.built <= built() { ", which is newer" } else { "" });
        LIVE.lock().offer = Some(m);
        Ok(text)
    })
}

/// Download and check the update found, and get it ready beside this system.
pub fn download() -> Result<(), String> {
    let m = LIVE.lock().offer.clone().ok_or("look for an update first (UPDATE CHECK)")?;
    // Say why it couldn't be installed before fetching it.
    let r = bootslot::read()?;
    // Its folder would be emptied for the new kernel.
    if [r.good.as_str(), r.trial.as_str(), &bootslot::running()].contains(&m.commit.as_str()) {
        return Err(format!("VEILOS {} is on this PC already", m.commit));
    }
    if VFS.root_mount().is_none_or(|r| !r.fs.fs_name().starts_with("FAT")) {
        return Err("VEILOS's volume isn't FAT32, which the PC's firmware needs to start an update".into());
    }
    job(move || {
        let mut s = State::load();
        if !(s.phase == Phase::Downloading && s.sha256 == m.sha256) {
            if !s.to.is_empty() {
                files::clear(Area(s.area));
                files::remove_tree(&bootslot::dir(&s.to));
            }
            // Not over what takes this build back.
            let area = PREVIOUS.lock().as_ref().is_some_and(|p| p.area == 0) as u8;
            s = State {
                seq: s.seq, phase: Phase::Downloading, to: m.commit.clone(), to_date: m.date.clone(), to_built: m.built,
                from: COMMIT.into(), from_built: built(), sha256: m.sha256, size: m.size, area, keeps: true, ..State::idle("")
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
        let plan = files::prepare(Area(s.area), PACKAGE, &m.commit, &stopped, &|done, all| {
            LIVE.lock().text = format!("Getting the update ready: {}%", done * 100 / all.max(1));
        });
        match plan {
            Ok(p) => s.plan = p,
            Err(e) => {
                files::clear(Area(s.area));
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
    if GOING_BACK.load(Ordering::Acquire) {
        return Err("VEILOS goes back to the build before at the next start (UPDATE CANCEL: it doesn't)".into());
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
    if GOING_BACK.load(Ordering::Acquire) {
        ARMED.store(true, Ordering::Release);
        if let Err(e) = rearm(STARTS) {
            ARMED.store(false, Ordering::Release);
            return Err(e);
        }
        GOING_BACK.store(false, Ordering::Release);
        note_asked("");
        let text = format!("VEILOS stays as it is: {}.", version());
        say(text.clone());
        return Ok(text);
    }
    match State::load().phase {
        Phase::Downloading | Phase::Ready | Phase::Scheduled => throw_away(),
        _ => Err("there is no update to cancel".into()),
    }
}

/// Forget an update that isn't installed.
fn throw_away() -> Result<String, String> {
    let s = State::load();
    files::clear(Area(s.area));
    files::remove_tree(&bootslot::dir(&s.to));
    save(&mut State { seq: s.seq, ..State::idle("") })?;
    let text = "The update was thrown away. Nothing was installed.";
    say(text.into());
    Ok(text.into())
}

// -----| the build before a test build |-----

/// The build this one can go back to, if there is one.
pub fn previous() -> Option<String> {
    PREVIOUS.lock().as_ref().map(|p| p.from.clone())
}

/// Go back to it at the next start: that is the old kernel's to do, as when
/// an update fails.
pub fn go_back() -> Result<String, String> {
    if BUSY.load(Ordering::Acquire) {
        return Err("an update is still being worked on (UPDATE STATUS)".into());
    }
    let p = previous().ok_or("there is no VEILOS from before to go back to: only a test build keeps one")?;
    // First, so that nothing gives the tries back from here on.
    let was = ARMED.swap(false, Ordering::AcqRel);
    if let Err(e) = bootslot::change(|r| r.tries = 0) {
        ARMED.store(was, Ordering::Release);
        return Err(e);
    }
    GOING_BACK.store(true, Ordering::Release);
    LIVE.lock().offer = None;
    note_asked(ASKED);
    let text = format!("VEILOS goes back to {} when it next starts. Your files, programs and settings stay.", p);
    say(text.clone());
    Ok(text)
}

/// For what the old kernel says. Unsaved, it only says something else.
fn note_asked(note: &str) {
    let Some(mut p) = PREVIOUS.lock().clone() else { return };
    p.note = note.into();
    if let Err(e) = p.save_previous() {
        serial_println!("[UPDATE] {}", e);
    }
    *PREVIOUS.lock() = Some(p);
}

/// Let the test build running now be started `tries` more times before the
/// boot selector goes back to the build before it.
fn rearm(tries: u32) -> Result<(), String> {
    if !ARMED.load(Ordering::Acquire) {
        return Ok(());
    }
    if bootslot::read()?.tries != tries {
        bootslot::change(|r| r.tries = tries)?;
    }
    // Asked to go back meanwhile, on another thread.
    if !ARMED.load(Ordering::Acquire) {
        bootslot::change(|r| r.tries = 0)?;
    }
    Ok(())
}

/// What at_boot does about a kept build. True: this is that build, and it
/// has been put back (or couldn't be): nothing else is to be done.
fn previous_at_boot(s: &State) -> bool {
    let Some(p) = State::load_previous() else { return false };
    let r = match bootslot::read() {
        Ok(r) => r,
        // Nothing is deleted for a disk that can't be read just now.
        Err(e) => {
            serial_println!("[UPDATE] {}", e);
            return false;
        }
    };
    let here = (COMMIT, built());
    let holds = r.trial.as_str() == p.to && r.good.as_str() != p.to;
    if holds && (p.to.as_str(), p.to_built) == here {
        serial_println!("[UPDATE] this is a test build; VEILOS {} is kept, {} more tries before going back to it", p.from, r.tries);
        LEFT.store(r.tries, Ordering::Release);
        *PREVIOUS.lock() = Some(p);
        ARMED.store(true, Ordering::Release);
        return false;
    }
    if holds && (p.from.as_str(), p.from_built) == here {
        take_back(p, s, r.result);
        return true;
    }
    // Another update, an install or UPDATE <disk> has ended it.
    serial_println!("[UPDATE] VEILOS {} isn't kept any longer", p.from);
    forget(&p);
    false
}

/// Drop what a kept build needs.
fn forget(p: &State) {
    State::forget_previous();
    files::remove_area(Area(p.area));
}

/// The test build was given up, by who uses it or because it didn't start:
/// its files go, and this build's come back. Can be stopped anywhere and run
/// again: until the end the boot record has no try left for the test build.
fn take_back(p: State, s: &State, result: u32) {
    let asked = p.note == ASKED;
    println!("\nGoing back from VEILOS {} to {}. Don't turn off the PC.", p.to, p.from);
    WENT_BACK.store(true, Ordering::Release);
    match files::roll_back(Area(p.area), &p.plan) {
        Ok(n) => serial_println!("[UPDATE] {} files put back", n),
        Err(e) => {
            serial_println!("[UPDATE] {}", e);
            tell(true, &format!("Going back from VEILOS {} isn't finished: {}. VEILOS tries again when it next starts.", p.to, e));
            return;
        }
    }
    files::restore_list(Area(p.area));
    // An update the test build was getting ready was for its files.
    if !s.to.is_empty() && s.to != COMMIT {
        files::clear(Area(s.area));
        files::remove_tree(&bootslot::dir(&s.to));
    }
    let text = if asked {
        format!("VEILOS went back from {} to {}, as you asked.", p.to, version())
    } else {
        let why = if result == record::RESULT_NOT_LOADED { "the PC's firmware couldn't load it" } else { "it didn't get to a working desktop" };
        format!("VEILOS went back from the test build {} to {}: {}.", p.to, version(), why)
    };
    let _ = save(&mut State { seq: s.seq, ..State::idle(&text) });
    if let Err(e) = bootslot::change(|r| {
        r.trial = Name::NONE;
        r.tries = 0;
        r.result = record::RESULT_NONE;
    }) {
        // Nothing starts it: it has no try left. The next start ends this.
        serial_println!("[UPDATE] {}", e);
        tell(!asked, &text);
        return;
    }
    forget(&p);
    files::remove_tree(&bootslot::dir(&p.to));
    tell(!asked, &text);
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
    if wants_test() {
        out.push("Test builds are on (UPDATE TEST OFF: releases only). They aren't signed: one is as safe as GitHub's account and HTTPS.".into());
    }
    if let Some(p) = previous() {
        out.push(format!("UPDATE BACK goes back to VEILOS {}, from before this test build.", p));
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
    } else if GOING_BACK.load(Ordering::Acquire) {
        "restart"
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
        "test-on" | "test-off" => set_test(what == "test-on").map(|_| ()),
        "back" => go_back().map(|_| ()),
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
    WANT_TEST.store(setting(&config(), "channel") == Some("test"), Ordering::Release);
    if VFS.stat(DIR).is_none() {
        return;
    }
    let mut s = State::load();
    if previous_at_boot(&s) {
        return;
    }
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
        files::clear(Area(s.area));
        // A test build stays the one on trial.
        if !ARMED.load(Ordering::Acquire) {
            let _ = bootslot::change(|r| {
                r.trial = Name::NONE;
                r.tries = 0;
            });
        }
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
            // One step back is kept, not two: from here it is this build.
            if let Err(e) = settle() {
                return failed(s, &e);
            }
            println!("\nInstalling VEILOS {}. Don't turn off the PC.", s.to);
            s.phase = Phase::Applying;
            if let Err(e) = save(&mut s) {
                return failed(s, &e);
            }
            match files::apply(Area(s.area), &s.plan) {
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
            if ARMED.load(Ordering::Acquire) {
                // The same, for one that can be taken back.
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

/// The test build running now becomes the one that works, and the build
/// before it goes: an update is about to be put on top.
fn settle() -> Result<(), String> {
    let Some(p) = PREVIOUS.lock().clone() else { return Ok(()) };
    let name = Name::new(&p.to).ok_or("a build's name that can't be used")?;
    bootslot::change(|r| {
        r.good = name;
        r.trial = Name::NONE;
        r.tries = 0;
        r.result = record::RESULT_NONE;
    })?;
    ARMED.store(false, Ordering::Release);
    *PREVIOUS.lock() = None;
    forget(&p);
    Ok(())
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
    match files::roll_back(Area(s.area), &s.plan) {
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
    files::clear(Area(s.area));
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
    } else if ARMED.load(Ordering::Acquire) {
        crate::sched::kthread::spawn("update", || {
            if let Err(e) = rearm(STARTS) {
                serial_println!("[UPDATE] this good start couldn't be noted: {}", e);
            }
        });
    }
}

/// A test build has proved itself: from now on it may fail to start STARTS
/// times in a row before the build before it is back.
fn keep_previous(s: &State) -> Result<(), String> {
    let name = Name::new(&s.to).ok_or("a build's name that can't be used")?;
    files::save_list(Area(s.area))?;
    let mut p = State { note: String::new(), ..s.clone() };
    p.save_previous()?;
    bootslot::change(|r| {
        r.trial = name;
        r.tries = STARTS;
        r.result = record::RESULT_NONE;
    })?;
    LEFT.store(STARTS, Ordering::Release);
    *PREVIOUS.lock() = Some(p);
    ARMED.store(true, Ordering::Release);
    Ok(())
}

/// The new build works. The boot record decides; the rest is tidying.
fn confirm() {
    let s = State::load();
    if TEST && s.keeps {
        match keep_previous(&s) {
            Ok(()) => return confirmed(s),
            // As any other update, then: this build works.
            Err(e) => {
                serial_println!("[UPDATE] VEILOS {} can't be kept: {}", s.from, e);
                State::forget_previous();
            }
        }
    }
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
    let mut text = format!("VEILOS was updated from {} to {} ({}).", s.from, s.to, s.to_date);
    files::keep_list(Area(s.area));
    if previous().is_some() {
        text.push_str(&format!(" It is a test build: you can go back to {} from Settings, System, or by pressing F8 while VEILOS starts.", s.from));
        files::clear_new(Area(s.area));
    } else {
        files::clear(Area(s.area));
    }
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
        if let Err(e) = rearm(if keep { STARTS } else { LEFT.load(Ordering::Acquire) }) {
            serial_println!("[UPDATE] {}", e);
        }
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
