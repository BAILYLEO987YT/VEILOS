//! Cuts on what the whole kernel told a real (QEMU) drive: a log of its
//! writes and flushes from QEMU's blklogwrites (the format of Linux's
//! dm-log-writes), taken by qemu.py while fs/crash_test.rs works the volume.
//! There is no list of operations here, so instead of the exact tree it asks:
//! did the journal alone make it whole, does fsck.fat agree, and is every
//! file with a checksum in it whole.

use crate::{close, disk::{Event, Rng, Scratch}, fs::vfs::{BlockDevice, FileSystem}, fsck, read_tree, start, work::Node, Args};
use std::os::unix::fs::FileExt;

/// Whole files as crash_test.rs writes them say what they hold.
pub fn torn(f: &dyn FileSystem, dev: &dyn BlockDevice) -> Result<usize, String> {
    let tree = read_tree(f, dev).ok_or("something listed can't be read")?;
    let mut good = 0;
    for (p, x) in &tree {
        let Node::File(_, d) = x else { continue };
        if p.starts_with("/crash/") && !p.ends_with("append.log") {
            let whole = d.len() >= 24 && d[..8] == *b"VEILTEST" && u64::from_le_bytes(d[8..16].try_into().unwrap()) == d.len() as u64 && {
                let sum = d[24..].iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
                sum == u64::from_le_bytes(d[16..24].try_into().unwrap())
            };
            if !whole { return Err(format!("{p} ({} bytes) is neither its old nor its new contents", d.len())); }
            good += 1;
        } else if p.ends_with("append.log") && d.iter().any(|&b| b != b'x') {
            return Err(format!("{p} holds what nobody wrote to it"));
        }
    }
    Ok(good)
}

fn read_log(path: &str) -> Vec<Event> {
    let f = std::fs::File::open(path).unwrap();
    let mut b = [0u8; 32];
    f.read_exact_at(&mut b, 0).unwrap();
    assert_eq!(u64::from_le_bytes(b[..8].try_into().unwrap()), 0x6a73_6677_7368_72, "not a blklogwrites log");
    let ss = u32::from_le_bytes(b[24..28].try_into().unwrap()) as u64;
    let mut out = Vec::new();
    // Not the superblock's count: it is written now and then only.
    let mut at = ss;
    while f.read_exact_at(&mut b, at).is_ok() {
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        let (sector, n, flags) = (w(0), w(1), w(2));
        at += ss;
        if n == 0 && flags == 0 { break; }
        // The flush comes before the write it is on.
        if flags & 1 != 0 { out.push(Event::Flush); }
        if n > 0 && flags & 4 == 0 {
            let mut d = vec![0u8; (n * ss) as usize];
            if f.read_exact_at(&mut d, at).is_err() { break; }
            at += n * ss;
            out.push(Event::Write(sector * ss / 512, d));
            if flags & 2 != 0 { out.push(Event::Flush); }
        }
    }
    out
}

pub fn run(image: &str, log: &str, a: &Args) -> i32 {
    let events = read_log(log);
    let (part, parts) = a.get("--part").map_or((0, 1), |p| { let (i, n) = p.split_once('/').unwrap(); (i.parse().unwrap(), n.parse::<usize>().unwrap()) });
    let points = a.num("--points", 200);
    let tmp = format!("{image}.rep{}", std::process::id());
    let ok = std::process::Command::new("cp").args(["--sparse=always", image, &tmp]).status().unwrap().success();
    assert!(ok);
    let dev = Scratch::new(crate::open(&tmp), 0);
    let mut rng = Rng(part as u64 * 31 + 7);
    // From when the journal is there: the first header is in the log.
    let ready = events.iter().position(|e| matches!(e, Event::Write(_, d) if d.len() == 512 && d[..8] == *b"VEILJNL1")).expect("no journal was made");
    let ready = ready + events[ready..].iter().position(|e| matches!(e, Event::Flush)).unwrap() + 1;
    // And its file has a name: a few writes on.
    let ready = ready + events[ready..].iter().enumerate().filter(|(_, e)| matches!(e, Event::Flush)).nth(2).map_or(0, |(i, _)| i);
    let every = ((events.len() - ready) / points).max(1);
    let (mut tried, mut failed, mut files, mut flushes) = (0, 0, 0, 0);
    let mut loose: Vec<(u64, &[u8])> = Vec::new();
    for (at, e) in events.iter().enumerate() {
        match e {
            Event::Flush => { flushes += 1; for (l, s) in loose.drain(..) { dev.file.write_all_at(s, l * 512).unwrap(); } }
            Event::Write(l, d) => loose.extend(d.chunks(512).enumerate().map(|(i, s)| (l + i as u64, s))),
            _ => {}
        }
        if at < ready || at % (every * parts) != part * every { continue; }
        for variant in 0..3 {
            if variant > 0 && loose.is_empty() { continue; }
            let mark = dev.mark();
            let keep = [0, 100, 1 + rng.below(99)][variant];
            for (l, s) in &loose { if rng.below(100) < keep { dev.put(*l, s); } }
            tried += 1;
            let r = (|| {
                let (f, told) = start(&dev).ok_or("not a FAT volume any more")?;
                if let Some(t) = told { return Err(format!("the journal wasn't enough: {t}")); }
                files += torn(&*f, &dev)?;
                if !close(&*f, &dev) { return Err("couldn't be closed".into()); }
                fsck(&tmp, &["-n"])
            })();
            dev.take_log();
            dev.undo_to(mark);
            if let Err(e) = r {
                failed += 1;
                if failed <= 3 { std::println!("FAILED: event {at} of {}, variant {variant}: {e}", events.len()); }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::println!("part {part}/{parts}: {} writes and {flushes} flushes; {tried} cuts, {files} whole files read, {failed} failed", events.len() - flushes);
    (failed > 0) as i32
}
