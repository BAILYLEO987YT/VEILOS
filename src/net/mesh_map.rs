//! The mesh as a map: who is linked to whom, and where each PC is drawn.
//!
//! The Mesh Manager (userland/mesh_manager.rs) paints what this works out,
//! and mesh_links.rs sends and reads the messages it's made from. Only
//! `alloc` is used here, so tools/hosttests runs it as it is.
//!
//! The shape is the user's: a Controller, the Hubs under it (a Hub is the
//! controller of a sub-network), and every other PC under a Hub or straight
//! under the Controller. How two PCs reach each other (a cable, Wi-Fi, or
//! through a third) is drawn on the lines; it doesn't decide the shape.

use alloc::string::String;
use alloc::vec::Vec;

/// A node id (distributed::NodeId's bytes).
pub type Id = [u8; 8];

/// How one PC reaches another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Wireless,
    Cable,
    /// Only through another PC that is on both networks.
    Through,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Controller,
    Hub,
    /// Any other role: it is under something.
    Member,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// This PC.
    Here,
    Up,
    Asleep,
    /// Seen on the network, not paired: no part of the mesh.
    Unpaired,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Node {
    pub id: Id,
    pub name: String,
    pub role: Role,
    /// The role as it's shown.
    pub label: String,
    pub state: State,
    /// The Hub it is under, by its own word (None: the Controller).
    pub under: Option<Id>,
    /// The PCs it reaches, by its own word. None: it hasn't said (an older
    /// VEILOS doesn't).
    pub links: Option<Vec<(Id, Kind)>>,
}

// -----| what a NodeLinks message carries |-----

/// The most links one message holds.
pub const LINKS_MAX: usize = 64;

/// [Hub 8, zeros: none] [count 1] then [id 8] [kind 1] each.
pub fn encode(under: Option<Id>, links: &[(Id, Kind)]) -> Vec<u8> {
    let links = &links[..links.len().min(LINKS_MAX)];
    let mut out = Vec::with_capacity(9 + links.len() * 9);
    out.extend_from_slice(&under.unwrap_or([0; 8]));
    out.push(links.len() as u8);
    for (id, kind) in links {
        out.extend_from_slice(id);
        out.push(match kind {
            Kind::Wireless => 0,
            Kind::Cable => 1,
            Kind::Through => 2,
        });
    }
    out
}

/// Read it back: the Hub, the links, and the bytes read.
pub fn decode(p: &[u8]) -> Option<(Option<Id>, Vec<(Id, Kind)>, usize)> {
    let under: Id = p.get(..8)?.try_into().ok()?;
    let n = *p.get(8)? as usize;
    if n > LINKS_MAX {
        return None;
    }
    let end = 9 + n * 9;
    let mut links = Vec::with_capacity(n);
    for c in p.get(9..end)?.chunks_exact(9) {
        let kind = match c[8] {
            0 => Kind::Wireless,
            1 => Kind::Cable,
            2 => Kind::Through,
            _ => return None,
        };
        links.push((c[..8].try_into().ok()?, kind));
    }
    Some(((under != [0; 8]).then_some(under), links, end))
}

// -----| who is under whom |-----

/// The Controller the map hangs from: this PC if it is one (two may say so
/// for a moment while the role changes hands).
pub fn controller(nodes: &[Node]) -> Option<usize> {
    let is = |n: &Node| n.role == Role::Controller && n.state != State::Unpaired;
    nodes.iter().position(|n| is(n) && n.state == State::Here)
        .or_else(|| nodes.iter().position(|n| is(n) && n.state == State::Up))
        .or_else(|| nodes.iter().position(is))
}

/// What node `i` hangs from. A Hub it names that isn't one, or isn't on the
/// mesh, counts as the Controller.
pub fn parent(nodes: &[Node], i: usize) -> Option<usize> {
    let n = nodes.get(i)?;
    if n.state == State::Unpaired {
        return None;
    }
    let top = controller(nodes);
    if top == Some(i) {
        return None;
    }
    if n.role == Role::Member {
        let hub = n.under.and_then(|h| nodes.iter().position(|x| x.id == h && x.role == Role::Hub && x.state != State::Unpaired));
        if hub.is_some() {
            return hub;
        }
    }
    top
}

/// How `a` and `b` reach each other, if either says.
pub fn link(a: &Node, b: &Node) -> Option<Kind> {
    let says = |x: &Node, y: &Node| x.links.as_ref()?.iter().find(|l| l.0 == y.id).map(|l| l.1);
    match (says(a, b), says(b, a)) {
        // Each says how it gets there: with a cable at one end only, the
        // way between them is partly over Wi-Fi.
        (Some(Kind::Cable), Some(Kind::Wireless)) | (Some(Kind::Wireless), Some(Kind::Cable)) => Some(Kind::Wireless),
        (Some(k), _) | (None, Some(k)) => Some(k),
        (None, None) => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// None: neither has said.
    pub kind: Option<Kind>,
    /// Part of the shape (a PC and what it's under), or only a way between
    /// two PCs.
    pub main: bool,
    /// One end sleeps.
    pub asleep: bool,
}

/// The lines to draw: the shape's, and with `all` every other pair that
/// reach each other directly.
pub fn edges(nodes: &[Node], all: bool) -> Vec<Edge> {
    let mut out = Vec::new();
    let up: Vec<Option<usize>> = (0..nodes.len()).map(|i| parent(nodes, i)).collect();
    let edge = |from: usize, to: usize, main| Edge {
        from,
        to,
        kind: link(&nodes[from], &nodes[to]),
        main,
        asleep: nodes[from].state == State::Asleep || nodes[to].state == State::Asleep,
    };
    if all {
        for a in 0..nodes.len() {
            for b in a + 1..nodes.len() {
                if up[a] == Some(b) || up[b] == Some(a) || nodes[a].state == State::Unpaired || nodes[b].state == State::Unpaired {
                    continue;
                }
                let e = edge(a, b, false);
                if matches!(e.kind, Some(Kind::Cable | Kind::Wireless)) && !e.asleep {
                    out.push(e);
                }
            }
        }
    }
    // Last, so they are drawn over the others.
    for (i, p) in up.iter().enumerate() {
        if let Some(p) = p {
            out.push(edge(i, *p, true));
        }
    }
    out
}

// -----| where they are drawn |-----

/// From one card's centre to the next.
pub const STEP_X: i32 = 184;
pub const STEP_Y: i32 = 112;
/// Cards beside each other under one Hub before another row starts.
const PER_ROW: usize = 4;

/// Each node's centre, the Controller at (0, 0) and the rest below it: the
/// Hubs with their PCs under them, those straight under the Controller in
/// the middle, and unpaired ones at the bottom. The same mesh always gives
/// the same map.
pub fn layout(nodes: &[Node]) -> Vec<(i32, i32)> {
    let mut at = alloc::vec![(0, 0); nodes.len()];
    let top = controller(nodes);
    let order = |v: &mut Vec<usize>| v.sort_by(|a, b| (&nodes[*a].name, nodes[*a].id).cmp(&(&nodes[*b].name, nodes[*b].id)));

    let mut hubs: Vec<usize> = Vec::new();
    let mut direct: Vec<usize> = Vec::new();
    let mut strays: Vec<usize> = Vec::new();
    let mut under: Vec<Vec<usize>> = alloc::vec![Vec::new(); nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if n.state == State::Unpaired {
            strays.push(i);
        } else if Some(i) == top {
        } else if n.role == Role::Hub {
            hubs.push(i);
        } else {
            match parent(nodes, i) {
                Some(p) if Some(p) != top => under[p].push(i),
                _ => direct.push(i),
            }
        }
    }
    order(&mut hubs);
    order(&mut direct);
    order(&mut strays);
    under.iter_mut().for_each(order);

    // The blocks from left to right: (its Hub, its PCs).
    let mut blocks: Vec<(Option<usize>, Vec<usize>)> = hubs.iter().map(|h| (Some(*h), core::mem::take(&mut under[*h]))).collect();
    if !direct.is_empty() {
        blocks.insert(blocks.len() / 2, (None, direct));
    }
    // A block of more than one row is half a card wider: every other row is
    // set over by half, so a line to it passes between the cards above.
    let width = |n: usize| n.clamp(1, PER_ROW) as i32 * STEP_X + if n > PER_ROW { STEP_X / 2 } else { 0 };
    let total: i32 = blocks.iter().map(|b| width(b.1.len())).sum();
    let mut left = -total / 2;
    let mut bottom = 0;
    for (hub, pcs) in &blocks {
        let w = width(pcs.len());
        let mut y = STEP_Y;
        if let Some(h) = hub {
            at[*h] = (left + w / 2, y);
            bottom = bottom.max(y);
            y += STEP_Y;
        }
        let rows = pcs.len() > PER_ROW;
        for (r, row) in pcs.chunks(PER_ROW).enumerate() {
            let set_over = if rows && r % 2 == 1 { STEP_X / 2 } else { 0 };
            for (c, i) in row.iter().enumerate() {
                at[*i] = (left + set_over + STEP_X / 2 + c as i32 * STEP_X, y);
            }
            bottom = bottom.max(y);
            y += STEP_Y;
        }
        left += w;
    }
    for (r, row) in strays.chunks(PER_ROW + 1).enumerate() {
        let x = -(row.len() as i32 - 1) * STEP_X / 2;
        for (c, i) in row.iter().enumerate() {
            at[*i] = (x + c as i32 * STEP_X, bottom + STEP_Y * (r as i32 + 1));
        }
    }
    at
}
