//! Who is linked to whom on the mesh, as each PC says it.
//!
//! An announcement (distributed.rs) says who a PC is, not whom it reaches or
//! which Hub it is under. A NodeLinks message says that: an announcement's
//! fields, then mesh_map::encode's, signed like one. It is a message of its
//! own because an older VEILOS takes a longer announcement for an unsigned
//! one, and would drop the PC from its mesh; a type it doesn't know it
//! ignores.
//!
//! Which Hub a PC is under is the PC's own setting (mesh.cfg), chosen there
//! or by the Controller (ClusterUnder, over an authenticated link). It is
//! how the mesh is organised for the people using it: work and files go
//! between PCs as before.
//!
//! Lock order: SAID and UNDER are innermost (under NODE_MESH too).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::net::distributed::{over_cable, MessageType, NodeId, NodeType, RemoteNode, NODE_MESH};
use crate::net::mesh_map::{self, Kind, Node, Role, State};

/// What a paired PC last said.
#[derive(Clone)]
struct Said {
    role: NodeType,
    under: Option<NodeId>,
    links: Vec<(mesh_map::Id, Kind)>,
    at: u64,
}

static SAID: Mutex<BTreeMap<NodeId, Said>> = Mutex::new(BTreeMap::new());
/// As many as can be paired (mesh_trust::MAX_PAIRED).
const SAID_MAX: usize = crate::net::mesh_trust::MAX_PAIRED;
/// The Hub this PC is under (None: the Controller).
static UNDER: Mutex<Option<NodeId>> = Mutex::new(None);
/// Say it again now.
static CHANGED: AtomicBool = AtomicBool::new(false);

pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}

/// This PC's own links. Called with the mesh locked: `peers` are its.
fn own_links(peers: &BTreeMap<NodeId, RemoteNode>) -> Vec<(mesh_map::Id, Kind)> {
    peers.values().filter(|p| p.paired).take(mesh_map::LINKS_MAX).map(|p| (p.id.0, way_to(p))).collect()
}

fn way_to(p: &RemoteNode) -> Kind {
    if p.via.is_some() {
        Kind::Through
    } else if over_cable(p.ip) {
        Kind::Cable
    } else {
        Kind::Wireless
    }
}

/// What this PC's NodeLinks message carries after the announcement's fields.
pub fn encode(peers: &BTreeMap<NodeId, RemoteNode>) -> Vec<u8> {
    mesh_map::encode(UNDER.lock().map(|u| u.0), &own_links(peers))
}

/// A paired PC's message, its signature checked. `body`: from the end of
/// the announcement's own fields.
pub fn heard(node: &RemoteNode, body: &[u8]) {
    let Some((under, links, _)) = mesh_map::decode(body) else { return };
    let mut said = SAID.lock();
    if said.len() >= SAID_MAX && !said.contains_key(&node.id) {
        let oldest = said.iter().min_by_key(|s| s.1.at).map(|s| *s.0);
        oldest.and_then(|o| said.remove(&o));
    }
    said.insert(node.id, Said { role: node.node_type, under: under.map(NodeId), links, at: node.last_seen });
}

// -----| which Hub a PC is under |-----

pub fn under() -> Option<NodeId> {
    *UNDER.lock()
}

/// This PC is under `hub` from now on (kept across restarts).
pub fn set_under(hub: Option<NodeId>) {
    *UNDER.lock() = hub;
    crate::net::mesh_config::changed();
    CHANGED.store(true, Ordering::Release);
}

/// Put `target` (None: this PC) under `hub` (None: the Controller). Returns
/// what to tell the user.
pub fn link(target: Option<NodeId>, hub: Option<NodeId>) -> Result<String, String> {
    let mesh = NODE_MESH.lock();
    let target = target.filter(|t| *t != mesh.local_id);
    let where_to = match hub {
        None => String::from("the Controller"),
        Some(h) if h == mesh.local_id && mesh.local_type == NodeType::Hub => String::from("this PC"),
        Some(h) => match mesh.peers.get(&h) {
            Some(p) if p.paired && p.node_type == NodeType::Hub => p.hostname.clone(),
            Some(p) => return Err(format!("{} isn't a Hub. Give it the Hub role first.", p.hostname)),
            None => return Err(String::from("That Hub isn't on the mesh any more.")),
        },
    };
    let (name, role) = match target {
        None => (String::from("This PC"), mesh.local_type),
        Some(t) => match mesh.peers.get(&t) {
            Some(p) if !p.paired => return Err(format!("{} isn't paired with this PC.", p.hostname)),
            Some(p) => (p.hostname.clone(), p.node_type),
            None => return Err(String::from("That PC isn't on the mesh any more.")),
        },
    };
    if matches!(role, NodeType::Hub | NodeType::Controller) {
        return Err(format!("{} is {}: only other PCs go under a Hub.", name, if role == NodeType::Hub { "a Hub" } else { "the Controller" }));
    }
    let Some(t) = target else {
        drop(mesh);
        set_under(hub);
        return Ok(format!("This PC is now under {}.", where_to));
    };
    if mesh.local_type != NodeType::Controller {
        return Err(format!("Only the Controller can move {}. This PC is {:?}.", name, mesh.local_type));
    }
    if !SAID.lock().contains_key(&t) {
        return Err(format!("{} hasn't said how it is linked. Its VEILOS may be older than this one.", name));
    }
    if !mesh.post_control(&t, MessageType::ClusterUnder, &hub.map_or([0; 8], |h| h.0), "link change") {
        return Err(format!("{} can't be told now. Try again.", name));
    }
    Ok(format!("Asked {} to link to {}.", name, where_to))
}

/// The Controller (checked by handle_control) says which Hub this PC is
/// under. The Hub's name for the notice is looked up in `peers`.
pub fn told(payload: &[u8], from: &str, peers: &BTreeMap<NodeId, RemoteNode>) -> bool {
    let Ok(id) = <[u8; 8]>::try_from(payload) else { return false };
    let hub = (id != [0; 8]).then_some(NodeId(id));
    if hub != under() {
        set_under(hub);
        let to = hub.map(|h| peers.get(&h).map(|p| p.hostname.clone()).unwrap_or_else(|| h.to_hex()));
        let msg = format!("{} linked this PC to {}.", from, to.as_deref().unwrap_or("the Controller"));
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Mesh", &msg);
    }
    true
}

// -----| kept across restarts (mesh_config.rs's file) |-----

pub fn config_line() -> String {
    under().map(|u| format!("under={}\n", u.to_hex())).unwrap_or_default()
}

pub fn load_line(v: &str) {
    *UNDER.lock() = NodeId::from_hex(v);
}

// -----| the map |-----

fn role_of(t: NodeType) -> Role {
    match t {
        NodeType::Controller => Role::Controller,
        NodeType::Hub => Role::Hub,
        _ => Role::Member,
    }
}

/// Every PC this one knows of: itself first, then the others by id.
pub fn nodes() -> Vec<Node> {
    let mesh = NODE_MESH.lock();
    let mut out = Vec::with_capacity(1 + mesh.peers.len());
    out.push(Node {
        id: mesh.local_id.0,
        name: mesh.hostname.clone(),
        role: role_of(mesh.local_type),
        label: format!("{:?}", mesh.local_type),
        state: State::Here,
        under: under().map(|u| u.0),
        links: Some(own_links(&mesh.peers)),
    });
    let sleepers = crate::net::mesh_sleep::sleepers();
    let said = SAID.lock();
    for p in mesh.peers.values() {
        let s = said.get(&p.id).filter(|_| p.paired);
        out.push(Node {
            id: p.id.0,
            name: p.hostname.clone(),
            role: role_of(p.node_type),
            label: format!("{:?}", p.node_type),
            state: if p.paired { State::Up } else { State::Unpaired },
            under: s.and_then(|s| s.under).map(|u| u.0),
            links: s.map(|s| s.links.clone()),
        });
    }
    for z in sleepers.iter().filter(|z| !mesh.peers.contains_key(&z.id)) {
        // (After a restart here, only that it sleeps is known.)
        let s = said.get(&z.id);
        let state = crate::net::mesh_sleep::state_of(z);
        out.push(Node {
            id: z.id.0,
            name: z.name.clone(),
            role: s.map_or(Role::Member, |s| role_of(s.role)),
            label: String::from(if state == "waking" { "Waking" } else { "Asleep" }),
            state: State::Asleep,
            under: s.and_then(|s| s.under).map(|u| u.0),
            links: s.map(|s| s.links.clone()),
        });
    }
    out
}
