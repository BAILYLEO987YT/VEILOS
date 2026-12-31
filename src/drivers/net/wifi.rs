//! Wi-Fi as the desktop sees it (gui/wifi_panel.rs), whichever card the PC
//! has: the networks around, joining one, leaving it, and the networks kept
//! to be joined by themselves when the PC starts.
//!
//! Scanning and joining keep a card's driver busy for seconds. They run here
//! one after another on a kernel thread, away from the desktop; `view` says
//! how far they are without waiting for the driver.
//!
//! Networks kept (wifi_saved.rs) are in /etc/keys, which only the kernel
//! writes and only administrators read. For a WPA2 network that is the key
//! made from its password, not the password; for a WPA3 one it has to be the
//! password, from which each joining makes a new key.
//!
//! A hidden network doesn't say its name: access points without one are
//! asked, one after the other, if they are it (`connect`).
//!
//! The terminal's WIFI command goes to the drivers directly, and keeps
//! nothing.
//!
//! After sleep the card is started again and the PC goes back to the network
//! it was on (`before_sleep`, `after_sleep`).

use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use spin::Mutex;

use super::bss::{best_bss, hidden_ways, security_for, try_next, ways_in, Bss, CHANGED, OTHER_NAME};
use super::wifi_saved::{self, Saved, Secret};
pub use super::wifi_saved::Band;

const SAVED_PATH: &str = "/etc/keys/wifi.cfg";
/// Tries at the networks kept, when the PC starts.
const START_TRIES: u64 = 4;

/// Tries at the network the PC was on, after sleep.
const WAKE_TRIES: u64 = 5;

/// What a card's driver does for this.
pub trait Card {
    fn running(&self) -> bool;
    fn up(&mut self) -> Result<(), String>;
    /// By the PC's wireless switch or key.
    fn switched_off(&self) -> bool {
        false
    }
    fn scan(&mut self) -> Result<usize, String>;
    fn heard(&self) -> &[Bss];
    /// The network it is on, with its keys in place.
    fn on(&self) -> Option<Vec<u8>>;
    /// The channel it is on that network on.
    fn channel(&self) -> Option<u8>;
    /// How strong that network is now, in dBm.
    fn signal(&self) -> Option<i8>;
    /// Access points (BSSID) that only the old way of joining worked with.
    fn old_only(&self) -> &[[u8; 6]] {
        &[]
    }
    /// Join by this access point. One that doesn't say its name is asked if
    /// it is `to`'s: Err(`OTHER_NAME`) if not.
    fn try_one(&mut self, bss: Bss, to: &Saved) -> Result<(), String>;
    /// The network it is on, as joining it again takes.
    fn joined(&self) -> Option<Saved>;
    fn disconnect(&mut self, why: &str);
    /// The PC may be somewhere else now.
    fn forget_heard(&mut self);
    /// (MAC, registers): for `attach`.
    fn identity(&self) -> ([u8; 6], u64);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Wpa3,
    /// One the drivers can't join yet.
    Other(&'static str),
}

#[derive(Clone)]
pub struct Network {
    pub ssid: Vec<u8>,
    pub signal: i8,
    pub security: Security,
    /// Heard on both 2.4 and 5 GHz.
    pub both_bands: bool,
    /// One kept that may be around: it doesn't say its name.
    pub hidden: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Busy {
    No,
    Starting,
    Looking,
    Joining(Vec<u8>),
    Leaving,
}

/// Why the last thing asked for didn't work.
#[derive(Clone)]
pub struct Problem {
    /// The network being joined (empty: not about one).
    pub ssid: Vec<u8>,
    pub text: String,
    /// Its password seems wrong.
    pub password: bool,
}

#[derive(Clone)]
pub struct View {
    pub busy: Busy,
    /// Those with a name, the loudest first.
    pub networks: Vec<Network>,
    /// The network the PC is on.
    pub on: Option<Vec<u8>>,
    /// And the band it is on it.
    pub on_band: Option<Band>,
    pub problem: Option<Problem>,
    /// A scan has ended since the PC started.
    pub looked: bool,
}

enum Job {
    Look,
    /// Only what the driver knows already.
    Refresh,
    Join { ssid: Vec<u8>, pass: Option<Vec<u8>>, keep: bool, hidden: bool },
    Leave,
    /// The network the PC is on, again: on the band chosen for it.
    Again(Vec<u8>),
    /// When the PC starts: a network kept, if one is around.
    Saved,
    /// After sleep: the network the PC was on.
    Wake,
}

struct Queue {
    jobs: VecDeque<Job>,
    running: bool,
}

static PRESENT: AtomicBool = AtomicBool::new(false);
static VIEW: Mutex<View> = Mutex::new(View { busy: Busy::No, networks: Vec::new(), on: None, on_band: None, problem: None, looked: false });
static QUEUE: Mutex<Queue> = Mutex::new(Queue { jobs: VecDeque::new(), running: false });
static SAVED: Mutex<Vec<Saved>> = Mutex::new(Vec::new());
/// The bands chosen, by network name; not here: automatic.
static BANDS: Mutex<Vec<(Vec<u8>, Band)>> = Mutex::new(Vec::new());
/// The network the PC was on when it went to sleep, until it is back on it,
/// joins another, or leaves.
static BEFORE_SLEEP: Mutex<Option<Saved>> = Mutex::new(None);
/// The PC is going to sleep, or was asleep: the card stays off.
static ASLEEP: AtomicBool = AtomicBool::new(false);
/// Sleeps so far.
static SLEEPS: AtomicU32 = AtomicU32::new(0);
/// A sleep came while a kept network was still being looked for, as after a
/// start: to be done on waking.
static CUT_SHORT: AtomicBool = AtomicBool::new(false);

/// A driver has a card (its `probe`).
pub fn found() {
    PRESENT.store(true, Ordering::Release);
}

/// Does the PC have a card one of the drivers runs?
pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

/// Once the desktop's tasks run: read the networks kept, and join one.
pub fn start() {
    #[cfg(feature = "wifi-test")]
    found();
    if !present() {
        return;
    }
    let file = crate::fs::vfs::VFS.read_file(SAVED_PATH).unwrap_or_default();
    let saved = wifi_saved::parse(&file);
    *BANDS.lock() = wifi_saved::parse_bands(&file);
    let any = !saved.is_empty();
    *SAVED.lock() = saved;
    if any && !crate::sys::recovery::safe_mode() {
        ask(Job::Saved);
    }
}

// -----| for the desktop: none of these waits |-----

pub fn view() -> View {
    // Not kept from the desktop by the card: `on` as last seen if it's busy.
    let now = try_card(|c| (c.on(), c.signal(), c.channel()));
    let mut v = VIEW.lock();
    if let Some((on, signal, channel)) = now {
        // As it is now, not as the last scan heard it.
        if let (Some(ssid), Some(signal)) = (&on, signal) {
            if let Some(n) = v.networks.iter_mut().find(|n| n.ssid == *ssid) {
                n.signal = signal;
            }
        }
        v.on_band = channel.filter(|_| on.is_some()).map(Band::of);
        v.on = on;
    }
    v.clone()
}

/// The signal of the network the PC is on, 1 to 4 bars; 0 when it's on none.
/// As it was if the card is busy.
pub fn bars() -> u8 {
    static SHOWN: AtomicU8 = AtomicU8::new(0);
    if !present() {
        return 0;
    }
    if let Some(signal) = try_card(|c| c.signal()) {
        let shown = SHOWN.load(Ordering::Relaxed);
        SHOWN.store(signal.map_or(0, |s| super::signal::bars_after(shown, s)), Ordering::Relaxed);
    }
    SHOWN.load(Ordering::Relaxed)
}

/// Look for the networks around (and start the card, if it's off).
pub fn look() {
    ask(Job::Look);
}

/// What the card has heard, without a scan.
pub fn refresh() {
    ask(Job::Refresh);
}

/// Join a network; without a password, an open one or with the key kept.
/// `keep`: and by itself from now on.
pub fn join(ssid: &[u8], pass: Option<&str>, keep: bool) {
    ask_join(ssid, pass, keep, false);
}

/// Join a network that may not say its name.
pub fn join_hidden(ssid: &[u8], pass: Option<&str>, keep: bool) {
    ask_join(ssid, pass, keep, true);
}

fn ask_join(ssid: &[u8], pass: Option<&str>, keep: bool, hidden: bool) {
    // Said at once: until the thread gets to it, the panel would show what
    // went wrong the last time.
    {
        let mut v = VIEW.lock();
        v.problem = None;
        v.busy = Busy::Joining(ssid.to_vec());
    }
    ask(Job::Join { ssid: ssid.to_vec(), pass: pass.map(|p| p.as_bytes().to_vec()), keep, hidden });
}

/// A driver lost its network and thinks joining it again will work: does so
/// if it's one kept. (The driver may hold its lock: this only asks.)
pub fn rejoin() {
    ask(Job::Saved);
}

pub fn leave() {
    ask(Job::Leave);
}

/// The band chosen for a network.
pub fn band_of(ssid: &[u8]) -> Band {
    BANDS.lock().iter().find(|b| b.0 == ssid).map_or(Band::Any, |b| b.1)
}

/// Choose a network's band, from now on; the PC changes to it if it's on
/// that network. Out of reach there, a network is joined on the other.
pub fn choose_band(ssid: &[u8], band: Band) {
    {
        let mut bands = BANDS.lock();
        bands.retain(|b| b.0 != ssid);
        if band != Band::Any {
            bands.insert(0, (ssid.to_vec(), band));
            bands.truncate(wifi_saved::MAX);
        }
    }
    let kept = SAVED.lock().clone();
    save(&kept);
    let v = view();
    if v.on.as_deref() == Some(ssid) && v.on_band != Some(band) {
        {
            let mut v = VIEW.lock();
            v.problem = None;
            v.busy = Busy::Joining(ssid.to_vec());
        }
        ask(Job::Again(ssid.to_vec()));
    }
}

/// Is any network joined by itself?
pub fn any_kept() -> bool {
    !SAVED.lock().is_empty()
}

/// Is it joined by itself?
pub fn kept(ssid: &[u8]) -> bool {
    SAVED.lock().iter().any(|s| s.ssid == ssid)
}

/// Don't join it by itself any more, and forget its key.
pub fn forget(ssid: &[u8]) {
    let kept = {
        let mut saved = SAVED.lock();
        saved.retain(|s| s.ssid != ssid);
        saved.clone()
    };
    BANDS.lock().retain(|b| b.0 != ssid);
    save(&kept);
}

/// A network's name, to show.
pub fn name(ssid: &[u8]) -> String {
    match core::str::from_utf8(ssid) {
        Ok(s) if !s.chars().any(char::is_control) => String::from(s),
        _ => ssid.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect(),
    }
}

// -----| the thread |-----

fn ask(job: Job) {
    if !present() {
        return;
    }
    {
        let mut q = QUEUE.lock();
        // One look at a time; and not a pile of presses.
        if q.jobs.len() >= 4 || matches!(job, Job::Look | Job::Refresh) && q.running {
            return;
        }
        q.jobs.push_back(job);
        if core::mem::replace(&mut q.running, true) {
            return;
        }
    }
    // Not on the desktop's CPU if there is another: the drivers poll.
    let others = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    let cpu = if others != 0 { 63 - others.leading_zeros() as usize } else { 0 };
    crate::sched::kthread::spawn_on(cpu, "wifi", work);
}

fn work() {
    loop {
        let job = {
            let mut q = QUEUE.lock();
            match q.jobs.pop_front() {
                Some(j) => j,
                None => {
                    q.running = false;
                    break;
                }
            }
        };
        match job {
            Job::Look => {
                let _ = do_look();
            }
            Job::Join { ssid, pass, keep, hidden } => {
                let kept = SAVED.lock().iter().find(|s| s.ssid == ssid).cloned();
                let hidden = hidden || kept.as_ref().is_some_and(|s| s.hidden);
                let secret = match (pass, kept) {
                    (Some(p), _) => Secret::Password(p),
                    (None, Some(s)) => s.secret,
                    (None, None) => Secret::Open,
                };
                let _ = do_join(&Saved { ssid, secret, hidden }, keep, false);
            }
            Job::Refresh => {}
            Job::Leave => {
                set(Busy::Leaving);
                card(leave_now);
            }
            // Not if it was left meanwhile, or is on the right band already.
            Job::Again(ssid) => {
                let to = card(|c| c.joined().filter(|to| to.ssid == ssid
                    && best_bss(c.heard(), &ssid, band_of(&ssid)).map(|b| Band::of(b.channel)) != c.channel().map(Band::of))).flatten();
                if let Some(to) = to {
                    let _ = do_join(&to, false, false);
                }
            }
            Job::Saved => join_saved(),
            Job::Wake => wake(),
        }
        finish();
    }
}

fn set(busy: Busy) {
    let mut v = VIEW.lock();
    if !matches!(busy, Busy::No) {
        v.problem = None;
    }
    v.busy = busy;
    drop(v);
    crate::gui::ui::request_full_repaint();
}

/// What the card has now, for `view`.
fn finish() {
    if let Some((on, networks)) = card(|c| (c.joined(), around(c.heard()))) {
        let mut v = VIEW.lock();
        v.networks = networks;
        // Not heard just now, or not by name, but the PC is on it.
        if let Some(on) = &on {
            v.networks.retain(|n| n.ssid != on.ssid || !n.hidden);
            if !v.networks.iter().any(|n| n.ssid == on.ssid) {
                v.networks.push(unheard(on, false));
            }
        }
        v.on = on.map(|on| on.ssid);
    }
    set(Busy::No);
}

fn problem(ssid: &[u8], text: String, password: bool) {
    crate::serial_println!("[WIFI] desktop: {}", text);
    VIEW.lock().problem = Some(Problem { ssid: ssid.to_vec(), text, password });
}

/// A network kept, or one the PC is on, that isn't heard by its name.
fn unheard(s: &Saved, hidden: bool) -> Network {
    let security = match s.secret {
        Secret::Open => Security::Open,
        Secret::Wpa3(_) => Security::Wpa3,
        Secret::Key(_) | Secret::Password(_) => Security::Wpa2,
    };
    Network { ssid: s.ssid.clone(), signal: -100, security, both_bands: false, hidden }
}

/// `networks`, and if some don't say their name, the hidden ones kept, any of
/// which may be there.
fn around(heard: &[Bss]) -> Vec<Network> {
    let mut out = networks(heard);
    if heard.iter().any(Bss::hidden) {
        for s in SAVED.lock().iter().filter(|s| s.hidden) {
            if !out.iter().any(|n| n.ssid == s.ssid) {
                out.push(unheard(s, true));
            }
        }
    }
    out
}

/// One line for each name: its best access point, whose security counts
/// (`connect` tries that one first).
fn networks(heard: &[Bss]) -> Vec<Network> {
    let mut out: Vec<Network> = Vec::new();
    for b in heard {
        if b.hidden() || out.iter().any(|n| n.ssid == b.ssid) {
            continue;
        }
        let b = best_bss(heard, &b.ssid, band_of(&b.ssid)).unwrap_or_else(|| b.clone());
        let security = match b.security() {
            "open" => Security::Open,
            "WPA2-PSK" => Security::Wpa2,
            "WPA3-SAE" => Security::Wpa3,
            "WPA2-EAP" => Security::Other("work or school sign-in"),
            other => Security::Other(other),
        };
        let on = |band| heard.iter().any(|h| h.ssid == b.ssid && Band::of(h.channel) == band);
        let both_bands = on(Band::Low) && on(Band::High);
        // The loudest it is heard, though it may be joined on a fainter band.
        let signal = heard.iter().filter(|h| h.ssid == b.ssid).map(|h| h.signal).max().unwrap_or(b.signal);
        out.push(Network { ssid: b.ssid, signal, security, both_bands, hidden: false });
    }
    out.sort_by_key(|n| core::cmp::Reverse(n.signal));
    out
}

fn switched_off() -> bool {
    card(|c| c.switched_off()).unwrap_or(false)
}

/// The card started and its scan done.
fn do_look() -> bool {
    let running = card(|c| c.running()).unwrap_or(false);
    if !running {
        set(Busy::Starting);
        // The sleep holds the driver's lock while it notes that it is on.
        let up = card(|c| if ASLEEP.load(Ordering::Acquire) { Err(String::from("the PC is going to sleep")) } else { c.up() });
        if let Some(Err(e)) = up.filter(|_| !switched_off()) {
            problem(&[], format!("Wi-Fi didn't start: {}", e), false);
            return false;
        }
    }
    if switched_off() {
        problem(&[], String::from("Wi-Fi is off: use the PC's wireless switch or key."), false);
        return false;
    }
    set(Busy::Looking);
    match card(|c| c.scan()) {
        Some(Ok(_)) => {
            VIEW.lock().looked = true;
            true
        }
        Some(Err(e)) => {
            problem(&[], format!("Couldn't look for networks: {}", e), false);
            false
        }
        None => false,
    }
}

/// Join a network. `fresh`: the card has just looked for those around.
fn do_join(to: &Saved, keep: bool, mut fresh: bool) -> bool {
    // After sleep, or a start that failed.
    if !card(|c| c.running()).unwrap_or(false) {
        if !do_look() {
            return false;
        }
        fresh = true;
    }
    set(Busy::Joining(to.ssid.clone()));
    let done = card(|c| connect(c, to, fresh).map(|()| (c.identity(), c.joined())));
    match done {
        Some(Ok(((mac, base), joined))) => {
            attach(mac, base);
            if let Some(joined) = joined.filter(|_| keep) {
                keep_network(joined);
            }
            true
        }
        Some(Err(e)) => {
            crate::serial_println!("[WIFI] join: {}", e);
            let who = name(&to.ssid);
            let (text, password) = match e.as_str() {
                NOT_HEARD if !to.hidden => (format!("{} isn't in range any more.", who), false),
                NOT_HEARD if to.secret == Secret::Open => (format!("No hidden {} without a password here.", who), false),
                NOT_HEARD => (format!("No hidden network called {} here.", who), false),
                CHANGED => (format!("{} has changed: type its password.", who), true),
                e if e.contains("needs a password") => (format!("{} needs a password.", who), true),
                e if e.contains("characters") => (String::from("A WPA2 password has 8 to 63 characters."), true),
                e if e.contains("password") => (format!("That password didn't work for {}.", who), true),
                e if e.contains("answer") => (format!("{} didn't answer. Try again, or move closer to it.", who), false),
                e => (format!("Couldn't join {}: {}", who, e), false),
            };
            problem(&to.ssid, text, password);
            false
        }
        None => false,
    }
}

/// `connect`'s error if no access point has the name.
const NOT_HEARD: &str = "no network found by the scan has that name";

/// Join `to` by the best access point of its name, or the next should that
/// one be too far off after all; and if it hides its name, by asking those
/// that don't say theirs. `fresh`: no need to look around first if none is
/// known.
fn connect(c: &mut dyn Card, to: &Saved, mut fresh: bool) -> Result<(), String> {
    if !c.running() {
        return Err(String::from("the card is off"));
    }
    c.disconnect("joining another network");
    let band = band_of(&to.ssid);
    loop {
        let mut ways = ways_in(c.heard(), &to.ssid, band, c.old_only());
        ways.retain(|b| b.ssid == to.ssid);
        let mut failed = None;
        if to.hidden {
            for b in hidden_ways(c.heard(), band, c.old_only()) {
                // One secured in another way isn't it.
                match security_for(&Bss { ssid: to.ssid.clone(), ..b.clone() }, &to.secret) {
                    Ok(_) => ways.push(b),
                    Err(e) if e.contains("characters") => failed = Some(e),
                    Err(_) => {}
                }
            }
        }
        for b in ways {
            let e = match c.try_one(b.clone(), to) {
                Ok(()) => {
                    *BEFORE_SLEEP.lock() = None;
                    return Ok(());
                }
                Err(e) => e,
            };
            if !c.running() {
                return Err(e);
            }
            if e != OTHER_NAME {
                let more = try_next(&b, &e);
                failed = Some(e);
                if !more {
                    break;
                }
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        if core::mem::replace(&mut fresh, true) {
            return Err(String::from(NOT_HEARD));
        }
        c.scan()?;
    }
}

/// Leave the network, and don't go back to it after sleep.
pub fn leave_now(c: &mut dyn Card) {
    c.disconnect("by request");
    *BEFORE_SLEEP.lock() = None;
    CUT_SHORT.store(false, Ordering::Release);
}

/// The terminal's WIFI CONNECT and WIFI HIDDEN: what to say, and what
/// `attach` takes if a network was joined.
pub fn from_terminal(c: &mut dyn Card, hidden: bool, args: &[&str]) -> (Vec<String>, Option<([u8; 6], u64)>) {
    let words = super::iwlwifi::quoted_words(&args.join(" "));
    let Some(typed) = words.first().filter(|w| (1..=32).contains(&w.len())) else {
        return (alloc::vec![format!("Usage: WIFI {} <ssid> [password]   (\"quotes\" around an SSID with spaces)", if hidden { "HIDDEN" } else { "CONNECT" })], None);
    };
    // The terminal shows everything in capitals: a name heard may differ in
    // case. A hidden one has to be typed exactly.
    let mut ssid = typed.as_bytes().to_vec();
    let mut fresh = false;
    if !hidden {
        let like = |c: &dyn Card| best_bss(c.heard(), typed.as_bytes(), Band::Any).map(|b| b.ssid);
        if like(c).is_none() && c.running() {
            fresh = c.scan().is_ok();
        }
        ssid = like(c).unwrap_or(ssid);
    }
    let secret = words.get(1).map_or(Secret::Open, |p| Secret::Password(p.as_bytes().to_vec()));
    match connect(c, &Saved { ssid, secret, hidden }, fresh) {
        Ok(()) => (alloc::vec![format!("  Connected to {}. Getting an address (DHCP): see NET STATUS.", typed)], Some(c.identity())),
        Err(e) => (alloc::vec![format!("  Connect failed: {}", e)], None),
    }
}

/// Let go of the desktop for a while. False: the user asked for something
/// meanwhile, or the PC is going to sleep.
fn pause(ms: u64) -> bool {
    finish();
    VIEW.lock().problem = None;
    let now = || crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    let until = now() + ms;
    while now() < until {
        if !QUEUE.lock().jobs.is_empty() || ASLEEP.load(Ordering::Acquire) {
            return false;
        }
        crate::sched::kthread::block(Some((now() + 200).min(until)));
    }
    true
}

fn join_saved() {
    let sleeps = SLEEPS.load(Ordering::Acquire);
    look_for_saved();
    let slept = SLEEPS.load(Ordering::Acquire) != sleeps && !card(|c| c.on().is_some()).unwrap_or(true);
    CUT_SHORT.store(slept, Ordering::Release);
}

/// The networks kept that are around, the loudest first, a few times over:
/// a router may start with the PC. Stops for whatever the user asks for.
fn look_for_saved() {
    for attempt in 0..START_TRIES {
        if attempt > 0 && !pause(5000 * attempt) {
            return;
        }
        // Joined from the terminal meanwhile.
        if card(|c| c.on().is_some()).unwrap_or(true) {
            return;
        }
        if !do_look() {
            continue;
        }
        let around = card(|c| around(c.heard())).unwrap_or_default();
        for n in &around {
            let Some(to) = SAVED.lock().iter().find(|s| s.ssid == n.ssid).cloned() else { continue };
            if !QUEUE.lock().jobs.is_empty() {
                return;
            }
            if do_join(&to, false, true) {
                return;
            }
            if n.hidden {
                // It was only a guess that it's here.
                VIEW.lock().problem = None;
            }
        }
    }
}

// -----| sleep |-----

/// A driver, as the PC goes to sleep, with its lock held: `on` is the
/// network it is on, and it is about to leave it and stop.
pub fn before_sleep(on: Option<Saved>) {
    if on.is_some() {
        *BEFORE_SLEEP.lock() = on;
    }
    SLEEPS.fetch_add(1, Ordering::AcqRel);
    ASLEEP.store(true, Ordering::Release);
}

/// Once the PC is awake with its CPUs, or didn't sleep after all: start the
/// card and go back to the network, in the background.
pub fn after_sleep() {
    if ASLEEP.swap(false, Ordering::AcqRel) {
        ask(Job::Wake);
    }
}

/// Several tries: the access point may take a moment to be heard.
fn wake() {
    let begun = crate::arch::time::now_ms();
    if CUT_SHORT.swap(false, Ordering::AcqRel) && BEFORE_SLEEP.lock().is_none() {
        crate::serial_println!("[WIFI] the sleep came before a network was joined: looking for one again");
        return join_saved();
    }
    for attempt in 0..WAKE_TRIES {
        if attempt > 0 && !pause(3000 * attempt) {
            return;
        }
        // Joined or left from the terminal meanwhile, or on none before.
        let to = BEFORE_SLEEP.lock().clone();
        if card(|c| c.on().is_some()).unwrap_or(true) || to.is_none() && card(|c| c.running()) == Some(true) {
            return;
        }
        // The PC may be somewhere else now.
        card(|c| c.forget_heard());
        if do_look() && to.is_some_and(|to| do_join(&to, false, true)) {
            crate::serial_println!("[WIFI] on the network again {} ms after waking", crate::arch::time::now_ms() - begun);
            return;
        }
    }
}

fn keep_network(new: Saved) {
    let kept = {
        let mut saved = SAVED.lock();
        saved.retain(|s| s.ssid != new.ssid);
        saved.insert(0, new);
        saved.truncate(wifi_saved::MAX);
        saved.clone()
    };
    save(&kept);
}

fn save(saved: &[Saved]) {
    let _ = crate::fs::vfs::VFS.create_dir("/etc/keys");
    let text = wifi_saved::text(saved) + &wifi_saved::bands_text(&BANDS.lock());
    if crate::fs::vfs::VFS.write_file(SAVED_PATH, text.as_bytes()).is_err() {
        crate::serial_println!("[WIFI] couldn't write {}", SAVED_PATH);
    }
}

// -----| the card |-----

#[cfg(not(feature = "wifi-test"))]
fn card<R>(f: impl FnOnce(&mut dyn Card) -> R) -> Option<R> {
    if let Some(c) = super::iwlwifi::WIFI.lock().as_mut() {
        return Some(f(c));
    }
    super::ath10k::WIFI.lock().as_mut().map(|c| f(c))
}

/// As `card`, but None too if the driver is busy.
#[cfg(not(feature = "wifi-test"))]
fn try_card<R>(f: impl FnOnce(&mut dyn Card) -> R) -> Option<R> {
    if let Some(c) = super::iwlwifi::WIFI.try_lock()?.as_mut() {
        return Some(f(c));
    }
    super::ath10k::WIFI.try_lock()?.as_mut().map(|c| f(c))
}

/// The card joins the network stack, the first time it is on a network.
#[cfg(not(feature = "wifi-test"))]
fn attach(mac: [u8; 6], base: u64) {
    if super::iwlwifi::WIFI.lock().is_some() {
        super::iwlwifi::attach_to_network(mac, base);
    } else {
        super::ath10k::attach_to_network(mac, base);
    }
}

#[cfg(feature = "wifi-test")]
use super::wifi_test::{attach, card, try_card};
