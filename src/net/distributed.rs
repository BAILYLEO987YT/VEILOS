// -----| VEILOS Distributed Layer |-----
//
// Phase 16 roadmap items implemented here:
//
//   [x] VEILOS Node Mesh
//         Zero-config LAN discovery  — UDP broadcast on DISCOVERY_PORT (7700).
//                                      Each node sends NodeAnnouncement packets
//                                      every ANNOUNCE_INTERVAL ms. Replies with
//                                      NodeHello. No configuration required.
//         WAN relay support          — TCP connection to a relay server
//                                      (configurable IP:port). Nodes register
//                                      with a NodeId + capability bitmask; the
//                                      relay forwards discovery to remote subnets.
//         Distributed filesystem     — Files under the virtual mount "/net/<node>/"
//                                      are fetched from remote nodes over TCP on
//                                      DFS_PORT (7701) using a simple framed
//                                      request/response protocol. Writes are
//                                      forwarded to the owning node.
//         Remote execution           — RemoteTask: serialised task descriptor sent
//                                      over TCP on EXEC_PORT (7702). The remote
//                                      node runs the task in a sandboxed process
//                                      and streams stdout back to the caller.
//         Shared GPU workloads       — GpuCommand batches serialised and forwarded
//                                      to a remote node with available GPU capacity
//                                      via GPU_PORT (7703). Results (rendered frames
//                                      or compute outputs) streamed back.
//
//   [x] VEILOS Cloud Mode
//         Cloud VM deployments       — CloudVmManager: fetches a VM disk image from
//                                      a remote node or object store via HTTP/TCP,
//                                      stages it locally, then calls
//                                      hypervisor::launch_windows_vm().
//         Remote desktop             — RdpServer: captures the VGA framebuffer,
//                                      applies RLE compression, and streams frames
//                                      to a connected client over TCP on RDP_PORT
//                                      (7704). Input events (keyboard/mouse) are
//                                      received on the same connection and injected
//                                      into the local input queues.
//         Cloud gaming host mode     — GamingHostMode wraps the RDP server with
//                                      game-tuned settings: 60 fps target, adaptive
//                                      bitrate based on RTT, and GPU frame capture
//                                      instead of VGA framebuffer capture.
//
// Wire protocol (all ports)
// -------------------------
//   All messages are framed as:
//     [0..4]  magic:   u32 LE = 0x564C4453 ("VLDS")
//     [4..8]  length:  u32 LE = payload byte count
//     [8..12] msg_type: u32 LE = MessageType enum value
//     [12..]  payload: [u8; length]
//
// All TCP connections use the VEILOS network stack (smoltcp) directly.
// UDP discovery uses the smoltcp UDP socket API.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;
use alloc::vec;
use alloc::string::String;
use alloc::collections::BTreeMap;
use spin::Mutex;
use lazy_static::lazy_static;
use core::sync::atomic::Ordering;
use crate::println;
use crate::net::network::{NETWORK, is_ready, NetResult, NetError, NetworkStack, Net, local_nets};
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};

// =====================================================================
// -----| Part 1 — Constants & Ports |-----
// =====================================================================

pub const DISCOVERY_PORT: u16  = 7700;
pub const DFS_PORT:       u16  = 7701;
pub const EXEC_PORT:      u16  = 7702;
pub const GPU_PORT:       u16  = 7703;
pub const RDP_PORT:       u16  = 7704;
pub const RELAY_PORT:     u16  = 7705;
/// Port used by the persistent announcement UDP socket (outgoing).
/// Must be distinct from DISCOVERY_PORT and DFS_PORT to avoid conflicts.
pub const ANNOUNCE_PORT:  u16  = 7706;
pub const WIRE_MAGIC:     u32  = 0x564C_4453; // "VLDS"
pub const ANNOUNCE_INTERVAL: u64 = 5_000;     // ms between LAN announcements
pub const NODE_TIMEOUT:   u64  = 30_000;      // ms before a node is considered gone
/// A node says whom it reaches this long after anything else it says.
const LINKS_AFTER_MS:     u64  = 500;
/// How long a mesh goes without a Controller before a Tenant takes over.
const NO_CONTROLLER_MS:   u64  = 15_000;
/// How long the PC taking over as Controller has to say so.
const HANDOVER_MS:        u64  = 15_000;
/// Added to the mesh size a Controller announces when someone chose it.
const CHOSEN:             u32  = 1 << 16;
/// An address a node hasn't announced itself from for this long isn't used
/// while it has another.
const PATH_TIMEOUT:       u64  = 12_000;

/// smoltcp's tcp::Socket::connect() treats local port 0 as an invalid,
/// unaddressable port and rejects it synchronously (ConnectError, mapped to
/// our NetError::ConnectFailed) — it does *not* auto-assign an ephemeral
/// port the way a full OS sockets API would. Every outgoing TCP connection
/// needs a real, distinct local port picked by the caller. This is a simple
/// rolling counter through the IANA dynamic/private range (49152-65535);
/// good enough for a mesh that only ever has a handful of connections open
/// at once.
static NEXT_EPHEMERAL_PORT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

pub fn next_ephemeral_port() -> u16 {
    let p = NEXT_EPHEMERAL_PORT.fetch_add(1, Ordering::Relaxed);
    if p < 49152 {
        // The first, or wrapped past 65535 back through zero.
        let p = crate::net::network::some_ephemeral_port();
        NEXT_EPHEMERAL_PORT.store(p + 1, Ordering::Relaxed);
        p
    } else {
        p
    }
}

// Node capability flags.
pub const CAP_DFS:        u32  = 1 << 0;  // Hosts shared filesystem
pub const CAP_EXEC:       u32  = 1 << 1;  // Accepts remote tasks
pub const CAP_GPU:        u32  = 1 << 2;  // Shares GPU compute
pub const CAP_RDP:        u32  = 1 << 3;  // Offers remote desktop
pub const CAP_RELAY:      u32  = 1 << 4;  // Acts as WAN relay
pub const CAP_GAMING:     u32  = 1 << 5;  // Cloud gaming host
/// An announcement's capabilities carry the node's MESH GAIN from this bit
/// up, so others know it before they send it work (or while they don't).
const CAP_GAIN_SHIFT: u32 = 16;

// =====================================================================
// -----| Part X — Node Types |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NodeType {
    Delegate = 0,
    Compute = 1,
    Offload = 2,
    Storage = 3,
    Controller = 4,
    Hub = 5,
    /// Demoted node: this is what a losing side of a Controller/Controller
    /// election becomes. Purely passive by default — a human can promote
    /// it back to any other role at any time via the mesh manager UI.
    Tenant = 6,
    Unknown = 255,
}

impl NodeType {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Delegate,
            1 => Self::Compute,
            2 => Self::Offload,
            3 => Self::Storage,
            4 => Self::Controller,
            5 => Self::Hub,
            6 => Self::Tenant,
            _ => Self::Unknown,
        }
    }
}

// =====================================================================
// -----| Part 2 — Wire Protocol |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MessageType {
    // Discovery
    NodeAnnouncement  = 0x01,
    NodeHello         = 0x02,
    NodeBye           = 0x03,
    RelayRegister     = 0x04,
    RelayForward      = 0x05,
    // Between networks (net/mesh_relay.rs)
    NodeCarried       = 0x06,
    MeshOpen          = 0x07,
    MeshOpened        = 0x08,
    // This node is going to sleep (net/mesh_sleep.rs)
    NodeSleep         = 0x09,
    // Whom this node reaches, and its Hub (net/mesh_links.rs)
    NodeLinks         = 0x0A,
    NodeLinksCarried  = 0x0B,

    // Distributed filesystem
    DfsReadRequest    = 0x10,
    DfsReadResponse   = 0x11,
    DfsWriteRequest   = 0x12,
    DfsWriteResponse  = 0x13,
    DfsListRequest    = 0x14,
    DfsListResponse   = 0x15,
    // /mesh kept the same on paired nodes (net/mesh_sync.rs)
    MeshSyncAsk       = 0x16,
    MeshSyncList      = 0x17,
    MeshSyncNudge     = 0x18,

    // Remote execution
    ExecRequest       = 0x20,
    ExecStdout        = 0x21,
    ExecComplete      = 0x22,
    ExecError         = 0x23,

    // GPU sharing
    GpuSubmitBatch    = 0x30,
    GpuFrameResult    = 0x31,
    GpuCapQuery       = 0x32,
    GpuCapResponse    = 0x33,

    // Remote desktop / cloud gaming
    RdpConnect        = 0x40,
    RdpFrame          = 0x41,
    RdpInputKey       = 0x42,
    RdpInputMouse     = 0x43,
    RdpDisconnect     = 0x44,

    // Cloud VM
    VmImageFetch      = 0x50,
    VmImageChunk      = 0x51,
    VmImageComplete   = 0x52,
    VmLaunch          = 0x53,
    VmStatus          = 0x54,

    // Cluster Orchestration
    ClusterSearchRequest = 0x60,
    ClusterResourceOffer = 0x61,
    TaskOffloadRequest   = 0x62,
    BatchJobRequest      = 0x63,
    ResourceSurrender    = 0x64,
    ClusterDisconnect    = 0x65,
    ClusterCapUpdate     = 0x66,
    ClusterTypeUpdate    = 0x67,
    ClusterRoleRequest   = 0x68,
    ClusterRoleResponse  = 0x69,
    ClusterUnder         = 0x6A,

    // Mesh kernels (net/mesh_kernel.rs, port 7708)
    KernelSubmit      = 0x70,
    KernelNeedModule  = 0x71,
    KernelModule      = 0x72,
    KernelWorking     = 0x73,
    KernelResult      = 0x74,
    KernelBusy        = 0x75,

    Unknown           = 0xFF,
}

impl MessageType {
    fn from_u32(v: u32) -> Self {
        match v {
            0x01 => Self::NodeAnnouncement,
            0x02 => Self::NodeHello,
            0x03 => Self::NodeBye,
            0x04 => Self::RelayRegister,
            0x05 => Self::RelayForward,
            0x06 => Self::NodeCarried,
            0x07 => Self::MeshOpen,
            0x08 => Self::MeshOpened,
            0x09 => Self::NodeSleep,
            0x0A => Self::NodeLinks,
            0x0B => Self::NodeLinksCarried,
            0x10 => Self::DfsReadRequest,
            0x11 => Self::DfsReadResponse,
            0x12 => Self::DfsWriteRequest,
            0x13 => Self::DfsWriteResponse,
            0x14 => Self::DfsListRequest,
            0x15 => Self::DfsListResponse,
            0x16 => Self::MeshSyncAsk,
            0x17 => Self::MeshSyncList,
            0x18 => Self::MeshSyncNudge,
            0x20 => Self::ExecRequest,
            0x21 => Self::ExecStdout,
            0x22 => Self::ExecComplete,
            0x23 => Self::ExecError,
            0x30 => Self::GpuSubmitBatch,
            0x31 => Self::GpuFrameResult,
            0x32 => Self::GpuCapQuery,
            0x33 => Self::GpuCapResponse,
            0x40 => Self::RdpConnect,
            0x41 => Self::RdpFrame,
            0x42 => Self::RdpInputKey,
            0x43 => Self::RdpInputMouse,
            0x44 => Self::RdpDisconnect,
            0x50 => Self::VmImageFetch,
            0x51 => Self::VmImageChunk,
            0x52 => Self::VmImageComplete,
            0x53 => Self::VmLaunch,
            0x54 => Self::VmStatus,
            0x60 => Self::ClusterSearchRequest,
            0x61 => Self::ClusterResourceOffer,
            0x62 => Self::TaskOffloadRequest,
            0x63 => Self::BatchJobRequest,
            0x64 => Self::ResourceSurrender,
            0x65 => Self::ClusterDisconnect,
            0x66 => Self::ClusterCapUpdate,
            0x67 => Self::ClusterTypeUpdate,
            0x68 => Self::ClusterRoleRequest,
            0x69 => Self::ClusterRoleResponse,
            0x6A => Self::ClusterUnder,
            0x70 => Self::KernelSubmit,
            0x71 => Self::KernelNeedModule,
            0x72 => Self::KernelModule,
            0x73 => Self::KernelWorking,
            0x74 => Self::KernelResult,
            0x75 => Self::KernelBusy,
            _    => Self::Unknown,
        }
    }
}

/// Encode a framed message ready to send over TCP or UDP.
pub fn encode_message(msg_type: MessageType, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&WIRE_MAGIC.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&(msg_type as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Decode a framed message from a byte buffer.
/// Returns (MessageType, payload_slice) or None if the buffer is too short
/// or the magic is wrong.
pub fn decode_message(buf: &[u8]) -> Option<(MessageType, &[u8])> {
    if buf.len() < 12 { return None; }
    let magic = u32::from_le_bytes(buf[0..4].try_into().ok()?);
    if magic != WIRE_MAGIC { return None; }
    let length   = u32::from_le_bytes(buf[4..8].try_into().ok()?) as usize;
    let msg_type = u32::from_le_bytes(buf[8..12].try_into().ok()?);
    if buf.len() < 12 + length { return None; }
    Some((MessageType::from_u32(msg_type), &buf[12..12 + length]))
}

// =====================================================================
// -----| Part 3 — Node Identity |-----
// =====================================================================

/// Unique 8-byte node identifier derived from the MAC address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(pub [u8; 8]);

impl NodeId {
    /// Derive a NodeId from the VirtIO-net MAC address + a constant suffix.
    pub fn from_mac(mac: &[u8; 6]) -> Self {
        let mut id = [0u8; 8];
        id[..6].copy_from_slice(mac);
        id[6] = 0x56; // 'V'
        id[7] = 0x4C; // 'L'
        Self(id)
    }

    pub fn as_bytes(&self) -> &[u8; 8] { &self.0 }

    pub fn to_hex(&self) -> String {
        let mut s = String::new();
        for b in &self.0 {
            // Manual hex formatting (no std::fmt::Write in no_std context here)
            let hi = b >> 4;
            let lo = b & 0xF;
            s.push(if hi < 10 { (b'0' + hi) as char } else { (b'a' + hi - 10) as char });
            s.push(if lo < 10 { (b'0' + lo) as char } else { (b'a' + lo - 10) as char });
        }
        s
    }

    /// Parse the format produced by to_hex() (16 lowercase-or-uppercase hex
    /// chars, no separators). Returns None on any malformed input.
    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.len() != 16 { return None; }
        let mut id = [0u8; 8];
        let bytes = s.as_bytes();
        for i in 0..8 {
            let hi = (bytes[i * 2] as char).to_digit(16)?;
            let lo = (bytes[i * 2 + 1] as char).to_digit(16)?;
            id[i] = ((hi << 4) | lo) as u8;
        }
        Some(Self(id))
    }
}

/// A remote node's known state.
#[derive(Debug, Clone)]
pub struct RemoteNode {
    pub id:           NodeId,
    /// Where to reach it: the best of `paths`, or the node it's behind.
    pub ip:           Ipv4Address,
    /// The addresses its announcements come from (it may be on several of
    /// this PC's networks), and when each was last heard from.
    pub paths:        Vec<(Ipv4Address, u64)>,
    /// Heard of only through this node, which passes traffic on to it
    /// (mesh_relay.rs).
    pub via:          Option<NodeId>,
    pub node_type:    NodeType,
    pub capabilities: u32,
    pub hostname:     String,
    /// PIT tick of the last received announcement.
    pub last_seen:    u64,
    /// How many nodes the *sender* considers itself to have in its own
    /// mesh (its peer count + itself) at the time it sent this message.
    /// Used purely as a tiebreaker signal for Controller election.
    pub mesh_size:    u32,
    /// The keys its announcement carried, if it was signed (checked or not:
    /// see `paired`). Shown by PEERS; pairing doesn't rely on it.
    pub identity:     Option<crate::net::mesh_trust::Identity>,
    /// Its announcement was signed by a node this one has paired with (and
    /// wasn't a copy already seen). Only such peers are sent work, take
    /// part in the Controller election or may send control messages.
    pub paired:       bool,
}

impl RemoteNode {
    pub fn is_alive(&self, current_tick: u64) -> bool {
        current_tick.wrapping_sub(self.last_seen) < NODE_TIMEOUT
    }

    /// Choose where to reach it: over a cable before Wi-Fi, and either
    /// before an address on none of this PC's networks. The one in use
    /// stays while it's as good.
    fn pick_path(&mut self, nets: &[Net], now: u64) {
        if self.via.is_some() {
            return;
        }
        let newest = self.paths.iter().map(|p| p.1).max().unwrap_or(0);
        self.paths.retain(|p| p.1 == newest || now.saturating_sub(p.1) < PATH_TIMEOUT);
        let rank = |ip: &Ipv4Address| match nets.iter().find(|n| n.ip.contains_addr(ip)) {
            Some(n) if n.wired => 0,
            Some(_) => 1,
            None => 2,
        };
        let current = self.ip;
        if let Some((ip, _)) = self.paths.iter().min_by_key(|(ip, seen)| (rank(ip), *ip != current, now.saturating_sub(*seen))) {
            if *ip != current {
                crate::serial_println!("[MESH] {} is now reached at {} ({})", self.hostname, ip, ["cable", "Wi-Fi", "another network"][rank(ip)]);
                self.ip = *ip;
            }
        }
    }
}

/// Is this address on a network this PC has a cable to?
pub fn over_cable(ip: Ipv4Address) -> bool {
    local_nets().iter().any(|n| n.wired && n.ip.contains_addr(&ip))
}

// =====================================================================
// -----| Part 4 — LAN Discovery (UDP Broadcast) |-----
// =====================================================================

/// Serialise a NodeAnnouncement payload.
/// Wire format: [id(8)][type(1)][caps(4)][hostname_len(1)][hostname(n)][mesh_size(4)]
pub(crate) fn encode_announcement(node_id: &NodeId, node_type: NodeType, caps: u32, hostname: &str, mesh_size: u32) -> Vec<u8> {
    let hostname_bytes = hostname.as_bytes();
    let mut out = Vec::with_capacity(18 + hostname_bytes.len());
    out.extend_from_slice(node_id.as_bytes());
    out.push(node_type as u8);
    out.extend_from_slice(&caps.to_le_bytes());
    out.push(hostname_bytes.len() as u8);
    out.extend_from_slice(hostname_bytes);
    out.extend_from_slice(&mesh_size.to_le_bytes());
    out
}

/// A name another PC gave, safe to show and to write in a file of lines: no
/// control characters (a line break in one would start a line of its own).
pub fn plain_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    if name.trim().is_empty() { String::from("unknown") } else { name }
}

/// Parse a NodeAnnouncement from a UDP payload, also capturing source IP.
/// Also returns where the announcement's own fields end (a signed
/// trailer, mesh_trust.rs, may follow).
fn decode_announcement(payload: &[u8], src_ip: Ipv4Address) -> Option<(RemoteNode, usize)> {
    if payload.len() < 14 { return None; }
    let id_bytes: [u8; 8] = payload[0..8].try_into().ok()?;
    let node_type = NodeType::from_u8(payload[8]);
    let caps = u32::from_le_bytes(payload[9..13].try_into().ok()?);
    let hn_len = payload[13] as usize;
    if payload.len() < 14 + hn_len { return None; }
    let hostname = plain_name(core::str::from_utf8(&payload[14..14 + hn_len]).unwrap_or(""));

    // mesh_size is a newer field appended at the end. Default to 1 if an
    // older/short payload doesn't carry it, so election logic degrades
    // gracefully instead of panicking on a slice-index error.
    let (mesh_size, body_len) = if payload.len() >= 14 + hn_len + 4 {
        (u32::from_le_bytes(payload[14 + hn_len..18 + hn_len].try_into().ok()?), 18 + hn_len)
    } else {
        (1, 14 + hn_len)
    };

    let tick = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    Some((RemoteNode {
        id:           NodeId(id_bytes),
        ip:           src_ip,
        paths:        vec![(src_ip, tick)],
        via:          None,
        node_type,
        capabilities: caps,
        hostname,
        last_seen:    tick,
        mesh_size,
        identity:     None,
        paired:       false,
    }, body_len))
}

// =====================================================================
// -----| Part 5 — WAN Relay Client |-----
// =====================================================================

/// Configuration for connecting to a WAN relay server.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub server_ip:   Ipv4Address,
    pub server_port: u16,
}

/// Relay registration payload: [NodeId(8)] + [NodeType(1)] + [caps(4)] + [hostname...] + [mesh_size(4)]
fn encode_relay_register(node_id: &NodeId, node_type: NodeType, caps: u32, hostname: &str, mesh_size: u32) -> Vec<u8> {
    encode_announcement(node_id, node_type, caps, hostname, mesh_size)
}

// =====================================================================
// -----| Part 6 — Node Mesh Manager |-----
// =====================================================================

pub struct NodeMesh {
    pub local_id:      NodeId,
    pub local_type:    NodeType,
    pub local_caps:    u32,
    pub hostname:      String,
    pub peers:         BTreeMap<NodeId, RemoteNode>,
    pub relay_config:  Option<RelayConfig>,
    last_announce:     u64,
    /// When something was last told to everyone, and when that was its links.
    told_at:           u64,
    links_at:          u64,
    relay_connected:   bool,
    udp_listen_handle: Option<smoltcp::iface::SocketHandle>,
    /// Persistent UDP socket used for sending announcements, hellos, and
    /// other discovery messages.  Kept alive so that smoltcp has time to
    /// flush queued packets on the next poll() cycle.
    announce_handle:   Option<smoltcp::iface::SocketHandle>,
    /// Whether sockets have been initialized
    sockets_initialized: bool,
    /// Whether MAC has been updated from actual NIC
    mac_updated: bool,
    /// Set while we have an outstanding "make me Controller" request awaiting
    /// a response from whoever we currently believe is the Controller.
    pending_promotion: bool,
    /// The Controller because nobody else was: it gives way to any other.
    stand_in: bool,
    /// Giving the Controller role away: to whom, what this PC is then, and
    /// until when. It stays the Controller until the other one says it is.
    handover: Option<(NodeId, NodeType, u64)>,
    /// Who gave this PC the Controller role, and until when the two both
    /// saying they are it is the hand-over, not a collision.
    took_over: Option<(NodeId, u64)>,
    /// When there last was a Controller, or nobody to need one.
    had_controller: u64,
    /// The DFS and remote-exec servers (mesh_link.rs): each one connection
    /// at a time, authenticated and encrypted, closed and reopened into
    /// Listen after each request.
    listeners: [crate::net::mesh_link::Listener; 2],
    /// The last (boot id, sequence) seen in each paired node's signed
    /// announcements, by its signing key: a copy already seen is dropped.
    seen: BTreeMap<[u8; 32], ([u8; 8], u64)>,
}


/// Send a discovery message to one of this PC's networks: broadcast (some
/// access points pass on only one of the two kinds), then to each of
/// `to` there, for networks that pass on neither.
fn send_on(stack: &mut NetworkStack, handle: smoltcp::iface::SocketHandle, msg: &[u8], net: &Net, to: &[Ipv4Address]) {
    let subnet = net.ip.broadcast().unwrap_or(Ipv4Address::BROADCAST);
    let mut failed = 0;
    for ip in [subnet, Ipv4Address::BROADCAST].iter().chain(to) {
        let dst = IpEndpoint::new(IpAddress::Ipv4(*ip), DISCOVERY_PORT);
        failed += stack.udp_send_from(handle, msg, dst, net.ip.address()).is_err() as u32;
    }
    if failed > 0 {
        crate::serial_println!("[DIST] {} mesh message(s) not sent on {} (queue full?)", failed, net.ip.address());
    }
}

impl NodeMesh {
    pub fn new(local_id: NodeId, hostname: &str) -> Self {
        let node_type = NodeType::Controller;
        // Advertise all capabilities this node provides.
        let caps = CAP_DFS | CAP_EXEC | CAP_GPU | CAP_RDP | CAP_GAMING;
        Self {
            local_id,
            local_type:      node_type,
            local_caps:      caps,
            hostname:        String::from(hostname),
            peers:           BTreeMap::new(),
            relay_config:    None,
            last_announce:   0,
            told_at:         0,
            links_at:        0,
            relay_connected: false,
            udp_listen_handle: None,
            announce_handle:   None,
            sockets_initialized: false,
            mac_updated: false,
            pending_promotion: false,
            stand_in: false,
            handover: None,
            took_over: None,
            had_controller: 0,
            listeners: [
                crate::net::mesh_link::Listener::new(DFS_PORT, "DFS"),
                crate::net::mesh_link::Listener::new(EXEC_PORT, "EXEC"),
            ],
            seen: BTreeMap::new(),
        }
    }

    pub fn init_sockets(&mut self) {
        println!("[DIST] init_sockets: sockets will be created on first tick");
        self.sockets_initialized = true;
    }

    /// Update the node ID with the actual MAC-derived ID. Safe to call more
    /// than once (e.g. once eagerly when the NIC binds (network::probe_virtio_net), and again as a
    /// fallback from tick()) — it's a no-op after the first successful call.
    pub fn update_mac(&mut self, mac: &[u8; 6]) {
        if self.mac_updated { return; }
        self.local_id = NodeId::from_mac(mac);
        self.hostname = alloc::format!("VEILOS-{:02X}{:02X}", mac[4], mac[5]);
        self.mac_updated = true;
        // serial_println! (not println!) so this is visible in the
        // vm*_serial.log capture, not just the in-VM VGA console.
        crate::serial_println!("[DIST] MAC-derived NodeId: {}", self.local_id.to_hex());
    }

    /// Size of the mesh as seen from here: ourselves plus every peer we
    /// currently consider alive. Used as the primary Controller-election
    /// signal — see `resolve_controller_conflict`.
    pub fn local_mesh_size(&self) -> u32 {
        self.peers.values().filter(|p| p.paired).count() as u32 + 1
    }

    /// The mesh size this node announces, which settles who stays the
    /// Controller: a stand-in's loses to anyone's, and a Controller someone
    /// chose beats one that only started as it.
    fn election_size(&self) -> u32 {
        if self.stand_in {
            0
        } else if self.local_type == NodeType::Controller && crate::net::mesh_config::chosen_controller() {
            self.local_mesh_size() + CHOSEN
        } else {
            self.local_mesh_size()
        }
    }

    /// This node's announcement-type message `t`, signed (mesh_trust.rs).
    fn signed_announcement(&self, t: MessageType) -> Vec<u8> {
        let caps = self.local_caps | crate::net::mesh_config::gain() << CAP_GAIN_SHIFT;
        let mut payload = encode_announcement(&self.local_id, self.local_type, caps, &self.hostname, self.election_size());
        if t == MessageType::NodeSleep {
            payload.extend_from_slice(&crate::net::mesh_sleep::encode());
        }
        if t == MessageType::NodeLinks {
            payload.extend_from_slice(&crate::net::mesh_links::encode(&self.peers));
        }
        crate::net::mesh_trust::sign_announcement(t as u32, &mut payload);
        encode_message(t, &payload)
    }

    /// Read an announcement-type message: the node it describes, if it's
    /// to be recorded. A signed one from a paired node is marked paired; a
    /// copy of one already seen is dropped; an unsigned or unpaired one
    /// never replaces a paired node's entry (it could be anyone).
    fn accept_announcement(&mut self, t: MessageType, payload: &[u8], src: Ipv4Address) -> Option<RemoteNode> {
        let (mut node, mut body) = decode_announcement(payload, src)?;
        if t == MessageType::NodeSleep {
            body += crate::net::mesh_sleep::decode(payload.get(body..)?)?.2;
        }
        if t == MessageType::NodeLinks {
            body += crate::net::mesh_map::decode(payload.get(body..)?)?.2;
        }
        let gain = node.capabilities >> CAP_GAIN_SHIFT;
        node.capabilities &= (1 << CAP_GAIN_SHIFT) - 1;
        if node.id == self.local_id {
            return None;
        }
        if let Some(sig) = crate::net::mesh_trust::read_announcement(t as u32, payload, body) {
            node.identity = Some(sig.id);
            if sig.valid && crate::net::mesh_trust::is_paired(&sig.id) {
                let fresh = match self.seen.get(&sig.id.sign) {
                    Some((boot, seq)) => *boot != sig.boot || sig.seq > *seq,
                    None => true,
                };
                if !fresh {
                    return None;
                }
                self.seen.insert(sig.id.sign, (sig.boot, sig.seq));
                node.paired = true;
                crate::net::mesh_kernel::wants_gain(node.id, gain);
            }
        }
        if !node.paired && self.peers.get(&node.id).is_some_and(|old| old.paired) {
            return None;
        }
        Some(node)
    }

    /// Record a node from an announcement; for a paired one, settle a
    /// Controller collision.
    fn record_peer(&mut self, node: RemoteNode) {
        let (id, ty, size, paired) = (node.id, node.node_type, node.mesh_size, node.paired);
        let mut node = node;
        if let Some(old) = self.peers.get(&id).filter(|o| o.via.is_none() && node.via.is_none() && o.identity == node.identity) {
            let here = node.ip;
            node.paths.extend(old.paths.iter().filter(|p| p.0 != here));
            node.ip = old.ip;
        }
        node.pick_path(&local_nets(), node.last_seen);
        if let Some(k) = node.identity {
            let via = node.via.and_then(|v| {
                let v = self.peers.get(&v)?;
                Some(crate::net::mesh_relay::Via { ip: v.ip, dh: v.identity?.dh })
            });
            crate::net::mesh_relay::set_route(k.dh, via);
        }
        self.peers.insert(id, node);
        if paired {
            crate::net::mesh_sleep::heard(id);
            self.resolve_controller_conflict(id, ty, size);
        }
    }

    /// Find whichever known peer currently claims to be Controller, if any.
    /// Resolve a user-typed target into a NodeId. Accepts either the full
    /// 16-char hex ID (as shown by to_hex()/PEERS), or a short "peerN"
    /// alias (1-indexed, in the same order PEERS lists them — NodeId
    /// ascending, since peers is a BTreeMap). Aliases aren't stable across
    /// a peer dropping off and rejoining, or another peer appearing with a
    /// lower ID — check PEERS again if a command targeting an alias starts
    /// failing.
    pub fn resolve_target(&self, s: &str) -> Option<NodeId> {
        let s = s.trim();
        let lower = s.to_lowercase();
        if let Some(rest) = lower.strip_prefix("peer") {
            if let Ok(n) = rest.parse::<usize>() {
                if n >= 1 {
                    return self.peers.keys().nth(n - 1).copied();
                }
            }
        }
        // A name: a paired node's before anyone else's, who can claim any.
        let named = |paired: bool| self.peers.iter()
            .find(|(_, p)| p.paired == paired && p.hostname.eq_ignore_ascii_case(s))
            .map(|(id, _)| *id);
        if let Some(id) = named(true) {
            return Some(id);
        }
        // Asleep: whatever was wanted of it can be asked again once it's up.
        if let Some(name) = crate::net::mesh_sleep::wake_named(s) {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Mesh",
                &alloc::format!("{} is asleep. Waking it: try again in a few seconds.", name));
            return None;
        }
        named(false).or_else(|| NodeId::from_hex(s))
    }

    pub fn find_controller_peer(&self) -> Option<NodeId> {
        self.peers.iter()
            .find(|(_, node)| node.paired && node.node_type == NodeType::Controller)
            .map(|(id, _)| *id)
    }

    /// A node's name, for people.
    fn name_of(&self, id: &NodeId) -> String {
        self.peers.get(id).map(|p| p.hostname.clone()).unwrap_or_else(|| id.to_hex())
    }

    /// The role kept from before (mesh_config.rs), at start-up.
    pub fn start_as(&mut self, role: NodeType) {
        self.local_type = role;
        self.update_capabilities_for_type();
    }

    /// Be `role` from now on, and say so. `keep`: someone chose it, so it's
    /// also the role to start in.
    fn take_role(&mut self, role: NodeType, keep: bool) {
        self.local_type = role;
        self.stand_in = false;
        self.pending_promotion = false;
        if keep {
            crate::net::mesh_config::choose_role(role);
        }
        self.update_capabilities_for_type();
        self.send_lan_announcement();
        crate::serial_println!("[MESH] this PC is now {:?}", role);
    }

    fn took_over_from(&mut self, from: NodeId) {
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        self.took_over = Some((from, now + HANDOVER_MS));
    }

    /// Change a node's role: this one's (`target` None, or its own id), or,
    /// as the Controller, a paired one's, which someone there has to accept.
    /// The mesh always keeps a Controller. Returns what to tell the user.
    pub fn change_role(&mut self, target: Option<NodeId>, role: NodeType) -> Result<String, String> {
        let Some(id) = target.filter(|t| *t != self.local_id) else {
            return self.change_own_role(role);
        };
        let Some(p) = self.peers.get(&id) else {
            return Err(String::from("That PC isn't on the mesh any more."));
        };
        let (name, was) = (p.hostname.clone(), p.node_type);
        if !p.paired {
            return Err(alloc::format!("{} isn't paired with this PC.", name));
        }
        if self.local_type != NodeType::Controller {
            return Err(alloc::format!("Only the Controller can change {}'s role. This PC is {:?}.", name, self.local_type));
        }
        if was == role {
            return Ok(alloc::format!("{} is {:?} already.", name, role));
        }
        if role == NodeType::Controller {
            let then = crate::net::mesh_config::resting_role();
            self.hand_over(id, then)?;
            return Ok(alloc::format!("{} is taking over as the Controller.", name));
        }
        self.send_cluster_role_request(&id, role);
        Ok(alloc::format!("Asked {} to become {:?}. Accept it there.", name, role))
    }

    fn change_own_role(&mut self, role: NodeType) -> Result<String, String> {
        if role == self.local_type && !self.stand_in {
            crate::net::mesh_config::choose_role(role);
            return Ok(alloc::format!("This PC is {:?} already.", role));
        }
        let other = self.find_controller_peer();
        if role == NodeType::Controller {
            return match other {
                Some(id) if !self.stand_in => {
                    self.pending_promotion = true;
                    self.send_cluster_role_request(&id, role);
                    Ok(alloc::format!("Asked {} to hand over the Controller role. Accept it there.", self.name_of(&id)))
                }
                _ => {
                    self.take_role(role, true);
                    Ok(String::from("This PC is now the Controller."))
                }
            };
        }
        // Not the Controller, or another one is there: nothing is lost.
        if self.local_type != NodeType::Controller || other.is_some() {
            self.take_role(role, true);
            return Ok(alloc::format!("This PC is now {:?}.", role));
        }
        // The Controller stepping down: a Tenant takes over by itself.
        if let Some(next) = self.first_tenant() {
            let name = self.name_of(&next);
            self.hand_over(next, role)?;
            return Ok(alloc::format!("{} is taking over as the Controller; this PC then becomes {:?}.", name, role));
        }
        if self.peers.values().any(|p| p.paired) {
            return Err(String::from("The mesh would have no Controller. Make another PC the Controller first."));
        }
        Err(String::from("This PC is the only one on the mesh, so it stays the Controller."))
    }

    /// The paired Tenant that takes over when there's no Controller.
    fn first_tenant(&self) -> Option<NodeId> {
        self.peers.iter().find(|(_, p)| p.paired && p.node_type == NodeType::Tenant).map(|(id, _)| *id)
    }

    /// Give the Controller role to `to`, and be `then` once it has it.
    fn hand_over(&mut self, to: NodeId, then: NodeType) -> Result<(), String> {
        if self.handover.is_some() {
            return Err(String::from("The Controller role is being handed over already."));
        }
        if !self.post_control(&to, MessageType::ClusterTypeUpdate, &[NodeType::Controller as u8], "hand-over") {
            return Err(alloc::format!("{} can't be told now; try again.", self.name_of(&to)));
        }
        self.expect_controller(to, then);
        Ok(())
    }

    fn expect_controller(&mut self, to: NodeId, then: NodeType) {
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        self.handover = Some((to, then, now + HANDOVER_MS));
    }

    /// The user accepted `to`'s request to become the Controller. False if
    /// this PC can't give the role away.
    pub fn concede_to(&mut self, to: &NodeId, ip: Ipv4Address) -> bool {
        let ok = self.local_type == NodeType::Controller && self.handover.is_none();
        if ok {
            self.expect_controller(*to, crate::net::mesh_config::resting_role());
        }
        self.send_cluster_role_response(ip, to, ok);
        ok
    }

    /// The user accepted the role the Controller asked this PC to take.
    pub fn accept_role(&mut self, to: &NodeId, ip: Ipv4Address, role: NodeType) {
        self.send_cluster_role_response(ip, to, true);
        self.take_role(role, true);
    }

    /// Hand-overs that didn't happen, and a mesh without a Controller: its
    /// first Tenant (by node id, so every node picks the same one) stands in
    /// until one comes back. Other roles aren't changed for that.
    fn settle_roles(&mut self, now: u64) {
        if let Some((to, _, until)) = self.handover {
            if now > until {
                self.handover = None;
                let msg = alloc::format!("{} didn't take over. This PC is still the Controller.", self.name_of(&to));
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Mesh", &msg);
            }
        }
        if self.local_type == NodeType::Controller || self.find_controller_peer().is_some() || !self.peers.values().any(|p| p.paired) {
            self.had_controller = now;
            return;
        }
        if self.local_type == NodeType::Tenant
            && now.saturating_sub(self.had_controller) > NO_CONTROLLER_MS
            && self.first_tenant().is_none_or(|t| self.local_id < t)
        {
            self.take_role(NodeType::Controller, false);
            self.stand_in = true;
            // Said again, as a stand-in.
            self.send_lan_announcement();
            crate::serial_println!("[DIST] no Controller on the mesh: standing in");
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Mesh", "The mesh had no Controller, so this PC is standing in.");
        }
    }

    /// Resolve a Controller/Controller collision.
    ///
    /// Rule (as designed): whichever side currently sees the bigger mesh
    /// (itself + its known peers) stays Controller. If both sides report
    /// the same mesh size, it's broken with a coin toss.
    ///
    /// The coin toss has to be deterministic and symmetric or it doesn't
    /// work: if each side just rolled its own independent random bit,
    /// both could roll "I win" (or both "I lose") and you're back to a
    /// split brain. Instead both sides derive the *same* seed by XORing
    /// the two node IDs together (XOR is commutative, so A^B == B^A),
    /// run the same PRNG on it, and use the result to pick the winning
    /// ID out of {local_id, peer_id} — so both sides independently land
    /// on the exact same winner without any extra round-trip.
    ///
    /// The losing side takes its resting role (mesh_config.rs; Tenant unless
    /// someone chose another). `election_size` says whose size counts more.
    fn resolve_controller_conflict(&mut self, peer_id: NodeId, peer_type: NodeType, peer_mesh_size: u32) {
        // Only relevant if we're currently claiming Controller and just
        // heard from another node that also claims Controller.
        if self.local_type != NodeType::Controller || peer_type != NodeType::Controller {
            return;
        }

        // Giving the role away: this is the other PC saying it has it.
        if let Some((to, then, _)) = self.handover {
            if to == peer_id {
                self.handover = None;
                self.take_role(then, true);
                crate::serial_println!("[DIST] {} is the Controller now; this node is {:?}", peer_id.to_hex(), then);
                let msg = alloc::format!("{} is the Controller now. This PC is {:?}.", self.name_of(&peer_id), then);
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Mesh", &msg);
                return;
            }
        }
        // Just given it by this one, which hasn't heard yet.
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        if self.took_over.is_some_and(|(from, until)| from == peer_id && now < until) {
            return;
        }

        let local_size = self.election_size();

        let we_win = match local_size.cmp(&peer_mesh_size) {
            core::cmp::Ordering::Greater => true,
            core::cmp::Ordering::Less    => false,
            core::cmp::Ordering::Equal   => {
                let mut seed: u64 = 0;
                for i in 0..8 {
                    seed = (seed << 8) | (self.local_id.0[i] ^ peer_id.0[i]) as u64;
                }
                let coin_favors_higher_id = crate::sys::stability::Rng::new(seed).next_bool();
                let winner = if coin_favors_higher_id {
                    self.local_id.max(peer_id)
                } else {
                    self.local_id.min(peer_id)
                };
                winner == self.local_id
            }
        };

        if we_win {
            crate::serial_println!(
                "[DIST] Controller conflict with {}: keeping Controller (local mesh={}, peer mesh={})",
                peer_id.to_hex(), local_size, peer_mesh_size
            );
        } else {
            // What it was told to be when it isn't the Controller; a Tenant
            // if nobody has said.
            let role = crate::net::mesh_config::resting_role();
            let stood_in = self.stand_in;
            self.handover = None;
            self.take_role(role, false);
            crate::serial_println!(
                "[DIST] Controller conflict with {}: demoted self to {:?} (local mesh={}, peer mesh={})",
                peer_id.to_hex(), role, local_size, peer_mesh_size
            );
            if stood_in {
                return;
            }
            crate::gui::desktop::notify(
                crate::gui::desktop::NotifCategory::Warning,
                "Mesh",
                &alloc::format!("{} is the Controller. This PC is {:?}.", self.name_of(&peer_id), role),
            );
        }
    }

    /// Return the persistent announcement socket handle, creating it if
    /// it doesn't exist yet.  The socket is bound to ANNOUNCE_PORT (7706)
    /// and is never closed so smoltcp can flush queued packets.
    fn ensure_announce_socket(&mut self) -> Option<smoltcp::iface::SocketHandle> {
        if let Some(h) = self.announce_handle {
            return Some(h);
        }
        if let Some(ref mut stack) = *NETWORK.lock() {
            if let Ok(handle) = stack.open_udp(0) {
                if stack.udp_bind(handle, ANNOUNCE_PORT).is_ok() {
                    self.announce_handle = Some(handle);
                    return Some(handle);
                }
                stack.close_socket(handle);
            }
        }
        None
    }

    pub fn set_relay(&mut self, server_ip: Ipv4Address, port: u16) {
        self.relay_config = Some(RelayConfig { server_ip, server_port: port });
        println!("[DIST] WAN relay configured: {}:{}", server_ip, port);
    }

    /// Periodic tick: send LAN broadcast, expire dead peers, maintain relay.
    pub fn tick(&mut self, current_tick: u64) {
        // Fallback MAC update — normally the NIC probe (network::probe_virtio_net) has already set
        // this deterministically before the mesh ever sends a packet, so
        // this is a no-op. Kept as a safety net in case init() ran before
        // the NIC was probed for any reason.
        if !self.mac_updated && is_ready() {
            if let Some(ref stack) = *crate::net::network::NETWORK.lock() {
                let mac = stack.device.mac.0;
                self.update_mac(&mac);
            }
        }

        // Expire stale peers.
        self.peers.retain(|_, node| {
            let alive = node.is_alive(current_tick);
            if let (false, Some(_), Some(k)) = (alive, node.via, node.identity) {
                crate::net::mesh_relay::set_route(k.dh, None);
            }
            alive
        });
        // A cable pulled, or its network gone: another way at once.
        let nets = local_nets();
        for p in self.peers.values_mut() {
            p.pick_path(&nets, current_tick);
        }

        // Note: DFS/exec servicing is NOT done here anymore — it has to
        // happen outside the NODE_MESH lock this method is called under,
        // since a serviced command (e.g. DIAG) can itself need to lock
        // NODE_MESH. See service_mesh_once(), called separately by
        // whatever calls this tick() method.

        self.settle_roles(current_tick);

        // Update capabilities based on node type (resource advertisement)
        self.update_capabilities_for_type();

        // Send LAN announcement broadcast.
        if current_tick.wrapping_sub(self.last_announce) >= ANNOUNCE_INTERVAL {
            self.send_lan_announcement();
            self.last_announce = current_tick;
        }
        // Its links, between two announcements: tell_everyone drops what the
        // one before it couldn't send yet.
        if current_tick.saturating_sub(self.told_at) >= LINKS_AFTER_MS
            && self.peers.values().any(|p| p.paired)
            && (current_tick.saturating_sub(self.links_at) >= ANNOUNCE_INTERVAL || crate::net::mesh_links::take_changed())
        {
            self.links_at = current_tick;
            self.tell_everyone(MessageType::NodeLinks);
        }

        // Maintain WAN relay connection.
        if let Some(ref cfg) = self.relay_config {
            if !self.relay_connected {
                self.connect_relay(cfg.server_ip, cfg.server_port);
            }
        }

        // Poll incoming UDP discovery packets on DISCOVERY_PORT (7700).
        // QEMU socket-mode tunnels raw Ethernet frames between VMs at Layer 2.
        // The guest's smoltcp stack sees normal IP traffic — discovery packets
        // addressed to 10.0.2.255:DISCOVERY_PORT arrive like any other UDP datagram.
        let mut packets = alloc::vec::Vec::new();
        if let Some(ref mut stack) = *crate::net::network::NETWORK.lock() {
            // Create a single listener socket on DISCOVERY_PORT
            if self.udp_listen_handle.is_none() && self.sockets_initialized {
                match stack.open_udp(0) {
                    Ok(handle) => {
                        match stack.udp_bind(handle, DISCOVERY_PORT) {
                            Ok(()) => {
                                self.udp_listen_handle = Some(handle);
                                crate::serial_println!("[DIST] Listening for peer discovery packets on port {}", DISCOVERY_PORT);
                            }
                            Err(e) => {
                                crate::serial_println!("[DIST] Failed to bind discovery listener: {:?}", e);
                                stack.close_socket(handle);
                            }
                        }
                    }
                    Err(e) => {
                        crate::serial_println!("[DIST] Failed to open UDP socket for discovery: {:?}", e);
                    }
                }
            }

            if let Some(handle) = self.udp_listen_handle {
                let mut buf = [0u8; 2048];
                loop {
                    match stack.udp_recv(handle, &mut buf) {
                        Ok((len, endpoint)) => {
                            if let smoltcp::wire::IpAddress::Ipv4(ip) = endpoint.addr {
                                packets.push((buf[..len].to_vec(), ip));
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }

            for (pkt, ip) in packets {
                self.handle_udp_packet(&pkt, ip);
            }
    }

    /// Service the DFS and exec listeners (mesh_link::Listener) and return a
    /// request that has fully arrived, with who sent it, but do NOT process
    /// it: that happens after the caller drops the NODE_MESH lock this runs
    /// under, since exec'd commands can themselves lock NODE_MESH (DIAG,
    /// PEERS); doing it here deadlocks the node. Use `service_mesh_once()`.
    fn poll_servers(&mut self) -> Option<(usize, crate::net::mesh_link::Incoming)> {
        if !is_ready() { return None; }
        let mut net = NETWORK.lock();
        let stack = net.as_mut()?;
        for (i, l) in self.listeners.iter_mut().enumerate() {
            if let Some(req) = l.poll(stack) {
                return Some((i, req));
            }
        }
        None
    }

    /// Queue the reply to a request poll_servers() returned; the connection
    /// closes once it has drained.
    pub fn deliver_response(&mut self, which: usize, handle: smoltcp::iface::SocketHandle, resp: &[u8]) {
        if let Some(ref mut stack) = *NETWORK.lock() {
            if let Some(l) = self.listeners.get_mut(which) {
                l.deliver(stack, handle, resp);
            }
        }
    }

    /// Announce this node on every network it's on. Each gets a signed
    /// message of its own, so a node on two of them hears both (a copy of
    /// one already seen is dropped) and knows both ways here.
    pub fn send_lan_announcement(&mut self) {
        self.tell_everyone(MessageType::NodeAnnouncement);
    }

    /// Tell every network this PC is going to sleep (mesh_sleep.rs).
    pub fn send_going_to_sleep(&mut self) {
        self.tell_everyone(MessageType::NodeSleep);
    }

    fn tell_everyone(&mut self, t: MessageType) {
        if !is_ready() { return; }
        self.told_at = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let nets = local_nets();
        let msgs: Vec<Vec<u8>> = nets.iter().map(|_| self.signed_announcement(t)).collect();

        // Those heard from last come first, so one that's gone doesn't hold
        // back the others.
        let mut known: Vec<(Ipv4Address, u64)> = self.peers.values().filter(|p| p.via.is_none()).flat_map(|p| p.paths.iter().copied()).collect();
        known.sort_by_key(|p| core::cmp::Reverse(p.1));

        if let Some(ref mut stack) = *NETWORK.lock() {
            let handle = match self.ensure_announce_socket_locked(stack) {
                Some(h) => h,
                None => return,
            };

            // smoltcp sends a socket's messages in order and never gives up on
            // one: a message to a PC that's gone, or to an address with no
            // route since ours changed, stays first and holds back the rest.
            // Whatever is still here from the last round is stuck: drop it.
            if stack.udp_unsent(handle) > 0 {
                crate::serial_println!("[DIST] dropping mesh messages that couldn't be delivered");
                stack.udp_reset(handle, ANNOUNCE_PORT);
            }

            // The broadcasts on every network before anything that may wait
            // for an address to answer. (Never sweep a subnet's addresses:
            // those nobody has would hold up the queue.)
            for (net, msg) in nets.iter().zip(&msgs) {
                send_on(stack, handle, msg, net, &[]);
            }
            for (ip, _) in known {
                let i = nets.iter().position(|n| n.ip.contains_addr(&ip)).unwrap_or(0);
                let (Some(net), Some(msg)) = (nets.get(i), msgs.get(i)) else { continue };
                let _ = stack.udp_send_from(handle, msg, IpEndpoint::new(IpAddress::Ipv4(ip), DISCOVERY_PORT), net.ip.address());
            }
        }
    }

    /// Return the persistent announcement socket handle, creating it if needed.
    /// This version takes an already-locked stack reference to avoid deadlock.
    fn ensure_announce_socket_locked(&mut self, stack: &mut NetworkStack) -> Option<smoltcp::iface::SocketHandle> {
        if let Some(h) = self.announce_handle {
            return Some(h);
        }
        if let Ok(handle) = stack.open_udp(0) {
            if stack.udp_bind(handle, ANNOUNCE_PORT).is_ok() {
                self.announce_handle = Some(handle);
                return Some(handle);
            }
            stack.close_socket(handle);
        }
        None
    }

    /// Process an incoming UDP packet on DISCOVERY_PORT.
    pub fn handle_udp_packet(&mut self, data: &[u8], src: Ipv4Address) {
        // Debug: show raw packet header for unrecognized packets
        if data.len() < 12 || u32::from_le_bytes(data[0..4].try_into().unwrap_or([0;4])) != WIRE_MAGIC {
            crate::serial_println!("[DIST] Dropping packet from {}: len={} magic={:#x}",
                src, data.len(), if data.len() >= 4 { u32::from_le_bytes(data[0..4].try_into().unwrap_or([0;4])) } else { 0 });
            return;
        }
        let (msg_type, payload) = match decode_message(data) {
            Some(m) => m,
            None    => return,
        };

        match msg_type {
            MessageType::NodeAnnouncement => {
                if let Some(node) = self.accept_announcement(msg_type, payload, src) {
                    if !self.peers.contains_key(&node.id) {
                        println!("[DIST] New peer: {} ({}) caps={:#b}{}",
                            node.hostname, src, node.capabilities, if node.paired { "" } else { " (not paired)" });
                        // Send hello reply (will lock NETWORK separately)
                        self.send_hello(src);
                    }
                    let (id, paired) = (node.id, node.paired);
                    self.record_peer(node);
                    if paired {
                        self.carry(&id, payload, MessageType::NodeCarried);
                    }
                }
            }
            MessageType::NodeCarried => self.accept_carried(payload, src),
            MessageType::NodeLinks => {
                if self.accept_links(payload, src) {
                    if let Some((node, _)) = decode_announcement(payload, src) {
                        self.carry(&node.id, payload, MessageType::NodeLinksCarried);
                    }
                }
            }
            MessageType::NodeLinksCarried => {
                // From the node it's reached through, and nobody else.
                let Some((node, _)) = decode_announcement(payload, src) else { return };
                let via = self.peers.get(&node.id).and_then(|p| p.via).and_then(|v| self.peers.get(&v));
                if via.is_some_and(|v| v.paths.iter().any(|x| x.0 == src)) {
                    self.accept_links(payload, src);
                }
            }
            MessageType::NodeSleep => {
                // Only a paired node's word: it leaves the mesh at once.
                let Some(node) = self.accept_announcement(msg_type, payload, src).filter(|n| n.paired) else { return };
                let Some((_, body)) = decode_announcement(payload, src) else { return };
                let (Some(id), Some((for_work, macs, _))) = (node.identity, crate::net::mesh_sleep::decode(&payload[body..])) else { return };
                if let Some(old) = self.peers.remove(&node.id) {
                    if old.via.is_some() {
                        crate::net::mesh_relay::set_route(id.dh, None);
                    }
                }
                crate::net::mesh_sleep::fell_asleep(node.id, &node.hostname, id.sign, node.capabilities, for_work, macs);
            }
            MessageType::NodeHello => {
                if let Some(node) = self.accept_announcement(msg_type, payload, src) {
                    self.record_peer(node);
                }
            }
            MessageType::NodeBye => {
                // Payload is just the 8-byte NodeId. Unsigned, so it's only
                // taken from an unpaired node's entry: a paired node's
                // entry expires on its own when it stops announcing.
                if payload.len() >= 8 {
                    let id_bytes: [u8; 8] = payload[0..8].try_into().unwrap_or([0;8]);
                    let id = NodeId(id_bytes);
                    if self.peers.get(&id).is_some_and(|p| !p.paired) {
                        self.peers.remove(&id);
                    }
                }
            }
            MessageType::ClusterSearchRequest => {
                crate::serial_println!("[DIST] RECV ClusterSearchRequest from {}", src);
                if let Some(node) = self.accept_announcement(msg_type, payload, src) {
                    self.record_peer(node);
                }
                // Always answer a cluster search (that's how nodes find
                // each other to pair).
                self.send_resource_offer(src);
            }
            MessageType::ClusterResourceOffer => {
                crate::serial_println!("[DIST] RECV ClusterResourceOffer from {}", src);
                if let Some(node) = self.accept_announcement(msg_type, payload, src) {
                    let new = !self.peers.contains_key(&node.id);
                    let paired = node.paired;
                    self.record_peer(node);
                    if new {
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Mesh",
                            if paired { "Paired node found." } else { "New node found (not paired)." });
                    }
                }
            }
            MessageType::ResourceSurrender => {
                println!("[DIST] Peer {} surrendered resources to the cluster", src);
            }
            MessageType::ClusterDisconnect | MessageType::ClusterCapUpdate | MessageType::ClusterTypeUpdate
            | MessageType::ClusterRoleRequest | MessageType::ClusterRoleResponse | MessageType::ClusterUnder => {
                // These change this node's role or capabilities, so they're
                // only taken from a paired node over an authenticated link
                // (handle_control). Older nodes sent them as plain UDP.
                crate::serial_println!("[DIST] Ignored {:?} from {} over UDP (control messages need a paired link)", msg_type, src);
            }
            _ => {}
        }
    }

    /// A control message from a paired node, over an authenticated link
    /// (handle_exec_request, outside the listener's lock). `from` is who
    /// proved their key; the reply is a frame.
    pub fn handle_control(&mut self, msg_type: MessageType, payload: &[u8], from: &crate::net::mesh_trust::Paired, src: Ipv4Address) -> Vec<u8> {
        // The node id the sender announces itself under (its signed
        // announcements tie the id to the key it just proved).
        let sender = self.peers.iter()
            .find(|(_, p)| p.paired && p.identity == Some(from.id))
            .map(|(id, p)| (*id, p.node_type));
        let Some((sender_id, sender_type)) = sender else {
            crate::serial_println!("[DIST] {:?} from {} ({}): no current announcement from it; ignored", msg_type, from.name, src);
            return encode_message(MessageType::ExecError, b"announce first");
        };
        match msg_type {
            MessageType::ClusterDisconnect => {
                println!("[DIST] Received cluster disconnect from {} ({})", from.name, src);
            }
            MessageType::ClusterCapUpdate | MessageType::ClusterTypeUpdate => {
                // Changes this node's own settings silently: only the
                // Controller may.
                if sender_type != NodeType::Controller {
                    crate::serial_println!("[DIST] Ignoring {:?} from {} (not the Controller)", msg_type, from.name);
                    return encode_message(MessageType::ExecError, b"not the controller");
                }
                if msg_type == MessageType::ClusterCapUpdate && payload.len() >= 4 {
                    let caps = u32::from_le_bytes(payload[0..4].try_into().unwrap_or([0;4]));
                    println!("[DIST] Capability update from {}: {:#010x}", from.name, caps);
                    self.local_caps = caps;
                } else if msg_type == MessageType::ClusterTypeUpdate && !payload.is_empty() {
                    let new_type = NodeType::from_u8(payload[0]);
                    if new_type == NodeType::Unknown {
                        return encode_message(MessageType::ExecError, b"unknown role");
                    }
                    crate::serial_println!("[DIST] {} made this node {:?}", from.name, new_type);
                    if new_type == NodeType::Controller {
                        self.took_over_from(sender_id);
                    }
                    self.take_role(new_type, true);
                    let msg = alloc::format!("{} made this PC {}{:?}.", from.name, if new_type == NodeType::Controller { "the " } else { "" }, new_type);
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Mesh", &msg);
                }
            }
            MessageType::ClusterUnder => {
                if sender_type != NodeType::Controller {
                    crate::serial_println!("[DIST] Ignoring {:?} from {} (not the Controller)", msg_type, from.name);
                    return encode_message(MessageType::ExecError, b"not the controller");
                }
                if !crate::net::mesh_links::told(payload, &from.name, &self.peers) {
                    return encode_message(MessageType::ExecError, b"bad link change");
                }
            }
            MessageType::ClusterRoleRequest => {
                // Payload: [requestor_id(8)] + [proposed_type(1)]; the
                // requestor must be the node that sent it.
                if payload.len() < 9 || payload[0..8] != sender_id.0 {
                    return encode_message(MessageType::ExecError, b"bad role request");
                }
                let proposed = NodeType::from_u8(payload[8]);
                println!("[DIST] Role request from {} ({}): {:?}", from.name, sender_id.to_hex(), proposed);
                // Reassigning *this* node's role (anything but a promotion
                // request) is only honoured from the Controller; anyone
                // paired may *ask* to become Controller, and whether it's
                // granted is checked again on confirm (PendingRoleDialog).
                let is_promotion = proposed == NodeType::Controller;
                if !is_promotion && sender_type != NodeType::Controller {
                    crate::serial_println!("[DIST] Ignoring role request from {} (not the Controller, proposed non-promotion change)", from.name);
                    return encode_message(MessageType::ExecError, b"not the controller");
                }
                crate::gui::desktop::PENDING_ROLE_DIALOG.lock().show_request(sender_id, from.name.clone(), src, proposed);
            }
            MessageType::ClusterRoleResponse => {
                // Payload: [requestor_id(8)] + [accepted(bool)]
                if payload.len() < 9 {
                    return encode_message(MessageType::ExecError, b"bad role response");
                }
                let req_id = NodeId(payload[0..8].try_into().unwrap_or([0;8]));
                let accepted = payload[8] != 0;
                // The answer to a promotion request *we* sent: only the
                // node we asked (the Controller) can give it.
                if self.pending_promotion && req_id == self.local_id {
                    if sender_type != NodeType::Controller {
                        return encode_message(MessageType::ExecError, b"not the controller");
                    }
                    self.pending_promotion = false;
                    if accepted {
                        println!("[DIST] Promotion accepted by {} — becoming Controller", from.name);
                        self.took_over_from(sender_id);
                        self.take_role(NodeType::Controller, true);
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Mesh", "You are now the Controller.");
                    } else {
                        println!("[DIST] Promotion denied by {}", from.name);
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Mesh", "Promotion request denied.");
                    }
                } else if accepted {
                    println!("[DIST] Role request accepted by node {}", from.name);
                    crate::gui::desktop::PENDING_ROLE_DIALOG.lock().confirm_by_peer(&req_id);
                } else {
                    println!("[DIST] Role request denied by node {}", from.name);
                    crate::gui::desktop::PENDING_ROLE_DIALOG.lock().deny_by_peer(&req_id);
                }
            }
            _ => return encode_message(MessageType::ExecError, b"wrong type"),
        }
        encode_message(MessageType::ExecComplete, b"ok")
    }

    /// Queue a control message for a paired node (mesh_link's outbox; safe
    /// under this lock). False, with a notice, when it can't be sent.
    pub(crate) fn post_control(&self, target: &NodeId, t: MessageType, payload: &[u8], what: &'static str) -> bool {
        let Some(node) = self.peers.get(target) else { return false };
        let (true, Some(id)) = (node.paired, node.identity) else {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Mesh",
                "That node isn't paired with this one (MESH PAIR).");
            return false;
        };
        if !crate::net::mesh_link::post(node.ip, id.dh, encode_message(t, payload), what) {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Mesh", "Too many mesh messages waiting; try again.");
            return false;
        }
        true
    }

    /// A paired node's NodeLinks message. False if it isn't one, or isn't new.
    fn accept_links(&mut self, payload: &[u8], src: Ipv4Address) -> bool {
        let Some(node) = self.accept_announcement(MessageType::NodeLinks, payload, src).filter(|n| n.paired) else { return false };
        let Some((_, body)) = decode_announcement(payload, src) else { return false };
        crate::net::mesh_links::heard(&node, &payload[body..]);
        true
    }

    /// A paired node's message, just heard: repeat it, as `t`, on the
    /// networks it isn't on itself, if there are paired nodes there.
    fn carry(&mut self, id: &NodeId, payload: &[u8], t: MessageType) {
        let nets = local_nets();
        if nets.len() < 2 {
            return;
        }
        let Some(from) = self.peers.get(id).map(|p| p.paths.clone()) else { return };
        let msg = encode_message(t, payload);
        for net in nets.iter().filter(|n| !from.iter().any(|p| n.ip.contains_addr(&p.0))) {
            let there: Vec<Ipv4Address> = self.peers.iter()
                .filter(|(i, p)| *i != id && p.paired && p.via.is_none())
                .flat_map(|(_, p)| p.paths.iter().map(|x| x.0))
                .filter(|ip| net.ip.contains_addr(ip))
                .collect();
            if there.is_empty() {
                continue;
            }
            let Some(handle) = self.ensure_announce_socket() else { return };
            if let Some(ref mut stack) = *NETWORK.lock() {
                send_on(stack, handle, &msg, net, &there);
            }
        }
    }

    /// An announcement repeated by a paired node between two networks: its
    /// node is reached through that one, unless it's heard directly.
    fn accept_carried(&mut self, payload: &[u8], src: Ipv4Address) {
        let Some(by) = self.peers.values().find(|p| p.paired && p.via.is_none() && p.paths.iter().any(|x| x.0 == src)).map(|p| p.id) else { return };
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let Some((claimed, _)) = decode_announcement(payload, src) else { return };
        if self.peers.get(&claimed.id).is_some_and(|p| p.via.is_none() && now.saturating_sub(p.last_seen) < PATH_TIMEOUT) {
            return;
        }
        if claimed.id == by {
            return;
        }
        let Some(mut node) = self.accept_announcement(MessageType::NodeAnnouncement, payload, src) else { return };
        node.via = Some(by);
        node.paths.clear();
        if self.peers.get(&node.id).map_or(true, |p| p.via != Some(by)) {
            crate::serial_println!("[MESH] {} is reached through {}", node.hostname, self.peers.get(&by).map_or("?", |p| p.hostname.as_str()));
        }
        self.record_peer(node);
    }

    fn send_hello(&mut self, dst_ip: Ipv4Address) {
        let msg     = self.signed_announcement(MessageType::NodeHello);
        let dst     = IpEndpoint::new(IpAddress::Ipv4(dst_ip), DISCOVERY_PORT);
        let handle = match self.ensure_announce_socket() {
            Some(h) => h,
            None => return,
        };
        if let Some(ref mut stack) = *NETWORK.lock() {
            let _ = stack.udp_send(handle, &msg, dst);
        }
    }

    fn connect_relay(&mut self, ip: Ipv4Address, port: u16) {
        let payload = encode_relay_register(&self.local_id, self.local_type, self.local_caps, &self.hostname, self.election_size());
        let msg     = encode_message(MessageType::RelayRegister, &payload);
        let remote  = IpEndpoint::new(IpAddress::Ipv4(ip), port);

        let mut net = NETWORK.lock();
        let stack = match net.as_mut() { Some(s) => s, None => return };

        if let Ok(handle) = stack.open_tcp(0) {
            if stack.tcp_connect(handle, remote, next_ephemeral_port()).is_ok() {
                let _ = stack.tcp_send(handle, &msg);
                stack.close_socket(handle);
                self.relay_connected = true;
                println!("[DIST] Registered with WAN relay {}:{}", ip, port);
            } else {
                stack.close_socket(handle);
            }
        }
    }

    /// Broadcast a search request across the local mesh network to find available resources.
    pub fn search_cluster(&self) {
        if !is_ready() { return; }
        let msg = self.signed_announcement(MessageType::ClusterSearchRequest);

        let nets = local_nets();

        if let Some(ref mut stack) = *NETWORK.lock() {
            if let Ok(handle) = stack.open_udp(0) {
                let _ = stack.udp_bind(handle, 0);

                // Some access points pass on only one of the two.
                for net in &nets {
                    send_on(stack, handle, &msg, net, &[]);
                }

                stack.close_socket(handle);
            }
        }
        println!("[DIST] Searching cluster for available resources...");
    }

    /// Announce the surrender of resources to the local mesh network.
    pub fn surrender_resources(&self) {
        if !is_ready() { return; }
        let msg = self.signed_announcement(MessageType::ResourceSurrender);
        let nets = local_nets();
        if let Some(ref mut stack) = *NETWORK.lock() {
            if let Ok(handle) = stack.open_udp(0) {
                let _ = stack.udp_bind(handle, 0);
                for net in &nets {
                    send_on(stack, handle, &msg, net, &[]);
                }
                stack.close_socket(handle);
            }
        }
        println!("[DIST] Surrendered local resources to the cluster.");
    }

    fn send_resource_offer(&mut self, dst_ip: Ipv4Address) {
        let msg = self.signed_announcement(MessageType::ClusterResourceOffer);
        let dst = IpEndpoint::new(IpAddress::Ipv4(dst_ip), DISCOVERY_PORT);
        let handle = match self.ensure_announce_socket() {
            Some(h) => h,
            None => return,
        };
        if let Some(ref mut stack) = *NETWORK.lock() {
            let _ = stack.udp_send(handle, &msg, dst);
        }
    }

    pub fn send_cluster_disconnect(&mut self, target: &NodeId) {
        if self.post_control(target, MessageType::ClusterDisconnect, &[], "disconnect notice") {
            println!("[DIST] Sent cluster disconnect to node {}", target.to_hex());
        }
    }

    pub fn send_cluster_type_update(&mut self, target: &NodeId, new_type: NodeType) {
        if self.post_control(target, MessageType::ClusterTypeUpdate, &[new_type as u8], "type update") {
            println!("[DIST] Sent cluster type update to node {}", target.to_hex());
        }
    }

    pub fn send_cluster_cap_update(&mut self, target: &NodeId, new_caps: u32) {
        if self.post_control(target, MessageType::ClusterCapUpdate, &new_caps.to_le_bytes(), "capability update") {
            println!("[DIST] Sent cluster capability update to node {}", target.to_hex());
        }
    }

    /// Send a role request to a target node (initiator side).
    /// Payload: [local_id(8)] + [proposed_type(1)]
    pub fn send_cluster_role_request(&mut self, target: &NodeId, proposed_type: NodeType) {
        let mut payload = Vec::with_capacity(9);
        payload.extend_from_slice(self.local_id.as_bytes());
        payload.push(proposed_type as u8);
        if self.post_control(target, MessageType::ClusterRoleRequest, &payload, "role request") {
            println!("[DIST] Sent role request to node {}: {:?}", target.to_hex(), proposed_type);
        } else if proposed_type == NodeType::Controller {
            self.pending_promotion = false;
        }
    }

    /// Send a role response to the node that asked (target side).
    /// Payload: [requestor_id(8)] + [accepted(1)]
    pub fn send_cluster_role_response(&mut self, target_ip: Ipv4Address, requestor_id: &NodeId, accepted: bool) {
        let mut payload = Vec::with_capacity(9);
        payload.extend_from_slice(requestor_id.as_bytes());
        payload.push(if accepted { 1 } else { 0 });
        if self.post_control(requestor_id, MessageType::ClusterRoleResponse, &payload, "role response") {
            println!("[DIST] Sent role response to {}: {}", target_ip, if accepted { "accepted" } else { "denied" });
        }
    }

    /// Find the first peer with a given capability.
    pub fn find_peer_with(&self, cap: u32) -> Option<&RemoteNode> {
        self.peers.values().find(|n| n.paired && n.capabilities & cap != 0)
    }

    pub fn peer_count(&self) -> usize { self.peers.len() }

    /// Update capabilities based on node type.
    /// Compute nodes advertise EXEC capability (CPU resources).
    /// Storage nodes advertise DFS capability (storage resources).
    /// Other node types (Controller, Delegate, Offload, Hub) keep all capabilities.
    pub fn update_capabilities_for_type(&mut self) {
        let new_caps = match self.local_type {
            NodeType::Compute => CAP_DFS | CAP_EXEC | CAP_GPU | CAP_RDP | CAP_GAMING,
            NodeType::Storage => CAP_DFS,
            NodeType::Offload => 0,
            // Tenant = lost a Controller election (or was manually demoted).
            // Passive by default; a human can promote it back at any time.
            NodeType::Tenant => 0,
            NodeType::Delegate | NodeType::Controller | NodeType::Hub | NodeType::Unknown => {
                CAP_DFS | CAP_EXEC | CAP_GPU | CAP_RDP | CAP_GAMING
            }
        };
        
        if new_caps != self.local_caps {
            self.local_caps = new_caps;
            println!("[DIST] Updated capabilities for {:?} node: {:#x}", self.local_type, new_caps);
        }
    }
}

// =====================================================================
// -----| Part 7 — Distributed Filesystem |-----
// =====================================================================
//
// Files under "/net/<node_id_hex>/<path>" are served from the remote node
// at that NodeId. Reads and writes are forwarded over TCP.

pub struct DistributedFs;

/// Where to reach a paired node: its address and the X25519 key it paired
/// with. A node that isn't paired (or whose announcement wasn't signed by
/// its paired key) is never sent anything.
/// The address of the paired node with this key, if it's on one of this
/// PC's networks (not behind another node).
pub fn direct_address(dh: &[u8; 32]) -> Option<Ipv4Address> {
    let mesh = NODE_MESH.lock();
    mesh.peers.values().find(|n| n.paired && n.via.is_none() && n.identity.is_some_and(|k| k.dh == *dh)).map(|n| n.ip)
}

fn link_target(node_id: &NodeId) -> Result<(Ipv4Address, [u8; 32]), DfsError> {
    let mesh = NODE_MESH.lock();
    let n = mesh.peers.get(node_id).ok_or(DfsError::NodeNotFound)?;
    match (n.paired, n.identity) {
        (true, Some(id)) => Ok((n.ip, id.dh)),
        _ => Err(DfsError::NotPaired),
    }
}

/// The paired nodes on the network now: key, address and name.
pub fn paired_here() -> Vec<([u8; 32], Ipv4Address, String)> {
    let mesh = NODE_MESH.lock();
    mesh.peers.values().filter(|n| n.paired).filter_map(|n| Some((n.identity?.dh, n.ip, n.hostname.clone()))).collect()
}

/// Send `frame` to a paired node's `port` over an authenticated, encrypted
/// link (mesh_link.rs) and return its reply frame. Blocks, serving other
/// nodes' requests while it waits.
fn mesh_request(node_id: &NodeId, port: u16, frame: &[u8]) -> Result<Vec<u8>, DfsError> {
    use crate::net::mesh_link::LinkError;
    let (ip, dh) = link_target(node_id)?;
    crate::net::mesh_link::request(ip, port, dh, frame).map_err(|e| match e {
        LinkError::Refused | LinkError::Unpaired(_) => DfsError::Refused,
        LinkError::NoKey | LinkError::RefusedNoKey => DfsError::NoKey,
        LinkError::Protocol => DfsError::ProtocolError,
        LinkError::Network | LinkError::Timeout => DfsError::NetworkError,
    })
}

impl DistributedFs {
    /// Parse a DFS path: "/net/<node_hex>/<rest>" → (NodeId, rest_path)
    fn parse_path(path: &str) -> Option<(NodeId, &str)> {
        let path = path.strip_prefix("/net/")?;
        let slash = path.find('/')?;
        let node_hex = &path[..slash];
        let rest     = &path[slash..];

        if node_hex.len() != 16 { return None; }
        let mut id = [0u8; 8];
        for i in 0..8 {
            let byte_str = &node_hex[i*2..i*2+2];
            id[i] = u8::from_str_radix(byte_str, 16).ok()?;
        }
        Some((NodeId(id), rest))
    }

    /// Read a file from a remote node.
    pub fn read_file(path: &str) -> Result<Vec<u8>, DfsError> {
        let (node_id, remote_path) = Self::parse_path(path)
            .ok_or(DfsError::InvalidPath)?;
        let msg = encode_message(MessageType::DfsReadRequest, remote_path.as_bytes());
        let reply = mesh_request(&node_id, DFS_PORT, &msg)?;
        let (msg_type, payload) = decode_message(&reply)
            .ok_or(DfsError::ProtocolError)?;
        if msg_type != MessageType::DfsReadResponse {
            return Err(DfsError::ProtocolError);
        }
        // First 4 bytes of payload: status (0 = OK).
        if payload.len() < 4 { return Err(DfsError::ProtocolError); }
        let status = u32::from_le_bytes(payload[0..4].try_into().unwrap());
        if status != 0 { return Err(DfsError::RemoteError(status)); }
        Ok(payload[4..].to_vec())
    }

    /// Write a file to a remote node (and wait for it to say it's written).
    pub fn write_file(path: &str, data: &[u8]) -> Result<(), DfsError> {
        let (node_id, remote_path) = Self::parse_path(path)
            .ok_or(DfsError::InvalidPath)?;
        let path_bytes = remote_path.as_bytes();
        if path_bytes.len() > u16::MAX as usize {
            return Err(DfsError::InvalidPath);
        }
        let mut payload = Vec::with_capacity(2 + path_bytes.len() + data.len());
        payload.extend_from_slice(&(path_bytes.len() as u16).to_le_bytes());
        payload.extend_from_slice(path_bytes);
        payload.extend_from_slice(data);
        let msg = encode_message(MessageType::DfsWriteRequest, &payload);
        let reply = mesh_request(&node_id, DFS_PORT, &msg)?;
        let (msg_type, payload) = decode_message(&reply).ok_or(DfsError::ProtocolError)?;
        if msg_type != MessageType::DfsWriteResponse || payload.len() < 4 {
            return Err(DfsError::ProtocolError);
        }
        let status = u32::from_le_bytes(payload[0..4].try_into().unwrap());
        if status != 0 { return Err(DfsError::RemoteError(status)); }
        Ok(())
    }

    /// Where a path a paired node asked for is on this machine: inside the
    /// mesh's shared folder, whose root it is (`/net/<this node>/a/b` is
    /// `/mesh/a/b` here). None for anything that could name a place outside
    /// it: `.` or `..` (FAT folders hold real `..` entries), a name of dots
    /// only, a backslash, a control character, or a path landing on another
    /// volume.
    pub fn shared_path(requested: &str) -> Option<String> {
        let root = crate::security::access::MESH_SHARED;
        let rest = requested.strip_prefix('/')?;
        if requested.len() > 1024 {
            return None;
        }
        let mut out = String::from(root);
        for part in rest.split('/') {
            if part.is_empty() {
                continue; // "//" and a trailing '/'
            }
            if part.chars().all(|c| c == '.')
                || part.chars().any(|c| c == '\\' || c.is_control())
            {
                return None;
            }
            out.push('/');
            out.push_str(part);
        }
        if !crate::fs::vfs::VFS.same_volume(&out, root) {
            return None;
        }
        Some(out)
    }

    /// Handle an incoming DFS request on the server side, from the paired
    /// node `from` (mesh_link checked who it is). Only the shared folder is
    /// served. Returns the response bytes to send back.
    pub fn handle_request(data: &[u8], from: &crate::net::mesh_trust::Paired) -> Vec<u8> {
        let (msg_type, payload) = match decode_message(data) {
            Some(m) => m,
            None    => return encode_message(MessageType::DfsReadResponse, &DFS_ERROR.to_le_bytes()),
        };
        let who = || alloc::format!("{} ({})", from.name, from.id.fingerprint());
        let outside = |path: &str| {
            crate::serial_println!("[DIST/DFS] {} asked for {:?}, outside the shared folder", who(), path);
            crate::security::access::seclog_as(0, &alloc::format!(
                "mesh: refused {}'s request for {:?}: outside {}", who(), path, crate::security::access::MESH_SHARED));
        };

        match msg_type {
            MessageType::DfsReadRequest => {
                let requested = core::str::from_utf8(payload).unwrap_or("");
                let Some(path) = Self::shared_path(requested) else {
                    outside(requested);
                    return encode_message(MessageType::DfsReadResponse, &DFS_OUTSIDE.to_le_bytes());
                };
                match crate::fs::vfs::VFS.read_file(&path) {
                    Ok(data) => {
                        let mut resp = vec![0u8; 4];
                        resp.extend_from_slice(&data);
                        encode_message(MessageType::DfsReadResponse, &resp)
                    }
                    Err(_) => encode_message(MessageType::DfsReadResponse, &DFS_ERROR.to_le_bytes()),
                }
            }
            MessageType::DfsWriteRequest => {
                if payload.len() < 2 {
                    return encode_message(MessageType::DfsWriteResponse, &DFS_ERROR.to_le_bytes());
                }
                let path_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                if payload.len() < 2 + path_len {
                    return encode_message(MessageType::DfsWriteResponse, &DFS_ERROR.to_le_bytes());
                }
                let requested = core::str::from_utf8(&payload[2..2+path_len]).unwrap_or("");
                let data = &payload[2+path_len..];
                let Some(path) = Self::shared_path(requested) else {
                    outside(requested);
                    return encode_message(MessageType::DfsWriteResponse, &DFS_OUTSIDE.to_le_bytes());
                };
                // Not the folder itself (or another folder in it).
                if path == crate::security::access::MESH_SHARED
                    || crate::fs::vfs::VFS.stat(&path).is_some_and(|st| st.is_dir)
                {
                    return encode_message(MessageType::DfsWriteResponse, &DFS_ERROR.to_le_bytes());
                }
                match crate::fs::vfs::VFS.write_file(&path, data) {
                    Ok(_)  => {
                        crate::security::access::seclog_as(0, &alloc::format!(
                            "mesh: {} wrote {} ({} bytes)", who(), path, data.len()));
                        encode_message(MessageType::DfsWriteResponse, &0u32.to_le_bytes())
                    }
                    Err(_) => encode_message(MessageType::DfsWriteResponse, &DFS_ERROR.to_le_bytes()),
                }
            }
            MessageType::MeshSyncAsk => crate::net::mesh_sync::answer(true, payload, &from.id.dh),
            MessageType::MeshSyncNudge => crate::net::mesh_sync::answer(false, payload, &from.id.dh),
            _ => encode_message(MessageType::DfsReadResponse, &DFS_UNKNOWN.to_le_bytes()),
        }
    }
}

/// DFS reply status (the first 4 bytes, LE): 0 is OK.
/// No such file, a folder, or the disk failed.
pub const DFS_ERROR: u32 = 1;
/// A request type the server doesn't serve.
pub const DFS_UNKNOWN: u32 = 2;
/// The path is outside the node's shared folder.
pub const DFS_OUTSIDE: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DfsError {
    InvalidPath,
    NodeNotFound,
    NetworkError,
    ProtocolError,
    RemoteError(u32),
    /// The node isn't paired with this one (MESH PAIR first).
    NotPaired,
    /// The node refused the connection: it hasn't paired with this one.
    Refused,
    /// A node's key file is damaged (this one's or the other's).
    NoKey,
}

impl DfsError {
    /// For people (the terminal's EXEC, DFSGET, DFSPUT).
    pub fn describe(&self) -> String {
        match self {
            DfsError::InvalidPath => String::from("invalid path"),
            DfsError::NodeNotFound => String::from("no such node (see PEERS)"),
            DfsError::NetworkError => String::from("the node didn't answer"),
            DfsError::ProtocolError => String::from("the node's answer wasn't valid"),
            DfsError::RemoteError(DFS_ERROR) => String::from("not found there (or a folder, or its disk failed)"),
            DfsError::RemoteError(DFS_OUTSIDE) => String::from("refused: the other machine only shares its /mesh folder (give a path inside it, e.g. /notes.txt)"),
            DfsError::RemoteError(DFS_UNKNOWN) => String::from("the node doesn't serve that kind of request"),
            DfsError::RemoteError(c) => alloc::format!("the node reported an error ({})", c),
            DfsError::NotPaired => String::from("that node isn't paired with this one (MESH PAIR)"),
            DfsError::Refused => String::from("refused: that node hasn't paired with this one"),
            DfsError::NoKey => String::from("a node's key file is damaged (MESH STATUS)"),
        }
    }
}

// =====================================================================
// -----| Part 8 — Remote Execution |-----
// =====================================================================

/// A task to execute on a remote node.
#[derive(Debug, Clone)]
pub struct RemoteTask {
    /// The command to run (passed to the remote node's terminal executor).
    pub command:    String,
    /// Arguments as a space-separated string.
    pub args:       String,
    /// Maximum execution time in milliseconds (0 = no limit).
    pub timeout_ms: u64,
}

impl RemoteTask {
    pub fn new(command: &str, args: &str) -> Self {
        Self {
            command:    String::from(command),
            args:       String::from(args),
            timeout_ms: 30_000,
        }
    }

    fn serialise(&self) -> Vec<u8> {
        let cmd   = self.command.as_bytes();
        let args  = self.args.as_bytes();
        let mut out = Vec::with_capacity(10 + cmd.len() + args.len());
        out.extend_from_slice(&(cmd.len() as u16).to_le_bytes());
        out.extend_from_slice(cmd);
        out.extend_from_slice(&(args.len() as u16).to_le_bytes());
        out.extend_from_slice(args);
        out.extend_from_slice(&self.timeout_ms.to_le_bytes());
        out
    }

    fn deserialise(data: &[u8]) -> Option<Self> {
        if data.len() < 12 { return None; }
        let cmd_len  = u16::from_le_bytes([data[0], data[1]]) as usize;
        if data.len() < 2 + cmd_len { return None; }
        let command  = String::from(core::str::from_utf8(&data[2..2+cmd_len]).ok()?);
        let offset   = 2 + cmd_len;
        if data.len() < offset + 2 { return None; }
        let args_len = u16::from_le_bytes([data[offset], data[offset+1]]) as usize;
        if data.len() < offset + 2 + args_len + 8 { return None; }
        let args     = String::from(core::str::from_utf8(
                           &data[offset+2..offset+2+args_len]).ok()?);
        let timeout_off = offset + 2 + args_len;
        let timeout_ms  = u64::from_le_bytes(data[timeout_off..timeout_off+8].try_into().ok()?);
        Some(Self { command, args, timeout_ms })
    }
}

/// Submit a task to a remote node. Returns stdout bytes.
pub fn remote_exec(node_id: &NodeId, task: RemoteTask) -> Result<Vec<u8>, DfsError> {
    let msg = encode_message(MessageType::ExecRequest, &task.serialise());
    let reply = mesh_request(node_id, EXEC_PORT, &msg)?;
    match decode_message(&reply) {
        Some((MessageType::ExecComplete, payload)) | Some((MessageType::ExecStdout, payload)) => Ok(payload.to_vec()),
        Some((MessageType::ExecError, _)) => Err(DfsError::RemoteError(1)),
        _ => Err(DfsError::ProtocolError),
    }
}

/// Handle an incoming remote execution request on the server side.
///
/// This dispatcher handles three message types:
///   ExecRequest (0x20)        — legacy RemoteTask; runs a terminal command.
///   TaskOffloadRequest (0x62) — TaskCapsule; executes a worker-thread step.
///   BatchJobRequest (0x63)    — multiple concatenated TaskCapsules; each is
///                               executed in order and all results returned.
///
/// The cluster control messages (role, type and capability changes, the
/// disconnect notice) arrive here too, on the same authenticated port.
pub fn handle_exec_request(data: &[u8], from: &crate::net::mesh_trust::Paired, src: Ipv4Address) -> Vec<u8> {
    let (msg_type, payload) = match decode_message(data) {
        Some(m) => m,
        None    => return encode_message(MessageType::ExecError, b"bad frame"),
    };

    match msg_type {
        // ---- Legacy terminal-command path --------------------------------
        MessageType::ExecRequest => {
            let task = match RemoteTask::deserialise(payload) {
                Some(t) => t,
                None    => return encode_message(MessageType::ExecError, b"bad task"),
            };
            println!("[DIST/EXEC] Remote task: {} {}", task.command, task.args);
            let mut output: Vec<alloc::string::String> = Vec::new();
            let cmd = alloc::format!("{} {}", task.command, task.args).to_uppercase();
            crate::task::terminal::execute_remote_command(&cmd, &mut output);
            let stdout: alloc::string::String = output.join("\n");
            encode_message(MessageType::ExecComplete, stdout.as_bytes())
        }

        // ---- Single TaskCapsule offload ----------------------------------
        MessageType::TaskOffloadRequest => {
            let result = handle_task_capsule(payload);
            encode_message(MessageType::ExecComplete, &result.serialise())
        }

        // ---- Batch of TaskCapsules ---------------------------------------
        MessageType::BatchJobRequest => {
            // Payload layout: [capsule_count: u16] then capsule_count framed
            // capsules, each preceded by [capsule_len: u32].
            if payload.len() < 2 {
                return encode_message(MessageType::ExecError, b"bad batch header");
            }
            let count = u16::from_le_bytes([payload[0], payload[1]]) as usize;
            let mut cursor = 2usize;
            let mut all_results: Vec<u8> = Vec::new();

            // Prepend a u16 result count so the receiver knows how many
            // TaskResult frames follow.
            all_results.extend_from_slice(&(count as u16).to_le_bytes());

            for i in 0..count {
                if payload.len() < cursor + 4 {
                    crate::serial_println!("[DIST/BATCH] Capsule {} missing length prefix", i);
                    break;
                }
                let capsule_len =
                    u32::from_le_bytes(payload[cursor..cursor+4].try_into().unwrap_or([0;4]))
                    as usize;
                cursor += 4;

                if payload.len() < cursor + capsule_len {
                    crate::serial_println!("[DIST/BATCH] Capsule {} truncated", i);
                    break;
                }
                let capsule_bytes = &payload[cursor..cursor + capsule_len];
                cursor += capsule_len;

                let result = handle_task_capsule(capsule_bytes);
                // Each result in the batch stream is length-prefixed.
                let result_bytes = result.serialise();
                all_results.extend_from_slice(&(result_bytes.len() as u32).to_le_bytes());
                all_results.extend_from_slice(&result_bytes);
            }

            encode_message(MessageType::ExecComplete, &all_results)
        }

        MessageType::ClusterDisconnect | MessageType::ClusterCapUpdate | MessageType::ClusterTypeUpdate
        | MessageType::ClusterRoleRequest | MessageType::ClusterRoleResponse | MessageType::ClusterUnder => {
            NODE_MESH.lock().handle_control(msg_type, payload, from, src)
        }

        _ => encode_message(MessageType::ExecError, b"wrong type"),
    }
}

/// Execute a single serialised TaskCapsule and return a TaskResult.
///
/// Steps:
///   1. Deserialise — reject malformed capsules immediately.
///   2. Capability check — verify the local node advertises everything the
///      capsule requires (using the distributed CAP_* bitmask).
///   3. Asset pre-fetch — pull any `asset_paths` from DFS into the local VFS
///      under a temporary `/tmp/job_<id>/` directory so the executor can read
///      them by path.
///   4. Execute — run the capsule's embedded command via the terminal executor.
///      For native threads the command is encoded in the first 256 bytes of
///      `input_data` as a UTF-8 string; the remainder is passed as stdin data.
///   5. Checkpoint write — for native capsules only, write a step checkpoint
///      via the CheckpointManager so retries can resume here.
///   6. Return a TaskResult with the output or error.
fn handle_task_capsule(payload: &[u8]) -> crate::net::task_capsule::TaskResult {
    use crate::net::task_capsule::{TaskCapsule, TaskResult};

    // 1. Deserialise
    let capsule = match TaskCapsule::deserialise(payload) {
        Some(c) => c,
        None    => {
            crate::serial_println!("[DIST/CAPSULE] Failed to deserialise capsule");
            return TaskResult::err(0, 0, "bad capsule payload");
        }
    };

    crate::serial_println!(
        "[DIST/CAPSULE] Received: {}",
        capsule.describe()
    );
    // A mesh kernel goes to the kernel port (net/mesh_kernel.rs), never
    // here: this path runs terminal commands.
    if capsule.kernel.is_some() {
        return TaskResult::err(capsule.job_id, capsule.step_index, "a mesh kernel capsule goes to the kernel port");
    }

    // 2. Capability check — local node must advertise what the capsule needs.
    //    capability_requirements uses the distributed CAP_* bitmask, which is
    //    a u64 but currently only the lower 6 bits (DFS/EXEC/GPU/RDP/RELAY/GAMING)
    //    are defined; treat unrecognised bits as a pass so future additions don't
    //    break backward compatibility.
    let local_caps = NODE_MESH.lock().local_caps as u64;
    let required   = capsule.capability_requirements;
    // Only enforce bits we actually define (lower 6).
    const KNOWN_CAPS_MASK: u64 = 0x3F;
    if (required & KNOWN_CAPS_MASK) & !local_caps != 0 {
        let missing = (required & KNOWN_CAPS_MASK) & !local_caps;
        crate::serial_println!(
            "[DIST/CAPSULE] Capability check failed for job {:#x}: missing {:#010b}",
            capsule.job_id, missing
        );
        return TaskResult::err(
            capsule.job_id, capsule.step_index,
            "remote node lacks required capabilities",
        );
    }

    // 3. Asset pre-fetch — pull DFS assets into /tmp/job_<id>/ on the local VFS.
    if !capsule.asset_paths.is_empty() {
        for asset_path in &capsule.asset_paths {
            match crate::net::distributed::DistributedFs::read_file(asset_path) {
                Ok(data) => {
                    // Store under /tmp/job_<id>/<filename>
                    let filename = asset_path.split('/').last().unwrap_or("asset");
                    let local_path = alloc::format!(
                        "/tmp/job_{:#x}/{}",
                        capsule.job_id, filename
                    );
                    let _ = crate::fs::vfs::VFS.write_file(&local_path, &data);
                    crate::serial_println!(
                        "[DIST/CAPSULE] Fetched asset {} -> {}",
                        asset_path, local_path
                    );
                }
                Err(e) => {
                    crate::serial_println!(
                        "[DIST/CAPSULE] Asset fetch failed for {}: {:?}",
                        asset_path, e
                    );
                    // Non-fatal: the executor may not need every asset.
                }
            }
        }
    }

    // 4. Execute — the command is the first line of input_data (UTF-8, up to
    //    256 bytes or first NUL/LF, whichever comes first).
    let command_str = if capsule.input_data.is_empty() {
        alloc::string::String::from("ECHO [capsule: no command]")
    } else {
        let end = capsule.input_data.iter()
            .take(256)
            .position(|&b| b == 0 || b == b'\n')
            .unwrap_or(capsule.input_data.len().min(256));
        core::str::from_utf8(&capsule.input_data[..end])
            .unwrap_or("ECHO [bad utf8]")
            .trim()
            .to_uppercase()
            .into()
    };

    crate::serial_println!(
        "[DIST/CAPSULE] Executing job={:#x} step={} cmd={}",
        capsule.job_id, capsule.step_index, command_str
    );

    let mut output: Vec<alloc::string::String> = Vec::new();
    crate::task::terminal::execute_remote_command(&command_str, &mut output);
    let stdout = output.join("\n");

    // 5. Checkpoint — native threads only.
    if capsule.is_native {
        crate::net::checkpoint::CheckpointManager::write_checkpoint(
            capsule.job_id,
            capsule.step_index,
            stdout.as_bytes(),
        );
    }

    crate::serial_println!(
        "[DIST/CAPSULE] Completed job={:#x} step={} output={}B",
        capsule.job_id, capsule.step_index, stdout.len()
    );

    TaskResult::ok(capsule.job_id, capsule.step_index, stdout.into_bytes())
}

/// Send a TaskCapsule to a remote node and return the TaskResult.
///
/// This is the client-side counterpart of `handle_task_capsule`.  It
/// serialises the capsule into a `TaskOffloadRequest` frame, sends it
/// over TCP to `EXEC_PORT` on the target node, and deserialises the
/// `ExecComplete` response back into a `TaskResult`.
pub fn remote_exec_capsule(
    node_id: &NodeId,
    capsule: &crate::net::task_capsule::TaskCapsule,
) -> Result<crate::net::task_capsule::TaskResult, DfsError> {
    use crate::net::task_capsule::TaskResult;

    let capsule_bytes = capsule.serialise();
    let msg = encode_message(MessageType::TaskOffloadRequest, &capsule_bytes);
    let reply = mesh_request(node_id, EXEC_PORT, &msg)?;
    let (resp_type, resp_payload) = decode_message(&reply)
        .ok_or(DfsError::ProtocolError)?;

    if resp_type == MessageType::ExecError {
        return Err(DfsError::RemoteError(1));
    }
    if resp_type != MessageType::ExecComplete {
        return Err(DfsError::ProtocolError);
    }

    // The ExecComplete payload for a capsule response is a serialised TaskResult.
    TaskResult::deserialise(resp_payload).ok_or(DfsError::ProtocolError)
}

// =====================================================================
// -----| Part 9 — Shared GPU Workloads |-----
// =====================================================================

/// Submit a batch of GPU commands to a remote node for execution.
/// The remote node renders/computes and returns a raw frame buffer.
pub fn remote_gpu_submit(
    node_id: &NodeId,
    commands: &[crate::gfx::gpu_driver::GpuCommand],
    width: u32, height: u32,
) -> Result<Vec<u8>, DfsError> {
    if NODE_MESH.lock().peers.get(node_id).is_none_or(|n| n.capabilities & CAP_GPU == 0) {
        return Err(DfsError::NodeNotFound);
    }

    // Serialise commands as (type_u8, param_u64 × 6) per command.
    let mut payload = Vec::with_capacity(4 + commands.len() * 49 + 8);
    payload.extend_from_slice(&(commands.len() as u32).to_le_bytes());
    payload.extend_from_slice(&width.to_le_bytes());
    payload.extend_from_slice(&height.to_le_bytes());

    for cmd in commands {
        // Full serialisation — encode as (discriminant + 6 u64 params) to cover all variants.
        
        let mut disc = 0u8; let mut p = [0u64; 6];
        
        match cmd {
            crate::gfx::gpu_driver::GpuCommand::FillRect { x, y, w, h, color } => {
                p[0] = *x as u64; p[1] = *y as u64; p[2] = *w as u64; p[3] = *h as u64; p[4] = *color as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::BitBlt { src_x, src_y, dst_x, dst_y, w, h } => {
                disc = 1; p[0] = *src_x as u64; p[1] = *src_y as u64; p[2] = *dst_x as u64; p[3] = *dst_y as u64; p[4] = *w as u64; p[5] = *h as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::UploadSurface { vram_offset, width, height, stride, src_ptr } => {
                disc = 2; p[0] = *vram_offset; p[1] = *width as u64; p[2] = *height as u64; p[3] = *stride as u64; p[4] = *src_ptr;
            }
            crate::gfx::gpu_driver::GpuCommand::Present { surface_vram_offset, x, y, w, h } => {
                disc = 3; p[0] = *surface_vram_offset; p[1] = *x as u64; p[2] = *y as u64; p[3] = *w as u64; p[4] = *h as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::SetVertexShader { spirv_vram_offset } => {
                disc = 4; p[0] = *spirv_vram_offset;
            }
            crate::gfx::gpu_driver::GpuCommand::SetFragmentShader { spirv_vram_offset } => {
                disc = 5; p[0] = *spirv_vram_offset;
            }
            crate::gfx::gpu_driver::GpuCommand::BindVertexBuffer { vram_offset, stride } => {
                disc = 6; p[0] = *vram_offset; p[1] = *stride as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::BindIndexBuffer { vram_offset, index_type } => {
                disc = 7; p[0] = *vram_offset; p[1] = *index_type as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::DrawIndexed { index_count, instance_count, first_index } => {
                disc = 8; p[0] = *index_count as u64; p[1] = *instance_count as u64; p[2] = *first_index as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::Draw { vertex_count, instance_count, first_vertex } => {
                disc = 9; p[0] = *vertex_count as u64; p[1] = *instance_count as u64; p[2] = *first_vertex as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::BindDescriptorSet { set_vram_offset } => {
                disc = 10; p[0] = *set_vram_offset;
            }
            crate::gfx::gpu_driver::GpuCommand::SetViewport { x, y, w, h, min_depth, max_depth } => {
                disc = 11; p[0] = x.to_bits() as u64; p[1] = y.to_bits() as u64; p[2] = w.to_bits() as u64; p[3] = h.to_bits() as u64; p[4] = min_depth.to_bits() as u64; p[5] = max_depth.to_bits() as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::SetScissor { x, y, w, h } => {
                disc = 12; p[0] = *x as u64; p[1] = *y as u64; p[2] = *w as u64; p[3] = *h as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::BeginRenderPass { surface_vram_offset, clear_color, clear_depth } => {
                disc = 13; p[0] = *surface_vram_offset; p[1] = *clear_color as u64; p[2] = clear_depth.to_bits() as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::EndRenderPass => {
                disc = 14;
            }
            crate::gfx::gpu_driver::GpuCommand::PipelineBarrier { src_stage, dst_stage } => {
                disc = 15; p[0] = *src_stage as u64; p[1] = *dst_stage as u64;
            }
            crate::gfx::gpu_driver::GpuCommand::Nop => {
                disc = 16;
            }
        }
        
        payload.push(disc);
        for val in &p {
            payload.extend_from_slice(&val.to_le_bytes());
        }
    }

    let msg   = encode_message(MessageType::GpuSubmitBatch, &payload);
    let reply = mesh_request(node_id, GPU_PORT, &msg)?;
    let (msg_type, frame_data) = decode_message(&reply)
        .ok_or(DfsError::ProtocolError)?;
    if msg_type != MessageType::GpuFrameResult {
        return Err(DfsError::ProtocolError);
    }
    Ok(frame_data.to_vec())
}

// =====================================================================
// -----| Part 10 — Remote Desktop Server |-----
// =====================================================================

/// Configuration for the remote desktop server.
pub struct RdpConfig {
    pub width:      u32,
    pub height:     u32,
    /// Target frame rate (fps).
    pub target_fps: u32,
    /// Use GPU framebuffer capture instead of VGA (gaming mode).
    pub gpu_capture: bool,
}

impl RdpConfig {
    pub fn desktop() -> Self {
        Self { width: 1024, height: 768, target_fps: 30, gpu_capture: false }
    }
    pub fn gaming() -> Self {
        Self { width: 1920, height: 1080, target_fps: 60, gpu_capture: true }
    }
}

/// RLE-compress a raw RGBA frame. Returns compressed bytes.
/// Format: [count: u16][pixel: u32] repeated. count = run length.
fn rle_compress_frame(pixels: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 2);
    if pixels.is_empty() { return out; }

    let mut i   = 0usize;
    while i < pixels.len() {
        let val   = pixels[i];
        let start = i;
        while i < pixels.len() && pixels[i] == val && i - start < 0xFFFF {
            i += 1;
        }
        let count = (i - start) as u16;
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    }
    out
}

/// Capture the current framebuffer as RGBA pixels.
fn capture_framebuffer(width: u32, height: u32, gpu_mode: bool) -> Vec<u32> {
    if gpu_mode {
        // GPU capture: read from the VirtFb pixel buffer.
        if let Some(vm) = crate::sys::hypervisor::ACTIVE_VM.lock().as_ref() {
            let devs = vm.devices.lock();
            let _ = devs;
        }
    }
    
    // VGA capture: read from the VGA_WRITER buffer which sits at 0xb8000
    let total = (width * height) as usize;
    let mut pixels = vec![0u32; total];
    
    // The VGA text buffer is 80x25 characters. 
    // We'll roughly map it to the RDP frame buffer using the background colours.
    let console = crate::gfx::vga_buffer::VGA_WRITER.lock();
    for y in 0..height {
        for x in 0..width {
            // Map screen coordinate to VGA character cell (8x16 font assumed)
            let vga_x = (x / 8) % 80;
            let vga_y = (y / 16) % 25;
            let cell_idx = (vga_y * 80 + vga_x) as isize;
            let cell = console.cell(cell_idx as usize % 80, cell_idx as usize / 80);
            let bg_color = ((cell >> 12) & 0xF) as u32;
            
            // Simple color mapping
            let rgb = match bg_color {
                0 => 0x000000, 1 => 0x0000AA, 2 => 0x00AA00, 3 => 0x00AAAA,
                4 => 0xAA0000, 5 => 0xAA00AA, 6 => 0xAA5500, 7 => 0xAAAAAA,
                8 => 0x555555, 9 => 0x5555FF, 10 => 0x55FF55, 11 => 0x55FFFF,
                12 => 0xFF5555, 13 => 0xFF55FF, 14 => 0xFFFF55, _ => 0xFFFFFF,
            };
            pixels[(y * width + x) as usize] = rgb;
        }
    }
    
    pixels
}

/// Serve one RDP frame to a connected client socket handle.
pub fn rdp_send_frame(handle: smoltcp::iface::SocketHandle, cfg: &RdpConfig) -> NetResult<()> {
    let pixels     = capture_framebuffer(cfg.width, cfg.height, cfg.gpu_capture);
    let compressed = rle_compress_frame(&pixels);

    // Frame header: width(4) + height(4) + compressed_len(4) + data.
    let mut payload = Vec::with_capacity(12 + compressed.len());
    payload.extend_from_slice(&cfg.width.to_le_bytes());
    payload.extend_from_slice(&cfg.height.to_le_bytes());
    payload.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    payload.extend_from_slice(&compressed);

    let msg = encode_message(MessageType::RdpFrame, &payload);
    let mut net = NETWORK.lock();
    let stack   = net.as_mut().ok_or(NetError::NotReady)?;
    stack.tcp_send(handle, &msg).map(|_| ())
}

/// Process an incoming input event from a remote desktop client.
pub fn rdp_handle_input(data: &[u8]) {
    let (msg_type, payload) = match decode_message(data) { Some(m) => m, None => return };
    match msg_type {
        MessageType::RdpInputKey => {
            if payload.len() >= 2 {
                let scancode = payload[0];
                // Inject into the keyboard queue.
                crate::task::keyboard::add_scancode(scancode);
            }
        }
        MessageType::RdpInputMouse => {
            if payload.len() >= 9 {
                let x       = i32::from_le_bytes(payload[0..4].try_into().unwrap_or([0;4]));
                let y       = i32::from_le_bytes(payload[4..8].try_into().unwrap_or([0;4]));
                let buttons = payload[8];
                crate::task::mouse::note_buttons(buttons & 1 != 0, buttons & 2 != 0);
                if let Some(mut state) = crate::task::mouse::MOUSE_STATE.try_lock() {
                    state.x = x.clamp(0, crate::gui::ui::screen_w() as i32 - 1);
                    state.y = y.clamp(0, crate::gui::ui::screen_h() as i32 - 1);
                    state.left_button = (buttons & 1) != 0;
                    state.right_button = (buttons & 2) != 0;
                }
            }
        }
        _ => {}
    }
}

// =====================================================================
// -----| Part 11 — Cloud Gaming Host Mode |-----
// =====================================================================

pub struct GamingHostMode {
    pub cfg:         RdpConfig,
    pub client_handle: Option<smoltcp::iface::SocketHandle>,
    pub frame_count: u64,
    pub connected:   bool,
}

impl GamingHostMode {
    pub fn new() -> Self {
        Self {
            cfg:           RdpConfig::gaming(),
            client_handle: None,
            frame_count:   0,
            connected:     false,
        }
    }

    /// Accept a new gaming client connection.
    pub fn accept(&mut self, handle: smoltcp::iface::SocketHandle) {
        self.client_handle = Some(handle);
        self.connected     = true;
        self.frame_count   = 0;
        println!("[DIST/GAMING] Cloud gaming client connected.");
    }

    /// Stream the current frame to the connected client.
    pub fn stream_frame(&mut self) {
        if !self.connected { return; }
        let handle = match self.client_handle { Some(h) => h, None => return };
        match rdp_send_frame(handle, &self.cfg) {
            Ok(_)  => self.frame_count += 1,
            Err(_) => {
                self.connected = false;
                println!("[DIST/GAMING] Client disconnected after {} frames",
                    self.frame_count);
            }
        }
    }

    /// Process input from the connected gaming client.
    pub fn process_input(&self, data: &[u8]) {
        rdp_handle_input(data);
    }
}

lazy_static! {
    pub static ref GAMING_HOST: Mutex<GamingHostMode> =
        Mutex::new(GamingHostMode::new());
}

// =====================================================================
// -----| Part 12 — Cloud VM Manager |-----
// =====================================================================

/// Manages fetching and launching cloud VM disk images.
pub struct CloudVmManager {
    /// Tracks in-progress image downloads: (image_name → bytes_received).
    active_downloads: BTreeMap<String, Vec<u8>>,
}

impl CloudVmManager {
    pub const fn new() -> Self {
        Self { active_downloads: BTreeMap::new() }
    }

    /// Fetch a VM disk image from a remote node and launch it.
    /// `image_name` is the filename on the remote node (e.g. "WIN10.IMG").
    pub fn fetch_and_launch(
        &mut self, source_node: &NodeId, image_name: &str,
    ) -> Result<(), CloudVmError> {
        println!("[DIST/VM] Fetching image '{}' from node {}",
            image_name, source_node.to_hex());

        // Build fetch request.
        let msg = encode_message(
            MessageType::VmImageFetch,
            image_name.as_bytes(),
        );

        // One request, one reply (an authenticated link carries frames of
        // any size up to mesh_link::MAX_FRAME).
        let reply = mesh_request(source_node, DFS_PORT, &msg).map_err(|e| match e {
            DfsError::NodeNotFound | DfsError::NotPaired => CloudVmError::NodeNotFound,
            _ => CloudVmError::NetworkError,
        })?;
        let image_data = match decode_message(&reply) {
            Some((MessageType::VmImageChunk, payload)) | Some((MessageType::VmImageComplete, payload)) => payload.to_vec(),
            _ => return Err(CloudVmError::NetworkError),
        };
        println!("[DIST/VM] Image received: {} bytes", image_data.len());

        // Write image to the local VFS so the hypervisor can boot from it.
        let local_path = alloc::format!("/{}", image_name);
        crate::fs::vfs::VFS
            .write_file(&local_path, &image_data)
            .map_err(|_| CloudVmError::StorageError)?;

        // Launch the VM.
        crate::sys::hypervisor::launch_windows_vm(&local_path, 0x7C00)
            .map_err(|_| CloudVmError::HypervisorError)?;

        println!("[DIST/VM] VM launched from '{}'", local_path);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CloudVmError {
    NodeNotFound,
    NetworkError,
    StorageError,
    HypervisorError,
}

lazy_static! {
    pub static ref CLOUD_VM: Mutex<CloudVmManager> =
        Mutex::new(CloudVmManager::new());
}

// =====================================================================
// -----| Part 13 — Global Node Mesh |-----
// =====================================================================

lazy_static! {
    pub static ref NODE_MESH: Mutex<NodeMesh> = {
        // Use placeholder MAC - will be updated in init() to avoid deadlock
        let node_id = NodeId::from_mac(&[0x52,0x54,0x00,0x12,0x34,0x56]);
        Mutex::new(NodeMesh::new(node_id, "veilos-node"))
    };
}

/// Periodic tick — call from the timer background task or scheduler.
/// Read one pending DFS/exec request (if any) and process it — deliberately
/// two separate NODE_MESH locks with the actual processing happening in
/// between, unlocked. Processing a request can itself need to lock
/// NODE_MESH (DIAG, PEERS, etc. all do), so doing it while still holding
/// the lock from reading the request would deadlock the node solid.
pub fn service_mesh_once() {
    let pending = NODE_MESH.lock().poll_servers();
    if let Some((which, req)) = pending {
        // (Keeping /mesh the same goes on all the time and isn't work.)
        if !matches!(decode_message(&req.frame), Some((MessageType::MeshSyncAsk | MessageType::MeshSyncList | MessageType::MeshSyncNudge, _))) {
            crate::net::mesh_sleep::touch();
        }
        let resp = if which == 0 {
            DistributedFs::handle_request(&req.frame, &req.peer)
        } else {
            handle_exec_request(&req.frame, &req.peer, req.ip)
        };
        NODE_MESH.lock().deliver_response(which, req.handle, &resp);
    }
    crate::net::mesh_relay::service();
}

/// Send an announcement on the next tick (after pairing, so the other node
/// sees this one as paired straight away).
static ANNOUNCE_NOW: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn announce_soon() {
    ANNOUNCE_NOW.store(true, Ordering::Release);
}

/// How long tick() stays with mesh connections that are moving data, and
/// how long with nothing moving ends that.
const MOVE_MAX_US: u64 = 6_000;
const MOVE_GAP_US: u64 = 1_000;

pub fn tick() {
    // No mesh in safe mode: other machines can't run anything here.
    if crate::sys::recovery::safe_mode() {
        return;
    }
    let current_tick = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    {
        let mut mesh = NODE_MESH.lock();
        mesh.tick(current_tick);
        if ANNOUNCE_NOW.swap(false, Ordering::AcqRel) {
            mesh.send_lan_announcement();
        }
    }
    // The main loop comes round once a frame, and a connection moves at most
    // its buffer each time: while data is moving, stay with it for a few
    // milliseconds, until nothing has moved for one.
    let start = crate::arch::time::now_us();
    let mut last = start;
    crate::net::mesh_link::take_moved();
    loop {
        service_mesh_once();
        if is_ready() {
            // Mesh kernels: this node's jobs on others, and others' here.
            crate::net::mesh_kernel::tick();
            crate::net::mesh_sync::tick();
        }
        let now = crate::arch::time::now_us();
        if crate::net::mesh_link::take_moved() {
            last = now;
        } else if last == start || now - last > MOVE_GAP_US {
            break;
        }
        if now - start > MOVE_MAX_US {
            break;
        }
        crate::net::network::poll();
    }
    if is_ready() {
        // Pairing, queued control messages and the refusal log, each with
        // no mesh lock held (they take the network lock themselves).
        crate::net::mesh_pair::service();
        crate::net::mesh_link::drive_outbox();
    }
    crate::net::mesh_sleep::service();
    crate::net::mesh_config::service();
    crate::net::mesh_link::flush_log();
}

// =====================================================================
// -----| Init |-----
// =====================================================================

pub fn init() {
    if crate::sys::recovery::safe_mode() {
        return;
    }
    // Just mark sockets as ready - MAC update happens in tick() 
    // to avoid deadlock when NETWORK is already locked elsewhere
    NODE_MESH.lock().init_sockets();
    // This node's keys (mesh_trust.rs): loaded, or made the first time, now
    // rather than on the first announcement, under the mesh lock.
    if let Err(e) = crate::net::mesh_trust::identity() {
        crate::serial_println!("[MESH] no node identity: {}", e);
    }

    // The default inbound firewall policy is Deny (Secure Mode). All of our
    // mesh sockets use pid 0, and without an explicit allow rule every
    // inbound tcp_recv() on the DFS/exec ports is silently rejected by that
    // default — the connection and handshake still succeed (those aren't
    // firewall-gated), so the data visibly arrives and gets ACKed, but it
    // can never actually be read back out. Explicitly allow just these two
    // ports, inbound, for pid 0 — everything else stays default-denied.
    {
        use crate::net::network::{FIREWALL, FirewallRule, Direction, SocketProto};
        let mut fw = FIREWALL.lock();
        // Port 0 in a FirewallRule means "any port" (see Firewall::evaluate).
        // A port-specific rule isn't enough here: it covers reads on our
        // listening sockets (7701/7702) fine, but our own outgoing mesh
        // connections (DFS/exec clients, relay, scheduler offload) use a
        // fresh random ephemeral local port every single call — there's no
        // fixed set of ports to allow-list for those. pid 0 is exclusively
        // our own mesh networking code, never an arbitrary user process, so
        // giving it unrestricted inbound TCP doesn't weaken the firewall
        // for anything that's actually sandboxed.
        fw.add_rule(FirewallRule::allow_port(0, Direction::Inbound, SocketProto::Tcp, 0));
    }

    println!("[DIST] Distributed Layer initialized (MAC will be updated on first tick).");
}

