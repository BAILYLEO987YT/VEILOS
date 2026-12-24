//! Block-compressed textures (S3TC, RGTC): kept as given for
//! glGetCompressedTexImage, and unpacked for sampling. Images given
//! uncompressed for such a format are kept so, and packed only when asked
//! for in compressed form.

use alloc::vec;
use alloc::vec::Vec;

/// Bytes a 4x4 block of `f` takes, or None if it isn't a block format.
pub fn block(f: u32) -> Option<usize> {
    match f {
        0x83F0 | 0x83F1 | 0x8C4C | 0x8C4D | 0x8DBB | 0x8DBC => Some(8),
        0x83F2 | 0x83F3 | 0x8C4E | 0x8C4F | 0x8DBD | 0x8DBE => Some(16),
        _ => None,
    }
}

pub fn size(f: u32, w: usize, h: usize) -> Option<usize> {
    Some(block(f)? * w.div_ceil(4) * h.div_ceil(4))
}

fn rgb565(c: u16) -> [u32; 3] {
    let (r, g, b) = (c as u32 >> 11, c as u32 >> 5 & 63, c as u32 & 31);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// DXT colours: sixteen (r, g, b, a) texels.
fn colors(b: &[u8], punch: bool, four: bool) -> [[u8; 4]; 16] {
    let (c0, c1) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
    let (a, z) = (rgb565(c0), rgb565(c1));
    let mix = |x: u32, y: u32, d: u32| -> [u8; 4] {
        let c = core::array::from_fn::<u32, 3, _>(|i| (a[i] * x + z[i] * y + d / 2) / d);
        [c[0] as u8, c[1] as u8, c[2] as u8, 255]
    };
    let pal = if four || c0 > c1 {
        [mix(1, 0, 1), mix(0, 1, 1), mix(2, 1, 3), mix(1, 2, 3)]
    } else {
        [mix(1, 0, 1), mix(0, 1, 1), mix(1, 1, 2), [0, 0, 0, if punch { 0 } else { 255 }]]
    };
    let bits = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    core::array::from_fn(|i| pal[(bits >> (2 * i) & 3) as usize])
}

/// A block of one channel, as DXT5's alpha and RGTC have it.
fn channel(b: &[u8], signed: bool) -> [u8; 16] {
    let get = |x: u8| if signed { (x as i8).max(-127) as i32 } else { x as i32 };
    let (a, z) = (get(b[0]), get(b[1]));
    let pal: [i32; 8] = core::array::from_fn(|i| {
        let i = i as i32;
        let r = |n: i32, d: i32| if n >= 0 { (n + d / 2) / d } else { -((-n + d / 2) / d) };
        match i {
            0 => a,
            1 => z,
            _ if a > z => r(a * (8 - i) + z * (i - 1), 7),
            6 => if signed { -127 } else { 0 },
            7 => if signed { 127 } else { 255 },
            _ => r(a * (6 - i) + z * (i - 1), 5),
        }
    });
    let bits = (0..6).fold(0u64, |v, i| v | (b[2 + i] as u64) << (8 * i));
    core::array::from_fn(|i| pal[(bits >> (3 * i) & 7) as usize] as u8)
}

/// Unpack to texels of `n` bytes (4, or 1 or 2 for RGTC).
pub fn decode(f: u32, w: usize, h: usize, data: &[u8]) -> Vec<u8> {
    let n = match f {
        0x8DBB | 0x8DBC => 1,
        0x8DBD | 0x8DBE => 2,
        _ => 4,
    };
    let bs = block(f).unwrap_or(16);
    let mut out = vec![0u8; w * h * n];
    let bw = w.div_ceil(4);
    for (i, b) in data.chunks_exact(bs).enumerate().take(bw * h.div_ceil(4)) {
        let mut t = [[0u8; 4]; 16];
        match f {
            0x83F0 | 0x8C4C => t = colors(b, false, false),
            0x83F1 | 0x8C4D => t = colors(b, true, false),
            0x83F2 | 0x8C4E => {
                t = colors(&b[8..], false, true);
                for (k, t) in t.iter_mut().enumerate() {
                    t[3] = (b[k / 2] >> (4 * (k % 2)) & 15) * 17;
                }
            }
            0x83F3 | 0x8C4F => {
                t = colors(&b[8..], false, true);
                let a = channel(b, false);
                t.iter_mut().zip(a).for_each(|(t, a)| t[3] = a);
            }
            _ => {
                let s = matches!(f, 0x8DBC | 0x8DBE);
                let r = channel(b, s);
                t.iter_mut().zip(r).for_each(|(t, r)| t[0] = r);
                if n == 2 {
                    let g = channel(&b[8..], s);
                    t.iter_mut().zip(g).for_each(|(t, g)| t[1] = g);
                }
            }
        }
        let (bx, by) = (i % bw * 4, i / bw * 4);
        for (k, t) in t.iter().enumerate() {
            let (x, y) = (bx + k % 4, by + k / 4);
            if x < w && y < h {
                out[(y * w + x) * n..][..n].copy_from_slice(&t[..n]);
            }
        }
    }
    out
}

fn pack_channel(v: [u8; 16], signed: bool, out: &mut Vec<u8>) {
    let get = |x: u8| if signed { (x as i8).max(-127) as i32 } else { x as i32 };
    let (hi, lo) = (v.iter().map(|&x| get(x)).max().unwrap(), v.iter().map(|&x| get(x)).min().unwrap());
    let mut b = [hi as u8, lo as u8, 0, 0, 0, 0, 0, 0];
    let mut bits = 0u64;
    if hi != lo {
        for (i, &x) in v.iter().enumerate() {
            // Seven steps down from the highest: 0, 2 .. 7, 1.
            let s = ((hi - get(x)) * 14 / (hi - lo) + 1) / 2;
            let k = match s {
                0 => 0,
                7 => 1,
                s => s as u64 + 1,
            };
            bits |= k << (3 * i);
        }
    }
    b[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    out.extend_from_slice(&b);
}

fn pack_colors(t: &[[u8; 4]; 16], punch: bool, out: &mut Vec<u8>) {
    let solid: Vec<&[u8; 4]> = t.iter().filter(|t| !punch || t[3] >= 128).collect();
    let q = |c: [u8; 3]| (c[0] as u16 >> 3) << 11 | (c[1] as u16 >> 2) << 5 | c[2] as u16 >> 3;
    // The ends of the block's box.
    let end = |hi: bool| -> [u8; 3] { core::array::from_fn(|i| solid.iter().map(|t| t[i]).reduce(|a, b| if hi { a.max(b) } else { a.min(b) }).unwrap_or(0)) };
    let (mut a, mut z) = (q(end(true)), q(end(false)));
    let clear = solid.len() < 16;
    if clear != (a <= z) && a != z || (!clear && a < z) {
        core::mem::swap(&mut a, &mut z);
    }
    let mut b = [0u8; 8];
    b[..2].copy_from_slice(&a.to_le_bytes());
    b[2..4].copy_from_slice(&z.to_le_bytes());
    let mut bits = 0u32;
    let mut probe = b;
    probe[4..].copy_from_slice(&0b11_10_01_00u32.to_le_bytes());
    let pal = colors(&probe, punch, false);
    for (i, t) in t.iter().enumerate() {
        let k = if punch && t[3] < 128 {
            3
        } else {
            let n = if a > z { 4 } else { 3 };
            (0..n).min_by_key(|&k| (0..3).map(|c| (pal[k][c] as i32 - t[c] as i32).pow(2)).sum::<i32>()).unwrap() as u32
        };
        bits |= k << (2 * i);
    }
    b[4..].copy_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(&b);
}

/// Pack texels as `decode` gives them.
pub fn encode(f: u32, w: usize, h: usize, data: &[u8]) -> Vec<u8> {
    let n = match f {
        0x8DBB | 0x8DBC => 1,
        0x8DBD | 0x8DBE => 2,
        _ => 4,
    };
    let mut out = Vec::new();
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let mut t = [[0u8; 4]; 16];
            for (k, t) in t.iter_mut().enumerate() {
                let (x, y) = ((bx * 4 + k % 4).min(w - 1), (by * 4 + k / 4).min(h - 1));
                t[..n].copy_from_slice(&data[(y * w + x) * n..][..n]);
            }
            let ch = |i: usize| -> [u8; 16] { core::array::from_fn(|k| t[k][i]) };
            match f {
                0x8DBB | 0x8DBC => pack_channel(ch(0), f == 0x8DBC, &mut out),
                0x8DBD | 0x8DBE => {
                    pack_channel(ch(0), f == 0x8DBE, &mut out);
                    pack_channel(ch(1), f == 0x8DBE, &mut out);
                }
                0x83F2 | 0x8C4E => {
                    for k in 0..8 {
                        let q = |i: usize| (t[i][3] as u32 * 15 + 127) / 255;
                        out.push((q(2 * k) | q(2 * k + 1) << 4) as u8);
                    }
                    four_colors(&t, &mut out);
                }
                0x83F3 | 0x8C4F => {
                    pack_channel(ch(3), false, &mut out);
                    four_colors(&t, &mut out);
                }
                _ => pack_colors(&t, matches!(f, 0x83F1 | 0x8C4D), &mut out),
            }
        }
    }
    out
}

/// DXT3 and DXT5 blocks always have four colours.
fn four_colors(t: &[[u8; 4]; 16], out: &mut Vec<u8>) {
    pack_colors(t, false, out)
}
