//! Windows Installer's (win32/msi): cabinets, compound files, the tables in
//! them, and conditions.

#[path = "../../../win32/msi/src/cab.rs"]
pub mod cab;
#[path = "../../../win32/msi/src/cfb.rs"]
pub mod cfb;
#[path = "../../../win32/msi/src/expr.rs"]
pub mod expr;
#[path = "../../../win32/msi/src/huffman.rs"]
pub mod huffman;
#[path = "../../../win32/msi/src/lzx.rs"]
pub mod lzx;
#[path = "../../../win32/msi/src/mszip.rs"]
pub mod mszip;
#[path = "../../../win32/msi/src/table.rs"]
pub mod table;

use std::collections::BTreeMap;

pub struct Memory<'a>(pub &'a [u8]);

impl cab::Source for Memory<'_> {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read(&self, at: u64, to: &mut [u8]) -> bool {
        let from = usize::try_from(at).ok().and_then(|a| self.0.get(a..a.checked_add(to.len())?));
        from.map(|b| to.copy_from_slice(b)).is_some()
    }
}

/// Keeps the files it's given, as long as they're not too much.
#[derive(Default)]
pub struct Files {
    open: BTreeMap<usize, (String, u32, Vec<u8>)>,
    pub done: BTreeMap<String, Vec<u8>>,
    bytes: usize,
}

impl cab::Sink for Files {
    fn begin(&mut self, file: usize, name: &str, size: u32) -> bool {
        assert!(self.open.insert(file, (name.into(), size, Vec::new())).is_none());
        true
    }
    fn data(&mut self, file: usize, bytes: &[u8]) -> bool {
        self.bytes += bytes.len();
        self.open.get_mut(&file).unwrap().2.extend_from_slice(bytes);
        self.bytes < 8 << 20
    }
    fn end(&mut self, file: usize) -> bool {
        let (name, size, data) = self.open.remove(&file).unwrap();
        assert_eq!(data.len(), size as usize);
        self.done.insert(name, data);
        true
    }
}

pub fn ascii(b: &[u8], _code_page: u32) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A package of one file, made with wixl; its cabinet is MSZIP.
pub const SMALL: &[u8] = include_bytes!("small.msi");

// -----| an LZX cabinet, made here |-----

/// LZX's bits: 16 at a time, the first the highest.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    word: u32,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.word = self.word << 1 | (v >> i & 1);
            self.n += 1;
            if self.n == 16 {
                self.out.extend((self.word as u16).to_le_bytes());
                (self.word, self.n) = (0, 0);
            }
        }
    }
}

/// `text`, then `len` bytes from `back` before its end, as one LZX block.
/// The codes are the simplest that are complete: the main one's first 16
/// symbols have 8 bits and the other 480 have 9, the lengths' first 7 have 7
/// bits and the other 242 have 8.
fn lzx_block(text: &[u8], back: u32, len: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(0, 1); // no x86 calls to put back
    b.put(1, 3); // a verbatim block
    b.put(text.len() as u32 + len, 24);
    let mut lengths = |b: &mut Bits, of: &[u32]| {
        // Their own code: 17 - length, of which two are used, 1 bit each.
        let (short, long) = (17 - of.iter().min().unwrap(), 17 - of.iter().max().unwrap());
        for s in 0..20 {
            b.put((s == short || s == long) as u32, 4);
        }
        for &l in of {
            let is = 17 - l;
            b.put(if short == long { 0 } else { (is == short.max(long)) as u32 }, 1);
        }
    };
    let main: Vec<u32> = (0..496).map(|s| if s < 16 { 8 } else { 9 }).collect();
    lengths(&mut b, &main[..256]);
    // The second part has one length only: two symbols, one of them unused.
    for s in 0..20 {
        b.put((s == 8 || s == 9) as u32, 4);
    }
    for _ in 256..496 {
        b.put(0, 1);
    }
    let second: Vec<u32> = (0..249).map(|s| if s < 7 { 7 } else { 8 }).collect();
    lengths(&mut b, &second);
    let symbol = |b: &mut Bits, s: u32| if s < 16 { b.put(s, 8) } else { b.put(32 + s - 16, 9) };
    for &c in text {
        symbol(&mut b, c as u32);
    }
    // Where from: a slot, and bits after it.
    let (mut slot, mut base) = (0, 0);
    let bits = |slot: u32| if slot < 4 { 0 } else { slot / 2 - 1 };
    while back + 2 >= base + (1 << bits(slot)) {
        base += 1 << bits(slot);
        slot += 1;
    }
    symbol(&mut b, 256 + slot * 8 + 7);
    let s = len - 9;
    if s < 7 { b.put(s, 7) } else { b.put(14 + s - 7, 8) }
    b.put(back + 2 - base, bits(slot));
    b.put(0, 15);
    b.out
}

pub fn lzx_cabinet() -> (Vec<u8>, Vec<u8>) {
    let text = b"One file, packed with LZX; ";
    let mut all = text.to_vec();
    for i in 0..100 {
        all.push(all[i]);
    }
    let packed = lzx_block(text, text.len() as u32, 100);
    let mut d = b"MSCF\0\0\0\0".to_vec();
    let name = b"lzx.txt\0";
    let (files, data) = (36 + 8, 36 + 8 + 16 + name.len());
    let size = data + 8 + packed.len();
    for v in [size as u32, 0, files as u32, 0] {
        d.extend(v.to_le_bytes());
    }
    d.extend([3, 1]);
    for v in [1u16, 1, 0, 1, 0] {
        d.extend(v.to_le_bytes());
    }
    d.extend((data as u32).to_le_bytes());
    for v in [1u16, 0x0F03] {
        d.extend(v.to_le_bytes());
    }
    d.extend((all.len() as u32).to_le_bytes());
    d.extend([0; 4]);
    for v in [0u16, 0x5C21, 0, 0x20] {
        d.extend(v.to_le_bytes());
    }
    d.extend(name);
    d.extend([0; 4]); // no checksum
    d.extend((packed.len() as u16).to_le_bytes());
    d.extend((all.len() as u16).to_le_bytes());
    d.extend(packed);
    (d, all)
}

// -----| what's fuzzed |-----

pub fn cabinet(d: &[u8]) {
    let _ = cab::unpack(&Memory(d), &mut Files::default());
}

pub fn package(d: &[u8]) {
    let Ok(db) = table::Database::open(Memory(d), ascii) else { return };
    let mut cells = 0;
    for t in db.tables.keys() {
        for r in db.rows(t) {
            for c in ["Name", "Sequence", "FileName", "Component_"] {
                r.text(c);
                r.some_int(c);
            }
            cells += 1;
            if cells > 5000 {
                return;
            }
        }
    }
    for m in db.rows("Media") {
        if let Some(s) = db.open_stream(m.text("Cabinet").trim_start_matches('#')) {
            let _ = cab::unpack(&s, &mut Files::default());
        }
    }
    if let Some(s) = db.stream("\u{5}SummaryInformation") {
        for id in [1, 7, 9, 14, 15] {
            table::summary(&s, id, ascii);
        }
    }
}

pub struct Some5;

impl expr::Names for Some5 {
    fn property(&self, n: &str) -> String {
        match n {
            "A" => "5",
            "B" => "abc",
            "N" => "B",
            "DIR" => "C:\\x\\",
            "VersionNT" => "1000",
            "ServicePackLevel" => "0",
            _ => "",
        }
        .into()
    }
    fn environment(&self, n: &str) -> String {
        format!("env{n}")
    }
    fn feature(&self, n: &str, action: bool) -> Option<i32> {
        (n == "F").then_some(if action { 3 } else { 2 })
    }
    fn component(&self, n: &str, action: bool) -> Option<i32> {
        (n == "C").then_some(if action { -1 } else { 2 })
    }
    fn file(&self, k: &str) -> Option<String> {
        Some(format!("C:\\{k}"))
    }
    fn component_folder(&self, k: &str) -> Option<String> {
        (k == "C").then(|| "C:\\c\\".into())
    }
}

pub fn condition(d: &[u8]) {
    let s = String::from_utf8_lossy(d);
    expr::holds(&s, &Some5);
    expr::format(&s, &Some5);
    expr::version(&s);
    if let Some(p) = expr::packed(&s) {
        assert!(expr::packed(&p).unwrap().eq_ignore_ascii_case(&s.replace(['{', '}', '-'], "")));
    }
    expr::unpacked(&s);
}
