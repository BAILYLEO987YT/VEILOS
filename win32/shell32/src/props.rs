//! The properties a shortcut keeps (its AppUserModel.ID, that it isn't to be
//! pinned, ...), as they are in a .lnk file: its property store block
//! ([MS-SHLLINK] 2.5.7, [MS-PROPSTORE]).
//!
//! The file is anybody's, so nothing in it is trusted. No calls out: it is
//! tested and fuzzed on the host (tools/hosttests).

use alloc::vec::Vec;

pub const VT_CLSID: u16 = 72;
pub const VT_LPWSTR: u16 = 31;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Value {
    /// A number or truth value: its VT_*, and its bytes with zeros after.
    Plain(u16, [u8; 8]),
    Text(Vec<u16>),
    Guid([u8; 16]),
}

/// One property: its PROPERTYKEY (a GUID and a number) and value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Prop {
    pub set: [u8; 16],
    pub id: u32,
    pub value: Value,
}

/// The block's signature in a .lnk file.
pub const BLOCK: u32 = 0xA000_0009;
/// Each set of properties starts so: "1SPS".
const VERSION: u32 = 0x5350_5331;
/// The set whose properties have names instead of numbers.
const NAMED: [u8; 16] = [0x05, 0xD5, 0xCD, 0xD5, 0x9C, 0x2E, 0x1B, 0x10, 0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE];

/// How many bytes a plain value has: None for the kinds that aren't.
pub fn plain_size(vt: u16) -> Option<usize> {
    Some(match vt {
        16 | 17 => 1,
        2 | 11 | 18 => 2,
        3 | 4 | 10 | 19 | 22 | 23 => 4,
        5 | 6 | 7 | 20 | 21 | 64 => 8,
        _ => return None,
    })
}

/// The whole block; nothing if there are no properties.
pub fn to_block(props: &[Prop]) -> Vec<u8> {
    if props.is_empty() {
        return Vec::new();
    }
    let mut b = Vec::new();
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&BLOCK.to_le_bytes());
    for (i, first) in props.iter().enumerate() {
        if props[..i].iter().any(|p| p.set == first.set) {
            continue; // Its set is written.
        }
        let start = b.len();
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&first.set);
        for p in props[i..].iter().filter(|p| p.set == first.set) {
            let at = b.len();
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&p.id.to_le_bytes());
            b.push(0);
            let value = b.len();
            let vt = match &p.value {
                Value::Plain(vt, _) => *vt,
                Value::Text(_) => VT_LPWSTR,
                Value::Guid(_) => VT_CLSID,
            };
            b.extend_from_slice(&(vt as u32).to_le_bytes());
            match &p.value {
                Value::Plain(vt, v) => b.extend_from_slice(&v[..plain_size(*vt).unwrap_or(8)]),
                Value::Text(t) => {
                    b.extend_from_slice(&(t.len() as u32 + 1).to_le_bytes());
                    b.extend(t.iter().chain([&0]).flat_map(|u| u.to_le_bytes()));
                }
                Value::Guid(g) => b.extend_from_slice(g),
            }
            b.resize(value + (b.len() - value).next_multiple_of(4), 0);
            size(&mut b, at);
        }
        b.extend_from_slice(&[0; 4]); // No more in the set.
        size(&mut b, start);
    }
    b.extend_from_slice(&[0; 4]); // No more sets.
    size(&mut b, 0);
    b
}

/// What starts at `at` ends here.
fn size(b: &mut [u8], at: usize) {
    let n = (b.len() - at) as u32;
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The next thing in `b` that starts with its own size, and what's after it.
/// None at a size of 0, or one that can't be.
fn next(b: &[u8], least: usize) -> Option<(&[u8], &[u8])> {
    let n = u32_at(b, 0)? as usize;
    (n >= least && n <= b.len()).then(|| b.split_at(n))
}

/// The properties in a .lnk file's blocks (what's after its texts). Kinds
/// that aren't known are left out.
pub fn from_blocks(mut b: &[u8]) -> Vec<Prop> {
    let mut props = Vec::new();
    while let Some((block, rest)) = next(b, 8) {
        b = rest;
        if u32_at(block, 4) != Some(BLOCK) {
            continue;
        }
        let mut sets = &block[8..];
        while let Some((set, rest)) = next(sets, 24) {
            sets = rest;
            let id: [u8; 16] = set[8..24].try_into().unwrap();
            if u32_at(set, 4) != Some(VERSION) || id == NAMED {
                continue;
            }
            let mut values = &set[24..];
            while let Some((v, rest)) = next(values, 13) {
                values = rest;
                let number = u32_at(v, 4).unwrap_or(0);
                if let Some(value) = value(&v[9..]) {
                    put(&mut props, Prop { set: id, id: number, value });
                }
            }
        }
    }
    props
}

fn value(b: &[u8]) -> Option<Value> {
    let vt = u32_at(b, 0)? as u16;
    let b = &b[4..];
    match vt {
        VT_LPWSTR => {
            let n = u32_at(b, 0)? as usize;
            let units = b[4..].get(..n.checked_mul(2)?)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
            Some(Value::Text(units.take_while(|&u| u != 0).collect()))
        }
        VT_CLSID => Some(Value::Guid(b.get(..16)?.try_into().ok()?)),
        _ => {
            let raw = b.get(..plain_size(vt)?)?;
            let mut v = [0; 8];
            v[..raw.len()].copy_from_slice(raw);
            Some(Value::Plain(vt, v))
        }
    }
}

/// Set one, in place of what it was.
pub fn put(props: &mut Vec<Prop>, p: Prop) {
    match props.iter_mut().find(|q| q.set == p.set && q.id == p.id) {
        Some(q) => *q = p,
        None => props.push(p),
    }
}
