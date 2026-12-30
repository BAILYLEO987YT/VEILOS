// -----| native calls: the network (perf.flows, sec.endpoints) |-----
//
// NATIVE_ABI_DESIGN.md §10. Two things live here:
//
// - The program's network rules, for every operation that reaches past this
//   machine (127.x.x.x never does), whether a native app makes it with the
//   veil_net_* calls below or a Windows program through Winsock
//   (nt/socket.rs). With a manifest, the app declares its endpoints
//   (veil_abi::endpoint), and:
//     sec.endpoints in force: only a declared endpoint can be reached or
//       listened on, and only a declared name looked up. Which profile is
//       in force decides it, before any drop or a cell's limits: giving up
//       sec.endpoints, or running in a cell, never widens what the app
//       reaches.
//     perf.flows in force: an operation to a declared endpoint is approved
//       here and the firewall's rules are skipped; a UDP socket remembers
//       each destination so approved (`FlowCache`) and doesn't check it
//       again while the app's abilities stay as they were. An app that
//       declares perf.flows has no blanket Performance Mode bypass: what it
//       does outside its endpoints is checked by the firewall as in
//       Security Mode.
//   What its user hasn't been asked about, or has blocked, waits or is
//   refused all the same (net/online.rs).
//   A program without perf.flows (or without a manifest) keeps the
//   firewall as it was: checked in Security Mode, bypassed in Performance
//   Mode.
// - The native socket calls, over the same kernel sockets as Winsock's.
//
// A name endpoint ("tcp example.com:443") is reached by address: the
// addresses the system's lookup of that name returned to this process
// (veil_net_resolve, or Winsock's) are recorded with the endpoints naming
// it (`Resolved`), and an address reaches the endpoints it was found for.
// A name the app looks up some other way (its own DNS packets) records
// nothing.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use veil_abi::endpoint::{self, Endpoint, Host};
use veil_abi::{ability, net, status, Handle, NetAddr, NetInfo, NetPoll, Status};

use super::{get, log, put, Object, VeilSubsystem};
use crate::net::online::{self, Question, Say};
use crate::nt::socket::{self as sock, Res, SocketObj};
use crate::sched::process::Process;

// -----| the declared endpoints |-----

enum OwnedHost {
    Any,
    Net([u8; 4], u8),
    Name(String),
    Under(String),
}

struct OwnedEndpoint {
    listen: bool,
    protos: u8,
    host: OwnedHost,
    port: Option<u16>,
}

impl OwnedEndpoint {
    fn view(&self) -> Endpoint<'_> {
        Endpoint {
            listen: self.listen,
            protos: self.protos,
            host: match &self.host {
                OwnedHost::Any => Host::Any,
                OwnedHost::Net(ip, prefix) => Host::Net { ip: *ip, prefix: *prefix },
                OwnedHost::Name(n) => Host::Name(n),
                OwnedHost::Under(n) => Host::Under(n),
            },
            port: self.port,
        }
    }
}

/// An app's endpoints, from its manifest (`App::endpoints`).
#[derive(Default)]
pub struct Endpoints {
    list: Vec<OwnedEndpoint>,
}

impl Endpoints {
    pub fn from_manifest(m: &veil_abi::Manifest) -> Self {
        let list = m
            .endpoints()
            .map(|e| OwnedEndpoint {
                listen: e.listen,
                protos: e.protos,
                host: match e.host {
                    Host::Any => OwnedHost::Any,
                    Host::Net { ip, prefix } => OwnedHost::Net(ip, prefix),
                    Host::Name(n) => OwnedHost::Name(String::from(n)),
                    Host::Under(n) => OwnedHost::Under(String::from(n)),
                },
                port: e.port,
            })
            .collect();
        Endpoints { list }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    fn iter(&self) -> impl Iterator<Item = Endpoint<'_>> {
        self.list.iter().map(|e| e.view())
    }

    /// The endpoints naming `name`, as bits (at most endpoint::MAX).
    fn naming(&self, name: &str) -> u32 {
        self.iter().enumerate().filter(|(_, e)| e.names(name)).fold(0, |m, (i, _)| m | 1 << i)
    }
}

// -----| what a process's lookups found, and its counts |-----

/// The most looked-up addresses a process keeps; the oldest goes first.
const RESOLVED_MAX: usize = 256;

/// Per process (in its VeilSubsystem): the addresses its lookups of
/// declared names found, and what its rules did.
#[derive(Default)]
pub struct FlowState {
    /// An address and the endpoints (bits) whose names it was found for.
    resolved: Mutex<VecDeque<([u8; 4], u32)>>,
    fast: AtomicU64,
    checked: AtomicU64,
    refused: AtomicU64,
}

impl FlowState {
    fn record(&self, ip: [u8; 4], named: u32) {
        let mut r = self.resolved.lock();
        if let Some(e) = r.iter_mut().find(|e| e.0 == ip) {
            e.1 |= named;
            return;
        }
        if r.len() >= RESOLVED_MAX {
            r.pop_front();
        }
        r.push_back((ip, named));
    }

    fn named(&self, ip: [u8; 4]) -> u32 {
        self.resolved.lock().iter().find(|e| e.0 == ip).map_or(0, |e| e.1)
    }
}

// -----| the check |-----

/// What an operation does past this machine.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Connects or sends to an address.
    Out,
    /// Listens on a port (TCP listen, or a UDP socket bound to a port).
    Listen,
}

/// How an operation was let through, or what it waits for.
pub enum Passed {
    /// A declared endpoint, perf.flows in force: the firewall skipped.
    Fast,
    /// The firewall's rules (or its Performance Mode bypass), or the user
    /// (net/online.rs).
    Checked,
    /// The user is being asked: it may go once they allow it.
    Asked(Arc<Question>),
    /// The user is to be asked first, and the caller said not now.
    NotAsked,
}

/// What `online::ask` says, as `check` does.
fn asked(proc: &Process, ask: bool, ip: [u8; 4], yes: Passed) -> Result<Passed, ()> {
    let place = || online::place_of(ip);
    match online::ask(proc, if ask { Some(&place) } else { None }) {
        Say::Yes => Ok(yes),
        Say::No => Err(()),
        Say::Asked(q) => Ok(Passed::Asked(q)),
        Say::NotAsked => Ok(Passed::NotAsked),
    }
}

/// A UDP socket's destinations approved as `Passed::Fast`, kept while the
/// app's abilities (and the profile in force) are the ones it was approved
/// under.
pub struct FlowCache(Mutex<FlowCacheInner>);

struct FlowCacheInner {
    key: (u64, u64),
    list: Vec<([u8; 4], u16)>,
}

/// Destinations a socket remembers; past that it starts again.
const CACHE_MAX: usize = 16;

impl FlowCache {
    pub fn new() -> Self {
        FlowCache(Mutex::new(FlowCacheInner { key: (u64::MAX, u64::MAX), list: Vec::new() }))
    }
}

fn mode_word(sub: &VeilSubsystem) -> u64 {
    sub.app.mode.abilities.load(Ordering::Acquire)
}

/// May `proc` do this (`udp`, else TCP) at `ip:port`? Its endpoints and
/// grants (if it has a manifest), then the firewall, then its user, who is
/// asked if they haven't said and `ask`. A refusal is logged (the firewall
/// logs its own) and counted. `cache`: the socket's, for a datagram.
pub fn check(proc: &Process, cache: Option<&FlowCache>, udp: bool, reach: Reach, ip: [u8; 4], port: u16, ask: bool) -> Result<Passed, ()> {
    use crate::net::network::{ruling, Direction, Ruling, SocketProto};
    let proto = if udp { SocketProto::Udp } else { SocketProto::Tcp };
    let dir = if reach == Reach::Listen { Direction::Inbound } else { Direction::Outbound };
    let Some(sub) = proc.subsystem.veil() else {
        // No manifest: the firewall as it always was.
        return match ruling(proc.pid, &proc.name, dir, proto, port, crate::security::policy::performance_of(proc.pid)) {
            Ruling::Allow => Ok(Passed::Checked),
            Ruling::Deny => Err(()),
            Ruling::Open => asked(proc, ask, ip, Passed::Checked),
        };
    };
    // What its user says goes for its declared endpoints too.
    let free = || crate::security::policy::performance_of(proc.pid) || online::known(proc);
    let app = &sub.app;
    let key = (app.abilities(), mode_word(sub));
    if let (Some(c), Reach::Out) = (cache, reach) {
        let c = c.0.lock();
        if c.key == key && c.list.contains(&(ip, port)) && free() {
            sub.flows.fast.fetch_add(1, Ordering::Relaxed);
            return Ok(Passed::Fast);
        }
    }
    let restricted = key.1 & ability::SEC_ENDPOINTS != 0;
    let flows = key.0 & ability::PERF_FLOWS != 0;
    let declared = match reach {
        Reach::Listen => app.endpoints.iter().any(|e| e.allows_listen(udp, port)),
        Reach::Out => {
            app.endpoints.iter().any(|e| e.allows_addr(udp, ip, port)) || {
                let named = sub.flows.named(ip);
                named != 0 && app.endpoints.iter().enumerate().any(|(i, e)| named & 1 << i != 0 && e.covers(udp, port))
            }
        }
    };
    let what = || {
        let p = if udp { "udp" } else { "tcp" };
        match reach {
            Reach::Listen => alloc::format!("listen {} {}", p, port),
            Reach::Out => alloc::format!("{} {}.{}.{}.{}:{}", p, ip[0], ip[1], ip[2], ip[3], port),
        }
    };
    if restricted && !declared {
        sub.flows.refused.fetch_add(1, Ordering::Relaxed);
        log::refused(proc, app, ability::SEC_ENDPOINTS, &what(), "not one of its declared endpoints", true);
        crate::security::mode::audit(proc.pid, &alloc::format!("sec.endpoints refused {}", what()));
        return Err(());
    }
    if declared && flows {
        if reach == Reach::Out && !free() && ruling(proc.pid, &proc.name, dir, proto, port, false) != Ruling::Allow {
            match asked(proc, ask, ip, Passed::Fast) {
                Ok(Passed::Fast) => {}
                Ok(waits) => return Ok(waits),
                Err(()) => {
                    sub.flows.refused.fetch_add(1, Ordering::Relaxed);
                    return Err(());
                }
            }
        }
        sub.flows.fast.fetch_add(1, Ordering::Relaxed);
        if let (Some(c), Reach::Out) = (cache, reach) {
            let mut c = c.0.lock();
            if c.key != key || c.list.len() >= CACHE_MAX {
                c.key = key;
                c.list.clear();
            }
            c.list.push((ip, port));
        }
        return Ok(Passed::Fast);
    }
    // perf.flows declared: no blanket bypass (its endpoints are the bypass).
    let bypass = app.performance_grants & ability::PERF_FLOWS == 0 && crate::security::policy::performance_of(proc.pid);
    sub.flows.checked.fetch_add(1, Ordering::Relaxed);
    let r = match ruling(proc.pid, &proc.name, dir, proto, port, bypass) {
        Ruling::Allow => Ok(Passed::Checked),
        Ruling::Deny => Err(()),
        Ruling::Open => asked(proc, ask, ip, Passed::Checked),
    };
    if r.is_err() {
        sub.flows.refused.fetch_add(1, Ordering::Relaxed);
    }
    r
}

/// May `proc` look names up (`name`)? Waits while its user is asked. A
/// program some rule of the firewall lets out isn't asked about here, but
/// where it goes.
pub fn may_look_up(proc: &Process, name: &str) -> Res<()> {
    if crate::security::policy::performance_of(proc.pid) || online::known(proc) || crate::net::network::may_go_out_somewhere(&proc.name) {
        return Ok(());
    }
    loop {
        // (A name can be 253 characters: a question isn't.)
        match online::ask(proc, Some(&|| name.chars().filter(|c| c.is_ascii_graphic()).take(60).collect())) {
            Say::Yes | Say::NotAsked => return Ok(()),
            Say::No => return Err(sock::WSAEACCES),
            Say::Asked(q) => match q.wait(None) {
                Some(true) => {}
                Some(false) => return Err(sock::WSAEACCES),
                None => return Err(sock::WSAEINTR),
            },
        }
    }
}

/// May `proc` look `name` up? The endpoints naming it (bits; 0 without a
/// manifest, or if none does): refused if sec.endpoints is in force and none
/// does.
pub fn may_resolve(proc: &Process, name: &str) -> Result<u32, ()> {
    let Some(sub) = proc.subsystem.veil() else { return Ok(0) };
    let named = sub.app.endpoints.naming(name);
    if named == 0 && mode_word(sub) & ability::SEC_ENDPOINTS != 0 {
        sub.flows.refused.fetch_add(1, Ordering::Relaxed);
        log::refused(proc, &sub.app, ability::SEC_ENDPOINTS, &alloc::format!("looking up {}", name), "not one of its declared endpoints", true);
        return Err(());
    }
    Ok(named)
}

/// `proc`'s lookup of a name the endpoints `named` name found `found`.
pub fn resolved(proc: &Process, named: u32, found: &[[u8; 4]]) {
    if named == 0 {
        return;
    }
    if let Some(sub) = proc.subsystem.veil() {
        for &ip in found {
            sub.flows.record(ip, named);
        }
    }
}

// -----| the calls |-----

/// A Winsock error as a status. `connecting`: WSAETIMEDOUT is an attempt
/// given up (no answer), not the caller's time running out.
fn status_of(e: u32, connecting: bool) -> Status {
    match e {
        sock::WSAEACCES => status::DENIED,
        sock::WSAEFAULT => status::BAD_POINTER,
        sock::WSAEWOULDBLOCK | sock::WSATRY_AGAIN => status::TIMEOUT,
        sock::WSAETIMEDOUT if connecting => status::UNREACHABLE,
        sock::WSAETIMEDOUT => status::TIMEOUT,
        sock::WSAEALREADY => status::BUSY,
        sock::WSAEISCONN => status::ALREADY_EXISTS,
        sock::WSAENOTCONN | sock::WSAESHUTDOWN => status::NOT_CONNECTED,
        sock::WSAECONNREFUSED => status::REFUSED,
        sock::WSAENETDOWN | sock::WSAENETUNREACH => status::UNREACHABLE,
        sock::WSAEADDRINUSE => status::IN_USE,
        sock::WSAECONNRESET => status::RESET,
        sock::WSAENOBUFS => status::NO_MEMORY,
        sock::WSAHOST_NOT_FOUND => status::NOT_FOUND,
        _ => status::INVALID_ARGUMENT,
    }
}

fn st<T>(r: Res<T>) -> Result<T, Status> {
    r.map_err(|e| status_of(e, false))
}

/// A timeout as (don't wait, deadline).
fn wait_for(timeout_ms: u64) -> (bool, Option<u64>) {
    (timeout_ms == 0, super::deadline(timeout_ms))
}

fn socket(sub: &VeilSubsystem, h: Handle) -> Result<Arc<SocketObj>, Status> {
    match sub.handles.lock().get(h) {
        Some(Object::Socket(s)) => Ok(s.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

fn add_socket(sub: &VeilSubsystem, s: Arc<SocketObj>) -> Result<Handle, Status> {
    let mut handles = sub.handles.lock();
    let open = handles.map.values().filter(|o| matches!(o, Object::Socket(_))).count();
    if open >= net::SOCKETS_MAX as usize {
        return Err(status::BUSY);
    }
    handles.insert(Object::Socket(s)).ok_or(status::NO_MEMORY)
}

fn addr_in(p: u64) -> Result<([u8; 4], u16), Status> {
    let a: NetAddr = get(p)?;
    Ok((a.ip, a.port))
}

fn addr_out(p: u64, (ip, port): ([u8; 4], u16)) -> Result<(), Status> {
    if p == 0 {
        return Ok(());
    }
    put(p, NetAddr { ip, port, reserved: 0 })
}

/// The ability an operation past this machine needs, checked and logged.
fn need_net(sub: &VeilSubsystem, proc: &Process, bit: u64, what: &str) -> Result<(), Status> {
    let r = sub.need(proc, bit, what);
    if r.is_err() {
        sub.flows.refused.fetch_add(1, Ordering::Relaxed);
    }
    r
}

/// Abilities, then the rules (`check`). The question the operation waits
/// for, if its user is being asked.
fn allowed(sub: &VeilSubsystem, proc: &Process, s: &SocketObj, reach: Reach, (ip, port): ([u8; 4], u16)) -> Result<Option<Arc<Question>>, Status> {
    if sock::is_loopback(ip) {
        return Ok(None);
    }
    let (bit, what) = match reach {
        Reach::Out => (ability::NET_CONNECT, "the network"),
        Reach::Listen => (ability::NET_BIND, "listening on the network"),
    };
    need_net(sub, proc, bit, what)?;
    match check(proc, Some(&s.flows), s.kind == sock::KIND_UDP, reach, ip, port, true) {
        Ok(Passed::Asked(q)) => Ok(Some(q)),
        Ok(_) => Ok(None),
        Err(()) => Err(status::DENIED),
    }
}

/// A datagram to `to`: true if it may go now. While the user is asked the
/// call waits for them, until `deadline`; `now`, it doesn't, and the
/// datagram is lost, as on a network.
fn may_send(sub: &VeilSubsystem, proc: &Process, s: &SocketObj, to: ([u8; 4], u16), now: bool, deadline: Option<u64>) -> Result<bool, Status> {
    loop {
        match allowed(sub, proc, s, Reach::Out, to)? {
            None => return Ok(true),
            Some(_) if now => return Ok(false),
            Some(q) => match q.wait(deadline) {
                Some(true) => {}
                Some(false) => return Err(status::DENIED),
                None => return Err(status::TIMEOUT),
            },
        }
    }
}

pub(super) fn open(sub: &VeilSubsystem, proc: &Process, kind: u32, out: u64) -> Result<Status, Status> {
    if kind != net::TCP && kind != net::UDP {
        return Err(status::INVALID_ARGUMENT);
    }
    // Before anything is made: a bad pointer leaves no socket behind.
    put(out, 0 as Handle)?;
    let s = st(SocketObj::open(proc, if kind == net::TCP { sock::KIND_TCP } else { sock::KIND_UDP }))?;
    let h = add_socket(sub, s)?;
    put(out, h)?;
    Ok(status::OK)
}

pub(super) fn bind(sub: &VeilSubsystem, proc: &Process, h: Handle, addr: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    let at = addr_in(addr)?;
    // A UDP socket on a network address with a port of its own is reached
    // from outside; TCP is checked when it listens.
    if s.kind == sock::KIND_UDP && at.1 != 0 {
        allowed(sub, proc, &s, Reach::Listen, at)?;
    }
    st(sock::bind(&s, at))?;
    Ok(status::OK)
}

pub(super) fn connect(sub: &VeilSubsystem, proc: &Process, h: Handle, addr: u64, timeout_ms: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    let to = addr_in(addr)?;
    if to.0 == [0; 4] || to.1 == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let ask = allowed(sub, proc, &s, Reach::Out, to)?;
    let (now, limit) = wait_for(timeout_ms);
    if let (Some(q), sock::KIND_UDP) = (&ask, s.kind) {
        // (A UDP socket has no attempt under way to come back to.)
        match if now { q.answer() } else { q.wait(limit) } {
            Some(true) => {}
            Some(false) => return Err(status::DENIED),
            None => return Err(status::TIMEOUT),
        }
    }
    sock::connect(&s, to, now, limit, true, ask).map_err(|e| status_of(e, true))?;
    Ok(status::OK)
}

pub(super) fn listen(sub: &VeilSubsystem, proc: &Process, h: Handle, backlog: u32) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    if s.kind != sock::KIND_TCP {
        return Err(status::INVALID_ARGUMENT);
    }
    let Some(at) = s.local() else { return Err(status::INVALID_ARGUMENT) };
    allowed(sub, proc, &s, Reach::Listen, at)?;
    st(sock::listen(&s, backlog.clamp(1, net::BACKLOG_MAX) as usize))?;
    Ok(status::OK)
}

pub(super) fn accept(sub: &VeilSubsystem, h: Handle, timeout_ms: u64, out: u64, peer: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    put(out, 0 as Handle)?;
    if peer != 0 {
        addr_out(peer, ([0; 4], 0))?;
    }
    let (now, deadline) = wait_for(timeout_ms);
    let (conn, from) = st(sock::accept_one(&s, now, deadline))?;
    let new = add_socket(sub, conn)?;
    put(out, new)?;
    addr_out(peer, from)?;
    Ok(status::OK)
}

/// Bytes copied from the app at once.
const CHUNK: usize = 1 << 20;

fn read_user(p: u64, len: usize) -> Result<Vec<u8>, Status> {
    let mut v = alloc::vec![0u8; len];
    if len != 0 && (!crate::mm::memory::user_ptr_ok(p, len) || !crate::arch::usercopy::read(p, &mut v)) {
        return Err(status::BAD_POINTER);
    }
    Ok(v)
}

pub(super) fn send(sub: &VeilSubsystem, h: Handle, data: u64, len: u64, timeout_ms: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    if len > isize::MAX as u64 || (len != 0 && !crate::mm::memory::user_ptr_ok(data, len as usize)) {
        return Err(status::BAD_POINTER);
    }
    let (now, deadline) = wait_for(timeout_ms);
    if s.kind == sock::KIND_UDP {
        if len as usize > CHUNK {
            return Err(status::INVALID_ARGUMENT);
        }
        // A connected UDP socket was checked when it was given its peer.
        let bytes = read_user(data, len as usize)?;
        return st(sock::send(&s, &bytes, None, now, deadline, true)).map(|n| n as Status);
    }
    let mut sent = 0u64;
    while sent < len || len == 0 {
        let n = ((len - sent) as usize).min(CHUNK);
        let bytes = read_user(data + sent, n)?;
        match sock::send(&s, &bytes, None, now, deadline, true) {
            Ok(k) => {
                sent += k as u64;
                if k < n || len == 0 {
                    break; // the time ran out, or it doesn't wait
                }
            }
            Err(_) if sent > 0 => break,
            Err(e) => return Err(status_of(e, false)),
        }
    }
    Ok(sent as Status)
}

pub(super) fn send_to(sub: &VeilSubsystem, proc: &Process, h: Handle, data: u64, len: u64, to: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    if s.kind != sock::KIND_UDP {
        return Err(status::INVALID_ARGUMENT);
    }
    let to = addr_in(to)?;
    if to.0 == [0; 4] || to.1 == 0 || len as usize > CHUNK {
        return Err(status::INVALID_ARGUMENT);
    }
    let bytes = read_user(data, len as usize)?;
    if !may_send(sub, proc, &s, to, true, None)? {
        st(sock::ready_udp(&s))?;
        return Ok(len as Status);
    }
    st(sock::send(&s, &bytes, Some(to), true, None, true)).map(|n| n as Status)
}

pub(super) fn recv(sub: &VeilSubsystem, h: Handle, buf: u64, cap: u64, timeout_ms: u64, from: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    let cap = cap.min(CHUNK as u64) as usize;
    if cap != 0 && !crate::mm::memory::user_ptr_writable(buf, cap) {
        return Err(status::BAD_POINTER);
    }
    if from != 0 {
        addr_out(from, ([0; 4], 0))?;
    }
    let (now, deadline) = wait_for(timeout_ms);
    let got = st(sock::recv(&s, cap, 0, now, deadline))?;
    if !got.data.is_empty() && !crate::arch::usercopy::write(buf, &got.data) {
        return Err(status::BAD_POINTER);
    }
    if let Some(f) = got.from {
        addr_out(from, f)?;
    }
    Ok(got.data.len() as Status)
}

pub(super) fn shutdown(sub: &VeilSubsystem, h: Handle, how: u32) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    if how > net::SHUT_BOTH {
        return Err(status::INVALID_ARGUMENT);
    }
    st(sock::shutdown(&s, how))?;
    Ok(status::OK)
}

pub(super) fn close(sub: &VeilSubsystem, h: Handle) -> Result<Status, Status> {
    sub.handles.lock().remove_if(h, |o| matches!(o, Object::Socket(_))).ok_or(status::BAD_HANDLE)?;
    Ok(status::OK)
}

pub(super) fn address(sub: &VeilSubsystem, h: Handle, which: u32, out: u64) -> Result<Status, Status> {
    let s = socket(sub, h)?;
    if which > net::PEER {
        return Err(status::INVALID_ARGUMENT);
    }
    let a = st(sock::name(&s, which == net::PEER))?;
    addr_out(out, a)?;
    Ok(status::OK)
}

pub(super) fn resolve(sub: &VeilSubsystem, proc: &Process, name: u64, name_len: u64, out: u64, max: u32) -> Result<Status, Status> {
    if name_len == 0 || name_len > net::NAME_MAX as u64 {
        return Err(status::INVALID_ARGUMENT);
    }
    let bytes = read_user(name, name_len as usize)?;
    let text = core::str::from_utf8(&bytes).map_err(|_| status::INVALID_ARGUMENT)?;
    let text = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    if !endpoint::valid_name(&text) {
        // An address isn't looked up: pass it to the calls as one.
        return Err(status::INVALID_ARGUMENT);
    }
    let max = max.min(16) as usize;
    if max != 0 && !crate::mm::memory::user_ptr_writable(out, max * core::mem::size_of::<NetAddr>()) {
        return Err(status::BAD_POINTER);
    }
    need_net(sub, proc, ability::NET_CONNECT, &alloc::format!("looking up {}", text))?;
    let named = may_resolve(proc, &text).map_err(|_| status::DENIED)?;
    st(may_look_up(proc, &text))?;
    let found = st(sock::resolve(&text))?;
    resolved(proc, named, &found);
    let n = found.len().min(max);
    for (i, &ip) in found.iter().take(n).enumerate() {
        put(out + (i * core::mem::size_of::<NetAddr>()) as u64, NetAddr { ip, port: 0, reserved: 0 })?;
    }
    Ok(n as Status)
}

pub(super) fn poll(sub: &VeilSubsystem, list: u64, count: u32, timeout_ms: u64) -> Result<Status, Status> {
    if count > net::POLL_MAX {
        return Err(status::INVALID_ARGUMENT);
    }
    let size = core::mem::size_of::<NetPoll>();
    let mut entries: Vec<NetPoll> = Vec::with_capacity(count as usize);
    for i in 0..count as u64 {
        entries.push(get(list + i * size as u64)?);
    }
    let mut sockets = Vec::with_capacity(entries.len());
    for e in &entries {
        sockets.push(socket(sub, e.socket)?);
    }
    let (now, deadline) = wait_for(timeout_ms);
    let ready = sock::wait(now, deadline, || {
        let mut n = 0;
        for (e, s) in entries.iter_mut().zip(&sockets) {
            e.got = sock::readiness(s) & (e.wanted | net::ERROR | net::HUP);
            n += (e.got != 0) as Status;
        }
        (n > 0).then_some(Ok(n))
    });
    let n = match ready {
        Ok(n) => n,
        Err(sock::WSAEWOULDBLOCK) | Err(sock::WSAETIMEDOUT) => 0,
        Err(e) => return Err(status_of(e, false)),
    };
    for (i, e) in entries.iter().enumerate() {
        put(list + (i * size) as u64, *e)?;
    }
    Ok(n)
}

pub(super) fn info(sub: &VeilSubsystem, out: u64) -> Result<Status, Status> {
    let size: u32 = get(out)?;
    if (size as usize) < core::mem::size_of::<NetInfo>() {
        return Err(status::TOO_SMALL);
    }
    let mut flags = 0;
    if mode_word(sub) & ability::SEC_ENDPOINTS != 0 {
        flags |= net::RESTRICTED;
    }
    if sub.app.abilities() & ability::PERF_FLOWS != 0 {
        flags |= net::FLOWS;
    }
    put(out, NetInfo {
        size: core::mem::size_of::<NetInfo>() as u32,
        flags,
        endpoints: sub.app.endpoints.len() as u32,
        reserved: 0,
        fast: sub.flows.fast.load(Ordering::Relaxed),
        checked: sub.flows.checked.load(Ordering::Relaxed),
        refused: sub.flows.refused.load(Ordering::Relaxed),
    })?;
    Ok(status::OK)
}
