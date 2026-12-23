//! The journal alone (journal.rs), on a blank disk: random records, flushes
//! and checkpoints, cut everywhere with many orders of what was in flight.
//! What it opens to must be the sectors as they were after one of the
//! records, no older than the last one made durable. Quick, as no volume has
//! to be judged, so it reaches the rare orders `sim` hardly sees: a new
//! header lost while part of the next record landed, for one.

use crate::{disk::{Event, Rng, Scratch}, fs::journal::{FatArea, Journal, SECTOR}};
use std::{collections::BTreeMap, os::unix::fs::FileExt};

const HOMES: usize = 24;
/// A sector of a "FAT" with two copies is at 0.. and 100..; others at 200...
const FAT: FatArea = FatArea { start: 0, sectors: 100, copies: 2 };
fn home(i: usize) -> u64 {
    if i % 2 == 0 { i as u64 } else { 200 + i as u64 }
}

pub fn run(dir: &str, seed: u64, samples: usize) -> i32 {
    let path = format!("{dir}/fscrash-log.{}", std::process::id());
    let make = || {
        let f = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        f.set_len(2048 * 512).unwrap();
        f
    };
    let map: Vec<u64> = (1000..1512).collect();
    let mut rng = Rng(seed * 2 + 1);

    // One run, recorded.
    let dev = Scratch::new(make(), 0);
    let mut j = Journal::create(&dev, map.clone(), FAT).unwrap();
    let made = dev.take_log();
    let mut now = [0u32; HOMES];
    let mut states = vec![now];
    let mut events: Vec<Event> = Vec::new();
    for n in 1..=150u32 {
        let mut staged = BTreeMap::new();
        // Now and then a record so large that the log is soon full.
        let count = if rng.below(8) == 0 { HOMES } else { 1 + rng.below(6) };
        for _ in 0..count {
            let i = rng.below(HOMES);
            now[i] = n * 100 + i as u32;
            let mut s = Box::new([0u8; SECTOR]);
            s[..4].copy_from_slice(&now[i].to_le_bytes());
            staged.insert(home(i), s);
        }
        events.push(Event::Begin(n as usize));
        states.push(now);
        j.add(&dev, staged, &[]).unwrap();
        let durable = match rng.below(12) {
            0..=8 => j.commit(&dev).map(|_| false),
            9 | 10 => j.make_durable(&dev).map(|_| true),
            _ => j.checkpoint(&dev).map(|_| true),
        }.unwrap();
        events.extend(dev.take_log());
        if durable { events.push(Event::Durable(n as usize)); }
    }

    // And cut.
    let file = make();
    for e in &made { if let Event::Write(l, d) = e { file.write_all_at(d, l * 512).unwrap(); } }
    let dev = Scratch::new(file, 0);
    let (mut lo, mut hi, mut tried, mut failed) = (0, 0, 0u32, 0);
    let mut loose: Vec<(u64, &[u8])> = Vec::new();
    for (at, e) in events.iter().enumerate() {
        match e {
            Event::Begin(n) => { hi = *n; continue; }
            Event::Durable(n) => { lo = *n; continue; }
            Event::Logged(_) => continue,
            Event::Flush => for (l, s) in loose.drain(..) { dev.file.write_all_at(s, l * 512).unwrap(); },
            Event::Write(l, d) => loose.extend(d.chunks(512).enumerate().map(|(i, s)| (l + i as u64, s))),
        }
        for _ in 0..if loose.is_empty() { 1 } else { samples } {
            let mark = dev.mark();
            // Whole writes lost as well as single sectors.
            let keep = rng.below(101);
            let lost = rng.below(loose.len() + 1);
            let upto = rng.below(loose.len() + 1);
            for (i, (l, s)) in loose.iter().enumerate() {
                if (i < lost || i >= upto) && rng.below(100) < keep { dev.put(*l, s); }
            }
            tried += 1;
            let mut why = String::new();
            // Open it, finish the recovery, go on writing as a start does,
            // and open it again: exactly that must be there. (A record the
            // cut had left behind a lost one must not come back.)
            let mut allowed = states[lo..=hi].to_vec();
            for pass in 0..3 {
                match Journal::open(&dev, map.clone(), FAT) {
                    Ok(mut j) => {
                        let mut got = [0u32; HOMES];
                        for i in 0..HOMES {
                            let s = j.get(home(i)).copied().unwrap_or_else(|| {
                                let mut b = [0u8; SECTOR];
                                dev.file.read_exact_at(&mut b, home(i) * 512).unwrap();
                                b
                            });
                            got[i] = u32::from_le_bytes(s[..4].try_into().unwrap());
                        }
                        if !allowed.contains(&got) { why = format!("pass {pass}: no state it may have"); break; }
                        j.checkpoint(&dev).unwrap();
                        for i in (0..HOMES).step_by(2) {
                            let mut two = [[0u8; SECTOR]; 2];
                            for (k, b) in two.iter_mut().enumerate() { dev.file.read_exact_at(b, (home(i) + k as u64 * 100) * 512).unwrap(); }
                            if two[0] != two[1] { why = format!("pass {pass}: the copies differ"); }
                        }
                        let mut staged = BTreeMap::new();
                        for _ in 0..1 + rng.below(6) {
                            let i = rng.below(HOMES);
                            got[i] = 1_000_000 + tried * 10 + pass;
                            let mut s = Box::new([0u8; SECTOR]);
                            s[..4].copy_from_slice(&got[i].to_le_bytes());
                            staged.insert(home(i), s);
                        }
                        j.add(&dev, staged, &[]).unwrap();
                        j.make_durable(&dev).unwrap();
                        allowed = vec![got];
                    }
                    Err(e) => { why = format!("pass {pass}: {e:?}"); break; }
                }
            }
            dev.undo_to(mark);
            dev.take_log();
            if !why.is_empty() {
                failed += 1;
                if failed <= 3 { std::println!("FAILED: event {at}, {} sectors in flight: {why}", loose.len()); }
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    std::println!("journal alone, seed {seed}: 150 records, {tried} cuts, {failed} failed");
    (failed > 0) as i32
}
