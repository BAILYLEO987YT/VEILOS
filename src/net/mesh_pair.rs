// -----| Pairing two mesh nodes |-----
//
// The user starts it on one machine (MESH PAIR <peer>, or the mesh
// manager); the other shows a dialog. Both show the same six-digit code,
// and the user confirms on both that the codes match. Only then does each
// add the other to its paired list (mesh_trust.rs).
//
// The connection, on port 7707, runs Noise XX (noise.rs): each side's
// static X25519 key travels encrypted and is tied to the session by
// Diffie-Hellman. A machine in the middle would run one handshake with
// each side; the codes then come from two different sessions.
//
// A code of six digits could be matched by a machine in the middle that
// tries many ephemeral keys until its two sessions give the same code. So
// the code also covers a random value from each side, committed before it
// matters (as Bluetooth's numeric comparison does): the initiator sends a
// hash of its value in the first message and reveals the value only after
// the responder has sent its own. Neither the middle machine's session with
// the initiator nor the one with the responder can then be steered towards
// a chosen code; they match by chance one time in a million.
//
//   I -> R   XX msg1 (e)                payload: SHA-256("VEILOS pair commit" || nI)
//   R -> I   XX msg2 (e, ee, s, es)     payload: nR
//   I -> R   XX msg3 (s, se)            payload: nI     (R checks the hash)
//   both     transport: [Ed25519 public 32] [signature 64] [node id 8]
//                       [name_len u8] [name]
//            the signature, by the sender's Ed25519 key, over
//            "VEILOS pair id 1" || handshake hash || the sender's X25519 key
//   both     transport: "Y" (the user confirmed) or "N" (they didn't)
//
//   code = SHA-256("VEILOS pair code 1" || handshake hash || nI || nR),
//          its first 4 bytes as a number, mod 1,000,000
//
// One pairing at a time: while one is under way the pairing port is closed.
// Pairing (starting, confirming, unpairing) is for an administrator who is
// signed in here, never for a command that came from another machine.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};
use spin::Mutex;

use crate::net::mesh_link::Records;
use crate::net::mesh_trust::{self, Identity, Paired};
use crate::net::network::{NetworkStack, NETWORK};
use crate::net::noise::{Handshake, Pattern, Transport};

pub const PAIR_PORT: u16 = 7707;
const PROLOGUE: &[u8] = b"VEILOS pair 1";
/// The whole pairing, both confirmations included, must end within this.
const PAIR_TIMEOUT_MS: u64 = 120_000;
/// The handshake itself (no person involved yet).
const HANDSHAKE_TIMEOUT_MS: u64 = 10_000;

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn commit(n: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"VEILOS pair commit");
    h.update(n);
    h.finalize().into()
}

fn derive_code(hash: &[u8; 32], ni: &[u8; 32], nr: &[u8; 32]) -> u32 {
    let mut h = Sha256::new();
    h.update(b"VEILOS pair code 1");
    h.update(hash);
    h.update(ni);
    h.update(nr);
    let d = h.finalize();
    u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000
}

/// "123 456"
pub fn format_code(c: u32) -> String {
    alloc::format!("{:03} {:03}", c / 1000, c % 1000)
}

/// May the person here start, confirm or undo a pairing?
pub fn may_manage() -> Result<(), &'static str> {
    if crate::security::access::REMOTE.load(Ordering::Acquire) {
        return Err("pairing can't be done from another machine");
    }
    if !crate::security::users::SESSION.lock().logged_in {
        return Err("sign in first");
    }
    if !crate::security::access::Actor::session().admin {
        return Err("only an administrator can pair nodes");
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Connecting, or the handshake is under way.
    Handshake,
    /// The codes are shown; waiting for the people.
    Confirm,
    /// Paired (shown briefly).
    Paired,
    /// Over: rejected, timed out, failed.
    Failed,
}

/// The other node, as the pairing learnt it.
#[derive(Clone, Debug)]
pub struct PeerInfo {
    pub id: Identity,
    pub node: [u8; 8],
    pub name: String,
}

struct Session {
    initiator: bool,
    r: Records,
    /// Still being opened through another node (mesh_relay.rs).
    opening: Option<crate::net::mesh_relay::Opening>,
    hs: Option<Handshake>,
    t: Option<Transport>,
    ip: Ipv4Address,
    n_mine: [u8; 32],
    n_ini: Option<[u8; 32]>,
    n_resp: Option<[u8; 32]>,
    their_commit: Option<[u8; 32]>,
    sent_msg1: bool,
    sent_identity: bool,
    code: Option<u32>,
    peer: Option<PeerInfo>,
    local_ok: bool,
    remote_ok: bool,
    sent_answer: bool,
    phase: Phase,
    /// Why it failed, for the person.
    why: &'static str,
    started: u64,
    ended_at: u64,
    /// The socket has been closed (never close it twice).
    closed: bool,
    /// This node's id and name, sent in the identity record.
    me: ([u8; 8], String),
}

/// What the dialog and MESH PAIR STATUS show.
#[derive(Clone, Debug)]
pub struct View {
    pub initiator: bool,
    pub ip: Ipv4Address,
    pub phase: Phase,
    pub code: Option<u32>,
    pub peer: Option<PeerInfo>,
    pub local_ok: bool,
    pub remote_ok: bool,
    pub why: &'static str,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static LISTEN: Mutex<Option<SocketHandle>> = Mutex::new(None);
/// Bumped whenever what the dialog shows changes (desktop repaints).
pub static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

impl Session {
    fn new(initiator: bool, handle: SocketHandle, ip: Ipv4Address, me: ([u8; 8], String)) -> Result<Self, &'static str> {
        let s = mesh_trust::static_keypair()?;
        let hs = Handshake::new(Pattern::XX, initiator, PROLOGUE, s, None, mesh_trust::random)
            .map_err(|_| "this node's key is unusable")?;
        let mut n = [0u8; 32];
        mesh_trust::random(&mut n);
        Ok(Self {
            initiator,
            r: Records::new(handle),
            opening: None,
            hs: Some(hs),
            t: None,
            ip,
            n_mine: n,
            n_ini: if initiator { Some(n) } else { None },
            n_resp: if initiator { None } else { Some(n) },
            their_commit: None,
            sent_msg1: false,
            sent_identity: false,
            code: None,
            peer: None,
            local_ok: false,
            remote_ok: false,
            sent_answer: false,
            phase: Phase::Handshake,
            why: "",
            started: now(),
            ended_at: 0,
            closed: false,
            me,
        })
    }

    fn fail(&mut self, why: &'static str) {
        if self.phase != Phase::Failed && self.phase != Phase::Paired {
            crate::serial_println!("[MESH] pairing with {} ended: {}", self.ip, why);
            self.phase = Phase::Failed;
            self.why = why;
            self.ended_at = now();
            changed();
        }
    }

    fn identity_record(&self, hash: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
        let id = mesh_trust::identity()?;
        let mut covered = hash.to_vec();
        covered.extend_from_slice(&id.dh);
        let sig = mesh_trust::sign(b"VEILOS pair id 1", &covered)?;
        let (node, name) = (&self.me.0, &self.me.1);
        let mut rec = id.sign.to_vec();
        rec.extend_from_slice(&sig);
        rec.extend_from_slice(node);
        let nb = name.as_bytes();
        let nl = nb.len().min(64);
        rec.push(nl as u8);
        rec.extend_from_slice(&nb[..nl]);
        Ok(rec)
    }

    fn read_identity(&self, rec: &[u8], hash: &[u8; 32], their_dh: &[u8; 32]) -> Option<PeerInfo> {
        if rec.len() < 32 + 64 + 8 + 1 {
            return None;
        }
        let mut sign = [0u8; 32];
        let mut sig = [0u8; 64];
        let mut node = [0u8; 8];
        sign.copy_from_slice(&rec[..32]);
        sig.copy_from_slice(&rec[32..96]);
        node.copy_from_slice(&rec[96..104]);
        let nl = rec[104] as usize;
        let name = rec.get(105..105 + nl)?;
        let mut covered = hash.to_vec();
        covered.extend_from_slice(their_dh);
        if !mesh_trust::verify(&sign, b"VEILOS pair id 1", &covered, &sig) {
            return None;
        }
        let name: String = String::from_utf8_lossy(name).chars().filter(|c| !c.is_control()).collect();
        Some(PeerInfo { id: Identity { sign, dh: *their_dh }, node, name })
    }

    fn on_record(&mut self, rec: Vec<u8>) -> Result<(), &'static str> {
        if let Some(hs) = self.hs.as_mut() {
            let payload = hs.read_message(&rec).map_err(|_| "the other node's handshake didn't check out")?;
            match (self.initiator, hs.finished()) {
                // Responder, msg1: the initiator's commitment.
                (false, false) if self.their_commit.is_none() => {
                    let c: [u8; 32] = payload.as_slice().try_into().map_err(|_| "malformed pairing message")?;
                    self.their_commit = Some(c);
                    let m2 = hs.write_message(&self.n_mine).map_err(|_| "handshake failed")?;
                    self.r.push(&m2);
                }
                // Initiator, msg2: the responder's value; reveal ours.
                (true, false) => {
                    let n: [u8; 32] = payload.as_slice().try_into().map_err(|_| "malformed pairing message")?;
                    self.n_resp = Some(n);
                    let m3 = hs.write_message(&self.n_mine).map_err(|_| "handshake failed")?;
                    self.r.push(&m3);
                }
                // Responder, msg3: the initiator's value, which must match
                // its commitment.
                (false, true) => {
                    let n: [u8; 32] = payload.as_slice().try_into().map_err(|_| "malformed pairing message")?;
                    if Some(commit(&n)) != self.their_commit {
                        return Err("the other node's value didn't match its commitment");
                    }
                    self.n_ini = Some(n);
                }
                _ => return Err("pairing messages out of order"),
            }
            if self.hs.as_ref().unwrap().finished() {
                let hs = self.hs.take().unwrap();
                let t = hs.into_transport().map_err(|_| "handshake failed")?;
                let code = derive_code(&t.hash, self.n_ini.as_ref().unwrap(), self.n_resp.as_ref().unwrap());
                let rec = self.identity_record(&t.hash)?;
                self.t = Some(t);
                self.send(&rec)?;
                self.sent_identity = true;
                self.code = Some(code);
            }
            return Ok(());
        }
        let t = self.t.as_mut().ok_or("pairing messages out of order")?;
        let mut pt = Vec::new();
        t.recv.decrypt(&[], &rec, &mut pt).map_err(|_| "a pairing message didn't decrypt")?;
        if self.peer.is_none() {
            let (hash, rs) = (t.hash, t.remote_static);
            let peer = self.read_identity(&pt, &hash, &rs).ok_or("the other node's identity didn't check out")?;
            if mesh_trust::identity().map(|me| me == peer.id).unwrap_or(false) {
                return Err("it has this PC's own identity (a copied disk?): MESH RESET on one of them");
            }
            crate::serial_println!("[MESH] pairing with {} ({}): code {}", peer.name, peer.id.fingerprint(), format_code(self.code.unwrap_or(0)));
            self.peer = Some(peer);
            self.phase = Phase::Confirm;
            changed();
            return Ok(());
        }
        match pt.as_slice() {
            b"Y" => {
                self.remote_ok = true;
                changed();
                Ok(())
            }
            b"N" => Err("the other machine didn't confirm"),
            _ => Err("malformed pairing message"),
        }
    }

    fn send(&mut self, pt: &[u8]) -> Result<(), &'static str> {
        let t = self.t.as_mut().ok_or("not connected")?;
        let mut ct = Vec::new();
        t.send.encrypt(&[], pt, &mut ct).map_err(|_| "encryption failed")?;
        self.r.push(&ct);
        Ok(())
    }

    /// Ok(true): both people confirmed (the caller saves the pairing, with
    /// the network lock let go).
    fn drive(&mut self, stack: &mut NetworkStack) -> Result<bool, &'static str> {
        if let Some(o) = self.opening.as_mut() {
            let late = now().saturating_sub(self.started) > HANDSHAKE_TIMEOUT_MS;
            if !o.drive(stack).map_err(|_| "couldn't reach it through the other PC")? && !late {
                return Ok(false);
            }
            self.opening = None;
        }
        if self.initiator && !self.sent_msg1 && stack.tcp_may_send(self.r.handle) {
            let c = commit(&self.n_mine);
            let m1 = self.hs.as_mut().ok_or("handshake failed")?.write_message(&c).map_err(|_| "handshake failed")?;
            self.r.push(&m1);
            self.sent_msg1 = true;
        }
        self.r.flush(stack);
        // Pairing records are all small (the identity is ~170 bytes).
        self.r.fill(stack, true).map_err(|_| "a pairing message was too long")?;
        while let Some(rec) = self.r.next() {
            self.on_record(rec)?;
        }
        if self.local_ok && !self.sent_answer && self.t.is_some() {
            self.send(b"Y")?;
            self.sent_answer = true;
        }
        self.r.flush(stack);
        if self.local_ok && self.remote_ok && self.phase == Phase::Confirm {
            return Ok(true);
        }
        let t = now();
        if self.code.is_none() && t.saturating_sub(self.started) > HANDSHAKE_TIMEOUT_MS {
            return Err("the other node didn't answer");
        }
        if t.saturating_sub(self.started) > PAIR_TIMEOUT_MS {
            return Err("timed out waiting for confirmation");
        }
        if self.phase != Phase::Paired && !stack.tcp_is_active(self.r.handle) {
            return Err(if self.code.is_none() { "the other node closed the connection" } else { "the other machine cancelled" });
        }
        Ok(false)
    }

    fn close(&mut self, stack: &mut NetworkStack) {
        if !self.closed {
            stack.close_socket(self.r.handle);
            self.closed = true;
        }
    }
}

/// Start pairing with the node at `ip` (this side initiates), or through
/// another node, if that's the way to it. `key`: the one it announces.
pub fn start(ip: Ipv4Address, key: Option<[u8; 32]>) -> Result<(), &'static str> {
    may_manage()?;
    mesh_trust::identity()?;
    let me = local();
    let mut g = SESSION.lock();
    if g.as_ref().is_some_and(|s| matches!(s.phase, Phase::Handshake | Phase::Confirm)) {
        return Err("a pairing is already under way");
    }
    let mut net = NETWORK.lock();
    let stack = net.as_mut().ok_or("the network isn't up")?;
    let through = key.and_then(|k| Some((k, crate::net::mesh_relay::route(&k)?)));
    let (h, opening) = match through {
        Some((k, via)) => {
            let o = crate::net::mesh_relay::Opening::connect(stack, via, k, PAIR_PORT).map_err(|_| "couldn't connect")?;
            (o.handle(), Some(o))
        }
        None => {
            let h = stack.open_tcp(0).map_err(|_| "couldn't open a connection")?;
            let remote = IpEndpoint::new(IpAddress::Ipv4(ip), PAIR_PORT);
            if stack.tcp_connect(h, remote, crate::net::distributed::next_ephemeral_port()).is_err() {
                stack.close_socket(h);
                return Err("couldn't connect");
            }
            (h, None)
        }
    };
    match Session::new(true, h, ip, me) {
        Ok(mut s) => {
            s.opening = opening;
            if let Some(mut old) = g.take() {
                old.close(stack);
            }
            *g = Some(s);
            changed();
            Ok(())
        }
        Err(e) => {
            stack.close_socket(h);
            Err(e)
        }
    }
}

/// The person here says the codes match.
pub fn confirm() -> Result<(), &'static str> {
    may_manage()?;
    let mut g = SESSION.lock();
    let s = g.as_mut().ok_or("no pairing is under way")?;
    if s.phase != Phase::Confirm {
        return Err("there's no code to confirm yet");
    }
    s.local_ok = true;
    changed();
    Ok(())
}

/// The person here says no (or cancels).
pub fn reject() {
    let mut g = SESSION.lock();
    let Some(s) = g.as_mut() else { return };
    if matches!(s.phase, Phase::Handshake | Phase::Confirm) {
        if s.t.is_some() && !s.sent_answer {
            let _ = s.send(b"N");
            s.sent_answer = true;
            if let Some(stack) = NETWORK.lock().as_mut() {
                s.r.flush(stack);
            }
        }
        s.fail("cancelled here");
    }
}

pub fn view() -> Option<View> {
    let g = SESSION.lock();
    let s = g.as_ref()?;
    Some(View {
        initiator: s.initiator,
        ip: s.ip,
        phase: s.phase,
        code: s.code,
        peer: s.peer.clone(),
        local_ok: s.local_ok,
        remote_ok: s.remote_ok,
        why: s.why,
    })
}

fn local() -> ([u8; 8], String) {
    let m = crate::net::distributed::NODE_MESH.lock();
    (m.local_id.0, m.hostname.clone())
}

/// Drive the pairing listener and any session (from distributed::tick, no
/// mesh lock held).
pub fn service() {
    // Read before the network lock is taken (the mesh takes them the other
    // way round).
    let me = local();
    let Some(mut g) = SESSION.try_lock() else { return };
    let mut net = NETWORK.lock();
    let Some(stack) = net.as_mut() else { return };
    let mut notice: Option<(bool, String)> = None;
    let mut complete = false;

    if let Some(s) = g.as_mut() {
        match s.phase {
            Phase::Handshake | Phase::Confirm => match s.drive(stack) {
                Ok(done) => complete = done,
                Err(why) => {
                    // Tell the other side, if there's a channel to do it on.
                    if s.t.is_some() && !s.sent_answer {
                        let _ = s.send(b"N");
                        s.sent_answer = true;
                        s.r.flush(stack);
                    }
                    s.fail(why);
                    notice = Some((false, alloc::format!("Pairing didn't finish: {}.", why)));
                }
            },
            Phase::Paired | Phase::Failed => {
                // Let the last record drain, then close; drop the session a
                // little later (the dialog shows how it ended). Once closed,
                // the handle is gone from the socket set (and may already
                // name someone else's socket): never touch it again.
                let t = now();
                if !s.closed {
                    s.r.flush(stack);
                    if t.saturating_sub(s.ended_at) > 1_500 || (s.r.drained() && stack.tcp_send_queue_len(s.r.handle) == 0) {
                        s.close(stack);
                    }
                }
                if t.saturating_sub(s.ended_at) > 4_000 {
                    s.close(stack);
                    *g = None;
                    changed();
                }
            }
        }
    }

    // The pairing port listens only while no pairing is under way.
    let mut l = LISTEN.lock();
    if g.is_some() {
        if let Some(h) = l.take() {
            stack.close_socket(h);
        }
    } else {
        if l.is_none() {
            if let Ok(h) = stack.open_tcp(0) {
                if stack.tcp_listen(h, PAIR_PORT).is_ok() {
                    *l = Some(h);
                } else {
                    stack.close_socket(h);
                }
            }
        }
        if let Some(h) = *l {
            if matches!(stack.tcp_state(h), State::Established) {
                let ip = match stack.tcp_remote_endpoint(h) {
                    Some(IpEndpoint { addr: IpAddress::Ipv4(ip), .. }) => ip,
                    _ => Ipv4Address::UNSPECIFIED,
                };
                *l = None;
                match Session::new(false, h, ip, me) {
                    Ok(s) => {
                        crate::serial_println!("[MESH] pairing request from {}", ip);
                        *g = Some(s);
                        changed();
                    }
                    Err(e) => {
                        crate::serial_println!("[MESH] pairing request from {} not taken: {}", ip, e);
                        stack.close_socket(h);
                    }
                }
            }
        }
    }
    drop(l);
    drop(net);

    // Both people confirmed: save it (a file write, so not under the
    // network lock).
    if complete {
        if let Some(s) = g.as_mut() {
            let p = s.peer.clone();
            match p.map(|p| (mesh_trust::add_paired(Paired { id: p.id, node: p.node, name: p.name.clone() }), p)) {
                Some((Ok(()), p)) => {
                    crate::security::access::seclog(&alloc::format!("mesh: paired with {} ({}) at {}", p.name, p.id.fingerprint(), s.ip));
                    s.phase = Phase::Paired;
                    s.ended_at = now();
                    changed();
                    notice = Some((true, alloc::format!("Paired with {}.", p.name)));
                    // Announce now, so the other node sees this one as
                    // paired without waiting for the next round.
                    crate::net::distributed::announce_soon();
                }
                Some((Err(e), _)) => {
                    s.fail(e);
                    notice = Some((false, alloc::format!("Pairing didn't finish: {}.", e)));
                }
                None => s.fail("no peer"),
            }
        }
    }
    drop(g);
    if let Some((ok, n)) = notice {
        let cat = if ok { crate::gui::desktop::NotifCategory::Success } else { crate::gui::desktop::NotifCategory::Warning };
        crate::gui::desktop::notify(cat, "Mesh", &n);
    }
}
