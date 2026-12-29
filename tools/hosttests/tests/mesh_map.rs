//! The Mesh Manager's map (src/net/mesh_map.rs): who hangs from whom, the
//! lines, and that no two cards land on each other.

use hosttests::mesh_map::*;

fn node(id: u8, name: &str, role: Role, state: State) -> Node {
    Node { id: [id; 8], name: name.into(), role, label: String::new(), state, under: None, links: None }
}

fn under(mut n: Node, hub: u8) -> Node {
    n.under = Some([hub; 8]);
    n
}

fn links(mut n: Node, to: &[(u8, Kind)]) -> Node {
    n.links = Some(to.iter().map(|l| ([l.0; 8], l.1)).collect());
    n
}

fn no_overlap(nodes: &[Node]) {
    let at = layout(nodes);
    for a in 0..at.len() {
        for b in a + 1..at.len() {
            let (dx, dy) = ((at[a].0 - at[b].0).abs(), (at[a].1 - at[b].1).abs());
            assert!(dx >= STEP_X || dy >= STEP_Y, "{} and {} at {:?} and {:?}", nodes[a].name, nodes[b].name, at[a], at[b]);
        }
    }
}

#[test]
fn hangs_from_hub_then_controller() {
    let mesh = [
        node(1, "me", Role::Controller, State::Here),
        node(2, "hub", Role::Hub, State::Up),
        under(node(3, "pc", Role::Member, State::Up), 2),
        node(4, "direct", Role::Member, State::Up),
        // Names a PC that isn't a Hub, and one that isn't there.
        under(node(5, "wrong", Role::Member, State::Up), 4),
        under(node(6, "gone", Role::Member, State::Up), 99),
        under(node(7, "stray", Role::Member, State::Unpaired), 2),
        // A Hub is always under the Controller.
        under(node(8, "hub2", Role::Hub, State::Up), 2),
    ];
    let up: Vec<_> = (0..mesh.len()).map(|i| parent(&mesh, i)).collect();
    assert_eq!(up, [None, Some(0), Some(1), Some(0), Some(0), Some(0), None, Some(0)]);
    let at = layout(&mesh);
    assert_eq!(at[0], (0, 0));
    assert!(at[1].1 < at[2].1, "a PC is below its Hub");
    assert!(at[6].1 > at[2].1, "unpaired ones are at the bottom");
    no_overlap(&mesh);
}

#[test]
fn without_a_controller() {
    let mesh = [node(1, "me", Role::Member, State::Here), node(2, "hub", Role::Hub, State::Up), under(node(3, "pc", Role::Member, State::Up), 2)];
    assert_eq!((0..3).map(|i| parent(&mesh, i)).collect::<Vec<_>>(), [None, None, Some(1)]);
    assert_eq!(edges(&mesh, false).len(), 1);
    no_overlap(&mesh);
}

#[test]
fn two_controllers_for_a_moment() {
    let mesh = [node(1, "other", Role::Controller, State::Up), node(2, "me", Role::Controller, State::Here)];
    assert_eq!(controller(&mesh), Some(1));
    assert_eq!(parent(&mesh, 0), Some(1));
}

#[test]
fn how_they_are_linked() {
    use Kind::*;
    let a = links(node(1, "a", Role::Controller, State::Here), &[(2, Cable), (3, Wireless), (4, Through)]);
    let b = links(node(2, "b", Role::Member, State::Up), &[(1, Wireless), (3, Cable)]);
    let c = node(3, "c", Role::Member, State::Up);
    let d = node(4, "d", Role::Member, State::Up);
    assert_eq!(link(&a, &b), Some(Wireless));
    assert_eq!(link(&c, &a), Some(Wireless));
    assert_eq!(link(&a, &d), Some(Through));
    assert_eq!(link(&c, &d), None);
    let mesh = [a, b, c, d];
    assert_eq!(edges(&mesh, false).iter().filter(|e| e.main).count(), 3);
    let more: Vec<_> = edges(&mesh, true).into_iter().filter(|e| !e.main).map(|e| (e.from, e.to, e.kind)).collect();
    assert_eq!(more, [(1, 2, Some(Cable))]);
}

#[test]
fn nothing_overlaps_in_any_size() {
    for hubs in 0..5u8 {
        for pcs in 0..14u8 {
            for direct in 0..12u8 {
                let mut mesh = vec![node(1, "me", Role::Controller, State::Here)];
                for h in 0..hubs {
                    mesh.push(node(10 + h, "hub", Role::Hub, State::Up));
                    for p in 0..pcs.saturating_sub(h) {
                        mesh.push(under(node(20 + h * 16 + p, "pc", Role::Member, State::Up), 10 + h));
                    }
                }
                for d in 0..direct {
                    mesh.push(node(120 + d, "direct", Role::Member, State::Up));
                    mesh.push(node(140 + d, "stray", Role::Member, State::Unpaired));
                }
                no_overlap(&mesh);
            }
        }
    }
}

#[test]
fn messages() {
    let all: Vec<(Id, Kind)> = (0..100u8).map(|i| ([i; 8], Kind::Cable)).collect();
    let m = encode(None, &all);
    let (hub, back, n) = decode(&m).unwrap();
    assert_eq!((hub, back.len(), n), (None, LINKS_MAX, m.len()));
    assert!(decode(&m[..n - 1]).is_none(), "cut short");
    assert!(decode(&[]).is_none());
    let mut bad = encode(Some([7; 8]), &all[..1]);
    assert_eq!(decode(&bad).unwrap().0, Some([7; 8]));
    *bad.last_mut().unwrap() = 9;
    assert!(decode(&bad).is_none(), "a kind that isn't one");
}
