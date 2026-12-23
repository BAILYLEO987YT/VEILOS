//! Power cuts, thousands of them, on the kernel's own FAT driver.
//!
//! The kernel's src/fs (block.rs, fat.rs, journal.rs, fat_check.rs, vfs.rs)
//! runs here as a Linux program, on an image file. `sim` runs a random
//! workload once, recording every write and cache flush the drive is told,
//! then cuts the power after each of them: what was flushed is on the medium;
//! of what was written since, nothing, everything, or any part in any order
//! is. Each time the driver opens and recovers what is left, and
//!   - its tree must be exactly the one after some operation, no older than
//!     the last FlushFileBuffers;
//!   - the recovery must not have needed the repairing check (the journal
//!     alone makes the volume whole);
//!   - fsck.fat, which knows nothing of all this, must find nothing wrong;
//!   - for some, the same again with a cut during the recovery.
//!
//!   fscrash sim IMAGE [--perf] [--seed N] [--ops N] [--big] [--full]
//!                     [--tight] [--unjournaled] [--every N] [--samples N] [--part I/N] [--verbose]
//!   fscrash damage IMAGE [--seed N] [--rounds N]    random damage, repaired
//!   fscrash fuzz IMAGE [--seed N] [--rounds N]      crafted boot sectors (fuzz.rs)
//!   fscrash log DIR [--seed N] [--samples N]        the journal alone (logtest.rs)
//!   fscrash replay IMAGE LOG [--points N] [--part I/N]   a run in QEMU (replay.rs)
//!   fscrash recover IMAGE [--at SECTOR] [--tree]    what a start does
//!   fscrash count IMAGE [--perf]                    writes and flushes per operation
extern crate alloc;

#[macro_use]
mod shims;
mod disk;
#[cfg(has_journal)]
mod fuzz;
#[cfg(has_journal)]
mod logtest;
#[cfg(has_journal)]
mod replay;
mod work;
pub use shims::{arch, drivers, gui, mm, net, nt, sched, security, sys, vsh};

pub mod fs {
    include!(concat!(env!("OUT_DIR"), "/fs.rs"));
    /// Turning writing on for other disks: never here.
    pub mod volume_writes {
        pub fn settle(_: bool) -> bool { true }
        pub fn end_disk(_: &str) {}
    }
    macro_rules! none {
        ($($m:ident)*) => { $(pub mod $m {
            pub fn detect(_: &dyn crate::fs::vfs::BlockDevice) -> Option<Box<dyn crate::fs::vfs::FileSystem>> { None }
        })* };
    }
    none!(ntfs exfat);
}

use disk::{Event, Rng, Scratch};
use fs::{block, fat, vfs::{BlockDevice, FileSystem, FileType, VFS}};
use std::{collections::BTreeSet, fs::OpenOptions, process::{exit, Command}, rc::Rc, sync::{atomic::Ordering, Arc, Mutex}, time::Instant};
use work::{Node, Tree, Work};

fn tree_of(list: &dyn Fn(&str) -> Vec<(String, bool)>, read: &dyn Fn(&str) -> Vec<u8>) -> Tree {
    let mut out = Tree::new();
    let mut todo = vec![String::new()];
    while let Some(d) = todo.pop() {
        for (name, is_dir) in list(if d.is_empty() { "/" } else { &d }) {
            let p = format!("{d}/{name}");
            if is_dir {
                todo.push(p.clone());
                out.insert(p, Node::Dir);
            } else {
                let data = read(&p);
                let id = out.len();
                out.insert(p, Node::File(id, Rc::new(data)));
            }
        }
    }
    out
}

pub fn read_tree_vfs() -> Tree {
    tree_of(
        &|d| VFS.list_dir(d).expect("list").into_iter().map(|e| (e.name, e.file_type == FileType::Directory)).collect(),
        &|p| VFS.read_file(p).expect("read"),
    )
}

/// None if something listed can't be read.
fn read_tree(f: &dyn FileSystem, dev: &dyn BlockDevice) -> Option<Tree> {
    let bad = std::cell::Cell::new(false);
    let t = tree_of(
        &|d| match f.list_dir(dev, d) {
            Ok(l) => l.into_iter().map(|e| (e.name, e.file_type == FileType::Directory)).collect(),
            Err(_) => { bad.set(true); Vec::new() }
        },
        &|p| f.read_file(dev, p).unwrap_or_else(|_| { bad.set(true); Vec::new() }),
    );
    (!bad.get()).then_some(t)
}

/// Does `got` equal the tree after operation `j`? Files written in place
/// between `lo` and `hi` may mix their versions, whole sectors at a time.
fn same(w: &Work, got: &Tree, j: usize, lo: usize, hi: usize) -> Result<(), String> {
    let want = &w.after[j];
    if let Some(p) = got.keys().find(|p| !want.contains_key(*p)) {
        return Err(format!("{p} shouldn't be there"));
    }
    for (p, x) in want {
        let Some(g) = got.get(p) else { return Err(format!("{p} is missing")) };
        match (x, g) {
            (Node::Dir, Node::Dir) => {}
            (Node::File(id, a), Node::File(_, b)) if a.len() == b.len() => {
                if a == b {
                    continue;
                }
                if !w.loose.iter().any(|&(f, op)| f == *id && op > lo && op <= hi) {
                    return Err(format!("{p} ({} bytes) has the wrong contents", a.len()));
                }
                let versions: Vec<&Rc<Vec<u8>>> = (lo..=hi).flat_map(|k| w.after[k].values()).filter_map(|x| match x { Node::File(f, d) if f == id => Some(d), _ => None }).collect();
                for (i, s) in b.chunks(512).enumerate() {
// Past a version's end its last cluster holds zeros,
                    // or what a longer version left there.
                    let known = versions.iter().any(|v| {
                        let x = &v[(i * 512).min(v.len())..(i * 512 + s.len()).min(v.len())];
                        x == &s[..x.len()] && (x.len()..s.len()).all(|k| s[k] == 0 || versions.iter().any(|v| v.get(i * 512 + k) == Some(&s[k])))
                    });
                    if !known {
                        return Err(format!("{p}: sector {i} is from no version of it"));
                    }
                }
            }
            (Node::File(_, a), Node::File(_, b)) => return Err(format!("{p} has {} bytes, not {}", b.len(), a.len())),
            _ => return Err(format!("{p} is of the wrong kind")),
        }
    }
    Ok(())
}

fn fsck(image: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new("fsck.fat").args(args).arg(image).output().expect("fsck.fat (dosfstools)");
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    // Volumes made by tools/mkdisk.py have a label in the boot sector alone:
    // not damage, and always so.
    let label = ["Label in boot sector is", "  Auto-removing label", "Leaving filesystem unchanged."];
    // Nor is a free count that says "unknown", as before the journal.
    let unknown = !cfg!(has_journal) && text.contains("Free cluster summary uninitialized");
    // Nor, in itself, is a short name of mostly non-ASCII letters: fsck.fat
    // calls one with more than six odd characters (and no long name) suspicious. The kernel's
    // check doesn't rename those: they are what people's files are called.
    let mut lines: Vec<&str> = text.lines().collect();
    while let Some(i) = lines.iter().position(|l| l.contains("Bad short file name (") && l.matches('\\').count() > 5) {
        lines.drain(i.saturating_sub(1)..(i + 3).min(lines.len()));
    }
    let foreign = lines.len() != text.lines().count();
    let left: Vec<&str> = lines
        .into_iter()
        .filter(|l| !l.is_empty() && !label.iter().any(|x| l.starts_with(x)) && !(unknown && l.starts_with("Free cluster summary uninit")))
        .collect();
    // Without a problem it prints its version and one line of counts.
    let labelled = text.contains(label[0]);
    if left.len() == 2 && (out.status.success() || labelled || unknown || foreign) { Ok(()) } else { Err(text) }
}

/// Open the volume as a start does. (the driver, whether the check had to repair)
fn start(dev: &Scratch) -> Option<(Box<dyn FileSystem>, Option<String>)> {
    let (f, _) = fat::detect(dev)?;
    #[cfg(has_journal)]
    let told = f.prepare(dev);
    #[cfg(not(has_journal))]
    let told = None;
    Some((f, told))
}

fn close(f: &dyn FileSystem, dev: &Scratch) -> bool {
    #[cfg(has_journal)]
    return f.settle(dev).is_ok();
    #[cfg(not(has_journal))]
    { let _ = (f, dev); true }
}

struct Args(Vec<String>);
impl Args {
    fn flag(&self, n: &str) -> bool { self.0.iter().any(|a| a == n) }
    fn get(&self, n: &str) -> Option<&str> { self.0.iter().position(|a| a == n).and_then(|i| self.0.get(i + 1)).map(|s| s.as_str()) }
    fn num(&self, n: &str, or: usize) -> usize { self.get(n).map_or(or, |v| v.parse().expect(n)) }
}

fn open(path: &str) -> std::fs::File {
    OpenOptions::new().read(true).write(true).open(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Run the workload on a copy of the image; what the drive was told, and
/// where the first event after the volume was first prepared is.
fn record(image: &str, a: &Args) -> (Vec<Event>, Work, usize) {
    let tmp = format!("{image}.run{}", std::process::id());
    std::fs::copy(image, &tmp).unwrap();
    let log: disk::Log = Arc::new(Mutex::new(Vec::new()));
    let file = open(&tmp);
    let sectors = file.metadata().unwrap().len() / 512;
    security::policy::PERFORMANCE.store(a.flag("--perf"), Ordering::Relaxed);
    let d = block::Disk::new(Box::new(disk::Recorder { file, log: log.clone() }), "d0".into(), sectors);
    block::mount_disk(d);
    block::choose_root();
    assert!(block::root_mounted(), "the image has no VEILOS volume");
    if a.flag("--tight") {
        // Part of making the volume: not cut (`sim`).
        let free = VFS.free_bytes("/").unwrap() as usize;
        VFS.write_file("/KEEP3.BIN", &vec![7; free - 150_000]).unwrap();
    }
    let _ = block::flush_all();
    let ready = log.lock().unwrap().len();
    let mut w = work::run(&log, a.num("--seed", 1) as u64, a.num("--ops", 150), a.flag("--big"), a.flag("--full"), a.flag("--tight"));
    w.unjournaled = a.flag("--unjournaled");
    let _ = std::fs::remove_file(&tmp);
    (std::mem::take(&mut *log.lock().unwrap()), w, ready)
}

fn sim(image: &str, a: &Args) -> i32 {
    let t0 = Instant::now();
    let (events, w, ready) = record(image, a);
    let (part, parts) = a.get("--part").map_or((0, 1), |p| { let (i, n) = p.split_once('/').unwrap(); (i.parse().unwrap(), n.parse::<usize>().unwrap()) });
    let every = a.num("--every", 1);
    let samples = a.num("--samples", 2);
    let perf = a.flag("--perf");
    let tmp = format!("{image}.cut{}", std::process::id());
    std::fs::copy(image, &tmp).unwrap();
    let dev = Scratch::new(open(&tmp), 0);
    let mut rng = Rng(0xC0FF_EE00 + part as u64 + 1);

    let (mut tried, mut nested, mut failed, mut point) = (0usize, 0usize, 0usize, 0usize);
    let (mut lo, mut hi, mut logged) = (0, 0, 0);
    // Written since the last flush: (event, sector, data), a sector each.
    let mut loose: Vec<(u64, &[u8])> = Vec::new();
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
    for (at, e) in events.iter().enumerate() {
        match e {
            Event::Begin(n) => { hi = *n; continue; }
            Event::Logged(n) => { logged = *n; continue; }
            Event::Durable(n) => { lo = *n; continue; }
            Event::Flush => {
                // On the medium now, and for good.
                for (lba, s) in loose.drain(..) {
                    std::os::unix::fs::FileExt::write_all_at(&dev.file, s, lba * 512).unwrap();
                }
            }
            Event::Write(lba, data) => loose.extend(data.chunks(512).enumerate().map(|(i, s)| (lba + i as u64, s))),
        }
        point += 1;
        if point % (parts * every) != part * every || (a.flag("--tight") && at < ready) {
            continue;
        }
        for variant in 0..2 + samples {
            // Nothing of the loose, all of it, or some in any order (one
            // sector written twice: the later or the earlier may have made it).
            let mark = dev.mark();
            let mut order: Vec<usize> = (0..loose.len()).collect();
            match variant {
                0 => order.clear(),
                1 => {}
                _ => {
                    if loose.len() < 2 { continue; }
                    let keep = 1 + rng.below(99);
                    order.retain(|_| rng.below(100) < keep);
                    for i in (1..order.len()).rev() { order.swap(i, rng.below(i + 1)); }
                }
            }
            if variant == 1 && loose.is_empty() { continue; }
            for i in order { dev.put(loose[i].0, loose[i].1); }
            // Everything the drive was given got there: in Security Mode
            // that is every operation that returned.
            let least = if variant == 1 && !perf { lo.max(logged) } else { lo };
            tried += 1;
            let cut = dev.mark();
            let mut r = check(&dev, &tmp, &w, least, hi, at >= ready);
            // And a cut while the recovery itself was writing: the same
            // state again, what the recovery had flushed, and any part of
            // what it wrote after.
            let writes = dev.take_log();
            if r.is_ok() && !writes.is_empty() && rng.below(4) == 0 {
                nested += 1;
                dev.undo_to(cut);
                let stop = rng.below(writes.len() + 1);
                let flushed = writes[..stop].iter().rposition(|e| matches!(e, Event::Flush)).unwrap_or(0);
                for (i, e) in writes[..stop].iter().enumerate() {
                    if let Event::Write(lba, d) = e {
                        for (k, s) in d.chunks(512).enumerate() {
                            if i < flushed || rng.below(2) == 0 { dev.put(lba + k as u64, s); }
                        }
                    }
                }
                let kept = dev.mark();
                r = check(&dev, &tmp, &w, least, hi, at >= ready).map_err(|e| format!("cut again during recovery: {e}"));
                if r.is_err() && a.flag("--trace") {
                    let show = |e: &Event| match e { Event::Write(l, d) => format!("w{l}+{}{}", d.len() / 512, if d.len() == 512 && d[..8] == *b"VEILJNL1" { format!(" header gen {} epoch {} clean {}", d[8], d[16], d[28]) } else if d[..8] == *b"VEILREC1" { format!(" record epoch {} seq {}", d[8], d[16]) } else { String::new() }), _ => "flush".into() };
                    std::println!("in flight: {:?}", loose.iter().map(|x| x.0).collect::<Vec<_>>());
                    for (i, e) in writes.iter().enumerate() { std::println!("  recovery {i} {}{}", show(e), if i == stop { "  <- cut here" } else { "" }); }
                    std::println!("flushed {flushed} stop {stop}");
                    dev.undo_to(kept);
                    shims::QUIET.store(false, Ordering::Relaxed);
                    let _ = check(&dev, &tmp, &w, least, hi, true);
                    shims::QUIET.store(true, Ordering::Relaxed);
                }
                dev.take_log();
            }
            dev.undo_to(mark);
            if let Err(e) = r {
                failed += 1;
                let kind: String = e.lines().next().unwrap_or("").chars().filter(|c| !c.is_ascii_digit()).take(60).collect();
                *kinds.entry(kind).or_default() += 1;
                if failed <= a.num("--show", 3) {
                    std::println!("FAILED: event {at} of {} ({}), variant {variant}, operation {hi} \"{}\", durable up to {lo}:\n{e}", events.len(), if at < ready { "preparing" } else { "running" }, w.names[hi]);
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    if failed > 0 {
        std::println!("{kinds:#?}");
    }
    std::println!(
        "{} seed {} part {part}/{parts}{}{}: {} operations ({} refused), {} writes and flushes; {tried} cuts and {nested} during recovery, {failed} failed ({:.0} s)",
        if perf { "performance" } else { "security   " }, a.num("--seed", 1),
        if a.flag("--big") { " big" } else { "" }, if a.flag("--full") { " full" } else if a.flag("--tight") { " tight" } else { "" },
        w.after.len() - 1, w.errors, events.iter().filter(|e| matches!(e, Event::Write(..) | Event::Flush)).count(), t0.elapsed().as_secs_f32()
    );
    (failed > 0) as i32
}

/// Start from what a cut left, and look at everything.
fn check(dev: &Scratch, image: &str, w: &Work, lo: usize, hi: usize, journaled: bool) -> Result<(), String> {
    dev.take_log();
    let (f, told) = start(dev).ok_or("not a FAT volume any more")?;
    if let (Some(t), true) = (&told, journaled && !w.unjournaled) {
        return Err(format!("the journal wasn't enough: {t}"));
    }
    let got = read_tree(&*f, dev);
    if !close(&*f, dev) {
        return Err("couldn't be closed".into());
    }
    fsck(image, &["-n"]).map_err(|e| format!("fsck.fat: {e}"))?;
    let got = got.ok_or("something listed can't be read")?;
    let mut why = String::new();
    if w.unjournaled {
        return Ok(());
    }
    for j in (lo..=hi).rev() {
        match same(w, &got, j, lo, hi) {
            Ok(()) => return Ok(()),
            Err(e) => why += &format!("  not as after operation {j} ({}): {e}\n", w.names[j]),
        }
    }
    Err(format!("the tree is that of no operation from {lo} to {hi}:\n{why}"))
}

/// Random damage of the metadata, then a start: fsck.fat must find nothing
/// left, and a second start nothing more to repair.
#[cfg(has_journal)]
fn damage(image: &str, a: &Args) -> i32 {
    let tmp = format!("{image}.dmg{}", std::process::id());
    std::fs::copy(image, &tmp).unwrap();
    let file = open(&tmp);
    let mut boot = [0u8; 512];
    std::os::unix::fs::FileExt::read_exact_at(&file, &mut boot, 0).unwrap();
    let word = |o: usize| u16::from_le_bytes([boot[o], boot[o + 1]]) as u64;
    let (reserved, fats, root) = (word(14), boot[16] as u64, word(17) * 32 / 512);
    let spf = if word(22) != 0 { word(22) } else { u32::from_le_bytes(boot[36..40].try_into().unwrap()) as u64 };
    let spc = boot[13] as u64;
    let width = if word(22) != 0 { 2 } else { 4 };
    let data = reserved + fats * spf + root;
    let dev = Scratch::new(file, 0);
    let mut rng = Rng(a.num("--seed", 1) as u64 * 77 + 5);
    let (mut failed, mut found) = (0, 0);
    let rounds = a.num("--rounds", 300);
    // Directory clusters, by the driver itself, on the sound image.
    let (f, _) = fat::detect(&dev).unwrap();
    let mut dirs: Vec<u64> = if width == 2 { (reserved + fats * spf..data).collect() } else { (0..spc).map(|i| data + i).collect() };
    let mut todo = vec![String::from("/")];
    let mut used = BTreeSet::new();
    while let Some(d) = todo.pop() {
        for e in f.list_dir(&dev, &d).unwrap() {
            used.insert(e.cluster as u64);
            if e.file_type == FileType::Directory {
                dirs.extend((0..spc).map(|i| data + (e.cluster as u64 - 2) * spc + i));
                todo.push(format!("{}/{}", d.trim_end_matches('/'), e.name));
            }
        }
    }
    let used: Vec<u64> = used.into_iter().filter(|&c| c >= 2).collect();
    // The mark that says it was not closed cleanly, in every copy.
    let dirty = |dev: &Scratch| {
        for k in 0..fats {
            let mut s = [0u8; 512];
            dev.read_sectors(reserved + k * spf, 1, s.as_mut_ptr() as u64);
            s[width as usize * 2 - 1] &= if width == 2 { 0x7F } else { 0xF7 };
            dev.put(reserved + k * spf, &s);
        }
    };
    for round in 0..rounds {
        let mark = dev.mark();
        let mut did = Vec::new();
        for _ in 0..1 + rng.below(4) {
            let mut s = vec![0u8; 512];
            match rng.below(6) {
                // An entry of the FAT, in one copy or both.
                0..=2 => {
                    let c = used[rng.below(used.len())] + rng.below(3) as u64;
                    let v = match rng.below(4) { 0 => 0, 1 => used[rng.below(used.len())], 2 => rng.next() & 0x0FFF_FFFF, _ => 0x0FFF_FFFF };
                    let lba = reserved + c * width / 512;
                    for k in 0..if rng.below(3) == 0 { 1 } else { fats } {
                        dev.read_sectors(lba + k * spf, 1, s.as_mut_ptr() as u64);
                        let o = (c * width % 512) as usize;
                        s[o..o + width as usize].copy_from_slice(&v.to_le_bytes()[..width as usize]);
                        dev.put(lba + k * spf, &s);
                    }
                    did.push(format!("FAT entry {c} = {v:#x}"));
                }
                // A few bytes of a directory.
                3 | 4 => {
                    let lba = dirs[rng.below(dirs.len())];
                    dev.read_sectors(lba, 1, s.as_mut_ptr() as u64);
                    let o = rng.below(16) * 32 + [0, 11, 26, 28, rng.below(32)][rng.below(5)];
                    s[o] = rng.next() as u8;
                    dev.put(lba, &s);
                    did.push(format!("sector {lba} byte {o} = {:#x}", s[o]));
                }
                // A whole directory sector that never made it.
                _ => {
                    let lba = dirs[rng.below(dirs.len())];
                    let junk = rng.below(2) == 0;
                    s.fill_with(|| if junk { rng.next() as u8 } else { 0 });
                    dev.put(lba, &s);
                    did.push(format!("sector {lba} {}", if junk { "junk" } else { "zeros" }));
                }
            }
        }
        // As if it had not been closed cleanly.
        dirty(&dev);
        let r = (|| {
            let (f, told) = start(&dev).ok_or("not a FAT volume any more")?;
            found += told.is_some() as usize;
            read_tree(&*f, &dev).ok_or("something listed can't be read")?;
            if !close(&*f, &dev) { return Err("couldn't be closed".into()); }
            fsck(&tmp, &["-n"]).map_err(|e| format!("fsck.fat: {e}"))?;
            dirty(&dev);
            match start(&dev).ok_or("gone")?.1 { None => Ok(()), Some(t) => Err(format!("a second check still found: {t}")) }
        })();
        dev.undo_to(mark);
        if let Err(e) = r {
            let e: String = e;
            failed += 1;
            if failed <= a.num("--show", 5) { std::println!("FAILED: round {round}, {did:?}:\n{e}"); }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::println!("damage seed {}: {rounds} rounds, {found} needed repair, {failed} failed", a.num("--seed", 1));
    (failed > 0) as i32
}

fn main() {
    let a = Args(std::env::args().skip(1).collect());
    let (Some(cmd), Some(image)) = (a.0.first(), a.0.get(1)) else {
        eprintln!("fscrash sim|damage|recover|count IMAGE ... (see src/main.rs)");
        exit(2)
    };
    shims::QUIET.store(!a.flag("--verbose"), Ordering::Relaxed);
    exit(match cmd.as_str() {
        "sim" => sim(image, &a),
        #[cfg(has_journal)]
        "damage" => damage(image, &a),
        #[cfg(has_journal)]
        "fuzz" => fuzz::run(image, &a),
        #[cfg(has_journal)]
        "log" => logtest::run(image, a.num("--seed", 1) as u64, a.num("--samples", 40)),
        #[cfg(has_journal)]
        "replay" => replay::run(image, &a.0[2], &a),
        "recover" => {
            shims::QUIET.store(a.flag("--quiet"), Ordering::Relaxed);
            let dev = Scratch::new(open(image), a.num("--at", 0) as u64);
            let Some((f, told)) = start(&dev) else { std::println!("no FAT volume there"); exit(1) };
            let tree = read_tree(&*f, &dev);
            if a.flag("--tree") {
                for (p, x) in tree.iter().flatten() {
                    match x { Node::Dir => std::println!("{p}/"), Node::File(_, d) => std::println!("{p} {}", d.len()) }
                }
            }
            #[cfg(has_journal)]
            if let Err(e) = replay::torn(&*f, &dev) { std::println!("{e}"); exit(1); }
            let closed = close(&*f, &dev);
            std::println!("recovered: repaired {}, readable {}, closed {closed}", told.is_some(), tree.is_some());
            // 3: consistent, but only thanks to the check.
            if tree.is_none() || !closed { 1 } else if told.is_some() { 3 } else { 0 }
        }
        "count" => {
            let (events, w, ready) = record(image, &a);
            let (mut n, mut s, mut f) = (0, 0, 0);
            for e in &events[ready..] {
                match e { Event::Write(_, d) => { n += 1; s += d.len() / 512 } Event::Flush => f += 1, _ => {} }
            }
            std::println!("{} operations: {n} writes of {s} sectors, {f} flushes", w.after.len() - 1);
            0
        }
        _ => { eprintln!("unknown command"); 2 }
    });
}
