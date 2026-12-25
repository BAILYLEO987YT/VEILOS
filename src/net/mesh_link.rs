// -----| Mesh links: authenticated, encrypted connections between paired nodes |-----
//
// Every TCP connection of the mesh (DFS 7701, exec 7702, GPU 7703, and the
// control messages that used to be plain UDP) runs Noise IK (noise.rs)
// first, then carries the usual "VLDS" frames inside its transport
// messages. Nothing is read from a connection before the other side has
// proved it holds the static key of a node this one has paired with
// (mesh_trust.rs): the responder looks the initiator's key up in its paired
// list and refuses one it doesn't know; the initiator only ever connects to
// the key it paired with, so a machine that merely took a paired node's IP
// address or node id can't finish the handshake.
//
// On the wire, a connection is a sequence of records, each a Noise message
// with a 2-byte big-endian length in front:
//
//   initiator -> responder   msg1  (e, es, s, ss; empty payload; 96 bytes)
//   responder -> initiator   msg2  (e, ee, se; empty payload; 48 bytes)
//                            or the refusal "VREF" [reason u8], in clear
//   then, both ways          transport messages: AEAD(frame bytes), up to
//                            65,519 bytes of frame each
//
// The prologue is "VEILOS mesh 1" and the port, so a handshake made for one
// service can't be carried to another. The request travels only after both
// ephemeral keys are in (msg1's payload could be replayed; nothing is in it).
//
// The client side here is blocking (DFS, EXEC: called from the terminal and
// the scheduler) or driven a step at a time (the outbox: control messages
// sent from under the mesh lock); the server side is the Listener, polled
// from service_mesh_once.

use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};
use spin::Mutex;

use crate::net::mesh_trust::{self, Paired};
use crate::net::network::{NetworkStack, NETWORK};
use crate::net::noise::{Handshake, Pattern, Transport, MAX_MESSAGE, MAX_PLAINTEXT};

const PROLOGUE: &[u8] = b"VEILOS mesh 1";
const REFUSAL: &[u8; 4] = b"VREF";
/// Refusal reasons.
const REFUSE_UNPAIRED: u8 = 1;
const REFUSE_NO_KEY: u8 = 2;

/// The largest frame either side accepts on a link (a DFS file, a batch of
/// capsules). Bigger is a protocol error, not an allocation.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// No bytes moving for this long ends a link.
pub const IDLE_TIMEOUT_MS: u64 = 5_000;
/// A server-side link that hasn't finished in this long is dropped.
const SERVER_STUCK_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// The connection failed or closed early.
    Network,
    /// Nothing moved for IDLE_TIMEOUT_MS.
    Timeout,
    /// The other node refused: it hasn't paired with this one.
    Refused,
    /// The other node can't make connections (its key file is damaged).
    RefusedNoKey,
    /// (Server side) the initiator's key isn't paired here.
    Unpaired([u8; 32]),
    /// A record didn't decrypt, or a frame was malformed or too big.
    Protocol,
    /// This node has no usable key.
    NoKey,
}

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn prologue(port: u16) -> Vec<u8> {
    let mut p = PROLOGUE.to_vec();
    p.extend_from_slice(&port.to_be_bytes());
    p
}

/// The byte buffers of a connection that carries length-prefixed records:
/// what's waiting to go into TCP's buffer, and what has come out of it.
pub(crate) struct Records {
    pub handle: SocketHandle,
    inbuf: Vec<u8>,
    out: Vec<u8>,
    pub last_progress: u64,
}

impl Records {
    pub fn new(handle: SocketHandle) -> Self {
        Self { handle, inbuf: Vec::new(), out: Vec::new(), last_progress: now() }
    }

    pub fn push(&mut self, rec: &[u8]) {
        self.out.extend_from_slice(&(rec.len() as u16).to_be_bytes());
        self.out.extend_from_slice(rec);
    }

    pub fn drained(&self) -> bool {
        self.out.is_empty()
    }

    /// Hand queued bytes to TCP, as far as its buffer takes them.
    pub fn flush(&mut self, stack: &mut NetworkStack) {
        while !self.out.is_empty() && stack.tcp_may_send(self.handle) {
            match stack.tcp_send(self.handle, &self.out) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    self.out.drain(..n);
                    moved();
                    self.last_progress = now();
                }
            }
        }
    }

    /// Read what TCP has. `small_only`: refuse a record longer than 256
    /// bytes (before a handshake ends: whoever this is hasn't proved
    /// anything yet, and no handshake message is that long).
    pub fn fill(&mut self, stack: &mut NetworkStack, small_only: bool) -> Result<(), LinkError> {
        let mut buf = [0u8; 4096];
        while stack.tcp_can_recv(self.handle) {
            match stack.tcp_recv(self.handle, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    self.inbuf.extend_from_slice(&buf[..n]);
                    moved();
                    self.last_progress = now();
                }
            }
            if small_only && self.inbuf.len() >= 2 && u16::from_be_bytes([self.inbuf[0], self.inbuf[1]]) > 256 {
                return Err(LinkError::Protocol);
            }
        }
        Ok(())
    }

    pub fn next(&mut self) -> Option<Vec<u8>> {
        if self.inbuf.len() < 2 {
            return None;
        }
        let n = u16::from_be_bytes([self.inbuf[0], self.inbuf[1]]) as usize;
        if self.inbuf.len() < 2 + n {
            return None;
        }
        let rec = self.inbuf[2..2 + n].to_vec();
        self.inbuf.drain(..2 + n);
        Some(rec)
    }
}

/// One mesh connection, either side.
pub struct Link {
    pub handle: SocketHandle,
    initiator: bool,
    hs: Option<Handshake>,
    t: Option<Transport>,
    r: Records,
    plain: Vec<u8>,
    sent_msg1: bool,
    /// (Server side) the paired node on the other end, once msg1 is read.
    pub peer: Option<Paired>,
    /// Still being opened through another node (mesh_relay.rs).
    opening: Option<alloc::boxed::Box<crate::net::mesh_relay::Opening>>,
}

impl Link {
    fn new(handle: SocketHandle, initiator: bool, hs: Option<Handshake>) -> Self {
        Self { handle, initiator, hs, t: None, r: Records::new(handle), plain: Vec::new(), sent_msg1: false, peer: None, opening: None }
    }

    /// Open a connection to a paired node's `remote_dh` key at `ip:port`,
    /// or through another node, if that's the way to it (mesh_relay.rs).
    pub fn connect(stack: &mut NetworkStack, ip: Ipv4Address, port: u16, remote_dh: [u8; 32]) -> Result<Self, LinkError> {
        let Some(via) = crate::net::mesh_relay::route(&remote_dh) else {
            return Self::connect_direct(stack, ip, port, remote_dh);
        };
        let s = mesh_trust::static_keypair().map_err(|_| LinkError::NoKey)?;
        let hs = Handshake::new(Pattern::IK, true, &prologue(port), s, Some(remote_dh), mesh_trust::random)
            .map_err(|_| LinkError::NoKey)?;
        let opening = crate::net::mesh_relay::Opening::connect(stack, via, remote_dh, port)?;
        let mut l = Self::new(opening.handle(), true, Some(hs));
        l.opening = Some(alloc::boxed::Box::new(opening));
        Ok(l)
    }

    pub(crate) fn connect_direct(stack: &mut NetworkStack, ip: Ipv4Address, port: u16, remote_dh: [u8; 32]) -> Result<Self, LinkError> {
        let s = mesh_trust::static_keypair().map_err(|_| LinkError::NoKey)?;
        let hs = Handshake::new(Pattern::IK, true, &prologue(port), s, Some(remote_dh), mesh_trust::random)
            .map_err(|_| LinkError::NoKey)?;
        let handle = stack.open_tcp(0).map_err(|_| LinkError::Network)?;
        let remote = IpEndpoint::new(IpAddress::Ipv4(ip), port);
        if stack.tcp_connect(handle, remote, crate::net::distributed::next_ephemeral_port()).is_err() {
            stack.close_socket(handle);
            return Err(LinkError::Network);
        }
        Ok(Self::new(handle, true, Some(hs)))
    }

    /// The server side of a connection a listener just accepted.
    pub(crate) fn accept(handle: SocketHandle, port: u16) -> Result<Self, LinkError> {
        let s = mesh_trust::static_keypair().map_err(|_| LinkError::NoKey)?;
        let hs = Handshake::new(Pattern::IK, false, &prologue(port), s, None, mesh_trust::random)
            .map_err(|_| LinkError::NoKey)?;
        Ok(Self::new(handle, false, Some(hs)))
    }

    /// A link that only says "refused" and closes.
    pub(crate) fn refusal(handle: SocketHandle, reason: u8) -> Self {
        let mut l = Self::new(handle, false, None);
        let mut r = REFUSAL.to_vec();
        r.push(reason);
        l.r.push(&r);
        l
    }

    pub fn ready(&self) -> bool {
        self.t.is_some()
    }

    /// Nothing left to hand to TCP.
    pub fn drained(&self) -> bool {
        self.r.drained()
    }

    pub fn last_progress(&self) -> u64 {
        self.r.last_progress
    }

    /// Queue a frame (encrypted; split into as many records as it needs).
    pub fn send(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        let t = self.t.as_mut().ok_or(LinkError::Protocol)?;
        let mut recs = Vec::new();
        for chunk in frame.chunks(MAX_PLAINTEXT) {
            let mut ct = Vec::with_capacity(chunk.len() + 16);
            t.send.encrypt(&[], chunk, &mut ct).map_err(|_| LinkError::Protocol)?;
            recs.push(ct);
        }
        for r in recs {
            self.r.push(&r);
        }
        Ok(())
    }

    pub fn flush(&mut self, stack: &mut NetworkStack) {
        self.r.flush(stack);
    }

    fn on_record(&mut self, rec: Vec<u8>) -> Result<(), LinkError> {
        let Some(hs) = self.hs.as_mut() else {
            let t = self.t.as_mut().ok_or(LinkError::Protocol)?;
            if self.plain.len() + rec.len() > MAX_FRAME + MAX_MESSAGE {
                return Err(LinkError::Protocol);
            }
            return t.recv.decrypt(&[], &rec, &mut self.plain).map_err(|_| LinkError::Protocol);
        };
        if self.initiator {
            if rec.len() == 5 && &rec[..4] == REFUSAL {
                return Err(if rec[4] == REFUSE_NO_KEY { LinkError::RefusedNoKey } else { LinkError::Refused });
            }
            hs.read_message(&rec).map_err(|_| LinkError::Protocol)?;
        } else {
            hs.read_message(&rec).map_err(|_| LinkError::Protocol)?;
            let rs = hs.remote_static().ok_or(LinkError::Protocol)?;
            match mesh_trust::paired_by_dh(&rs) {
                Some(p) => self.peer = Some(p),
                None => {
                    self.hs = None;
                    let mut r = REFUSAL.to_vec();
                    r.push(REFUSE_UNPAIRED);
                    self.r.push(&r);
                    return Err(LinkError::Unpaired(rs));
                }
            }
            let msg2 = hs.write_message(&[]).map_err(|_| LinkError::Protocol)?;
            self.r.push(&msg2);
        }
        let hs = self.hs.take().unwrap();
        self.t = Some(hs.into_transport().map_err(|_| LinkError::Protocol)?);
        Ok(())
    }

    /// Bytes read and not used: what follows on a connection whose link
    /// part is over (mesh_relay.rs).
    pub(crate) fn take_unread(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.r.inbuf)
    }

    /// Move bytes both ways and act on every whole record that has arrived.
    pub fn drive(&mut self, stack: &mut NetworkStack) -> Result<(), LinkError> {
        if let Some(o) = self.opening.as_mut() {
            let through = o.drive(stack)?;
            self.r.last_progress = o.last_progress();
            if !through {
                return Ok(());
            }
            self.r.inbuf = o.rest();
            self.opening = None;
        }
        if self.initiator && !self.sent_msg1 && stack.tcp_may_send(self.handle) {
            let hs = self.hs.as_mut().ok_or(LinkError::Protocol)?;
            let m1 = hs.write_message(&[]).map_err(|_| LinkError::Protocol)?;
            self.r.push(&m1);
            self.sent_msg1 = true;
        }
        self.r.flush(stack);
        self.r.fill(stack, self.t.is_none())?;
        while let Some(rec) = self.r.next() {
            self.on_record(rec)?;
        }
        self.r.flush(stack);
        Ok(())
    }

    /// A whole VLDS frame from the other side, if one has arrived.
    pub fn take_frame(&mut self) -> Result<Option<Vec<u8>>, LinkError> {
        if self.plain.len() < 12 {
            return Ok(None);
        }
        let magic = u32::from_le_bytes(self.plain[0..4].try_into().unwrap());
        if magic != crate::net::distributed::WIRE_MAGIC {
            return Err(LinkError::Protocol);
        }
        let len = u32::from_le_bytes(self.plain[4..8].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err(LinkError::Protocol);
        }
        if self.plain.len() < 12 + len {
            return Ok(None);
        }
        let rest = self.plain.split_off(12 + len);
        Ok(Some(core::mem::replace(&mut self.plain, rest)))
    }
}

// -----| data on the move |-----

/// Set when a mesh connection sent or received something.
static MOVED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub(crate) fn moved() {
    MOVED.store(true, Ordering::Relaxed);
}

/// Has anything moved since this was last asked?
pub(crate) fn take_moved() -> bool {
    MOVED.swap(false, Ordering::Relaxed)
}

// -----| the blocking client |-----

/// Send `frame` to `ip:port` (a paired node whose X25519 key is
/// `remote_dh`) and return its reply frame. While waiting, keeps serving
/// other nodes' requests (service_mesh_once), as the old plain-TCP client
/// did, so two nodes asking each other at once don't deadlock.
pub fn request(ip: Ipv4Address, port: u16, remote_dh: [u8; 32], frame: &[u8]) -> Result<Vec<u8>, LinkError> {
    let mut link = {
        let mut net = NETWORK.lock();
        let stack = net.as_mut().ok_or(LinkError::Network)?;
        Link::connect(stack, ip, port, remote_dh)?
    };
    let mut sent = false;
    let result = loop {
        let step = {
            let mut net = NETWORK.lock();
            let Some(stack) = net.as_mut() else { break Err(LinkError::Network) };
            stack.poll();
            (|| -> Result<Option<Vec<u8>>, LinkError> {
                link.drive(stack)?;
                if link.ready() && !sent {
                    link.send(frame)?;
                    sent = true;
                    link.flush(stack);
                }
                if let Some(f) = link.take_frame()? {
                    return Ok(Some(f));
                }
                if !stack.tcp_is_active(link.handle) {
                    return Err(LinkError::Network);
                }
                Ok(None)
            })()
        };
        match step {
            Ok(Some(reply)) => break Ok(reply),
            Err(e) => break Err(e),
            Ok(None) => {}
        }
        crate::net::distributed::service_mesh_once();
        if now().saturating_sub(link.last_progress()) > IDLE_TIMEOUT_MS {
            break Err(LinkError::Timeout);
        }
    };
    if let Some(stack) = NETWORK.lock().as_mut() {
        stack.close_socket(link.handle);
    }
    if let Err(e) = result {
        crate::serial_println!("[MESH] request to {}:{} failed: {:?}", ip, port, e);
    }
    result
}

// -----| the server side |-----

/// A request a listener has read: who sent it, and the frame.
pub struct Incoming {
    pub handle: SocketHandle,
    pub frame: Vec<u8>,
    pub peer: Paired,
    pub ip: Ipv4Address,
}

/// Answered connections of one port still sending their reply.
const CLOSING_MAX: usize = 4;

/// One listening port. One request is read at a time; once it's answered,
/// the next connection is listened for while the reply goes out.
pub struct Listener {
    pub port: u16,
    tag: &'static str,
    handle: Option<SocketHandle>,
    link: Option<Link>,
    closing: Vec<(SocketHandle, Link)>,
    started_at: Option<u64>,
    warned: bool,
    logged: Option<(State, Option<IpEndpoint>)>,
}

impl Listener {
    pub const fn new(port: u16, tag: &'static str) -> Self {
        Self { port, tag, handle: None, link: None, closing: Vec::new(), started_at: None, warned: false, logged: None }
    }

    fn reset(&mut self, stack: &mut NetworkStack) {
        if let Some(h) = self.handle.take() {
            stack.close_socket(h);
        }
        self.link = None;
        self.started_at = None;
    }

    /// Open the listening socket, if there's none.
    fn listen(&mut self, stack: &mut NetworkStack) {
        if self.handle.is_none() {
            match stack.open_tcp(0) {
                Ok(h) => match stack.tcp_listen(h, self.port) {
                    Ok(()) => {
                        crate::serial_println!("[DIST/{}] Listening on port {} (handle={:?})", self.tag, self.port, h);
                        self.handle = Some(h);
                        self.started_at = None;
                    }
                    Err(e) => {
                        if !self.warned {
                            crate::serial_println!("[DIST/{}] tcp_listen on port {} failed: {:?}", self.tag, self.port, e);
                            self.warned = true;
                        }
                        stack.close_socket(h);
                        return;
                    }
                },
                Err(e) => {
                    if !self.warned {
                        crate::serial_println!("[DIST/{}] open_tcp failed: {:?}", self.tag, e);
                        self.warned = true;
                    }
                    return;
                }
            }
        }
    }

    /// The connection has its answer: it's closed once that's out, and the
    /// next one is listened for now, as a node with more to ask connects
    /// again at once.
    fn finish(&mut self, stack: &mut NetworkStack) {
        if let (Some(h), Some(l)) = (self.handle.take(), self.link.take()) {
            self.closing.push((h, l));
        }
        self.started_at = None;
        self.listen(stack);
    }

    /// Bookkeeping, and a request if one has fully arrived (processed by
    /// the caller after it lets go of the mesh lock).
    pub fn poll(&mut self, stack: &mut NetworkStack) -> Option<Incoming> {
        // Replies (and refusals) still going out: closed once they're out.
        let tag = self.tag;
        self.closing.retain_mut(|(h, l)| {
            l.flush(stack);
            let done = (l.drained() && stack.tcp_send_queue_len(*h) == 0) || !stack.tcp_is_active(*h)
                || now().saturating_sub(l.last_progress()) > SERVER_STUCK_MS;
            if done {
                crate::serial_println!("[DIST/{}] Response flushed, closing connection", tag);
                stack.close_socket(*h);
            }
            !done
        });
        if self.closing.len() >= CLOSING_MAX {
            return None;
        }

        self.listen(stack);
        let h = self.handle?;

        // The listener's state, logged when it changes.
        let seen = (stack.tcp_state(h), stack.tcp_remote_endpoint(h));
        if self.logged != Some(seen) {
            self.logged = Some(seen);
            crate::serial_println!("[DIST/{}] listener (handle={:?}) state: {:?} remote: {:?}", self.tag, h, seen.0, seen.1);
        }

        // A connection that stops making progress is dropped, so a peer
        // that connects and stalls can't wedge the port.
        let t = now();
        if seen.0 == State::Listen {
            self.started_at = None;
            return None;
        }
        let started = *self.started_at.get_or_insert(t);
        let last = self.link.as_ref().map(|l| l.last_progress()).unwrap_or(started);
        if t.saturating_sub(last) > SERVER_STUCK_MS {
            crate::serial_println!("[DIST/{}] Connection stuck in {:?} for >{}ms, forcing reset", self.tag, seen.0, SERVER_STUCK_MS);
            self.reset(stack);
            return None;
        }
        if !matches!(seen.0, State::Established | State::CloseWait) {
            return None;
        }
        let ip = match seen.1 {
            Some(IpEndpoint { addr: IpAddress::Ipv4(ip), .. }) => ip,
            _ => Ipv4Address::UNSPECIFIED,
        };

        if self.link.is_none() {
            match Link::accept(h, self.port) {
                Ok(l) => self.link = Some(l),
                Err(_) => {
                    // No usable key here: say so and close.
                    self.link = Some(Link::refusal(h, REFUSE_NO_KEY));
                    self.finish(stack);
                    return None;
                }
            }
        }
        let link = self.link.as_mut().unwrap();
        match link.drive(stack).and_then(|_| link.take_frame()) {
            Ok(Some(frame)) => {
                let peer = link.peer.clone()?;
                crate::serial_println!("[DIST/{}] Request ({} bytes) from {} ({})", self.tag, frame.len(), peer.name, ip);
                Some(Incoming { handle: h, frame, peer, ip })
            }
            Ok(None) => None,
            Err(LinkError::Unpaired(key)) => {
                refused(self.tag, ip, &key);
                self.finish(stack);
                None
            }
            Err(e) => {
                crate::serial_println!("[DIST/{}] connection from {} dropped: {:?}", self.tag, ip, e);
                self.reset(stack);
                None
            }
        }
    }

    /// Queue the reply to a request `poll` returned, and close once it's out.
    pub fn deliver(&mut self, stack: &mut NetworkStack, handle: SocketHandle, reply: &[u8]) {
        if self.handle != Some(handle) {
            return;
        }
        if let Some(l) = self.link.as_mut() {
            if l.send(reply).is_err() {
                self.reset(stack);
                return;
            }
            l.flush(stack);
        }
        self.finish(stack);
    }
}

/// Refusals waiting for the security log (written from distributed::tick,
/// outside the mesh and network locks the listener runs under).
/// A refusal (or a count of them) waiting to go to the security log.
struct Refusal {
    tags: alloc::string::String,
    ip: Ipv4Address,
    key: [u8; 32],
    /// 0: one refusal; otherwise how many more came in the minute after it.
    more: u32,
}
static REFUSALS: Mutex<Vec<Refusal>> = Mutex::new(Vec::new());

/// Refusals already logged in the last minute, per node key and address,
/// with how many more were refused since (so a node retrying, or a hostile
/// one, can't flood the security log, and nothing is dropped silently).
struct Recent {
    key: [u8; 32],
    ip: Ipv4Address,
    at: u64,
    more: u32,
    tags: alloc::string::String,
}
static RECENT: Mutex<Vec<Recent>> = Mutex::new(Vec::new());
/// How long one logged refusal stands for the next ones.
const REFUSAL_WINDOW_MS: u64 = 60_000;
/// Keys tracked at once; past that a refusal is always logged.
const RECENT_MAX: usize = 16;

fn key_hint(key: &[u8; 32]) -> alloc::string::String {
    alloc::format!("{:02x}{:02x}{:02x}{:02x}", key[0], key[1], key[2], key[3])
}

fn push_refusal(r: Refusal) {
    let mut q = REFUSALS.lock();
    if q.len() < 32 {
        q.push(r);
    }
}

/// Note a refused connection: logged once per key and address a minute,
/// the rest counted and summed up when that minute is over. Called with
/// the network lock held, so the node is named later, in flush_log.
pub(crate) fn refused(tag: &str, ip: Ipv4Address, key: &[u8; 32]) {
    let t = now();
    crate::serial_println!("[MESH] refused {} connection from {}: node key {}… isn't paired", tag, ip, key_hint(key));
    let mut r = RECENT.lock();
    if let Some(e) = r.iter_mut().find(|e| &e.key == key && e.ip == ip && t.saturating_sub(e.at) < REFUSAL_WINDOW_MS) {
        e.more += 1;
        if !e.tags.split('/').any(|x| x == tag) {
            e.tags.push('/');
            e.tags.push_str(tag);
        }
        return;
    }
    if r.len() < RECENT_MAX {
        r.push(Recent { key: *key, ip, at: t, more: 0, tags: alloc::string::String::from(tag) });
    }
    drop(r);
    push_refusal(Refusal { tags: alloc::string::String::from(tag), ip, key: *key, more: 0 });
}

/// The refused node as people know it: the fingerprint and name from its
/// signed announcements if it sends them (as PEERS and MESH PAIRED show
/// nodes), else the start of the key it connected with.
fn name_key(key: &[u8; 32]) -> alloc::string::String {
    let mesh = crate::net::distributed::NODE_MESH.lock();
    match mesh.peers.values().find(|n| n.identity.is_some_and(|i| &i.dh == key)) {
        Some(n) => alloc::format!("{} ({})", n.hostname, n.identity.map(|i| i.fingerprint()).unwrap_or_default()),
        None => alloc::format!("unknown node key {}…", key_hint(key)),
    }
}

/// Write noted refusals to the security log (and the count of those held
/// back, once their minute is over). With no lock held: it takes the mesh
/// lock to name the nodes, and the log write is a file write.
pub fn flush_log() {
    let t = now();
    {
        let mut r = RECENT.lock();
        let mut i = 0;
        while i < r.len() {
            if t.saturating_sub(r[i].at) >= REFUSAL_WINDOW_MS {
                let e = r.remove(i);
                if e.more > 0 {
                    push_refusal(Refusal { tags: e.tags, ip: e.ip, key: e.key, more: e.more });
                }
            } else {
                i += 1;
            }
        }
    }
    let list = core::mem::take(&mut *REFUSALS.lock());
    for e in list {
        let who = name_key(&e.key);
        let line = if e.more == 0 {
            alloc::format!("mesh: refused {} connection from {} at {}: not paired", e.tags, who, e.ip)
        } else {
            alloc::format!("mesh: refused {} more {} connection(s) from {} at {} in the minute after", e.more, e.tags, who, e.ip)
        };
        crate::security::access::seclog_as(0, &line);
    }
}

// -----| the outbox: control messages sent from under the mesh lock |-----

struct Pending {
    ip: Ipv4Address,
    dh: [u8; 32],
    frame: Vec<u8>,
    what: &'static str,
    link: Option<Link>,
    sent: bool,
}

static OUTBOX: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
/// The most control messages waiting at once.
const OUTBOX_MAX: usize = 16;

/// Queue a control frame for a paired node, sent over a link on the next
/// ticks. Safe to call with the mesh lock held.
pub fn post(ip: Ipv4Address, dh: [u8; 32], frame: Vec<u8>, what: &'static str) -> bool {
    let mut q = OUTBOX.lock();
    if q.len() >= OUTBOX_MAX {
        return false;
    }
    q.push(Pending { ip, dh, frame, what, link: None, sent: false });
    true
}

/// Move queued control messages along (from distributed::tick, with no
/// mesh lock held). Never blocks.
pub fn drive_outbox() {
    let Some(mut q) = OUTBOX.try_lock() else { return };
    if q.is_empty() {
        return;
    }
    let mut net = NETWORK.lock();
    let Some(stack) = net.as_mut() else { return };
    let mut i = 0;
    while i < q.len() {
        let p = &mut q[i];
        let outcome: Result<bool, LinkError> = (|| {
            if p.link.is_none() {
                p.link = Some(Link::connect(stack, p.ip, crate::net::distributed::EXEC_PORT, p.dh)?);
            }
            let l = p.link.as_mut().unwrap();
            l.drive(stack)?;
            if l.ready() && !p.sent {
                l.send(&p.frame)?;
                p.sent = true;
                l.flush(stack);
            }
            if l.take_frame()?.is_some() {
                return Ok(true);
            }
            if !stack.tcp_is_active(l.handle) {
                return Err(LinkError::Network);
            }
            if now().saturating_sub(l.last_progress()) > IDLE_TIMEOUT_MS {
                return Err(LinkError::Timeout);
            }
            Ok(false)
        })();
        match outcome {
            Ok(false) => i += 1,
            done => {
                let p = q.remove(i);
                if let Some(l) = p.link {
                    stack.close_socket(l.handle);
                }
                match done {
                    Ok(_) => crate::serial_println!("[MESH] {} delivered to {}", p.what, p.ip),
                    Err(e) => {
                        crate::serial_println!("[MESH] {} to {} not delivered: {:?}", p.what, p.ip, e);
                        drop(net);
                        drop(q);
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Mesh",
                            &alloc::format!("Couldn't send the {} ({}).", p.what, describe(e)));
                        return;
                    }
                }
            }
        }
    }
}

/// For people: what went wrong.
pub fn describe(e: LinkError) -> &'static str {
    match e {
        LinkError::Network => "the node didn't answer",
        LinkError::Timeout => "timed out",
        LinkError::Refused => "the node hasn't paired with this one",
        LinkError::RefusedNoKey => "the node's key file is damaged",
        LinkError::Unpaired(_) => "not paired",
        LinkError::Protocol => "the connection wasn't valid",
        LinkError::NoKey => "this node's key file is damaged",
    }
}
