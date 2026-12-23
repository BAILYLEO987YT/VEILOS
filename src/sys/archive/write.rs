//! Making a zip: each file is deflated as it comes, and its header, written
//! first with nothing known, is written again once its sizes and CRC are.

use alloc::vec::Vec;

use super::deflate::Deflater;
use super::{crc32, UNIX_EPOCH};

/// Written at a time, at a multiple of this in the file.
const CHUNK: usize = 256 * 1024;
/// The list of files is kept in memory until the end: at most this much.
const MAX_LIST: usize = 32 * 1024 * 1024;
/// A file this large, or larger, gets the ZIP64 fields: data that doesn't
/// compress grows a little, and must still fit the 32-bit one without them.
const BIG: u64 = 0xFF00_0000;
const MAX32: u64 = 0xFFFF_FFFF;

/// When a file was last changed, as a zip says it.
#[derive(Clone, Copy, Default)]
pub struct Stamp {
    /// The date and time on the clock here (to_dos).
    pub dos: (u16, u16),
    /// The same as seconds since 1601, UTC.
    pub utc: i64,
}

pub enum Failed<E> {
    /// `out` refused it.
    Out(E),
    /// The archive holds as many files as VEILOS can list.
    TooMany,
    /// A file grew past 4 GB while it was read.
    Grew,
}

struct Current {
    name: Vec<u8>,
    is_dir: bool,
    stamp: Stamp,
    big: bool,
    at: u64,
    data: u64,
    crc: u32,
    size: u64,
}

pub struct Writer<'a, E> {
    /// Write these bytes at this place in the file.
    out: &'a mut dyn FnMut(u64, &[u8]) -> Result<(), E>,
    /// What's not written yet, from `buf_at` on.
    buf: Vec<u8>,
    buf_at: u64,
    list: Vec<u8>,
    count: u64,
    deflater: Deflater,
    now: Option<Current>,
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

impl Current {
    fn method(&self) -> u16 {
        if self.size == 0 { 0 } else { 8 }
    }

    /// What the local header and the list have in common, from the version
    /// needed to the name's length.
    fn common(&self, b: &mut Vec<u8>, packed: u64, zip64: bool) {
        put16(b, if zip64 { 45 } else { 20 });
        put16(b, if self.name.is_ascii() { 0 } else { 0x800 });
        put16(b, self.method());
        put16(b, self.stamp.dos.1);
        put16(b, self.stamp.dos.0);
        put32(b, self.crc);
        put32(b, if zip64 { MAX32 } else { packed } as u32);
        put32(b, if zip64 { MAX32 } else { self.size } as u32);
        put16(b, self.name.len() as u16);
    }

    /// The Unix time, which has a zone (UTC), if it fits.
    fn time_field(&self) -> Vec<u8> {
        let mut x = Vec::new();
        if let Ok(t) = i32::try_from(self.stamp.utc - UNIX_EPOCH) {
            put16(&mut x, 0x5455);
            put16(&mut x, 5);
            x.push(1);
            put32(&mut x, t as u32);
        }
        x
    }

    fn local(&self, packed: u64) -> Vec<u8> {
        let mut x = self.time_field();
        if self.big {
            put16(&mut x, 1);
            put16(&mut x, 16);
            put64(&mut x, self.size);
            put64(&mut x, packed);
        }
        let mut b = Vec::with_capacity(30 + self.name.len() + x.len());
        put32(&mut b, 0x0403_4B50);
        self.common(&mut b, packed, self.big);
        put16(&mut b, x.len() as u16);
        b.extend_from_slice(&self.name);
        b.extend_from_slice(&x);
        b
    }

    fn listed(&self, packed: u64) -> Vec<u8> {
        let mut x = self.time_field();
        let far = self.at >= MAX32;
        if self.big || far {
            put16(&mut x, 1);
            put16(&mut x, if self.big { 16 } else { 0 } + if far { 8 } else { 0 });
            if self.big {
                put64(&mut x, self.size);
                put64(&mut x, packed);
            }
            if far {
                put64(&mut x, self.at);
            }
        }
        let mut b = Vec::with_capacity(46 + self.name.len() + x.len());
        put32(&mut b, 0x0201_4B50);
        // Made by version 4.5 on a FAT file system: the attributes are DOS's.
        put16(&mut b, 45);
        self.common(&mut b, packed, self.big);
        put16(&mut b, x.len() as u16);
        put16(&mut b, 0); // comment
        put16(&mut b, 0); // disk
        put16(&mut b, 0); // internal attributes
        put32(&mut b, if self.is_dir { 0x10 } else { 0x20 });
        put32(&mut b, self.at.min(MAX32) as u32);
        b.extend_from_slice(&self.name);
        b.extend_from_slice(&x);
        b
    }
}

impl<'a, E> Writer<'a, E> {
    pub fn new(out: &'a mut dyn FnMut(u64, &[u8]) -> Result<(), E>) -> Writer<'a, E> {
        Writer {
            out,
            buf: Vec::with_capacity(CHUNK + 128 * 1024),
            buf_at: 0,
            list: Vec::new(),
            count: 0,
            deflater: Deflater::new(),
            now: None,
        }
    }

    fn pos(&self) -> u64 {
        self.buf_at + self.buf.len() as u64
    }

    /// Write what's gathered, up to a multiple of CHUNK in the file; or all.
    fn flush(&mut self, all: bool) -> Result<(), Failed<E>> {
        let end = self.pos();
        let to = if all { end } else { end - end % CHUNK as u64 };
        if to > self.buf_at {
            let n = (to - self.buf_at) as usize;
            (self.out)(self.buf_at, &self.buf[..n]).map_err(Failed::Out)?;
            self.buf.drain(..n);
            self.buf_at = to;
        }
        Ok(())
    }

    /// Write `b` over what's at `at` already.
    fn patch(&mut self, at: u64, b: &[u8]) -> Result<(), Failed<E>> {
        let early = self.buf_at.saturating_sub(at).min(b.len() as u64) as usize;
        if early > 0 {
            (self.out)(at, &b[..early]).map_err(Failed::Out)?;
        }
        if early < b.len() {
            let k = (at + early as u64 - self.buf_at) as usize;
            self.buf[k..k + b.len() - early].copy_from_slice(&b[early..]);
        }
        Ok(())
    }

    /// Go back to `at`: what's after it is written over.
    fn back_to(&mut self, at: u64) {
        if at >= self.buf_at {
            self.buf.truncate((at - self.buf_at) as usize);
        } else {
            self.buf.clear();
            self.buf_at = at;
        }
    }

    /// Start a file or folder named `name` ("folder/file"; a folder's ends
    /// with "/"), about `size` bytes long.
    pub fn start(&mut self, name: &str, stamp: Stamp, size: u64) -> Result<(), Failed<E>> {
        if self.list.len() + name.len() + 128 > MAX_LIST || self.list.try_reserve(name.len() + 128).is_err() {
            return Err(Failed::TooMany);
        }
        let mut c = Current {
            name: Vec::from(name.as_bytes()),
            is_dir: name.ends_with('/'),
            stamp,
            big: size >= BIG,
            at: self.pos(),
            data: 0,
            crc: 0,
            size: 0,
        };
        let h = c.local(0);
        self.buf.extend_from_slice(&h);
        c.data = self.pos();
        self.deflater.reset();
        self.now = Some(c);
        Ok(())
    }

    /// More of the file's contents.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Failed<E>> {
        let Some(c) = self.now.as_mut() else { return Ok(()) };
        c.crc = crc32(c.crc, data);
        c.size += data.len() as u64;
        if !c.big && c.size > BIG {
            return Err(Failed::Grew);
        }
        self.deflater.write(data, &mut self.buf);
        if self.buf.len() >= CHUNK { self.flush(false) } else { Ok(()) }
    }

    /// The file is all there.
    pub fn end(&mut self) -> Result<(), Failed<E>> {
        let Some(c) = self.now.take() else { return Ok(()) };
        if c.size > 0 {
            self.deflater.finish(&mut self.buf);
        }
        let packed = self.pos() - c.data;
        self.patch(c.at, &c.local(packed))?;
        self.list.extend_from_slice(&c.listed(packed));
        self.count += 1;
        Ok(())
    }

    /// The file couldn't be read: leave it out.
    pub fn abandon(&mut self) {
        if let Some(c) = self.now.take() {
            self.back_to(c.at);
        }
    }

    /// How many files and folders are in it.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The list and the end. How long the archive is: the file may be
    /// longer, if what was abandoned was.
    pub fn finish(mut self) -> Result<u64, Failed<E>> {
        let (at, len) = (self.pos(), self.list.len() as u64);
        let list = core::mem::take(&mut self.list);
        for part in list.chunks(CHUNK) {
            self.buf.extend_from_slice(part);
            self.flush(false)?;
        }
        let b = &mut self.buf;
        if self.count >= 0xFFFF || at >= MAX32 || len >= MAX32 {
            let end = at + len;
            put32(b, 0x0606_4B50);
            put64(b, 44);
            put16(b, 45);
            put16(b, 45);
            put32(b, 0);
            put32(b, 0);
            put64(b, self.count);
            put64(b, self.count);
            put64(b, len);
            put64(b, at);
            put32(b, 0x0706_4B50);
            put32(b, 0);
            put64(b, end);
            put32(b, 1);
        }
        put32(b, 0x0605_4B50);
        put32(b, 0);
        put16(b, self.count.min(0xFFFF) as u16);
        put16(b, self.count.min(0xFFFF) as u16);
        put32(b, len.min(MAX32) as u32);
        put32(b, at.min(MAX32) as u32);
        put16(b, 0);
        self.flush(true)?;
        Ok(self.pos())
    }
}
