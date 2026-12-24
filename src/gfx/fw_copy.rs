//! A firmware framebuffer the desktop can't draw on directly: 24-bit pixels
//! (what SeaBIOS's and many PCs' VBE modes give), red first, or grey. The
//! desktop draws 32-bit BGRX into a copy in memory (the head's `fb`), and
//! each part it changes is converted onto the screen (graphics::presented).

use alloc::vec::Vec;
use spin::Mutex;

use super::graphics::Framebuffer;
use super::vga_buffer::{FirmwareFb, Pixels};

/// The copy's address and the framebuffer it goes to.
static COPY: Mutex<Option<(u64, FirmwareFb)>> = Mutex::new(None);

/// Make the copy for `fw`: the framebuffer to draw on.
pub fn attach(fw: FirmwareFb) -> Framebuffer {
    let pixels: Vec<u32> = alloc::vec![0; fw.width * fw.height];
    let base = pixels.leak().as_mut_ptr() as u64;
    *COPY.lock() = Some((base, fw));
    Framebuffer { base_addr: base, width: fw.width, height: fw.height, stride: fw.width }
}

/// Part of the copy at `base` changed: show it. Nothing if `base` isn't the
/// copy. (try_lock: the crash screen comes through here too.)
pub fn present(base: u64, x: usize, y: usize, w: usize, h: usize) {
    let Some((at, fw)) = COPY.try_lock().and_then(|c| *c) else { return };
    if at != base {
        return;
    }
    let (x1, y1) = ((x + w).min(fw.width), (y + h).min(fw.height));
    if x >= x1 {
        return;
    }
    let bpp = fw.bytes_per_pixel;
    for row in y..y1 {
        let to = (row * fw.stride + x) * bpp;
        if to + (x1 - x) * bpp > fw.byte_len {
            return;
        }
        // SAFETY: the row is inside the copy (x1, y1 are inside its size)
        // and, checked above, inside the bootloader's mapping.
        let (src, dst) = unsafe {
            (core::slice::from_raw_parts((base as *const u32).add(row * fw.width + x), x1 - x),
             core::slice::from_raw_parts_mut((fw.virt as *mut u8).add(to), (x1 - x) * bpp))
        };
        for (p, d) in src.iter().zip(dst.chunks_exact_mut(bpp)) {
            let [b, g, r, _] = p.to_le_bytes();
            match fw.pixels {
                Pixels::Grey => d.fill(((r as u16 + g as u16 + b as u16) / 3) as u8),
                Pixels::Bgr if bpp >= 3 => d[..3].copy_from_slice(&[b, g, r]),
                Pixels::Rgb if bpp >= 3 => d[..3].copy_from_slice(&[r, g, b]),
                // 15 or 16 bits: the boot console can't draw these either.
                _ => return,
            }
        }
    }
}
