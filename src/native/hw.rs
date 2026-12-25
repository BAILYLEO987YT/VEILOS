// -----| the hardware view and placement (CPU part) |-----
//
// NATIVE_ABI_DESIGN.md §9, step N8. A native app (or a Windows program
// through the bridge) can see the CPUs behind the logical one
// (veil_hw_list, ability hw.inspect) and say where it wants to run
// (veil_hw_place, or `placement` in its manifest, which applies before any
// of its code runs). The answer is a CPU set, the app's placement:
//
// - its threads not pinned to a CPU start on the least busy CPU of the set
//   (Process::placed_cpus, nt::process::start_thread; such threads
//   don't move once started, so a new placement applies to threads started after it);
// - the CPUs it may pin threads to, and so its crews, are the set
//   (thread.rs: veil_sys_topology's `allowed`, which veil.dll's crew runtime
//   builds its workers from; a crew already running keeps its workers until
//   veil_crew_shutdown);
// - pinning a thread outside the set is refused and logged.
//
// The user wins: APP_PLACEMENT in their VSH (user.vsh, or /config.vsh for
// everyone) names apps by id with an objective, a CPU list or both:
//
//   var APP_PLACEMENT = [
//       { app: "org.veilos.tests.crew_bench_c", cpus: "2-3" },
//       { app: "org.example.indexer", placement: "efficiency" },
//   ];
//
// Their CPUs are the only ones the app's own choice is made among, and their
// objective replaces the app's. The list is read from the script engine by
// the main loop (`poll_policy`) into a copy here, never from a system call
// or the loader: a script starting a program holds the engine's lock.
//
// Without a placement (the manifest says "default" and nobody chose) the
// app runs where any program does: unpinned threads on every CPU but 0,
// pins on what its crew abilities allow, as before N8.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use veil_abi::{
    ability, hw_class, hw_flags, place_flags, place_request, place_source, placement, power_class, spread, status, HwDevice,
    HwFilter, PlaceRequest, Placement, Status, PREFER_MAX,
};

use super::{get, put, App, VeilSubsystem};
use crate::arch::cpuinfo;
use crate::sched::process::Process;

// -----| the user's APP_PLACEMENT |-----

#[derive(Clone, Debug, PartialEq)]
struct Rule {
    /// The app's id, lower case.
    app: String,
    objective: Option<u32>,
    cpus: Option<u64>,
}

static RULES: Mutex<Vec<Rule>> = Mutex::new(Vec::new());
/// The engine's generation and APP_PLACEMENT's value when last read.
static SEEN_GEN: AtomicU64 = AtomicU64::new(u64::MAX);
static SEEN: Mutex<Option<crate::vsh::vscript::VValue>> = Mutex::new(None);

fn objective_named(name: &str) -> Option<u32> {
    let n = name.trim().to_ascii_lowercase();
    placement::NAMES.iter().find(|(_, s)| *s == n).map(|(p, _)| *p)
}

/// APP_PLACEMENT's rules; an entry that can't be read is skipped and said
/// on the serial log (once per change of the list).
fn parse(v: &crate::vsh::vscript::VValue) -> Vec<Rule> {
    use crate::vsh::vscript::VValue;
    let mut out = Vec::new();
    let VValue::Array(items) = v else {
        crate::serial_println!("[HW] APP_PLACEMENT is not a list of {{ app, placement, cpus }}: ignored");
        return out;
    };
    for (i, item) in items.iter().enumerate() {
        let VValue::Object(m) = item else {
            crate::serial_println!("[HW] APP_PLACEMENT entry {}: not an object, skipped", i);
            continue;
        };
        let Some(VValue::String(app)) = m.get("app") else {
            crate::serial_println!("[HW] APP_PLACEMENT entry {}: no app id, skipped", i);
            continue;
        };
        let objective = match m.get("placement") {
            None => None,
            Some(VValue::String(s)) => match objective_named(s) {
                Some(o) => Some(o),
                None => {
                    crate::serial_println!("[HW] APP_PLACEMENT {}: unknown placement \"{}\", entry skipped", app, s);
                    continue;
                }
            },
            Some(_) => {
                crate::serial_println!("[HW] APP_PLACEMENT {}: placement must be text, entry skipped", app);
                continue;
            }
        };
        let cpus = match m.get("cpus") {
            None => None,
            Some(VValue::String(s)) => match cpuinfo::parse_cpus(s) {
                Some(c) => Some(c),
                None => {
                    crate::serial_println!("[HW] APP_PLACEMENT {}: can't read cpus \"{}\" (e.g. \"2-3\" or \"1,3\"), entry skipped", app, s);
                    continue;
                }
            },
            Some(VValue::Integer(n)) if (0..veil_abi::MAX_CPUS as i64).contains(n) => Some(1u64 << n),
            Some(_) => {
                crate::serial_println!("[HW] APP_PLACEMENT {}: cpus must be text like \"2-3\", entry skipped", app);
                continue;
            }
        };
        if objective.is_none() && cpus.is_none() {
            crate::serial_println!("[HW] APP_PLACEMENT {}: neither placement nor cpus, entry skipped", app);
            continue;
        }
        out.push(Rule { app: app.to_ascii_lowercase(), objective, cpus });
    }
    out
}

/// From the main loop: read APP_PLACEMENT again if the engine changed (and
/// isn't busy).
pub fn poll_policy() {
    let Some(eng) = crate::vsh::vscript::GLOBAL_ENGINE.try_lock() else { return };
    if eng.generation == SEEN_GEN.load(Ordering::Relaxed) {
        return;
    }
    SEEN_GEN.store(eng.generation, Ordering::Relaxed);
    let value = eng.variables.get("APP_PLACEMENT").cloned();
    drop(eng);
    let mut seen = SEEN.lock();
    if *seen == value {
        return;
    }
    let rules = value.as_ref().map(parse).unwrap_or_default();
    crate::serial_println!("[HW] APP_PLACEMENT: {} rule(s)", rules.len());
    *seen = value;
    drop(seen);
    *RULES.lock() = rules;
}

/// The user's rule for `app_id`, if they have one.
fn rule_for(app_id: &str) -> Option<Rule> {
    let id = app_id.to_ascii_lowercase();
    RULES.lock().iter().find(|r| r.app == id).cloned()
}

/// The user's rules, for HW APPS.
pub fn rules_text() -> Vec<String> {
    RULES
        .lock()
        .iter()
        .map(|r| {
            let mut s = alloc::format!("{}:", r.app);
            if let Some(o) = r.objective {
                s.push_str(&alloc::format!(" {}", objective_name(o)));
            }
            if let Some(c) = r.cpus {
                s.push_str(&alloc::format!(" CPUs {}", cpuinfo::format_cpus(c)));
            }
            s
        })
        .collect()
}

// -----| choosing a set |-----

/// An app's placement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Placed {
    /// Bit n: CPU n; 0: none (anywhere, as any program).
    pub cpus: u64,
    pub objective: u32,
    /// veil_abi::place_source.
    pub source: u32,
    /// veil_abi::place_flags.
    pub flags: u32,
}

fn online() -> u64 {
    crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire)
}

/// Where any program's unpinned threads may go: every CPU but 0 (the
/// desktop's), or with crew.all_cpus every CPU; just CPU 0 if it is alone.
pub fn base_set(app: &App) -> u64 {
    let on = online();
    let s = if app.abilities() & ability::CREW_ALL_CPUS != 0 { on } else { on & !1 };
    if s == 0 { on } else { s }
}

pub fn objective_name(o: u32) -> &'static str {
    placement::NAMES.iter().find(|(p, _)| *p == o).map_or("?", |(_, n)| n)
}

/// `cand` narrowed by `f` (a CPU set filter).
fn filter(cand: u64, f: &HwFilter, cpus: &[Option<cpuinfo::Cpu>], kinds: (u64, u64)) -> u64 {
    let mut m = cand;
    if f.devices != 0 {
        m &= f.devices;
    }
    match f.power as u8 {
        power_class::PERFORMANCE => m &= kinds.0,
        power_class::EFFICIENCY => m &= kinds.1,
        _ => {}
    }
    if f.features != 0 {
        for c in cpus.iter().flatten() {
            if c.features & f.features != f.features {
                m &= !(1u64 << c.cpu);
            }
        }
    }
    m
}

/// A filter's fields are ones this kernel knows.
fn filter_ok(f: &HwFilter) -> bool {
    f.reserved == 0 && f.power <= power_class::EFFICIENCY as u32
}

/// The set `request` asks for, for `app`, chosen inside the user's rule
/// (which also replaces the objective). `source`: who asks (MANIFEST or
/// APP). Err(NOT_FOUND) if no CPU meets the requirements. CPUs reserved
/// for `pid` (perf.cores) count as free; those reserved for another program
/// are left out, unless that would leave nothing (threads then start where
/// they can: nt::process::start_thread).
pub fn choose(app: &App, pid: u32, request: &PlaceRequest, mut source: u32) -> Result<Placed, Status> {
    let cpus = cpuinfo::cpus();
    let kinds = cpuinfo::kinds();
    let mut cand = base_set(app);
    let mut objective = request.objective;
    if let Some(rule) = rule_for(&app.id) {
        source = place_source::USER;
        if let Some(c) = rule.cpus {
            let c = c & online();
            if c != 0 {
                cand = c;
            } else {
                crate::serial_println!("[HW] {}: the user's CPUs {} aren't running; using every CPU", app.id, cpuinfo::format_cpus(rule.cpus.unwrap_or(0)));
            }
        }
        if let Some(o) = rule.objective {
            objective = o;
        }
    }
    let mut flags = if cpuinfo::simulated() { place_flags::SIMULATED } else { 0 };
    let kind = match objective {
        placement::PERFORMANCE => Some(kinds.0),
        placement::EFFICIENCY => Some(kinds.1),
        _ => None,
    };
    if let Some(k) = kind {
        if cand & k != 0 {
            cand &= k;
        } else {
            flags |= place_flags::NO_SUCH_KIND;
        }
    }
    cand = filter(cand, &request.require, &cpus, kinds);
    if cand == 0 {
        return Err(status::NOT_FOUND);
    }
    let usable = cand & crate::arch::smp::usable_by(pid);
    if usable != 0 {
        cand = usable;
    }
    for f in &request.prefer[..(request.prefer_count as usize).min(PREFER_MAX)] {
        let n = filter(cand, f, &cpus, kinds);
        if n != 0 {
            cand = n;
        } else {
            flags |= place_flags::PREFERENCE_SKIPPED;
        }
    }
    if request.spread == spread::ONE {
        if let Some(c) = crate::arch::smp::least_loaded_in(cand) {
            cand = 1u64 << c;
        }
    }
    Ok(Placed { cpus: cand, objective, source, flags })
}

/// Where `app` starts: its manifest's placement inside the user's rule.
/// None for "default" with no rule: it runs where any program does.
pub fn initial(app: &App) -> Option<Placed> {
    let has_rule = rule_for(&app.id).is_some();
    if app.placement == placement::DEFAULT && !has_rule {
        return None;
    }
    let request = PlaceRequest { objective: app.placement, ..Default::default() };
    // No requirements, so it can't fail; were it to, the app runs anywhere.
    choose(app, 0, &request, place_source::MANIFEST).ok()
}

/// How the log and HW APPS describe a placement.
pub fn describe(p: &Placed) -> String {
    let by = match p.source {
        place_source::USER => "the user's APP_PLACEMENT",
        place_source::APP => "the app",
        place_source::MANIFEST => "its manifest",
        _ => "nobody",
    };
    let mut s = alloc::format!("CPUs {} ({}, by {})", cpuinfo::format_cpus(p.cpus), objective_name(p.objective), by);
    if p.flags & place_flags::NO_SUCH_KIND != 0 {
        s.push_str(", no such cores: all of them");
    }
    if p.flags & place_flags::PREFERENCE_SKIPPED != 0 {
        s.push_str(", a preference skipped");
    }
    if p.flags & place_flags::SIMULATED != 0 {
        s.push_str(", core kinds simulated (HW SIMULATE)");
    }
    if p.flags & place_flags::RESERVED != 0 {
        s.push_str(", reserved");
    }
    s
}

// -----| the calls |-----

/// The CPUs the app may pin threads to now: with the crew ability, its
/// placement; without a placement, every CPU but 0 (and 0 too with
/// crew.all_cpus). Never a CPU reserved for another program (`pid` is the
/// app's own).
pub fn pinnable(sub: &VeilSubsystem, pid: u32) -> u64 {
    let a = sub.app.abilities();
    if a & ability::CREW == 0 {
        return 0;
    }
    let usable = crate::arch::smp::usable_by(pid);
    let placed = sub.placement.lock().cpus;
    if placed != 0 {
        return placed & usable;
    }
    usable & if a & ability::CREW_ALL_CPUS != 0 { !0 } else { !1 }
}

/// Where new threads start: the placement, else `base_set`, less CPUs
/// reserved for other programs.
fn start_set(sub: &VeilSubsystem, pid: u32) -> u64 {
    let placed = sub.placement.lock().cpus;
    let set = if placed != 0 { placed & online() } else { base_set(&sub.app) };
    let usable = set & crate::arch::smp::usable_by(pid);
    if usable != 0 { usable } else { set }
}

/// Give back the app's reserved CPUs (perf.cores no longer in force): its
/// placement stays the same CPUs, no longer its alone. The mask given back.
pub fn unreserve(proc: &Process, sub: &VeilSubsystem) -> u64 {
    let freed = crate::arch::smp::release_reserved(proc.pid);
    if freed != 0 {
        sub.placement.lock().flags &= !place_flags::RESERVED;
        crate::serial_println!("[HW] pid {} ({}): reserved CPUs {} given back", proc.pid, sub.app.id, cpuinfo::format_cpus(freed));
    }
    freed
}

/// Nothing but the boot thread (an AP's park loop) and `pid`'s own threads
/// is on `cpu`: it can be reserved for `pid`.
fn only_its_own(cpu: usize, pid: u32) -> bool {
    crate::sched::kthread::threads_on(cpu).iter().all(|t| t.boot || t.pid == pid)
}

/// veil_hw_list(class, out, capacity, count).
pub fn list(sub: &VeilSubsystem, proc: &Process, class: u32, out: u64, capacity: u64, count: u64) -> Result<Status, Status> {
    match class {
        hw_class::CPU => {}
        hw_class::GPU => return Err(status::NOT_IMPLEMENTED),
        _ => return Err(status::INVALID_ARGUMENT),
    }
    if !crate::mm::memory::user_ptr_writable(count, 8) {
        return Err(status::BAD_POINTER);
    }
    sub.need(proc, ability::HW_INSPECT, "the CPU list")?;
    super::log::allowed(proc, &sub.app, ability::HW_INSPECT, "the CPU list");
    let stride = if capacity == 0 {
        0
    } else {
        let size: u32 = get(out)?;
        if (size as usize) < core::mem::size_of::<HwDevice>() {
            return Err(status::TOO_SMALL);
        }
        size as u64
    };
    let cpus = cpuinfo::cpus();
    let total = cpus.iter().flatten().count() as u64;
    let pin = pinnable(sub, proc.pid);
    let start = start_set(sub, proc.pid);
    let vendor = cpuinfo::vendor();
    let name = cpuinfo::brand();
    let (family, model, _) = cpuinfo::signature();
    let (base_mhz, max_mhz) = cpuinfo::mhz();
    for (i, c) in cpus.iter().flatten().take(capacity.min(total) as usize).enumerate() {
        let mut d = HwDevice::default();
        d.class = hw_class::CPU;
        d.index = c.cpu as u32;
        d.power = c.kind as u32;
        let bit = 1u64 << c.cpu;
        d.flags = if c.simulated { hw_flags::SIMULATED } else { 0 }
            | if c.cpu == 0 { hw_flags::BOOT } else { 0 }
            | if pin & bit != 0 { hw_flags::ALLOWED } else { 0 }
            | if start & bit != 0 { hw_flags::PLACED } else { 0 };
        d.features = c.features;
        d.base_mhz = base_mhz;
        d.max_mhz = max_mhz;
        d.family = family;
        d.model = model;
        d.native_model = c.native_model;
        d.apic_id = c.apic_id;
        d.package = c.package as u16;
        d.core = c.core as u16;
        d.thread = c.thread as u16;
        d.smt_siblings = c.smt_siblings;
        d.l2_siblings = c.l2_siblings;
        d.l3_siblings = c.l3_siblings;
        d.l2_kib = c.l2_kib;
        d.l3_kib = c.l3_kib;
        d.vendor[..12].copy_from_slice(&vendor);
        d.name = name;
        put(out + i as u64 * stride, d)?;
    }
    put(count, total)?;
    if total > capacity {
        return Err(status::TOO_SMALL);
    }
    Ok(status::OK)
}

fn granted(p: &Placed, set: u64) -> Placement {
    Placement { class: hw_class::CPU, devices: set, objective: p.objective, source: p.source, flags: p.flags, ..Default::default() }
}

/// veil_hw_place(request, granted).
pub fn place(sub: &VeilSubsystem, proc: &Process, request: u64, out: u64) -> Result<Status, Status> {
    let size: u32 = get(request)?;
    if (size as usize) < core::mem::size_of::<PlaceRequest>() {
        return Err(status::TOO_SMALL);
    }
    let req: PlaceRequest = get(request)?;
    let out_size: u32 = get(out)?;
    if (out_size as usize) < core::mem::size_of::<Placement>() {
        return Err(status::TOO_SMALL);
    }
    match req.class {
        hw_class::CPU => {}
        hw_class::GPU => return Err(status::NOT_IMPLEMENTED),
        _ => return Err(status::INVALID_ARGUMENT),
    }
    let valid = placement::NAMES.iter().any(|(p, _)| *p == req.objective)
        && matches!(req.spread, spread::ALL | spread::ONE)
        && req.flags & !place_request::RESERVE == 0
        && req.prefer_count as usize <= PREFER_MAX
        && filter_ok(&req.require)
        && req.prefer[..req.prefer_count as usize].iter().all(filter_ok);
    if !valid {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, core::mem::size_of::<Placement>()) {
        return Err(status::BAD_POINTER);
    }
    let reserve = req.flags & place_request::RESERVE != 0;
    if reserve {
        sub.need(proc, ability::PERF_CORES, "reserved CPUs")?;
    }
    let mut p = match choose(&sub.app, proc.pid, &req, place_source::APP) {
        Ok(p) => p,
        Err(e) => {
            crate::serial_println!("[HW] pid {} ({}): no CPU meets its placement's requirements", proc.pid, sub.app.id);
            return Err(e);
        }
    };
    if reserve {
        // The CPUs of the set nothing else runs on become its own (those it
        // had and doesn't keep go back). The user's APP_PLACEMENT already
        // narrowed the set.
        let pid = proc.pid;
        let got = crate::arch::smp::reserve_set(pid, p.cpus, req.spread == spread::ONE, |c| only_its_own(c, pid));
        if got == 0 {
            crate::serial_println!(
                "[HW] pid {} ({}): none of CPUs {} can be reserved (other threads run there, or it would leave no CPU to the rest)",
                pid, sub.app.id, cpuinfo::format_cpus(p.cpus)
            );
            return Err(status::BUSY);
        }
        p.cpus = got;
        p.flags |= place_flags::RESERVED;
        // Device interrupts go elsewhere (the I/O APIC's and the USB
        // controller's already go to CPU 0, which is never reserved).
        crate::nt::ntos::pnp::steer_interrupts_off(got);
    } else {
        // A placement without reserving replaces one that reserved.
        unreserve(proc, sub);
    }
    *sub.placement.lock() = p;
    proc.placed_cpus.store(p.cpus, Ordering::Release);
    crate::serial_println!("[HW] pid {} ({}) placed on {}", proc.pid, sub.app.id, describe(&p));
    super::log::placed(proc, &sub.app, describe(&p));
    put(out, granted(&p, p.cpus))?;
    Ok(status::OK)
}

/// veil_hw_placement(class, out).
pub fn current(sub: &VeilSubsystem, pid: u32, class: u32, out: u64) -> Result<Status, Status> {
    match class {
        hw_class::CPU => {}
        hw_class::GPU => return Err(status::NOT_IMPLEMENTED),
        _ => return Err(status::INVALID_ARGUMENT),
    }
    let size: u32 = get(out)?;
    if (size as usize) < core::mem::size_of::<Placement>() {
        return Err(status::TOO_SMALL);
    }
    let p = *sub.placement.lock();
    put(out, granted(&p, start_set(sub, pid)))?;
    Ok(status::OK)
}
