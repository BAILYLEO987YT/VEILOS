// -----| Mesh trust: this node's keys and the nodes it has paired with |-----
//
// NATIVE_ABI_DESIGN.md §5, step N5. Nothing on the mesh is accepted from a
// machine the user hasn't paired with.
//
// This node's identity is two key pairs, made the first time the mesh needs
// them and kept in /etc/keys/node.key, beside the system key and the
// machine's DPAPI key: a machine's key has to be there before anyone signs
// in, so it can't be sealed by a user's master key the way their saved keys
// are. /etc/keys is readable only by admins and written only by the system
// (security/access.rs), and a damaged file is never replaced silently.
//
//   X25519   the static key of every mesh connection (noise.rs, IK) and of
//            pairing (XX).
//   Ed25519  signs this node's announcements, so a paired node's role and
//            mesh size (the Controller election) can't be forged by anyone
//            else on the network.
//
//   node.key: "VNK1" [Ed25519 seed 32] [X25519 secret 32]
//
// The nodes this one has paired with, in /etc/keys/mesh_peers.vmp:
//
//   "VMP1" [count u16], then per node:
//       [Ed25519 public 32] [X25519 public 32] [node id 8] [name_len u8] [name]
//
// A fingerprint names a node to people: SHA-256 of both public keys, its
// first 8 bytes in four groups of hex (PEERS, MESH PAIRED).

use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::net::noise::KeyPair;

pub const NODE_KEY_PATH: &str = "/etc/keys/node.key";
const NODE_KEY_MAGIC: &[u8; 4] = b"VNK1";
pub const PAIRED_PATH: &str = "/etc/keys/mesh_peers.vmp";
const PAIRED_MAGIC: &[u8; 4] = b"VMP1";
/// The most nodes one node keeps paired.
pub const MAX_PAIRED: usize = 256;

/// A node's public identity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Identity {
    pub sign: [u8; 32],
    pub dh: [u8; 32],
}

impl Identity {
    pub fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"VEILOS node");
        h.update(self.sign);
        h.update(self.dh);
        let d = h.finalize();
        alloc::format!("{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}", d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7])
    }
}

struct NodeKeys {
    sign: SigningKey,
    dh_secret: [u8; 32],
    id: Identity,
}

impl Drop for NodeKeys {
    fn drop(&mut self) {
        self.dh_secret.zeroize();
    }
}

/// Loaded once: Ok(keys), or Err(why) when node.key is damaged (the mesh
/// then refuses to make connections rather than invent a new identity).
static KEYS: Mutex<Option<Result<NodeKeys, &'static str>>> = Mutex::new(None);

fn rng(b: &mut [u8]) {
    crate::security::entropy::fill(b);
}

fn load_or_make() -> Result<NodeKeys, &'static str> {
    let vfs = &crate::fs::vfs::VFS;
    let (mut seed, mut dh) = ([0u8; 32], [0u8; 32]);
    match vfs.read_file(NODE_KEY_PATH) {
        Ok(mut b) => {
            if b.len() != 68 || &b[..4] != NODE_KEY_MAGIC {
                b.zeroize();
                crate::serial_println!("[MESH] {} is damaged; not replaced (delete it to make a new identity)", NODE_KEY_PATH);
                return Err("this node's key file is damaged");
            }
            seed.copy_from_slice(&b[4..36]);
            dh.copy_from_slice(&b[36..68]);
            b.zeroize();
        }
        Err(_) => {
            rng(&mut seed);
            rng(&mut dh);
            let mut file = NODE_KEY_MAGIC.to_vec();
            file.extend_from_slice(&seed);
            file.extend_from_slice(&dh);
            let _ = vfs.create_dir("/etc");
            let _ = vfs.create_dir("/etc/keys");
            let ok = vfs.write_file(NODE_KEY_PATH, &file).is_ok();
            file.zeroize();
            if !ok {
                seed.zeroize();
                dh.zeroize();
                crate::serial_println!("[MESH] {} not written; no identity this boot", NODE_KEY_PATH);
                return Err("this node's key couldn't be saved");
            }
            crate::serial_println!("[MESH] node key made");
        }
    }
    let sign = SigningKey::from_bytes(&seed);
    seed.zeroize();
    let dh_pair = KeyPair::from_secret(dh).map_err(|_| "this node's key is unusable")?;
    let id = Identity { sign: sign.verifying_key().to_bytes(), dh: dh_pair.public };
    let keys = NodeKeys { sign, dh_secret: dh, id };
    dh.zeroize();
    crate::serial_println!("[MESH] this node: {}", id.fingerprint());
    Ok(keys)
}

fn with_keys<R>(f: impl FnOnce(&NodeKeys) -> R) -> Result<R, &'static str> {
    let mut g = KEYS.lock();
    if g.is_none() {
        *g = Some(load_or_make());
    }
    match g.as_ref().unwrap() {
        Ok(k) => Ok(f(k)),
        Err(e) => Err(e),
    }
}

/// Give this node a new identity and forget its pairings (MESH RESET): for a
/// disk copied from another PC, whose identity came along.
pub fn reset() -> Result<Identity, &'static str> {
    use crate::fs::vfs::{VfsError, VFS};
    {
        // (Always in this order; nothing else holds both.)
        let mut keys = KEYS.lock();
        let mut paired = PAIRED.lock();
        for path in [PAIRED_PATH, NODE_KEY_PATH] {
            match VFS.delete_file(path) {
                Ok(()) | Err(VfsError::FileNotFound) => {}
                Err(_) => return Err("the old key couldn't be deleted"),
            }
        }
        *paired = Some(Vec::new());
        *keys = None;
    }
    identity()
}

/// This node's public identity.
pub fn identity() -> Result<Identity, &'static str> {
    with_keys(|k| k.id)
}

/// This node's static X25519 key pair, for a handshake.
pub fn static_keypair() -> Result<KeyPair, &'static str> {
    with_keys(|k| KeyPair::from_secret(k.dh_secret).map_err(|_| "this node's key is unusable"))?
}

/// Sign `msg` (domain-separated by `context`) with this node's Ed25519 key.
pub fn sign(context: &[u8], msg: &[u8]) -> Result<[u8; 64], &'static str> {
    let mut m = Vec::with_capacity(context.len() + msg.len());
    m.extend_from_slice(context);
    m.extend_from_slice(msg);
    with_keys(|k| k.sign.sign(&m).to_bytes())
}

/// Check a signature made by `sign`.
pub fn verify(key: &[u8; 32], context: &[u8], msg: &[u8], sig: &[u8; 64]) -> bool {
    let Ok(vk) = VerifyingKey::from_bytes(key) else { return false };
    let mut m = Vec::with_capacity(context.len() + msg.len());
    m.extend_from_slice(context);
    m.extend_from_slice(msg);
    vk.verify_strict(&m, &Signature::from_bytes(sig)).is_ok()
}

/// The random bytes for handshakes.
pub fn random(b: &mut [u8]) {
    rng(b);
}

// -----| the paired list |-----

#[derive(Clone, Debug)]
pub struct Paired {
    pub id: Identity,
    /// The node id it had when it was paired (a label; ids come from MACs).
    pub node: [u8; 8],
    pub name: String,
}

static PAIRED: Mutex<Option<Vec<Paired>>> = Mutex::new(None);

fn load_paired() -> Vec<Paired> {
    let Ok(b) = crate::fs::vfs::VFS.read_file(PAIRED_PATH) else { return Vec::new() };
    if b.len() < 6 || &b[..4] != PAIRED_MAGIC {
        crate::serial_println!("[MESH] {} isn't a paired-node list; no node is paired", PAIRED_PATH);
        return Vec::new();
    }
    let count = u16::from_le_bytes([b[4], b[5]]) as usize;
    let mut out = Vec::new();
    let mut at = 6;
    for _ in 0..count.min(MAX_PAIRED) {
        let Some(fixed) = b.get(at..at + 73) else { break };
        let mut sign = [0u8; 32];
        let mut dh = [0u8; 32];
        let mut node = [0u8; 8];
        sign.copy_from_slice(&fixed[..32]);
        dh.copy_from_slice(&fixed[32..64]);
        node.copy_from_slice(&fixed[64..72]);
        let nl = fixed[72] as usize;
        let Some(name) = b.get(at + 73..at + 73 + nl) else { break };
        out.push(Paired { id: Identity { sign, dh }, node, name: String::from_utf8_lossy(name).into_owned() });
        at += 73 + nl;
    }
    out
}

fn save_paired(list: &[Paired]) -> bool {
    let mut b = PAIRED_MAGIC.to_vec();
    b.extend_from_slice(&(list.len() as u16).to_le_bytes());
    for p in list {
        b.extend_from_slice(&p.id.sign);
        b.extend_from_slice(&p.id.dh);
        b.extend_from_slice(&p.node);
        let name = p.name.as_bytes();
        let nl = name.len().min(255);
        b.push(nl as u8);
        b.extend_from_slice(&name[..nl]);
    }
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir("/etc/keys");
    vfs.write_file(PAIRED_PATH, &b).is_ok()
}

fn with_paired<R>(f: impl FnOnce(&mut Vec<Paired>) -> R) -> R {
    let mut g = PAIRED.lock();
    if g.is_none() {
        *g = Some(load_paired());
    }
    f(g.as_mut().unwrap())
}

/// The paired node with this X25519 key (a connection's static key).
pub fn paired_by_dh(dh: &[u8; 32]) -> Option<Paired> {
    with_paired(|l| l.iter().find(|p| &p.id.dh == dh).cloned())
}

/// Is this exact identity (both keys) paired?
pub fn is_paired(id: &Identity) -> bool {
    with_paired(|l| l.iter().any(|p| &p.id == id))
}

/// Is the node that signs with this key paired?
pub fn is_paired_key(sign: &[u8; 32]) -> bool {
    with_paired(|l| l.iter().any(|p| &p.id.sign == sign))
}

pub fn paired_list() -> Vec<Paired> {
    with_paired(|l| l.clone())
}

/// Add (or, for an identity already there, rename) a paired node.
pub fn add_paired(p: Paired) -> Result<(), &'static str> {
    with_paired(|l| {
        if let Some(old) = l.iter_mut().find(|q| q.id == p.id) {
            *old = p;
        } else {
            if l.len() >= MAX_PAIRED {
                return Err("too many paired nodes");
            }
            // One identity per X25519 key: a node that kept its X25519 key
            // and changed its signing key replaces its old entry.
            l.retain(|q| q.id.dh != p.id.dh);
            l.push(p);
        }
        if save_paired(l) { Ok(()) } else { Err("the paired list couldn't be saved") }
    })
}

/// Remove the paired node whose fingerprint starts with `fp` (one match
/// only). Returns the removed entry.
pub fn remove_paired(fp: &str) -> Result<Paired, &'static str> {
    let fp = fp.trim().to_ascii_lowercase();
    if fp.len() < 4 {
        return Err("give at least 4 characters of the fingerprint");
    }
    with_paired(|l| {
        let hits: Vec<usize> = l.iter().enumerate().filter(|(_, p)| p.id.fingerprint().starts_with(&fp)).map(|(i, _)| i).collect();
        match hits.len() {
            0 => Err("no paired node has that fingerprint"),
            1 => {
                let gone = l.remove(hits[0]);
                if save_paired(l) { Ok(gone) } else { Err("the paired list couldn't be saved") }
            }
            _ => Err("more than one paired node matches; give more of the fingerprint"),
        }
    })
}

// -----| signed announcements |-----
//
// Appended to a NodeAnnouncement / NodeHello / ClusterSearchRequest /
// ClusterResourceOffer payload (after mesh_size; older nodes ignore it):
//
//   [version u8 = 1] [Ed25519 public 32] [X25519 public 32]
//   [boot id 8] [sequence u64] [signature 64]
//
// The signature covers "VEILOS announce 1", the message type and every
// payload byte before it. The boot id (random each boot) and the sequence
// (counting up within a boot) let a receiver drop a copy it has already
// seen. A copy recorded in an earlier boot of the sender can still be
// replayed to a node that hasn't heard the sender since; it can only repeat
// what that node really said then (see "As built in N5").

pub const ANNOUNCE_TRAILER: usize = 1 + 32 + 32 + 8 + 8 + 64;
const ANNOUNCE_CONTEXT: &[u8] = b"VEILOS announce 1";

static BOOT_ID: Mutex<Option<[u8; 8]>> = Mutex::new(None);
static SEQ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

fn boot_id() -> [u8; 8] {
    let mut g = BOOT_ID.lock();
    *g.get_or_insert_with(|| {
        let mut b = [0u8; 8];
        rng(&mut b);
        b
    })
}

/// Append this node's signed trailer to an announcement payload.
pub fn sign_announcement(msg_type: u32, payload: &mut Vec<u8>) {
    let Ok(id) = identity() else { return };
    payload.push(1);
    payload.extend_from_slice(&id.sign);
    payload.extend_from_slice(&id.dh);
    payload.extend_from_slice(&boot_id());
    payload.extend_from_slice(&SEQ.fetch_add(1, core::sync::atomic::Ordering::Relaxed).to_le_bytes());
    let mut covered = msg_type.to_le_bytes().to_vec();
    covered.extend_from_slice(payload);
    match sign(ANNOUNCE_CONTEXT, &covered) {
        Ok(sig) => payload.extend_from_slice(&sig),
        Err(_) => payload.truncate(payload.len() - (ANNOUNCE_TRAILER - 64)),
    }
}

/// What a trailer says about its sender.
#[derive(Clone, Copy, Debug)]
pub struct Signed {
    pub id: Identity,
    pub boot: [u8; 8],
    pub seq: u64,
    /// The signature checked out.
    pub valid: bool,
}

/// Read the trailer at the end of `payload` (which starts `body_len` bytes
/// in). None: no trailer.
pub fn read_announcement(msg_type: u32, payload: &[u8], body_len: usize) -> Option<Signed> {
    let t = payload.get(body_len..)?;
    if t.len() != ANNOUNCE_TRAILER || t[0] != 1 {
        return None;
    }
    let mut sign = [0u8; 32];
    let mut dh = [0u8; 32];
    let mut boot = [0u8; 8];
    let mut sig = [0u8; 64];
    sign.copy_from_slice(&t[1..33]);
    dh.copy_from_slice(&t[33..65]);
    boot.copy_from_slice(&t[65..73]);
    let seq = u64::from_le_bytes(t[73..81].try_into().ok()?);
    sig.copy_from_slice(&t[81..145]);
    let mut covered = msg_type.to_le_bytes().to_vec();
    covered.extend_from_slice(&payload[..payload.len() - 64]);
    let valid = verify(&sign, ANNOUNCE_CONTEXT, &covered, &sig);
    Some(Signed { id: Identity { sign, dh }, boot, seq, valid })
}
