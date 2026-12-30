//! Cabinets ([MS-CAB]): the packed files in, or beside, an installer.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::huffman::Damaged;
use super::lzx::Lzx;
use super::mszip;

/// Where a cabinet is read from.
pub trait Source {
    fn len(&self) -> u64;
    /// All of `to`, from `at`.
    fn read(&self, at: u64, to: &mut [u8]) -> bool;
}

/// Who gets the files. Files that are the same may be in a cabinet once, so
/// several can be given at a time: `file` says which.
pub trait Sink {
    /// A file begins: is it wanted?
    fn begin(&mut self, file: usize, name: &str, size: u32) -> bool;
    /// More of it. False stops the unpacking.
    fn data(&mut self, file: usize, bytes: &[u8]) -> bool;
    /// All of it has been given. False stops the unpacking.
    fn end(&mut self, file: usize) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Damaged,
    /// Continued from or in another cabinet, or packed in a way (Quantum)
    /// that nothing makes any more.
    Unknown,
    /// The files' taker stopped it.
    Stopped,
}

impl From<Damaged> for Fault {
    fn from(_: Damaged) -> Fault {
        Fault::Damaged
    }
}

struct File {
    name: String,
    size: u32,
    at: u32,
    folder: u16,
}

struct Folder {
    at: u64,
    blocks: u16,
    packing: u16,
}

struct Reader<'a> {
    from: &'a dyn Source,
    at: u64,
}

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Result<Vec<u8>, Fault> {
        let mut b = vec![0; n];
        if !self.from.read(self.at, &mut b) {
            return Err(Fault::Damaged);
        }
        self.at += n as u64;
        Ok(b)
    }
    /// Text up to a NUL.
    fn text(&mut self) -> Result<Vec<u8>, Fault> {
        let mut out = Vec::new();
        loop {
            let n = 64.min(self.from.len().saturating_sub(self.at)) as usize;
            if n == 0 || out.len() > 1024 {
                return Err(Fault::Damaged);
            }
            let b = self.bytes(n)?;
            if let Some(i) = b.iter().position(|&c| c == 0) {
                out.extend_from_slice(&b[..i]);
                self.at -= (n - i - 1) as u64;
                return Ok(out);
            }
            out.extend_from_slice(&b);
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A block's checksum: its words, one over the other. The bytes over count
/// from the highest down.
fn checksum(data: &[u8], seed: u32) -> u32 {
    let words = data.chunks_exact(4);
    let rest = words.remainder().iter().fold(0u32, |v, &b| v << 8 | b as u32);
    words.fold(seed, |s, w| s ^ u32_at(w, 0)) ^ rest
}

enum Unpack {
    Stored,
    Mszip,
    Lzx(Lzx),
}

/// Give every file in the cabinet to `sink`, in the order they're in.
pub fn unpack(from: &dyn Source, sink: &mut dyn Sink) -> Result<(), Fault> {
    let mut r = Reader { from, at: 0 };
    let h = r.bytes(36)?;
    if &h[..4] != b"MSCF" || h[25] != 1 {
        return Err(Fault::Damaged);
    }
    let (files_at, folders, files, flags) = (u32_at(&h, 16), u16_at(&h, 26), u16_at(&h, 28), u16_at(&h, 30));
    let (mut in_folder, mut in_block) = (0, 0);
    if flags & 4 != 0 {
        let b = r.bytes(4)?;
        (in_folder, in_block) = (b[2] as usize, b[3] as usize);
        r.at += u16_at(&b, 0) as u64;
    }
    // The cabinets before and after: names and disks.
    for _ in 0..(flags & 1) * 2 + (flags >> 1 & 1) * 2 {
        r.text()?;
    }
    let mut parts = Vec::new();
    for _ in 0..folders {
        let b = r.bytes(8 + in_folder)?;
        parts.push(Folder { at: u32_at(&b, 0) as u64, blocks: u16_at(&b, 4), packing: u16_at(&b, 6) });
    }
    r.at = files_at as u64;
    let mut list = Vec::new();
    for _ in 0..files {
        let b = r.bytes(16)?;
        let name = String::from_utf8_lossy(&r.text()?).into_owned();
        list.push(File { name, size: u32_at(&b, 0), at: u32_at(&b, 4), folder: u16_at(&b, 8) });
    }
    if list.iter().any(|f| f.folder >= 0xFFFD) {
        return Err(Fault::Unknown);
    }
    if list.iter().any(|f| f.folder as usize >= parts.len()) {
        return Err(Fault::Damaged);
    }
    for (i, p) in parts.iter().enumerate() {
        let mut mine: Vec<(usize, &File)> = list.iter().enumerate().filter(|(_, f)| f.folder as usize == i).collect();
        mine.sort_by_key(|(_, f)| f.at);
        folder(from, p, in_block, &mine, sink)?;
    }
    Ok(())
}

/// The files of a folder, given out as what they're in is unpacked.
struct Giving<'a, 'b> {
    /// Those still to begin, by where they do.
    files: &'a [(usize, &'a File)],
    /// The wanted ones that have begun.
    begun: Vec<(usize, &'a File)>,
    sink: &'b mut dyn Sink,
}

impl Giving<'_, '_> {
    /// `data`: what's in the folder from `at`. True once every file is given.
    fn give(&mut self, data: &[u8], at: u64) -> Result<bool, Fault> {
        let end = at + data.len() as u64;
        while let Some(&(i, f)) = self.files.first().filter(|(_, f)| (f.at as u64) < end + (f.size == 0) as u64) {
            if self.sink.begin(i, &f.name, f.size) {
                self.begun.push((i, f));
            }
            self.files = &self.files[1..];
        }
        let mut n = 0;
        while let Some(&(i, f)) = self.begun.get(n) {
            let last = f.at as u64 + f.size as u64;
            let (a, b) = ((f.at as u64).max(at), last.min(end));
            if b > a && !self.sink.data(i, &data[(a - at) as usize..(b - at) as usize]) {
                return Err(Fault::Stopped);
            }
            if last > end {
                n += 1;
                continue;
            }
            self.begun.remove(n);
            if !self.sink.end(i) {
                return Err(Fault::Stopped);
            }
        }
        Ok(self.files.is_empty() && self.begun.is_empty())
    }
}

fn folder(from: &dyn Source, p: &Folder, in_block: usize, files: &[(usize, &File)], sink: &mut dyn Sink) -> Result<(), Fault> {
    let mut how = match p.packing & 0xF {
        0 => Unpack::Stored,
        1 => Unpack::Mszip,
        3 => Unpack::Lzx(Lzx::new(p.packing as u32 >> 8 & 0x1F)?),
        _ => return Err(Fault::Unknown),
    };
    let mut r = Reader { from, at: p.at };
    let mut giving = Giving { files, begun: Vec::new(), sink };
    // What the last block (MSZIP: two) held, and where in the folder the next
    // one starts.
    let mut out: Vec<u8> = Vec::new();
    let mut at = 0u64;
    if giving.give(&[], 0)? {
        return Ok(());
    }
    for _ in 0..p.blocks {
        let b = r.bytes(8 + in_block)?;
        let (sum, packed, size) = (u32_at(&b, 0), u16_at(&b, 4) as usize, u16_at(&b, 6) as usize);
        let data = r.bytes(packed)?;
        if sum != 0 && sum != checksum(&b[4..], checksum(&data, 0)) || size > 32768 {
            return Err(Fault::Damaged);
        }
        // (It goes on in another cabinet.)
        if size == 0 {
            return Err(Fault::Unknown);
        }
        match &mut how {
            Unpack::Stored if packed == size => out = data,
            Unpack::Stored => return Err(Fault::Damaged),
            Unpack::Mszip => {
                // The block before stays, for this one to repeat.
                out.drain(..out.len().saturating_sub(32768));
                mszip::block(&data, &mut out, size)?;
            }
            Unpack::Lzx(l) => {
                out.clear();
                l.frame(&data, &mut out, size)?;
            }
        }
        if giving.give(&out[out.len() - size..], at)? {
            return Ok(());
        }
        at += size as u64;
    }
    Err(Fault::Damaged)
}
