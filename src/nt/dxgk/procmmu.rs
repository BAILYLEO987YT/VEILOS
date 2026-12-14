// VEILOS: page tables for programs' GPU address spaces (W5b, GpuMmu)
//
// With GpuMmu every process has its own GPU address space, and VidMm owns
// its page tables. A program's allocations and its contexts' allocations
// get ranges of it (gpuva.rs); this writes the tables behind them, and
// gives the root to each of the program's contexts
// (DxgkDdiSetRootPageTable), before the context runs anything.
//
// The format is NVIDIA's, as the present engine uses it (gpummu.rs), and
// the tables are in video memory (segment 2), written through PRAMIN. So
// this runs only where the present engine does: NVIDIA on the test PC.
// - The root: 8192 entries of 8 bytes, each 64 MiB of address space
//   (512 GiB in all). An entry has its leaf's (address >> 8) | 1 in the
//   high dword.
// - A leaf: 16384 entries, 4 KiB pages. An entry is (address >> 8) | 1,
//   then in the high dword: video memory 0 | memory kind << 4 (kind 0,
//   pitch, for now); system memory 7 (non-coherent, volatile) or 5
//   (coherent, volatile) for cached memory, which the GPU must snoop.
//   (The coherent value is the GM107 PTE layout, not yet seen working.)
//
// Not yet: flushing the GPU's TLB after entries change (DXGK_OPERATION_
// FLUSH_TLB). Entries are only added before first use and cleared when an
// allocation goes, so nothing is remapped while the GPU may hold it.

use alloc::{format, string::String, vec, vec::Vec};
use spin::Mutex;

use super::gpu::{pramin_read, pramin_write};
use super::{ddi, note, vram, wr, Ddi};
use crate::nt::ntos;

const DDI_SET_ROOT_PAGE_TABLE: Ddi = Ddi(0, 0x2D8);

/// The segment the tables go in (video memory), as the present engine's.
const TABLE_SEGMENT: u32 = 2;
const ROOT_ENTRIES: u64 = 8192;
const ROOT_BYTES: u64 = ROOT_ENTRIES * 8;
const LEAF_ENTRIES: u64 = 1 << 14;
const LEAF_BYTES: u64 = LEAF_ENTRIES * 8;
/// Address space a leaf covers (a root entry).
const LEAF_SPAN: u64 = LEAF_ENTRIES << 12;

/// Where a mapping's pages are: contiguous from this address.
#[derive(Clone, Copy)]
pub enum Target {
    Video(u64),
    System { phys: u64, cached: bool },
}

struct Space {
    adapter: usize,
    /// dxgkrnl's process handle (gpuva.rs's key).
    process: u64,
    root: vram::Place,
    root_at: u64,
    /// Leaves: (root index, the place, its video memory address).
    leaves: Vec<(u64, vram::Place, u64)>,
    /// Mappings: (owner tag, start, pages, where).
    maps: Vec<(u64, u64, u64, Target)>,
}

static SPACES: Mutex<Vec<Space>> = Mutex::new(Vec::new());

/// Whether programs on adapter `id` get page tables.
pub fn enabled(id: usize) -> bool {
    super::gpummu::running(id) && ddi(id, DDI_SET_ROOT_PAGE_TABLE).0 != 0
}

fn video_place(id: usize, size: u64) -> Option<(vram::Place, u64)> {
    let place = vram::take(id, TABLE_SEGMENT, size, size.min(64 << 10))?;
    match place {
        vram::Place::Video { address, .. } => {
            pramin_write(id, address, &vec![0u8; size as usize]);
            Some((place, address))
        }
        other => {
            vram::give(id, TABLE_SEGMENT, other);
            None
        }
    }
}

/// The space of `process`, made on first use. Its index in `list`.
fn space(list: &mut Vec<Space>, id: usize, process: u64) -> Option<usize> {
    if let Some(i) = list.iter().position(|s| s.adapter == id && s.process == process) {
        return Some(i);
    }
    let Some((root, root_at)) = video_place(id, ROOT_BYTES) else {
        note(id, format!("process {:#x}: no video memory for its root page table", process));
        return None;
    };
    note(id, format!("process {:#x}: GPU address space's root page table at video memory {:#x}", process, root_at));
    list.push(Space { adapter: id, process, root, root_at, leaves: Vec::new(), maps: Vec::new() });
    Some(list.len() - 1)
}

/// The leaf for root entry `index`, made (and hooked into the root) on
/// first use.
fn leaf(s: &mut Space, index: u64) -> Option<u64> {
    if let Some(l) = s.leaves.iter().find(|l| l.0 == index) {
        return Some(l.2);
    }
    let (place, at) = video_place(s.adapter, LEAF_BYTES)?;
    let mut entry = [0u8; 8];
    entry[4..].copy_from_slice(&(((at >> 8) | 1) as u32).to_le_bytes());
    pramin_write(s.adapter, s.root_at + index * 8, &entry);
    s.leaves.push((index, place, at));
    Some(at)
}

/// Leaf entries for `pages` pages at `va`; `target` None clears them.
fn write(s: &mut Space, va: u64, pages: u64, target: Option<Target>) -> bool {
    let mut done = 0;
    while done < pages {
        let at = va + done * 4096;
        let index = at / LEAF_SPAN;
        let first = (at % LEAF_SPAN) >> 12;
        let n = (LEAF_ENTRIES - first).min(pages - done);
        let leaf_at = if target.is_some() {
            match leaf(s, index) {
                Some(l) => l,
                None => return false,
            }
        } else {
            // Clearing: nothing to clear without a leaf.
            match s.leaves.iter().find(|l| l.0 == index) {
                Some(l) => l.2,
                None => {
                    done += n;
                    continue;
                }
            }
        };
        let mut e = vec![0u8; n as usize * 8];
        if let Some(t) = target {
            for i in 0..n {
                let page = (done + i) * 4096;
                let (address, hi) = match t {
                    Target::Video(base) => (base + page, 0u32),
                    Target::System { phys, cached } => (phys + page, if cached { 5 } else { 7 }),
                };
                let o = i as usize * 8;
                e[o..o + 4].copy_from_slice(&(((address >> 8) | 1) as u32).to_le_bytes());
                e[o + 4..o + 8].copy_from_slice(&hi.to_le_bytes());
            }
        }
        pramin_write(s.adapter, leaf_at + first * 8, &e);
        done += n;
    }
    true
}

/// Map `pages` pages at `va` in `process`'s space to `target`, for owner
/// `tag` (an allocation's handle). False if the tables couldn't be made.
pub fn map(id: usize, process: u64, tag: u64, va: u64, pages: u64, target: Target) -> bool {
    if !enabled(id) {
        return false;
    }
    if va % 4096 != 0 || (va + pages * 4096).div_ceil(LEAF_SPAN) > ROOT_ENTRIES {
        note(id, format!("process {:#x}: GPU {:#x}+{} pages is outside the page tables' 512 GiB", process, va, pages));
        return false;
    }
    let mut list = SPACES.lock();
    let Some(i) = space(&mut list, id, process) else { return false };
    let s = &mut list[i];
    if !write(s, va, pages, Some(target)) {
        note(id, format!("process {:#x}: no video memory for a page table at GPU {:#x}", process, va));
        return false;
    }
    s.maps.push((tag, va, pages, target));
    // Read back: the first entry, and the root entry above it.
    let index = va / LEAF_SPAN;
    if let Some(l) = s.leaves.iter().find(|l| l.0 == index).map(|l| l.2) {
        let e = pramin_read(id, l + ((va % LEAF_SPAN) >> 12) * 8, 8);
        let r = pramin_read(id, s.root_at + index * 8, 8);
        let word = |b: &[u8]| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        crate::serial_println!(
            "[DXGK] process {:#x}: GPU {:#x}+{} pages mapped; root entry {} reads {:#018x}, first page entry {:#018x}",
            process, va, pages, index, word(&r), word(&e)
        );
    }
    true
}

/// A program allocation's video memory mapping (made by `map`) rewritten
/// with the driver's own entries, so its pages have the memory kind the
/// driver laid them out for: a render target the 3D engine writes
/// block-linear faults on pitch pages ("MEMLAYOUT Violation", seen on the
/// PC). `driver`: its handle from DxgkDdiCreateAllocation; `offset`: bytes
/// into it where the mapping starts. Entries whose address isn't the one
/// VEILOS wrote are left as they were.
pub fn use_driver_entries(id: usize, process: u64, va: u64, pages: u64, base: u64, driver: u64, offset: u64) {
    /// Entries per paging buffer.
    const CHUNK: u64 = 256;
    // The operation names the driver's process object, not dxgkrnl's
    // handle (the PC stopped when it got that).
    let Some(kmd) = super::kmt::kmd_process(id, process) else {
        note(id, format!("process {:#x}: no driver process object; memory kind 0 kept", process));
        return;
    };
    // The first time this asks the driver: the log on disk first, in case
    // it stops the machine (as a wrong process object did, before the
    // 3 s save).
    static FIRST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
    if FIRST.swap(false, core::sync::atomic::Ordering::AcqRel) {
        crate::serial_println!("[DXGK] process {:#x} (the driver's {:#x}): asking the driver for its entries for GPU {:#x}+{} pages", process, kmd, va, pages);
        crate::task::terminal::save_kernel_log_now("before the driver first encodes page table entries");
    }
    let mut kinds: Vec<u32> = Vec::new();
    let mut done = 0;
    while done < pages {
        let at = va + done * 4096;
        let index = at / LEAF_SPAN;
        let first = (at % LEAF_SPAN) >> 12;
        let n = (LEAF_ENTRIES - first).min(pages - done).min(CHUNK);
        let leaf_at = {
            let list = SPACES.lock();
            match list.iter().find(|s| s.adapter == id && s.process == process).and_then(|s| s.leaves.iter().find(|l| l.0 == index)) {
                Some(l) => l.2,
                None => return,
            }
        };
        let address = base + done * 4096;
        match super::gpummu::encode_video_entries(id, driver, kmd, offset + done * 4096, address, n as u32, leaf_at, first as u32, at) {
            Ok(words) => {
                let mut e = vec![0u8; n as usize * 8];
                for (i, w) in words.iter().enumerate() {
                    let want = ((address + i as u64 * 4096) >> 8) | 1;
                    let w = if *w as u32 as u64 == want { *w } else { want };
                    let kind = ((w >> 36) & 0xFF) as u32;
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                    e[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
                }
                pramin_write(id, leaf_at + first * 8, &e);
            }
            Err(why) => {
                note(id, format!("process {:#x}: GPU {:#x}+{} pages: the driver's entries: {}; memory kind 0 kept", process, at, n, why));
                return;
            }
        }
        done += n;
    }
    crate::serial_println!(
        "[DXGK] process {:#x}: GPU {:#x}+{} pages rewritten with the driver's entries, memory kind(s) {:x?}",
        process, va, pages, kinds
    );
}

fn clear_where(keep: impl Fn(&Space, &(u64, u64, u64, Target)) -> bool) {
    let mut list = SPACES.lock();
    for s in list.iter_mut() {
        let (gone, kept): (Vec<_>, Vec<_>) = core::mem::take(&mut s.maps).into_iter().partition(|m| !keep(s, m));
        s.maps = kept;
        // Not once the adapter has stopped: the GPU isn't there to write.
        if !enabled(s.adapter) {
            continue;
        }
        for (_, va, pages, _) in gone {
            write(s, va, pages, None);
        }
    }
}

/// Owner `tag` is going: its mappings are cleared.
pub fn unmap_owner(id: usize, tag: u64) {
    clear_where(|s, m| !(s.adapter == id && m.0 == tag));
}

/// `process` freed [start, start + size): mappings inside it are cleared.
pub fn unmap_range(process: u64, start: u64, size: u64) {
    clear_where(|s, m| !(s.process == process && m.1 >= start && m.1 < start + size));
}

/// What VEILOS has mapped at GPU address `va` on adapter `id`, in any
/// program's space (for a GPU page fault's report).
pub fn describe(id: usize, va: u64) -> String {
    let list = SPACES.lock();
    let mut out = Vec::new();
    for s in list.iter().filter(|s| s.adapter == id) {
        match s.maps.iter().find(|m| va >= m.1 && va < m.1 + m.2 * 4096) {
            Some(&(tag, start, pages, target)) => out.push(format!(
                "in process {:#x}: owner {:#x}'s {:#x}+{} pages, {}", s.process, tag, start, pages,
                match target {
                    Target::Video(b) => format!("video memory {:#x}", b + (va - start)),
                    Target::System { phys, cached } => format!("system memory {:#x} ({})", phys + (va - start), if cached { "coherent" } else { "not coherent" }),
                }
            )),
            None => {
                // The nearest mappings either side, to show how far off it is.
                let below = s.maps.iter().filter(|m| m.1 + m.2 * 4096 <= va).max_by_key(|m| m.1);
                let above = s.maps.iter().filter(|m| m.1 > va).min_by_key(|m| m.1);
                out.push(format!(
                    "in process {:#x}: nothing (nearest below ends {}, above starts {})", s.process,
                    below.map_or(String::from("-"), |m| format!("{:#x}", m.1 + m.2 * 4096)),
                    above.map_or(String::from("-"), |m| format!("{:#x}", m.1))
                ));
            }
        }
    }
    if out.is_empty() { String::from("no program address spaces") } else { out.join("; ") }
}

/// `n` bytes at GPU address `va` in `process`'s space, as the CPU reads
/// them (system memory directly, video memory through PRAMIN). None if
/// nothing is mapped there.
pub fn read(id: usize, process: u64, va: u64, n: usize) -> Option<Vec<u8>> {
    let list = SPACES.lock();
    let s = list.iter().find(|s| s.adapter == id && s.process == process)?;
    let &(_, start, pages, target) = s.maps.iter().find(|m| va >= m.1 && va + n as u64 <= m.1 + m.2 * 4096)?;
    let off = va - start;
    match target {
        Target::System { phys, .. } => {
            let p = (crate::mm::memory::get_phys_mem_offset().as_u64() + phys + off) as *const u8;
            let mut out = vec![0u8; n];
            unsafe { core::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), n) };
            Some(out)
        }
        Target::Video(base) => {
            let _ = pages;
            Some(super::gpu::pramin_read(id, base + off, n))
        }
    }
}

/// Give `process`'s root to `context` (DxgkDdiSetRootPageTable), making
/// the space if it has none yet.
pub fn context_made(id: usize, process: u64, context: u64) {
    if !enabled(id) {
        return;
    }
    let root_at = {
        let mut list = SPACES.lock();
        let Some(i) = space(&mut list, id, process) else { return };
        list[i].root_at
    };
    let mut r = [0u8; 0x20];
    unsafe {
        wr::<u64>(r.as_mut_ptr(), 0, context);
        wr::<u32>(r.as_mut_ptr(), 8, TABLE_SEGMENT);
        wr::<u64>(r.as_mut_ptr(), 0x10, root_at);
        wr::<u32>(r.as_mut_ptr(), 0x18, ROOT_ENTRIES as u32);
    }
    let (f, ctx) = ddi(id, DDI_SET_ROOT_PAGE_TABLE);
    let set: extern "win64" fn(u64, *const u8) = unsafe { core::mem::transmute(f) };
    ntos::with_kernel_gs(|| set(ctx, r.as_ptr()));
    ntos::ke::set_irql(0);
    note(id, format!("context {:#x}: root page table at video memory {:#x} (process {:#x})", context, root_at, process));
}

/// `process` is gone (or its adapter stopped, `process` None): its tables
/// go back.
pub fn process_gone(id: usize, process: Option<u64>) {
    let gone: Vec<Space> = {
        let mut list = SPACES.lock();
        let (out, keep): (Vec<Space>, Vec<Space>) =
            core::mem::take(&mut *list).into_iter().partition(|s| s.adapter == id && process.map_or(true, |p| s.process == p));
        *list = keep;
        out
    };
    for s in gone {
        for (_, place, _) in s.leaves {
            vram::give(id, TABLE_SEGMENT, place);
        }
        vram::give(id, TABLE_SEGMENT, s.root);
    }
}
