// -----| Mesh kernels: work an app sends to paired nodes |-----
//
// NATIVE_ABI_DESIGN.md §5. A mesh kernel is an export of a native app's own
// exe (the "module"), `int32_t kernel(const uint8_t *input, uint64_t len,
// VeilMeshSink *sink)`. An app with the `mesh` ability hands one piece of
// work to the kernel here (veil_mesh_submit, native/mesh.rs); this file
// sends it to a paired node, which runs it in a process of its own with no
// abilities at all, and brings the output back. Anything that goes wrong
// out there (the node vanishes, refuses, is busy, can't load the module, the
// kernel fails or overruns) ends the job as FAILED with the reason, and
// veil.dll runs that piece here instead (veil_crew_for_each_mesh): a job
// split across nodes gives the same result as one run here.
//
// One connection per job, to port 7708 (KERNEL_PORT), over an
// authenticated, encrypted mesh link (mesh_link.rs): only nodes paired both
// ways talk. Frames (VLDS, distributed::encode_message):
//
//   client -> node   KernelSubmit      a TaskCapsule of kind 1 (task_capsule.rs):
//                                      the module's SHA-256 and length, the
//                                      export, the input, the timeout
//   node -> client   KernelNeedModule  (empty) it hasn't got that module
//   client -> node   KernelModule      the exe's bytes
//   node -> client   KernelWorking     [slots u32][running u32][gain u32], when the
//                                      kernel starts and every second after
//   node -> client   KernelResult      a TaskResult: the output, or the
//                                      failure (veil_abi::mesh_fail, code)
//   node -> client   KernelBusy        [slots u32][running u32][gain u32]: no room now
//
// The node keeps modules in /var/cache/mesh/<sha-256>.exe (the system's;
// security::access), checks the hash again each time it starts one, under
// an image hold so the file can't change between the check and the load,
// and fetches it again when it doesn't match.
//
// The client side is driven a step at a time from distributed::tick (no
// thread waits on a socket); an app's thread sleeps in veil_mesh_wait on
// the job's futex key. A node that sends nothing for IDLE_TIMEOUT_MS (it
// sends KernelWorking every second while it works) has gone: the job ends
// with NETWORK. Past its timeout (and some slack for the transfer) a job
// ends with TIMED_OUT, and closing the connection tells the node to stop.
//
// Locks: FLIGHTS, then NETWORK, then LOADS; SERVER, then NETWORK. NODE_MESH
// is never taken while NETWORK is held (distributed.rs takes them the other
// way round).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};
use spin::Mutex;
use veil_abi::{mesh, mesh_fail};

use crate::net::distributed::{decode_message, encode_message, MessageType, NodeId, CAP_EXEC, NODE_MESH};
use crate::net::mesh_link::{Link, LinkError, IDLE_TIMEOUT_MS};
use crate::net::mesh_trust::Paired;
use crate::net::network::{NetworkStack, NETWORK};
use crate::net::task_capsule::{KernelSpec, TaskCapsule, TaskResult};
use crate::sched::futex::{self, Waited};
use crate::sched::process::Process;

pub const KERNEL_PORT: u16 = 7708;

/// Where a node keeps the modules it has been sent.
pub const CACHE_DIR: &str = crate::security::access::MESH_CACHE;
/// The most modules kept, and their most bytes in all; past either the
/// oldest ones not running go.
const CACHE_FILES: usize = 32;
const CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// What a job may take beyond its timeout: connecting, sending the input
/// and the module, starting the process.
const SLACK_MS: u64 = 10_000;
/// How often a node says it's still working on a kernel.
const HEARTBEAT_MS: u64 = 1_000;
/// A server connection that isn't moving on (no request, a module that
/// stopped coming, a result that won't drain) is dropped after this long.
const SERVER_STUCK_MS: u64 = 15_000;
/// What this node sends (heartbeats while a kernel runs) going
/// unacknowledged for this long means the job's sender is gone.
const SENDER_GONE_MS: u64 = 10_000;
/// A node that refused work isn't sent more for this long.
const REFUSED_PAUSE_MS: u64 = 30_000;
/// A node whose connection failed (it went quiet, or away) isn't sent more
/// for this long: without this, every new job would wait IDLE_TIMEOUT_MS on
/// it until its announcements time out (distributed::NODE_TIMEOUT).
const NETWORK_PAUSE_MS: u64 = 15_000;
/// A node that said it was busy isn't sent more for this long.
const BUSY_PAUSE_MS: u64 = 1_000;
/// A node's kernel slots until it says how many it has.
const SLOTS_DEFAULT: u32 = 2;
/// The most jobs in flight from this node, and connections served here.
const FLIGHTS_MAX: usize = 64;
const CONNS_MAX: usize = 16;
/// Sockets kept listening on KERNEL_PORT, so jobs from several nodes can
/// arrive at once.
const LISTEN_POOL: usize = 6;
/// Connections to one node being made at once: fewer than it listens for,
/// as one more would be refused and the node taken for gone.
const CONNECTING_MAX: usize = 4;
/// The exit code a kernel process gets when it's stopped (timed out, or
/// the job's sender went away).
const KILLED: i32 = 0xC000_0102u32 as i32;

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| alloc::format!("{:02x}", b)).collect()
}

// =====================================================================
// -----| the module |-----
// =====================================================================

/// An app's exe as kernels of it are sent: its bytes and their SHA-256.
pub struct Module {
    pub hash: [u8; 32],
    pub bytes: Vec<u8>,
}

impl Module {
    /// The exe at `path`, read through the file the running app was loaded
    /// from (the same bytes it runs).
    pub fn read(path: &str) -> Result<Arc<Module>, &'static str> {
        let file = crate::nt::file::open_mapped(path).map_err(|_| "its exe can't be opened")?;
        let len = file.len();
        if len as usize > mesh::MODULE_MAX {
            return Err("its exe is bigger than a mesh kernel's module may be");
        }
        let bytes = read_all(&file, len).ok_or("its exe can't be read")?;
        Ok(Arc::new(Module { hash: sha256(&bytes), bytes }))
    }
}

/// All `len` bytes of `file`, or None if they can't be read.
fn read_all(file: &crate::nt::file::SharedFile, len: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len as usize).ok()?;
    bytes.resize(len as usize, 0);
    let mut at = 0usize;
    while at < bytes.len() {
        match file.read_at(at as u64, &mut bytes[at..]) {
            Ok(0) | Err(_) => return None,
            Ok(n) => at += n,
        }
    }
    Some(bytes)
}

// =====================================================================
// -----| jobs (the app's side) |-----
// =====================================================================

/// How a job ended, as veil_mesh_wait reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ended {
    /// It gave this many bytes of output.
    Done(u64),
    Failed { reason: u32, code: i32 },
}

enum Slot {
    Running,
    Done(Vec<u8>),
    /// The output went to the app (veil_mesh_read).
    Taken,
    Failed { reason: u32, code: i32 },
}

/// One piece of work sent to a node. The app holds it by a handle; the
/// driver (FLIGHTS) holds it until it ends.
pub struct Job {
    pub id: u64,
    node: NodeId,
    ended: AtomicBool,
    cancelled: AtomicBool,
    slot: Mutex<Slot>,
}

impl Job {
    fn key(&self) -> futex::Key {
        futex::Key { space: 0, addr: &self.ended as *const AtomicBool as u64 }
    }

    /// The node it was sent to (its id).
    pub fn node(&self) -> [u8; 8] {
        self.node.0
    }

    /// Sleep until it has ended or TICKS reach `until`. True if it has.
    pub fn wait_ended(&self, until: Option<u64>) -> bool {
        loop {
            if self.ended.load(Ordering::Acquire) {
                return true;
            }
            if until.is_some_and(|u| now() >= u) {
                return false;
            }
            match futex::wait(self.key(), || Some(!self.ended.load(Ordering::Acquire)), until) {
                Ok(Waited::Woken) | Ok(Waited::Changed) => {}
                Ok(Waited::TimedOut) => return self.ended.load(Ordering::Acquire),
                Ok(Waited::Stopped) | Err(()) => {
                    // The app is ending: that ends this call.
                    crate::exec::loader::kill_if_requested();
                    return self.ended.load(Ordering::Acquire);
                }
            }
        }
    }

    /// How it ended; None while it runs, and once its output was taken.
    pub fn summary(&self) -> Option<Ended> {
        match &*self.slot.lock() {
            Slot::Done(v) => Some(Ended::Done(v.len() as u64)),
            Slot::Failed { reason, code } => Some(Ended::Failed { reason: *reason, code: *code }),
            Slot::Running | Slot::Taken => None,
        }
    }

    /// Its output (once), if it gave one.
    pub fn take_output(&self) -> Option<Vec<u8>> {
        let mut s = self.slot.lock();
        match core::mem::replace(&mut *s, Slot::Taken) {
            Slot::Done(v) => Some(v),
            other => {
                *s = other;
                None
            }
        }
    }

    /// The output `take_output` gave, back (it couldn't be copied out).
    pub fn put_back(&self, output: Vec<u8>) {
        let mut s = self.slot.lock();
        if matches!(*s, Slot::Taken) {
            *s = Slot::Done(output);
        }
    }

    /// The app doesn't want it any more: the driver drops its connection,
    /// which stops the kernel on the node.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn finish(&self, slot: Slot) {
        *self.slot.lock() = slot;
        self.ended.store(true, Ordering::Release);
        futex::wake(self.key(), u32::MAX);
    }
}

// -----| which node: the load table |-----

/// What this node knows of another's room for kernels.
struct Load {
    node: NodeId,
    /// How many kernels it runs at once (its KernelWorking/Busy say).
    slots: u32,
    /// This node's jobs on it now.
    in_flight: u32,
    /// Not sent more before TICKS reach this (busy, or refused).
    pause_until: u64,
    /// Modules it couldn't run (their hashes), and until when they aren't
    /// sent there again.
    bad: Vec<([u8; 32], u64)>,
    /// The gain (per cent) its owner wants before it's given work.
    min_gain: u32,
    took: Vec<Took>,
}

static LOADS: Mutex<Vec<Load>> = Mutex::new(Vec::new());
const BAD_MAX: usize = 16;
/// How long a module a node couldn't run isn't sent there again (the cause
/// may pass: a full disk, an older veil.dll updated).
const BAD_PAUSE_MS: u64 = 300_000;

fn load_of(loads: &mut Vec<Load>, node: NodeId) -> &mut Load {
    match loads.iter().position(|l| l.node == node) {
        Some(i) => &mut loads[i],
        None => {
            loads.push(Load { node, slots: SLOTS_DEFAULT, in_flight: 0, pause_until: 0, bad: Vec::new(), min_gain: 0, took: Vec::new() });
            loads.last_mut().unwrap()
        }
    }
}

/// The gain a paired node's announcement says it wants (its MESH GAIN).
pub fn wants_gain(node: NodeId, percent: u32) {
    load_of(&mut LOADS.lock(), node).min_gain = percent.min(crate::net::mesh_config::GAIN_MAX);
}

/// What a connection learnt about its node, applied once the network lock
/// is let go.
enum Note {
    /// Its slots, and the gain it wants.
    Slots(NodeId, u32, u32),
    Took(NodeId, Kind, u64, u64),
    Pause(NodeId, u64),
    BadModule(NodeId, [u8; 32], u64),
    Ended(NodeId),
}

fn apply(notes: Vec<Note>) {
    if notes.is_empty() {
        return;
    }
    let mut loads = LOADS.lock();
    for n in notes {
        match n {
            Note::Slots(node, s, gain) => {
                let l = load_of(&mut loads, node);
                l.slots = s.clamp(1, 64);
                l.min_gain = gain.min(crate::net::mesh_config::GAIN_MAX);
            }
            Note::Took(node, kind, ms, t) => {
                let l = load_of(&mut loads, node);
                // (It's still counted: Ended comes after.)
                let beside = l.in_flight.max(1);
                let mut new = Took { kind, ms, beside, at: t, said: None };
                if let Some(i) = l.took.iter().position(|k| k.kind.like(&new.kind)) {
                    let old = l.took.remove(i);
                    if t.saturating_sub(old.at) < TOOK_OLD_MS {
                        new.said = old.said;
                        // Pieces share the node's cores and the network, so
                        // one with fewer beside it says less.
                        if old.beside > beside {
                            new = old;
                        } else if old.beside == beside {
                            new.ms = (old.ms + ms) / 2;
                        }
                    }
                }
                if l.took.len() >= TOOK_MAX {
                    l.took.remove(0);
                }
                l.took.push(new);
            }
            Note::Pause(node, until) => {
                let l = load_of(&mut loads, node);
                l.pause_until = l.pause_until.max(until);
            }
            Note::BadModule(node, hash, until) => {
                let l = load_of(&mut loads, node);
                l.bad.retain(|(h, _)| *h != hash);
                if l.bad.len() >= BAD_MAX {
                    l.bad.remove(0);
                }
                l.bad.push((hash, until));
            }
            Note::Ended(node) => {
                let l = load_of(&mut loads, node);
                l.in_flight = l.in_flight.saturating_sub(1);
            }
        }
    }
}

// -----| the offload policy |-----

/// Apps that asked and weren't allowed: id, name, and the exe's hash.
static ASKED: Mutex<Vec<(String, String, [u8; 32])>> = Mutex::new(Vec::new());
const ASKED_MAX: usize = 32;

/// The policy in force: MESH SHARE's, or else MESH_OFFLOAD_POLICY.
/// "disabled" in config.vsh always holds.
pub fn policy() -> crate::sched::scheduler::OffloadPolicy {
    use crate::sched::scheduler::{OffloadBroker, OffloadPolicy};
    match OffloadBroker::read_policy() {
        OffloadPolicy::Disabled => OffloadPolicy::Disabled,
        other => crate::net::mesh_config::share().unwrap_or(other),
    }
}

/// May `app_id`'s work leave this machine? Under "ask", the first refusal
/// for an app shows a notification saying how to allow it.
fn permitted(app_id: &str, app_name: &str, exe: &[u8; 32], installed: impl FnOnce() -> bool) -> bool {
    use crate::net::mesh_config::Verdict;
    use crate::sched::scheduler::OffloadPolicy;
    match policy() {
        OffloadPolicy::Disabled => false,
        OffloadPolicy::Always => true,
        OffloadPolicy::Ask => {
            let verdict = crate::net::mesh_config::app_allowed(app_id, exe, installed);
            if verdict == Verdict::Allowed {
                return true;
            }
            let first = {
                let mut asked = ASKED.lock();
                if asked.iter().any(|(id, _, h)| id.eq_ignore_ascii_case(app_id) && h == exe) {
                    false
                } else {
                    asked.retain(|(id, _, _)| !id.eq_ignore_ascii_case(app_id));
                    if asked.len() >= ASKED_MAX {
                        asked.remove(0);
                    }
                    asked.push((String::from(app_id), String::from(app_name), *exe));
                    true
                }
            };
            if first {
                let why = if verdict == Verdict::Changed { " (its program changed since you allowed it)" } else { "" };
                crate::gui::desktop::notify(
                    crate::gui::desktop::NotifCategory::Info,
                    "Mesh",
                    &alloc::format!("{} wants to send work to paired nodes{}. To let it: MESH ALLOW {}", app_name, why, app_id),
                );
            }
            false
        }
    }
}

/// MESH ALLOW: let `app_id` send work to paired nodes, from now on or
/// (`once`) until the next boot.
pub fn allow(app_id: &str, once: bool) -> Result<(), &'static str> {
    let exe = {
        let mut asked = ASKED.lock();
        let exe = asked.iter().find(|(id, _, _)| id.eq_ignore_ascii_case(app_id)).map(|a| a.2);
        asked.retain(|(id, _, _)| !id.eq_ignore_ascii_case(app_id));
        exe
    };
    crate::net::mesh_config::allow_app(app_id, exe, once)
}

/// MESH DENY: take that back.
pub fn deny(app_id: &str) -> bool {
    crate::net::mesh_config::deny_app(app_id)
}

// -----| is sharing worth it |-----

/// A kind of piece, for how long it takes on a node: the kernel, the size
/// of its input (a power of two) and its time here, as one kernel may do
/// work of every size.
#[derive(Clone)]
struct Kind {
    module: [u8; 32],
    export: String,
    input: u32,
    here_ns: u64,
}

impl Kind {
    /// The same, give or take: a piece's time here varies by up to half.
    fn like(&self, o: &Kind) -> bool {
        self.module == o.module && self.export == o.export && self.input == o.input
            && self.here_ns.max(o.here_ns) <= self.here_ns.min(o.here_ns).saturating_mul(3) / 2
    }
}

/// How long a piece of `kind` took there and back (ms), and when that was.
struct Took {
    kind: Kind,
    ms: u64,
    /// How many of this PC's pieces were there, itself included.
    beside: u32,
    at: u64,
    /// What the log was last told: worth it or not.
    said: Option<bool>,
}

const TOOK_MAX: usize = 32;
/// How long that is gone by; then one piece finds out again.
const TOOK_OLD_MS: u64 = 600_000;

/// How much faster (per cent) a job of `pieces` gets with a node that does
/// `slots` of them in `there` ns, while this PC does one in `here` ns.
/// 0 pieces: a job without end.
fn gain_of(here: u64, there: u64, slots: u64, pieces: u64) -> u64 {
    let (here, there) = (here.max(1), there.max(1));
    if pieces == 0 {
        return slots.saturating_mul(here).saturating_mul(100) / there;
    }
    // The node's work comes back a round of `slots` at a time. Only rounds
    // that are back before this PC is done with the rest count.
    let alone = pieces.saturating_mul(here);
    let rounds = alone / there.saturating_add(slots.saturating_mul(here));
    let rest = pieces.saturating_sub(rounds.saturating_mul(slots)).saturating_mul(here);
    let best = rounds.saturating_mul(there).max(rest).max(1);
    (alone.saturating_mul(100) / best).saturating_sub(100)
}

impl Load {
    /// May a piece of `kind`, one of `pieces` in its job, go to
    /// this node? Only if the node would make the job faster by what this
    /// PC's MESH GAIN asks, and by what the node's own does. Not known yet:
    /// one piece goes, to find out. If that looks good, as many go as the
    /// node has room for, and how long those take settles it.
    fn worth(&mut self, kind: &Kind, pieces: u64, t: u64) -> bool {
        let need = crate::net::mesh_config::gain().max(self.min_gain) as u64;
        if need == 0 {
            return true;
        }
        let here_ns = kind.here_ns;
        if here_ns == 0 {
            return false;
        }
        match self.took.iter_mut().find(|k| k.kind.like(kind) && t.saturating_sub(k.at) < TOOK_OLD_MS) {
            Some(k) => {
                let gain = gain_of(here_ns, k.ms.max(1).saturating_mul(1_000_000), self.slots as u64, pieces);
                let ok = gain >= need;
                if k.said != Some(ok) {
                    k.said = Some(ok);
                    crate::serial_println!("[MESHK] {} on {}: {}% to gain, {}% asked for: {} ({} ms there with {} of {} at once, {} ms here, {} pieces)",
                        kind.export, self.node.to_hex(), gain, need, if ok { "shared" } else { "kept here" }, k.ms, k.beside, self.slots, here_ns / 1_000_000, pieces);
                }
                ok
            }
            None => self.in_flight == 0,
        }
    }
}

// -----| submitting |-----

/// A job on its way: its connection and where it's got to.
struct Flight {
    job: Arc<Job>,
    ip: Ipv4Address,
    dh: [u8; 32],
    /// The KernelSubmit frame, until it's sent.
    submit: Vec<u8>,
    module: Arc<Module>,
    link: Option<Link>,
    sent: bool,
    module_sent: bool,
    /// When the node last said anything.
    heard: u64,
    deadline: u64,
    started: u64,
    kind: Kind,
}

static FLIGHTS: Mutex<Vec<Flight>> = Mutex::new(Vec::new());

/// Work is coming (veil_mesh_prepare): wake the nodes asleep, and wait until
/// TICKS reach `until` for them. How many nodes can take work now, and how
/// many are still waking; None: the user doesn't let the app send any.
pub fn prepare(app_id: &str, app_name: &str, exe: &[u8; 32], until: Option<u64>, installed: impl FnOnce() -> bool) -> Option<(usize, usize)> {
    /// How often to look.
    const LOOK_MS: u64 = 50;
    static LOOK: AtomicBool = AtomicBool::new(false);
    if !crate::net::network::is_ready() || !permitted(app_id, app_name, exe, installed) {
        return None;
    }
    crate::net::mesh_sleep::work_coming();
    loop {
        let t = now();
        // Both under the mesh's lock: a node that is heard leaves the one
        // and joins the other.
        let (up, waking) = {
            let m = NODE_MESH.lock();
            let up = m.peers.values().filter(|n| n.paired && n.is_alive(t) && n.capabilities & CAP_EXEC != 0 && n.identity.is_some()).count();
            (up, crate::net::mesh_sleep::waking())
        };
        if waking == 0 || until.is_some_and(|u| t >= u) {
            return Some((up, waking));
        }
        let look = until.map_or(t + LOOK_MS, |u| u.min(t + LOOK_MS));
        let key = futex::Key { space: 0, addr: &LOOK as *const AtomicBool as u64 };
        if !matches!(futex::wait(key, || Some(true), Some(look)), Ok(Waited::TimedOut | Waited::Woken | Waited::Changed)) {
            // The app is ending: that ends this call.
            crate::exec::loader::kill_if_requested();
            return Some((up, waking));
        }
    }
}

/// Send `export` of `module` on `input` to a paired node that has room.
/// None: it stays here (the policy says so, or no node has room); the
/// caller says RUN_LOCALLY. Else the job and the node's name. `here`: how
/// long this PC takes a piece with every CPU at it (0: not known).
/// `installed`: is the program an installed package's?
pub fn submit(
    app_id: &str,
    app_name: &str,
    module: Arc<Module>,
    export: String,
    input: Vec<u8>,
    timeout_ms: u64,
    (here_ns, pieces): (u64, u64),
    installed: impl FnOnce() -> bool,
) -> Option<(Arc<Job>, String)> {
    if !crate::net::network::is_ready() || !permitted(app_id, app_name, &module.hash, installed) {
        return None;
    }
    let t = now();
    // Paired nodes that are up and take work, and have a key to connect to.
    let nodes: Vec<(NodeId, Ipv4Address, [u8; 32], String)> = {
        let m = NODE_MESH.lock();
        m.peers
            .values()
            .filter(|n| n.paired && n.is_alive(t) && n.capabilities & CAP_EXEC != 0)
            .filter_map(|n| n.identity.map(|id| (n.id, n.ip, id.dh, n.hostname.clone())))
            .collect()
    };
    let kind = Kind {
        module: module.hash,
        export: export.clone(),
        input: input.len().checked_ilog2().unwrap_or(0),
        here_ns,
    };
    // One that's asleep joins in once it's up.
    crate::net::mesh_sleep::work_wanted(here_ns.saturating_mul(pieces) / 1_000_000, |id| {
        load_of(&mut LOADS.lock(), id).worth(&kind, pieces, t)
    });
    if nodes.is_empty() {
        return None;
    }
    // The one with the most room (in proportion), reserved.
    let (node, ip, dh, name) = {
        let mut loads = LOADS.lock();
        let mut best: Option<(usize, u32, u32)> = None;
        for (i, n) in nodes.iter().enumerate() {
            let l = load_of(&mut loads, n.0);
            if l.in_flight >= l.slots || l.pause_until > t || l.bad.iter().any(|(h, until)| *h == module.hash && *until > t) || !l.worth(&kind, pieces, t) {
                continue;
            }
            let (used, slots) = (l.in_flight, l.slots);
            // used/slots smallest: compare used_a * slots_b < used_b * slots_a.
            if best.is_none_or(|(_, bu, bs)| (used as u64) * (bs as u64) < (bu as u64) * (slots as u64)) {
                best = Some((i, used, slots));
            }
        }
        let (i, _, _) = best?;
        load_of(&mut loads, nodes[i].0).in_flight += 1;
        nodes[i].clone()
    };

    let id = crate::net::task_capsule::alloc_job_id();
    let mut cap = TaskCapsule::new(id, 0, 0, 0, true, input, Vec::new(), timeout_ms, CAP_EXEC as u64);
    cap.kernel = Some(KernelSpec { module_hash: module.hash, module_len: module.bytes.len() as u32, export });
    let job = Arc::new(Job {
        id,
        node,
        ended: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
        slot: Mutex::new(Slot::Running),
    });
    let flight = Flight {
        job: job.clone(),
        ip,
        dh,
        submit: encode_message(MessageType::KernelSubmit, &cap.serialise()),
        module,
        link: None,
        sent: false,
        module_sent: false,
        heard: t,
        deadline: t.saturating_add(timeout_ms).saturating_add(SLACK_MS),
        started: t,
        kind,
    };
    let export = cap.kernel.as_ref().map(|k| k.export.clone()).unwrap_or_default();
    let queued = {
        let mut f = FLIGHTS.lock();
        if f.len() < FLIGHTS_MAX {
            f.push(flight);
            true
        } else {
            false
        }
    };
    if !queued {
        apply(alloc::vec![Note::Ended(node)]);
        return None;
    }
    crate::serial_println!("[MESHK] job {:#x}: {} of {} to {} ({})", id, export, app_id, name, ip);
    Some((job, name))
}

/// What a step of a job's connection came to.
enum Step {
    Going,
    Over(Slot),
}

fn failed(reason: u32, code: i32) -> Slot {
    Slot::Failed { reason, code }
}

fn link_failure(e: LinkError) -> Slot {
    match e {
        LinkError::Refused | LinkError::RefusedNoKey | LinkError::Unpaired(_) => failed(mesh_fail::REFUSED, 0),
        _ => failed(mesh_fail::NETWORK, 0),
    }
}

/// [slots u32][running u32][the gain wanted, per cent, u32]: the slots and
/// the gain (0 from an older node, which doesn't send it).
fn read_room(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 8 {
        return None;
    }
    Some((u32::from_le_bytes(p[0..4].try_into().ok()?), p.get(8..12).map_or(0, |g| u32::from_le_bytes(g.try_into().unwrap_or([0; 4])))))
}

fn room(slots: u32, running: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(12);
    v.extend_from_slice(&slots.to_le_bytes());
    v.extend_from_slice(&running.to_le_bytes());
    v.extend_from_slice(&crate::net::mesh_config::gain().to_le_bytes());
    v
}

/// A KernelResult as the job's end.
fn read_result(job_id: u64, payload: &[u8]) -> Slot {
    let Some(r) = TaskResult::deserialise(payload) else { return failed(mesh_fail::NETWORK, 0) };
    if r.job_id != job_id {
        return failed(mesh_fail::NETWORK, 0);
    }
    if r.success {
        if r.output_data.len() > mesh::OUTPUT_MAX {
            return failed(mesh_fail::NETWORK, 0);
        }
        return Slot::Done(r.output_data);
    }
    match r.failure {
        Some((reason, code)) if (mesh_fail::NETWORK..=mesh_fail::TOO_BIG).contains(&reason) => failed(reason, code),
        _ => failed(mesh_fail::NETWORK, 0),
    }
}

fn step(f: &mut Flight, stack: &mut NetworkStack, t: u64, notes: &mut Vec<Note>) -> Result<Step, LinkError> {
    let node = f.job.node;
    if f.link.is_none() {
        f.link = Some(Link::connect(stack, f.ip, KERNEL_PORT, f.dh)?);
        f.heard = t;
    }
    let l = f.link.as_mut().unwrap();
    l.drive(stack)?;
    if l.ready() && !f.sent {
        l.send(&f.submit)?;
        f.sent = true;
        f.submit = Vec::new();
        l.flush(stack);
    }
    while let Some(frame) = l.take_frame()? {
        f.heard = t;
        let (ty, payload) = decode_message(&frame).ok_or(LinkError::Protocol)?;
        match ty {
            MessageType::KernelNeedModule if f.sent && !f.module_sent => {
                l.send(&encode_message(MessageType::KernelModule, &f.module.bytes))?;
                f.module_sent = true;
                l.flush(stack);
            }
            MessageType::KernelWorking => {
                if let Some((slots, gain)) = read_room(payload) {
                    notes.push(Note::Slots(node, slots, gain));
                }
            }
            MessageType::KernelBusy => {
                if let Some((slots, gain)) = read_room(payload) {
                    notes.push(Note::Slots(node, slots, gain));
                }
                notes.push(Note::Pause(node, t + BUSY_PAUSE_MS));
                return Ok(Step::Over(failed(mesh_fail::BUSY, 0)));
            }
            MessageType::KernelResult => {
                let slot = read_result(f.job.id, payload);
                match slot {
                    Slot::Failed { reason: mesh_fail::REFUSED, .. } => notes.push(Note::Pause(node, t + REFUSED_PAUSE_MS)),
                    Slot::Failed { reason: mesh_fail::MODULE, .. } => notes.push(Note::BadModule(node, f.module.hash, t + BAD_PAUSE_MS)),
                    // (Not one that waited for the module to be sent.)
                    Slot::Done(_) if !f.module_sent => notes.push(Note::Took(node, f.kind.clone(), t.saturating_sub(f.started), t)),
                    _ => {}
                }
                return Ok(Step::Over(slot));
            }
            _ => return Err(LinkError::Protocol),
        }
    }
    if !stack.tcp_is_active(l.handle) {
        return Err(LinkError::Network);
    }
    if t.saturating_sub(f.heard.max(l.last_progress())) > IDLE_TIMEOUT_MS {
        return Err(LinkError::Timeout);
    }
    if t >= f.deadline {
        return Ok(Step::Over(failed(mesh_fail::TIMED_OUT, 0)));
    }
    Ok(Step::Going)
}

/// Move this node's jobs along (from distributed::tick). Never blocks.
fn drive_flights() {
    let Some(mut fl) = FLIGHTS.try_lock() else { return };
    if fl.is_empty() {
        return;
    }
    let mut notes = Vec::new();
    let mut ended: Vec<(Arc<Job>, Slot, u64)> = Vec::new();
    {
        let mut net = NETWORK.lock();
        let Some(stack) = net.as_mut() else { return };
        let t = now();
        let mut i = 0;
        while i < fl.len() {
            // Not begun, and enough of them to this node are being made.
            if fl[i].link.is_none() && !fl[i].job.cancelled.load(Ordering::Acquire) {
                let node = fl[i].job.node;
                if fl.iter().filter(|f| f.job.node == node && !f.sent && f.link.is_some()).count() >= CONNECTING_MAX {
                    i += 1;
                    continue;
                }
            }
            let outcome = if fl[i].job.cancelled.load(Ordering::Acquire) {
                // The app called it off: closing the connection stops the
                // kernel on the node. Nobody reads this end.
                crate::serial_println!("[MESHK] job {:#x}: called off", fl[i].job.id);
                Step::Over(failed(mesh_fail::NETWORK, 0))
            } else {
                match step(&mut fl[i], stack, t, &mut notes) {
                    Ok(s) => s,
                    Err(e) => {
                        crate::serial_println!("[MESHK] job {:#x}: connection to {} failed: {:?}", fl[i].job.id, fl[i].ip, e);
                        notes.push(Note::Pause(fl[i].job.node, t + NETWORK_PAUSE_MS));
                        Step::Over(link_failure(e))
                    }
                }
            };
            match outcome {
                Step::Going => i += 1,
                Step::Over(slot) => {
                    let f = fl.remove(i);
                    if let Some(l) = f.link {
                        stack.close_socket(l.handle);
                    }
                    notes.push(Note::Ended(f.job.node));
                    ended.push((f.job, slot, t.saturating_sub(f.started)));
                }
            }
        }
    }
    drop(fl);
    apply(notes);
    for (job, slot, ms) in ended {
        match &slot {
            _ if job.cancelled.load(Ordering::Acquire) => {}
            Slot::Done(v) => crate::serial_println!("[MESHK] job {:#x}: done on {}, {} bytes, {} ms", job.id, job.node.to_hex(), v.len(), ms),
            Slot::Failed { reason, code } => crate::serial_println!(
                "[MESHK] job {:#x}: failed on {}: {} (code {}), {} ms",
                job.id, job.node.to_hex(), fail_name(*reason), code, ms
            ),
            _ => {}
        }
        job.finish(slot);
    }
}

pub fn fail_name(reason: u32) -> &'static str {
    match reason {
        mesh_fail::NETWORK => "network",
        mesh_fail::TIMED_OUT => "timed out",
        mesh_fail::REFUSED => "refused",
        mesh_fail::BUSY => "busy",
        mesh_fail::KERNEL => "kernel failed",
        mesh_fail::MODULE => "module",
        mesh_fail::TOO_BIG => "output too big",
        _ => "?",
    }
}

// =====================================================================
// -----| the server (others' kernels, run here) |-----
// =====================================================================

/// A kernel running here for another node.
struct Running {
    proc: Arc<Process>,
    run: Arc<crate::native::mesh::KernelRun>,
    job_id: u64,
    deadline: u64,
    beat: u64,
    timed_out: bool,
    export: String,
}

enum Phase {
    /// Waiting for the KernelSubmit.
    Waiting,
    /// Being decided on (phase two of a tick).
    Deciding,
    /// Waiting for the module.
    Module(TaskCapsule),
    Running(Running),
    /// The last frame is going out.
    Over,
}

struct Conn {
    id: u64,
    handle: SocketHandle,
    link: Option<Link>,
    ip: Ipv4Address,
    since: u64,
    phase: Phase,
    /// Closing since then (once what's queued has gone).
    closing: Option<u64>,
}

struct Server {
    listening: Vec<SocketHandle>,
    conns: Vec<Conn>,
    next_id: u64,
    warned: bool,
    /// Kernels run here since boot, and how many of them failed.
    served: u64,
    failed: u64,
}

static SERVER: Mutex<Server> = Mutex::new(Server {
    listening: Vec::new(),
    conns: Vec::new(),
    next_id: 1,
    warned: false,
    served: 0,
    failed: 0,
});

/// Work for phase two of a tick, done with no lock held (file reads and
/// writes, hashing, starting a process).
enum Work {
    Submit { payload: Vec<u8>, from: String },
    Module { cap: TaskCapsule, bytes: Vec<u8>, from: String },
}

/// What phase two decided for a connection.
struct Reply {
    frame: Vec<u8>,
    phase: Phase,
}

fn peer_name(p: &Paired) -> String {
    alloc::format!("{} ({})", p.name, p.id.fingerprint())
}

impl Server {
    fn running(&self) -> u32 {
        self.conns.iter().filter(|c| matches!(&c.phase, Phase::Running(r) if !r.proc.ended.load(Ordering::Acquire))).count() as u32
    }

    fn drop_conn(&mut self, i: usize, stack: &mut NetworkStack, kills: &mut Vec<Arc<Process>>) {
        let c = self.conns.remove(i);
        if let Phase::Running(r) = c.phase {
            if !r.proc.ended.load(Ordering::Acquire) {
                kills.push(r.proc);
            }
        }
        stack.close_socket(c.handle);
    }

    /// Phase one: accept, move bytes, read requests, watch running kernels.
    fn poll(&mut self, stack: &mut NetworkStack, t: u64, slots: u32, work: &mut Vec<(u64, Work)>, kills: &mut Vec<Arc<Process>>) {
        // Listening sockets that took a connection become connections.
        let mut i = 0;
        while i < self.listening.len() {
            let h = self.listening[i];
            match stack.tcp_state(h) {
                State::Listen => i += 1,
                State::Closed => {
                    stack.close_socket(h);
                    self.listening.remove(i);
                }
                _ => {
                    self.listening.remove(i);
                    let ip = match stack.tcp_remote_endpoint(h) {
                        Some(IpEndpoint { addr: IpAddress::Ipv4(ip), .. }) => ip,
                        _ => Ipv4Address::UNSPECIFIED,
                    };
                    let id = self.next_id;
                    self.next_id += 1;
                    self.conns.push(Conn { id, handle: h, link: None, ip, since: t, phase: Phase::Waiting, closing: None });
                }
            }
        }
        while self.listening.len() < LISTEN_POOL && self.listening.len() + self.conns.len() < CONNS_MAX {
            let Ok(h) = stack.open_tcp(0) else { break };
            if let Err(e) = stack.tcp_listen(h, KERNEL_PORT) {
                if !self.warned {
                    crate::serial_println!("[MESHK] can't listen on port {}: {:?}", KERNEL_PORT, e);
                    self.warned = true;
                }
                stack.close_socket(h);
                break;
            }
            self.listening.push(h);
        }

        let running = self.running();
        let mut i = 0;
        while i < self.conns.len() {
            let c = &mut self.conns[i];
            let h = c.handle;
            // Closing: once the last frame is out.
            if let Some(since) = c.closing {
                if let Some(l) = c.link.as_mut() {
                    l.flush(stack);
                }
                let drained = c.link.as_ref().is_none_or(|l| l.drained());
                if (drained && stack.tcp_send_queue_len(h) == 0) || !stack.tcp_is_active(h) || t.saturating_sub(since) > SERVER_STUCK_MS {
                    self.drop_conn(i, stack, kills);
                } else {
                    i += 1;
                }
                continue;
            }
            let state = stack.tcp_state(h);
            // The client went (it closed, was reset, or gave up on the job).
            if !stack.tcp_is_active(h) || state == State::CloseWait {
                if let Phase::Running(r) = &c.phase {
                    crate::serial_println!("[MESHK] job {:#x} from {}: the sender went away, stopping the kernel", r.job_id, c.ip);
                }
                self.drop_conn(i, stack, kills);
                continue;
            }
            if state != State::Established {
                if t.saturating_sub(c.since) > SERVER_STUCK_MS {
                    self.drop_conn(i, stack, kills);
                } else {
                    i += 1;
                }
                continue;
            }
            if c.link.is_none() {
                // A sender that vanishes sends no reset: the heartbeats
                // going unacknowledged end the connection, and the kernel.
                stack.tcp_set_timeout(h, SENDER_GONE_MS);
                match Link::accept(h, KERNEL_PORT) {
                    Ok(l) => c.link = Some(l),
                    Err(_) => {
                        self.drop_conn(i, stack, kills);
                        continue;
                    }
                }
            }
            let (ip, id) = (c.ip, c.id);
            let l = c.link.as_mut().unwrap();
            let mut bad = false;
            match l.drive(stack) {
                Ok(()) => {}
                Err(LinkError::Unpaired(key)) => {
                    // The refusal is queued: close once it's out.
                    crate::net::mesh_link::refused("KERNEL", ip, &key);
                    c.closing = Some(t);
                    i += 1;
                    continue;
                }
                Err(e) => {
                    crate::serial_println!("[MESHK] connection from {} dropped: {:?}", ip, e);
                    bad = true;
                }
            }
            // Requests.
            while !bad {
                let frame = match l.take_frame() {
                    Ok(Some(f)) => f,
                    Ok(None) => break,
                    Err(_) => {
                        bad = true;
                        break;
                    }
                };
                let Some((ty, payload)) = decode_message(&frame) else {
                    bad = true;
                    break;
                };
                let from = l.peer.as_ref().map(peer_name).unwrap_or_default();
                match (core::mem::replace(&mut c.phase, Phase::Deciding), ty) {
                    (Phase::Waiting, MessageType::KernelSubmit) => {
                        work.push((id, Work::Submit { payload: payload.to_vec(), from }));
                    }
                    (Phase::Module(cap), MessageType::KernelModule) => {
                        work.push((id, Work::Module { cap, bytes: payload.to_vec(), from }));
                    }
                    (old, _) => {
                        c.phase = old;
                        bad = true;
                    }
                }
            }
            if bad {
                self.drop_conn(i, stack, kills);
                continue;
            }
            // A connection that isn't moving on.
            let quiet = t.saturating_sub(l.last_progress().max(c.since));
            if matches!(c.phase, Phase::Waiting | Phase::Module(_)) && quiet > SERVER_STUCK_MS {
                self.drop_conn(i, stack, kills);
                continue;
            }
            // A kernel running for it.
            if let Phase::Running(r) = &mut c.phase {
                let reply = if r.proc.ended.load(Ordering::Acquire) {
                    let code = r.proc.exit_code.lock().unwrap_or(0);
                    let result = if r.timed_out {
                        TaskResult::kernel_failed(r.job_id, mesh_fail::TIMED_OUT, 0, "the kernel ran past its timeout")
                    } else if r.run.too_big.load(Ordering::Acquire) {
                        TaskResult::kernel_failed(r.job_id, mesh_fail::TOO_BIG, code, "the kernel's output was too big")
                    } else if code != 0 {
                        TaskResult::kernel_failed(r.job_id, mesh_fail::KERNEL, code, "the kernel failed")
                    } else {
                        TaskResult::ok(r.job_id, 0, r.run.take_output())
                    };
                    crate::serial_println!(
                        "[MESHK] job {:#x} from {}: {} ({} bytes out, exit {:#x})",
                        r.job_id, ip, if result.success { "done" } else { "failed" }, result.output_data.len(), code
                    );
                    self.served += 1;
                    if !result.success {
                        self.failed += 1;
                    }
                    Some(encode_message(MessageType::KernelResult, &result.serialise()))
                } else {
                    if !r.timed_out && t >= r.deadline {
                        crate::serial_println!("[MESHK] job {:#x} from {}: past its timeout, stopping the kernel", r.job_id, ip);
                        r.timed_out = true;
                        kills.push(r.proc.clone());
                    }
                    if t.saturating_sub(r.beat) >= HEARTBEAT_MS {
                        r.beat = t;
                        let _ = l.send(&encode_message(MessageType::KernelWorking, &room(slots, running)));
                        l.flush(stack);
                    }
                    None
                };
                if let Some(frame) = reply {
                    c.phase = Phase::Over;
                    if l.send(&frame).is_err() {
                        self.drop_conn(i, stack, kills);
                        continue;
                    }
                    l.flush(stack);
                    c.closing = Some(t);
                }
            }
            i += 1;
        }
    }

    /// Phase three: send what phase two decided.
    fn deliver(&mut self, stack: &mut NetworkStack, t: u64, replies: Vec<(u64, Reply)>, kills: &mut Vec<Arc<Process>>) {
        for (id, reply) in replies {
            let Some(i) = self.conns.iter().position(|c| c.id == id) else {
                // Gone meanwhile: a kernel started for it stops.
                if let Phase::Running(r) = reply.phase {
                    kills.push(r.proc);
                }
                continue;
            };
            let c = &mut self.conns[i];
            let close = matches!(reply.phase, Phase::Over);
            c.phase = reply.phase;
            let sent = match c.link.as_mut() {
                Some(l) => {
                    let ok = l.send(&reply.frame).is_ok();
                    l.flush(stack);
                    ok
                }
                None => false,
            };
            if !sent {
                self.drop_conn(i, stack, kills);
            } else if close {
                c.closing = Some(t);
            }
        }
    }
}

/// The cached module file for a hash.
fn cache_path(hash: &[u8; 32]) -> String {
    alloc::format!("{}/{}.exe", CACHE_DIR, hex(hash))
}

/// How starting a kernel went.
enum Start {
    Started(Running),
    /// The module isn't here (or the copy here doesn't match its hash).
    Missing,
    Failed(u32, &'static str),
}

/// Start `cap`'s kernel from the cached module, if the copy here is the
/// one asked for: checked under an image hold, so the file can't change
/// between the check and the load.
fn start(cap: &TaskCapsule, spec: &KernelSpec, from: &str) -> Start {
    let path = cache_path(&spec.module_hash);
    let Ok(file) = crate::nt::file::open_mapped(&path) else { return Start::Missing };
    let hold = crate::nt::file::ImageHold::new(file.clone());
    if file.len() != spec.module_len as u64 {
        return Start::Missing;
    }
    match read_all(&file, file.len()) {
        Some(bytes) if sha256(&bytes) == spec.module_hash => {}
        _ => return Start::Missing,
    }
    let run = crate::native::mesh::KernelRun::new();
    let timeout = if cap.timeout_ms == 0 { mesh::TIMEOUT_DEFAULT } else { cap.timeout_ms };
    let options = crate::exec::loader::LaunchOptions {
        console: crate::exec::loader::ConsoleChoice::None,
        kernel: Some(crate::native::mesh::KernelLaunch {
            export: spec.export.clone(),
            input: cap.input_data.clone(),
            run: run.clone(),
            from: String::from(from),
        }),
        ..Default::default()
    };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    let result = crate::exec::loader::load_and_spawn_pe_with(&path, options, &mut fa);
    drop(hold);
    match result {
        Ok(proc) => {
            let t = now();
            crate::serial_println!("[MESHK] job {:#x} from {}: {} started as pid {}", cap.job_id, from, spec.export, proc.pid);
            Start::Started(Running {
                proc,
                run,
                job_id: cap.job_id,
                deadline: t.saturating_add(timeout),
                beat: t,
                timed_out: false,
                export: spec.export.clone(),
            })
        }
        Err(e) => {
            crate::serial_println!("[MESHK] job {:#x} from {}: can't start {}: {}", cap.job_id, from, spec.export, e);
            Start::Failed(mesh_fail::MODULE, e)
        }
    }
}

/// Make room in the cache for a module of `len` bytes: the oldest modules
/// not running go, until it holds fewer than CACHE_FILES and the new one
/// fits in CACHE_BYTES.
fn evict(len: u64) {
    use crate::fs::vfs::{FileType, VFS};
    let Ok(entries) = VFS.list_dir(CACHE_DIR) else { return };
    let mut files: Vec<(i64, u64, String)> = entries
        .into_iter()
        .filter(|e| e.file_type != FileType::Directory)
        .map(|e| (e.mtime, e.size, alloc::format!("{}/{}", CACHE_DIR, e.name)))
        .collect();
    files.sort_by_key(|f| f.0);
    let mut count = files.len();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, size, path) in files {
        if count < CACHE_FILES && total + len <= CACHE_BYTES {
            break;
        }
        if crate::nt::file::in_use(&path) {
            continue;
        }
        if VFS.delete_file(&path).is_ok() {
            crate::serial_println!("[MESHK] module cache: removed {}", path);
            count -= 1;
            total = total.saturating_sub(size);
        }
    }
}

/// Keep a module that arrived (its hash checked) in the cache.
fn store(spec: &KernelSpec, bytes: &[u8]) -> Result<(), &'static str> {
    use crate::nt::file::{native_open, NativeOpenError};
    let path = cache_path(&spec.module_hash);
    if crate::fs::vfs::VFS.stat(CACHE_DIR).is_none() {
        let _ = crate::fs::vfs::VFS.create_dir("/var");
        let _ = crate::fs::vfs::VFS.create_dir("/var/cache");
        let _ = crate::fs::vfs::VFS.create_dir(CACHE_DIR);
    }
    evict(bytes.len() as u64);
    // Emptied first; refused while a kernel runs from a copy that (somehow)
    // no longer matches.
    let (file, _) = native_open(&path, true, false, true).map_err(|e| match e {
        NativeOpenError::Busy => "the cached copy is in use",
        _ => "the module cache can't be written",
    })?;
    file.write_at(0, bytes).map_err(|_| "the module cache can't be written")?;
    // Written back to the disk as the last reference goes.
    drop(file);
    Ok(())
}

fn refuse(cap_id: u64, reason: u32, why: &str) -> Reply {
    Reply { frame: encode_message(MessageType::KernelResult, &TaskResult::kernel_failed(cap_id, reason, 0, why).serialise()), phase: Phase::Over }
}

fn started(r: Running, slots: u32, running: u32) -> Reply {
    Reply { frame: encode_message(MessageType::KernelWorking, &room(slots, running)), phase: Phase::Running(r) }
}

/// Phase two for a KernelSubmit.
fn decide_submit(payload: &[u8], from: &str, may_run: bool, slots: u32, running: &mut u32) -> Option<Reply> {
    let cap = TaskCapsule::deserialise(payload)?;
    let spec = cap.kernel.clone()?;
    if !may_run {
        crate::serial_println!("[MESHK] job {:#x} from {}: refused (this node doesn't take work)", cap.job_id, from);
        return Some(refuse(cap.job_id, mesh_fail::REFUSED, "this node doesn't take work"));
    }
    if spec.module_len as usize > mesh::MODULE_MAX
        || spec.export.is_empty()
        || spec.export.len() > mesh::EXPORT_MAX
        || spec.export.chars().any(|c| c.is_control())
        || cap.input_data.len() > mesh::INPUT_MAX
        || cap.timeout_ms > mesh::TIMEOUT_MAX
    {
        return Some(refuse(cap.job_id, mesh_fail::REFUSED, "the job is outside a mesh kernel's limits"));
    }
    if *running >= slots {
        return Some(Reply { frame: encode_message(MessageType::KernelBusy, &room(slots, *running)), phase: Phase::Over });
    }
    Some(match start(&cap, &spec, from) {
        Start::Started(r) => {
            *running += 1;
            started(r, slots, *running)
        }
        Start::Missing => Reply { frame: encode_message(MessageType::KernelNeedModule, &[]), phase: Phase::Module(cap) },
        Start::Failed(reason, why) => refuse(cap.job_id, reason, why),
    })
}

/// Phase two for a KernelModule.
fn decide_module(cap: TaskCapsule, bytes: &[u8], from: &str, slots: u32, running: &mut u32) -> Option<Reply> {
    let spec = cap.kernel.clone()?;
    if bytes.len() != spec.module_len as usize || sha256(bytes) != spec.module_hash {
        crate::serial_println!("[MESHK] job {:#x} from {}: the module doesn't match its hash", cap.job_id, from);
        return Some(refuse(cap.job_id, mesh_fail::MODULE, "the module doesn't match its hash"));
    }
    if *running >= slots {
        return Some(Reply { frame: encode_message(MessageType::KernelBusy, &room(slots, *running)), phase: Phase::Over });
    }
    // Another job may have brought the same module meanwhile (jobs sent
    // together all hear KernelNeedModule): its copy, checked, is used as it
    // is. Writing it again would be refused while a kernel runs from it.
    let mut outcome = start(&cap, &spec, from);
    if matches!(outcome, Start::Missing) {
        if let Err(why) = store(&spec, bytes) {
            crate::serial_println!("[MESHK] job {:#x} from {}: {}", cap.job_id, from, why);
            return Some(refuse(cap.job_id, mesh_fail::MODULE, why));
        }
        crate::serial_println!("[MESHK] module {} ({} bytes) from {} cached", hex(&spec.module_hash[..8]), bytes.len(), from);
        outcome = start(&cap, &spec, from);
    }
    Some(match outcome {
        Start::Started(r) => {
            *running += 1;
            started(r, slots, *running)
        }
        Start::Missing => refuse(cap.job_id, mesh_fail::MODULE, "the module couldn't be kept"),
        Start::Failed(reason, why) => refuse(cap.job_id, reason, why),
    })
}

/// How many kernels this node runs at once: one a CPU.
fn slots() -> u32 {
    crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire).count_ones().max(1)
}

fn serve() {
    // Read before the network lock (distributed.rs takes the mesh lock
    // first).
    let may_run = NODE_MESH.lock().local_caps & CAP_EXEC != 0;
    let slots = slots();
    let t = now();
    let mut work = Vec::new();
    let mut kills = Vec::new();
    let mut running = {
        let mut srv = SERVER.lock();
        let mut net = NETWORK.lock();
        let Some(stack) = net.as_mut() else { return };
        srv.poll(stack, t, slots, &mut work, &mut kills);
        srv.running()
    };
    let mut replies = Vec::new();
    for (id, w) in work {
        let reply = match w {
            Work::Submit { payload, from } => decide_submit(&payload, &from, may_run, slots, &mut running),
            Work::Module { cap, bytes, from } => decide_module(cap, &bytes, &from, slots, &mut running),
        };
        // None: the request wasn't valid; the connection is dropped.
        replies.push((id, reply.unwrap_or(Reply { frame: Vec::new(), phase: Phase::Over })));
    }
    if !replies.is_empty() {
        let mut srv = SERVER.lock();
        let mut net = NETWORK.lock();
        if let Some(stack) = net.as_mut() {
            srv.deliver(stack, now(), replies, &mut kills);
        }
    }
    for p in kills {
        crate::nt::process::kill_process(&p, KILLED);
    }
}

/// Is there shared work here, this PC's or another's?
pub fn working() -> bool {
    !FLIGHTS.lock().is_empty() || SERVER.lock().running() > 0
}

/// Both sides, a step at a time (distributed::tick, with no lock held).
pub fn tick() {
    drive_flights();
    serve();
}

// =====================================================================
// -----| MESH JOBS |-----
// =====================================================================

/// What MESH JOBS shows.
pub fn status_lines() -> Vec<String> {
    let mut out = Vec::new();
    let t = now();
    {
        let fl = FLIGHTS.lock();
        out.push(alloc::format!("  This node's jobs on others: {}", fl.len()));
        for f in fl.iter() {
            out.push(alloc::format!(
                "    job {:#x} on {} ({}), {} s{}",
                f.job.id, f.job.node.to_hex(), f.ip, t.saturating_sub(f.started) / 1000,
                if f.module_sent { ", module sent" } else { "" }
            ));
        }
    }
    {
        let loads = LOADS.lock();
        for l in loads.iter() {
            let bad = l.bad.iter().filter(|(_, until)| *until > t).count();
            if l.in_flight == 0 && l.pause_until <= t && bad == 0 {
                continue;
            }
            out.push(alloc::format!(
                "    node {}: {} of {} slots in use{}{}",
                l.node.to_hex(), l.in_flight, l.slots,
                if l.pause_until > t { ", paused" } else { "" },
                if bad == 0 { String::new() } else { alloc::format!(", {} module(s) it couldn't run", bad) }
            ));
        }
    }
    match SERVER.try_lock() {
        Some(srv) => {
            let running: Vec<&Running> = srv.conns.iter().filter_map(|c| match &c.phase {
                Phase::Running(r) => Some(r),
                _ => None,
            }).collect();
            out.push(alloc::format!(
                "  Kernels here for other nodes: {} running, {} of {} slots; {} run since boot ({} failed)",
                running.len(), running.len(), slots(), srv.served, srv.failed
            ));
            for (c, r) in srv.conns.iter().filter_map(|c| match &c.phase {
                Phase::Running(r) => Some((c, r)),
                _ => None,
            }) {
                out.push(alloc::format!("    job {:#x} from {}: {} as pid {}", r.job_id, c.ip, r.export, r.proc.pid));
            }
        }
        None => out.push(String::from("  Kernels here for other nodes: (busy, try again)")),
    }
    {
        use crate::sched::scheduler::OffloadPolicy;
        let policy = match policy() {
            OffloadPolicy::Disabled => "off: apps' work stays here",
            OffloadPolicy::Ask => "ask: apps allowed with MESH ALLOW",
            OffloadPolicy::Always => "all: every app with the mesh ability",
        };
        out.push(alloc::format!("  Sharing: {} (MESH SHARE)", policy));
        out.push(match crate::net::mesh_config::gain() {
            0 => String::from("  Gain wanted: any (MESH GAIN)"),
            g => alloc::format!("  Gain wanted: {}% faster, or a node gets no work (MESH GAIN)", g),
        });
        for (id, once) in crate::net::mesh_config::apps() {
            out.push(alloc::format!("  Allowed: {}{}", id, if once { " (until the restart)" } else { "" }));
        }
        let asked = ASKED.lock();
        let waiting: Vec<String> = asked.iter().map(|(id, name, _)| alloc::format!("{} ({})", id, name)).collect();
        if !waiting.is_empty() {
            out.push(alloc::format!("  Asked, not allowed: {}", waiting.join(", ")));
        }
    }
    out
}
