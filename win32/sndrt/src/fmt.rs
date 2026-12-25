//! PCM formats: WAVEFORMATEX in, what the kernel takes out (8- or 16-bit,
//! mono or stereo).

use alloc::vec::Vec;

pub const WAVE_FORMAT_PCM: u16 = 1;
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// KSDATAFORMAT_SUBTYPE_PCM and _IEEE_FLOAT are the format tag and this.
pub const SUBTYPE_TAIL: [u8; 12] = [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71];

/// A speaker's share of the left and right output (WAVEFORMATEXTENSIBLE's
/// dwChannelMask bits): the usual stereo downmix, the centre and surrounds
/// 3 dB down, the low-frequency channel left out.
fn speaker(bit: u32) -> [f32; 2] {
    const H: f32 = core::f32::consts::FRAC_1_SQRT_2;
    match bit {
        0x1 => [1.0, 0.0],                 // front left
        0x2 => [0.0, 1.0],                 // front right
        0x4 => [H, H],                     // front centre
        0x10 | 0x40 | 0x200 => [H, 0.0],   // back, front-of-centre and side left
        0x20 | 0x80 | 0x400 => [0.0, H],   // and right
        0x100 => [0.5, 0.5],               // back centre
        _ => [0.0, 0.0],
    }
}

/// The speakers `n` channels go to when the format doesn't say.
fn default_mask(n: u16) -> u32 {
    match n {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x33,
        5 => 0x37,
        6 => 0x3F,
        7 => 0x13F,
        _ => 0x63F,
    }
}

/// WAVEFORMATEX's length: 16 bytes for plain PCM (whose cbSize may not be
/// there), else 18 and cbSize.
///
/// # Safety
/// `p` points to a WAVEFORMATEX.
pub unsafe fn format_len(p: *const u8) -> usize {
    unsafe {
        if u16::from_le_bytes([*p, *p.add(1)]) == WAVE_FORMAT_PCM {
            16
        } else {
            18 + u16::from_le_bytes([*p.add(16), *p.add(17)]) as usize
        }
    }
}

#[derive(Clone, Copy)]
pub struct Fmt {
    pub float: bool,
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
    /// Bytes per frame of the source.
    pub block: usize,
    /// Which speaker each channel is.
    pub mask: u32,
}

impl Fmt {
    /// From a WAVEFORMATEX (or WAVEFORMATEXTENSIBLE) of `len` bytes, if it's
    /// PCM or float PCM the kernel can play once converted.
    ///
    /// # Safety
    /// `p` is null or `len` bytes are readable there.
    pub unsafe fn parse(p: *const u8, len: usize) -> Option<Fmt> {
        if p.is_null() || len < 14 {
            return None;
        }
        let u16_at = |o: usize| unsafe { u16::from_le_bytes([*p.add(o), *p.add(o + 1)]) };
        let u32_at = |o: usize| unsafe { u32::from_le_bytes([*p.add(o), *p.add(o + 1), *p.add(o + 2), *p.add(o + 3)]) };
        let mut tag = u16_at(0);
        let channels = u16_at(2);
        let rate = u32_at(4);
        let block = u16_at(12) as usize;
        // PCMWAVEFORMAT (16 bytes) has the bits; WAVEFORMAT (14) doesn't.
        let bits = if len >= 16 { u16_at(14) } else { 8 };
        let mut mask = 0;
        if tag == WAVE_FORMAT_EXTENSIBLE {
            if len < 40 || u16_at(16) < 22 {
                return None;
            }
            if (0..12).any(|i| unsafe { *p.add(28 + i) } != SUBTYPE_TAIL[i]) {
                return None;
            }
            mask = u32_at(20);
            // The SubFormat GUID's first field is the format tag.
            tag = u32_at(24) as u16;
        }
        let float = match tag {
            WAVE_FORMAT_PCM => false,
            WAVE_FORMAT_IEEE_FLOAT => true,
            _ => return None,
        };
        let ok_bits = if float { bits == 32 } else { matches!(bits, 8 | 16 | 24 | 32) };
        if !ok_bits || !(1..=8).contains(&channels) || !(100..=200_000).contains(&rate) {
            return None;
        }
        if block != channels as usize * bits as usize / 8 {
            return None;
        }
        if mask.count_ones() < channels as u32 {
            mask = default_mask(channels);
        }
        Some(Fmt { float, channels, rate, bits, block, mask })
    }

    /// The kernel takes it as it is.
    pub fn direct(&self) -> bool {
        !self.float && (self.bits == 8 || self.bits == 16) && self.channels <= 2
    }
    pub fn out_bits(&self) -> u16 {
        if self.direct() { self.bits } else { 16 }
    }
    pub fn out_channels(&self) -> u16 {
        self.channels.min(2)
    }
    /// Bytes per frame as the kernel gets it.
    pub fn out_block(&self) -> usize {
        self.out_channels() as usize * self.out_bits() as usize / 8
    }

    fn sample(&self, f: &[u8], ch: usize) -> i16 {
        let b = self.bits as usize / 8;
        let s = &f[ch * b..ch * b + b];
        if self.float {
            let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            return to_i16(v);
        }
        match b {
            1 => ((s[0] as i16) - 128) << 8,
            2 => i16::from_le_bytes([s[0], s[1]]),
            3 => i16::from_le_bytes([s[1], s[2]]),
            _ => i16::from_le_bytes([s[2], s[3]]),
        }
    }

    /// A sample as a float, 1.0 the loudest.
    fn sample_f32(&self, f: &[u8], ch: usize) -> f32 {
        if self.float {
            let s = &f[ch * 4..ch * 4 + 4];
            let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            return if v.is_nan() { 0.0 } else { v };
        }
        self.sample(f, ch) as f32 / 32768.0
    }

    /// Whole frames of `src` as the kernel takes them, appended to `out`.
    /// More than two channels are mixed down to left and right, each at its
    /// volume in `volumes` (1 for the ones past its end).
    pub fn convert(&self, src: &[u8], volumes: &[f32], out: &mut Vec<u8>) {
        if self.direct() {
            out.extend_from_slice(&src[..src.len() / self.block * self.block]);
            return;
        }
        if self.channels <= 2 {
            for f in src.chunks_exact(self.block) {
                for c in 0..self.channels as usize {
                    out.extend_from_slice(&self.sample(f, c).to_le_bytes());
                }
            }
            return;
        }
        let mut share = [[0f32; 2]; 8];
        let mut mask = self.mask;
        for (c, s) in share.iter_mut().enumerate().take(self.channels as usize) {
            let bit = mask & mask.wrapping_neg();
            mask &= !bit;
            let v = volumes.get(c).copied().unwrap_or(1.0);
            *s = speaker(bit).map(|x| x * v);
        }
        for f in src.chunks_exact(self.block) {
            let mut lr = [0f32; 2];
            for (c, s) in share.iter().enumerate().take(self.channels as usize) {
                let v = self.sample_f32(f, c);
                lr[0] += v * s[0];
                lr[1] += v * s[1];
            }
            for v in lr {
                out.extend_from_slice(&to_i16(v).to_le_bytes());
            }
        }
    }

    /// `frames` of silence as the kernel takes it, appended to `out`.
    pub fn silence(&self, frames: usize, out: &mut Vec<u8>) {
        let v = if self.out_bits() == 8 { 0x80 } else { 0 };
        out.resize(out.len() + frames * self.out_block(), v);
    }
}

/// -1.0 to 1.0 as 16 bits: the inverse of dividing by 32768, so 16-bit
/// sound a player turned into floats comes out as it was.
fn to_i16(v: f32) -> i16 {
    let v = v * 32768.0; // a cast takes NaN to 0 and clamps the rest
    (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i16
}

/// A RIFF WAVE image: its format and its sample bytes.
pub fn parse_wav(data: &[u8]) -> Option<(Fmt, &[u8])> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut fmt = None;
    let mut at = 12;
    while at + 8 <= data.len() {
        let id = &data[at..at + 4];
        let len = u32::from_le_bytes([data[at + 4], data[at + 5], data[at + 6], data[at + 7]]) as usize;
        let body = at + 8;
        let end = body.saturating_add(len).min(data.len());
        if id == b"fmt " {
            fmt = unsafe { Fmt::parse(data[body..end].as_ptr(), end - body) };
        } else if id == b"data" {
            return fmt.map(|f| (f, &data[body..end]));
        }
        at = body.saturating_add(len + (len & 1));
    }
    None
}
