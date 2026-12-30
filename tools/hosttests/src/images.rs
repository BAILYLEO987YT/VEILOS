//! Well-formed inputs made here (disks, a font, a program), and the block
//! device and file system the kernel's code reads them through.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::fs::vfs::{BlockDevice, DirEntry, FileSystem, FileType, VfsError};

pub fn put16(d: &mut [u8], at: usize, v: u16) {
    d[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
pub fn put32(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
pub fn put64(d: &mut [u8], at: usize, v: u64) {
    d[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

// -----| disks |-----

/// A disk that is mostly zeros. As fuzz input: its size in sectors (u64),
/// how many sectors are given (u8), their places (u32 each), their bytes.
pub struct Sparse {
    pub sectors: u64,
    data: Mutex<BTreeMap<u64, [u8; 512]>>,
}

impl Sparse {
    pub fn new(sectors: u64) -> Sparse {
        Sparse { sectors, data: Mutex::default() }
    }

    pub fn from_input(d: &[u8]) -> Option<Sparse> {
        let sectors = u64::from_le_bytes(d.get(..8)?.try_into().unwrap());
        let n = *d.get(8)? as usize;
        let places = d.get(9..9 + n * 4)?;
        let bytes = &d[9 + n * 4..];
        let s = Sparse::new(sectors);
        {
            let mut data = s.data.lock().unwrap();
            for (p, b) in places.chunks_exact(4).zip(bytes.chunks_exact(512)) {
                data.insert(u32::from_le_bytes(p.try_into().unwrap()) as u64, b.try_into().unwrap());
            }
        }
        Some(s)
    }

    pub fn to_input(&self) -> Vec<u8> {
        let data = self.data.lock().unwrap();
        // All-zero sectors read as zeros anyway.
        let used: Vec<_> = data.iter().filter(|(_, b)| b.iter().any(|&x| x != 0)).collect();
        assert!(used.len() < 256, "{} sectors", used.len());
        let mut out = self.sectors.to_le_bytes().to_vec();
        out.push(used.len() as u8);
        for (l, _) in &used {
            out.extend((**l as u32).to_le_bytes());
        }
        for (_, b) in &used {
            out.extend_from_slice(&b[..]);
        }
        out
    }

    pub fn write(&self, lba: u64, bytes: &[u8]) {
        for (i, c) in bytes.chunks(512).enumerate() {
            let mut b = [0u8; 512];
            b[..c.len()].copy_from_slice(c);
            self.data.lock().unwrap().insert(lba + i as u64, b);
        }
    }

    fn holds(&self, lba: u64, count: u32) -> bool {
        // As block.rs's Partition.
        lba.checked_add(count as u64).is_some_and(|e| e <= self.sectors)
    }

    pub fn read_into(&self, lba: u64, buf: &mut [u8]) -> bool {
        if !self.holds(lba, (buf.len() / 512) as u32) {
            return false;
        }
        buf.fill(0);
        for (l, b) in self.data.lock().unwrap().range(lba..lba + (buf.len() / 512) as u64) {
            let at = (l - lba) as usize * 512;
            buf[at..at + 512].copy_from_slice(b);
        }
        true
    }
}

impl BlockDevice for Sparse {
    // Fills `count` whole sectors through the pointer, as the kernel's does:
    // AddressSanitizer stops at a buffer that is smaller.
    fn read_sectors(&self, lba: u64, count: u32, buffer: u64) -> bool {
        if !self.holds(lba, count) {
            return false;
        }
        let buf = unsafe { std::slice::from_raw_parts_mut(buffer as *mut u8, count as usize * 512) };
        self.read_into(lba, buf)
    }
    fn write_sectors(&self, lba: u64, count: u32, buffer: u64) -> bool {
        if !self.holds(lba, count) {
            return false;
        }
        let buf = unsafe { std::slice::from_raw_parts(buffer as *const u8, count as usize * 512) };
        self.write(lba, buf);
        true
    }
    fn sync(&self) -> bool {
        true
    }
}

pub struct DiskOf(pub Sparse);

impl crate::fs::block::Transport for DiskOf {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> bool {
        self.0.read_into(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> bool {
        self.0.write(lba, buf);
        true
    }
    fn flush(&mut self) -> bool {
        true
    }
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

/// NTFS: 512-byte clusters, 1 KiB records. A resident file, one in two runs
/// with a sparse one between, a folder with a file, and a second index
/// block for the root.
pub fn ntfs() -> Sparse {
    let disk = Sparse::new(4096);
    let mut boot = [0u8; 512];
    boot[3..11].copy_from_slice(b"NTFS    ");
    put16(&mut boot, 0x0B, 512);
    boot[0x0D] = 1;
    put64(&mut boot, 0x28, 4096);
    put64(&mut boot, 0x30, 4);
    boot[0x40] = 2;
    boot[0x44] = 2;
    put16(&mut boot, 0x1FE, 0xAA55);
    disk.write(0, &boot);

    let resident = |kind: u32, v: &[u8]| {
        let len = (24 + v.len()).next_multiple_of(8);
        let mut a = vec![0u8; len];
        put32(&mut a, 0, kind);
        put32(&mut a, 4, len as u32);
        put32(&mut a, 16, v.len() as u32);
        put16(&mut a, 20, 24);
        a[24..24 + v.len()].copy_from_slice(v);
        a
    };
    let runs = |kind: u32, size: u64, runs: &[u8]| {
        let len = (64 + runs.len() + 1).next_multiple_of(8);
        let mut a = vec![0u8; len];
        put32(&mut a, 0, kind);
        put32(&mut a, 4, len as u32);
        a[8] = 1;
        put16(&mut a, 32, 64);
        put64(&mut a, 40, size);
        put64(&mut a, 48, size);
        put64(&mut a, 56, size);
        a[64..64 + runs.len()].copy_from_slice(runs);
        a
    };
    // Sector ends swapped with the update sequence array's words.
    let protect = |b: &mut [u8]| {
        let (at, n) = (u16::from_le_bytes([b[4], b[5]]) as usize, b.len() / 512);
        put16(b, 6, n as u16 + 1);
        put16(b, at, 0x0101);
        for i in 1..=n {
            let end = i * 512 - 2;
            let w = [b[end], b[end + 1]];
            b[at + i * 2..at + i * 2 + 2].copy_from_slice(&w);
            put16(b, end, 0x0101);
        }
    };
    let record = |n: u64, flags: u16, attrs: &[Vec<u8>]| {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        put16(&mut r, 4, 48);
        put16(&mut r, 20, 56);
        put16(&mut r, 22, flags);
        let mut at = 56;
        for a in attrs {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        put32(&mut r, at, u32::MAX);
        protect(&mut r);
        disk.write(4 + n * 2, &r);
    };
    let name = |name: &str, dir: bool| {
        let mut v = vec![0u8; 66];
        put32(&mut v, 56, if dir { 0x1000_0000 } else { 0x20 });
        v[64] = name.encode_utf16().count() as u8;
        v[65] = 1;
        v.extend(utf16(name));
        v
    };
    let node = |entries: &[(u64, &str, bool)]| {
        let mut n = vec![0u8; 16];
        for (rec, file, dir) in entries {
            let key = name(file, *dir);
            let len = (16 + key.len()).next_multiple_of(8);
            let mut e = vec![0u8; len];
            put64(&mut e, 0, *rec | 1 << 48);
            put16(&mut e, 8, len as u16);
            put16(&mut e, 10, key.len() as u16);
            e[16..16 + key.len()].copy_from_slice(&key);
            n.extend(e);
        }
        let mut last = vec![0u8; 16];
        put16(&mut last, 8, 16);
        put16(&mut last, 12, 2);
        n.extend(last);
        let used = n.len() as u32;
        put32(&mut n, 0, 16);
        put32(&mut n, 4, used);
        put32(&mut n, 8, used);
        n
    };
    let root = |entries: &[(u64, &str, bool)]| {
        let mut v = vec![0u8; 16];
        put32(&mut v, 0, 0x30);
        put32(&mut v, 8, 1024);
        v.extend(node(entries));
        resident(0x90, &v)
    };
    record(5, 3, &[root(&[(6, "small.txt", false), (8, "folder", true)]), runs(0xA0, 1024, &[0x11, 2, 40])]);
    let mut block = vec![0u8; 1024];
    block[..4].copy_from_slice(b"INDX");
    put16(&mut block, 4, 88);
    // Its node starts at 24; the entries after the update sequence array.
    let n = node(&[(7, "runs.bin", false)]);
    let entries = &n[16..];
    block[24 + 80..24 + 80 + entries.len()].copy_from_slice(entries);
    put32(&mut block, 24, 80);
    put32(&mut block, 28, (80 + entries.len()) as u32);
    protect(&mut block);
    disk.write(40, &block);
    record(6, 1, &[resident(0x30, &name("small.txt", false)), resident(0x80, b"hello from a resident file")]);
    // Two clusters at 50, one sparse, one back at 48.
    record(7, 1, &[resident(0x30, &name("runs.bin", false)), runs(0x80, 1900, &[0x11, 2, 50, 0x01, 1, 0x11, 1, 0xFE])]);
    record(8, 3, &[root(&[(6, "again.txt", false)])]);
    disk.write(50, &[b'A'; 1024]);
    disk.write(48, &[b'B'; 512]);
    disk
}

/// The checksum sector of a volume's boot region (512-byte sectors), made
/// right for what the region now says: writing is refused without it.
pub fn exfat_checksum(disk: &Sparse) {
    let mut region = vec![0u8; 11 * 512];
    if disk.read_into(0, &mut region) {
        let sum = region.iter().enumerate().filter(|(i, _)| !matches!(i, 106 | 107 | 112)).fold(0u32, |s, (_, &b)| s.rotate_right(1).wrapping_add(b as u32));
        disk.write(11, &sum.to_le_bytes().repeat(128));
    }
}

/// exFAT: 512-byte clusters; a file over two clusters and a folder, and
/// the bitmap and up-case table that writing needs.
pub fn exfat() -> Sparse {
    let disk = Sparse::new(4096);
    let mut boot = [0u8; 512];
    boot[3..11].copy_from_slice(b"EXFAT   ");
    put64(&mut boot, 0x48, 4096);
    // Past the boot region and its copy (24 sectors), a FAT that holds the
    // clusters, then the clusters, inside the volume.
    put32(&mut boot, 0x50, 24);
    put32(&mut boot, 0x54, 32);
    put32(&mut boot, 0x58, 64);
    put32(&mut boot, 0x5C, 4000);
    put32(&mut boot, 0x60, 2);
    boot[0x6C] = 9;
    boot[0x6D] = 0;
    boot[0x6E] = 1;
    put16(&mut boot, 0x1FE, 0xAA55);
    disk.write(0, &boot);
    let mut fat = [0u8; 512];
    for (c, next) in [(0, 0xFFFF_FFF8u32), (1, u32::MAX), (2, u32::MAX), (3, 4), (4, u32::MAX), (5, u32::MAX), (6, u32::MAX), (7, u32::MAX), (8, u32::MAX)] {
        put32(&mut fat, c * 4, next);
    }
    disk.write(24, &fat);
    let file = |name: &str, dir: bool, cluster: u32, size: u64| {
        let n = name.encode_utf16().count();
        let names = n.div_ceil(15);
        let mut e = vec![0u8; 64 + names * 32];
        e[0] = 0x85;
        e[1] = 1 + names as u8;
        put16(&mut e, 4, if dir { 0x10 } else { 0x20 });
        e[32] = 0xC0;
        e[33] = 1;
        e[35] = n as u8;
        put64(&mut e, 40, size);
        put32(&mut e, 52, cluster);
        put64(&mut e, 56, size);
        let chars = utf16(name);
        for (i, part) in chars.chunks(30).enumerate() {
            e[64 + i * 32] = 0xC1;
            e[66 + i * 32..66 + i * 32 + part.len()].copy_from_slice(part);
        }
        // The set's checksum.
        let sum = e.iter().enumerate().filter(|(i, _)| *i != 2 && *i != 3).fold(0u16, |s, (_, &b)| s.rotate_right(1).wrapping_add(b as u16));
        put16(&mut e, 2, sum);
        e
    };
    // Clusters 2 to 8 are used; the table is ASCII's letters, the rest of
    // Unicode as it is.
    let mut bitmap = vec![0u8; 500];
    bitmap[0] = 0x7F;
    let mut upcase = vec![0xFFFF, 0x61];
    upcase.extend(0x41..=0x5Au16);
    upcase.extend([0xFFFF, 0xFF85]);
    let upcase: Vec<u8> = upcase.iter().flat_map(|c| c.to_le_bytes()).collect();
    disk.write(69, &bitmap);
    disk.write(70, &upcase);
    let mut root = vec![0u8; 64];
    root[0] = 0x81;
    put32(&mut root, 20, 7);
    put64(&mut root, 24, 500);
    root[32] = 0x82;
    put32(&mut root, 36, upcase.iter().fold(0u32, |s, &b| s.rotate_right(1).wrapping_add(b as u32)));
    put32(&mut root, 52, 8);
    put64(&mut root, 56, upcase.len() as u64);
    root.extend(file("two clusters, long name.txt", false, 3, 700));
    root.extend(file("folder", true, 5, 512));
    disk.write(64, &root);
    disk.write(65, &[b'x'; 1024]);
    disk.write(67, &file("inner.txt", false, 6, 5));
    disk.write(68, b"inner");
    exfat_checksum(&disk);
    disk
}

/// An empty FAT volume of `clusters` clusters (which decides the kind).
pub fn fat_empty(clusters: u32, spc: u8) -> Sparse {
    let (width2, fat32) = if clusters < 4085 { (3, false) } else if clusters < 65525 { (4, false) } else { (8, true) };
    let spf = ((clusters + 2) * width2 / 2).div_ceil(512);
    let (reserved, roots) = if fat32 { (32, 0) } else { (1, 64) };
    let total = reserved + 2 * spf + roots * 32 / 512 + clusters * spc as u32;
    let disk = Sparse::new(total as u64);
    let mut b = [0u8; 512];
    b[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    b[3..11].copy_from_slice(b"MSDOS5.0");
    put16(&mut b, 11, 512);
    b[13] = spc;
    put16(&mut b, 14, reserved as u16);
    b[16] = 2;
    put16(&mut b, 17, roots as u16);
    b[21] = 0xF8;
    if fat32 {
        put32(&mut b, 36, spf);
        put32(&mut b, 44, 2);
        put16(&mut b, 48, 1);
        put32(&mut b, 32, total);
    } else {
        put16(&mut b, 22, spf as u16);
        if total < 65536 { put16(&mut b, 19, total as u16) } else { put32(&mut b, 32, total) }
    }
    put16(&mut b, 510, 0xAA55);
    disk.write(0, &b);
    for copy in 0..2 {
        let first: &[u8] = match (clusters < 4085, fat32) {
            (true, _) => &[0xF8, 0xFF, 0xFF],
            (_, false) => &[0xF8, 0xFF, 0xFF, 0xFF],
            _ => &[0xF8, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F],
        };
        disk.write((reserved + copy * spf) as u64, first);
    }
    disk
}

/// The same with files on it, written by the kernel's own driver.
pub fn fat(clusters: u32, spc: u8) -> Sparse {
    let disk = fat_empty(clusters, spc);
    {
        let (fs, _) = crate::fs::fat::detect(&disk).expect("an empty FAT volume");
        fs.write_file(&disk, "/SHORT.TXT", &[b's'; 700]).unwrap();
        fs.create_dir(&disk, "/Folder with a long name").unwrap();
        fs.write_file(&disk, "/Folder with a long name/inside.bin", b"inner").unwrap();
        fs.write_file(&disk, "/empty", b"").unwrap();
    }
    disk
}

/// A disk with an MBR (one FAT12 partition), or a GPT.
pub fn partitioned(gpt: bool) -> Sparse {
    let part = fat(200, 1);
    let start = 64u64;
    let disk = Sparse::new(start + part.sectors + 64);
    for (l, b) in part.data.lock().unwrap().iter() {
        disk.write(start + l, b);
    }
    let mut mbr = [0u8; 512];
    mbr[446 + 4] = if gpt { 0xEE } else { 0x01 };
    put32(&mut mbr, 446 + 8, if gpt { 1 } else { start as u32 });
    put32(&mut mbr, 446 + 12, if gpt { disk.sectors as u32 - 1 } else { part.sectors as u32 });
    put16(&mut mbr, 510, 0xAA55);
    disk.write(0, &mbr);
    if gpt {
        let mut h = [0u8; 512];
        h[..8].copy_from_slice(b"EFI PART");
        put64(&mut h, 72, 2);
        put32(&mut h, 80, 4);
        put32(&mut h, 84, 128);
        disk.write(1, &h);
        let mut e = [0u8; 512];
        e[..16].fill(0x11);
        put64(&mut e, 32, start);
        put64(&mut e, 40, start + part.sectors - 1);
        let n = utf16("VEILOS");
        e[56..56 + n.len()].copy_from_slice(&n);
        disk.write(2, &e);
    }
    disk
}

// -----| a file system in memory, mounted at / |-----

/// What the kernel code here reads and writes by path (the registry's and
/// the time zone's files, .infs).
pub struct Files;

static FILES: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());

impl FileSystem for Files {
    fn read_file(&self, _: &dyn BlockDevice, path: &str) -> Result<Vec<u8>, VfsError> {
        FILES.lock().unwrap().get(path).cloned().ok_or(VfsError::FileNotFound)
    }
    fn list_dir(&self, _: &dyn BlockDevice, path: &str) -> Result<Vec<DirEntry>, VfsError> {
        let dir = format!("{}/", path.trim_end_matches('/'));
        Ok(FILES.lock().unwrap().iter()
            .filter_map(|(p, d)| Some((p.strip_prefix(&dir)?, d)))
            .filter(|(n, _)| !n.contains('/'))
            .map(|(n, d)| DirEntry { name: n.into(), size: d.len() as u64, cluster: 0, file_type: FileType::File, mtime: 0 })
            .collect())
    }
    fn write_file(&self, _: &dyn BlockDevice, path: &str, data: &[u8]) -> Result<(), VfsError> {
        FILES.lock().unwrap().insert(path.into(), data.to_vec());
        Ok(())
    }
}

/// Mount `Files` (once) with exactly these files in it.
pub fn files(with: &[(&str, &[u8])]) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| crate::fs::vfs::VFS.mount("/".into(), Box::new(Files), Box::new(Sparse::new(0)), false));
    let mut f = FILES.lock().unwrap_or_else(|e| e.into_inner());
    f.clear();
    f.extend(with.iter().map(|(p, d)| (p.to_string(), d.to_vec())));
}

pub fn file(path: &str) -> Option<Vec<u8>> {
    FILES.lock().unwrap().get(path).cloned()
}

// -----| a font |-----

fn be(v: &[i32]) -> Vec<u8> {
    v.iter().flat_map(|&x| (x as u16).to_be_bytes()).collect()
}

/// A TrueType font with everything font.rs reads: 'A' (glyph 1, a square
/// with a curve), 'B' (2, a composite of two scaled A's), '1' (3, a colour
/// bitmap), cmaps in formats 4, 6 and 12, kern and GPOS kerning, names.
pub fn font() -> Vec<u8> {
    let a = {
        // Two contours of four points, the second with off-curve ones.
        let mut g = be(&[2, 0, 0, 600, 700, 3, 7, 0]);
        g.extend([1, 1, 1, 1, 1, 0, 1, 0]);
        g.extend(be(&[0, 600, 0, -600, 100, 300, 0, -300]));
        g.extend(be(&[0, 0, 700, 0, -600, 0, 300, 0]));
        g
    };
    let b = {
        let mut g = be(&[-1, 0, 0, 600, 700]);
        g.extend(be(&[0x0001 | 0x0002 | 0x0008 | 0x0020 | 0x0800, 1, 50, 60, 0x2000]));
        g.extend(be(&[0x0002 | 0x0080, 1, 0x0A14, 0x2000, 0x1000, -0x1000, 0x2000]));
        g
    };
    let mut glyf = Vec::new();
    let mut loca = vec![0, 0];
    for g in [&a, &b] {
        glyf.extend_from_slice(g);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        loca.push(glyf.len() as i32 / 2);
    }
    loca.push(glyf.len() as i32 / 2);
    let mut head = vec![0u8; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut maxp = be(&[1, 0, 4]);
    maxp.resize(32, 0);
    let mut hhea = be(&[1, 0, 800, -200, 90]);
    hhea.resize(34, 0);
    hhea.extend(be(&[3]));
    let hmtx = be(&[500, 0, 650, 10, 640, 5, 0]);
    let cmap = {
        let f4 = be(&[4, 0, 0, 6, 0, 0, 0, '1' as i32, 'B' as i32, 0xFFFF, 0, '1' as i32, 'A' as i32, 0xFFFF, 3 - '1' as i32, 1 - 'A' as i32, 1, 0, 0, 0]);
        let f6 = be(&[6, 0, 0, 'A' as i32, 2, 1, 2]);
        let f12 = be(&[12, 0, 0, 0, 0, 0, 0, 2, 0, '1' as i32, 0, '1' as i32, 0, 3, 0, 'A' as i32, 0, 'B' as i32, 0, 1]);
        let at = 4 + 3 * 8;
        let mut t = be(&[0, 3]);
        for (p, e, off) in [(1, 0, at + f4.len()), (3, 1, at), (3, 10, at + f4.len() + f6.len())] {
            t.extend(be(&[p, e, 0, off as i32]));
        }
        [t, f4, f6, f12].concat()
    };
    let kern = be(&[0, 1, 0, 20, 1, 1, 0, 0, 0, 1, 2, -40]);
    let gpos = {
        let class = be(&[2, 1, 1, 2, 1]); // glyphs 1-2: class 1
        let cover = be(&[1, 2, 1, 2]);
        // PairPos 1: glyph 1 then 2, -80; 2: by class.
        let one = [be(&[1, 14, 4, 0, 1, 20, 0]), be(&[1, 1, 1]), be(&[1, 2, -80])].concat();
        let two = [be(&[2, 32, 4, 0, 40, 40, 2, 2, 0, 0, 0, -30]), vec![0; 8], cover, class].concat();
        let lookup = [be(&[2, 0, 2, 10, 10 + one.len() as i32]), one, two].concat();
        let features = [be(&[1]), b"kern".to_vec(), be(&[8, 0, 1, 0])].concat();
        [be(&[1, 0, 10, 10, 10 + features.len() as i32]), features, be(&[1, 4]), lookup].concat()
    };
    let names = {
        let n = "Test".encode_utf16().flat_map(|c| c.to_be_bytes()).collect::<Vec<u8>>();
        [be(&[0, 2, 30, 3, 1, 0x409, 1, n.len() as i32, 0, 3, 1, 0x409, 2, n.len() as i32, 0]), n].concat()
    };
    let mut os2 = vec![0u8; 96];
    os2[1] = 2;
    os2[4..6].copy_from_slice(&500u16.to_be_bytes());
    // The bitmap: metrics, its length, then what stands for a PNG (targets.rs's decoder).
    let cbdt = [be(&[3, 0]), vec![8, 8, 0, 7, 9], vec![0, 0, 0, 4], vec![2, 2, 0x80, 0xFF]].concat();
    let cblc = {
        let mut t = be(&[3, 0, 0, 1]);
        let mut size = vec![0u8; 48];
        size[3] = 56; // the IndexSubTableArray
        size[11] = 1;
        size[41] = 3;
        size[43] = 3;
        size[44] = 16;
        size[45] = 16;
        t.extend(size);
        t.extend(be(&[3, 3, 0, 8, 1, 17, 0, 4, 0, 0, 0, 13]));
        t
    };
    let tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"CBDT", cbdt), (b"CBLC", cblc), (b"GPOS", gpos), (b"OS/2", os2), (b"cmap", cmap), (b"glyf", glyf), (b"head", head), (b"hhea", hhea),
        (b"hmtx", hmtx), (b"kern", kern), (b"loca", be(&loca)), (b"maxp", maxp), (b"name", names),
    ];
    let mut out = [be(&[1, 0, tables.len() as i32]), vec![0; 6]].concat();
    let mut at = 12 + tables.len() * 16;
    let mut body = Vec::new();
    for (tag, t) in &tables {
        out.extend_from_slice(&tag[..]);
        out.extend([0; 4]);
        out.extend((at as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        body.extend_from_slice(t);
        body.resize(body.len().next_multiple_of(4), 0);
        at = 12 + tables.len() * 16 + body.len();
    }
    out.extend(body);
    out
}

// -----| a program |-----

/// A PE32+ with one section holding imports (by name and by ordinal),
/// exports (a function, a forwarder, one by number only), a TLS directory
/// and relocations (one across a page).
pub fn pe() -> Vec<u8> {
    const RVA: u32 = 0x1000;
    let mut s = vec![0u8; 0x1200];
    let base = 0x1_4000_0000u64;
    // Imports at 0, their thunks at 0x40 (names) and 0x60 (addresses).
    for (at, v) in [(0, RVA + 0x40), (12, RVA + 0x80), (16, RVA + 0x60)] {
        put32(&mut s, at, v);
    }
    for t in [0x40, 0x60] {
        put64(&mut s, t, (RVA + 0x90) as u64);
        put64(&mut s, t + 8, 1 << 63 | 7);
    }
    s[0x80..0x8D].copy_from_slice(b"kernel32.dll\0");
    s[0x92..0x9E].copy_from_slice(b"ExitProcess\0");
    // Exports at 0x100: three functions, two names.
    let e = 0x100;
    for (at, v) in [(16, 1), (20, 3), (24, 2), (28, RVA + 0x140), (32, RVA + 0x150), (36, RVA + 0x158)] {
        put32(&mut s, e + at, v);
    }
    for (at, v) in [(0x140, 0x1300), (0x144, RVA + 0x170), (0x148, 0x1310), (0x150, RVA + 0x160), (0x154, RVA + 0x166)] {
        put32(&mut s, at, v);
    }
    put16(&mut s, 0x15A, 1);
    s[0x160..0x166].copy_from_slice(b"alpha\0");
    s[0x166..0x16B].copy_from_slice(b"beta\0");
    s[0x170..0x17F].copy_from_slice(b"ntdll.RtlAlpha\0"[..15].try_into().unwrap());
    // TLS at 0x200: a template, the index, one callback.
    for (at, v) in [(0, 0x240), (8, 0x250), (16, 0x260), (24, 0x268)] {
        put64(&mut s, 0x200 + at, base + RVA as u64 + v);
    }
    put32(&mut s, 0x220, 8);
    put64(&mut s, 0x268, base + 0x1300);
    // Relocations at 0x280: the TLS directory's, the callback, one that crosses into the next page.
    let list: [u16; 6] = [0xA200, 0xA208, 0xA210, 0xA218, 0xA268, 0xAFFC];
    put32(&mut s, 0x280, RVA);
    put32(&mut s, 0x284, 8 + 12);
    for (i, r) in list.iter().enumerate() {
        put16(&mut s, 0x288 + i * 2, *r);
    }
    put64(&mut s, 0xFFC, base + 0x1234);

    let mut f = vec![0u8; 0x200];
    f[..2].copy_from_slice(b"MZ");
    put32(&mut f, 0x3C, 0x40);
    f[0x40..0x44].copy_from_slice(b"PE\0\0");
    put16(&mut f, 0x44, 0x8664);
    put16(&mut f, 0x46, 1);
    put16(&mut f, 0x54, 112 + 128);
    put16(&mut f, 0x56, 0x22);
    let o = 0x58;
    put16(&mut f, o, 0x20B);
    put32(&mut f, o + 16, 0x1300);
    put64(&mut f, o + 24, base);
    put32(&mut f, o + 32, 0x1000);
    put32(&mut f, o + 36, 0x200);
    put32(&mut f, o + 56, 0x3000);
    put32(&mut f, o + 60, 0x200);
    put16(&mut f, o + 68, 3);
    put32(&mut f, o + 108, 16);
    for (dir, rva, size) in [(0, RVA + 0x100, 0x80), (1, RVA, 40), (5, RVA + 0x280, 20), (9, RVA + 0x200, 40)] {
        put32(&mut f, o + 112 + dir * 8, rva);
        put32(&mut f, o + 116 + dir * 8, size);
    }
    let h = o + 240;
    f[h..h + 5].copy_from_slice(b".text");
    put32(&mut f, h + 8, s.len() as u32);
    put32(&mut f, h + 12, RVA);
    put32(&mut f, h + 16, s.len() as u32);
    put32(&mut f, h + 20, 0x200);
    put32(&mut f, h + 36, 0xE000_0020);
    f.extend(s);
    f
}

/// An ELF64 header with one PT_LOAD.
pub fn elf() -> Vec<u8> {
    let mut f = vec![0u8; 64 + 56];
    f[..5].copy_from_slice(b"\x7FELF\x02");
    put64(&mut f, 24, 0x40_1000);
    put64(&mut f, 32, 64);
    put16(&mut f, 54, 56);
    put16(&mut f, 56, 1);
    put32(&mut f, 64, 1);
    put64(&mut f, 80, 0x40_0000);
    f
}

/// A GIF89a of two 4x4 frames, the second transparent in places.
pub fn gif() -> Vec<u8> {
    let mut g = b"GIF89a".to_vec();
    g.extend([4, 0, 4, 0, 0x81, 0, 0]);
    g.extend([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
    for (delay, flags) in [(10u8, 0u8), (5, 1)] {
        g.extend([0x21, 0xF9, 4, flags, delay, 0, 0, 0]);
        g.extend([0x2C, 0, 0, 0, 0, 4, 0, 4, 0, 0, 2]);
        // 3-bit codes: clear, 16 pixels with a clear often enough, end.
        let mut codes = Vec::new();
        for i in 0..16u8 {
            if i % 2 == 0 {
                codes.push(4);
            }
            codes.push(i % 4);
        }
        codes.push(5);
        let (mut acc, mut n, mut data) = (0u32, 0, Vec::new());
        for c in codes {
            acc |= (c as u32) << n;
            n += 3;
            while n >= 8 {
                data.push(acc as u8);
                acc >>= 8;
                n -= 8;
            }
        }
        data.push(acc as u8);
        g.push(data.len() as u8);
        g.extend(data);
        g.push(0);
    }
    g.push(0x3B);
    g
}

/// A .ico file: 4 x 4 with 8 bits (red, its left column clear) and 8 x 8
/// with 32 (blue, half clear).
pub fn ico() -> Vec<u8> {
    let (small, big) = (icon_small(), icon_big());
    let mut f = vec![0, 0, 1, 0, 2, 0];
    let mut at = 6 + 2 * 16;
    for (side, bits, d) in [(4u8, 8u8, &small), (8, 32, &big)] {
        f.extend([side, side, 0, 0, 1, 0, bits, 0]);
        f.extend((d.len() as u32).to_le_bytes());
        f.extend((at as u32).to_le_bytes());
        at += d.len();
    }
    f.extend(small);
    f.extend(big);
    f
}

fn icon_head(side: u32, bits: u16, colours: u32) -> Vec<u8> {
    let mut h = vec![0u8; 40];
    put32(&mut h, 0, 40);
    put32(&mut h, 4, side);
    put32(&mut h, 8, side * 2);
    put16(&mut h, 12, 1);
    put16(&mut h, 14, bits);
    put32(&mut h, 32, colours);
    h
}

fn icon_small() -> Vec<u8> {
    let mut d = icon_head(4, 8, 2);
    d.extend([0, 0, 0, 0, 0, 0, 255, 0]);
    // Rows from the bottom: the bottom one black.
    d.extend([0; 4]);
    d.extend([1; 12]);
    d.extend([0x80, 0, 0, 0].repeat(4));
    d
}

fn icon_big() -> Vec<u8> {
    let mut d = icon_head(8, 32, 0);
    d.extend([255, 0, 0, 128].repeat(64));
    d.extend([0; 32]);
    d
}

/// A program's version, as far as it's read: its description, with an
/// odd number of characters before it and one that writes backwards in it.
fn version() -> Vec<u8> {
    let mut v = vec![0u8; 0x5C + 6];
    v.extend("FileDescription\0\0Rig \u{202E}Browser \0\0".encode_utf16().flat_map(u16::to_le_bytes));
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

/// A program whose resources hold that icon as group 7, and that version.
pub fn icon_program() -> Vec<u8> {
    const RVA: u32 = 0x3000;
    let mut s = Vec::new();
    // The directories: kinds; then for each its numbers; then the language.
    let dir = |s: &mut Vec<u8>, entries: &[(u32, u32)]| {
        s.extend([0u8; 12]);
        s.extend(0u16.to_le_bytes());
        s.extend((entries.len() as u16).to_le_bytes());
        for (id, to) in entries {
            s.extend(id.to_le_bytes());
            s.extend(to.to_le_bytes());
        }
    };
    const DOWN: u32 = 1 << 31;
    dir(&mut s, &[(3, DOWN | 40), (14, DOWN | 72), (16, DOWN | 96)]); // 0
    dir(&mut s, &[(1, DOWN | 120), (2, DOWN | 144)]); // 40
    dir(&mut s, &[(7, DOWN | 168)]); // 72
    dir(&mut s, &[(1, DOWN | 192)]); // 96
    for leaf in [216, 232, 248, 264] { // 120, 144, 168, 192
        dir(&mut s, &[(1033, leaf)]);
    }
    let (small, big) = (icon_small(), icon_big());
    let mut group = vec![0, 0, 1, 0, 2, 0];
    for (side, bits, d, id) in [(4u8, 8u8, &small, 1u8), (8, 32, &big, 2)] {
        group.extend([side, side, 0, 0, 1, 0, bits, 0]);
        group.extend((d.len() as u32).to_le_bytes());
        group.extend([id, 0]);
    }
    let version = version();
    let mut at = 280u32;
    for d in [&small, &big, &group, &version] {
        for v in [RVA + at, d.len() as u32, 0, 0] {
            s.extend(v.to_le_bytes());
        }
        at += d.len() as u32;
    }
    for d in [small, big, group, version] {
        s.extend(d);
    }
    let mut f = pe();
    let from = f.len() as u32;
    let o = 0x58;
    put16(&mut f, 0x46, 2);
    put32(&mut f, o + 112 + 2 * 8, RVA);
    put32(&mut f, o + 116 + 2 * 8, s.len() as u32);
    let h = o + 240 + 40;
    f[h..h + 5].copy_from_slice(b".rsrc");
    put32(&mut f, h + 8, s.len() as u32);
    put32(&mut f, h + 12, RVA);
    put32(&mut f, h + 16, s.len() as u32);
    put32(&mut f, h + 20, from);
    f.extend(s);
    f
}

/// A shortcut as Windows writes one: an ID list, the path in single bytes,
/// texts in UTF-16, a block after them.
pub fn lnk() -> Vec<u8> {
    let mut f = vec![0u8; 0x4C];
    f[..20].copy_from_slice(&[0x4C, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    put32(&mut f, 0x14, 0x80 | 0x20 | 0x10 | 8 | 2 | 1);
    put32(&mut f, 0x18, 0x20);
    put32(&mut f, 0x3C, 3);
    f.extend([6, 0, 4, 0, 0xAA, 0xBB, 0, 0]); // the ID list
    let base = b"C:\\test\\\0";
    let rest = b"a.exe\0";
    let info = 0x1C + 0x11 + base.len() + rest.len();
    let base_at = 0x1C + 0x11;
    for v in [info, 0x1C, 1, 0x1C, base_at, 0, base_at + base.len(), 0x11, 3, 0x307A_8A81, 0x10] {
        f.extend((v as u32).to_le_bytes());
    }
    f.push(0);
    f.extend(base);
    f.extend(rest);
    for t in [".\\a.exe", "C:\\test", "-v \"é\""] {
        let u: Vec<u16> = t.encode_utf16().collect();
        f.extend((u.len() as u16).to_le_bytes());
        f.extend(u.iter().flat_map(|c| c.to_le_bytes()));
    }
    f.extend([0x10, 0, 0, 0, 5, 0, 0, 0xA0, 0x25, 0, 0, 0, 0xD5, 0, 0, 0, 0, 0, 0, 0]);
    f
}
