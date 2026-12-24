// -----| Mesh links through another PC |-----
//
// Two paired nodes needn't be on the same network: one may have only a
// cable to a PC that also has Wi-Fi, the other only that Wi-Fi. The PC on
// both passes the mesh's traffic along, if it's paired with each of them:
//
//   - it repeats each one's signed announcements on its other networks
//     (distributed.rs, NodeCarried), so they learn of each other and that
//     the way there is through it (`set_route`);
//   - on port 7709 it takes a link (mesh_link.rs, so only from a paired
//     node), reads which node and port to reach (MeshOpen), connects there,
//     answers (MeshOpened) and from then on copies bytes both ways.
//
// The two ends run their own handshake through that and encrypt with their
// own keys: the PC between them carries what it can't read or change. The
// far end sees a connection from the middle PC's address, and knows the
// near one by its key, as always. Pairing goes the same way.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};
use spin::Mutex;

use crate::net::distributed::{self, MessageType};
use crate::net::mesh_link::{Link, LinkError};
use crate::net::network::{NetworkStack, NETWORK};

/// Where a node between two networks takes connections to pass along.
pub const RELAY_PORT: u16 = 7709;
/// The services that may be reached that way: files, commands, pairing,
/// kernels.
const PORTS: [u16; 4] = [distributed::DFS_PORT, distributed::EXEC_PORT, crate::net::mesh_pair::PAIR_PORT, crate::net::mesh_kernel::KERNEL_PORT];
/// Connections passed along at once.
const MAX_CONNS: usize = 32;
/// One nobody has sent anything on for this long is dropped (people take
/// a while to compare pairing codes).
const IDLE_MS: u64 = 180_000;
/// Time to say where to, and to connect there.
const OPEN_MS: u64 = 10_000;
const CHUNK: usize = 8192;

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

/// The node to go through: its address and key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Via {
    pub ip: Ipv4Address,
    pub dh: [u8; 32],
}

/// Nodes reached through another, by their key.
static ROUTES: Mutex<BTreeMap<[u8; 32], Via>> = Mutex::new(BTreeMap::new());

/// `node` is reached through `via`, or directly (None).
pub fn set_route(node: [u8; 32], via: Option<Via>) {
    let mut r = ROUTES.lock();
    match via {
        Some(v) => { r.insert(node, v); }
        None => { r.remove(&node); }
    }
}

pub fn route(node: &[u8; 32]) -> Option<Via> {
    ROUTES.lock().get(node).copied()
}

// -----| the near end |-----

/// A connection being opened through another node.
pub struct Opening {
    link: Link,
    to: [u8; 32],
    port: u16,
    asked: bool,
}

impl Opening {
    pub fn connect(stack: &mut NetworkStack, via: Via, to: [u8; 32], port: u16) -> Result<Self, LinkError> {
        Ok(Self { link: Link::connect_direct(stack, via.ip, RELAY_PORT, via.dh)?, to, port, asked: false })
    }

    pub fn handle(&self) -> SocketHandle {
        self.link.handle
    }

    pub fn last_progress(&self) -> u64 {
        self.link.last_progress()
    }

    /// Move it along. True: the connection now goes to the far node.
    pub fn drive(&mut self, stack: &mut NetworkStack) -> Result<bool, LinkError> {
        self.link.drive(stack)?;
        if self.link.ready() && !self.asked {
            let mut ask = self.to.to_vec();
            ask.extend_from_slice(&self.port.to_le_bytes());
            self.link.send(&distributed::encode_message(MessageType::MeshOpen, &ask))?;
            self.link.flush(stack);
            self.asked = true;
        }
        match self.link.take_frame()? {
            None => Ok(false),
            Some(f) => match distributed::decode_message(&f) {
                Some((MessageType::MeshOpened, _)) => Ok(true),
                _ => Err(LinkError::Network),
            },
        }
    }

    /// Bytes of the far node's that came with the answer.
    pub fn rest(&mut self) -> Vec<u8> {
        self.link.take_unread()
    }
}

// -----| the node in between |-----

enum Phase {
    /// The near node's handshake, then where it wants to go.
    Asked(Box<Link>),
    /// Connecting there.
    Connecting(Box<Link>, SocketHandle),
    /// The answer is going out.
    Answered(Box<Link>, SocketHandle),
    Through(SocketHandle),
}

struct Conn {
    near: SocketHandle,
    phase: Phase,
    /// Taken from one side and not yet taken by the other.
    to_far: Vec<u8>,
    to_near: Vec<u8>,
    near_done: bool,
    far_done: bool,
    last: u64,
}

struct Server {
    listening: Option<SocketHandle>,
    conns: Vec<Conn>,
}

static SERVER: Mutex<Server> = Mutex::new(Server { listening: None, conns: Vec::new() });
/// Connections passed along since the start (MESH).
static CARRIED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How many connections this node is passing along now, and has in all.
pub fn carried() -> (usize, u64) {
    let open = SERVER.try_lock().map_or(0, |s| s.conns.iter().filter(|c| matches!(c.phase, Phase::Through(_))).count());
    (open, CARRIED.load(Ordering::Relaxed))
}

/// Copy what `from` has to `to`. Ok(true): something moved. `done` is set
/// once `from` has closed and all of it is across.
fn copy(stack: &mut NetworkStack, from: SocketHandle, to: SocketHandle, held: &mut Vec<u8>, done: &mut bool) -> bool {
    let mut moved = false;
    loop {
        if held.is_empty() {
            if !stack.tcp_can_recv(from) {
                if !*done && !matches!(stack.tcp_state(from), State::Established | State::FinWait1 | State::FinWait2) {
                    *done = true;
                    stack.tcp_finish(to);
                }
                return moved;
            }
            held.resize(CHUNK, 0);
            let n = stack.tcp_recv(from, held).unwrap_or(0);
            held.truncate(n);
            if n == 0 {
                return moved;
            }
        }
        match stack.tcp_send(to, held) {
            Ok(n) if n > 0 => {
                held.drain(..n);
                moved = true;
                crate::net::mesh_link::moved();
            }
            _ => return moved,
        }
        if !held.is_empty() {
            return moved;
        }
    }
}

impl Conn {
    fn close(&self, stack: &mut NetworkStack) {
        stack.close_socket(self.near);
        if let Phase::Connecting(_, far) | Phase::Answered(_, far) | Phase::Through(far) = &self.phase {
            stack.close_socket(*far);
        }
    }

    /// Move it along; false: it's over. `ask`: where the near node wants to
    /// go, to be looked up.
    fn step(&mut self, stack: &mut NetworkStack, ask: &mut Option<([u8; 32], u16)>) -> Result<bool, LinkError> {
        let t = now();
        let limit = if matches!(self.phase, Phase::Through(_)) { IDLE_MS } else { OPEN_MS };
        if t.saturating_sub(self.last) > limit {
            return Ok(false);
        }
        match &mut self.phase {
            Phase::Asked(link) => {
                link.drive(stack)?;
                if let Some(f) = link.take_frame()? {
                    match distributed::decode_message(&f) {
                        Some((MessageType::MeshOpen, p)) if p.len() == 34 => {
                            *ask = Some((p[..32].try_into().unwrap(), u16::from_le_bytes([p[32], p[33]])));
                        }
                        _ => return Err(LinkError::Protocol),
                    }
                }
                Ok(stack.tcp_is_active(self.near))
            }
            Phase::Connecting(_, far) => {
                let far = *far;
                if !stack.tcp_is_active(far) {
                    return Err(LinkError::Network);
                }
                if stack.tcp_state(far) == State::Established {
                    let Phase::Connecting(mut link, _) = core::mem::replace(&mut self.phase, Phase::Through(far)) else { unreachable!() };
                    link.send(&distributed::encode_message(MessageType::MeshOpened, &[]))?;
                    self.phase = Phase::Answered(link, far);
                }
                Ok(true)
            }
            Phase::Answered(link, far) => {
                link.flush(stack);
                if link.drained() {
                    self.to_far = link.take_unread();
                    self.phase = Phase::Through(*far);
                    self.last = t;
                    CARRIED.fetch_add(1, Ordering::Relaxed);
                }
                Ok(stack.tcp_is_active(self.near))
            }
            Phase::Through(far) => {
                let far = *far;
                let a = copy(stack, self.near, far, &mut self.to_far, &mut self.near_done);
                let b = copy(stack, far, self.near, &mut self.to_near, &mut self.far_done);
                if a || b {
                    self.last = t;
                }
                Ok(!(self.near_done && self.far_done))
            }
        }
    }
}

/// Take connections and move them along (from service_mesh_once, with no
/// lock held). Never blocks.
pub fn service() {
    let Some(mut s) = SERVER.try_lock() else { return };
    let mut asks: Vec<(SocketHandle, [u8; 32], u16)> = Vec::new();
    {
        let mut net = NETWORK.lock();
        let Some(stack) = net.as_mut() else { return };
        if s.listening.is_none() && s.conns.len() < MAX_CONNS {
            if let Ok(h) = stack.open_tcp(0) {
                if stack.tcp_listen(h, RELAY_PORT).is_ok() {
                    s.listening = Some(h);
                } else {
                    stack.close_socket(h);
                }
            }
        }
        if let Some(h) = s.listening.filter(|&h| stack.tcp_state(h) != State::Listen) {
            s.listening = None;
            match Link::accept(h, RELAY_PORT) {
                Ok(l) => s.conns.push(Conn {
                    near: h, phase: Phase::Asked(Box::new(l)), to_far: Vec::new(), to_near: Vec::new(),
                    near_done: false, far_done: false, last: now(),
                }),
                Err(_) => stack.close_socket(h),
            }
        }
        s.conns.retain_mut(|c| {
            let mut ask = None;
            let keep = match c.step(stack, &mut ask) {
                Ok(k) => k,
                Err(e) => {
                    if let (LinkError::Unpaired(key), Some(IpEndpoint { addr: IpAddress::Ipv4(ip), .. })) = (e, stack.tcp_remote_endpoint(c.near)) {
                        crate::net::mesh_link::refused("RELAY", ip, &key);
                    }
                    // Say so (a refusal is already queued), then close.
                    if let Phase::Asked(l) | Phase::Connecting(l, _) = &mut c.phase {
                        let _ = l.send(&distributed::encode_message(MessageType::ExecError, b"can't reach it"));
                        l.flush(stack);
                    }
                    false
                }
            };
            if let Some((to, port)) = ask {
                asks.push((c.near, to, port));
            }
            if !keep {
                c.close(stack);
            }
            keep
        });
    }
    // Where that is: the mesh's lock, so not under the network's.
    for (near, to, port) in asks {
        let ip = if PORTS.contains(&port) { distributed::direct_address(&to) } else { None };
        let mut net = NETWORK.lock();
        let Some(stack) = net.as_mut() else { return };
        let Some(i) = s.conns.iter().position(|c| c.near == near) else { continue };
        let far = ip.and_then(|ip| {
            let h = stack.open_tcp(0).ok()?;
            let remote = IpEndpoint::new(IpAddress::Ipv4(ip), port);
            if stack.tcp_connect(h, remote, distributed::next_ephemeral_port()).is_err() {
                stack.close_socket(h);
                return None;
            }
            Some(h)
        });
        let c = &mut s.conns[i];
        let Phase::Asked(link) = &mut c.phase else { continue };
        match far {
            Some(far) => {
                let link = core::mem::replace(link, Box::new(Link::refusal(near, 0)));
                c.phase = Phase::Connecting(link, far);
                c.last = now();
            }
            None => {
                crate::serial_println!("[RELAY] a paired node asked for one that isn't here (port {})", port);
                let _ = link.send(&distributed::encode_message(MessageType::ExecError, b"not here"));
                link.flush(stack);
                c.close(stack);
                s.conns.remove(i);
            }
        }
    }
}
