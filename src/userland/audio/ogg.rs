//! Ogg pages: found, checked (CRC) and put back together into packets, for
//! one stream of the file.

use alloc::vec::Vec;

use super::bits::{crc, crc_table};
use super::{Input, Result};

static CRC32: [u32; 256] = crc_table(32, 0x04C1_1DB7);

/// The biggest a page can be: its header, 255 segments, 255 bytes each.
const PAGE_MAX: usize = 27 + 255 + 255 * 255;
/// No more of a packet than this is kept (a comment header with a large
/// picture in it is the biggest there is).
const PACKET_MAX: usize = 8 << 20;

#[derive(Clone)]
pub struct Page {
    /// Where it is in the file, and where it ends.
    pub at: u64,
    pub end: u64,
    /// It starts with the rest of a packet.
    pub continued: bool,
    /// The stream starts, ends with it.
    pub first: bool,
    pub last: bool,
    /// The samples there are up to the last packet that ends in it.
    pub granule: Option<u64>,
    pub serial: u32,
    pub sequence: u32,
    /// Its packets' lengths; `open` if the last goes on in the next page.
    pub lengths: Vec<usize>,
    pub open: bool,
}

/// The page that starts at `at`, if one does.
fn page(input: &mut Input, at: u64) -> Result<Option<Page>> {
    let b = input.bytes(at, PAGE_MAX)?;
    if b.len() < 27 || !b.starts_with(b"OggS") || b[4] != 0 {
        return Ok(None);
    }
    let n = |r: core::ops::Range<usize>| b[r].iter().rev().fold(0u64, |v, &b| v << 8 | b as u64);
    let head = 27 + b[26] as usize;
    let Some(table) = b.get(27..head) else { return Ok(None) };
    let size: usize = head + table.iter().map(|&l| l as usize).sum::<usize>();
    let Some(all) = b.get(..size) else { return Ok(None) };
    // Its CRC, with the CRC's own bytes as zeros.
    let mut c = crc(&CRC32, 0, &all[..22]);
    c = crc(&CRC32, c, &[0; 4]);
    c = crc(&CRC32, c, &all[26..]);
    if c as u64 != n(22..26) {
        return Ok(None);
    }
    let mut lengths = Vec::new();
    let (mut len, mut open) = (0, false);
    for &l in table {
        len += l as usize;
        open = l == 255;
        if !open {
            lengths.push(len);
            len = 0;
        }
    }
    if open {
        lengths.push(len);
    }
    let granule = n(6..14);
    Ok(Some(Page {
        at,
        end: at + size as u64,
        continued: b[5] & 1 != 0,
        first: b[5] & 2 != 0,
        last: b[5] & 4 != 0,
        granule: (granule < 1 << 62).then_some(granule),
        serial: n(14..18) as u32,
        sequence: n(18..22) as u32,
        lengths,
        open,
    }))
}

/// The first page at or after `at` and before `end`, of stream `serial` if
/// given.
pub fn find_page(input: &mut Input, mut at: u64, end: u64, serial: Option<u32>) -> Result<Option<Page>> {
    while at < end {
        if let Some(p) = page(input, at)? {
            if serial.is_none_or(|s| s == p.serial) {
                return Ok(Some(p));
            }
            at = p.end;
            continue;
        }
        let b = input.bytes(at, 32 * 1024)?;
        if b.len() < 27 {
            break;
        }
        at += match b[1..].windows(4).position(|w| w == b"OggS") {
            Some(i) => i + 1,
            None => b.len() - 3,
        } as u64;
    }
    Ok(None)
}

pub struct Packet {
    pub data: Vec<u8>,
    /// The page's granule, if this is the last packet that ends in it.
    pub granule: Option<u64>,
    /// The last of the stream.
    pub last: bool,
}

/// Reads one stream's packets in turn.
pub struct Packets {
    pub serial: u32,
    /// The page being read, the next packet in it, and where that is.
    page: Option<Page>,
    index: usize,
    data_at: u64,
    /// Where to look for the next page.
    next: u64,
    /// The start of a packet that goes on in the next page.
    partial: Option<Vec<u8>>,
    sequence: Option<u32>,
}

impl Packets {
    pub fn new(serial: u32, at: u64) -> Packets {
        Packets { serial, page: None, index: 0, data_at: 0, next: at, partial: None, sequence: None }
    }

    /// Start again at the first page at or after `at`.
    pub fn go_to(&mut self, at: u64) {
        *self = Packets::new(self.serial, at);
    }

    /// Where the page after the one being read is, or is looked for.
    pub fn next_at(&self) -> u64 {
        self.next
    }

    pub fn next(&mut self, input: &mut Input) -> Result<Option<Packet>> {
        loop {
            let Some(p) = &self.page else {
                let end = input.len();
                let Some(p) = find_page(input, self.next, end, Some(self.serial))? else { return Ok(None) };
                // One missing or damaged: what it finished is lost.
                if self.sequence.is_some_and(|s| s.wrapping_add(1) != p.sequence) {
                    self.partial = None;
                }
                self.sequence = Some(p.sequence);
                self.index = 0;
                self.data_at = p.end - p.lengths.iter().sum::<usize>() as u64;
                if !p.continued {
                    self.partial = None;
                } else if self.partial.is_none() && !p.lengths.is_empty() {
                    // The end of a packet whose start isn't here.
                    self.data_at += p.lengths[0] as u64;
                    self.index = 1;
                }
                self.next = p.end;
                self.page = Some(p);
                continue;
            };
            let Some(&len) = p.lengths.get(self.index) else {
                if p.last {
                    return Ok(None);
                }
                self.page = None;
                continue;
            };
            let mut data = self.partial.take().unwrap_or_default();
            let room = PACKET_MAX.saturating_sub(data.len());
            data.extend_from_slice(input.bytes(self.data_at, len.min(room))?);
            self.data_at += len as u64;
            self.index += 1;
            let left = p.lengths.len() - self.index;
            if left == 0 && p.open {
                self.partial = Some(data);
                continue;
            }
            // The last one that ends in this page has its granule.
            let ends = left == 0 || (left == 1 && p.open);
            return Ok(Some(Packet { data, granule: if ends { p.granule } else { None }, last: ends && p.last }));
        }
    }
}
