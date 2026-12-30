//! Image thumbnails for the File Manager and the desktop.
//!
//! A thumbnail is the picture scaled down to fit THUMB_MAX x THUMB_MAX
//! (averaging the pixels each one covers), kept by path, size and
//! modification time, so a changed file gets a new one. Asking for one that
//! isn't made yet queues it and draws the plain icon meanwhile: a worker
//! thread reads and decodes queued files, on another CPU where there is one,
//! because decoding a large photo takes long enough to stall the desktop.
//! The main loop repaints when one is ready (take_updated).
//!
//! Only files up to MAX_FILE bytes are read, and images whose header says
//! they would decode to more pixels than a quarter of the kernel heap holds
//! (at 4 bytes each) are refused before anything is decoded. Failures are
//! remembered too, so a broken file isn't read again on every frame.
//!
//! Programs' own icons (`icon`) are made and kept the same way.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

/// The longest side of a thumbnail, in pixels.
pub const THUMB_MAX: i32 = 64;
/// Bigger files aren't read for a thumbnail.
const MAX_FILE: u64 = 16 * 1024 * 1024;
/// Thumbnails (and failures) kept; the least recently drawn go first.
const CACHE_SLOTS: usize = 256;

/// A scaled-down picture: RGBA, `w` x `h`.
pub struct Thumb {
    pub w: i32,
    pub h: i32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    path: String,
    size: u64,
    mtime: i64,
    /// Not the picture the file is, but an icon in it: which, and how
    /// big (gfx::icon).
    icon: Option<(i32, i32)>,
}

enum State {
    Queued,
    Ready(Arc<Thumb>),
    Failed,
}

struct Entry {
    key: Key,
    state: State,
    used: u64,
}

struct Cache {
    entries: Vec<Entry>,
    queue: Vec<Key>,
    worker: bool,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache { entries: Vec::new(), queue: Vec::new(), worker: false });
static UPDATED: AtomicBool = AtomicBool::new(false);
static CLOCK: AtomicU64 = AtomicU64::new(0);

/// Whether a file of this name gets a thumbnail.
pub fn is_picture(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    [".PNG", ".JPG", ".JPEG", ".GIF", ".BMP"].iter().any(|e| up.ends_with(e))
}

/// The thumbnail for the picture at `path` (its size and mtime from the
/// listing), if it's made; if not, it's queued and None comes back until
/// it is. Only for files the signed-in user may read.
pub fn get(path: &str, size: u64, mtime: i64) -> Option<Arc<Thumb>> {
    if size == 0 || size > MAX_FILE { return None; }
    ask(Key { path: String::from(path), size, mtime, icon: None })
}

/// The same for the icon in a program or .ico file: number `index` in it
/// (gfx::icon), to fill a square of `box_px`. Only the icon's part of a
/// program is read, so the file can be of any size.
pub fn icon(path: &str, index: i32, size: u64, mtime: i64, box_px: i32) -> Option<Arc<Thumb>> {
    ask(Key { path: String::from(path), size, mtime, icon: Some((index, box_px)) })
}

fn ask(key: Key) -> Option<Arc<Thumb>> {
    let stamp = CLOCK.fetch_add(1, Ordering::Relaxed);
    let start = {
        let mut c = CACHE.lock();
        if let Some(e) = c.entries.iter_mut().find(|e| e.key == key) {
            e.used = stamp;
            return match &e.state { State::Ready(t) => Some(t.clone()), _ => None };
        }
        // Asked of the GUI task, which knows who is signed in; the worker
        // only reads what was allowed here.
        if !crate::security::access::user_may_quiet(&key.path, crate::security::access::Op::Read) {
            c.entries.push(Entry { key, state: State::Failed, used: stamp });
            evict(&mut c);
            return None;
        }
        c.entries.push(Entry { key: key.clone(), state: State::Queued, used: stamp });
        evict(&mut c);
        c.queue.push(key);
        !core::mem::replace(&mut c.worker, true)
    };
    if start { start_worker(); }
    None
}

/// A thumbnail was made since this was last asked: the screen needs
/// painting again.
pub fn take_updated() -> bool {
    UPDATED.swap(false, Ordering::AcqRel)
}

/// Draw `t` fitted (and centred) in the square at (x, y), `box_px` wide.
pub fn draw(t: &Thumb, x: i32, y: i32, box_px: i32) {
    let (w, h) = if t.w >= t.h {
        (box_px, (t.h * box_px / t.w.max(1)).max(1))
    } else {
        ((t.w * box_px / t.h.max(1)).max(1), box_px)
    };
    // Smaller than the box: drawn at its own size, not stretched.
    let (w, h) = if t.w <= box_px && t.h <= box_px { (t.w, t.h) } else { (w, h) };
    crate::gui::ui::draw_decoded_rgb_ext(&t.rgba, t.w, t.h, 4, x + (box_px - w) / 2, y + (box_px - h) / 2, w, h);
}

/// The same, where the square may be much smaller than `t` (a 16 px icon):
/// each pixel is the average of those it covers, so thin lines stay.
pub fn draw_small(t: &Thumb, x: i32, y: i32, box_px: i32) {
    if t.w <= box_px && t.h <= box_px {
        draw(t, x, y, box_px);
    } else {
        draw(&shrink_to(&t.rgba, t.w, t.h, 4, box_px), x, y, box_px);
    }
}

/// Keep the cache to CACHE_SLOTS: drop the least recently drawn (not one
/// still waiting for the worker).
fn evict(c: &mut Cache) {
    while c.entries.len() > CACHE_SLOTS {
        let oldest = c.entries.iter().enumerate()
            .filter(|(_, e)| !matches!(e.state, State::Queued))
            .min_by_key(|(_, e)| e.used)
            .map(|(i, _)| i);
        match oldest {
            Some(i) => { c.entries.swap_remove(i); }
            None => break,
        }
    }
}

/// An application processor, if one is running: the worker goes there so
/// the desktop's CPU (the BSP) keeps drawing.
fn worker_cpu() -> usize {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    if online == 0 { 0 } else { online.trailing_zeros() as usize }
}

fn start_worker() {
    let cpu = worker_cpu();
    let work = || {
        loop {
            let key = {
                let mut c = CACHE.lock();
                if c.queue.is_empty() {
                    c.worker = false;
                    break;
                }
                // The most recently asked first: what's on screen now.
                c.queue.pop()
            };
            let Some(key) = key else { continue };
            let state = match key.icon.map_or_else(|| make(&key.path), |(i, px)| make_icon(&key.path, i, px)) {
                Some(t) => State::Ready(Arc::new(t)),
                None => State::Failed,
            };
            let mut c = CACHE.lock();
            if let Some(e) = c.entries.iter_mut().find(|e| e.key == key) {
                e.state = state;
            }
            drop(c);
            UPDATED.store(true, Ordering::Release);
        }
    };
    if cpu == 0 {
        crate::sched::kthread::spawn("thumbnails", work);
    } else {
        crate::sched::kthread::spawn_on(cpu, "thumbnails", work);
    }
}

/// Read and decode the picture at `path`, and scale it down.
fn make(path: &str) -> Option<Thumb> {
    let data = crate::fs::vfs::VFS.read_file(path).ok()?;
    // RGBA at 4 bytes a pixel in at most a quarter of the heap.
    let max_pixels = crate::mm::allocator::heap_size() / 16;
    let up = path.to_ascii_uppercase();
    let (w, h, ch, px) = if up.ends_with(".PNG") {
        crate::gui::ui::decode_png_within(&data, max_pixels)?
    } else if up.ends_with(".JPG") || up.ends_with(".JPEG") {
        crate::gui::ui::decode_jpeg_within(&data, max_pixels)?
    } else if up.ends_with(".GIF") {
        let g = crate::gfx::gif_decoder::decode_gif_first(&data, max_pixels)?;
        let f = g.frames.into_iter().next()?;
        (f.width as i32, f.height as i32, 4, f.pixels)
    } else if up.ends_with(".BMP") {
        bmp_pixels(&data, max_pixels)?
    } else {
        return None;
    };
    drop(data);
    Some(shrink(&px, w, h, ch))
}

/// A program's file, for what's read out of it (gfx/icon.rs).
pub struct ProgramFile(crate::fs::vfs::VfsFile);

impl crate::exec::image::ImageFile for ProgramFile {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        let mut done = 0;
        while done < buf.len() {
            match self.0.read_at(off + done as u64, &mut buf[done..]).ok()? {
                0 => break,
                n => done += n,
            }
        }
        Some(done)
    }
}

pub fn open_program(path: &str) -> Option<ProgramFile> {
    crate::fs::vfs::VFS.open(path).ok().map(ProgramFile)
}

/// Icon `index` in the program or .ico file at `path`, `px` wide.
fn make_icon(path: &str, index: i32, px: i32) -> Option<Thumb> {
    use crate::gfx::icon::{from_ico, from_program, Icon};
    let vfs = &crate::fs::vfs::VFS;
    let found = if path.to_ascii_uppercase().ends_with(".ICO") {
        if vfs.stat(path)?.size > MAX_FILE { return None; }
        from_ico(&vfs.read_file(path).ok()?, px as u32)
    } else {
        from_program(&open_program(path)?, index, px as u32)
    }?;
    let (w, h, ch, pixels) = match found {
        Icon::Png(b) => crate::gui::ui::decode_png_within(&b, 512 * 512)?,
        Icon::Pixels(w, h, pixels) => (w, h, 4, pixels),
    };
    Some(shrink_to(&pixels, w, h, ch, px))
}

/// An uncompressed 24- or 32-bit BMP as RGB(A) rows, top first.
fn bmp_pixels(raw: &[u8], max_pixels: usize) -> Option<(i32, i32, usize, Vec<u8>)> {
    if raw.len() < 54 || &raw[0..2] != b"BM" { return None; }
    let rd32 = |o: usize| u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
    let offset = rd32(10) as usize;
    let width = rd32(18) as i32;
    let height = rd32(22) as i32;
    let bpp = u16::from_le_bytes([raw[28], raw[29]]) as usize;
    if rd32(30) != 0 || (bpp != 24 && bpp != 32) || width <= 0 || height == 0 { return None; }
    let (w, h) = (width as usize, height.unsigned_abs() as usize);
    if w.saturating_mul(h) > max_pixels { return None; }
    let stride = (w * bpp + 31) / 32 * 4;
    let ch = bpp / 8;
    let mut out = Vec::with_capacity(w * h * 3);
    for row in 0..h {
        // Bottom-up unless the height is negative.
        let src = if height > 0 { h - 1 - row } else { row };
        let start = offset + src * stride;
        let line = raw.get(start..start + w * ch)?;
        for px in line.chunks_exact(ch) {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Some((w as i32, h as i32, 3, out))
}

/// Scale `px` (`w` x `h`, `ch` channels) down to fit THUMB_MAX, each
/// pixel the average of those it covers; RGBA out (transparent where the
/// picture was mostly transparent).
fn shrink(px: &[u8], w: i32, h: i32, ch: usize) -> Thumb {
    shrink_to(px, w, h, ch, THUMB_MAX)
}

/// The same, to fit `max` x `max` (the Music app's covers).
pub fn shrink_to(px: &[u8], w: i32, h: i32, ch: usize, max: i32) -> Thumb {
    let (tw, th) = if w <= max && h <= max {
        (w.max(1), h.max(1))
    } else if w >= h {
        (max, (h * max / w).max(1))
    } else {
        ((w * max / h).max(1), max)
    };
    let mut rgba = Vec::with_capacity((tw * th * 4) as usize);
    for ty in 0..th {
        let (y0, y1) = ((ty * h / th) as usize, (((ty + 1) * h / th) as usize).max((ty * h / th) as usize + 1));
        for tx in 0..tw {
            let (x0, x1) = ((tx * w / tw) as usize, (((tx + 1) * w / tw) as usize).max((tx * w / tw) as usize + 1));
            // Colours count by how solid their pixel is: a clear pixel's
            // colour (often black) would darken the edges.
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for y in y0..y1.min(h as usize) {
                let row = y * w as usize;
                for x in x0..x1.min(w as usize) {
                    let o = (row + x) * ch;
                    if o + ch > px.len() { continue; }
                    let a = if ch >= 4 { px[o + 3] as u64 } else { 255 };
                    sum[0] += px[o] as u64 * a;
                    sum[1] += px[o + 1] as u64 * a;
                    sum[2] += px[o + 2] as u64 * a;
                    sum[3] += a;
                    n += 1;
                }
            }
            let a = sum[3].max(1);
            rgba.extend_from_slice(&[(sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (sum[3] / n.max(1)) as u8]);
        }
    }
    Thumb { w: tw, h: th, rgba }
}
