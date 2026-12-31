//! "Get a browser": Brave, straight from its maker (BROWSER_DESIGN.md).
//!
//! VEILOS ships no browser. An administrator asks for one (Start; Settings,
//! System; `BROWSER` in a terminal), and VEILOS says what it is, where it
//! comes from and how large it is. If they agree it
//!
//!   downloads   Brave's Windows package from its releases on GitHub, over
//!               HTTPS (net/https)
//!   checks      the signature on the release's checksum, by the keys Brave
//!               publishes (pgp.rs, brave_keys.txt), then the package's
//!               SHA-256 against it. Nothing is unpacked before
//!   unpacks     it into C:\Program Files, beside the installed one if there
//!               is one, and swaps them once that isn't running (files.rs)
//!
//! Such a Brave doesn't update itself. While one is installed, VEILOS asks
//! once a day which version is the newest and says so if there's a newer one;
//! getting it is asked for again. If it can't find out for two weeks, it
//! says that.
//!
//! It opens the links in other programs, unless another browser says it does
//! (links.rs).

mod files;
mod links;
#[allow(dead_code)]
pub mod pgp;
pub mod release;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{notify, NotifCategory};
use crate::net::https;
use crate::security::users::{authorize, Action};
use crate::serial_println;
use crate::vsh::system_api::size_text;
use release::{Asked, Record, Version};

pub const PROGRAM: &str = "/Program Files/Brave/brave.exe";

const MAKER: &str = "https://github.com/brave/brave-browser/releases/";
/// Another server, for testing: "server=https://.../", "ca=/ca.der" (the only
/// authority to trust for it) and "key=/key.txt" (the only keys, as
/// brave_keys.txt has them). Only root can write in /etc.
const CONFIG: &str = "/etc/browser.conf";
/// Only root can write here (security/access.rs).
const WORK: &str = "/var/browser";
const PACKAGE: &str = "/var/browser/package.zip";
const ASKED: &str = "/var/browser/asked";

const KEYS: &str = include_str!("brave_keys.txt");

/// More than this isn't a browser.
const MOST: u64 = 2 << 30;
/// A dropped connection is tried again this often without anything new coming.
const RETRIES: u32 = 5;
const DAY: u64 = 24 * 60 * 60;
/// Not known for this long whether there's a newer version: say so.
const STALE: u64 = 14 * DAY;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Doing {
    Nothing,
    Asking,
    Downloading,
    Checking,
    Unpacking,
    Installing,
    Removing,
}

struct Live {
    shown: bool,
    /// Whoever opened the dialog is an administrator.
    admin: bool,
    doing: Doing,
    done: u64,
    total: u64,
    /// A version to get, and its size.
    offer: Option<(Version, u64)>,
    installed: Option<Record>,
    /// Unpacked, and waiting for the installed one to be closed.
    ready: Option<Version>,
    asked: Option<Asked>,
    /// How the last thing went (badly?).
    said: Option<(bool, String)>,
    /// Where the offer comes from.
    from: String,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    shown: false, admin: false, doing: Doing::Nothing, done: 0, total: 0, offer: None, installed: None, ready: None, asked: None, said: None, from: String::new(),
});
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// Changes with anything the dialog shows.
pub static GENERATION: AtomicU32 = AtomicU32::new(0);

fn change<T>(f: impl FnOnce(&mut Live) -> T) -> T {
    let r = f(&mut LIVE.lock());
    GENERATION.fetch_add(1, Ordering::AcqRel);
    r
}

fn begin(what: Doing) {
    serial_println!("[BROWSER] {:?}", what);
    change(|l| (l.doing, l.done, l.total) = (what, 0, 0));
}

/// The dialog repaints at each whole percent.
fn progress(done: u64, total: u64) {
    let mut l = LIVE.lock();
    let part = |n: u64| n * 100 / total.max(1);
    let moved = l.total != total || part(l.done) != part(done);
    (l.done, l.total) = (done, total);
    drop(l);
    if moved {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

fn stopped() -> bool {
    STOP.load(Ordering::Acquire)
}

/// Why something ended: `None` if someone stopped it.
type Ended = Option<String>;

fn of_https(e: https::Error) -> Ended {
    match e {
        https::Error::Stopped => None,
        e => Some(e.to_string()),
    }
}

// -----| the server |-----

struct Server {
    base: String,
    ca: Option<Vec<u8>>,
    keys: Vec<pgp::Key>,
}

fn server() -> Result<Server, String> {
    let text = VFS.read_file(CONFIG).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
    let get = |k: &str| text.lines().map(str::trim).find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().to_string());
    let file = |k: &str| match get(k) {
        Some(p) => VFS.read_file(&p).map(Some).map_err(|e| format!("{} names a file that can't be read, {} ({:?})", CONFIG, p, e)),
        None => Ok(None),
    };
    let ca = file("ca")?;
    let keys = match file("key")? {
        Some(k) => String::from_utf8(k).ok().and_then(|k| pgp::keys(&k)),
        None => pgp::keys(KEYS),
    };
    let base = match get("server") {
        Some(s) => {
            serial_println!("[BROWSER] server from {}: {}", CONFIG, s);
            s
        }
        None => MAKER.into(),
    };
    // What the dialog says it's from: the maker's own place there, or the
    // other server's name.
    let from = if base == MAKER { "github.com/brave".into() } else { base.trim_start_matches("https://").split('/').next().unwrap_or("").to_string() };
    change(|l| l.from = from);
    Ok(Server { base, ca, keys: keys.ok_or("the keys to check Brave's releases with can't be read")? })
}

impl Server {
    /// `strict`: a certificate that can't be found out to be good isn't. For
    /// what isn't signed, which is only what the newest version is: the wrong
    /// server could hide that there's one. The rest is checked against
    /// Brave's signature, whoever sends it.
    fn trust(&self, strict: bool) -> Result<https::Trust, Ended> {
        https::Trust::new(self.ca.as_deref(), https::Policy { ignore_no_source: true, ignore_offline: !strict }).map_err(of_https)
    }
}

// -----| the steps |-----

/// Run `f` on a thread of its own, away from the desktop's CPU if there are
/// others. It says what came of it itself.
fn job(f: impl FnOnce() + Send + 'static) -> Result<(), String> {
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("the browser is already being worked on".into());
    }
    STOP.store(false, Ordering::Release);
    let work = move || {
        f();
        change(|l| l.doing = Doing::Nothing);
        BUSY.store(false, Ordering::Release);
        // (The test rig checks that what fails leaves nothing.)
        serial_println!("[BROWSER] done, {} bytes free", VFS.free_bytes("/").unwrap_or(0));
    };
    match crate::native::package::worker_cpu() {
        0 => crate::sched::kthread::spawn("browser", work),
        cpu => crate::sched::kthread::spawn_on(cpu, "browser", work),
    };
    Ok(())
}

/// Say how something went: in the dialog, or as a notification if it isn't
/// open.
fn tell(bad: bool, text: String) {
    serial_println!("[BROWSER] {}", text);
    let shown = change(|l| {
        l.said = Some((bad, text.clone()));
        l.shown
    });
    if !shown {
        notify(if bad { NotifCategory::Warning } else { NotifCategory::Success }, "Browser", &text);
    }
}

fn now() -> u64 {
    https::unix_now().unwrap_or(0)
}

/// Find the newest version, and offer it if it's newer than the installed one.
fn look() -> Result<Option<Version>, Ended> {
    begin(Doing::Asking);
    let s = server()?;
    let page = https::leads_to(&format!("{}latest", s.base), &s.trust(true)?, &stopped).map_err(of_https)?;
    let v = Version::from_page(&s.base, &page).ok_or_else(|| String::from("Brave's site answered something VEILOS doesn't understand"))?;
    let have = LIVE.lock().installed.as_ref().map(|r| r.version);
    let newer = have.is_none_or(|h| v > h);
    let mut offer = None;
    if newer {
        let size = https::size(&v.address(&s.base, &v.package()), &s.trust(false)?, &stopped).map_err(of_https)?;
        if size > MOST {
            return Err(Some(format!("Brave {} is said to be {}, which can't be right", v, size_text(size))));
        }
        offer = Some((v, size));
    }
    serial_println!("[BROWSER] the newest is {}, installed is {}", v, have.map_or("none".into(), |h| h.to_string()));
    let asked = Asked { when: now(), newest: v };
    change(|l| {
        l.offer = offer;
        l.asked = Some(asked);
    });
    if make_work().is_err() || VFS.write_file(ASKED, asked.text().as_bytes()).is_err() {
        serial_println!("[BROWSER] {} wasn't written", ASKED);
    }
    Ok(newer.then_some(v))
}

fn make_work() -> Result<(), String> {
    if VFS.stat(WORK).is_none() {
        VFS.create_dir(WORK).map_err(|e| files::why("making", WORK, e))?;
    }
    Ok(())
}

/// Look for the newest version.
pub fn check() -> Result<(), String> {
    authorize(Action::AdminTask)?;
    job(|| {
        change(|l| l.said = None);
        match look() {
            Ok(Some(_)) => {}
            Ok(None) => tell(false, "This is the newest version.".into()),
            Err(Some(e)) => tell(true, e),
            Err(None) => {}
        }
    })
}

/// Download the version offered and install it.
pub fn get() -> Result<(), String> {
    authorize(Action::AdminTask)?;
    let (v, size) = LIVE.lock().offer.ok_or("look for a version first (BROWSER CHECK)")?;
    let user = crate::security::users::SESSION.lock().username.clone();
    job(move || {
        change(|l| l.said = None);
        let r = fetch(v, size);
        let _ = VFS.delete_file(PACKAGE);
        match r {
            Ok(()) => {
                crate::security::access::seclog_line(&user, &format!("browser: got Brave {}", v));
                if let Some(what) = files::in_use() {
                    change(|l| (l.ready, l.offer) = (Some(v), None));
                    tell(false, format!("Brave {} is ready. It's installed once Brave is closed, or when VEILOS next starts.", v));
                    serial_println!("[BROWSER] in use: {}", what);
                } else {
                    install(v);
                }
            }
            Err(e) => {
                files::clean();
                match e {
                    Some(e) => tell(true, format!("Not installed: {}.", e)),
                    None => tell(false, "Stopped. Nothing was installed, and the download was deleted.".into()),
                }
            }
        }
    })
}

/// Everything up to a whole browser beside the installed one.
fn fetch(v: Version, size: u64) -> Result<(), Ended> {
    begin(Doing::Downloading);
    // What another try left.
    let _ = VFS.delete_file(PACKAGE);
    files::clean();
    if files::taken() {
        return Err(Some(format!("there's already a {}, which VEILOS didn't put there; move it away first", files::DIR)));
    }
    let need = release::room_for(size);
    if let Some(free) = VFS.free_bytes("/") {
        if free < need {
            return Err(Some(format!("the disk is too full. Brave needs about {} while it's installed, and {} is free", size_text(need), size_text(free))));
        }
    }
    make_work()?;
    let s = server()?;
    let trust = s.trust(false)?;
    let name = v.package();
    let small = |suffix: &str| https::get_small(&v.address(&s.base, &format!("{}{}", name, suffix)), 16 * 1024, &trust, &stopped).map_err(of_https);
    // Signed first: nothing large is fetched for a release that isn't.
    let sum = small(".sha256")?;
    pgp::verify(&sum, &small(".sha256.asc")?, &s.keys).map_err(|f| match f {
        pgp::Fault::UnknownKey(k) => {
            serial_println!("[BROWSER] signed with the key {}", k);
            String::from("it's signed with a key this VEILOS doesn't know. A newer VEILOS may")
        }
        f => {
            serial_println!("[BROWSER] the signature: {:?}", f);
            String::from("its signature isn't Brave's")
        }
    })?;
    let want = release::checksum(&sum, &name).ok_or_else(|| String::from("Brave's signature is for another version"))?;
    serial_println!("[BROWSER] the signature is Brave's");
    transfer(&v.address(&s.base, &name), size, &trust)?;

    begin(Doing::Checking);
    let got = files::hash(PACKAGE, &stopped, &progress)?.ok_or(None)?;
    if got != want {
        return Err(Some("the download isn't what Brave signed (its SHA-256 is wrong), so it was deleted".into()));
    }
    serial_println!("[BROWSER] the package's SHA-256 is right");

    begin(Doing::Unpacking);
    let record = Record { version: v, installed: now() };
    if !files::unpack(PACKAGE, &record, &stopped, &progress)? {
        return Err(None);
    }
    Ok(())
}

fn transfer(url: &str, size: u64, trust: &https::Trust) -> Result<(), Ended> {
    const SYNC: u64 = 4 << 20;
    VFS.write_file(PACKAGE, &[]).map_err(|e| files::why("writing", PACKAGE, e))?;
    let f = VFS.open(PACKAGE).map_err(|e| files::why("writing", PACKAGE, e))?;
    let (mut have, mut tries) = (0u64, 0);
    while have < size {
        let (start, mut synced) = (have, have);
        let r = https::get(url, have, size, trust, &stopped, &mut |at, data| {
            f.write_at(at, data).map_err(|e| files::why("writing", PACKAGE, e))?;
            have = at + data.len() as u64;
            if have >= synced + SYNC || have < synced {
                f.sync().map_err(|e| files::why("writing", PACKAGE, e))?;
                synced = have;
            }
            progress(have, size);
            Ok(())
        });
        match r {
            Ok(()) if have < size => return Err(Some("the download is shorter than it should be".into())),
            Ok(()) => {}
            Err(https::Error::Network(e)) => {
                tries = if have > start { 0 } else { tries + 1 };
                serial_println!("[BROWSER] the connection dropped at {} of {}: {}", have, size, e);
                if tries >= RETRIES {
                    return Err(Some(e));
                }
                let until = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + 1000 * (1 + tries as u64);
                while crate::arch::interrupts::TICKS.load(Ordering::Relaxed) < until && !stopped() {
                    crate::sched::kthread::prepare_block();
                    crate::sched::kthread::block(Some(until));
                }
            }
            Err(e) => return Err(of_https(e)),
        }
    }
    f.sync().map_err(|e| files::why("writing", PACKAGE, e))?;
    Ok(())
}

/// What was unpacked takes its place. On the job's thread.
fn install(v: Version) {
    begin(Doing::Installing);
    let r = files::swap();
    change(|l| {
        l.installed = files::installed();
        l.ready = None;
        l.offer = None;
    });
    links::set(LIVE.lock().installed.is_some());
    match r {
        Ok(()) => tell(false, format!("Brave {} is installed. Open it from Start.", v)),
        Err(e) => tell(true, format!("Brave {} wasn't installed: {}.", v, e)),
    }
    files::clean();
}

/// Stop what's going on. Nothing of it stays.
pub fn cancel() -> Result<(), String> {
    authorize(Action::AdminTask)?;
    let doing = LIVE.lock().doing;
    match doing {
        Doing::Nothing => Err("nothing to stop".into()),
        Doing::Installing | Doing::Removing => Err("this can't be stopped any more".into()),
        _ => {
            STOP.store(true, Ordering::Release);
            Ok(())
        }
    }
}

/// Take the browser away. What it keeps for each user stays in their folders.
pub fn remove() -> Result<(), String> {
    authorize(Action::AdminTask)?;
    if LIVE.lock().installed.is_none() {
        return Err("VEILOS hasn't installed a browser".into());
    }
    if let Some(what) = files::in_use() {
        return Err(format!("close Brave first ({} is in use)", what));
    }
    let user = crate::security::users::SESSION.lock().username.clone();
    job(move || {
        begin(Doing::Removing);
        let r = files::remove();
        change(|l| {
            l.installed = files::installed();
            (l.ready, l.offer) = (None, None);
        });
        links::set(LIVE.lock().installed.is_some());
        match r {
            Ok(()) => {
                crate::security::access::seclog_line(&user, "browser: removed Brave");
                tell(false, "Brave was removed. What it kept for each user is still in their folders.".into());
            }
            Err(e) => tell(true, format!("Brave wasn't removed: {}.", e)),
        }
    })
}

// -----| by itself |-----

/// Early in every start, once accounts and owners are loaded.
pub fn at_start() {
    let swapped = files::recover();
    let _ = VFS.delete_file(PACKAGE);
    let mut l = LIVE.lock();
    l.installed = files::installed();
    l.asked = VFS.read_file(ASKED).ok().and_then(|b| Asked::parse(&b));
    links::set(l.installed.is_some());
    if let Some(r) = &l.installed {
        serial_println!("[BROWSER] Brave {} is installed{}", r.version, if swapped { " (from now on)" } else { "" });
    }
}

/// From the desktop's loop: tidy up, finish an update once Brave is closed,
/// and look for a newer version once a day.
pub fn tick(ms: u64) {
    /// A failed look is tried again after this long.
    const AGAIN: u64 = 60 * 60 * 1000;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static NEXT_LOOK: AtomicU64 = AtomicU64::new(0);
    static TIDY: AtomicBool = AtomicBool::new(true);
    static TOLD: Mutex<Option<Version>> = Mutex::new(None);
    static TOLD_STALE: AtomicBool = AtomicBool::new(false);
    if ms < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(ms + 5000, Ordering::Relaxed);
    // Not while VEILOS is still starting.
    if ms < 60_000 || BUSY.load(Ordering::Acquire) || !crate::security::users::SESSION.lock().logged_in {
        return;
    }
    if TIDY.swap(false, Ordering::Relaxed) && files::leftovers() {
        let _ = job(files::clean);
        return;
    }
    let (ready, installed, asked) = {
        let l = LIVE.lock();
        (l.ready, l.installed.clone(), l.asked)
    };
    if let Some(v) = ready {
        if files::in_use().is_none() {
            let _ = job(move || install(v));
        }
        return;
    }
    let Some(have) = installed else { return };
    if ms < NEXT_LOOK.load(Ordering::Relaxed) || now() == 0 {
        return;
    }
    let say = move |v: Version| {
        if TOLD.lock().replace(v) != Some(v) {
            tell(true, format!("Brave {} is out, and {} is installed. Newer versions fix security holes. Get it in Settings, System, Browser.", v, have.version));
        }
    };
    if let Some(a) = asked.filter(|a| now() >= a.when && now() - a.when < DAY) {
        // Asked today, before VEILOS last started perhaps.
        if a.newest > have.version {
            say(a.newest);
        }
        NEXT_LOOK.store(ms + AGAIN, Ordering::Relaxed);
        return;
    }
    NEXT_LOOK.store(ms + AGAIN, Ordering::Relaxed);
    let since = asked.map_or(have.installed, |a| a.when);
    let _ = job(move || match look() {
        Ok(Some(v)) => say(v),
        Ok(None) => {}
        Err(e) => {
            serial_println!("[BROWSER] couldn't look for a newer version: {}", e.unwrap_or_default());
            if now().saturating_sub(since) > STALE && !TOLD_STALE.swap(true, Ordering::Relaxed) {
                tell(true, format!("VEILOS couldn't find out for {} days whether Brave has a newer version. An old browser isn't safe on the web.", (now() - since) / DAY));
            }
        }
    });
}

// -----| what people see |-----

/// Start's entry: open the browser, or offer to get one.
pub fn start() {
    let there = {
        let l = LIVE.lock();
        l.installed.is_some() && l.doing != Doing::Installing && l.doing != Doing::Removing
    };
    if there {
        crate::vsh::shell::open_soon(PROGRAM);
    } else {
        show();
    }
}

pub fn show() {
    let admin = authorize(Action::AdminTask).is_ok();
    let look = change(|l| {
        (l.shown, l.admin) = (true, admin);
        if l.doing == Doing::Nothing {
            l.said = None;
        }
        admin && l.offer.is_none() && l.ready.is_none() && l.installed.is_none()
    });
    if look {
        let _ = check();
    }
}

/// Close the dialog. What's going on goes on.
pub fn hide() {
    change(|l| l.shown = false);
}

pub fn visible() -> bool {
    LIVE.lock().shown
}

/// Start's label for it.
pub fn label() -> &'static str {
    if LIVE.lock().installed.is_some() { "Brave" } else { "Get a browser" }
}

/// The program whose icon stands for the browser: "" while there is none.
pub fn picture() -> &'static str {
    if LIVE.lock().installed.is_some() { PROGRAM } else { "" }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Close,
    Stop,
    Look,
    Get,
    Open,
}

/// The dialog, for gui::browser_dialog to draw.
pub struct View {
    pub title: &'static str,
    pub head: String,
    /// Paragraphs, and whether it's a warning.
    pub text: Vec<(bool, String)>,
    /// How far it is, in percent.
    pub part: Option<u64>,
    pub left: Option<(&'static str, Act)>,
    pub right: Option<(&'static str, Act)>,
}

pub fn view() -> View {
    let l = LIVE.lock();
    let mut v = View {
        title: if l.installed.is_some() { "Browser" } else { "Get a browser" },
        head: String::from("Brave, by Brave Software"),
        text: Vec::new(),
        part: None,
        left: Some(("Close", Act::Close)),
        right: None,
    };
    if let Some(r) = &l.installed {
        v.head = format!("Brave {} is installed", r.version);
    }
    let part = l.done * 100 / l.total.max(1);
    let doing = match l.doing {
        Doing::Nothing => None,
        Doing::Asking => Some(String::from("Asking for the newest version...")),
        Doing::Downloading if l.total == 0 => Some(String::from("Checking Brave's signature...")),
        Doing::Downloading => Some(format!("Downloading from {}: {} of {}", l.from, size_text(l.done), size_text(l.total))),
        Doing::Checking => Some(String::from("Checking that it's what Brave signed...")),
        Doing::Unpacking => Some(format!("Unpacking into C:\\Program Files\\Brave: {}%", part)),
        Doing::Installing => Some(String::from("Installing...")),
        Doing::Removing => Some(String::from("Removing...")),
    };
    if let Some(text) = doing {
        v.text.push((false, text));
        if l.doing != Doing::Asking {
            v.part = Some(part);
            v.text.push((false, "You can close this and go on working.".into()));
        }
        if l.admin && !matches!(l.doing, Doing::Installing | Doing::Removing) {
            v.right = Some(("Cancel", Act::Stop));
        }
        return v;
    }
    if let Some((bad, text)) = &l.said {
        v.text.push((*bad, text.clone()));
    }
    if let Some(n) = l.ready {
        if l.said.is_none() {
            v.text.push((false, format!("Brave {} is ready, and is installed once Brave is closed.", n)));
        }
    } else if let Some((n, size)) = l.offer {
        v.text.push((l.installed.is_some(), if l.installed.is_some() {
            format!("Brave {} is out. Newer versions fix security holes.", n)
        } else {
            format!("Version {}, the newest. Its terms: brave.com/terms-of-use", n)
        }));
        v.text.push((false, format!("VEILOS downloads {} from {}, checks Brave's signature, and puts it in C:\\Program Files. It needs about {} free meanwhile.", size_text(size), l.from, size_text(release::room_for(size)))));
        if l.admin {
            (v.left, v.right) = (Some(("Not now", Act::Close)), Some((if l.installed.is_some() { "Update" } else { "Download" }, Act::Get)));
        }
    } else if l.installed.is_some() {
        if let Some(a) = l.asked {
            let days = now().saturating_sub(a.when) / DAY;
            v.text.push((days > 14, match days {
                0 => String::from("Last looked for a newer version today. VEILOS does so once a day."),
                n => format!("Last looked for a newer version {} day{} ago.", n, if n == 1 { "" } else { "s" }),
            }));
        }
        v.right = Some(if l.admin { ("Look for updates", Act::Look) } else { ("Open", Act::Open) });
    } else if l.admin {
        v.right = Some(("Try again", Act::Look));
    }
    if !l.admin && l.installed.is_none() {
        v.text.push((false, "VEILOS comes without a browser. An administrator can get one here.".into()));
    }
    v
}

pub fn act(a: Act) {
    let r = match a {
        Act::Close => {
            hide();
            Ok(())
        }
        Act::Stop => cancel(),
        Act::Look => check(),
        Act::Get => get(),
        Act::Open => {
            hide();
            start();
            Ok(())
        }
    };
    if let Err(e) = r {
        change(|l| l.said = Some((true, e)));
    }
}

/// Settings' line.
pub fn summary() -> String {
    let l = LIVE.lock();
    match (&l.installed, &l.offer) {
        (_, _) if l.doing != Doing::Nothing => String::from("Working on it..."),
        (Some(r), Some((v, _))) => format!("Brave {} is installed, and {} is out.", r.version, v),
        (Some(r), None) => format!("Brave {} is installed.", r.version),
        (None, _) => String::from("No browser is installed. VEILOS can get Brave from its maker."),
    }
}

/// `BROWSER` in a terminal.
pub fn status() -> String {
    let v = view();
    let mut out = v.head;
    if LIVE.lock().installed.is_none() {
        out = String::from("No browser is installed");
    }
    out.push('.');
    for (_, t) in v.text {
        out.push(' ');
        out.push_str(&t);
    }
    out
}
