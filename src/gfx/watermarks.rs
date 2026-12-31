// -----| How long a picture can do without memory |-----
//
// The numbers only, for intel_wake.rs (and tools/hosttests). The display
// sends the picture from a small buffer of its own and refills it from
// memory. In the processor's deeper sleeps memory takes longer to answer; the
// power controller gives the wait at each of 8 levels. For each level the
// display is told a "watermark": how full the buffer must be kept to get
// through that wait. With a level left out, the processor never sleeps so
// deep that memory would take that long. Firmware may set only level 0.
//
// As Linux's skl_watermark.c works them out for "generation 9" graphics and
// a picture whose lines aren't in tiles, or in X tiles.

/// Bytes in a block of the display's buffer.
const BLOCK: u64 = 512;
const MOST_LINES: u64 = 31;

pub struct Picture {
    /// Pixels sent in a millisecond.
    pub pixels: u32,
    /// Pixels a line takes, and lines not shown, with the pauses between.
    pub line: u32,
    pub blank_lines: u32,
    pub width: u32,
    pub bytes_per_pixel: u32,
    pub tiled: bool,
}

/// Microseconds memory takes at each level, from the power controller's two
/// answers. 0: there is no such level.
pub fn waits(answers: [u32; 2]) -> [u32; 8] {
    let mut w: [u32; 8] = core::array::from_fn(|i| answers[i / 4] >> (8 * (i % 4)) & 0xFF);
    let levels = (1..8).find(|&i| w[i] == 0).unwrap_or(8);
    w[levels..].fill(0);
    if w[0] == 0 {
        // Then it leaves out the read itself.
        w[..levels].iter_mut().for_each(|v| *v += 2);
    }
    w
}

/// The watermark registers for levels 1 to 7, given level 0's as it is, with
/// `blocks` of the buffer for the picture; 0 for a level that can't be used,
/// and all above it. `more`: microseconds to add to each wait.
pub fn levels(p: &Picture, waits: &[u32; 8], more: u32, level0: u32, blocks: u32) -> [u32; 7] {
    let mut out = [0; 7];
    let (pixels, line) = (p.pixels as u64, p.line as u64);
    if pixels == 0 || line == 0 || p.width == 0 {
        return out;
    }
    let per_line = (p.width as u64 * p.bytes_per_pixel as u64).div_ceil(BLOCK) + !p.tiled as u64;
    let line_us = (line * 1000).div_ceil(pixels);
    let mut before = level0 as u64 & 0xFFF;
    for (i, &wait) in waits.iter().enumerate().skip(1) {
        if wait == 0 {
            break;
        }
        let wait = wait as u64 + more as u64;
        // The picture must be able to pause between two frames for so long.
        if (wait * pixels).div_ceil(1000 * line) + 1 > p.blank_lines as u64 {
            break;
        }
        // (X tiles need 15 us more on these.)
        let wait = wait + if p.tiled { 15 } else { 0 };
        // What is sent meanwhile, in 1/65536 blocks; or in whole lines.
        let sent = (wait * pixels * p.bytes_per_pixel as u64 * 65536).div_ceil(1000 * BLOCK);
        let in_lines = (wait * pixels).div_ceil(line * 1000) * per_line * 65536;
        let need = if wait >= line_us { sent.min(in_lines) } else { sent };
        let lines = need.div_ceil(per_line * 65536);
        let need = ((need.div_ceil(65536) + 1).max(per_line) + 1).max(before);
        if lines > MOST_LINES || need >= blocks as u64 {
            break;
        }
        before = need;
        out[i - 1] = 1 << 31 | (lines as u32) << 14 | need as u32;
    }
    out
}
