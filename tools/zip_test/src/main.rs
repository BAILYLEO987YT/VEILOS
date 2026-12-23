//! The kernel's zip code (src/sys/archive), built for the host and tested
//! there: run.sh has other programs read what it makes and make what it
//! reads.
//!
//!   list ARCHIVE              its files
//!   test ARCHIVE              unpack everything, keeping nothing
//!   extract ARCHIVE DIR       into DIR
//!   create ARCHIVE DIR        everything in DIR
//!   fuzz ROUNDS ARCHIVE...    damage them at random: errors, never panics
//!   deflate ROUNDS            random data through deflate and inflate
//!   times                     dates there and back

extern crate alloc;

#[path = "../../../src/sys/archive/mod.rs"]
#[allow(dead_code)]
mod archive;

use archive::read::{Archive, Failed, Source, Spans};
use archive::write::{Stamp, Writer};
use archive::{Time, UNIX_EPOCH, from_dos, names, to_dos};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

struct Disk(File);
impl Source for Disk {
    fn size(&self) -> u64 {
        self.0.metadata().unwrap().len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        self.0.read_at(buf, off).ok()
    }
}

struct Bytes(Vec<u8>);
impl Source for Bytes {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        let at = (off as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - at);
        buf[..n].copy_from_slice(&self.0[at..at + n]);
        Some(n)
    }
}

/// Go through an archive as the kernel does. Every problem is a line of the
/// result. `into`: where to put the files, else they're only checked.
fn go(src: &dyn Source, into: Option<&Path>, list: bool, limit: u64) -> Vec<String> {
    let mut bad = Vec::new();
    let a = match Archive::open(src) {
        Ok(a) => a,
        Err(e) => return vec![format!("archive {}", e.text())],
    };
    let mut spans = Spans::default();
    let mut entries = Vec::new();
    for e in a.entries() {
        match e {
            Ok(e) => {
                spans.add(&e).unwrap();
                entries.push(e);
            }
            Err(e) => return vec![format!("archive {}", e.text())],
        }
    }
    if let Err(e) = spans.check() {
        return vec![format!("archive {}", e.text())];
    }
    for e in &entries {
        if let Err(f) = names::safe_path(&e.name) {
            return vec![format!("archive {:?} {:?}", f, e.name)];
        }
    }
    let mut total = 0;
    for e in &entries {
        let path = names::safe_path(&e.name).unwrap();
        if list {
            println!("{:>12} {:>12} {:?} {:?}{}", e.size, e.packed, e.time, e.name, if path.changed { " *" } else { "" });
            continue;
        }
        let dest = into.map(|d| d.join(path.parts.join("/")));
        if e.is_dir {
            if let Some(d) = &dest {
                fs::create_dir_all(d).unwrap();
            }
            continue;
        }
        total += e.size;
        if total > limit {
            break;
        }
        let mut out = dest.as_ref().map(|d| {
            fs::create_dir_all(d.parent().unwrap()).unwrap();
            File::create(d).unwrap()
        });
        let mut size = 0u64;
        let r = a.unpack(e, &mut |b: &[u8]| {
            size += b.len() as u64;
            assert!(size <= e.size, "more than it said");
            if let Some(f) = &mut out {
                f.write_all(b).unwrap();
            }
            Ok::<(), ()>(())
        });
        match r {
            Ok(()) => {}
            Err(Failed::Archive(why)) => {
                bad.push(format!("{} {}", e.name, why.text()));
                if let Some(d) = &dest {
                    fs::remove_file(d).unwrap();
                }
            }
            Err(Failed::Out(())) => unreachable!(),
        }
        if let (Some(f), Time::Utc(t)) = (&out, e.time) {
            if t >= UNIX_EPOCH {
                let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs((t - UNIX_EPOCH) as u64);
                f.set_modified(when).unwrap();
            }
        }
    }
    bad
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut l: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    l.sort();
    for p in l {
        out.push(p.clone());
        if p.is_dir() {
            walk(&p, out);
        }
    }
}

fn create(archive: &str, dir: &Path) {
    let f = File::create(archive).unwrap();
    let mut out = |at: u64, b: &[u8]| f.write_all_at(b, at);
    let mut w = Writer::new(&mut out);
    let mut all = Vec::new();
    walk(dir, &mut all);
    let ok = |r: Result<(), archive::write::Failed<std::io::Error>>| assert!(r.is_ok());
    for (k, p) in all.iter().enumerate() {
        let m = fs::metadata(p).unwrap();
        let utc = m.mtime() + UNIX_EPOCH;
        let stamp = Stamp { dos: to_dos(utc), utc };
        let name = p.strip_prefix(dir).unwrap().to_str().unwrap();
        if m.is_dir() {
            ok(w.start(&format!("{name}/"), stamp, 0));
            ok(w.end());
            continue;
        }
        let src = File::open(p).unwrap();
        let mut buf = vec![0u8; 256 * 1024];
        // Now and then a file that fails part way, to leave no trace.
        for failing in [k % 7 == 3, false] {
            ok(w.start(name, stamp, m.len()));
            let mut at = 0;
            loop {
                let n = src.read_at(&mut buf, at).unwrap();
                if n == 0 {
                    break;
                }
                ok(w.write(&buf[..n]));
                at += n as u64;
            }
            if failing {
                w.abandon();
            } else {
                ok(w.end());
                break;
            }
        }
    }
    let len = w.finish().ok().unwrap();
    f.set_len(len).unwrap();
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn fuzz(rounds: usize, files: &[String]) {
    let good: Vec<Vec<u8>> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    std::thread::scope(|s| {
        for t in 0..4u64 {
            let good = &good;
            s.spawn(move || {
                let mut r = Rng(0x1234_5678_9ABC_DEF1 ^ (t + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                let (mut refused, mut partly, mut fine) = (0, 0, 0);
                for _ in 0..rounds {
                    let mut b = good[r.below(good.len())].clone();
                    let changes = if r.below(3) == 0 { 1 + r.below(6) } else { 1 };
                    for _ in 0..changes {
                        if b.is_empty() {
                            break;
                        }
                        // The headers at the end are where most of the
                        // decisions are.
                        let len = b.len();
                        let at = if r.below(4) == 0 { len - 1 - r.below(len.min(400)) } else { r.below(len) };
                        match r.below(8) {
                            0 => b.truncate(at),
                            1 => b[at] ^= 1 << r.below(8),
                            2 => b[at] = r.next() as u8,
                            3 => b[at] = 0xFF,
                            4 => {
                                let n = r.below(8).min(len - at);
                                b[at..at + n].fill(0xFF);
                            }
                            5 => {
                                let n = r.below(8).min(len - at);
                                b[at..at + n].fill(0);
                            }
                            6 => {
                                let (from, n) = (r.below(len), r.below(64));
                                let n = n.min(len - at).min(len - from);
                                b.copy_within(from..from + n, at);
                            }
                            _ => {
                                b.drain(at..(at + r.below(40)).min(len));
                            }
                        }
                    }
                    match go(&Bytes(b), None, false, 4 << 20) {
                        l if l.is_empty() => fine += 1,
                        l if l[0].starts_with("archive ") => refused += 1,
                        _ => partly += 1,
                    }
                }
                println!("thread {t}: {refused} refused, {partly} with files refused, {fine} read");
            });
        }
    });
}

fn deflate(rounds: usize) {
    std::thread::scope(|s| {
        for t in 0..4u64 {
            s.spawn(move || {
                let mut r = Rng(99 + t);
                let mut d = archive::deflate::Deflater::new();
                for k in 0..rounds {
                    let n = match r.below(4) {
                        0 => r.below(400),
                        1 => 65536 * (1 + r.below(3)) + r.below(3) - 1,
                        _ => r.below(300_000),
                    };
                    let mut v: Vec<u8> = Vec::with_capacity(n);
                    let letters = 1 + r.below(if k % 3 == 0 { 256 } else { 12 });
                    while v.len() < n {
                        if r.below(3) == 0 && !v.is_empty() {
                            let dist = 1 + r.below(v.len().min(40_000));
                            for _ in 0..r.below(700).min(n - v.len()) {
                                v.push(v[v.len() - dist]);
                            }
                        } else {
                            for _ in 0..r.below(60).min(n - v.len()) {
                                v.push(r.below(letters) as u8);
                            }
                        }
                    }
                    d.reset();
                    let mut z = Vec::new();
                    let mut left = &v[..];
                    while !left.is_empty() {
                        let k = (1 + r.below(100_000)).min(left.len());
                        d.write(&left[..k], &mut z);
                        left = &left[k..];
                    }
                    d.finish(&mut z);
                    let mut at = 0;
                    let mut back = Vec::new();
                    let ok = archive::inflate::inflate::<()>(
                        &mut |b| {
                            let n = b.len().min(z.len() - at).min(1 + at % 977);
                            b[..n].copy_from_slice(&z[at..at + n]);
                            at += n;
                            Ok(n)
                        },
                        &mut |b| {
                            back.extend_from_slice(b);
                            Ok(())
                        },
                        v.len() as u64,
                    );
                    assert!(ok.is_ok() && back == v, "round {k}, {} bytes", v.len());
                }
            });
        }
    });
    println!("{} round trips", rounds * 4);
}

fn times() {
    for day in 0..=0xFFFFu16 {
        for time in [0, 0x5A3D, 0xBF7D] {
            if let Some(s) = from_dos(day, time) {
                // The 31st of a shorter month is the next one's 1st.
                if day & 31 <= 28 {
                    assert_eq!(to_dos(s), (day, time));
                }
            }
        }
    }
    for v in [i64::MIN, 0, 1, UNIX_EPOCH, i64::MAX] {
        to_dos(v);
    }
    println!("dates: right");
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| a.get(i).expect("see the top of main.rs").as_str();
    let disk = || Disk(File::open(arg(1)).unwrap());
    let bad = match arg(0) {
        "list" => go(&disk(), None, true, u64::MAX),
        "test" => go(&disk(), None, false, u64::MAX),
        "extract" => {
            fs::create_dir_all(arg(2)).unwrap();
            go(&disk(), Some(Path::new(arg(2))), false, u64::MAX)
        }
        "create" => {
            create(arg(1), Path::new(arg(2)));
            Vec::new()
        }
        "fuzz" => {
            fuzz(arg(1).parse().unwrap(), &a[2..]);
            Vec::new()
        }
        "deflate" => {
            deflate(arg(1).parse().unwrap());
            Vec::new()
        }
        "times" => {
            times();
            Vec::new()
        }
        _ => panic!("see the top of main.rs"),
    };
    for l in &bad {
        println!("{l}");
    }
    std::process::exit(if bad.is_empty() { 0 } else { 1 });
}
