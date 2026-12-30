// =============================================================================
// VEILOS: overlapped socket operations (WIN32_DESIGN.md, I/O)
// =============================================================================
//
// AcceptEx, ConnectEx, and WSARecv and WSASend with an OVERLAPPED. One that
// can't finish at once waits on its socket and ends as any request does
// (io.rs). Each socket works through those of one direction in order.
//
// What waits is looked at again (`pump`) when something may have changed: on
// a loopback connection, whenever the other end does something; on the
// network, by a kernel thread every tick, which sleeps while nothing waits.
//
// Lock order: a socket's `waits`, its state, then the network stack. Nothing
// here is called with a socket's state locked, and requests are finished with
// no lock held.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use nt_abi::socket::{self as abi, SocketIo};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::arch::usercopy;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::io::{self, Request, Waiting};
use crate::nt::socket::*;
use crate::sched::futex;
use crate::sched::process::Process;

/// The most one receive takes at once.
const MOST: usize = 1 << 20;
const MAX_BUFFERS: u64 = 1024;

enum Work {
    /// `into` becomes the connection; its address goes to the first of `at`,
    /// the client's to the second.
    Accept { into: Arc<SocketObj>, at: [u64; 2] },
    /// Then sends `data`.
    Connect { data: Vec<u8> },
    Recv { buffers: Vec<(u64, usize)>, flags: u32, from: u64, from_length: u64 },
    Send { data: Vec<u8>, done: usize, to: Option<([u8; 4], u16)> },
}

impl Work {
    fn sends(&self) -> bool {
        matches!(self, Work::Connect { .. } | Work::Send { .. })
    }
}

struct Op {
    request: Arc<Request>,
    work: Work,
}

#[derive(Default)]
pub struct Waits(Mutex<VecDeque<Op>>);

/// How one ended: a status and count of bytes, with what to write where; or
/// a Winsock error.
type End = Res<(NtStatus, u64, Vec<(u64, Vec<u8>)>)>;

impl Waiting for SocketObj {
    fn forget(&self, request: &Arc<Request>) {
        let gone = {
            let mut waits = self.waits.0.lock();
            waits.iter().position(|op| Arc::ptr_eq(&op.request, request)).and_then(|i| waits.remove(i))
        };
        drop(gone);
    }
}

/// The status an operation ends with for a Winsock error. (ws2_32 turns them
/// back in WSAGetOverlappedResult, and libuv does so itself.)
fn status_of(e: u32) -> NtStatus {
    match e {
        WSAECONNRESET => status::CONNECTION_RESET,
        WSAECONNREFUSED => status::CONNECTION_REFUSED,
        WSAETIMEDOUT => status::IO_TIMEOUT,
        WSAENOTCONN => status::INVALID_CONNECTION,
        WSAESHUTDOWN => status::PIPE_DISCONNECTED,
        WSAENETUNREACH | WSAENETDOWN => status::NETWORK_UNREACHABLE,
        WSAENOBUFS => status::INSUFFICIENT_RESOURCES,
        WSAEFAULT => status::ACCESS_VIOLATION,
        WSAEACCES => status::ACCESS_DENIED,
        _ => status::INVALID_PARAMETER,
    }
}

// -----| one step |-----

/// Would a receive on `s` give an answer now?
fn may_recv(s: &SocketObj) -> bool {
    {
        let st = s.state.lock();
        if st.shut_read || matches!(st.conn, Conn::Fresh | Conn::Listen { .. }) {
            return true;
        }
    }
    readiness(s) & (POLL_READ | POLL_ERROR | POLL_HUP) != 0
}

/// Carry `op` on. Some: it has ended, and is claimed. `moved` is set if the
/// other end of a connection may care.
fn attempt(s: &SocketObj, op: &mut Op, moved: &mut bool) -> Option<End> {
    let r = &op.request;
    match &mut op.work {
        Work::Accept { into, at } => {
            let listening = matches!(s.state.lock().conn, Conn::Listen { .. });
            if (listening && readiness(s) & POLL_READ == 0) || !r.claim() {
                return None;
            }
            let (conn, local, peer) = match take_connection(s) {
                Some(Ok(c)) => c,
                Some(Err(e)) => return Some(Err(e)),
                None => {
                    r.unclaim();
                    return None;
                }
            };
            into.become_connection(conn, local, peer);
            *moved = true;
            let addresses = [(at[0], sockaddr(local).to_vec()), (at[1], sockaddr(peer).to_vec())];
            Some(Ok((status::SUCCESS, 0, Vec::from(addresses))))
        }
        Work::Connect { data } => {
            let ended = match connect_done(s) {
                Some(r) => r,
                None if given_up(s) => Err(WSAETIMEDOUT),
                None => return None,
            };
            if ended.is_ok() && !data.is_empty() {
                op.work = Work::Send { data: core::mem::take(data), done: 0, to: None };
                return attempt(s, op, moved);
            }
            if !r.claim() {
                return None;
            }
            if ended.is_err() {
                undo_connect(s);
            }
            Some(ended.map(|_| (status::SUCCESS, 0, Vec::new())))
        }
        Work::Recv { buffers, flags, from, from_length } => {
            if !may_recv(s) || !r.claim() {
                return None;
            }
            let mut out = Vec::new();
            let room = buffers.iter().fold(0usize, |n, b| n.saturating_add(b.1)).min(MOST);
            // A receive of nothing ends when there's something, and leaves it
            // there: event loops with many sockets wait this way.
            if room == 0 && (s.kind == KIND_TCP || *flags & MSG_PEEK != 0) {
                let r = if s.kind == KIND_TCP { empty_recv(s, false) } else { Ok(0) };
                return Some(r.map(|_| (status::SUCCESS, 0, out)));
            }
            let got = match recv_quietly(s, room, *flags, true, None) {
                Err(WSAEWOULDBLOCK) => {
                    r.unclaim(); // a call that waited took it
                    return None;
                }
                Err(e) => return Some(Err(e)),
                Ok(got) => got,
            };
            *moved = true;
            let mut rest = &got.data[..];
            for &(at, len) in buffers.iter() {
                let (part, after) = rest.split_at(len.min(rest.len()));
                if !part.is_empty() {
                    out.push((at, part.to_vec()));
                }
                rest = after;
            }
            if let (Some(p), true) = (got.from, *from != 0) {
                out.push((*from, sockaddr(p).to_vec()));
                out.push((*from_length, Vec::from(16u32.to_le_bytes())));
            }
            let st = if got.truncated { status::BUFFER_OVERFLOW } else { status::SUCCESS };
            Some(Ok((st, got.data.len() as u64, out)))
        }
        Work::Send { data, done, to } => {
            let ended = loop {
                let r = if s.kind == KIND_UDP { send_udp(s, data, *to) } else { send_some(s, &data[*done..]) };
                match r {
                    Err(WSAEWOULDBLOCK) => return None,
                    Err(e) => break Err(e),
                    Ok(n) => {
                        *done += n;
                        *moved = true;
                        if *done >= data.len() {
                            break Ok((status::SUCCESS, *done as u64, Vec::new()));
                        }
                    }
                }
            };
            r.claim().then_some(ended)
        }
    }
}

// -----| looking again |-----

/// Carry on with what waits on `s`, and then on the other ends of the
/// connections that this moves.
pub fn pump(s: Arc<SocketObj>) {
    let mut next = Vec::from([s]);
    while let Some(s) = next.pop() {
        let mut ended = Vec::new();
        let mut moved = false;
        {
            let mut waits = s.waits.0.lock();
            // (Receiving, sending): the first of each that can't go on holds
            // up those behind it.
            let mut stuck = [false; 2];
            let mut i = 0;
            while i < waits.len() {
                let way = waits[i].work.sends() as usize;
                if stuck[way] {
                    i += 1;
                } else if let Some(end) = attempt(&s, &mut waits[i], &mut moved) {
                    ended.extend(waits.remove(i).map(|op| (op, end)));
                } else {
                    // (One that's being cancelled is taken out by that.)
                    stuck[way] = !waits[i].request.is_claimed();
                    i += 1;
                }
            }
        }
        for (op, end) in ended {
            match end {
                Ok((st, n, data)) => op.request.finish(st, n, data),
                Err(e) => op.request.finish(status_of(e), 0, None),
            }
        }
        if moved {
            next.extend(peer_of(&s));
        }
    }
}

fn peer_of(s: &SocketObj) -> Option<Arc<SocketObj>> {
    let end = match &s.state.lock().conn {
        Conn::Loop { pair, server } => pair.ends[!*server as usize].lock().clone(),
        _ => return None,
    };
    end.upgrade()
}

/// `s` did something its loopback peer may be waiting for.
pub fn pump_peer(s: &SocketObj) {
    if let Some(p) = peer_of(s) {
        pump(p);
    }
}

/// The same, for the client's or the server's end of a pair.
pub fn pump_end(pair: &LoopPair, server: bool) {
    let end = pair.ends[server as usize].lock().clone();
    if let Some(s) = end.upgrade() {
        pump(s);
    }
}

/// The socket is closed: what waits on it ends as cancelled.
pub fn abandon(s: &SocketObj) {
    let ops = core::mem::take(&mut *s.waits.0.lock());
    for op in ops {
        if op.request.claim() {
            op.request.finish(status::CANCELLED, 0, None);
        }
    }
}

// -----| the network's |-----

/// Sockets on the network with something waiting.
static ON_NETWORK: Mutex<Vec<Weak<SocketObj>>> = Mutex::new(Vec::new());
static WATCHED: AtomicBool = AtomicBool::new(false);

fn watch(s: &SocketObj) {
    let network = match &s.state.lock().conn {
        Conn::Tcp(_) | Conn::Udp(_) => true,
        Conn::Listen { waiting, .. } => !waiting.is_empty(),
        _ => false,
    };
    if !network {
        return;
    }
    {
        let mut list = ON_NETWORK.lock();
        if list.iter().any(|w| w.ptr_eq(&s.me)) {
            return;
        }
        list.push(s.me.clone());
    }
    if !WATCHED.swap(true, Ordering::AcqRel) {
        crate::sched::kthread::spawn("socket-io", watcher);
    }
    futex::wake(io::key_of(&WATCHED), 1);
}

/// The question `s` waited for was answered (net/online.rs): its connection
/// starts, or has failed.
pub fn answered(s: Arc<SocketObj>) {
    settle(&s);
    pump(s.clone());
    watch(&s);
}

fn watcher() {
    loop {
        let list = ON_NETWORK.lock().clone();
        for w in &list {
            if let Some(s) = w.upgrade() {
                pump(s);
            }
        }
        // Those with nothing left, seen with the list locked: `watch` puts one
        // back that gets more.
        let mut held = Vec::new();
        ON_NETWORK.lock().retain(|w| match w.upgrade() {
            Some(s) => {
                let keep = !s.waits.0.lock().is_empty();
                held.push(s);
                keep
            }
            None => false,
        });
        // With no lock held: this may be the last use of one.
        drop(held);
        let idle = ON_NETWORK.lock().is_empty();
        let until = if idle { None } else { Some(now() + 1) };
        let _ = futex::wait(io::key_of(&WATCHED), || Some(!idle || ON_NETWORK.lock().is_empty()), until);
    }
}

// -----| the call |-----

/// The buffers listed at `at`, for reading, or (`filled`) to be written to.
fn buffers_of(at: u64, count: u64, filled: bool) -> Res<Vec<(u64, usize)>> {
    if count > MAX_BUFFERS {
        return Err(WSAEINVAL);
    }
    if count > 0 && !ptr_ok(at, count as usize * 16) {
        return Err(WSAEFAULT);
    }
    let mut list = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { ((at + i * 16) as *const u32).read_unaligned() } as usize;
        let p = unsafe { ((at + i * 16 + 8) as *const u64).read_unaligned() };
        if !(if filled { out_ok(p, len) } else { ptr_ok(p, len) }) {
            return Err(WSAEFAULT);
        }
        list.push((p, len));
    }
    Ok(list)
}

fn gather(buffers: &[(u64, usize)]) -> Res<Vec<u8>> {
    let mut data = Vec::new();
    let total = buffers.iter().fold(0usize, |n, b| n.saturating_add(b.1));
    data.try_reserve_exact(total).map_err(|_| WSAENOBUFS)?;
    for &(at, len) in buffers {
        if len > 0 {
            data.extend_from_slice(unsafe { core::slice::from_raw_parts(at as *const u8, len) });
        }
    }
    Ok(data)
}

/// VEIL_SOCKET's IO: begin the SocketIo at `args`. A failure to begin is a
/// Winsock error, and nothing hears of it but the caller.
pub fn begin(proc: &Process, s: &Arc<SocketObj>, args: u64) -> Res<NtStatus> {
    if !ptr_ok(args, core::mem::size_of::<SocketIo>()) {
        return Err(WSAEFAULT);
    }
    let a = unsafe { core::ptr::read_unaligned(args as *const SocketIo) };
    if !out_ok(a.iosb, 16) {
        return Err(WSAEFAULT);
    }
    let buffers = buffers_of(a.buffers, a.count, matches!(a.kind, abi::ACCEPT | abi::RECV))?;
    let (mut to, mut ask) = (None, None);
    let mut lost = false;
    let work = match a.kind {
        abi::ACCEPT => {
            let into = socket_of(proc, a.accept)?;
            let &[(own, 16..), (client, 16..)] = &buffers[..] else { return Err(WSAEFAULT) };
            let fresh = {
                let st = into.state.lock();
                matches!(st.conn, Conn::Fresh) && st.local.is_none()
            };
            if into.kind != KIND_TCP || !fresh || !matches!(s.state.lock().conn, Conn::Listen { .. }) {
                return Err(WSAEINVAL);
            }
            Work::Accept { into, at: [own, client] }
        }
        abi::CONNECT => {
            let at = read_sockaddr(a.address)?;
            if s.kind != KIND_TCP || s.local().is_none() {
                return Err(WSAEINVAL); // ConnectEx wants a bound socket
            }
            ask = may_reach(proc, s, at, false)?;
            to = Some(at);
            Work::Connect { data: gather(&buffers)? }
        }
        abi::RECV => {
            if a.address != 0 && (!out_ok(a.address, 16) || !out_ok(a.address_length, 4)) {
                return Err(WSAEFAULT);
            }
            Work::Recv { buffers, flags: a.flags, from: a.address, from_length: a.address_length }
        }
        abi::SEND => {
            let to = if a.address != 0 { Some(read_sockaddr(a.address)?) } else { None };
            // (The user is being asked: `may_send`.)
            lost = !may_send(proc, s, to, true)?;
            Work::Send { data: gather(&buffers)?, done: 0, to }
        }
        _ => return Err(WSAEOPNOTSUPP),
    };
    let event = io::begin_event(proc, a.event).map_err(|_| WSAEINVAL)?;
    // Once an attempt has begun, how it goes is the request's to tell.
    let refused = match to {
        Some(to) => match connect(s, to, true, None, false, ask) {
            Ok(()) | Err(WSAEWOULDBLOCK) => None,
            Err(e @ (WSAECONNREFUSED | WSAENETUNREACH)) => Some(e),
            Err(WSAEACCES) => {
                crate::security::token::refused(proc, "another program's port on this machine");
                return Err(WSAEACCES);
            }
            Err(e) => return Err(e),
        },
        None => None,
    };
    s.io.signaled.store(false, Ordering::Release);
    let request = Request::new(proc, s.io.clone(), a.iosb, event.clone(), a.context);
    request.waits_at(s.me.clone());
    if let Some(e) = refused {
        if request.claim() {
            request.finish(status_of(e), 0, None);
        }
        return Ok(status::PENDING);
    }
    let mut op = Op { request: request.clone(), work };
    let connecting = to.is_some();
    let mut moved = false;
    let ended = {
        let mut waits = s.waits.0.lock();
        let behind = waits.iter().any(|w| w.work.sends() == op.work.sends());
        let ended = match &op.work {
            Work::Send { data, .. } if lost => request.claim().then(|| Ok((status::SUCCESS, data.len() as u64, Vec::new()))),
            _ if behind => None,
            _ => attempt(s, &mut op, &mut moved),
        };
        if ended.is_none() {
            waits.push_back(op);
        }
        ended
    };
    if moved {
        pump_peer(s);
    }
    match ended {
        None => {
            watch(s);
            Ok(status::PENDING)
        }
        Some(Err(e)) if connecting => {
            request.finish(status_of(e), 0, None);
            Ok(status::PENDING)
        }
        Some(Err(e)) => {
            request.ended_in_call();
            s.io.ended_now(None, 0, status_of(e), 0);
            Err(e)
        }
        Some(Ok((st, n, data))) => {
            request.ended_in_call();
            for (at, bytes) in data {
                if !usercopy::write(at, &bytes) {
                    return Err(WSAEFAULT);
                }
            }
            usercopy::put(a.iosb, [st as u32 as u64, n]);
            s.io.ended_now(event.as_deref(), a.context, st, n);
            Ok(st)
        }
    }
}
