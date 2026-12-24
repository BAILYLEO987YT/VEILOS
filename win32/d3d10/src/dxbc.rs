//! The "DXBC" container: a header with a checksum, then named parts.

use alloc::vec::Vec;

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The NUL-terminated string at `at`, without its NUL.
pub fn str_at(b: &[u8], at: usize) -> Option<&[u8]> {
    let s = b.get(at..)?;
    Some(&s[..s.iter().position(|&c| c == 0)?])
}

/// The first part called one of `names`: its name and contents.
pub fn part<'a>(b: &'a [u8], names: &[&[u8; 4]]) -> Option<([u8; 4], &'a [u8])> {
    if b.get(..4)? != b"DXBC" {
        return None;
    }
    let n = u32_at(b, 28)?;
    (0..n as usize).find_map(|i| {
        let at = u32_at(b, 32usize.checked_add(i.checked_mul(4)?)?)? as usize;
        let name: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
        let len = u32_at(b, at + 4)? as usize;
        let data = b.get(at + 8..(at + 8).checked_add(len)?)?;
        names.contains(&&name).then_some((name, data))
    })
}

/// A container of `parts`, with its checksum.
pub fn build(parts: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"DXBC");
    b.extend_from_slice(&[0; 16]);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    let mut at = 32 + 4 * parts.len();
    for p in parts {
        b.extend_from_slice(&(at as u32).to_le_bytes());
        at += 8 + p.1.len();
    }
    for p in parts {
        b.extend_from_slice(&p.0);
        b.extend_from_slice(&(p.1.len() as u32).to_le_bytes());
        b.extend_from_slice(p.1);
    }
    let len = b.len() as u32;
    b[24..28].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&b[20..]);
    b[4..20].copy_from_slice(&sum);
    b
}

/// The parts called one of `names`, in a container of their own.
pub fn extract(b: &[u8], names: &[&[u8; 4]]) -> Option<Vec<u8>> {
    let mut parts = Vec::new();
    for n in names {
        if let Some(p) = part(b, &[n]) {
            parts.push(p);
        }
    }
    (!parts.is_empty()).then(|| build(&parts))
}

/// The container's checksum: MD5's rounds, but the message's length goes at
/// the front of the last block, and an altered copy of it at the end.
fn checksum(data: &[u8]) -> [u8; 16] {
    let bits = (data.len() as u32).wrapping_mul(8);
    let last = (bits >> 2) | 1;
    let mut s = [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    let (whole, rest) = data.split_at(data.len() / 64 * 64);
    for b in whole.chunks_exact(64) {
        md5_block(&mut s, b.try_into().unwrap());
    }
    let mut b = [0u8; 64];
    if rest.len() >= 56 {
        b[..rest.len()].copy_from_slice(rest);
        b[rest.len()] = 0x80;
        md5_block(&mut s, &b);
        b = [0; 64];
        b[..4].copy_from_slice(&bits.to_le_bytes());
    } else {
        b[..4].copy_from_slice(&bits.to_le_bytes());
        b[4..4 + rest.len()].copy_from_slice(rest);
        b[4 + rest.len()] = 0x80;
    }
    b[60..].copy_from_slice(&last.to_le_bytes());
    md5_block(&mut s, &b);
    let mut out = [0; 16];
    for (o, v) in out.chunks_exact_mut(4).zip(s) {
        o.copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn md5_block(s: &mut [u32; 4], b: &[u8; 64]) {
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1,
        0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453,
        0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942,
        0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
        0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d,
        0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    const R: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let [mut a, mut bb, mut c, mut d] = *s;
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => (bb & c | !bb & d, i),
            1 => (d & bb | !d & c, (5 * i + 1) % 16),
            2 => (bb ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (bb | !d), 7 * i % 16),
        };
        let m = u32::from_le_bytes(b[g * 4..g * 4 + 4].try_into().unwrap());
        let t = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m);
        (a, d, c) = (d, c, bb);
        bb = bb.wrapping_add(t.rotate_left(R[i / 16][i % 4]));
    }
    for (o, v) in s.iter_mut().zip([a, bb, c, d]) {
        *o = o.wrapping_add(v);
    }
}

/// An entry of a signature part (ISGN, OSGN).
pub struct Param {
    /// Where its name is, in the part.
    pub name: usize,
    pub index: u32,
    pub system_value: u32,
    pub kind: u32,
    pub register: u32,
    pub mask: u8,
    pub used: u8,
}

pub fn signature(part: &[u8]) -> Option<Vec<Param>> {
    let n = u32_at(part, 0)? as usize;
    if n > 64 {
        return None;
    }
    (0..n)
        .map(|i| {
            let w = |k: usize| u32_at(part, 8 + i * 24 + k * 4);
            let name = w(0)? as usize;
            str_at(part, name)?;
            Some(Param { name, index: w(1)?, system_value: w(2)?, kind: w(3)?, register: w(4)?, mask: w(5)? as u8, used: (w(5)? >> 8) as u8 })
        })
        .collect()
}

/// D3D10_SHADER_INPUT_TYPE.
pub const CBUFFER: u32 = 0;
pub const TBUFFER: u32 = 1;
pub const TEXTURE: u32 = 2;
pub const SAMPLER: u32 = 3;

/// What a shader reads (its RDEF part): (name, kind, slot, slots).
pub fn bindings(code: &[u8]) -> Option<Vec<(&[u8], u32, u32, u32)>> {
    let (_, r) = part(code, &[b"RDEF"])?;
    let (n, at) = (u32_at(r, 8)? as usize, u32_at(r, 12)? as usize);
    if n > 256 {
        return None;
    }
    (0..n)
        .map(|i| {
            let w = |k: usize| u32_at(r, at.checked_add(i * 32 + k * 4)?);
            Some((str_at(r, w(0)? as usize)?, w(1)?, w(5)?, w(6)?))
        })
        .collect()
}
