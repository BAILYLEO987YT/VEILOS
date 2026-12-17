// -----| a native app's mode (NATIVE_ABI_DESIGN.md §10) |-----
//
// Each program has a mode: the system's (it follows), or one the user holds
// it in (security::policy keeps who is held where, read by every check).
// This module is what a change of mode means for a program:
//
// - When the system switches, a native app doesn't follow on its own: the
//   popup (gui/mode_dialog.rs) lists every native app whose mode would
//   change, and every program the user holds in a mode, each with "follow"
//   or "stay". Until the user has chosen (Done; the popup closing without a
//   choice also means follow), the app stays held where it was. A Windows
//   program the user didn't hold just follows the system, as before.
// - A native app (or a Windows program with a manifest, through the
//   bridge) that changes mode takes part in the switch: it gets
//   VEIL_MODE_CHANGING with a deadline (MODE_SWITCH_MS in VSH, 500 ms
//   unless set), gets ready, and answers veil_mode_ready. At the answer, or
//   at the deadline whether or not it answered, the kernel puts the other
//   profile of its manifest in force: the grants of the mode it leaves are
//   gone from then, and leaving Performance Mode also takes write access
//   from memory it had writable and executable (allowed only there) and
//   writes back what it left in the disk cache. Then VEIL_MODE_CHANGED.
// - The user can also move one running program on its own (MODE APP in the
//   terminal), which goes through the same switch.
//
// Locks: POPUP, IN_FLIGHT and an app's ModeQueue are leaves except where
// noted; PROCESSOR is taken with none of them held.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use veil_abi::{mode, mode_event, mode_flags, mode_how, status, ModeEvent, ModeInfo, Status};

use super::{get, put, VeilSubsystem};
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;
use crate::security::policy::{self, PolicyMode};

/// Events an app hasn't read yet, at most.
const EVENTS_MAX: usize = 16;
/// The deadline without MODE_SWITCH_MS, and the most it may be.
const DEADLINE_DEFAULT_MS: u64 = 500;
const DEADLINE_MAX_MS: u64 = 10_000;

fn code(m: PolicyMode) -> u32 {
    match m {
        PolicyMode::Security => mode::SECURITY,
        PolicyMode::Performance => mode::PERFORMANCE,
    }
}

fn now_ms() -> u64 {
    crate::arch::time::now_ms()
}

// -----| an app's side: its events and the switch it is in |-----

/// A switch under way for one app.
struct Switch {
    serial: u64,
    from: PolicyMode,
    /// Where it goes as the app was told (the system's mode then, for one
    /// that follows).
    to: PolicyMode,
    /// Held in this mode afterwards, or (None) following the system.
    target: Option<PolicyMode>,
    started_ms: u64,
    deadline_ms: u64,
}

struct ModeState {
    events: VecDeque<ModeEvent>,
    lost: bool,
    switch: Option<Switch>,
    serial: u64,
}

/// A native app's mode events and switch (in its VeilSubsystem).
pub struct ModeQueue {
    state: Mutex<ModeState>,
    /// Events queued: what veil_mode_next_event sleeps on while it's 0.
    pending: AtomicU32,
}

impl ModeQueue {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ModeState { events: VecDeque::new(), lost: false, switch: None, serial: 0 }),
            pending: AtomicU32::new(0),
        }
    }

    fn key(&self) -> Key {
        Key { space: 0, addr: &self.pending as *const AtomicU32 as u64 }
    }

    fn push(&self, ev: ModeEvent) {
        {
            let mut s = self.state.lock();
            if s.events.len() >= EVENTS_MAX {
                // The oldest goes: the newest says where the app is now.
                s.events.pop_front();
                s.lost = true;
            } else {
                self.pending.fetch_add(1, Ordering::Release);
            }
            s.events.push_back(ev);
        }
        futex::wake(self.key(), u32::MAX);
    }

    fn pop(&self) -> Option<ModeEvent> {
        let mut s = self.state.lock();
        let ev = s.events.pop_front()?;
        self.pending.fetch_sub(1, Ordering::Release);
        s.lost = false;
        Some(ev)
    }
}

/// Programs with a switch under way (for `poll`'s deadlines).
static IN_FLIGHT: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// MODE_SWITCH_MS, as last read.
static DEADLINE_MS: AtomicU64 = AtomicU64::new(DEADLINE_DEFAULT_MS);
static SEEN_GEN: AtomicU64 = AtomicU64::new(u64::MAX);

/// How long an app has to answer a switch.
pub fn deadline_ms() -> u64 {
    DEADLINE_MS.load(Ordering::Relaxed)
}

fn find(pid: u32) -> Option<Arc<Process>> {
    crate::sched::process::PROCESSOR.lock().find(pid)
}

/// What it's called in the popup and messages: its app name, else its file.
fn label(p: &Process) -> String {
    match p.subsystem.veil() {
        Some(v) => String::from(v.app.name_or_id()),
        None => p.name.clone(),
    }
}

/// Start moving `proc` to `target` (None: to follow the system). A program
/// without a native side changes at once; a native one is told and has
/// until the deadline. Returns what happened, for the terminal.
fn begin(proc: &Arc<Process>, target: Option<PolicyMode>) -> String {
    let pid = proc.pid;
    let from = policy::mode_of(pid);
    let to = target.unwrap_or_else(policy::system);
    let Some(v) = proc.subsystem.veil() else {
        if let Err(e) = policy::hold(pid, target) {
            return String::from(e);
        }
        // Performance Mode's elevation (security::sandbox) goes with it.
        if from == PolicyMode::Performance && to == PolicyMode::Security {
            crate::security::sandbox::POLICY_ENGINE.lock().on_security_mode(pid);
        } else if from == PolicyMode::Security && to == PolicyMode::Performance {
            crate::security::sandbox::POLICY_ENGINE.lock().on_performance_mode(pid);
        }
        crate::serial_println!("[MODE] pid {} ({}): {} Mode{}", pid, proc.name, policy::mode_name(to), if target.is_some() { ", held" } else { ", follows the system" });
        return alloc::format!("{} now runs in {} Mode{}.", proc.name, policy::mode_name(to), if target.is_some() { " (held)" } else { " (follows the system)" });
    };
    // One switch at a time: an earlier one still waiting ends now.
    if v.modes.state.lock().switch.is_some() {
        complete(proc, v, false);
    }
    let from = policy::mode_of(pid);
    if to == from {
        if let Err(e) = policy::hold(pid, target) {
            return String::from(e);
        }
        return alloc::format!("{} stays in {} Mode{}.", label(proc), policy::mode_name(to), if target.is_some() { " (held)" } else { " (follows the system)" });
    }
    // In its old mode until the switch is done.
    if let Err(e) = policy::hold(pid, Some(from)) {
        return String::from(e);
    }
    let wait = deadline_ms();
    let serial = {
        let mut s = v.modes.state.lock();
        s.serial += 1;
        let serial = s.serial;
        let t = now_ms();
        s.switch = Some(Switch { serial, from, to, target, started_ms: t, deadline_ms: t + wait });
        serial
    };
    let ev = ModeEvent {
        kind: mode_event::CHANGING,
        from: code(from),
        to: code(to),
        serial,
        deadline_ms: wait,
        ..ModeEvent::default()
    };
    v.modes.push(ev);
    super::ui::mode_event(pid, &ev);
    IN_FLIGHT.lock().push(pid);
    crate::serial_println!("[MODE] pid {} ({}): switching {} -> {}, {} ms to answer", pid, v.app.id, policy::mode_name(from), policy::mode_name(to), wait);
    if wait == 0 {
        complete(proc, v, false);
    }
    alloc::format!("{} is switching to {} Mode ({} ms to get ready).", label(proc), policy::mode_name(to), wait)
}

/// End `v`'s switch: its new profile in force, answered or not.
fn complete(proc: &Process, v: &VeilSubsystem, answered: bool) {
    let Some(sw) = v.modes.state.lock().switch.take() else { return };
    IN_FLIGHT.lock().retain(|&p| p != proc.pid);
    // Where it ends up: the mode it was told, unless it follows and the
    // system has gone elsewhere since.
    let now = sw.target.unwrap_or_else(policy::system);
    if policy::hold(proc.pid, sw.target).is_err() {
        // No room to note the hold (it had one a moment ago, so this
        // can't happen); it then follows the system.
        crate::serial_println!("[MODE] pid {}: hold not kept", proc.pid);
    }
    let performance = now == PolicyMode::Performance;
    v.app.set_profile(performance);
    let mut revoked = 0u64;
    if !performance && sw.from == PolicyMode::Performance {
        // What only Performance Mode allows doesn't survive it, whatever
        // the app did: writable code (a native app's own; a Windows
        // program's memory is Win32's), and data only in the cache.
        if !v.is_bridge() {
            let ranges = crate::mm::address_space::with(proc.cr3, || proc.vad.lock().revoke_writable_code());
            for &(a, b) in &ranges {
                crate::arch::smp::tlb_shootdown(proc.cr3, a, b);
                revoked += b - a;
            }
        }
        crate::fs::block::flush_all();
    }
    // Long slices and reserved CPUs follow the profile now in force; secret
    // memory is wiped on the way into Security Mode.
    super::grants::refresh(proc, v, !performance && sw.from == PolicyMode::Performance);
    let flags = if now == sw.from {
        mode_flags::CANCELLED
    } else if answered {
        mode_flags::ANSWERED
    } else {
        mode_flags::FORCED
    };
    let ev = ModeEvent {
        kind: mode_event::CHANGED,
        from: code(sw.from),
        to: code(now),
        flags,
        serial: sw.serial,
        abilities: v.app.abilities(),
        ..ModeEvent::default()
    };
    v.modes.push(ev);
    super::ui::mode_event(proc.pid, &ev);
    let took = now_ms().saturating_sub(sw.started_ms);
    let how = if flags == mode_flags::CANCELLED {
        String::from("switch called off")
    } else if answered {
        alloc::format!("answered in {} ms", took)
    } else {
        alloc::format!("no answer in {} ms, applied anyway", sw.deadline_ms - sw.started_ms)
    };
    let mut what = alloc::format!("{} to {}, {}", policy::mode_name(sw.from), policy::mode_name(now), how);
    if revoked != 0 {
        what.push_str(&alloc::format!(", write access taken from {} KiB of code", revoked / 1024));
    }
    crate::serial_println!("[MODE] pid {} ({}): {}; abilities: {}", proc.pid, v.app.id, what, super::ability_names(v.app.abilities()));
    super::log::mode(proc, &v.app, what);
}

// -----| the calls |-----

/// veil_mode_get(out).
pub fn get_info(sub: &VeilSubsystem, proc: &Process, out: u64) -> Result<Status, Status> {
    let size: u32 = get(out)?;
    if (size as usize) < core::mem::size_of::<ModeInfo>() {
        return Err(status::TOO_SMALL);
    }
    let mut info = ModeInfo {
        mode: code(if sub.app.performance() { PolicyMode::Performance } else { PolicyMode::Security }),
        system: code(policy::system()),
        abilities: sub.app.abilities(),
        ..ModeInfo::default()
    };
    let following = {
        let s = sub.modes.state.lock();
        match &s.switch {
            Some(sw) => {
                info.switching_to = code(sw.to);
                info.deadline_ms = sw.deadline_ms.saturating_sub(now_ms());
                sw.target.is_none()
            }
            None => policy::held(proc.pid).is_none() || waiting_to_follow(proc.pid),
        }
    };
    info.how = if following { mode_how::FOLLOWS } else { mode_how::HELD };
    put(out, info).map(|()| status::OK)
}

/// veil_mode_next_event(out, timeout_ms).
pub fn next_event(sub: &VeilSubsystem, out: u64, timeout_ms: u64) -> Result<Status, Status> {
    let size: u32 = get(out)?;
    if (size as usize) < core::mem::size_of::<ModeEvent>() {
        return Err(status::TOO_SMALL);
    }
    if !crate::mm::memory::user_ptr_writable(out, core::mem::size_of::<ModeEvent>()) {
        return Err(status::BAD_POINTER);
    }
    let until = super::deadline(timeout_ms);
    loop {
        if let Some(ev) = sub.modes.pop() {
            return put(out, ev).map(|()| status::OK);
        }
        if timeout_ms == 0 {
            return Err(status::TIMEOUT);
        }
        let q = &sub.modes;
        match futex::wait(q.key(), || Some(q.pending.load(Ordering::Acquire) == 0), until) {
            Ok(Waited::TimedOut) => return Err(status::TIMEOUT),
            Ok(Waited::Stopped) => {
                crate::exec::loader::kill_if_requested();
                return Err(status::TIMEOUT);
            }
            Ok(Waited::Woken) | Ok(Waited::Changed) | Err(()) => {}
        }
    }
}

/// veil_mode_ready().
pub fn ready(sub: &VeilSubsystem, proc: &Process) -> Result<Status, Status> {
    if sub.modes.state.lock().switch.is_none() {
        return Err(status::NOT_FOUND);
    }
    complete(proc, sub, true);
    Ok(status::OK)
}

// -----| the system's switch, and the popup |-----

/// A program in the popup.
#[derive(Clone)]
pub struct Row {
    pub pid: u32,
    pub name: String,
    /// The mode it is in (and stays in, if the user says so).
    pub from: PolicyMode,
    /// The user's choice so far: stay in `from`, or follow the system.
    pub stay: bool,
    /// The user had held it in its mode before the switch (else it was
    /// following, and is held only until the choice is made).
    pub was_held: bool,
    /// It takes part in the switch (a native app, or a bridged program).
    pub native: bool,
}

/// What the popup shows.
#[derive(Clone)]
pub struct Popup {
    /// The system's mode now.
    pub to: PolicyMode,
    pub rows: Vec<Row>,
}

static POPUP: Mutex<Option<Popup>> = Mutex::new(None);
/// Changes when the popup does (gui::mode_dialog repaints).
pub static GENERATION: AtomicU32 = AtomicU32::new(0);

fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn popup() -> Option<Popup> {
    POPUP.lock().clone()
}

/// Is `pid` in the popup only until the user chooses (it was following)?
fn waiting_to_follow(pid: u32) -> bool {
    POPUP.lock().as_ref().is_some_and(|p| p.rows.iter().any(|r| r.pid == pid && !r.was_held))
}

/// The system's mode changed from `old` to `new` (security::policy::set_mode,
/// after the flag). Every program that follows and has no native side is in
/// `new` already; the others wait for the user's choice in the popup.
pub fn system_switched(old: PolicyMode, new: PolicyMode) {
    let procs: Vec<Arc<Process>> = crate::sched::process::PROCESSOR.lock().all();
    let in_flight: Vec<u32> = IN_FLIGHT.lock().clone();
    let mut release = Vec::new();
    let mut hold_old = Vec::new();
    {
        let mut pop = POPUP.lock();
        let mut rows = pop.take().map(|p| p.rows).unwrap_or_default();
        // Rows from a switch not yet answered: one that is back in the
        // system's mode has nothing left to choose.
        rows.retain(|r| {
            if r.from != new {
                return true;
            }
            if !r.was_held {
                release.push(r.pid);
            }
            false
        });
        for p in procs.iter().filter(|p| p.pid != 0 && p.is_alive() && !p.subsystem.is_background()) {
            if rows.iter().any(|r| r.pid == p.pid) || in_flight.contains(&p.pid) {
                continue;
            }
            let native = p.subsystem.veil().is_some();
            match policy::held(p.pid) {
                None if native && old != new => {
                    hold_old.push(p.pid);
                    rows.push(Row { pid: p.pid, name: label(p), from: old, stay: false, was_held: false, native });
                }
                None => {}
                Some(m) if m != new => {
                    rows.push(Row { pid: p.pid, name: label(p), from: m, stay: true, was_held: true, native });
                }
                Some(_) => {}
            }
        }
        *pop = (!rows.is_empty()).then_some(Popup { to: new, rows });
    }
    for pid in hold_old {
        if policy::hold(pid, Some(old)).is_err() {
            // No room to hold it back: it follows now, without the choice.
            crate::serial_println!("[MODE] pid {}: couldn't hold it for the popup; it follows", pid);
            POPUP.lock().as_mut().map(|p| p.rows.retain(|r| r.pid != pid));
        }
    }
    for pid in release {
        let _ = policy::hold(pid, None);
    }
    if POPUP.lock().as_ref().is_some_and(|p| p.rows.is_empty()) {
        *POPUP.lock() = None;
    }
    changed();
}

/// The popup's switch for `pid`: stay or follow.
pub fn choose(pid: u32, stay: bool) -> bool {
    let mut pop = POPUP.lock();
    let Some(row) = pop.as_mut().and_then(|p| p.rows.iter_mut().find(|r| r.pid == pid)) else { return false };
    row.stay = stay;
    drop(pop);
    changed();
    true
}

/// The popup's Done (or it closing: what is chosen so far, follow by
/// default): each program stays held where it is, or follows through the
/// switch.
pub fn finish_popup() -> Vec<String> {
    let Some(pop) = POPUP.lock().take() else { return Vec::new() };
    changed();
    let mut out = Vec::new();
    for r in pop.rows {
        let Some(p) = find(r.pid).filter(|p| p.is_alive()) else { continue };
        // Keeping a program in Performance Mode the system just left takes
        // the right to enter Performance Mode (a hold the user made before
        // was checked then).
        let mut stay = r.stay;
        if stay && r.from == PolicyMode::Performance && !r.was_held {
            if let Err(e) = crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
                out.push(alloc::format!("{} can't stay in Performance Mode ({}); it follows the system.", r.name, e));
                stay = false;
            }
        }
        if stay {
            if policy::hold(r.pid, Some(r.from)).is_ok() {
                crate::serial_println!("[MODE] pid {} ({}): stays in {} Mode", r.pid, r.name, policy::mode_name(r.from));
                out.push(alloc::format!("{} stays in {} Mode.", r.name, policy::mode_name(r.from)));
                if let Some(v) = p.subsystem.veil() {
                    super::log::mode(&p, &v.app, alloc::format!("stays in {} (the system went to {})", policy::mode_name(r.from), policy::mode_name(pop.to)));
                }
            }
        } else {
            out.push(begin(&p, None));
        }
    }
    out
}

/// The user moves one program (MODE APP): `target` None lets it follow
/// the system again.
pub fn set_program(pid: u32, target: Option<PolicyMode>) -> Result<String, &'static str> {
    let p = find(pid).filter(|p| p.is_alive() && p.pid != 0).ok_or("no such program")?;
    if p.subsystem.veil().is_some_and(|v| v.is_cell()) {
        return Err("a cell is in its app's mode: move the app");
    }
    if p.subsystem.is_background() {
        return Err("a mesh kernel run follows the system");
    }
    // Its row in the popup, if any, is answered by this.
    let mut was_row = false;
    if let Some(pop) = POPUP.lock().as_mut() {
        let before = pop.rows.len();
        pop.rows.retain(|r| r.pid != pid);
        was_row = pop.rows.len() != before;
    }
    if was_row {
        if POPUP.lock().as_ref().is_some_and(|p| p.rows.is_empty()) {
            *POPUP.lock() = None;
        }
        changed();
    }
    Ok(begin(&p, target))
}

/// Every program's mode, for the terminal: (pid, name, mode, held,
/// switching).
pub fn programs() -> Vec<(u32, String, PolicyMode, bool, bool)> {
    let procs: Vec<Arc<Process>> = crate::sched::process::PROCESSOR.lock().all();
    let in_flight: Vec<u32> = IN_FLIGHT.lock().clone();
    procs
        .iter()
        .filter(|p| p.pid != 0 && p.is_alive() && !p.subsystem.is_background())
        .map(|p| {
            let held = policy::held(p.pid).is_some() && !waiting_to_follow(p.pid)
                && !p.subsystem.veil().is_some_and(|v| v.modes.state.lock().switch.as_ref().is_some_and(|s| s.target.is_none()));
            (p.pid, label(p), policy::mode_of(p.pid), held, in_flight.contains(&p.pid))
        })
        .collect()
}

/// From the main loop: MODE_SWITCH_MS when the VSH engine changed, and the
/// switches whose deadline passed.
pub fn poll(now: u64) {
    if let Some(eng) = crate::vsh::vscript::GLOBAL_ENGINE.try_lock() {
        if eng.generation != SEEN_GEN.load(Ordering::Relaxed) {
            SEEN_GEN.store(eng.generation, Ordering::Relaxed);
            let ms = match eng.variables.get("MODE_SWITCH_MS") {
                Some(crate::vsh::vscript::VValue::Integer(n)) => (*n).clamp(0, DEADLINE_MAX_MS as i64) as u64,
                _ => DEADLINE_DEFAULT_MS,
            };
            drop(eng);
            if DEADLINE_MS.swap(ms, Ordering::Relaxed) != ms {
                crate::serial_println!("[MODE] MODE_SWITCH_MS: {} ms to answer a switch", ms);
            }
        }
    }
    let due: Vec<u32> = {
        let Some(list) = IN_FLIGHT.try_lock() else { return };
        list.clone()
    };
    for pid in due {
        let Some(p) = find(pid) else {
            IN_FLIGHT.lock().retain(|&x| x != pid);
            continue;
        };
        let Some(v) = p.subsystem.veil() else { continue };
        let late = v.modes.state.lock().switch.as_ref().is_some_and(|s| now >= s.deadline_ms);
        if late {
            complete(&p, v, false);
        }
    }
}

/// Process `pid` was reaped (PROCESSOR is held: nothing here takes it).
pub fn process_gone(pid: u32) {
    let _ = policy::hold(pid, None);
    super::grants::process_gone(pid);
    crate::fs::block::forget_writer(pid);
    IN_FLIGHT.lock().retain(|&p| p != pid);
    let mut emptied = false;
    if let Some(p) = POPUP.lock().as_mut() {
        let before = p.rows.len();
        p.rows.retain(|r| r.pid != pid);
        emptied = p.rows.is_empty() && before != 0;
    }
    if emptied {
        *POPUP.lock() = None;
        changed();
    }
}
