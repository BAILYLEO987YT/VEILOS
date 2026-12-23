//! The workload: file operations through the kernel's VFS, and what the
//! volume must hold after each.

use crate::{disk::{Event, Log, Rng}, fs::{block, vfs::{VfsFile, VFS}}};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone)]
pub enum Node {
    Dir,
    /// (which file it is, contents)
    File(usize, Rc<Vec<u8>>),
}

/// The volume's tree: path (as made) to what is there.
pub type Tree = BTreeMap<String, Node>;

pub struct Work {
    /// The tree after each operation; 0 is before the first.
    pub after: Vec<Tree>,
    pub names: Vec<String>,
    /// (file, operation) that wrote in the file's own clusters: after a cut
    /// its data may be older or newer than its size, sector by sector.
    pub loose: Vec<(usize, usize)>,
    pub errors: usize,
    /// The volume has no room for a journal: a cut may leave damage, which
    /// the check at the next start must repair.
    pub unjournaled: bool,
}

fn data(rng: &mut Rng, len: usize) -> Vec<u8> {
    // Each sector says which write it is from, so no two are alike.
    let tag = rng.next();
    (0..len).map(|i| (tag >> (i % 8 * 8)) as u8 ^ (i / 512) as u8 ^ (i / 131_072) as u8).collect()
}

fn name(rng: &mut Rng, n: usize) -> String {
    match rng.below(4) {
        0 => format!("f{n}.txt"),
        1 => format!("A much longer name for file number {n}, over several slots.data"),
        2 => format!("Mixed Case {n}.Bin"),
        _ => format!("REPORT{n}.LOG"),
    }
}

/// `full`: the volume has little room left. `big`: some files long enough to
/// need several journal records. `tight`: about 150 KiB free, so clusters
/// (and folders') are used again as soon as they're free.
pub fn run(log: &Log, seed: u64, ops: usize, big: bool, full: bool, tight: bool) -> Work {
    let full = full || tight;
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut tree: Tree = crate::read_tree_vfs();
    let mut w = Work { after: vec![tree.clone()], names: vec!["start".into()], loose: Vec::new(), errors: 0, unjournaled: false };
    let mut open: Vec<(String, usize, VfsFile)> = Vec::new();
    let mut files = 1_000_000;
    let mut clock = 10_000u64;
    for n in 1..=ops {
        log.lock().unwrap().push(Event::Begin(n));
        let dirs: Vec<String> = std::iter::once(String::new()).chain(tree.iter().filter(|(_, x)| matches!(x, Node::Dir)).map(|(p, _)| p.clone())).collect();
        let paths: Vec<String> = tree.iter().filter(|(p, x)| matches!(x, Node::File(..)) && !p.starts_with("/KEEP") && *p != "/VEILOS.VOL").map(|(p, _)| p.clone()).collect();
        let dir = dirs[rng.below(dirs.len())].clone();
        let some = if paths.is_empty() { None } else { Some(paths[rng.below(paths.len())].clone()) };
        let len = match rng.below(12) {
            0 => 0,
            1..=5 => rng.below(700),
            6..=9 => rng.below(20_000),
            10 => rng.below(150_000),
            _ if big => 4_500_000 + rng.below(12_000_000),
            _ => rng.below(300_000),
        };
        // Folders come and go often there, to be made into files.
        let (len, kind) = if tight { (len % 40_000, [rng.below(100), 57 + rng.below(9)][(rng.below(3) == 0) as usize]) } else { (len, rng.below(100)) };
        let mut lazy = false;
        let what;
        let ok = match (kind, some) {
            (0..=29, _) | (_, None) => {
                let p = format!("{dir}/{}", name(&mut rng, n));
                let d = data(&mut rng, len);
                what = format!("create {p} {len}");
                files += 1;
                let r = VFS.write_file(&p, &d).is_ok();
                if r {
                    tree.insert(p, Node::File(files, Rc::new(d)));
                }
                r
            }
            (30..=44, Some(p)) => {
                let d = data(&mut rng, len);
                what = format!("overwrite {p} {len}");
                if !cfg!(has_journal) {
                    // A handle kept the old size and clusters then.
                    open.retain(|o| o.0 != p);
                }
                let r = VFS.write_file(&p, &d).is_ok();
                let Some(Node::File(id, _)) = tree.get(&p).cloned() else { unreachable!() };
                if full {
                    // It may have to go in place.
                    w.loose.push((id, n));
                }
                if r {
                    tree.insert(p, Node::File(id, Rc::new(d)));
                }
                r
            }
            (45..=56, Some(p)) => {
                what = format!("delete {p}");
                open.retain(|o| o.0 != p);
                let r = VFS.delete_file(&p).is_ok();
                if r {
                    tree.remove(&p);
                }
                r
            }
            (57..=62, _) => {
                let p = format!("{dir}/{}", if rng.below(2) == 0 { format!("dir{n}") } else { format!("A folder with a long name {n}") });
                what = format!("mkdir {p}");
                let r = VFS.create_dir(&p).is_ok();
                if r {
                    tree.insert(p, Node::Dir);
                }
                r
            }
            (63..=65, _) => {
                let empty = dirs[1..].iter().find(|d| !tree.keys().any(|p| p.starts_with(&format!("{d}/"))));
                what = format!("rmdir {empty:?}");
                match empty {
                    Some(d) => {
                        let r = VFS.delete_file(d).is_ok();
                        if r {
                            tree.remove(d);
                        }
                        r
                    }
                    None => {
                        lazy = true; // nothing done, so nothing logged
                        true
                    }
                }
            }
            (66..=74, Some(p)) => {
                let to = match rng.below(4) {
                    0 => p.to_uppercase().replace("/DIR", "/dir"),
                    _ => format!("{dir}/{}", name(&mut rng, n)),
                };
                // Only the last part may change case.
                let to = if to.eq_ignore_ascii_case(&p) { format!("{}{}", &p[..=p.rfind('/').unwrap()], &to[to.rfind('/').unwrap() + 1..]) } else { to };
                what = format!("rename {p} to {to}");
                open.retain(|o| o.0 != p);
                let r = VFS.rename(&p, &to).is_ok();
                if r {
                    let x = tree.remove(&p).unwrap();
                    tree.insert(to, x);
                }
                r
            }
            (75..=78, _) if dirs.len() > 1 => {
                let d = dirs[1 + rng.below(dirs.len() - 1)].clone();
                let to = format!("{dir}/moved{n}");
                what = format!("rename folder {d} to {to}");
                let inside = to.starts_with(&format!("{d}/"));
                open.retain(|o| !o.0.starts_with(&format!("{d}/")));
                let r = VFS.rename(&d, &to).is_ok();
                assert!(!(r && inside), "a folder went inside itself");
                if r {
                    let moved: Vec<String> = tree.keys().filter(|k| **k == d || k.starts_with(&format!("{d}/"))).cloned().collect();
                    for k in moved {
                        let x = tree.remove(&k).unwrap();
                        tree.insert(format!("{to}{}", &k[d.len()..]), x);
                    }
                }
                r || inside
            }
            (_, Some(p)) => {
                // Through a handle: append, write inside, resize.
                let i = match open.iter().position(|o| o.0 == p) {
                    Some(i) => i,
                    None => {
                        let Some(Node::File(id, _)) = tree.get(&p) else { unreachable!() };
                        if open.len() > 5 {
                            open.remove(0);
                        }
                        open.push((p.clone(), *id, VFS.open(&p).expect("open")));
                        open.len() - 1
                    }
                };
                let (_, id, f) = &open[i];
                let id = *id;
                let Some(Node::File(_, old)) = tree.get(&p).cloned() else { unreachable!() };
                assert_eq!(f.len(), old.len() as u64, "{p}: the handle's size");
                let mut new = (*old).clone();
                lazy = true;
                let r = match rng.below(5) {
                    0 | 1 => {
                        let d = data(&mut rng, 1 + len % 40_000);
                        what = format!("append {} to {p}", d.len());
                        new.extend_from_slice(&d);
                        f.write_at(old.len() as u64, &d).is_ok()
                    }
                    2 if !old.is_empty() => {
                        let at = rng.below(old.len());
                        let len = (1 + rng.below(6000)).min(old.len() - at);
                        let d = data(&mut rng, len);
                        what = format!("write {} at {at} in {p}", d.len());
                        new[at..at + d.len()].copy_from_slice(&d);
                        w.loose.push((id, n));
                        f.write_at(at as u64, &d).is_ok()
                    }
                    3 => {
                        let to = rng.below(old.len() * 3 / 2 + 2000);
                        what = format!("resize {p} from {} to {to}", old.len());
                        new.resize(to, 0);
                        w.loose.push((id, n));
                        f.set_len(to as u64).is_ok()
                    }
                    _ => {
                        what = format!("sync {p}");
                        lazy = false;
                        f.sync().is_ok()
                    }
                };
                if r {
                    tree.insert(p, Node::File(id, Rc::new(new)));
                }
                r
            }
        };
        if !ok {
            w.errors += 1;
        }
        // An operation that was refused logs nothing either.
        if !lazy && ok && !what.starts_with("rename folder") {
            log.lock().unwrap().push(Event::Logged(n));
        }
        w.after.push(tree.clone());
        w.names.push(what);
        // Time passes: the lazy writer, once a second.
        if rng.below(6) == 0 {
            // Sometimes nothing happens for a while: the log is emptied.
            for _ in 0..[1, 3][rng.below(2)] {
                clock += 1000;
                block::tick(clock);
            }
        }
        if rng.below(25) == 0 {
            let _ = block::flush_all();
            log.lock().unwrap().push(Event::Durable(n));
        }
    }
    w
}
