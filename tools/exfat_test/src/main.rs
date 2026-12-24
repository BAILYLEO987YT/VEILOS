//! Tests the kernel's exFAT driver on the host (run.sh). The driver and the
//! VFS traits are compiled in as they are; `Ram` is the disk.
//!
//!   random   random changes, through paths and open files at once, against a
//!            model of what the volume should hold; on several cluster sizes,
//!            fragmented and nearly full
//!   cut      the disk stops at every single write of a script in turn: the
//!            volume must say it is dirty (or be consistent), files not being
//!            changed must be intact, and fsck.exfat must be able to repair it
//!   damage   boot sectors, directories and FATs with random bytes in them:
//!            no panic, and nothing written to a volume that doesn't add up
//!   hostile  one impossible value at a time in a sound volume's boot sector,
//!            FAT and directory: it is refused or read, without a panic
//!   refused  what begin_writes and the driver must refuse

extern crate alloc;

macro_rules! serial_println {
    ($($t:tt)*) => { if crate::VERBOSE.load(core::sync::atomic::Ordering::Relaxed) { eprintln!($($t)*) } };
}
pub(crate) use serial_println;

/// The parts of the kernel that the driver and the VFS use.
#[allow(dead_code)]
#[path = "../../../src/fs"]
mod fs {
    pub mod exfat;
    pub mod vfs;
    pub mod block {
        pub struct Disk {
            pub name: String,
        }
        pub fn read_boot_sector(d: &dyn super::vfs::BlockDevice) -> Option<[u8; 512]> {
            let mut b = [0u8; 512];
            d.read_sectors(0, 1, b.as_mut_ptr() as u64).then_some(b)
        }
    }
    pub mod volume_writes {
        pub fn end_disk(_: &str) {}
    }
}
mod net {
    pub mod mesh_sync {
        pub fn noted(_: &str) {}
    }
}
mod nt {
    pub mod file {
        pub fn before_rename(_: &str) {}
        pub fn follow_rename(_: &str, _: &str) {}
    }
}
mod security {
    pub mod access {
        pub const MESH_CACHE: &str = "";
        pub const MESH_SHARED: &str = "";
        pub fn note_renamed(_: &str, _: &str) {}
        pub fn note_deleted(_: &str) {}
    }
}
mod arch {
    pub mod time {
        /// Every look at the clock is a while after the last one.
        pub fn now_ms() -> u64 {
            static T: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
            T.fetch_add(100, core::sync::atomic::Ordering::Relaxed)
        }
    }
}
mod gui {
    pub mod ui_runtime {
        #[derive(Clone, Copy)]
        pub struct DateTime {
            pub year: u16,
            pub month: u8,
            pub day: u8,
            pub hour: u8,
            pub minute: u8,
            pub second: u8,
        }
    }
}
mod vsh {
    pub mod shell {
        pub fn rtc_now() -> crate::gui::ui_runtime::DateTime {
            crate::gui::ui_runtime::DateTime { year: 2026, month: 12, day: 22, hour: 9, minute: 41, second: 33 }
        }
    }
}
mod sys {
    pub mod timezone {
        use crate::gui::ui_runtime::DateTime;
        // Days from 1601-01-01, by counting years and months.
        fn leap(y: i64) -> bool {
            y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
        }
        const MONTHS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        pub fn secs_of(t: &DateTime) -> i64 {
            let y = t.year as i64;
            let mut d: i64 = (1601..y).map(|y| if leap(y) { 366 } else { 365 }).sum();
            for m in 1..t.month.clamp(1, 12) as i64 {
                d += MONTHS[m as usize - 1] + (m == 2 && leap(y)) as i64;
            }
            (d + t.day.clamp(1, 31) as i64 - 1) * 86400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64
        }
        pub fn date_of(secs: i64) -> DateTime {
            let (mut d, s) = (secs.div_euclid(86400), secs.rem_euclid(86400));
            let mut y = 1601;
            while d >= if leap(y) { 366 } else { 365 } {
                d -= if leap(y) { 366 } else { 365 };
                y += 1;
            }
            let mut m = 0;
            loop {
                let n = MONTHS[m] + (m == 1 && leap(y)) as i64;
                if d < n {
                    break;
                }
                d -= n;
                m += 1;
            }
            DateTime { year: y as u16, month: m as u8 + 1, day: d as u8 + 1, hour: (s / 3600) as u8, minute: (s / 60 % 60) as u8, second: (s % 60) as u8 }
        }
        pub fn utc_from_rtc(t: &DateTime) -> i64 {
            secs_of(t)
        }
        pub fn local_to_utc(s: i64) -> i64 {
            s
        }
    }
}

use fs::vfs::{BlockDevice, FileState, FileSystem, FileType, VfsError};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static VERBOSE: AtomicBool = AtomicBool::new(false);

struct Ram {
    data: Mutex<Vec<u8>>,
    /// Writes left before the disk stops (None: it doesn't), and how many
    /// there have been.
    left: Mutex<Option<usize>>,
    writes: Mutex<usize>,
}

impl Ram {
    fn new(data: Vec<u8>) -> Self {
        Ram { data: Mutex::new(data), left: Mutex::new(None), writes: Mutex::new(0) }
    }
    fn sectors(&self) -> u64 {
        self.data.lock().unwrap().len() as u64 / 512
    }
    fn dirty(&self) -> bool {
        self.data.lock().unwrap()[106] & 2 != 0
    }
}

impl BlockDevice for Ram {
    fn sync(&self) -> bool {
        true
    }
    fn read_sectors(&self, lba: u64, count: u32, buffer: u64) -> bool {
        let d = self.data.lock().unwrap();
        let (at, n) = (lba as usize * 512, count as usize * 512);
        if at + n > d.len() {
            return false;
        }
        unsafe { std::ptr::copy_nonoverlapping(d[at..].as_ptr(), buffer as *mut u8, n) };
        true
    }
    fn write_sectors(&self, lba: u64, count: u32, buffer: u64) -> bool {
        let mut d = self.data.lock().unwrap();
        let (at, n) = (lba as usize * 512, count as usize * 512);
        if at + n > d.len() {
            return false;
        }
        if let Some(left) = self.left.lock().unwrap().as_mut() {
            if *left == 0 {
                return false;
            }
            *left -= 1;
        }
        *self.writes.lock().unwrap() += 1;
        unsafe { std::ptr::copy_nonoverlapping(buffer as *const u8, d[at..].as_mut_ptr(), n) };
        true
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(n + 8);
        while v.len() < n {
            v.extend_from_slice(&self.next().to_le_bytes());
        }
        v.truncate(n);
        v
    }
}

struct Tools {
    check: PathBuf,
    out: PathBuf,
}

impl Tools {
    fn mkfs(&self, name: &str, mib: u64, cluster: &str) -> Vec<u8> {
        let path = self.out.join(format!("{name}.new"));
        std::fs::File::create(&path).unwrap().set_len(mib << 20).unwrap();
        let r = Command::new("mkfs.exfat").args(["-q", "-c", cluster]).arg(&path).output().expect("mkfs.exfat (exfatprogs)");
        assert!(r.status.success(), "mkfs.exfat: {}", String::from_utf8_lossy(&r.stderr));
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        data
    }

    /// Both checkers on what `ram` holds now.
    fn check(&self, name: &str, ram: &Ram, by_fsck: bool) {
        let path = self.out.join(format!("{name}.img"));
        std::fs::write(&path, &*ram.data.lock().unwrap()).unwrap();
        for (tool, r) in [
            ("check.py", Command::new("python3").arg(&self.check).arg(&path).output()),
            ("fsck.exfat", Command::new("fsck.exfat").arg("-n").arg(&path).output()),
        ] {
            if tool == "fsck.exfat" && !by_fsck {
                continue;
            }
            let r = r.unwrap();
            let said = String::from_utf8_lossy(&r.stdout).to_string() + &String::from_utf8_lossy(&r.stderr);
            assert!(r.status.success() && (tool != "fsck.exfat" || said.contains("clean")), "{name}: {tool} on {}:\n{said}", path.display());
        }
    }
}

type Tree = BTreeMap<String, Option<Vec<u8>>>;

/// Everything on the volume, by path (None: a directory).
fn read_tree(fs: &dyn FileSystem, dev: &Ram, dir: &str, into: &mut Tree) {
    for e in fs.list_dir(dev, if dir.is_empty() { "/" } else { dir }).unwrap() {
        let path = format!("{dir}/{}", e.name);
        if e.file_type == FileType::Directory {
            into.insert(path.clone(), None);
            read_tree(fs, dev, &path, into);
        } else {
            let data = fs.read_file(dev, &path).unwrap();
            assert_eq!(data.len() as u64, e.size, "{path}");
            into.insert(path, Some(data));
        }
    }
}

fn same_tree(what: &str, got: &Tree, want: &Tree) {
    let names = |t: &Tree| t.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(got), names(want), "{what}: names");
    for (k, v) in want {
        assert!(got[k] == *v, "{what}: the contents of {k} differ");
    }
}

fn mount(ram: &Ram) -> Box<dyn FileSystem> {
    let fs = fs::exfat::detect(ram).expect("recognised");
    fs.begin_writes(ram, ram.sectors()).unwrap();
    fs
}

// -----| random |-----

const LETTERS: &[&str] = &["a", "B", "ß", "é", "Ж", "д", "文", "字", "😀", "𝄞", " x", ".y", "Ω", "ñ", "한", "z"];

fn random_name(r: &mut Rng, longest: usize) -> String {
    // A number, so no two differ by case alone; long ones up to 255 units.
    let mut s = format!("{}", r.next() % 1_000_000_007);
    let want = match r.below(6) {
        0 => longest,
        1 => 100 + r.below(150) as usize,
        _ => 10 + r.below(20) as usize,
    };
    loop {
        let next = LETTERS[r.below(LETTERS.len() as u64) as usize];
        if s.encode_utf16().count() + next.encode_utf16().count() > want.min(longest) {
            return s;
        }
        s.push_str(next);
    }
}

fn other_case(s: &str) -> String {
    s.replace('a', "A").replace('B', "b").replace('é', "É").replace('Ж', "ж").replace('д', "Д").replace('ñ', "Ñ").replace('z', "Z")
}

struct Open {
    path: Option<String>,
    f: FileState,
}

/// fsck.exfat (1.2.2) reads directories through two buffers of a cluster each,
/// so with 512-byte clusters it misreads an entry set over three: a name of
/// more than 225 characters, 18 or 19 entries. Only check.py judges those.
const FSCK_LONGEST_512: usize = 225;

#[allow(clippy::too_many_arguments)]
fn random_test(t: &Tools, name: &str, mib: u64, cluster: &str, seed: u64, ops: usize, big: u64, longest: usize) {
    let by_fsck = cluster != "512" || longest <= FSCK_LONGEST_512;
    let ram = Ram::new(t.mkfs(name, mib, cluster));
    let mut fs = mount(&ram);
    let mut r = Rng(seed * 2 + 1);
    let mut tree: Tree = BTreeMap::new();
    let mut open: Vec<Open> = Vec::new();
    let (mut full, mut done) = (0, BTreeMap::<&str, usize>::new());
    for step in 0..ops {
        let files: Vec<String> = tree.iter().filter(|(_, v)| v.is_some()).map(|(k, _)| k.clone()).collect();
        let dirs: Vec<String> = tree.iter().filter(|(_, v)| v.is_none()).map(|(k, _)| k.clone()).chain([String::new(), String::new()]).collect();
        let pick = |r: &mut Rng, v: &[String]| v[r.below(v.len() as u64) as usize].clone();
        let size = |r: &mut Rng| match r.below(8) {
            0 => 0,
            1..=4 => r.below(9000) as usize,
            _ => r.below(big) as usize,
        };
        let op = match r.below(100) {
            0..=19 => "create",
            20..=27 => "overwrite",
            28..=33 => "mkdir",
            34..=47 => "rename",
            48..=59 => "delete",
            60..=69 => "open",
            70..=87 => "write_at",
            88..=94 => "set_len",
            95..=97 => "close",
            _ => "again",
        };
        let before = *ram.writes.lock().unwrap();
        let mut outcome = Ok(());
        match op {
            "create" | "mkdir" => {
                let path = format!("{}/{}", pick(&mut r, &dirs), random_name(&mut r, longest));
                if op == "mkdir" {
                    outcome = fs.create_dir(&ram, &path);
                    if outcome.is_ok() {
                        tree.insert(path, None);
                    }
                } else {
                    let n = size(&mut r);
                    let data = r.bytes(n);
                    outcome = fs.write_file(&ram, &path, &data);
                    if outcome.is_ok() {
                        tree.insert(path, Some(data));
                    }
                }
            }
            "overwrite" if !files.is_empty() => {
                let path = pick(&mut r, &files);
                let n = size(&mut r);
                let data = r.bytes(n);
                // One file, so one owner (security::access).
                assert_eq!(fs.case_key(&ram, &other_case(&path)), fs.case_key(&ram, &path));
                outcome = fs.write_file(&ram, &other_case(&path), &data);
                if outcome.is_ok() {
                    tree.insert(path, Some(data));
                }
            }
            "rename" if !tree.is_empty() => {
                let all: Vec<String> = tree.keys().cloned().collect();
                let from = pick(&mut r, &all);
                let to = match r.below(4) {
                    0 => from.rsplit_once('/').map(|(d, n)| format!("{d}/{}", other_case(n))).unwrap(),
                    1 => format!("{}/{}", from.rsplit_once('/').unwrap().0, random_name(&mut r, longest)),
                    _ => format!("{}/{}", pick(&mut r, &dirs), random_name(&mut r, longest)),
                };
                if to.starts_with(&format!("{from}/")) {
                    assert_eq!(fs.rename(&ram, &from, &to), Err(VfsError::WriteError), "into itself");
                    continue;
                }
                outcome = fs.rename(&ram, &from, &to);
                if outcome.is_ok() {
                    let under = format!("{from}/");
                    let moved: Vec<String> = tree.keys().filter(|k| **k == from || k.starts_with(&under)).cloned().collect();
                    for k in moved {
                        let v = tree.remove(&k).unwrap();
                        let new = format!("{to}{}", &k[from.len()..]);
                        for o in open.iter_mut().filter(|o| o.path.as_ref() == Some(&k)) {
                            o.path = Some(new.clone());
                        }
                        tree.insert(new, v);
                    }
                }
            }
            "delete" if !tree.is_empty() => {
                let all: Vec<String> = tree.keys().cloned().collect();
                let path = pick(&mut r, &all);
                let full = tree.keys().any(|k| k.starts_with(&format!("{path}/")));
                let got = fs.delete_file(&ram, &path);
                if full {
                    assert_eq!(got, Err(VfsError::IsDirectory), "not empty");
                } else {
                    got.unwrap();
                    tree.remove(&path);
                    for o in open.iter_mut().filter(|o| o.path.as_ref() == Some(&path)) {
                        o.path = None;
                    }
                }
            }
            "open" if !files.is_empty() && open.len() < 12 => {
                let path = pick(&mut r, &files);
                let f = fs.open_file(&ram, &path).unwrap();
                open.push(Open { path: Some(path), f });
            }
            "write_at" | "set_len" if !open.is_empty() => {
                let i = r.below(open.len() as u64) as usize;
                let o = &mut open[i];
                let Some(path) = o.path.clone() else {
                    // Deleted: it must not reach whatever has its clusters now.
                    assert_eq!(fs.write_at(&ram, &mut o.f, 0, b"x"), Err(VfsError::FileNotFound));
                    assert_eq!(fs.read_at(&ram, &mut o.f, 0, &mut [0; 4]), Err(VfsError::FileNotFound));
                    continue;
                };
                let old = tree[&path].clone().unwrap();
                let mut new = old.clone();
                if op == "set_len" {
                    let len = if r.below(2) == 0 { r.below(old.len() as u64 + 1) } else { old.len() as u64 + r.below(big / 2) } as usize;
                    outcome = fs.set_len(&ram, &mut o.f, len as u64);
                    new.resize(len, 0);
                } else {
                    // Appending, inside, or past the end with a gap.
                    let off = match r.below(5) {
                        0 | 1 => old.len(),
                        2 => old.len() + r.below(40_000) as usize,
                        _ => r.below(old.len() as u64 + 1) as usize,
                    };
                    let n = 1 + size(&mut r);
                    let data = r.bytes(n);
                    outcome = fs.write_at(&ram, &mut o.f, off as u64, &data);
                    new.resize(new.len().max(off + data.len()), 0);
                    new[off..off + data.len()].copy_from_slice(&data);
                }
                if outcome.is_ok() {
                    assert_eq!(o.f.size, new.len() as u64);
                    // Another handle to it sees the same, at once.
                    if let Some(p) = open.iter_mut().find(|p| p.path.as_ref() == Some(&path)) {
                        let off = r.below(new.len() as u64 + 1) as usize;
                        let mut buf = vec![0xEE; 5000];
                        let n = fs.read_at(&ram, &mut p.f, off as u64, &mut buf).unwrap();
                        assert_eq!(n, buf.len().min(new.len() - off));
                        assert!(buf[..n] == new[off..off + n], "read back at {off} of {path}");
                    }
                    tree.insert(path, Some(new));
                }
            }
            "close" if !open.is_empty() => {
                let i = r.below(open.len() as u64) as usize;
                let mut o = open.swap_remove(i);
                fs.sync(&ram, &mut o.f).unwrap();
            }
            "again" => {
                // Off and on, with files open across it, or a new mount.
                assert!(fs.end_writes(&ram));
                assert!(!ram.dirty());
                if r.below(2) == 0 {
                    open.clear();
                    fs = mount(&ram);
                } else {
                    assert_eq!(fs.write_file(&ram, "/no", b"no"), Err(VfsError::ReadOnly));
                    fs.begin_writes(&ram, ram.sectors()).unwrap();
                }
            }
            _ => continue,
        }
        match outcome {
            Ok(()) => *done.entry(op).or_default() += 1,
            Err(VfsError::NoSpace) => {
                full += 1;
                assert_eq!(before, *ram.writes.lock().unwrap(), "{op}: NoSpace, but it wrote something");
            }
            Err(e) => panic!("{name}: step {step}: {op}: {e:?}"),
        }
        if step % (ops / 6) == ops / 6 - 1 {
            assert!(fs.mark_clean(&ram, true));
            let mut got = Tree::new();
            read_tree(&*fs::exfat::detect(&ram).unwrap(), &ram, "", &mut got);
            same_tree(name, &got, &tree);
            t.check(name, &ram, by_fsck);
        }
    }
    println!("random {name}: ok ({} files and folders at the end, {full} refused for no space; {done:?})", tree.len());
}

// -----| cut |-----

/// The changes the disk is cut off in; which files they touch.
fn script(fs: &dyn FileSystem, ram: &Ram) -> Result<(), VfsError> {
    let long = "l".repeat(200);
    fs.write_file(ram, "/new.bin", &[7; 30_000])?;
    fs.write_file(ram, "/over.bin", &[8; 50_000])?;
    let mut f = fs.open_file(ram, "/grow.bin")?;
    fs.write_at(ram, &mut f, 60_000, &[9; 20_000])?;
    fs.set_len(ram, &mut f, 3000)?;
    fs.create_dir(ram, "/dir/sub")?;
    for i in 0..12 {
        fs.write_file(ram, &format!("/dir/sub/{i}{long}"), &[i; 100])?;
    }
    fs.rename(ram, "/move.bin", "/dir/sub/moved.bin")?;
    fs.rename(ram, "/dir/sub/moved.bin", &format!("/{long}"))?;
    fs.delete_file(ram, "/gone.bin")?;
    if !fs.mark_clean(ram, true) {
        return Err(VfsError::WriteError);
    }
    fs.write_file(ram, "/last.bin", &[3; 9000])?;
    if fs.end_writes(ram) { Ok(()) } else { Err(VfsError::WriteError) }
}

fn cut_test(t: &Tools, part: usize, parts: usize) {
    let ram = Ram::new(t.mkfs(&format!("cut{part}"), 4, "4K"));
    let fs = mount(&ram);
    // In pieces: two files growing in turn.
    fs.create_dir(&ram, "/dir").unwrap();
    let mut keep = Tree::new();
    for n in ["/keep1.bin", "/keep2.bin", "/dir/keep3.bin", "/over.bin", "/grow.bin", "/move.bin", "/gone.bin"] {
        fs.write_file(&ram, n, b"").unwrap();
    }
    for i in 0..5u8 {
        for n in ["/keep1.bin", "/keep2.bin", "/dir/keep3.bin", "/over.bin", "/grow.bin", "/move.bin", "/gone.bin"] {
            let mut f = fs.open_file(&ram, n).unwrap();
            let len = f.size;
            fs.write_at(&ram, &mut f, len, &vec![i + n.len() as u8; 4096]).unwrap();
        }
    }
    assert!(fs.end_writes(&ram));
    for n in ["/keep1.bin", "/keep2.bin", "/dir/keep3.bin"] {
        keep.insert(n.into(), Some(fs.read_file(&ram, n).unwrap()));
    }
    let base = ram.data.lock().unwrap().clone();
    let whole = Ram::new(base.clone());
    script(&*mount(&whole), &whole).unwrap();
    let writes = *whole.writes.lock().unwrap();
    t.check(&format!("cut{part}"), &whole, true);

    let (mut dirty, mut repaired) = (0, 0);
    for cut in (part..writes).step_by(parts) {
        let ram = Ram::new(base.clone());
        let fs = mount(&ram);
        *ram.left.lock().unwrap() = Some(cut);
        assert!(script(&*fs, &ram).is_err(), "cut at {cut} and nobody noticed");
        // Nothing more is tried, and it never calls itself clean.
        *ram.left.lock().unwrap() = None;
        let at = *ram.writes.lock().unwrap();
        assert!(fs.write_file(&ram, "/x", b"x").is_err());
        // (The last write is end_writes' own: then it is off already.)
        assert!(cut == writes - 1 || !fs.end_writes(&ram));
        assert_eq!(at, *ram.writes.lock().unwrap(), "wrote after failing");

        let after = fs::exfat::detect(&ram).unwrap();
        for (n, want) in &keep {
            assert!(after.read_file(&ram, n).ok() == *want, "cut at {cut}: {n} is damaged");
        }
        // A file being moved is always under a name; one being replaced
        // whole has its old contents or its new ones.
        let moved = ["/move.bin".to_string(), "/dir/sub/moved.bin".into(), format!("/{}", "l".repeat(200))];
        let found: Vec<_> = moved.iter().filter_map(|n| after.read_file(&ram, n).ok()).collect();
        assert!(!found.is_empty() && found.iter().all(|d| d.len() == 5 * 4096 && d[0] == 9), "cut at {cut}: the moved file is lost");
        let over = after.read_file(&ram, "/over.bin").unwrap();
        assert!(over.len() == 5 * 4096 && over[..4096] == [9; 4096] || over == [8; 50_000], "cut at {cut}: neither old nor new");

        if ram.dirty() {
            dirty += 1;
            assert!(after.begin_writes(&ram, ram.sectors()).is_err(), "a dirty volume was accepted");
            if cut % 5 == 0 {
                let path = t.out.join(format!("cut{part}.img"));
                std::fs::write(&path, &*ram.data.lock().unwrap()).unwrap();
                let r = Command::new("fsck.exfat").arg("-y").arg(&path).output().unwrap();
                assert!(matches!(r.status.code(), Some(0 | 1)), "cut at {cut}: {}", String::from_utf8_lossy(&r.stdout));
                let fixed = Ram::new(std::fs::read(&path).unwrap());
                let fs = mount(&fixed);
                for (n, want) in &keep {
                    assert!(fs.read_file(&fixed, n).ok() == *want, "cut at {cut}: {n} is damaged after the repair");
                }
                repaired += 1;
            }
        } else {
            t.check(&format!("cut{part}"), &ram, true);
        }
    }
    println!("cut {part}: ok ({} cuts of {writes}, {dirty} left it marked dirty, {repaired} of those repaired)", (part..writes).step_by(parts).count());
}

// -----| damage |-----

/// Read whatever can be read, not minding errors.
fn visit(fs: &dyn FileSystem, ram: &Ram, dir: &str, depth: usize) {
    for e in fs.list_dir(ram, dir).unwrap_or_default() {
        let p = format!("{}/{}", dir.trim_end_matches('/'), e.name);
        if e.file_type == FileType::Directory && depth < 3 {
            visit(fs, ram, &p, depth + 1);
        } else {
            let _ = fs.read_file(ram, &p);
        }
    }
}

/// Mount, read everything, and see whether it would be written to. What a
/// disk says about itself must not make any of that panic or read outside
/// its buffers (run.sh --asan sees the latter). True if it mounted.
fn probe(data: Vec<u8>) -> bool {
    let ram = Ram::new(data);
    let Some(fs) = fs::exfat::detect(&ram) else { return false };
    visit(&*fs, &ram, "/", 0);
    let _ = fs.begin_writes(&ram, ram.sectors());
    assert_eq!(*ram.writes.lock().unwrap(), 0);
    true
}

/// One bad value at a time in a volume that is right otherwise, so that it
/// gets past the checks before the one it is for.
fn hostile_test(t: &Tools) {
    let ram = Ram::new(t.mkfs("hostile", 4, "4K"));
    let fs = mount(&ram);
    fs.create_dir(&ram, "/d").unwrap();
    fs.write_file(&ram, "/d/in", &[1; 9000]).unwrap();
    fs.write_file(&ram, "/f", &[2; 9000]).unwrap();
    assert!(fs.end_writes(&ram));
    let base = ram.data.into_inner().unwrap();
    let word = |o: usize| u32::from_le_bytes(base[o..o + 4].try_into().unwrap());
    let (fat, heap, count, root) = (word(80) as usize * 512, word(88) as usize * 512, word(92), word(96));
    assert!(probe(base.clone()));
    let (mut mounted, mut refused) = (0, 0);
    let mut with = |at: usize, bytes: &[u8]| {
        let mut d = base.clone();
        d[at..at + bytes.len()].copy_from_slice(bytes);
        if probe(d) { mounted += 1 } else { refused += 1 }
    };
    // Every sector and cluster size, and number of FATs.
    for v in 0..=255u8 {
        for at in 108..=110 {
            with(at, &[v]);
        }
    }
    // Cluster numbers: the root's, and those in its entries and in the FAT.
    let bad = [0, 1, count + 1, count + 2, 0x7FFF_FFFF, 0xFFFF_FFF7, 0xFFFF_FFF8, u32::MAX];
    let dir = heap + (root as usize - 2) * 4096;
    for c in bad {
        for at in [80, 84, 88, 92, 96] {
            with(at, &c.to_le_bytes());
        }
        for cluster in 0..12 {
            with(fat + cluster * 4, &c.to_le_bytes());
        }
        for entry in 0..12 {
            with(dir + entry * 32 + 20, &c.to_le_bytes());
        }
    }
    // Lengths, contiguous and not.
    for n in [0, 1, 4097, 1 << 32, u64::MAX / 2, u64::MAX - 1, u64::MAX] {
        with(72, &n.to_le_bytes());
        for entry in 0..12 {
            for flags in [1, 3] {
                let mut e: [u8; 32] = base[dir + entry * 32..][..32].try_into().unwrap();
                e[24..32].copy_from_slice(&n.to_le_bytes());
                if e[0] == 0xC0 {
                    e[1] = flags;
                    e[8..16].copy_from_slice(&n.to_le_bytes());
                }
                with(dir + entry * 32, &e);
            }
        }
    }
    println!("hostile: ok ({mounted} mounted and read, {refused} not taken for exFAT)");
}

/// tools/hosttests' inputs: the disk's length in sectors, how many sectors
/// follow, where each goes, and the sectors. Each of them is tried as the
/// start of a volume.
fn replay(file: &str) {
    let d = std::fs::read(file).unwrap();
    let sectors = u64::from_le_bytes(d[..8].try_into().unwrap()).min(1 << 17) as usize;
    let n = d[8] as usize;
    let mut disk = vec![0u8; sectors * 512];
    let mut starts = Vec::new();
    for (p, b) in d[9..9 + n * 4].chunks_exact(4).zip(d[9 + n * 4..].chunks_exact(512)) {
        let at = u32::from_le_bytes(p.try_into().unwrap()) as usize * 512;
        if at < disk.len() {
            disk[at..at + 512].copy_from_slice(b);
            starts.push(at);
        }
    }
    let exfat = starts.iter().filter(|&&at| &disk[at + 3..at + 11] == b"EXFAT   ").count();
    let mounted = starts.iter().filter(|&&at| probe(disk[at..].to_vec())).count();
    println!("{file}: ok ({exfat} exFAT boot sectors, {mounted} mounted)");
}

fn damage_test(t: &Tools, seed: u64, rounds: usize) {
    let name = format!("damage{seed}");
    let ram = Ram::new(t.mkfs(&name, 4, "4K"));
    let fs = mount(&ram);
    let mut r = Rng(seed * 77 + 1);
    fs.create_dir(&ram, "/d").unwrap();
    for i in 0..40 {
        fs.write_file(&ram, &format!("/d/{}", random_name(&mut r, 255)), &vec![i; 5000]).unwrap();
    }
    fs.write_file(&ram, "/f", &[1; 20_000]).unwrap();
    assert!(fs.end_writes(&ram));
    let base = ram.data.lock().unwrap().clone();
    let word = |o: usize| u32::from_le_bytes(base[o..o + 4].try_into().unwrap()) as usize;
    let (fat, heap) = (word(80) * 512, word(88) * 512);
    let (mut refused, mut accepted) = (0, 0);
    for round in 0..rounds {
        let mut data = base.clone();
        // The boot sector, the FAT, or the first clusters (bitmap, up-case
        // table, root, directories).
        for _ in 0..1 + r.below(4) {
            let at = match round % 3 {
                0 => 64 + r.below(60) as usize,
                1 => fat + r.below(400) as usize,
                _ => heap + r.below(20 * 4096) as usize,
            };
            data[at] = r.next() as u8;
        }
        let ram = Ram::new(data);
        let Some(fs) = fs::exfat::detect(&ram) else {
            refused += 1;
            continue;
        };
        // Whatever it says, it must say it without panicking or looping.
        visit(&*fs, &ram, "/", 0);
        if fs.begin_writes(&ram, ram.sectors()).is_err() {
            assert_eq!(*ram.writes.lock().unwrap(), 0, "refused, but something was written");
            refused += 1;
            continue;
        }
        accepted += 1;
        let _ = fs.write_file(&ram, "/d/new", &[5; 9000]);
        let _ = fs.write_file(&ram, "/f", &[6; 30_000]);
        for e in fs.list_dir(&ram, "/d").unwrap_or_default() {
            let _ = fs.delete_file(&ram, &format!("/d/{}", e.name));
        }
        fs.end_writes(&ram);
    }
    println!("damage {seed}: ok ({refused} refused, {accepted} accepted for writing)");
}

// -----| refused |-----

fn refused_test(t: &Tools) {
    let base = t.mkfs("refused", 4, "4K");
    let boot_sum = |d: &mut Vec<u8>| {
        let sum = d[..11 * 512].iter().enumerate().filter(|(i, _)| ![106, 107, 112].contains(i)).fold(0u32, |s, (_, &b)| s.rotate_right(1).wrapping_add(b as u32));
        for c in d[11 * 512..12 * 512].chunks_exact_mut(4) {
            c.copy_from_slice(&sum.to_le_bytes());
        }
    };
    let try_with = |change: &dyn Fn(&mut Vec<u8>), sum: bool| {
        let mut d = base.clone();
        change(&mut d);
        if sum {
            boot_sum(&mut d);
        }
        let ram = Ram::new(d);
        let r = fs::exfat::detect(&ram).unwrap().begin_writes(&ram, ram.sectors());
        assert_eq!(*ram.writes.lock().unwrap(), 0);
        r
    };
    assert_eq!(try_with(&|_| {}, false), Ok(()));
    assert!(try_with(&|d| d[106] |= 2, false).unwrap_err().contains("safely"));
    assert!(try_with(&|d| d[106] |= 4, false).unwrap_err().contains("failing"));
    assert!(try_with(&|d| d[200] ^= 1, false).unwrap_err().contains("boot region"));
    assert!(try_with(&|d| d[72] += 8, true).unwrap_err().contains("larger"));
    // The root directory not marked in the bitmap; the up-case table changed.
    let word = |o: usize| u32::from_le_bytes(base[o..o + 4].try_into().unwrap()) as usize;
    let heap = word(88) * 512;
    assert!(try_with(&|d| d[heap] = 0, false).unwrap_err().contains("agree"));
    assert!(try_with(&|d| d[heap + 4096 + 50] ^= 1, false).unwrap_err().contains("up-case"));

    // Not turned on: every change is refused and nothing is written.
    let ram = Ram::new(base.clone());
    let fs = mount(&ram);
    fs.write_file(&ram, "/f", b"text").unwrap();
    assert!(fs.end_writes(&ram));
    let fs = fs::exfat::detect(&ram).unwrap();
    let before = *ram.writes.lock().unwrap();
    let mut f = fs.open_file(&ram, "/f").unwrap();
    let no = Err(VfsError::ReadOnly);
    assert_eq!(fs.write_file(&ram, "/g", b""), no);
    assert_eq!(fs.write_at(&ram, &mut f, 0, b"x"), no);
    assert_eq!(fs.set_len(&ram, &mut f, 0), no);
    assert_eq!(fs.set_mtime(&ram, &mut f, 1), no);
    assert_eq!(fs.rename(&ram, "/f", "/g"), no);
    assert_eq!(fs.delete_file(&ram, "/f"), no);
    assert_eq!(fs.create_dir(&ram, "/d"), no);
    assert_eq!(before, *ram.writes.lock().unwrap());

    // Names and paths.
    let fs = mount(&ram);
    for bad in ["/a:b", "/a*", "/a?", "/a\"", "/a<", "/a|", "/a\\b", "/dot.", "/space ", "/a\u{1}", &format!("/{}", "x".repeat(256))] {
        assert_eq!(fs.write_file(&ram, bad, b""), Err(VfsError::GenericError), "{bad}");
        assert_eq!(fs.create_dir(&ram, bad), Err(VfsError::GenericError), "{bad}");
        assert_eq!(fs.rename(&ram, "/f", bad), Err(VfsError::GenericError), "{bad}");
    }
    // Two paths have one key exactly if they are one file.
    for (a, b) in [("/Ä", "/ä"), ("/S1", "/ſ1"), ("/Ж", "/ж"), ("/K2", "/\u{212A}2"), ("/ß", "/SS"), ("/x1", "/X1"), ("/x3", "/x4")] {
        fs.write_file(&ram, a, b"").unwrap();
        assert_eq!(fs.case_key(&ram, a) == fs.case_key(&ram, b), fs.stat(&ram, b).is_some(), "{a} {b}");
        fs.delete_file(&ram, a).unwrap();
    }
    assert_eq!(fs.case_key(&ram, "/журнал/ä"), fs.case_key(&ram, "/ЖУРНАЛ/Ä"));
    fs.write_file(&ram, &format!("/{}", "é".repeat(255)), b"long").unwrap();
    assert_eq!(fs.read_file(&ram, &format!("/{}", "É".repeat(255))).unwrap(), b"long");
    assert_eq!(fs.write_file(&ram, "/f/x", b""), Err(VfsError::NotADirectory));
    assert_eq!(fs.write_file(&ram, "/none/x", b""), Err(VfsError::FileNotFound));
    fs.create_dir(&ram, "/d").unwrap();
    assert_eq!(fs.create_dir(&ram, "/D"), Ok(()));
    assert_eq!(fs.write_file(&ram, "/D", b""), Err(VfsError::IsDirectory));
    assert_eq!(fs.rename(&ram, "/f", "/D"), Err(VfsError::WriteError));
    // Times, to 10 ms.
    let mut f = fs.open_file(&ram, "/f").unwrap();
    let time = 134_000_000_012_345_678i64;
    fs.set_mtime(&ram, &mut f, time).unwrap();
    assert_eq!(fs.stat(&ram, "/f").unwrap().mtime, time - time % 100_000);
    // Written in place, so only the time is still to be written at the end.
    fs.write_at(&ram, &mut f, 0, b"TE").unwrap();
    assert!(fs.end_writes(&ram));
    let fs = fs::exfat::detect(&ram).unwrap();
    assert_eq!(fs.read_file(&ram, "/f").unwrap(), b"TExt");
    assert!(fs.stat(&ram, "/f").unwrap().mtime > time, "the time of the last write is lost");
    t.check("refused", &ram, true);
    println!("refused: ok");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tools = Tools { check: Path::new(&args[1]).into(), out: Path::new(&args[2]).into() };
    if args.get(3).is_some_and(|a| a == "replay") {
        args[4..].iter().for_each(|f| replay(f));
        return;
    }
    let seed: u64 = args.get(3).map_or(1, |s| s.parse().expect("SEED is a number"));
    VERBOSE.store(std::env::var_os("EXFAT_TEST_VERBOSE").is_some(), Ordering::Relaxed);
    let t = &tools;
    let ok = std::thread::scope(|s| {
        let all = [
            s.spawn(move || {
                random_test(t, "512", 8, "512", seed, 1500, 60_000, FSCK_LONGEST_512);
                refused_test(t);
                hostile_test(t);
            }),
            s.spawn(move || random_test(t, "4k", 32, "4K", seed + 1, 2500, 300_000, 255)),
            s.spawn(move || random_test(t, "4k-full", 3, "4K", seed + 2, 3000, 150_000, 255)),
            s.spawn(move || random_test(t, "32k", 64, "32K", seed + 3, 1500, 900_000, 255)),
            s.spawn(move || random_test(t, "128k-full", 16, "128K", seed + 4, 2000, 700_000, 255)),
            s.spawn(move || random_test(t, "512-long", 8, "512", seed + 5, 1500, 60_000, 255)),
            s.spawn(move || cut_test(t, 0, 2)),
            s.spawn(move || cut_test(t, 1, 2)),
            s.spawn(move || damage_test(t, seed, 1500)),
        ];
        all.into_iter().map(|h| h.join().is_ok()).fold(true, |a, b| a & b)
    });
    println!("{}", if ok { "exFAT driver: all passed" } else { "exFAT driver: FAILED" });
    std::process::exit(!ok as i32);
}
