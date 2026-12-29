//! This PC's mesh settings, kept across restarts: the role it starts in,
//! which apps' work may go to paired nodes, how much faster sharing has to
//! make a job before a node is given any of it, when this PC sleeps by
//! itself, and which paired PCs are asleep (mesh_sleep.rs).
//!
//! Kept in /etc/keys, which only the kernel reaches: an app allowed here may
//! send work out without anyone being asked.
//!
//! Lock order: CONFIG is the innermost lock (under NODE_MESH too), and the
//! file is written by `service`, with neither held.

use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use spin::Mutex;

use crate::hal::wake::Input;
use crate::net::distributed::{NodeType, NODE_MESH};
use crate::sched::scheduler::OffloadPolicy;

const CFG: &str = "/etc/keys/mesh.cfg";
const APPS_MAX: usize = 128;
/// The most MESH GAIN takes, in per cent.
pub const GAIN_MAX: u32 = 1000;

/// An app whose work may leave this PC.
#[derive(Clone)]
struct App {
    id: String,
    /// The exe it was allowed as (its SHA-256), once known: another program
    /// can claim the same id. An installed app's id is its developer's
    /// already (package.rs pins the key), so it may change.
    exe: Option<[u8; 32]>,
    /// Until the next restart only.
    once: bool,
}

struct Config {
    /// The role it starts in, once someone has chosen one.
    role: Option<NodeType>,
    /// What it is when it isn't the Controller.
    rest: NodeType,
    /// None: MESH_OFFLOAD_POLICY says (config.vsh).
    share: Option<OffloadPolicy>,
    apps: Vec<App>,
}

static CONFIG: Mutex<Config> = Mutex::new(Config { role: None, rest: NodeType::Tenant, share: None, apps: Vec::new() });
static DIRTY: AtomicBool = AtomicBool::new(false);
/// The gain asked for, in per cent; 0: any.
static GAIN: AtomicU32 = AtomicU32::new(0);
/// MESH SLEEP: idle minutes before this PC sleeps; 0: it doesn't by itself.
static SLEEP: AtomicU32 = AtomicU32::new(0);
/// The most MESH SLEEP takes, in minutes.
pub const SLEEP_MAX: u32 = 24 * 60;

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{:02x}", b)).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 || !b.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn role_of(v: &str) -> Option<NodeType> {
    match v.parse::<u8>().map(NodeType::from_u8) {
        Ok(NodeType::Unknown) | Err(_) => None,
        Ok(r) => Some(r),
    }
}

/// After the disks mount: what was kept, and the role to start in.
pub fn load() {
    let Some(text) = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| String::from_utf8(b).ok()) else { return };
    let mut lines = text.lines();
    if lines.next() != Some("VMC1") {
        return;
    }
    let role = {
        let mut c = CONFIG.lock();
        for line in lines {
            match line.split_once('=') {
                Some(("role", v)) => c.role = role_of(v),
                Some(("rest", v)) => c.rest = role_of(v).filter(|r| *r != NodeType::Controller).unwrap_or(NodeType::Tenant),
                Some(("share", "ask")) => c.share = Some(OffloadPolicy::Ask),
                Some(("share", "all")) => c.share = Some(OffloadPolicy::Always),
                Some(("share", "off")) => c.share = Some(OffloadPolicy::Disabled),
                Some(("gain", v)) => GAIN.store(v.parse().unwrap_or(0).min(GAIN_MAX), Ordering::Release),
                Some(("sleep", v)) => SLEEP.store(v.parse().unwrap_or(0).min(SLEEP_MAX), Ordering::Release),
                Some(("wakeinput", v)) => WAKE_INPUT.store(match v {
                    "off" => Input::Off,
                    "keyboard" => Input::Keyboards,
                    _ => Input::All,
                } as u32, Ordering::Release),
                Some(("under", v)) => crate::net::mesh_links::load_line(v),
                Some(("asleep", v)) => crate::net::mesh_sleep::load_line(v),
                Some(("app", v)) if c.apps.len() < APPS_MAX => {
                    let (exe, id) = v.split_once(' ').unwrap_or(("", v));
                    // One whose exe isn't known yet says "-"; anything else
                    // that isn't a hash is damage, and allows nothing.
                    let known = unhex(exe);
                    if !id.is_empty() && (known.is_some() || exe == "-") {
                        c.apps.push(App { id: String::from(id), exe: known, once: false });
                    }
                }
                _ => {}
            }
        }
        c.role
    };
    if let Some(role) = role {
        crate::serial_println!("[MESH] starting as {:?}", role);
        NODE_MESH.lock().start_as(role);
    }
}

/// Write what changed (from distributed::tick, no mesh lock held).
pub fn service() {
    if !DIRTY.swap(false, Ordering::AcqRel) {
        return;
    }
    let text = {
        let c = CONFIG.lock();
        let mut t = String::from("VMC1\n");
        if let Some(r) = c.role {
            t.push_str(&format!("role={}\n", r as u8));
        }
        t.push_str(&format!("rest={}\n", c.rest as u8));
        if let Some(s) = &c.share {
            t.push_str(match s {
                OffloadPolicy::Ask => "share=ask\n",
                OffloadPolicy::Always => "share=all\n",
                OffloadPolicy::Disabled => "share=off\n",
            });
        }
        t.push_str(&format!("gain={}\n", gain()));
        t.push_str(&format!("sleep={}\n", sleep_after()));
        t.push_str(match wake_input() {
            Input::All => "wakeinput=all\n",
            Input::Keyboards => "wakeinput=keyboard\n",
            Input::Off => "wakeinput=off\n",
        });
        for a in c.apps.iter().filter(|a| !a.once) {
            t.push_str(&format!("app={} {}\n", a.exe.as_ref().map(hex).unwrap_or_else(|| String::from("-")), a.id));
        }
        t
    };
    let text = text + &crate::net::mesh_links::config_line() + &crate::net::mesh_sleep::config_lines();
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir("/etc/keys");
    if vfs.write_file(CFG, text.as_bytes()).is_err() {
        crate::serial_println!("[MESH] {} couldn't be written; the mesh settings last until the restart", CFG);
    }
}

// -----| roles |-----

/// Someone chose this role for this PC: it starts in it from now on.
pub fn choose_role(role: NodeType) {
    let mut c = CONFIG.lock();
    c.role = Some(role);
    if role != NodeType::Controller {
        c.rest = role;
    }
    DIRTY.store(true, Ordering::Release);
}

/// Was this PC made the Controller by someone (not just by starting)?
pub fn chosen_controller() -> bool {
    CONFIG.lock().role == Some(NodeType::Controller)
}

/// What this PC is when another one is the Controller.
pub fn resting_role() -> NodeType {
    CONFIG.lock().rest
}

// -----| sharing |-----

/// How much faster sharing has to make a job, in per cent (0: at all).
pub fn gain() -> u32 {
    GAIN.load(Ordering::Acquire)
}

pub fn set_gain(percent: u32) {
    GAIN.store(percent.min(GAIN_MAX), Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    crate::net::distributed::announce_soon();
}

/// Idle minutes before this PC sleeps by itself; 0: it doesn't.
pub fn sleep_after() -> u32 {
    SLEEP.load(Ordering::Acquire)
}

pub fn set_sleep_after(minutes: u32) {
    SLEEP.store(minutes.min(SLEEP_MAX), Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    crate::net::mesh_sleep::setting_changed();
}

static WAKE_INPUT: AtomicU32 = AtomicU32::new(Input::All as u32);

/// Which USB keyboards and mice wake this PC from sleep (SLEEP INPUT).
pub fn wake_input() -> Input {
    match WAKE_INPUT.load(Ordering::Acquire) {
        x if x == Input::Off as u32 => Input::Off,
        x if x == Input::Keyboards as u32 => Input::Keyboards,
        _ => Input::All,
    }
}

pub fn set_wake_input(which: Input) {
    WAKE_INPUT.store(which as u32, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
}

/// Something else kept in the file changed (mesh_sleep.rs).
pub fn changed() {
    DIRTY.store(true, Ordering::Release);
}

/// MESH SHARE's setting; None: MESH_OFFLOAD_POLICY decides.
pub fn share() -> Option<OffloadPolicy> {
    CONFIG.lock().share.clone()
}

pub fn set_share(p: OffloadPolicy) {
    CONFIG.lock().share = Some(p);
    DIRTY.store(true, Ordering::Release);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    NotAllowed,
    /// Its id is allowed, but as another exe.
    Changed,
}

/// May this app's work leave? `exe` is its program's hash; `installed` says
/// whether it is an installed package's (asked only if the exe changed).
pub fn app_allowed(id: &str, exe: &[u8; 32], installed: impl FnOnce() -> bool) -> Verdict {
    let known = match CONFIG.lock().apps.iter().find(|a| a.id.eq_ignore_ascii_case(id)) {
        None => return Verdict::NotAllowed,
        Some(a) => a.exe,
    };
    if known == Some(*exe) {
        return Verdict::Allowed;
    }
    if known.is_some() && !installed() {
        return Verdict::Changed;
    }
    let mut c = CONFIG.lock();
    let Some(a) = c.apps.iter_mut().find(|a| a.id.eq_ignore_ascii_case(id)) else { return Verdict::NotAllowed };
    a.exe = Some(*exe);
    if !a.once {
        DIRTY.store(true, Ordering::Release);
    }
    Verdict::Allowed
}

/// Let `id`'s work leave, as the exe that asked (if it has); `once`: until
/// the restart.
pub fn allow_app(id: &str, exe: Option<[u8; 32]>, once: bool) -> Result<(), &'static str> {
    if id.is_empty() || id.len() > 256 || id.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("that isn't an app id");
    }
    let mut c = CONFIG.lock();
    // A kept permission isn't turned into one for this boot.
    let once = once && !c.apps.iter().any(|a| a.id.eq_ignore_ascii_case(id) && !a.once);
    c.apps.retain(|a| !a.id.eq_ignore_ascii_case(id));
    if c.apps.len() >= APPS_MAX {
        return Err("too many apps are allowed already (MESH DENY removes one)");
    }
    c.apps.push(App { id: String::from(id), exe, once });
    DIRTY.store(true, Ordering::Release);
    Ok(())
}

pub fn deny_app(id: &str) -> bool {
    let mut c = CONFIG.lock();
    let before = c.apps.len();
    c.apps.retain(|a| !a.id.eq_ignore_ascii_case(id));
    DIRTY.store(true, Ordering::Release);
    c.apps.len() != before
}

/// The allowed apps' ids, and whether each lasts only until the restart.
pub fn apps() -> Vec<(String, bool)> {
    CONFIG.lock().apps.iter().map(|a| (a.id.clone(), a.once)).collect()
}
