//! Disks made to do harm: a boot sector whose numbers contradict each other,
//! folders and files that run in circles or claim to be huge. Any disk plugged
//! in is mounted, so the driver must refuse or read it, never panic (overflow
//! checks are on here, as in the kernel) and never take unbounded memory
//! (run.sh sets a limit, and running into it ends the test).

use crate::{close, disk::{Rng, Scratch}, fs::vfs::BlockDevice, start, Args};

/// Boot-sector fields: (offset, bytes).
const FIELDS: [(usize, usize); 13] = [(11, 2), (13, 1), (14, 2), (16, 1), (17, 2), (19, 2), (22, 2), (32, 4), (36, 4), (44, 4), (48, 2), (24, 2), (510, 2)];

pub fn run(image: &str, a: &Args) -> i32 {
    let tmp = format!("{image}.fuzz{}", std::process::id());
    std::fs::copy(image, &tmp).unwrap();
    let dev = Scratch::new(crate::open(&tmp), 0);
    let mut rng = Rng(a.num("--seed", 1) as u64 * 1299709 + 3);
    let rounds = a.num("--rounds", 2000);
    let (mut mounted, mut failed) = (0, 0);
    let mut boot = [0u8; 512];
    dev.read_sectors(0, 1, boot.as_mut_ptr() as u64);
    let word = |o: usize| u16::from_le_bytes([boot[o], boot[o + 1]]) as u64;
    let spf = if word(22) != 0 { word(22) } else { u32::from_le_bytes(boot[36..40].try_into().unwrap()) as u64 };
    let (fat, root) = (word(14), word(14) + boot[16] as u64 * spf);
    std::panic::set_hook(Box::new(|_| {}));
    for round in 0..rounds {
        let mark = dev.mark();
        let mut b = boot;
        let mut did = Vec::new();
        for _ in 0..rng.below(4) {
            let (o, n) = FIELDS[rng.below(FIELDS.len())];
            let old = b[o..o + n].iter().rev().fold(0u64, |v, &x| v << 8 | x as u64);
            let v = match rng.below(6) { 0 => 0, 1 => u64::MAX, 2 => old.wrapping_add(rng.below(5) as u64).wrapping_sub(2), 3 => 1 << rng.below(n * 8), 4 => old << 1, _ => rng.next() };
            b[o..o + n].copy_from_slice(&v.to_le_bytes()[..n]);
            did.push(format!("boot {o} = {:#x}", v & (u64::MAX >> (64 - n * 8))));
        }
        dev.put(0, &b);
        // And bytes of the first FAT sector and the root directory.
        for _ in 0..rng.below(6) {
            let lba = [fat, root][rng.below(2)];
            let mut s = [0u8; 512];
            dev.read_sectors(lba, 1, s.as_mut_ptr() as u64);
            let o = rng.below(512);
            s[o] = [0, 2, 3, 0xFF, rng.next() as u8][rng.below(5)];
            dev.put(lba, &s);
            did.push(format!("sector {lba} byte {o} = {:#x}", s[o]));
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // As mount_disk does: detect, look for the marker, list; then as
            // if it were written to.
            let Some((f, _)) = start(&dev) else { return false };
            let _ = f.stat(&dev, "/VEILOS.VOL");
            let mut todo = vec![String::from("/")];
            for _ in 0..50 {
                let Some(d) = todo.pop() else { break };
                for e in f.list_dir(&dev, &d).unwrap_or_default() {
                    let p = format!("{}/{}", d.trim_end_matches('/'), e.name);
                    if e.file_type == crate::fs::vfs::FileType::Directory { todo.push(p); } else { let _ = f.read_file(&dev, &p); }
                }
            }
            let _ = f.free_bytes(&dev);
            let _ = f.write_file(&dev, "/new file.txt", &[1; 3000]);
            let _ = f.create_dir(&dev, "/sub/new");
            let _ = f.rename(&dev, "/sub", "/new/sub");
            let _ = f.rename(&dev, "/sub/new", "/moved");
            let _ = f.delete_file(&dev, "/new file.txt");
            close(&*f, &dev);
            true
        }));
        match r {
            Ok(m) => mounted += m as usize,
            Err(e) => {
                failed += 1;
                let what = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                if failed <= a.num("--show", 5) { std::println!("FAILED: round {round}, {did:?}: panicked: {what}"); }
            }
        }
        dev.take_log();
        dev.undo_to(mark);
    }
    let _ = std::fs::remove_file(&tmp);
    std::println!("fuzz seed {}: {rounds} crafted disks, {mounted} mounted, {failed} failed", a.num("--seed", 1));
    (failed > 0) as i32
}
