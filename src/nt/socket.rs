// -----| Sockets for Win32 programs |-----
//
// What ws2_32.dll stands on: one syscall, VEIL_SOCKET(op, ...), over kernel
// socket objects that live in a process's handle table like files do, so a
// SOCKET is a handle that closes, duplicates and is inherited like one.
//
//   TCP and UDP go through the kernel's smoltcp stack (network.rs).
//   TCP to 127.0.0.1 never reaches smoltcp: a connection there is a pair of
//   byte queues in the kernel, made when a program connects to a listener on
//   this machine. (smoltcp has no loopback on the virtio interface.)
//   DNS is smoltcp's resolver, waited on here.
//
// Operations that go on after their call returns (overlapped ones) are in
// sockio.rs.
//
// Errors come back as 0xE000_0000 | the Winsock error number, which ws2_32
// hands to WSASetLastError. Blocking calls wait in the kernel, polling the
// stack themselves, and honour the socket's non-blocking flag and timeouts.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use nt_abi::{status, NtStatus};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::{dns, tcp, udp};
use smoltcp::time::Duration;
use crate::security::token;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address};
use spin::Mutex;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::arch::usercopy;
use crate::net::network::{NetworkStack, NETWORK};
use crate::net::online::Question;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::KernelObjectRef;
use crate::security::capability::Capability;
use crate::sched::process::Process;

// -----| errors |-----

/// Only for a thread that is ending (nt::process::STOPPED).
pub(crate) const WSAEINTR: u32 = 10004;
pub(crate) const WSAEACCES: u32 = 10013;
pub(crate) const WSAEFAULT: u32 = 10014;
pub(crate) const WSAEINVAL: u32 = 10022;
pub(crate) const WSAEWOULDBLOCK: u32 = 10035;
pub(crate) const WSAEALREADY: u32 = 10037;
pub(crate) const WSAENOTSOCK: u32 = 10038;
pub(crate) const WSAEDESTADDRREQ: u32 = 10039;
pub(crate) const WSAEOPNOTSUPP: u32 = 10045;
pub(crate) const WSAEAFNOSUPPORT: u32 = 10047;
pub(crate) const WSAEADDRINUSE: u32 = 10048;
pub(crate) const WSAENETDOWN: u32 = 10050;
pub(crate) const WSAENETUNREACH: u32 = 10051;
pub(crate) const WSAECONNRESET: u32 = 10054;
pub(crate) const WSAENOBUFS: u32 = 10055;
pub(crate) const WSAEISCONN: u32 = 10056;
pub(crate) const WSAENOTCONN: u32 = 10057;
pub(crate) const WSAESHUTDOWN: u32 = 10058;
pub(crate) const WSAEMSGSIZE: u32 = 10040;
pub(crate) const WSAETIMEDOUT: u32 = 10060;
pub(crate) const WSAECONNREFUSED: u32 = 10061;
pub(crate) const WSAHOST_NOT_FOUND: u32 = 11001;
pub(crate) const WSATRY_AGAIN: u32 = 11002;

fn wsa(e: u32) -> NtStatus {
    (0xE000_0000 | e) as NtStatus
}

pub(crate) type Res<T> = Result<T, u32>;

// -----| sizes and times |-----

const TCP_RECEIVE: usize = 512 * 1024;
const TCP_SEND: usize = 256 * 1024;
const LOOP_BUFFER: usize = 256 * 1024;
const UDP_SLOTS: usize = 64;
const UDP_BUFFER: usize = 64 * 1024;
/// How long a connection attempt may take before WSAETIMEDOUT (Windows gives
/// up after about 21 seconds).
pub(super) const CONNECT_MS: u64 = 21_000;
/// How long a lookup waits for the DNS server.
const RESOLVE_MS: u64 = 10_000;
/// A closed connection's last data and FIN get this long to go out.
const CLOSE_LINGER_MS: u64 = 60_000;
const MAX_BACKLOG: usize = 8;

pub(crate) const KIND_TCP: u32 = 1;
pub(crate) const KIND_UDP: u32 = 2;

const LOOPBACK: [u8; 4] = [127, 0, 0, 1];

pub(crate) fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

// -----| ports |-----

/// (0: none given yet.)
static NEXT_PORT: AtomicU16 = AtomicU16::new(0);

/// A port from the dynamic range (49152-65535), not one a loopback listener has.
fn ephemeral_port() -> u16 {
    loop {
        let p = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        if p < 49152 {
            NEXT_PORT.store(crate::net::network::some_ephemeral_port(), Ordering::Relaxed);
            continue;
        }
        if !LOOP_LISTENERS.lock().iter().any(|l| l.port == p) {
            return p;
        }
    }
}

// -----| loopback connections |-----

/// One direction of a loopback connection.
struct Flow {
    data: VecDeque<u8>,
    /// The sender shut down or closed: once drained, reads return 0.
    finished: bool,
    /// The receiver closed: sends fail.
    abandoned: bool,
}

impl Flow {
    fn new() -> Self {
        Flow { data: VecDeque::new(), finished: false, abandoned: false }
    }
}

/// A connection to 127.0.0.1: the client writes `up` and reads `down`.
pub struct LoopPair {
    up: Mutex<Flow>,
    down: Mutex<Flow>,
    client_port: u16,
    /// The client's socket and the server's, for what they wait for
    /// (sockio.rs).
    pub(super) ends: [Mutex<Weak<SocketObj>>; 2],
}

impl LoopPair {
    fn outgoing(&self, server: bool) -> &Mutex<Flow> {
        if server { &self.down } else { &self.up }
    }
    fn incoming(&self, server: bool) -> &Mutex<Flow> {
        if server { &self.up } else { &self.down }
    }
}

/// A loopback listener: connections wait here until accepted.
struct LoopListener {
    port: u16,
    backlog: usize,
    pending: Arc<Mutex<VecDeque<Arc<LoopPair>>>>,
    at: Weak<SocketObj>,
    /// The socket's.
    container: Option<token::Sid>,
}

static LOOP_LISTENERS: Mutex<Vec<LoopListener>> = Mutex::new(Vec::new());

// -----| the socket object |-----

pub(super) enum Conn {
    /// Made, not yet connected or listening.
    Fresh,
    /// A smoltcp TCP socket: connecting, connected, or done.
    Tcp(SocketHandle),
    /// Listening: smoltcp sockets waiting for connections (none when bound to
    /// 127.0.0.1 only), and the loopback queue.
    Listen { port: u16, waiting: Vec<SocketHandle>, pending: Arc<Mutex<VecDeque<Arc<LoopPair>>>> },
    /// One end of a loopback connection.
    Loop { pair: Arc<LoopPair>, server: bool },
    Udp(SocketHandle),
}

pub(super) struct State {
    pub(super) conn: Conn,
    /// Address and port given by bind (or chosen at connect).
    pub(super) local: Option<([u8; 4], u16)>,
    /// Where a connected (or UDP default) peer is.
    pub(super) peer: Option<([u8; 4], u16)>,
    connecting: bool,
    /// `connecting` waits for the user to say whether the program may go
    /// online: nothing has gone out, and `conn` is still Fresh (`settle`).
    ask: Option<Arc<Question>>,
    /// Its peer was given to it (UDP) before the user was asked: they are at
    /// the first datagram.
    unasked: bool,
    /// When the attempt `connecting` is about started (ticks, ms): it is
    /// given up CONNECT_MS after.
    pub(super) connect_started: u64,
    pub(super) shut_read: bool,
    shut_write: bool,
    /// SO_ERROR: the last asynchronous failure, read once.
    error: u32,
}

pub struct SocketObj {
    pub(crate) kind: u32,
    /// The container of the program that made it, whoever has it now. What's
    /// on this machine meets only its like: see `connect`.
    container: Option<token::Sid>,
    /// Itself.
    pub(super) me: Weak<SocketObj>,
    pub(super) state: Mutex<State>,
    /// Overlapped operations under way (sockio.rs).
    pub(super) waits: crate::nt::sockio::Waits,
    nonblocking: AtomicBool,
    /// SO_RCVTIMEO and SO_SNDTIMEO in milliseconds; 0 means wait for ever.
    recv_timeout: AtomicU32,
    send_timeout: AtomicU32,
    /// Options kept to be read back: TCP_NODELAY, SO_KEEPALIVE, SO_RCVBUF,
    /// SO_SNDBUF, SO_REUSEADDR, SO_BROADCAST, SO_LINGER.
    options: Mutex<[u64; 8]>,
    /// Destinations this (UDP) socket was approved to send to by a declared
    /// endpoint under perf.flows (native/net.rs): not checked again while
    /// the program's abilities stay as they were.
    pub(crate) flows: crate::native::net::FlowCache,
    /// Its completion port (nt/io.rs).
    pub io: Arc<crate::nt::io::FileIo>,
}

impl SocketObj {
    fn new(kind: u32, conn: Conn, container: Option<token::Sid>) -> Arc<Self> {
        Arc::new_cyclic(|me| SocketObj {
            kind,
            container,
            me: me.clone(),
            waits: Default::default(),
            state: Mutex::new(State { conn, local: None, peer: None, connecting: false, ask: None, unasked: false, connect_started: 0, shut_read: false, shut_write: false, error: 0 }),
            nonblocking: AtomicBool::new(false),
            recv_timeout: AtomicU32::new(0),
            send_timeout: AtomicU32::new(0),
            options: Mutex::new([0, 0, 65536, 65536, 0, 0, 0, 0]),
            flows: crate::native::net::FlowCache::new(),
            io: crate::nt::io::FileIo::new(false),
        })
    }

    /// A new socket of `proc`'s, TCP or UDP (`kind`).
    pub(crate) fn open(proc: &Process, kind: u32) -> Res<Arc<SocketObj>> {
        if kind != KIND_TCP && kind != KIND_UDP {
            return Err(WSAEOPNOTSUPP);
        }
        Ok(SocketObj::new(kind, Conn::Fresh, token::container_of(proc)))
    }

    /// A new socket becomes the server's end of a connection.
    pub(super) fn become_connection(&self, conn: Conn, local: ([u8; 4], u16), peer: ([u8; 4], u16)) {
        if let Conn::Loop { pair, .. } = &conn {
            *pair.ends[1].lock() = self.me.clone();
        }
        let mut st = self.state.lock();
        st.conn = conn;
        st.local = Some(local);
        st.peer = Some(peer);
    }

    /// Where it is bound (or was given at connect).
    pub(crate) fn local(&self) -> Option<([u8; 4], u16)> {
        self.state.lock().local
    }

    fn deadline(&self, sending: bool) -> Option<u64> {
        let ms = if sending { &self.send_timeout } else { &self.recv_timeout }.load(Ordering::Relaxed);
        (ms != 0).then(|| now() + ms as u64)
    }
}

impl Drop for SocketObj {
    fn drop(&mut self) {
        crate::nt::sockio::abandon(self);
        let state = self.state.get_mut();
        match core::mem::replace(&mut state.conn, Conn::Fresh) {
            Conn::Fresh => {}
            Conn::Tcp(h) => net_quiet(|s| s.close_tcp_gracefully(h, now() + CLOSE_LINGER_MS)),
            Conn::Udp(h) => net_quiet(|s| s.close_socket(h)),
            Conn::Listen { waiting, pending, .. } => {
                LOOP_LISTENERS.lock().retain(|l| !Arc::ptr_eq(&l.pending, &pending));
                // Connections never accepted are refused now.
                let refused = core::mem::take(&mut *pending.lock());
                for pair in refused {
                    pair.down.lock().finished = true;
                    pair.up.lock().abandoned = true;
                    crate::nt::sockio::pump_end(&pair, false);
                }
                net_quiet(|s| {
                    for h in waiting {
                        s.sockets.get_mut::<tcp::Socket>(h).abort();
                        s.close_tcp_gracefully(h, now() + CLOSE_LINGER_MS);
                    }
                });
            }
            Conn::Loop { pair, server } => {
                pair.outgoing(server).lock().finished = true;
                pair.incoming(server).lock().abandoned = true;
                crate::nt::sockio::pump_end(&pair, !server);
            }
        }
    }
}

// -----| waiting |-----

/// Run `f` on the network stack, after letting it move.
fn net<T>(f: impl FnOnce(&mut NetworkStack) -> T) -> Res<T> {
    let mut guard = NETWORK.lock();
    let stack = guard.as_mut().ok_or(WSAENETDOWN)?;
    stack.poll();
    Ok(f(stack))
}

/// `net` for what only looks at a socket.
fn look<T>(f: impl FnOnce(&mut NetworkStack) -> T) -> Res<T> {
    let mut guard = NETWORK.lock();
    let stack = guard.as_mut().ok_or(WSAENETDOWN)?;
    crate::net::network::poll_to_look(stack);
    Ok(f(stack))
}

fn net_quiet(f: impl FnOnce(&mut NetworkStack)) {
    if let Some(stack) = NETWORK.lock().as_mut() {
        f(stack);
    }
}

/// Ask `ready` until it has an answer, waiting between tries. None for
/// `deadline` waits for ever; `nonblocking` answers WSAEWOULDBLOCK at once.
pub(crate) fn wait<T>(nonblocking: bool, deadline: Option<u64>, mut ready: impl FnMut() -> Option<Res<T>>) -> Res<T> {
    loop {
        if let Some(r) = ready() {
            return r;
        }
        if nonblocking {
            return Err(WSAEWOULDBLOCK);
        }
        if deadline.is_some_and(|d| now() >= d) {
            return Err(WSAETIMEDOUT);
        }
        if crate::sched::kthread::kill_pending() {
            return Err(WSAEINTR);
        }
        crate::nt::syscalls::wait_a_little();
    }
}

// -----| addresses |-----

pub(super) fn read_sockaddr(p: u64) -> Res<([u8; 4], u16)> {
    if !ptr_ok(p, 16) {
        return Err(WSAEFAULT);
    }
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 16) };
    if u16::from_le_bytes([b[0], b[1]]) != 2 {
        return Err(WSAEAFNOSUPPORT);
    }
    Ok(([b[4], b[5], b[6], b[7]], u16::from_be_bytes([b[2], b[3]])))
}

/// A sockaddr_in.
pub(super) fn sockaddr((ip, port): ([u8; 4], u16)) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0] = 2;
    b[2..4].copy_from_slice(&port.to_be_bytes());
    b[4..8].copy_from_slice(&ip);
    b
}

fn write_sockaddr(p: u64, at: ([u8; 4], u16)) {
    if p == 0 || !out_ok(p, 16) {
        return;
    }
    let b = sockaddr(at);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, 16) };
}

fn endpoint((ip, port): ([u8; 4], u16)) -> IpEndpoint {
    IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::new(ip[0], ip[1], ip[2], ip[3])), port)
}

fn from_endpoint(e: IpEndpoint) -> ([u8; 4], u16) {
    let ip = match e.addr {
        IpAddress::Ipv4(a) => a.octets(),
        #[allow(unreachable_patterns)]
        _ => [0; 4],
    };
    (ip, e.port)
}

pub(crate) fn is_loopback(ip: [u8; 4]) -> bool {
    ip[0] == 127
}

/// Is it one of this machine's own addresses on the network?
fn is_own(ip: [u8; 4]) -> bool {
    ip == own_ip() || crate::net::network::local_nets().iter().any(|n| n.ip.address().octets() == ip)
}

/// This machine's address on the network.
fn own_ip() -> [u8; 4] {
    crate::net::network::NETWORK_CONFIG.lock().ip.address().octets()
}

fn write_out(p: u64, v: u64) {
    if p != 0 && out_ok(p, 8) {
        unsafe { (p as *mut u64).write_unaligned(v) };
    }
}

// -----| the syscall |-----

pub(super) fn socket_of(proc: &Process, h: u64) -> Res<Arc<SocketObj>> {
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Socket(s)) => Ok(s),
        _ => Err(WSAENOTSOCK),
    }
}

/// Security Mode (security/mode.rs): reaching past this machine needs a
/// capability; loopback doesn't.
fn net_cap(proc: &Process, cap: Capability, what: &str) -> Res<()> {
    crate::security::mode::require(proc, cap, what).map_err(|_| WSAEACCES)
}

/// The program's network rules for an operation that reaches past this
/// machine (native/net.rs): its declared endpoints (sec.endpoints,
/// perf.flows) if it has a manifest, and the firewall (net/network.rs),
/// checked in the program's own mode; and its user, who may be being asked
/// (net/online.rs): the question it waits for, then.
fn reach(proc: &Process, s: &SocketObj, listen: bool, (ip, port): ([u8; 4], u16), sending: bool) -> Res<Option<Arc<Question>>> {
    use crate::native::net::{check, Passed, Reach};
    let how = if listen { Reach::Listen } else { Reach::Out };
    // Connecting a UDP socket sends nothing: programs do it to learn which
    // way they'd go. They're asked about at the first datagram. (And sending on
    // a TCP connection there is already.)
    let ask = (s.kind == KIND_UDP) == sending;
    let r = check(proc, Some(&s.flows), s.kind == KIND_UDP, how, ip, port, ask).map_err(|_| WSAEACCES)?;
    if s.kind == KIND_UDP && !listen && !sending {
        s.state.lock().unasked = matches!(r, Passed::Asked(_) | Passed::NotAsked);
        return Ok(None);
    }
    Ok(match r {
        Passed::Asked(q) => Some(q),
        _ => None,
    })
}

/// May `proc` send the datagram to `to` (None: the socket's peer)? True: yes.
/// While its user is asked, a call that waits (not `nonblocking`) waits for
/// them; for another, false: the datagram is lost, as on a network.
pub(super) fn may_send(proc: &Process, s: &SocketObj, to: Option<([u8; 4], u16)>, nonblocking: bool) -> Res<bool> {
    if s.kind == KIND_TCP {
        // There's a connection, or it fails.
        if let Some(to) = to {
            may_reach(proc, s, to, true)?;
        }
        return Ok(true);
    }
    let deadline = s.deadline(true);
    loop {
        let at = match to {
            Some(to) => to,
            None => {
                let st = s.state.lock();
                match st.peer {
                    Some(peer) if st.unasked => peer,
                    // Checked when it was connected.
                    _ => return Ok(true),
                }
            }
        };
        match may_reach(proc, s, at, true)? {
            None => {
                if to.is_none() {
                    s.state.lock().unasked = false;
                }
                return Ok(true);
            }
            Some(_) if nonblocking => {
                ready_udp(s)?;
                return Ok(false);
            }
            Some(q) => {
                if q.wait(deadline).is_none() {
                    return Err(if crate::sched::kthread::kill_pending() { WSAEINTR } else { WSAETIMEDOUT });
                }
            }
        }
    }
}

/// May `proc` reach `to` (connecting, or `sending` a datagram)? The question
/// that waits for, if its user is being asked.
pub(super) fn may_reach(proc: &Process, s: &SocketObj, to: ([u8; 4], u16), sending: bool) -> Res<Option<Arc<Question>>> {
    let (ip, _) = to;
    if !token::may_net(proc, token::Net::To(ip)) {
        return Err(WSAEACCES);
    }
    if is_loopback(ip) {
        return Ok(None); // the rest is `connect`'s
    }
    if s.container.is_some() && is_own(ip) {
        token::refused(proc, "this machine's own address");
        return Err(WSAEACCES);
    }
    net_cap(proc, Capability::NetConnect, if sending { "sending to the network" } else { "connecting to the network" })?;
    let ask = reach(proc, s, false, to, sending)?;
    if !sending {
        crate::security::mode::audit(proc.pid, &alloc::format!("connects to {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
    }
    Ok(ask)
}

/// VEIL_SOCKET(op, a, b, c, [d, e]): see nt_abi.
pub fn call(proc: &Process, op: u64, a: u64, b: u64, c: u64) -> NtStatus {
    let d = stack(4).unwrap_or(0);
    let e = stack(5).unwrap_or(0);
    let r = match op {
        0 => create(proc, a as u32, b),
        1 => socket_of(proc, a).and_then(|s| {
            // A UDP socket on a network address hears from outside.
            let (ip, port) = read_sockaddr(b)?;
            if s.kind == KIND_UDP && !is_loopback(ip) {
                net_cap(proc, Capability::NetBind, "listening on the network")?;
                // A fixed port is a server's; port 0 a client's.
                if port != 0 {
                    if !token::may_net(proc, token::Net::Serve) {
                        return Err(WSAEACCES);
                    }
                    reach(proc, &s, true, (ip, port), false)?;
                }
            }
            bind(&s, (ip, port))
        }),
        2 => socket_of(proc, a).and_then(|s| {
            let to = read_sockaddr(b)?;
            let ask = may_reach(proc, &s, to, false)?;
            // Winsock's never finishes a non-blocking connect in the call,
            // even one on this machine: Chrome takes that for a bug of its
            // own, and ends its network process.
            let nonblocking = s.nonblocking.load(Ordering::Relaxed);
            let r = connect(&s, to, nonblocking, None, false, ask);
            if r == Err(WSAEACCES) {
                token::refused(proc, "another program's port on this machine");
            }
            if nonblocking && s.kind == KIND_TCP && r.is_ok() { Err(WSAEWOULDBLOCK) } else { r }
        }),
        3 | 14 if !token::may_net(proc, if op == 3 { token::Net::Serve } else { token::Net::Any }) => Err(WSAEACCES),
        3 => socket_of(proc, a).and_then(|s| {
            let local = s.state.lock().local;
            if let Some(at) = local.filter(|&(ip, _)| !is_loopback(ip)) {
                net_cap(proc, Capability::NetBind, "listening on the network")?;
                reach(proc, &s, true, at, false)?;
            }
            listen(&s, b as usize)
        }),
        4 => socket_of(proc, a).and_then(|s| accept(proc, &s, b, c)),
        5 => socket_of(proc, a).and_then(|s| send_user(proc, &s, b, c as usize, None)).map(|n| write_out(d, n as u64)),
        6 => socket_of(proc, a).and_then(|s| recv_user(&s, b, c as usize, e as u32, None)).map(|n| write_out(d, n as u64)),
        7 => socket_of(proc, a).and_then(|s| {
            let to = read_sockaddr(e)?;
            send_user(proc, &s, b, c as usize, Some(to))
        }).map(|n| write_out(d, n as u64)),
        8 => socket_of(proc, a).and_then(|s| recv_user(&s, b, c as usize, 0, Some(e))).map(|n| write_out(d, n as u64)),
        9 => socket_of(proc, a).and_then(|s| shutdown(&s, b as u32)),
        10 => poll(proc, a, b as usize, c).map(|n| write_out(d, n as u64)),
        11 => socket_of(proc, a).and_then(|s| name(&s, b != 0).map(|n| write_sockaddr(c, n))),
        12 => socket_of(proc, a).and_then(|s| set_option(&s, b as u32, c)),
        13 => socket_of(proc, a).and_then(|s| get_option(&s, b as u32)).map(|v| write_out(c, v)),
        14 => net_cap(proc, Capability::NetConnect, "looking up a host name")
            .and_then(|_| resolve_user(proc, a, b, c as usize)).map(|n| write_out(d, n as u64)),
        nt_abi::socket::IO => match socket_of(proc, a).and_then(|s| crate::nt::sockio::begin(proc, &s, b)) {
            Ok(st) => return st,
            Err(e) => Err(e),
        },
        _ => Err(WSAEINVAL),
    };
    match r {
        Ok(()) => status::SUCCESS,
        Err(e) => wsa(e),
    }
}

fn create(proc: &Process, kind: u32, out: u64) -> Res<()> {
    let obj = SocketObj::open(proc, kind)?;
    if !out_ok(out, 8) {
        return Err(WSAEFAULT);
    }
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Socket(obj), 0x001F_01FF, 0);
    write_out(out, h as u64);
    Ok(())
}

/// Gives the socket its address (port 0: one chosen).
pub(crate) fn bind(s: &SocketObj, (ip, port): ([u8; 4], u16)) -> Res<()> {
    let mut st = s.state.lock();
    if st.local.is_some() {
        return Err(WSAEINVAL);
    }
    let port = if port == 0 { ephemeral_port() } else { port };
    if s.kind == KIND_UDP && !is_loopback(ip) {
        let h = net(|n| {
            let h = n.sockets.add(new_udp());
            n.sockets.get_mut::<udp::Socket>(h).bind(port).map(|_| h).map_err(|_| WSAEADDRINUSE)
        })??;
        st.conn = Conn::Udp(h);
    }
    st.local = Some((ip, port));
    Ok(())
}

fn new_udp() -> udp::Socket<'static> {
    udp::Socket::new(
        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; UDP_SLOTS], vec![0u8; UDP_BUFFER]),
        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; UDP_SLOTS], vec![0u8; UDP_BUFFER]),
    )
}

fn new_tcp() -> tcp::Socket<'static> {
    tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; TCP_RECEIVE]), tcp::SocketBuffer::new(vec![0u8; TCP_SEND]))
}

/// Connects to `to`, waiting until `limit` (None: until the attempt is
/// given up, CONNECT_MS after it started). `native` (a native app's
/// veil_net_connect): a socket already connecting to `to` waits for that
/// attempt, and one connected to `to` is done; past `limit` with the
/// attempt still going it answers WSAEWOULDBLOCK and the attempt goes on.
/// A failed attempt (refused, or given up: WSAETIMEDOUT) leaves the socket
/// as if never tried. `ask`: the user is being asked whether the program may
/// (net/online.rs), and the attempt starts once they allow it.
pub(crate) fn connect(s: &SocketObj, to: ([u8; 4], u16), nonblocking: bool, limit: Option<u64>, native: bool, ask: Option<Arc<Question>>) -> Res<()> {
    if s.kind == KIND_UDP {
        s.state.lock().peer = Some(to);
        return Ok(());
    }
    'start: {
        let mut st = s.state.lock();
        match st.conn {
            Conn::Fresh | Conn::Tcp(_) if st.connecting && native && st.peer == Some(to) => break 'start,
            Conn::Fresh | Conn::Tcp(_) if st.connecting => return Err(WSAEALREADY),
            Conn::Fresh => {}
            Conn::Tcp(_) | Conn::Loop { .. } if native && st.peer == Some(to) && st.error == 0 => return Ok(()),
            _ => return Err(WSAEISCONN),
        }
        if is_loopback(to.0) {
            // Before taking the listeners' lock: choosing a port takes it too.
            let client_port = st.local.map(|l| l.1).unwrap_or_else(ephemeral_port);
            let listeners = LOOP_LISTENERS.lock();
            // A container's sockets meet those of the same container, and
            // nobody else's, as on Windows. One in a container isn't told
            // whether there is a server; one outside is told there's none.
            let Some(l) = listeners.iter().find(|l| l.port == to.1 && l.container == s.container) else {
                return Err(if s.container.is_some() { WSAEACCES } else { WSAECONNREFUSED });
            };
            let mut pending = l.pending.lock();
            if pending.len() >= l.backlog {
                return Err(WSAECONNREFUSED);
            }
            let ends = [Mutex::new(s.me.clone()), Mutex::new(Weak::new())];
            let pair = Arc::new(LoopPair { up: Mutex::new(Flow::new()), down: Mutex::new(Flow::new()), client_port, ends });
            let listener = l.at.clone();
            pending.push_back(pair.clone());
            st.conn = Conn::Loop { pair, server: false };
            st.local = Some((LOOPBACK, client_port));
            st.peer = Some(to);
            drop(pending);
            drop(listeners);
            drop(st);
            if let Some(l) = listener.upgrade() {
                crate::nt::sockio::pump(l);
            }
            return Ok(());
        }
        if let Some(q) = ask {
            let port = st.local.map(|l| l.1).unwrap_or_else(ephemeral_port);
            st.local = Some((own_ip(), port));
            st.peer = Some(to);
            st.connecting = true;
            st.error = 0;
            st.ask = Some(q.clone());
            drop(st);
            q.tell(s.me.clone());
            // (Answered before that.)
            settle(s);
        } else {
            begin(&mut st, to)?;
        }
    }
    if nonblocking && !native {
        // How it went is for the program to ask, however soon that's known.
        let _ = net(|_| ());
        return Err(WSAEWOULDBLOCK);
    }
    let ask = s.state.lock().ask.clone();
    if let (Some(q), false) = (ask, nonblocking) {
        q.wait(limit);
    }
    let mut r = wait(nonblocking, limit, || match connect_done(s) {
        None if given_up(s) => Some(Err(WSAETIMEDOUT)),
        r => r,
    });
    if r == Err(WSAETIMEDOUT) && !given_up(s) {
        // The caller's own limit, not the attempt's: it goes on.
        r = Err(WSAEWOULDBLOCK);
    }
    if r.is_err() && r != Err(WSAEWOULDBLOCK) {
        undo_connect(s);
    }
    r
}

/// Start the attempt to connect to `to`.
fn begin(st: &mut State, to: ([u8; 4], u16)) -> Res<()> {
    let local_port = st.local.map(|l| l.1).unwrap_or_else(ephemeral_port);
    let h = net(|n| {
        let h = n.sockets.add(new_tcp());
        let cx = n.iface.context();
        match n.sockets.get_mut::<tcp::Socket>(h).connect(cx, endpoint(to), local_port) {
            Ok(()) => Ok(h),
            Err(_) => {
                n.sockets.remove(h);
                Err(WSAENETUNREACH)
            }
        }
    })??;
    st.conn = Conn::Tcp(h);
    st.local = Some((own_ip(), local_port));
    st.peer = Some(to);
    st.connecting = true;
    st.error = 0;
    st.connect_started = now();
    Ok(())
}

/// If the attempt waited for the user and they have answered: start it, or it
/// has failed.
pub(super) fn settle(s: &SocketObj) {
    let mut st = s.state.lock();
    let Some(allow) = st.ask.as_ref().and_then(|q| q.answer()) else { return };
    st.ask = None;
    let r = match st.peer {
        Some(to) if allow => begin(&mut st, to),
        _ => Err(WSAEACCES),
    };
    if let Err(e) = r {
        st.connecting = false;
        st.error = e;
    }
}

/// Has the attempt under way had its time? (Waiting for the user isn't it.)
pub(super) fn given_up(s: &SocketObj) -> bool {
    let st = s.state.lock();
    st.connecting && st.ask.is_none() && now() >= st.connect_started + CONNECT_MS
}

impl State {
    /// Why an attempt that waited for the user never began, until the program
    /// has asked (SO_ERROR).
    fn never_began(&self) -> Option<u32> {
        (matches!(self.conn, Conn::Fresh) && self.peer.is_some() && self.error != 0).then_some(self.error)
    }
}

/// A connect that failed leaves the socket as if never tried.
pub(super) fn undo_connect(s: &SocketObj) {
    let mut st = s.state.lock();
    if let Conn::Tcp(h) = core::mem::replace(&mut st.conn, Conn::Fresh) {
        net_quiet(|n| {
            n.sockets.get_mut::<tcp::Socket>(h).abort();
            n.close_tcp_gracefully(h, now());
        });
    }
    st.connecting = false;
    st.ask = None;
    st.peer = None;
}

/// Has a TCP connection attempt finished? Some(Err) when it failed.
pub(super) fn connect_done(s: &SocketObj) -> Option<Res<()>> {
    settle(s);
    let mut st = s.state.lock();
    if st.ask.is_some() {
        return None;
    }
    if let Some(e) = st.never_began() {
        return Some(Err(e));
    }
    let Conn::Tcp(h) = st.conn else { return Some(Ok(())) };
    if !st.connecting {
        return Some(Ok(()));
    }
    let state = match look(|n| n.sockets.get::<tcp::Socket>(h).state()) {
        Ok(state) => state,
        Err(e) => return Some(Err(e)),
    };
    match state {
        tcp::State::SynSent | tcp::State::SynReceived => None,
        tcp::State::Closed => {
            st.connecting = false;
            st.error = WSAECONNREFUSED;
            Some(Err(WSAECONNREFUSED))
        }
        _ => {
            st.connecting = false;
            Some(Ok(()))
        }
    }
}

pub(crate) fn listen(s: &SocketObj, backlog: usize) -> Res<()> {
    if s.kind != KIND_TCP {
        return Err(WSAEOPNOTSUPP);
    }
    let mut st = s.state.lock();
    match st.conn {
        Conn::Fresh if !st.connecting => {}
        Conn::Listen { .. } => return Ok(()),
        _ => return Err(WSAEISCONN),
    }
    let Some((ip, port)) = st.local else { return Err(WSAEINVAL) };
    let backlog = backlog.clamp(1, MAX_BACKLOG);
    {
        let mut listeners = LOOP_LISTENERS.lock();
        if listeners.iter().any(|l| l.port == port) {
            return Err(WSAEADDRINUSE);
        }
        let pending = Arc::new(Mutex::new(VecDeque::new()));
        listeners.push(LoopListener { port, backlog, pending: pending.clone(), at: s.me.clone(), container: s.container.clone() });
        st.conn = Conn::Listen { port, waiting: Vec::new(), pending };
    }
    // Bound to 127.0.0.1 only: nothing on the network can reach it.
    if !is_loopback(ip) {
        let made = net(|n| {
            let mut waiting = Vec::new();
            for _ in 0..backlog {
                let h = n.sockets.add(new_tcp());
                let endpoint = IpListenEndpoint { addr: None, port };
                if n.sockets.get_mut::<tcp::Socket>(h).listen(endpoint).is_err() {
                    n.sockets.remove(h);
                    break;
                }
                waiting.push(h);
            }
            waiting
        });
        if let (Ok(made), Conn::Listen { waiting, .. }) = (made, &mut st.conn) {
            *waiting = made;
        }
    }
    Ok(())
}

/// A connection that's ready to be accepted, if there is one.
pub(super) fn take_connection(s: &SocketObj) -> Option<Res<(Conn, ([u8; 4], u16), ([u8; 4], u16))>> {
    let mut st = s.state.lock();
    let Conn::Listen { port, waiting, pending } = &mut st.conn else { return Some(Err(WSAEINVAL)) };
    let port = *port;
    if let Some(pair) = pending.lock().pop_front() {
        let peer = (LOOPBACK, pair.client_port);
        return Some(Ok((Conn::Loop { pair, server: true }, (LOOPBACK, port), peer)));
    }
    if waiting.is_empty() {
        return None;
    }
    let found = net(|n| {
        let i = waiting.iter().position(|&h| {
            let sock = n.sockets.get::<tcp::Socket>(h);
            !matches!(sock.state(), tcp::State::Listen | tcp::State::SynReceived | tcp::State::Closed)
        })?;
        let h = waiting[i];
        // Another takes its place in the backlog.
        let fresh = n.sockets.add(new_tcp());
        let _ = n.sockets.get_mut::<tcp::Socket>(fresh).listen(IpListenEndpoint { addr: None, port });
        waiting[i] = fresh;
        let sock = n.sockets.get::<tcp::Socket>(h);
        let local = sock.local_endpoint().map(from_endpoint).unwrap_or((own_ip(), port));
        let peer = sock.remote_endpoint().map(from_endpoint).unwrap_or(([0; 4], 0));
        Some((h, local, peer))
    });
    match found {
        Ok(Some((h, local, peer))) => Some(Ok((Conn::Tcp(h), local, peer))),
        Ok(None) => None,
        Err(e) => Some(Err(e)),
    }
}

fn accept(proc: &Process, s: &SocketObj, out: u64, sa: u64) -> Res<()> {
    if !out_ok(out, 8) {
        return Err(WSAEFAULT);
    }
    let (obj, peer) = accept_one(s, s.nonblocking.load(Ordering::Relaxed), None)?;
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Socket(obj), 0x001F_01FF, 0);
    write_out(out, h as u64);
    write_sockaddr(sa, peer);
    Ok(())
}

/// Waits (until `deadline`; None: for ever) for a connection to a listening
/// socket: its socket and where it comes from.
pub(crate) fn accept_one(s: &SocketObj, nonblocking: bool, deadline: Option<u64>) -> Res<(Arc<SocketObj>, ([u8; 4], u16))> {
    let (conn, local, peer) = wait(nonblocking, deadline, || take_connection(s))?;
    let obj = SocketObj::new(KIND_TCP, Conn::Fresh, s.container.clone());
    obj.become_connection(conn, local, peer);
    Ok((obj, peer))
}

/// Copy from the program first: nothing touches its memory with the stack locked.
fn user_bytes(buf: u64, len: usize) -> Res<Vec<u8>> {
    if len > 0 && !ptr_ok(buf, len) {
        return Err(WSAEFAULT);
    }
    Ok(if len == 0 { Vec::new() } else { unsafe { core::slice::from_raw_parts(buf as *const u8, len) }.to_vec() })
}

fn send_user(proc: &Process, s: &SocketObj, buf: u64, len: usize, to: Option<([u8; 4], u16)>) -> Res<usize> {
    let nonblocking = s.nonblocking.load(Ordering::Relaxed);
    let data = user_bytes(buf, len)?;
    if !may_send(proc, s, to, nonblocking)? {
        return Ok(len);
    }
    send(s, &data, to, nonblocking, s.deadline(true), false)
}

/// Sends `data` (UDP: one datagram, to `to` or the connected peer). TCP
/// waits until `deadline` (None: for ever) for room for all of it; a
/// non-blocking send takes what fits now. Time running out with some sent:
/// that count if `partial` (a native app's), else WSAETIMEDOUT (Winsock's).
pub(crate) fn send(s: &SocketObj, data: &[u8], to: Option<([u8; 4], u16)>, nonblocking: bool, deadline: Option<u64>, partial: bool) -> Res<usize> {
    if s.kind == KIND_UDP {
        return send_udp(s, &data, to);
    }
    let mut done = 0;
    // A blocking send takes it all; a non-blocking one what fits now.
    let r = wait(nonblocking, deadline, || match send_some(s, &data[done..]) {
        Err(WSAEWOULDBLOCK) => None,
        Err(e) => Some(Err(e)),
        Ok(n) => {
            done += n;
            crate::nt::sockio::pump_peer(s);
            (done == data.len() || nonblocking).then_some(Ok(()))
        }
    });
    // Let it start out now rather than at the next tick.
    let _ = net(|_| ());
    match r {
        Ok(()) => Ok(done),
        Err(e) if done > 0 && e == WSAETIMEDOUT && partial => Ok(done),
        Err(e) => Err(e),
    }
}

/// As much of `data` as a TCP connection takes now: at least a byte of it,
/// or WSAEWOULDBLOCK.
pub(super) fn send_some(s: &SocketObj, data: &[u8]) -> Res<usize> {
    let st = s.state.lock();
    if st.shut_write {
        return Err(WSAESHUTDOWN);
    }
    let n = match &st.conn {
        Conn::Loop { pair, server } => {
            let mut flow = pair.outgoing(*server).lock();
            if flow.abandoned {
                return Err(WSAECONNRESET);
            }
            let room = LOOP_BUFFER.saturating_sub(flow.data.len()).min(data.len());
            flow.data.extend(&data[..room]);
            room
        }
        Conn::Tcp(h) => {
            let h = *h;
            net(|n| {
                let sock = n.sockets.get_mut::<tcp::Socket>(h);
                if !sock.may_send() {
                    return if matches!(sock.state(), tcp::State::SynSent | tcp::State::SynReceived) { Ok(0) } else { Err(WSAECONNRESET) };
                }
                Ok(sock.send_slice(data).unwrap_or(0))
            })??
        }
        _ => return Err(WSAENOTCONN),
    };
    if n == 0 && !data.is_empty() { Err(WSAEWOULDBLOCK) } else { Ok(n) }
}

pub(super) fn send_udp(s: &SocketObj, data: &[u8], to: Option<([u8; 4], u16)>) -> Res<usize> {
    let Some(to) = to.or(s.state.lock().peer) else { return Err(WSAEDESTADDRREQ) };
    if is_loopback(to.0) {
        return Err(WSAENETUNREACH);
    }
    let h = ready_udp(s)?;
    net(|n| n.sockets.get_mut::<udp::Socket>(h).send_slice(data, endpoint(to)).map_err(|_| WSAENOBUFS))??;
    let _ = net(|_| ());
    Ok(data.len())
}

/// A UDP socket that is sent from has a port, chosen now if it had none.
pub(crate) fn ready_udp(s: &SocketObj) -> Res<SocketHandle> {
    let mut st = s.state.lock();
    Ok(match st.conn {
        Conn::Udp(h) => h,
        _ => {
            let port = ephemeral_port();
            let h = net(|n| {
                let h = n.sockets.add(new_udp());
                let _ = n.sockets.get_mut::<udp::Socket>(h).bind(port);
                h
            })?;
            st.conn = Conn::Udp(h);
            st.local = Some(([0; 4], port));
            h
        }
    })
}

pub(super) const MSG_PEEK: u32 = 2;

fn recv_user(s: &SocketObj, buf: u64, len: usize, flags: u32, from: Option<u64>) -> Res<usize> {
    if len > 0 && !out_ok(buf, len) {
        return Err(WSAEFAULT);
    }
    let nonblocking = s.nonblocking.load(Ordering::Relaxed);
    if len == 0 && s.kind == KIND_TCP {
        return empty_recv(s, nonblocking);
    }
    let got = recv(s, len, flags, nonblocking, s.deadline(false))?;
    let n = got.data.len();
    if n > 0 {
        unsafe { core::ptr::copy_nonoverlapping(got.data.as_ptr(), buf as *mut u8, n) };
    }
    if let (Some(sa), Some(p)) = (from, got.from) {
        write_sockaddr(sa, p);
    }
    // Winsock: a datagram longer than the buffer fills it and says so.
    if got.truncated { Err(WSAEMSGSIZE) } else { Ok(n) }
}

/// What [`recv`] read.
pub(crate) struct Received {
    pub data: Vec<u8>,
    /// Where it came from (a datagram's sender; a stream's peer).
    pub from: Option<([u8; 4], u16)>,
    /// A datagram longer than asked for: the rest of it is lost.
    pub truncated: bool,
}

/// Reads at most `len` bytes (at most 1 MiB at once), waiting until
/// `deadline` (None: for ever) for some. A stream at its end reads none.
pub(crate) fn recv(s: &SocketObj, len: usize, flags: u32, nonblocking: bool, deadline: Option<u64>) -> Res<Received> {
    let r = recv_quietly(s, len, flags, nonblocking, deadline);
    // There's room for what the other end has waiting.
    crate::nt::sockio::pump_peer(s);
    r
}

/// [`recv`], without telling the other end.
pub(super) fn recv_quietly(s: &SocketObj, len: usize, flags: u32, nonblocking: bool, deadline: Option<u64>) -> Res<Received> {
    let mut got = vec![0u8; len.min(1 << 20)];
    let mut peer = None;
    let mut truncated = false;
    let n = wait(nonblocking, deadline, || {
        let st = s.state.lock();
        if st.shut_read {
            return Some(Ok(0));
        }
        match &st.conn {
            Conn::Loop { pair, server } => {
                let mut flow = pair.incoming(*server).lock();
                if flow.data.is_empty() {
                    return flow.finished.then_some(Ok(0));
                }
                let n = flow.data.len().min(got.len());
                for (i, b) in flow.data.iter().take(n).enumerate() {
                    got[i] = *b;
                }
                if flags & MSG_PEEK == 0 {
                    flow.data.drain(..n);
                }
                Some(Ok(n))
            }
            Conn::Tcp(h) => {
                let h = *h;
                let r = look(|n| {
                    let sock = n.sockets.get_mut::<tcp::Socket>(h);
                    if sock.can_recv() {
                        let r = if flags & MSG_PEEK != 0 { sock.peek_slice(&mut got) } else { sock.recv_slice(&mut got) };
                        return Some(Ok(r.unwrap_or(0)));
                    }
                    match sock.state() {
                        tcp::State::SynSent | tcp::State::SynReceived | tcp::State::Established | tcp::State::FinWait1 | tcp::State::FinWait2 => None,
                        // The peer sent FIN: the end of the stream.
                        tcp::State::CloseWait | tcp::State::LastAck | tcp::State::TimeWait | tcp::State::Closing => Some(Ok(0)),
                        tcp::State::Closed => Some(Err(WSAECONNRESET)),
                        tcp::State::Listen => Some(Err(WSAENOTCONN)),
                    }
                });
                match r {
                    Ok(r) => r,
                    Err(e) => Some(Err(e)),
                }
            }
            Conn::Udp(h) => {
                let h = *h;
                let r = look(|n| {
                    let sock = n.sockets.get_mut::<udp::Socket>(h);
                    if !sock.can_recv() {
                        return None;
                    }
                    // recv, not recv_slice: that drops a datagram longer
                    // than the buffer whole.
                    Some(sock.recv().map(|(data, meta)| {
                        let n = data.len().min(got.len());
                        got[..n].copy_from_slice(&data[..n]);
                        (n, data.len() > n, from_endpoint(meta.endpoint))
                    }).map_err(|_| WSAENOBUFS))
                });
                match r {
                    Ok(Some(Ok((n, cut, from)))) => {
                        peer = Some(from);
                        truncated = cut;
                        Some(Ok(n))
                    }
                    Ok(Some(Err(e))) => Some(Err(e)),
                    Ok(None) => None,
                    Err(e) => Some(Err(e)),
                }
            }
            Conn::Fresh if s.kind == KIND_UDP => Some(Err(WSAEINVAL)),
            _ => Some(Err(WSAENOTCONN)),
        }
    })?;
    got.truncate(n);
    let from = peer.or_else(|| s.state.lock().peer);
    Ok(Received { data: got, from, truncated })
}

/// A receive of nothing asks how the connection is, and doesn't wait for data.
/// (Bun does this once a connect looks finished, to catch one that failed.)
pub(super) fn empty_recv(s: &SocketObj, nonblocking: bool) -> Res<usize> {
    let st = s.state.lock();
    let live = match &st.conn {
        Conn::Loop { .. } => true,
        Conn::Tcp(h) => {
            let h = *h;
            match look(|n| n.sockets.get::<tcp::Socket>(h).state())? {
                tcp::State::Closed => return Err(WSAECONNRESET),
                tcp::State::SynSent | tcp::State::SynReceived | tcp::State::Listen => false,
                _ => true,
            }
        }
        _ => false,
    };
    match (live, nonblocking) {
        (false, _) => Err(WSAENOTCONN),
        (true, true) => Err(WSAEWOULDBLOCK),
        (true, false) => Ok(0),
    }
}

pub(crate) fn shutdown(s: &SocketObj, how: u32) -> Res<()> {
    let mut st = s.state.lock();
    if how > 2 {
        return Err(WSAEINVAL);
    }
    if how != 1 {
        st.shut_read = true;
    }
    if how != 0 {
        st.shut_write = true;
        match &st.conn {
            Conn::Loop { pair, server } => pair.outgoing(*server).lock().finished = true,
            Conn::Tcp(h) => {
                let h = *h;
                net(|n| n.sockets.get_mut::<tcp::Socket>(h).close())?;
            }
            Conn::Fresh | Conn::Listen { .. } if s.kind == KIND_TCP => return Err(WSAENOTCONN),
            _ => {}
        }
    }
    drop(st);
    crate::nt::sockio::pump_peer(s);
    if let Some(s) = s.me.upgrade() {
        crate::nt::sockio::pump(s); // its own receives, if it won't have more
    }
    Ok(())
}

// The same bits as veil_abi::net's READ, WRITE, ERROR, HUP.
pub(crate) const POLL_READ: u32 = 1;
pub(crate) const POLL_WRITE: u32 = 2;
pub(crate) const POLL_ERROR: u32 = 4;
pub(crate) const POLL_HUP: u32 = 8;

/// What a socket is ready for now: POLL_* bits.
pub(crate) fn readiness(s: &SocketObj) -> u32 {
    settle(s);
    let mut st = s.state.lock();
    match &st.conn {
        Conn::Fresh if s.kind == KIND_UDP => POLL_WRITE,
        Conn::Fresh => if st.never_began().is_some() { POLL_ERROR } else { 0 },
        Conn::Listen { waiting, pending, .. } => {
            if !pending.lock().is_empty() {
                return POLL_READ;
            }
            let waiting = waiting.clone();
            let ready = look(|n| waiting.iter().any(|&h| {
                !matches!(n.sockets.get::<tcp::Socket>(h).state(), tcp::State::Listen | tcp::State::SynReceived | tcp::State::Closed)
            }));
            if ready == Ok(true) { POLL_READ } else { 0 }
        }
        Conn::Loop { pair, server } => {
            let mut bits = 0;
            let incoming = pair.incoming(*server).lock();
            if !incoming.data.is_empty() || incoming.finished {
                bits |= POLL_READ;
            }
            if incoming.finished && incoming.data.is_empty() {
                bits |= POLL_HUP;
            }
            drop(incoming);
            let outgoing = pair.outgoing(*server).lock();
            if outgoing.abandoned {
                bits |= POLL_ERROR | POLL_HUP;
            } else if outgoing.data.len() < LOOP_BUFFER {
                bits |= POLL_WRITE;
            }
            bits
        }
        Conn::Tcp(h) => {
            let h = *h;
            let connecting = st.connecting;
            let failed = st.error != 0;
            let r = look(|n| {
                let sock = n.sockets.get::<tcp::Socket>(h);
                let state = sock.state();
                let mut bits = 0;
                match state {
                    tcp::State::SynSent | tcp::State::SynReceived => {}
                    tcp::State::Closed => {
                        // A connect that failed stays failed until the
                        // program asks why (SO_ERROR).
                        bits |= if connecting || failed { POLL_ERROR } else { POLL_READ | POLL_HUP };
                    }
                    _ => {
                        if sock.can_recv() || !sock.may_recv() {
                            bits |= POLL_READ;
                        }
                        if !sock.may_recv() && !sock.can_recv() {
                            bits |= POLL_HUP;
                        }
                        if sock.can_send() {
                            bits |= POLL_WRITE;
                        }
                    }
                }
                (bits, state)
            });
            let Ok((bits, state)) = r else { return POLL_ERROR };
            if connecting {
                if state == tcp::State::Closed {
                    st.connecting = false;
                    st.error = WSAECONNREFUSED;
                } else if !matches!(state, tcp::State::SynSent | tcp::State::SynReceived) {
                    st.connecting = false;
                }
            }
            bits
        }
        Conn::Udp(h) => {
            let h = *h;
            let readable = look(|n| n.sockets.get::<udp::Socket>(h).can_recv()).unwrap_or(false);
            POLL_WRITE | if readable { POLL_READ } else { 0 }
        }
    }
}

/// Entries of { handle: u64, wanted: u32, got: u32 }; the count of entries
/// with something to report. `timeout` is milliseconds, u64::MAX for ever.
fn poll(proc: &Process, list: u64, count: usize, timeout: u64) -> Res<usize> {
    if count > 4096 || (count > 0 && !out_ok(list, count * 16)) {
        return Err(WSAEFAULT);
    }
    let mut sockets = Vec::with_capacity(count);
    for i in 0..count {
        let h = unsafe { ((list + i as u64 * 16) as *const u64).read_unaligned() };
        sockets.push(socket_of(proc, h)?);
    }
    let deadline = if timeout == u64::MAX { None } else { Some(now() + timeout) };
    let found = wait(false, deadline, || {
        let mut n = 0;
        for (i, s) in sockets.iter().enumerate() {
            let p = list + i as u64 * 16;
            // It can be a long wait: the list may be gone or read-only by now.
            let Some(wanted) = usercopy::get::<u32>(p + 8) else { return Some(Err(WSAEFAULT)) };
            let got = readiness(s) & (wanted | POLL_ERROR | POLL_HUP);
            if !usercopy::put(p + 12, got) {
                return Some(Err(WSAEFAULT));
            }
            n += (got != 0) as usize;
        }
        (n > 0).then_some(Ok(n))
    });
    match found {
        Err(WSAETIMEDOUT) => Ok(0),
        r => r,
    }
}

pub(crate) fn name(s: &SocketObj, peer: bool) -> Res<([u8; 4], u16)> {
    let st = s.state.lock();
    if let Conn::Tcp(h) = st.conn {
        let h = h;
        let e = look(|n| {
            let sock = n.sockets.get::<tcp::Socket>(h);
            if peer { sock.remote_endpoint() } else { sock.local_endpoint() }
        })?;
        if let Some(e) = e {
            return Ok(from_endpoint(e));
        }
    }
    if peer {
        if matches!(st.conn, Conn::Fresh | Conn::Listen { .. }) && s.kind == KIND_TCP {
            return Err(WSAENOTCONN);
        }
        st.peer.ok_or(WSAENOTCONN)
    } else {
        st.local.ok_or(WSAEINVAL)
    }
}

// Option numbers, ws2_32's choice (not Winsock's).
const OPT_NONBLOCKING: u32 = 1;
const OPT_RECV_TIMEOUT: u32 = 2;
const OPT_SEND_TIMEOUT: u32 = 3;
const OPT_NODELAY: u32 = 4;
const OPT_KEEPALIVE: u32 = 5;
// 6-9: SO_RCVBUF, SO_SNDBUF, SO_REUSEADDR, SO_BROADCAST, kept as given.
const OPT_LINGER: u32 = 10;
const OPT_ERROR: u32 = 11;
const OPT_TYPE: u32 = 12;
const OPT_READABLE: u32 = 13;
const OPT_LISTENING: u32 = 14;

fn set_option(s: &SocketObj, opt: u32, v: u64) -> Res<()> {
    match opt {
        OPT_NONBLOCKING => s.nonblocking.store(v != 0, Ordering::Relaxed),
        OPT_RECV_TIMEOUT => s.recv_timeout.store(v as u32, Ordering::Relaxed),
        OPT_SEND_TIMEOUT => s.send_timeout.store(v as u32, Ordering::Relaxed),
        OPT_NODELAY..=OPT_LINGER => {
            s.options.lock()[(opt - OPT_NODELAY) as usize] = v;
            if let Conn::Tcp(h) = s.state.lock().conn {
                let _ = net(|n| {
                    let sock = n.sockets.get_mut::<tcp::Socket>(h);
                    match opt {
                        OPT_NODELAY => sock.set_nagle_enabled(v == 0),
                        OPT_KEEPALIVE => sock.set_keep_alive((v != 0).then(|| Duration::from_secs(60))),
                        _ => {}
                    }
                });
            }
        }
        _ => return Err(WSAEINVAL),
    }
    Ok(())
}

fn get_option(s: &SocketObj, opt: u32) -> Res<u64> {
    Ok(match opt {
        OPT_NONBLOCKING => s.nonblocking.load(Ordering::Relaxed) as u64,
        OPT_RECV_TIMEOUT => s.recv_timeout.load(Ordering::Relaxed) as u64,
        OPT_SEND_TIMEOUT => s.send_timeout.load(Ordering::Relaxed) as u64,
        OPT_NODELAY..=OPT_LINGER => s.options.lock()[(opt - OPT_NODELAY) as usize],
        OPT_ERROR => {
            let mut st = s.state.lock();
            core::mem::take(&mut st.error) as u64
        }
        OPT_TYPE => s.kind as u64,
        OPT_LISTENING => matches!(s.state.lock().conn, Conn::Listen { .. }) as u64,
        OPT_READABLE => {
            let st = s.state.lock();
            match &st.conn {
                Conn::Loop { pair, server } => pair.incoming(*server).lock().data.len() as u64,
                Conn::Tcp(h) => {
                    let h = *h;
                    look(|n| n.sockets.get::<tcp::Socket>(h).recv_queue() as u64)?
                }
                Conn::Udp(h) => {
                    let h = *h;
                    look(|n| n.sockets.get_mut::<udp::Socket>(h).peek().map(|(d, _)| d.len()).unwrap_or(0) as u64)?
                }
                _ => 0,
            }
        }
        _ => return Err(WSAEINVAL),
    })
}

/// The IPv4 addresses of a name (NUL-terminated), up to `max` of 4 bytes
/// each. A program with declared endpoints looks up only the names they
/// allow (sec.endpoints), and the addresses found are recorded as that
/// name's (native/net.rs).
fn resolve_user(proc: &Process, name: u64, out: u64, max: usize) -> Res<usize> {
    let mut text = Vec::new();
    for i in 0..256u64 {
        if !ptr_ok(name + i, 1) {
            return Err(WSAEFAULT);
        }
        let b = unsafe { *((name + i) as *const u8) };
        if b == 0 {
            break;
        }
        text.push(b);
    }
    let Ok(text) = core::str::from_utf8(&text) else { return Err(WSAHOST_NOT_FOUND) };
    if max > 0 && !out_ok(out, max * 4) {
        return Err(WSAEFAULT);
    }
    let named = crate::native::net::may_resolve(proc, text).map_err(|_| WSAEACCES)?;
    crate::native::net::may_look_up(proc, text)?;
    // (It can be a long wait: the memory may be gone or read-only by now.)
    if max > 0 && !out_ok(out, max * 4) {
        return Err(WSAEFAULT);
    }
    let found = resolve(text)?;
    crate::native::net::resolved(proc, named, &found);
    let n = found.len().min(max);
    for (i, ip) in found.iter().take(n).enumerate() {
        unsafe { core::ptr::copy_nonoverlapping(ip.as_ptr(), (out + i as u64 * 4) as *mut u8, 4) };
    }
    Ok(n)
}

/// The IPv4 addresses of `text`, from the DNS server (at most 16).
pub(crate) fn resolve(text: &str) -> Res<Vec<[u8; 4]>> {
    let query = net(|n| {
        let dns = n.dns_socket();
        let cx = n.iface.context();
        n.sockets.get_mut::<dns::Socket>(dns).start_query(cx, text, smoltcp::wire::DnsQueryType::A).map(|q| (dns, q))
    })?;
    let Ok((dns, query)) = query else { return Err(WSAHOST_NOT_FOUND) };
    let r = wait(false, Some(now() + RESOLVE_MS), || {
        let r = net(|n| n.sockets.get_mut::<dns::Socket>(dns).get_query_result(query));
        match r {
            Err(e) => Some(Err(e)),
            Ok(Err(dns::GetQueryResultError::Pending)) => None,
            Ok(Err(dns::GetQueryResultError::Failed)) => Some(Err(WSAHOST_NOT_FOUND)),
            Ok(Ok(addrs)) => {
                let mut found = Vec::new();
                for a in addrs.iter() {
                    if let IpAddress::Ipv4(v4) = a {
                        if found.len() < 16 {
                            found.push(v4.octets());
                        }
                    }
                }
                Some(if found.is_empty() { Err(WSAHOST_NOT_FOUND) } else { Ok(found) })
            }
        }
    });
    if r == Err(WSAETIMEDOUT) {
        net_quiet(|n| n.sockets.get_mut::<dns::Socket>(dns).cancel_query(query));
        return Err(WSATRY_AGAIN);
    }
    r
}
