//! Paired PCs asleep, and waking them for work.
//!
//! A PC about to enter S3 (sys/sleep.rs) tells the mesh: a signed NodeSleep
//! message with the MACs a magic packet wakes it by. The others then drop it
//! from the mesh at once and remember it here (and across restarts, in
//! mesh_config.rs's file) until it's heard again. It is woken when:
//!
//!   - an app's shared work would go to it (mesh_kernel::submit), if there
//!     is enough of it: waking takes 5 to 10 s, so the work starts here, and
//!     the pieces left when the PC is up go to it like to any other;
//!   - an app says work is coming (veil_mesh_prepare), and may wait for it;
//!   - a command names it (EXEC, DFSGET...), or MESH WAKE.
//!
//! Work wakes only a PC that sleeps by itself (MESH SLEEP set there): one
//! its user put to sleep, with that off, is left alone.
//!
//! MESH SLEEP: this PC sleeps by itself after some minutes with nobody at
//! it, no work of its own or the mesh's, and no sound, if it can be woken: a
//! cable with a link, in a card that hears magic packets, and a paired PC up
//! to send one. So of two PCs set this way, one stays awake.
//!
//! A magic packet is not secret or signed: anyone on the cable's network can
//! wake a sleeping PC, and nothing more.
//!
//! Lock order: ASLEEP comes after NODE_MESH and before NETWORK.

use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gui::desktop::{notify, NotifCategory};
use crate::net::distributed::{NodeId, CAP_EXEC, NODE_MESH};

type Mac = [u8; 6];

/// A paired PC that said it was going to sleep.
#[derive(Clone)]
pub struct Sleeper {
    pub id: NodeId,
    pub name: String,
    /// The key it signs with, to know it's still paired.
    sign: [u8; 32],
    macs: Vec<Mac>,
    caps: u32,
    /// Work may wake it.
    pub for_work: bool,
    /// Being woken: since when, and when a packet was last sent (0: not).
    since: u64,
    sent: u64,
    /// Work doesn't wake it before this: it didn't answer.
    pause: u64,
}

static ASLEEP: Mutex<Vec<Sleeper>> = Mutex::new(Vec::new());
const SLEEPERS_MAX: usize = 64;
const MACS_MAX: usize = 4;
/// How often a magic packet is sent again, how long until giving up, and how
/// long work then leaves it alone.
const SEND_EVERY_MS: u64 = 1_000;
const WAKING_MAX_MS: u64 = 45_000;
const NO_ANSWER_PAUSE_MS: u64 = 300_000;

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

// -----| going to sleep, and what others say |-----

/// What a NodeSleep message carries after the announcement's own fields:
/// may work wake this PC, and its MACs.
pub fn encode() -> Vec<u8> {
    let macs = crate::net::network::wake_macs();
    let n = macs.len().min(MACS_MAX);
    let mut v = alloc::vec![(crate::net::mesh_config::sleep_after() != 0) as u8, n as u8];
    for m in &macs[..n] {
        v.extend_from_slice(m);
    }
    v
}

/// Read it back: (may work wake it, MACs, bytes read).
pub fn decode(p: &[u8]) -> Option<(bool, Vec<Mac>, usize)> {
    let (for_work, n) = (*p.first()? != 0, *p.get(1)? as usize);
    if n > MACS_MAX {
        return None;
    }
    let macs = p.get(2..2 + n * 6)?.chunks_exact(6).map(|c| c.try_into().unwrap()).collect();
    Some((for_work, macs, 2 + n * 6))
}

/// A paired node is going to sleep (its message's signature checked).
pub fn fell_asleep(id: NodeId, name: &str, sign: [u8; 32], caps: u32, for_work: bool, macs: Vec<Mac>) {
    let mut l = ASLEEP.lock();
    let known = l.iter().any(|s| s.id == id);
    l.retain(|s| s.id != id);
    if macs.is_empty() {
        // Nothing here can wake it: it's only gone.
        crate::serial_println!("[MESH] {} went to sleep; only someone there can wake it", name);
        return;
    }
    if l.len() < SLEEPERS_MAX {
        l.push(Sleeper { id, name: String::from(name), sign, macs, caps, for_work, since: 0, sent: 0, pause: 0 });
    }
    drop(l);
    if !known {
        crate::serial_println!("[MESH] {} went to sleep{}", name, if for_work { "; work for it wakes it" } else { "" });
        crate::net::mesh_config::changed();
    }
}

/// A paired node was heard from: it's up.
pub fn heard(id: NodeId) {
    let mut l = ASLEEP.lock();
    let Some(i) = l.iter().position(|s| s.id == id) else { return };
    let s = l.remove(i);
    drop(l);
    if s.since != 0 {
        crate::serial_println!("[MESH] {} is awake, {} ms after it was asked to be", s.name, now().saturating_sub(s.since));
    } else {
        crate::serial_println!("[MESH] {} is awake", s.name);
    }
    crate::net::mesh_config::changed();
}

/// Tell the mesh this PC is going to sleep (sleep.rs, before the cards stop).
pub fn going_to_sleep() {
    if !crate::net::network::is_ready() || crate::sys::recovery::safe_mode() {
        return;
    }
    // Three times: nothing says one arrived.
    for _ in 0..3 {
        NODE_MESH.lock().send_going_to_sleep();
        for _ in 0..5 {
            crate::net::network::poll();
            crate::arch::time::delay_ms(5);
        }
    }
}

/// Awake again (or the sleep didn't happen).
pub fn awake() {
    touch();
    crate::net::distributed::announce_soon();
}

// -----| waking others |-----

pub fn sleepers() -> Vec<Sleeper> {
    ASLEEP.lock().clone()
}

/// How one is doing, for PEERS and the mesh manager.
pub fn state_of(s: &Sleeper) -> &'static str {
    if s.since != 0 {
        "waking"
    } else {
        "asleep"
    }
}

/// Wake the sleeping node called `name` (or with this id). Its name.
pub fn wake_named(name: &str) -> Option<String> {
    let mut l = ASLEEP.lock();
    let s = l.iter_mut().find(|s| s.name.eq_ignore_ascii_case(name) || s.id.to_hex().eq_ignore_ascii_case(name))?;
    start(s, "asked to");
    Some(s.name.clone())
}

pub fn wake(id: NodeId) {
    if let Some(s) = ASLEEP.lock().iter_mut().find(|s| s.id == id) {
        start(s, "asked to");
    }
}

fn start(s: &mut Sleeper, why: &str) {
    if s.since == 0 {
        crate::serial_println!("[MESH] waking {}: {}", s.name, why);
        s.since = now().max(1);
        s.sent = 0;
    }
}

/// An app has work it may share. `worth`: would it go to this node?
/// `total_ms`: how long all of it takes here (0: not known). Called for each
/// piece, and again while pieces are left.
pub fn work_wanted(total_ms: u64, mut worth: impl FnMut(NodeId) -> bool) {
    /// Work this long wakes a PC at once; shorter jobs do when they have
    /// kept coming for a while.
    const LONG_MS: u64 = 10_000;
    const STEADY_MS: u64 = 4_000;
    const GAP_MS: u64 = 3_000;
    /// When work started coming, and when it last did.
    static WANTED: Mutex<(u64, u64)> = Mutex::new((0, 0));

    let mut l = ASLEEP.lock();
    if l.is_empty() {
        return;
    }
    let t = now();
    let steady = {
        let mut w = WANTED.lock();
        if t.saturating_sub(w.1) > GAP_MS {
            w.0 = t;
        }
        w.1 = t;
        t - w.0 >= STEADY_MS
    };
    if !steady && total_ms < LONG_MS {
        return;
    }
    for s in l.iter_mut().filter(|s| s.for_work && s.since == 0 && t >= s.pause && s.caps & CAP_EXEC != 0) {
        if worth(s.id) {
            start(s, "there is work for it");
        }
    }
}

/// Work is coming (veil_mesh_prepare): wake every PC that work may wake.
pub fn work_coming() {
    let t = now();
    for s in ASLEEP.lock().iter_mut().filter(|s| s.for_work && s.since == 0 && t >= s.pause && s.caps & CAP_EXEC != 0) {
        start(s, "work for it is coming");
    }
}

/// How many PCs that take work were asked to wake and haven't yet.
pub fn waking() -> usize {
    ASLEEP.lock().iter().filter(|s| s.since != 0 && s.caps & CAP_EXEC != 0).count()
}

/// From the main loop: send the magic packets due, and give up on a PC that
/// doesn't come.
pub fn service() {
    let t = now();
    let mut gone = Vec::new();
    {
        let mut l = ASLEEP.lock();
        if l.is_empty() {
            return;
        }
        let before = l.len();
        l.retain(|s| crate::net::mesh_trust::is_paired_key(&s.sign));
        if l.len() != before {
            crate::net::mesh_config::changed();
        }
        for s in l.iter_mut().filter(|s| s.since != 0) {
            if t - s.since > WAKING_MAX_MS {
                s.since = 0;
                s.pause = t + NO_ANSWER_PAUSE_MS;
                gone.push(s.name.clone());
            } else if s.sent == 0 || t - s.sent >= SEND_EVERY_MS {
                s.sent = t.max(1);
                for m in &s.macs {
                    crate::net::network::send_magic(m);
                }
            }
        }
    }
    for name in gone {
        crate::serial_println!("[MESH] {} didn't wake", name);
        notify(NotifCategory::Warning, "Mesh", &format!("{} didn't wake up. It may be off, or its cable out.", name));
    }
}

// -----| kept across restarts |-----

/// Its lines for mesh.cfg.
pub fn config_lines() -> String {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{:02x}", x)).collect::<String>();
    ASLEEP
        .lock()
        .iter()
        .map(|s| {
            let macs: Vec<String> = s.macs.iter().map(|m| hex(m)).collect();
            format!("asleep={} {} {} {} {} {}\n", s.id.to_hex(), hex(&s.sign), macs.join(","), s.caps, s.for_work as u8, crate::net::distributed::plain_name(&s.name))
        })
        .collect()
}

/// One of them, read back. A damaged line is ignored.
pub fn load_line(v: &str) {
    fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
        if s.len() != N * 2 || !s.is_ascii() {
            return None;
        }
        let mut out = [0u8; N];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(out)
    }
    fn read(v: &str) -> Option<Sleeper> {
        let mut p = v.splitn(6, ' ');
        Some(Sleeper {
            id: NodeId::from_hex(p.next()?)?,
            sign: unhex(p.next()?)?,
            macs: p.next()?.split(',').take(MACS_MAX).map(unhex).collect::<Option<_>>()?,
            caps: p.next()?.parse().ok()?,
            for_work: p.next()? == "1",
            name: p.next().map(String::from)?,
            since: 0,
            sent: 0,
            pause: 0,
        })
    }
    if let Some(s) = read(v) {
        let mut l = ASLEEP.lock();
        if l.len() < SLEEPERS_MAX {
            l.push(s);
        }
    }
}

// -----| this PC sleeping by itself |-----

/// The mesh last did something here, or this PC woke (TICKS).
static TOUCHED: AtomicU64 = AtomicU64::new(0);
/// This idle time's warning was shown.
static WARNED: AtomicBool = AtomicBool::new(false);
/// It couldn't sleep: not tried again until someone changes the setting or
/// it restarts.
static FAILED: AtomicBool = AtomicBool::new(false);
/// Times in a row it woke at once with nothing asking for it, or by a
/// keyboard or mouse (one that jitters does that). After BOUNCES_MAX it
/// stays up, rather than going on and off all day.
static BOUNCES: AtomicU32 = AtomicU32::new(0);
const BOUNCES_MAX: u32 = 2;
const BOUNCE_S: u64 = 20;
/// How busy the CPUs were at the last look, in per cent of one CPU.
static BUSY: AtomicU32 = AtomicU32::new(0);
const WARN_MS: u64 = 30_000;
const LOOK_MS: u64 = 5_000;
/// Busier than this (per cent of one CPU) is a program working.
const BUSY_MAX: u32 = 70;

/// Something happened here for the mesh: the idle time starts again.
pub fn touch() {
    TOUCHED.store(now(), Ordering::Relaxed);
    WARNED.store(false, Ordering::Relaxed);
}

/// MESH SLEEP was changed.
pub fn setting_changed() {
    FAILED.store(false, Ordering::Relaxed);
    BOUNCES.store(0, Ordering::Relaxed);
    BUSY.store(0, Ordering::Relaxed);
    touch();
}

/// When something last went on here (TICKS), as `look` sees it.
pub fn touched() -> u64 {
    TOUCHED.load(Ordering::Relaxed)
}

fn paired_up() -> bool {
    let t = now();
    NODE_MESH.lock().peers.values().any(|p| p.paired && p.via.is_none() && p.is_alive(t))
}

/// Why this PC wouldn't sleep by itself now, however idle; None: it would.
fn blocked() -> Option<String> {
    if FAILED.load(Ordering::Relaxed) {
        return Some(String::from("it couldn't sleep when it last tried (SLEEP says why)"));
    }
    if BOUNCES.load(Ordering::Relaxed) >= BOUNCES_MAX {
        return Some(String::from("it woke at once each time, with no work for it (MESH SLEEP with the minutes tries again)"));
    }
    if let Some(why) = crate::sys::sleep::unavailable() {
        return Some(why);
    }
    if crate::net::network::wake_macs().is_empty() {
        return Some(String::from("nothing could wake it: that takes a cable, with a link, in a card that can"));
    }
    if !paired_up() {
        return Some(String::from("no paired PC is up to wake it"));
    }
    if let holders @ [_, ..] = &crate::sys::awake::holders()[..] {
        return Some(format!("{} asked it to stay up", holders.join(", ")));
    }
    None
}

/// Keep the idle time from running while something is going on. For this and
/// sys/idle.rs: looks every 5 s, however often it's called.
pub fn look() {
    static LOOKED: AtomicU64 = AtomicU64::new(0);
    let t = now();
    if t.saturating_sub(LOOKED.load(Ordering::Relaxed)) < LOOK_MS {
        return;
    }
    LOOKED.store(t, Ordering::Relaxed);
    static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
    let (tsc, idle) = (crate::arch::time::rdtsc(), crate::sched::kthread::idle_time());
    let cpus = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire).count_ones() as u64;
    let mut l = LAST.lock();
    let (dt, di) = (tsc.wrapping_sub(l.0).max(1), idle.wrapping_sub(l.1));
    let first = l.0 == 0;
    *l = (tsc, idle);
    drop(l);
    let busy = (dt.saturating_mul(cpus).saturating_sub(di) / (dt / 100).max(1)) as u32;
    BUSY.store(busy, Ordering::Relaxed);
    if first || busy > BUSY_MAX || crate::net::mesh_kernel::working() || crate::drivers::audio::playing() || crate::sys::install::busy() || crate::gui::file_ops::busy() {
        touch();
    }
}

/// From the main loop (CPU 0), with no lock held: sleep if it's time.
pub fn sleep_if_idle() {
    static LOOKED: AtomicU64 = AtomicU64::new(0);
    let t = now();
    if t.saturating_sub(LOOKED.load(Ordering::Relaxed)) < LOOK_MS {
        return;
    }
    LOOKED.store(t, Ordering::Relaxed);
    let after = crate::net::mesh_config::sleep_after() as u64 * 60_000;
    if after == 0 || crate::sys::sleeptest::running() {
        return;
    }
    look();
    let input = crate::security::users::LAST_INPUT_MS.load(Ordering::Relaxed);
    let idle = t.saturating_sub(input.max(TOUCHED.load(Ordering::Relaxed)).max(crate::sys::awake::system_until()));
    if idle + WARN_MS < after || blocked().is_some() {
        WARNED.store(false, Ordering::Relaxed);
        return;
    }
    if !WARNED.swap(true, Ordering::Relaxed) {
        crate::serial_println!("[MESH] idle for {} s: sleeping soon", idle / 1000);
        notify(NotifCategory::Info, "Mesh", "Nothing to do: this PC sleeps in 30 seconds. Move the mouse to keep it awake.");
        return;
    }
    if idle < after {
        return;
    }
    crate::serial_println!("[MESH] idle for {} s: going to sleep until there is work", idle / 1000);
    if let Err(e) = crate::sys::sleep::suspend() {
        FAILED.store(true, Ordering::Relaxed);
        notify(NotifCategory::Warning, "Mesh", &format!("This PC can't sleep: {}", e));
    } else if crate::sys::sleep::slept_s() < BOUNCE_S && (crate::hal::wake::unasked() || crate::hal::wake::by_input()) {
        if BOUNCES.fetch_add(1, Ordering::Relaxed) + 1 == BOUNCES_MAX {
            crate::serial_println!("[MESH] woke at once {} times with no work for it: staying up", BOUNCES_MAX);
            notify(NotifCategory::Warning, "Mesh", "This PC keeps waking as soon as it sleeps, so it stays on for now.");
        }
    } else {
        BOUNCES.store(0, Ordering::Relaxed);
    }
    touch();
}

/// MESH SLEEP's answer.
pub fn status_lines() -> Vec<String> {
    let mut out = Vec::new();
    match crate::net::mesh_config::sleep_after() {
        0 => out.push(String::from("  This PC doesn't sleep by itself.")),
        m => {
            out.push(format!("  This PC sleeps after {} minute(s) with nobody using it and no work; work for it wakes it.", m));
            let idle = now().saturating_sub(crate::security::users::LAST_INPUT_MS.load(Ordering::Relaxed).max(TOUCHED.load(Ordering::Relaxed)).max(crate::sys::awake::system_until()));
            match blocked() {
                Some(why) => out.push(format!("  It won't for now: {}.", why)),
                None => out.push(format!("  Idle for {} s; CPUs busy {}% (of one).", idle / 1000, BUSY.load(Ordering::Relaxed))),
            }
        }
    }
    for s in sleepers() {
        out.push(format!("  {} is {}{} (MESH WAKE {})", s.name, state_of(&s), if s.for_work { "; work wakes it" } else { "" }, s.name));
    }
    out
}
