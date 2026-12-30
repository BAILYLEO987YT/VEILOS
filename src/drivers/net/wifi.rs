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
//! made from its password, not the password.
//!
//! The terminal's WIFI command goes to the drivers directly, and keeps
//! nothing.

use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use spin::Mutex;

use super::iwlwifi::{best_bss, Bss};
use super::wifi_saved::{self, Saved};
pub use super::wifi_saved::Band;

const SAVED_PATH: &str = "/etc/keys/wifi.cfg";
/// Tries at the networks kept, when the PC starts.
const START_TRIES: u64 = 4;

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
    fn connect(&mut self, ssid: &[u8], pass: Option<&[u8]>) -> Result<(), String>;
    /// Leave the network, and don't go back to it after sleep.
    fn leave(&mut self);
    /// (MAC, registers): for `attach`.
    fn identity(&self) -> ([u8; 6], u64);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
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
    Join { ssid: Vec<u8>, pass: Option<Vec<u8>>, keep: bool },
    Leave,
    /// The network the PC is on, again: on the band chosen for it.
    Again(Vec<u8>),
    /// When the PC starts: a network kept, if one is around.
    Saved,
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
/// The network joined last, kept or not: for `Job::Again`.
static JOINED: Mutex<Option<Saved>> = Mutex::new(None);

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
    // Said at once: until the thread gets to it, the panel would show what
    // went wrong the last time.
    {
        let mut v = VIEW.lock();
        v.problem = None;
        v.busy = Busy::Joining(ssid.to_vec());
    }
    ask(Job::Join { ssid: ssid.to_vec(), pass: pass.map(|p| p.as_bytes().to_vec()), keep });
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
            Job::Join { ssid, pass, keep } => {
                let _ = do_join(&ssid, pass, keep);
            }
            Job::Refresh => {}
            Job::Leave => {
                set(Busy::Leaving);
                card(|c| c.leave());
                *JOINED.lock() = None;
            }
            // Not if it was left meanwhile, or is on the right band already.
            Job::Again(ssid) => {
                let change = card(|c| c.on().as_ref() == Some(&ssid)
                    && best_bss(c.heard(), &ssid, band_of(&ssid)).map(|b| Band::of(b.channel)) != c.channel().map(Band::of));
                if change == Some(true) {
                    let _ = do_join(&ssid, None, false);
                }
            }
            Job::Saved => join_saved(),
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
    if let Some((on, networks)) = card(|c| (c.on(), networks(c.heard()))) {
        let mut v = VIEW.lock();
        v.networks = networks;
        // Not heard just now, but the PC is on it.
        if let Some(on) = on.as_ref().filter(|on| !v.networks.iter().any(|n| n.ssid == **on)) {
            v.networks.push(Network { ssid: on.clone(), signal: -100, security: Security::Wpa2, both_bands: false });
        }
        v.on = on;
    }
    set(Busy::No);
}

fn problem(ssid: &[u8], text: String, password: bool) {
    crate::serial_println!("[WIFI] desktop: {}", text);
    VIEW.lock().problem = Some(Problem { ssid: ssid.to_vec(), text, password });
}

/// One line for each name: its best access point, whose security counts
/// (`connect` joins that one).
fn networks(heard: &[Bss]) -> Vec<Network> {
    let mut out: Vec<Network> = Vec::new();
    for b in heard {
        if b.ssid.iter().all(|&c| c == 0) || out.iter().any(|n| n.ssid == b.ssid) {
            continue;
        }
        let b = best_bss(heard, &b.ssid, band_of(&b.ssid)).unwrap_or_else(|| b.clone());
        let security = match b.security() {
            "open" => Security::Open,
            "WPA2-PSK" => Security::Wpa2,
            "WPA3-SAE" => Security::Other("WPA3"),
            "WPA2-EAP" => Security::Other("work or school sign-in"),
            other => Security::Other(other),
        };
        let on = |band| heard.iter().any(|h| h.ssid == b.ssid && Band::of(h.channel) == band);
        let both_bands = on(Band::Low) && on(Band::High);
        // The loudest it is heard, though it may be joined on a fainter band.
        let signal = heard.iter().filter(|h| h.ssid == b.ssid).map(|h| h.signal).max().unwrap_or(b.signal);
        out.push(Network { ssid: b.ssid, signal, security, both_bands });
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
        let up = card(|c| c.up());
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

fn do_join(ssid: &[u8], pass: Option<Vec<u8>>, keep: bool) -> bool {
    // After sleep, or a start that failed.
    if !card(|c| c.running()).unwrap_or(false) && !do_look() {
        return false;
    }
    set(Busy::Joining(ssid.to_vec()));
    let saved = SAVED.lock().iter().find(|s| s.ssid == ssid).cloned()
        .or_else(|| JOINED.lock().clone().filter(|s| s.ssid == ssid));
    let band = band_of(ssid);
    let mut bss = card(|c| best_bss(c.heard(), ssid, band)).flatten();
    if bss.is_none() {
        let _ = card(|c| c.scan());
        bss = card(|c| best_bss(c.heard(), ssid, band)).flatten();
    }
    let Some(bss) = bss.filter(|b| b.ssid == ssid) else {
        problem(ssid, format!("{} isn't in range any more.", name(ssid)), false);
        return false;
    };
    let secured = bss.security() == "WPA2-PSK";
    // The key, made here once: it's what is kept.
    let key = match (&pass, &saved) {
        (Some(p), _) if secured && (8..=63).contains(&p.len()) => Some(super::wpa::pmk(p, ssid)),
        (None, Some(s)) => s.key,
        _ => None,
    };
    // It had a password, and anyone can give a network this name.
    if pass.is_none() && key.is_some() && !secured {
        problem(ssid, format!("{} had a password before and doesn't now, so it wasn't joined.", name(ssid)), false);
        return false;
    }
    let with = key.as_ref().map(|k| wifi_saved::hex(k).into_bytes()).or(pass);
    let done = card(|c| c.connect(ssid, with.as_deref()).map(|()| c.identity()));
    match done {
        Some(Ok((mac, base))) => {
            attach(mac, base);
            // 64 hex digits typed are the key itself.
            let key = key.or_else(|| with.as_deref().and_then(wifi_saved::unhex_key));
            let joined = Saved { ssid: ssid.to_vec(), key: key.filter(|_| secured) };
            *JOINED.lock() = Some(joined.clone());
            if keep {
                keep_network(joined);
            }
            true
        }
        Some(Err(e)) => {
            let password = e.contains("password");
            let who = name(ssid);
            let text = if password {
                format!("That password didn't work for {}.", who)
            } else if e.contains("answer") {
                format!("{} didn't answer. Try again, or move closer to it.", who)
            } else {
                format!("Couldn't join {}: {}", who, e)
            };
            crate::serial_println!("[WIFI] join: {}", e);
            problem(ssid, text, password);
            false
        }
        None => false,
    }
}

/// The networks kept that are around, the loudest first, a few times over:
/// a router may start with the PC. Stops for whatever the user asks for.
fn join_saved() {
    for attempt in 0..START_TRIES {
        if attempt > 0 {
            // The desktop may be used while this waits.
            finish();
            VIEW.lock().problem = None;
            let until = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + 5000 * attempt;
            while crate::arch::interrupts::TICKS.load(Ordering::Relaxed) < until {
                if !QUEUE.lock().jobs.is_empty() {
                    return;
                }
                let step = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + 200;
                crate::sched::kthread::block(Some(step.min(until)));
            }
        }
        // Joined from the terminal meanwhile.
        if card(|c| c.on().is_some()).unwrap_or(true) {
            return;
        }
        if !do_look() {
            continue;
        }
        let around = card(|c| networks(c.heard())).unwrap_or_default();
        for n in around.iter().filter(|n| kept(&n.ssid)) {
            if !QUEUE.lock().jobs.is_empty() {
                return;
            }
            if do_join(&n.ssid, None, false) {
                return;
            }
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
