//! The clock, set from the internet: when the PC gets on a network and once
//! a day after that, a time server is asked, and the clock chip and the time
//! Windows programs see are put right if they are off. A switch in Settings
//! (sys::timezone keeps it) turns it off; so does setting the clock by hand.
//!
//! A thread of its own asks, as an answer can take seconds. The GUI task,
//! which reads the clock chip for the taskbar, sets it.

use alloc::format;
use alloc::string::{String, ToString};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};
use spin::Mutex;

use crate::arch::time::now_ms;
use crate::net::network::{self, AddrSource, Direction, SocketProto};
use crate::net::{https, ntp};
use crate::sys::timezone;

/// Asked in this order. Both are open to everyone, and both spread a leap
/// second over a day, so it doesn't matter which one answers.
const SERVERS: [&str; 2] = ["time.cloudflare.com", "time.google.com"];
/// How long an answer may take.
const ANSWER_MS: u64 = 3_000;
const DAY_S: i64 = 86_400;
/// Without an answer: asked again after this, then twice as long each time.
const AGAIN_MS: u64 = 60_000;
const AGAIN_MOST_MS: u64 = 3_600_000;
/// The chip keeps whole seconds: less than this isn't wrong.
const CHIP_OFF_S: i64 = 2;
/// What programs see is finer.
const PROGRAMS_OFF_MS: i64 = 100;

struct State {
    /// The network the PC was on when last looked at.
    on: Option<(Ipv4Address, Ipv4Address)>,
    /// Not before (now_ms).
    next: u64,
    again: u64,
    /// When the clock was last put right (seconds since 1601, UTC).
    right_at: Option<i64>,
    failed: Option<String>,
    /// What the chip said less UTC (seconds), the first time it was put
    /// right: `kept_local`.
    first_off: Option<i64>,
}

static STATE: Mutex<State> = Mutex::new(State { on: None, next: 0, again: AGAIN_MS, right_at: None, failed: None, first_off: None });
static ASKING: AtomicBool = AtomicBool::new(false);
static LOOKED: AtomicU64 = AtomicU64::new(0);
/// UTC (ms since 1601) and now_ms at that moment; or why there is none.
static ANSWER: Mutex<Option<Result<(i64, u64), String>>> = Mutex::new(None);

/// The GUI task, each pass; it looks once a second.
pub fn tick() {
    let now = now_ms();
    if now.wrapping_sub(LOOKED.load(Ordering::Relaxed)) < 1000 {
        return;
    }
    LOOKED.store(now, Ordering::Relaxed);
    let answer = ANSWER.lock().take();
    if let Some(a) = answer {
        // Turned off while it was being asked: nothing is set.
        if timezone::auto() {
            take(a);
        }
        ASKING.store(false, Ordering::Release);
    }
    if !timezone::auto() || ASKING.load(Ordering::Acquire) {
        return;
    }
    let on = network::local_nets().into_iter().filter(|n| n.source != AddrSource::Fallback)
        .find_map(|n| Some((n.ip.address(), n.gateway?)));
    let mut s = STATE.lock();
    if s.on != on {
        s.on = on;
        (s.next, s.again) = (0, AGAIN_MS);
    }
    if s.on.is_none() || now < s.next {
        return;
    }
    let due = s.right_at.is_none_or(|t| !(0..DAY_S).contains(&(programs_utc() - t)));
    if due {
        drop(s);
        ASKING.store(true, Ordering::Release);
        crate::sched::kthread::spawn("clock", || {
            let a = ask();
            *ANSWER.lock() = Some(a);
        });
    }
}

/// UTC by the chip, in seconds since 1601.
fn utc() -> i64 {
    timezone::utc_from_rtc(&crate::vsh::shell::rtc_now())
}

/// The same as programs see it: once a second is too often to ask the chip.
fn programs_utc() -> i64 {
    match crate::nt::kusd::system_time() {
        0 => utc(),
        t => t as i64 / 10_000_000,
    }
}

fn ask() -> Result<(i64, u64), String> {
    let mut why = String::new();
    for server in SERVERS {
        match ask_one(server) {
            Ok(a) => return Ok(a),
            Err(e) => {
                crate::serial_println!("[TIME] {}: {}", server, e);
                why = e;
            }
        }
    }
    Err(why)
}

fn ask_one(server: &str) -> Result<(i64, u64), String> {
    if !network::program_allowed(0, "veilos-clock", Direction::Outbound, SocketProto::Udp, ntp::PORT) {
        return Err("the firewall doesn't let VEILOS ask for the time".into());
    }
    let ip = *https::resolve(server).map_err(|e| e.to_string())?.first().ok_or("it has no address")?;
    let to = IpEndpoint::new(IpAddress::Ipv4(ip), ntp::PORT);
    let mut nonce = [0u8; 8];
    crate::security::entropy::fill(&mut nonce);
    let socket = https::with(|n| {
        let s = n.open_udp(0)?;
        let sent = n.udp_bind(s, 0).and_then(|_| n.udp_send(s, &ntp::question(&nonce), to));
        if sent.is_err() {
            n.close_socket(s);
        }
        sent.map(|_| s)
    }).map_err(|e| e.to_string())?.map_err(|e| format!("couldn't ask: {:?}", e))?;
    let start = now_ms();
    let answer = loop {
        https::pause();
        let mut buf = [0u8; 128];
        let got = https::with(|n| n.udp_recv(socket, &mut buf)).ok().and_then(|r| r.ok());
        let now = now_ms();
        if let Some((len, from)) = got {
            if from == to {
                if let Some(utc) = ntp::answer(&buf[..len], &nonce, (now - start) as i64) {
                    break Some((utc, now));
                }
            }
        }
        if now - start > ANSWER_MS {
            break None;
        }
    };
    let _ = https::with(|n| n.close_socket(socket));
    let (utc, at) = answer.ok_or("no answer")?;
    // Before this build was made, or past what the chip can keep: wrong.
    let secs = utc / 1000;
    let built = crate::sys::update::built() as i64 + crate::sys::archive::UNIX_EPOCH;
    if secs < built - DAY_S || timezone::date_of(secs).year > 2099 {
        return Err("its time can't be right".into());
    }
    Ok((utc, at))
}

/// Set the clock by the answer.
fn take(answer: Result<(i64, u64), String>) {
    let mut s = STATE.lock();
    let (utc_ms, at) = match answer {
        Ok(a) => a,
        Err(e) => {
            s.failed = Some(e);
            s.next = now_ms() + s.again;
            s.again = (s.again * 2).min(AGAIN_MOST_MS);
            return;
        }
    };
    let right_ms = || utc_ms + (now_ms() - at) as i64;
    let off = utc() - right_ms() / 1000;
    if s.first_off.is_none() && !timezone::was_set() {
        s.first_off = Some(off);
    }
    let first_off = s.first_off;
    (s.right_at, s.failed, s.again) = (Some(right_ms() / 1000), None, AGAIN_MS);
    drop(s);
    let local = first_off.is_some_and(|off| timezone::notice_local(off, right_ms() / 1000));
    let off = if local { utc() - right_ms() / 1000 } else { off };
    if off.abs() >= CHIP_OFF_S {
        timezone::put_right((right_ms() + 500) / 1000);
        crate::security::access::seclog(&format!("the clock was {} s {}: set from the internet", off.abs(), if off < 0 { "slow" } else { "fast" }));
    }
    let programs = crate::nt::kusd::system_time() as i64 / 10_000;
    if programs != 0 && (programs - right_ms()).abs() >= PROGRAMS_OFF_MS {
        crate::nt::kusd::set_time(right_ms() as u64 * 10_000);
    }
    let _ = timezone::set_done();
    crate::serial_println!("[TIME] set from the internet: the clock was {} s off", off);
    crate::gui::login::mark_dirty();
}

/// The time zone was chosen in the first-time setup, after the clock was
/// already put right: what it said before may have been the time there.
pub fn zone_chosen() {
    let Some(off) = STATE.lock().first_off else { return };
    let now = utc();
    if timezone::notice_local(off, now) {
        timezone::put_right(now);
    }
}

/// Turned on: ask at once.
pub fn ask_now() {
    let mut s = STATE.lock();
    (s.right_at, s.next, s.again, s.failed) = (None, 0, AGAIN_MS, None);
}

/// Has it been put right since the PC started?
pub fn is_right() -> bool {
    STATE.lock().right_at.is_some()
}

/// For Settings.
pub fn status() -> String {
    if !timezone::auto() {
        return String::from("Off: the clock is as you set it");
    }
    let s = STATE.lock();
    match (s.right_at, &s.failed) {
        _ if s.on.is_none() && s.right_at.is_none() => String::from("As soon as the PC is online"),
        (_, Some(_)) => String::from("No time server answered. VEILOS keeps trying"),
        (Some(t), None) => {
            let t = timezone::date_of(timezone::utc_to_local(t));
            format!("Last checked {} at {:02}:{:02}", crate::vsh::shell::long_date(&t), t.hour, t.minute)
        }
        (None, None) => String::from("Asking for the time..."),
    }
}
