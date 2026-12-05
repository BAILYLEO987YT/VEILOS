// Intel VT-d, the IOMMU: which memory a device may reach with DMA.
//
// VEILOS's own drivers are trusted: their devices pass straight through
// (context entries of translation type "pass-through", domain PT_DOMAIN),
// so turning VT-d on changes nothing for them. A device run by a Windows
// driver (NVIDIA's, through dxgk) is isolated instead: its context entry
// points at second-level page tables (domain WIN_DOMAIN) that map, one to
// one (device address = physical address), only the pages handed out for
// DMA through the NT memory manager: MmAllocateContiguousMemory*, MDLs
// (MmAllocatePagesForMdl*, MmBuildMdlForNonPagedPool, MmProbeAndLockPages,
// direct I/O buffers), MmGetPhysicalAddress and dxgk's MapMdlToIoMmu
// (`grant`). Freed DMA memory is taken back (`revoke`). Anything else the
// device tries to read or write is blocked and logged (`watch_task`), so
// a buggy or hostile driver can't make its device overwrite the kernel.
//
// A unit that can't pass devices through (QEMU's emulated one) gets the
// same effect from a translated domain PT_DOMAIN mapping all memory one to
// one, in 2 MiB pages where the unit has them.
//
// One root table serves every remapping unit. Every bus points at one
// shared context table whose 256 entries all pass through; a bus with an
// isolated device gets a copy of its own. Interrupt remapping is left as
// the firmware set it (off on the test PC): MSIs aren't translated.
//
// ACPI DMAR: header (36 bytes), HostAddressWidth (u8) 36, Flags 37, then
// remapping structures from 48: Type (u16) 0, Length (u16) 2. A DRHD
// (type 0): Flags 4 (bit 0: all devices not listed elsewhere), Segment
// (u16) 6, RegisterBaseAddress (u64) 8. An RMRR (type 1): Segment 6,
// Base (u64) 8, Limit (u64, inclusive) 16: memory the firmware's devices
// keep using (USB legacy keyboards, integrated graphics); mapped for
// isolated devices too.
//
// A unit's registers: VER 0x0, CAP 0x8, ECAP 0x10, GCMD 0x18, GSTS 0x1C
// (bit 31 translation enabled, 30 root table set, 27 write buffer flush
// pending, 26 queued invalidation on, 25 interrupt remapping on), RTADDR
// 0x20, CCMD 0x28, FSTS 0x34, FECTL 0x38, PMEN 0x64 (bit 31 protected
// memory on, bit 0 its status), PLMBASE 0x68, PLMLIMIT 0x6C, PHMBASE
// 0x70, PHMLIMIT 0x78. IOTLB invalidation at ECAP.IRO * 16 + 8; fault
// records at CAP.FRO * 16, CAP.NFR + 1 of them, 16 bytes each.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

const PT_DOMAIN: u64 = 1;
const WIN_DOMAIN: u64 = 2;

// GCMD/GSTS bits.
const TE: u32 = 1 << 31;
const SRTP: u32 = 1 << 30;
const WBF: u32 = 1 << 27;
const QIE: u32 = 1 << 26;
/// GSTS bits that are states to keep when writing GCMD (the others are
/// one-shot commands).
const GCMD_KEEP: u32 = 0x96FF_FFFF;

struct Unit {
    base: u64,
    va: u64,
    cap: u64,
    ecap: u64,
}

impl Unit {
    fn r32(&self, o: u64) -> u32 {
        unsafe { core::ptr::read_volatile((self.va + o) as *const u32) }
    }
    fn r64(&self, o: u64) -> u64 {
        unsafe { core::ptr::read_volatile((self.va + o) as *const u64) }
    }
    fn w32(&self, o: u64, v: u32) {
        unsafe { core::ptr::write_volatile((self.va + o) as *mut u32, v) }
    }
    fn w64(&self, o: u64, v: u64) {
        unsafe { core::ptr::write_volatile((self.va + o) as *mut u64, v) }
    }

    /// Issue a GCMD command and wait for GSTS to show it (`on` is the
    /// status the bit should end in).
    fn command(&self, bit: u32, set: bool, on: bool) -> bool {
        let keep = self.r32(0x1C) & GCMD_KEEP;
        self.w32(0x18, if set { keep | bit } else { keep & !bit });
        spin_until(|| (self.r32(0x1C) & bit != 0) == on)
    }

    fn flush_write_buffer(&self) {
        if self.cap & (1 << 4) != 0 {
            self.command(WBF, true, false);
        }
    }

    /// Global context-cache invalidation.
    fn invalidate_contexts(&self) {
        self.flush_write_buffer();
        self.w64(0x28, 1 << 63 | 1 << 61);
        spin_until(|| self.r64(0x28) & (1 << 63) == 0);
    }

    /// IOTLB invalidation: every domain (None), or one.
    fn invalidate_iotlb(&self, domain: Option<u64>) {
        self.flush_write_buffer();
        let reg = ((self.ecap >> 8) & 0x3FF) * 16 + 8;
        let granularity = match domain {
            None => 1u64 << 60,
            Some(did) => 2u64 << 60 | (did & 0xFFFF) << 32,
        };
        // Drain reads and writes (DR, DW) before the invalidation completes.
        self.w64(reg, 1 << 63 | granularity | 1 << 49 | 1 << 48);
        spin_until(|| self.r64(reg) & (1 << 63) == 0);
    }

    fn caching_mode(&self) -> bool {
        self.cap & (1 << 7) != 0
    }
}

/// Spin (up to ~100 ms) until `done`; false on timeout.
fn spin_until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..10_000_000u32 {
        if done() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

struct State {
    units: Vec<Unit>,
    root: u64,
    /// The context table every bus without an isolated device uses.
    shared: u64,
    /// Buses with a context table of their own.
    buses: BTreeMap<u8, u64>,
    /// Context entry AW field: 1 = 39-bit, 3-level; 2 = 48-bit, 4-level.
    aw: u64,
    levels: u32,
    /// Device addresses at or above this can't be mapped.
    limit: u64,
    /// The isolated domain's top-level table.
    domain: u64,
    /// Isolated devices: (bus, device, function).
    isolated: Vec<(u8, u8, u8)>,
    /// Pages mapped in the isolated domain now.
    pages: u64,
    /// Table frames the isolated domain uses.
    tables: u64,
    rmrr: Vec<(u64, u64)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Translation is on: grants are recorded.
static ON: AtomicBool = AtomicBool::new(false);
static FAULTS: AtomicU64 = AtomicU64::new(0);
static RECENT: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SKIPPED: AtomicU64 = AtomicU64::new(0);

fn locked<R>(f: impl FnOnce() -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(f)
}

fn off() -> u64 {
    crate::mm::memory::get_phys_mem_offset().as_u64()
}

/// A zeroed frame for a table, flushed to memory (page walks may not
/// snoop the caches: ECAP.C is 0 on the test PC).
fn table_frame() -> Option<u64> {
    let pa = crate::mm::memory::allocate_frame()?.start_address().as_u64();
    unsafe { core::ptr::write_bytes((off() + pa) as *mut u8, 0, 4096) };
    flush(off() + pa, 4096);
    Some(pa)
}

fn flush(va: u64, len: u64) {
    let mut p = va & !63;
    while p < va + len {
        unsafe { core::arch::x86_64::_mm_clflush(p as *const u8) };
        p += 64;
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

fn entry(table: u64, index: u64) -> *mut u64 {
    (off() + table + index * 8) as *mut u64
}

/// Write one 128-bit context or root entry: high half first, so the
/// present bit (in the low half) is set last.
fn write_entry(table: u64, index: u64, lo: u64, hi: u64) {
    unsafe {
        let p = entry(table, index * 2);
        core::ptr::write_volatile(p, 0);
        flush(p as u64, 16);
        core::ptr::write_volatile(p.add(1), hi);
        flush(p as u64, 16);
        core::ptr::write_volatile(p, lo);
        flush(p as u64, 16);
    }
}

struct Dmar {
    units: Vec<(u64, u8)>,
    rmrr: Vec<(u64, u64)>,
}

fn parse_dmar() -> Option<(u64, Dmar)> {
    let dmar = crate::arch::smp::acpi_table(b"DMAR")?;
    let rd = |pa: u64, len: usize| -> Vec<u8> { unsafe { core::slice::from_raw_parts((off() + pa) as *const u8, len).to_vec() } };
    let head = rd(dmar, 48);
    let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
    let all = rd(dmar, len.clamp(48, 8192));
    let mut d = Dmar { units: Vec::new(), rmrr: Vec::new() };
    let mut at = 48;
    while at + 4 <= all.len() {
        let kind = u16::from_le_bytes([all[at], all[at + 1]]);
        let slen = u16::from_le_bytes([all[at + 2], all[at + 3]]) as usize;
        if slen < 4 || at + slen > all.len() {
            break;
        }
        let q = |o: usize| u64::from_le_bytes(all[at + o..at + o + 8].try_into().unwrap());
        if kind == 0 && slen >= 16 {
            d.units.push((q(8), all[at + 4]));
        } else if kind == 1 && slen >= 24 {
            d.rmrr.push((q(8), q(16)));
        }
        at += slen;
    }
    Some((dmar, d))
}

/// Switch DMA remapping on, everything passing through. Call after the PCI
/// scan, before any driver binds.
pub fn init() {
    let Some((_, dmar)) = parse_dmar() else { return };
    let mut units = Vec::new();
    for &(base, _) in &dmar.units {
        let va = crate::nt::ntos::mm::MmMapIoSpace(base, 0x1000, 0);
        if va == 0 {
            crate::serial_println!("[VT-d] unit at {:#x}: couldn't map its registers; DMA remapping stays off", base);
            return;
        }
        let mut u = Unit { base, va, cap: 0, ecap: 0 };
        u.cap = u.r64(0x8);
        u.ecap = u.r64(0x10);
        units.push(u);
    }
    if units.is_empty() {
        return;
    }
    // What every unit supports: pass-through, and a page-table depth.
    let pass_through = units.iter().all(|u| u.ecap & (1 << 6) != 0);
    let sagaw = units.iter().fold(0x1F, |m, u| m & (u.cap >> 8) & 0x1F);
    let (aw, levels) = if sagaw & 4 != 0 {
        (2, 4)
    } else if sagaw & 2 != 0 {
        (1, 3)
    } else {
        crate::serial_println!("[VT-d] no page-table depth all units support (SAGAW {:#x}); DMA remapping stays off", sagaw);
        return;
    };
    let mgaw = units.iter().map(|u| ((u.cap >> 16) & 0x3F) + 1).min().unwrap_or(39);
    let domains = units.iter().map(|u| 1u64 << (4 + 2 * (u.cap & 7))).min().unwrap_or(16);
    if domains <= WIN_DOMAIN {
        crate::serial_println!("[VT-d] only {} domains; DMA remapping stays off", domains);
        return;
    }

    let (Some(root), Some(shared), Some(domain)) = (table_frame(), table_frame(), table_frame()) else {
        crate::serial_println!("[VT-d] no memory for the tables; DMA remapping stays off");
        return;
    };
    // Trusted devices: pass-through, or everything mapped one to one.
    let shared_lo = if pass_through {
        2 << 2 | 1
    } else {
        let large = units.iter().all(|u| u.cap & (1 << 34) != 0);
        let top = crate::mm::memory::top_of_ram().max(1 << 32).next_multiple_of(1 << 30);
        let Some((ident, n)) = identity_domain(levels, top, large) else {
            crate::serial_println!("[VT-d] no memory for the one-to-one tables; DMA remapping stays off");
            return;
        };
        crate::serial_println!("[VT-d] no pass-through: devices get all {} MiB mapped one to one ({} KiB of tables)", top >> 20, n * 4);
        ident | 1
    };
    for devfn in 0..256 {
        write_entry(shared, devfn, shared_lo, aw | PT_DOMAIN << 8);
    }
    for bus in 0..256 {
        write_entry(root, bus, shared | 1, 0);
    }

    for u in &units {
        switch_on(u, root);
    }
    let state = State {
        units,
        root,
        shared,
        buses: BTreeMap::new(),
        aw,
        levels,
        limit: 1u64 << mgaw.min(if levels == 4 { 48 } else { 39 }),
        domain,
        isolated: Vec::new(),
        pages: 0,
        tables: 1,
        rmrr: dmar.rmrr,
    };
    crate::serial_println!(
        "[VT-d] DMA remapping on: {} unit(s), other devices unrestricted; isolated domain {}-level, {}-bit; {} reserved region(s)",
        state.units.len(),
        levels,
        mgaw,
        state.rmrr.len()
    );
    locked(|| *STATE.lock() = Some(state));
    ON.store(true, Ordering::Release);
}

/// Root table in, translation on, firmware protection off, faults masked:
/// at boot, and after S3 (the units forget everything).
fn switch_on(u: &Unit, root: u64) {
    let gsts = u.r32(0x1C);
    if gsts & QIE != 0 {
        // Register-based invalidation only works with queued
        // invalidation off.
        u.command(QIE, false, false);
    }
    u.w64(0x20, root);
    if !u.command(SRTP, true, true) {
        crate::serial_println!("[VT-d] unit at {:#x}: root table not taken (GSTS {:#x})", u.base, u.r32(0x1C));
    }
    u.invalidate_contexts();
    u.invalidate_iotlb(None);
    if gsts & TE == 0 && !u.command(TE, true, true) {
        crate::serial_println!("[VT-d] unit at {:#x}: translation didn't switch on (GSTS {:#x})", u.base, u.r32(0x1C));
    }
    // Protected memory regions (firmware DMA protection) are covered
    // by translation now.
    if u.r32(0x64) & (1 << 31) != 0 {
        u.w32(0x64, 0);
        spin_until(|| u.r32(0x64) & 1 == 0);
    }
    // Faults are polled, not interrupted on: mask the fault event.
    u.w32(0x38, 1 << 31);
    // Faults from before (the firmware's) cleared.
    clear_faults(u);
    crate::serial_println!(
        "[VT-d] unit at {:#x}: translation {} (GSTS {:#x}), cap {:#x} ecap {:#x}",
        u.base,
        if u.r32(0x1C) & TE != 0 { "ON" } else { "OFF" },
        u.r32(0x1C),
        u.cap,
        u.ecap
    );
}

/// Tables mapping [0, top) one to one, in 2 MiB pages if `large`: the
/// top-level table and how many table frames.
fn identity_domain(levels: u32, top: u64, large: bool) -> Option<(u64, u64)> {
    let root = table_frame()?;
    let mut tables = 1;
    let (step, leaf_level) = if large { (1u64 << 21, 1) } else { (1u64 << 12, 0) };
    let mut a = 0;
    while a < top {
        let mut table = root;
        for level in (leaf_level + 1..levels).rev() {
            let p = entry(table, (a >> (12 + 9 * level)) & 0x1FF);
            let e = unsafe { core::ptr::read_volatile(p) };
            table = if e & 3 != 0 {
                e & 0x000F_FFFF_FFFF_F000
            } else {
                let t = table_frame()?;
                tables += 1;
                unsafe { core::ptr::write_volatile(p, t | 3) };
                t
            };
        }
        let p = entry(table, (a >> (12 + 9 * leaf_level)) & 0x1FF);
        unsafe { core::ptr::write_volatile(p, a | if large { 1 << 7 } else { 0 } | 3) };
        a += step;
    }
    // Flushed once, all of it.
    let o = off();
    let mut stack = alloc::vec![(root, levels - 1)];
    while let Some((t, level)) = stack.pop() {
        if level > leaf_level {
            for i in 0..512 {
                let e = unsafe { core::ptr::read_volatile(entry(t, i)) };
                if e & 3 != 0 {
                    stack.push((e & 0x000F_FFFF_FFFF_F000, level - 1));
                }
            }
        }
        flush(o + t, 4096);
    }
    Some((root, tables))
}

fn clear_faults(u: &Unit) {
    let fro = ((u.cap >> 24) & 0x3FF) * 16;
    let nfr = ((u.cap >> 40) & 0xFF) + 1;
    for i in 0..nfr {
        let hi = u.r32(fro + i * 16 + 12);
        if hi & (1 << 31) != 0 {
            u.w32(fro + i * 16 + 12, 1 << 31);
        }
    }
    u.w32(0x34, u.r32(0x34) & 0x7D);
}

impl State {
    /// The leaf entry for `iova`, making tables on the way if `make`.
    fn leaf(&mut self, iova: u64, make: bool) -> Option<*mut u64> {
        let mut table = self.domain;
        for level in (1..self.levels).rev() {
            let shift = 12 + 9 * level;
            let p = entry(table, (iova >> shift) & 0x1FF);
            let e = unsafe { core::ptr::read_volatile(p) };
            table = if e & 3 != 0 {
                e & 0x000F_FFFF_FFFF_F000
            } else if make {
                let t = table_frame()?;
                self.tables += 1;
                unsafe { core::ptr::write_volatile(p, t | 3) };
                flush(p as u64, 8);
                t
            } else {
                return None;
            };
        }
        Some(entry(table, (iova >> 12) & 0x1FF))
    }

    fn map(&mut self, pfn: u64) -> bool {
        let pa = pfn << 12;
        if pa >= self.limit {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let Some(p) = self.leaf(pa, true) else { return false };
        if unsafe { core::ptr::read_volatile(p) } & 3 == 3 {
            return false;
        }
        unsafe { core::ptr::write_volatile(p, pa | 3) };
        flush(p as u64, 8);
        self.pages += 1;
        true
    }

    fn unmap(&mut self, pfn: u64) -> bool {
        let Some(p) = self.leaf(pfn << 12, false) else { return false };
        if unsafe { core::ptr::read_volatile(p) } & 3 == 0 {
            return false;
        }
        unsafe { core::ptr::write_volatile(p, 0) };
        flush(p as u64, 8);
        self.pages -= 1;
        true
    }

    /// Caching-mode units (emulated ones) may cache not-present entries:
    /// newly present ones need an invalidation too.
    fn after_map(&self) {
        for u in self.units.iter().filter(|u| u.caching_mode()) {
            u.invalidate_iotlb(Some(WIN_DOMAIN));
        }
    }
}

/// `count` pages from frame `pfn` may be reached by isolated devices.
pub fn grant(pfn: u64, count: u64) {
    if !ON.load(Ordering::Acquire) || count == 0 {
        return;
    }
    locked(|| {
        let mut s = STATE.lock();
        let Some(s) = s.as_mut() else { return };
        let mut any = false;
        for i in 0..count {
            any |= s.map(pfn + i);
        }
        if any {
            s.after_map();
        }
    });
}

/// Grant each of an MDL's frames.
pub fn grant_frames(pfns: &[u64]) {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    locked(|| {
        let mut s = STATE.lock();
        let Some(s) = s.as_mut() else { return };
        let mut any = false;
        for &pfn in pfns.iter().filter(|&&p| p != 0) {
            any |= s.map(pfn);
        }
        if any {
            s.after_map();
        }
    });
}

/// Take back `count` pages from `pfn` (the memory is being freed).
pub fn revoke(pfn: u64, count: u64) {
    if !ON.load(Ordering::Acquire) || count == 0 {
        return;
    }
    locked(|| {
        let mut s = STATE.lock();
        let Some(s) = s.as_mut() else { return };
        let mut any = false;
        for i in 0..count {
            any |= s.unmap(pfn + i);
        }
        if any {
            for u in &s.units {
                u.invalidate_iotlb(Some(WIN_DOMAIN));
            }
        }
    });
}

/// Put a device in the isolated domain: from now on it reaches only
/// granted pages. Call before its driver starts it.
pub fn isolate(bus: u8, device: u8, function: u8) {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    let done = locked(|| {
        let mut st = STATE.lock();
        let Some(s) = st.as_mut() else { return false };
        if s.isolated.contains(&(bus, device, function)) {
            return true;
        }
        // The firmware's reserved regions stay reachable.
        for (base, limit) in s.rmrr.clone() {
            for pfn in base >> 12..=limit >> 12 {
                s.map(pfn);
            }
        }
        let table = match s.buses.get(&bus) {
            Some(&t) => t,
            None => {
                let Some(t) = table_frame() else { return false };
                unsafe { core::ptr::copy_nonoverlapping((off() + s.shared) as *const u8, (off() + t) as *mut u8, 4096) };
                flush(off() + t, 4096);
                write_entry(s.root, bus as u64, t | 1, 0);
                s.buses.insert(bus, t);
                t
            }
        };
        let devfn = (device as u64) << 3 | function as u64;
        write_entry(table, devfn, s.domain | 1, s.aw | WIN_DOMAIN << 8);
        for u in &s.units {
            u.invalidate_contexts();
            u.invalidate_iotlb(None);
        }
        s.isolated.push((bus, device, function));
        crate::serial_println!("[VT-d] {:02x}:{:02x}.{} isolated: it reaches only memory granted for DMA ({} pages so far)", bus, device, function, s.pages);
        true
    });
    if !done {
        crate::serial_println!("[VT-d] {:02x}:{:02x}.{} couldn't be isolated; it passes through", bus, device, function);
    }
}

/// Is DMA remapping on?
pub fn active() -> bool {
    ON.load(Ordering::Acquire)
}

/// Read and clear each unit's fault records; one line per fault.
fn poll_faults() -> Vec<String> {
    let mut out = Vec::new();
    locked(|| {
        let st = STATE.lock();
        let Some(s) = st.as_ref() else { return };
        for u in &s.units {
            if u.r32(0x34) & 3 == 0 {
                continue;
            }
            let fro = ((u.cap >> 24) & 0x3FF) * 16;
            let nfr = ((u.cap >> 40) & 0xFF) + 1;
            for i in 0..nfr {
                let lo = u.r64(fro + i * 16);
                let hi = u.r64(fro + i * 16 + 8);
                if hi & (1 << 63) == 0 {
                    continue;
                }
                let sid = hi & 0xFFFF;
                let reason = (hi >> 32) & 0xFF;
                let kind = if hi & (1 << 62) != 0 { "read" } else { "write" };
                out.push(alloc::format!(
                    "{:02x}:{:02x}.{} {} at {:#x} blocked (reason {:#x})",
                    sid >> 8,
                    (sid >> 3) & 0x1F,
                    sid & 7,
                    kind,
                    lo & !0xFFF,
                    reason
                ));
                u.w32(fro + i * 16 + 12, 1 << 31);
            }
            if u.r32(0x34) & 1 != 0 {
                out.push(String::from("(more faults than the unit could record)"));
                u.w32(0x34, 1);
            }
        }
    });
    out
}

/// Log DMA the IOMMU blocked, once a second.
pub async fn watch_task() {
    if !active() {
        return;
    }
    loop {
        crate::arch::interrupts::SleepFuture::new(1000).await;
        for f in poll_faults() {
            let n = FAULTS.fetch_add(1, Ordering::Relaxed);
            if n < 64 {
                crate::serial_println!("[VT-d] {}", f);
            }
            let mut r = RECENT.lock();
            if r.len() == 8 {
                r.remove(0);
            }
            r.push(f);
        }
    }
}

/// One line per remapping unit (or why there is none), then what's
/// isolated and blocked: the terminal's IOMMU command.
pub fn report() -> Vec<String> {
    let mut out = Vec::new();
    let Some((at, dmar)) = parse_dmar() else {
        out.push(String::from("[VT-d] no DMAR table: no IOMMU described"));
        return out;
    };
    out.push(alloc::format!("[VT-d] DMAR at {:#x}: {} unit(s), {} reserved region(s)", at, dmar.units.len(), dmar.rmrr.len()));
    for &(base, flags) in &dmar.units {
        let va = crate::nt::ntos::mm::MmMapIoSpace(base, 0x1000, 0);
        if va == 0 {
            out.push(alloc::format!("[VT-d] unit at {:#x}: couldn't map its registers", base));
            continue;
        }
        let r32 = |o: u64| unsafe { core::ptr::read_volatile((va + o) as *const u32) };
        let r64 = |o: u64| unsafe { core::ptr::read_volatile((va + o) as *const u64) };
        let gsts = r32(0x1C);
        out.push(alloc::format!(
            "[VT-d] unit at {:#x}{}: version {:#x}, translation {}, interrupt remapping {}, protected memory {}; cap {:#x} ecap {:#x}",
            base,
            if flags & 1 != 0 { " (all other devices)" } else { "" },
            r32(0),
            if gsts & TE != 0 { "ON" } else { "off" },
            if gsts & (1 << 25) != 0 { "ON" } else { "off" },
            if r32(0x64) & (1 << 31) != 0 { "ON" } else { "off" },
            r64(0x8),
            r64(0x10)
        ));
        crate::nt::ntos::mm::MmUnmapIoSpace(va, 0x1000);
    }
    let summary = locked(|| {
        STATE.lock().as_ref().map(|s| {
            let devs: Vec<String> = s.isolated.iter().map(|&(b, d, f)| alloc::format!("{:02x}:{:02x}.{}", b, d, f)).collect();
            alloc::format!(
                "[VT-d] isolated: {}; {} page(s) granted ({} KiB of tables)",
                if devs.is_empty() { String::from("none") } else { devs.join(", ") },
                s.pages,
                s.tables * 4
            )
        })
    });
    match summary {
        None => out.push(String::from("[VT-d] DMA remapping is off")),
        Some(l) => {
            out.push(l);
            let skipped = SKIPPED.load(Ordering::Relaxed);
            if skipped != 0 {
                out.push(alloc::format!("[VT-d] {} grant(s) above the address limit refused", skipped));
            }
            let n = FAULTS.load(Ordering::Relaxed);
            out.push(alloc::format!("[VT-d] {} DMA fault(s) blocked", n));
            for f in RECENT.lock().iter() {
                out.push(alloc::format!("[VT-d]   {}", f));
            }
        }
    }
    out
}

/// After S3: every unit back on, with the tables it had.
pub fn resume() {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    locked(|| {
        if let Some(st) = STATE.lock().as_ref() {
            for u in &st.units {
                switch_on(u, st.root);
            }
        }
    });
}
