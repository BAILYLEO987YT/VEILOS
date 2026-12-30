// =============================================================================
// VEILOS: per-process address spaces
// =============================================================================
//
// Every Windows process gets its own page tables. Kernel mappings are shared
// by pointing at the kernel's own tables; user mappings go into tables that
// belong to the process alone, so processes can't see each other's memory
// and two EXEs with the same preferred base (0x140000000) no longer collide.
//
// The kernel image is in the top 2 GiB (PML4 slot 511) and the bootloader's
// mappings (physical memory, boot info) in the upper half. The low 512 GiB
// (PML4 slot 0) holds both kernel and user things: identity-mapped MMIO
// (framebuffer, LAPIC, IOAPIC, AHCI), the AP trampoline, pages the bootloader
// identity-maps (its GDT and hand-over code) and, on the user side,
// KUSER_SHARED_DATA (0x7FFE0000), PE images (0x140000000), DLLs and pools
// (0x2_0000_0000+). So sharing happens one level down there:
//
//   process PML4[1..512] = kernel PML4[1..512]     (kernel, heap, physical map, ...)
//   process PML4[0]      = a private PDPT whose 1 GiB slots the kernel uses
//                          point at the kernel's tables; the rest are private.
//
// "Kernel slots" are the ones present in the kernel's tables when the address
// space is created. User mappings must never land in one: the user pages
// would show up in the kernel and every other process.
// `memory::map_page_checked` refuses such mappings.
//
// The kernel's tables never hold user mappings: the loader maps into the
// process's tables, and syscalls run on the process's CR3.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::{page_table::PageTableEntry, OffsetPageTable, PageTable, PageTableFlags, PhysFrame};
use x86_64::{PhysAddr, VirtAddr};

/// Physical address of the kernel's PML4 (the boot page tables).
static KERNEL_CR3: AtomicU64 = AtomicU64::new(0);

/// Record the boot page tables as the kernel's. Call once from `memory::init`.
pub fn init() {
    let (frame, _) = Cr3::read();
    KERNEL_CR3.store(frame.start_address().as_u64(), Ordering::Release);
}

pub fn kernel_cr3() -> u64 {
    KERNEL_CR3.load(Ordering::Acquire)
}

fn table(phys: u64) -> &'static mut PageTable {
    let virt = crate::mm::memory::get_phys_mem_offset() + phys;
    unsafe { &mut *virt.as_mut_ptr::<PageTable>() }
}

/// The kernel's PDPT for PML4 slot 0, if any.
fn kernel_low_pdpt() -> Option<&'static mut PageTable> {
    let entry = &table(kernel_cr3())[0];
    entry.flags().contains(PageTableFlags::PRESENT).then(|| table(entry.addr().as_u64()))
}

/// Log which PML4 slots, and which 1 GiB slots of the low 512 GiB, the kernel
/// uses. User regions must stay out of all of them.
pub fn log_kernel_layout() {
    let pml4 = table(kernel_cr3());
    let mut slots = alloc::vec::Vec::new();
    for (i, e) in pml4.iter().enumerate() {
        if e.flags().contains(PageTableFlags::PRESENT) {
            slots.push(i);
        }
    }
    crate::serial_println!("[ASPACE] kernel PML4 slots: {:?} (512 GiB each)", slots);
    if let Some(pdpt) = kernel_low_pdpt() {
        let gib: alloc::vec::Vec<usize> = pdpt.iter().enumerate()
            .filter(|(_, e)| e.flags().contains(PageTableFlags::PRESENT))
            .map(|(i, _)| i)
            .collect();
        crate::serial_println!("[ASPACE] kernel 1 GiB slots in the low 512 GiB: {:?}", gib);
        let pieces: alloc::vec::Vec<u64> = (0..2 * GIB / LARGE).filter(|&i| kernel_has(i * LARGE)).collect();
        crate::serial_println!("[ASPACE] kernel 2 MiB pieces in the lowest 2 GiB: {:?}", pieces);
    }
}

const GIB: u64 = 1 << 30;
const LARGE: u64 = 1 << 21;

/// A 32-bit program's image is made for 0x400000 and often can't move, but
/// the kernel uses some of the lowest GiB. So an address space for one shares
/// the two lowest GiBs a level further down: their page directories are its
/// own, and in them the 2 MiB pieces the kernel has something in point at the
/// kernel's tables. (Devices' registers that low are mapped before any
/// program runs.) For the address space at `cr3`, active, with nothing mapped
/// there yet. False if there's no memory for it.
#[must_use]
pub fn open_low(cr3: u64) -> bool {
    let pdpt = table(table(cr3)[0].addr().as_u64());
    for gib in 0..2 {
        let Some(frame) = crate::mm::memory::allocate_frame() else { return false };
        let own = table(frame.start_address().as_u64());
        own.zero();
        if let Some(kernel) = kernel_low_pd(gib) {
            for (o, k) in own.iter_mut().zip(kernel.iter()) {
                *o = k.clone();
            }
        }
        pdpt[gib].set_addr(frame.start_address(), PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE);
    }
    flush_here();
    true
}

/// The kernel's page directory for one of the lowest GiBs, if it has any.
fn kernel_low_pd(gib: usize) -> Option<&'static mut PageTable> {
    let e = &kernel_low_pdpt()?[gib];
    e.flags().contains(PageTableFlags::PRESENT).then(|| table(e.addr().as_u64()))
}

/// Has the address space at `cr3` page directories of its own (`open_low`)
/// for the GiB of `va`?
fn is_open(cr3: u64, va: u64) -> bool {
    if va >= 2 * GIB || cr3 == kernel_cr3() {
        return false;
    }
    let low = &table(cr3)[0];
    let gib = (va / GIB) as usize;
    let e = &table(low.addr().as_u64())[gib];
    e.flags().contains(PageTableFlags::PRESENT) && kernel_low_pdpt().is_none_or(|k| k[gib].addr() != e.addr())
}

/// Is there something of the kernel's in the 2 MiB at `va`, in the lowest two
/// GiBs?
fn kernel_has(va: u64) -> bool {
    kernel_low_pd((va / GIB) as usize).is_some_and(|pd| pd[(va % GIB / LARGE) as usize].flags().contains(PageTableFlags::PRESENT))
}

/// `past_kernel_slot` for an address space with the lowest two GiBs open, and
/// `base..base + size` in those.
pub fn past_kernel_piece(base: u64, size: u64) -> Option<u64> {
    let mut p = base & !(LARGE - 1);
    while p < base.saturating_add(size).min(2 * GIB) {
        if kernel_has(p) {
            return Some(p + LARGE);
        }
        p += LARGE;
    }
    None
}

/// True if `va` falls in what the address space at `cr3` shares with the
/// kernel.
pub fn is_shared(cr3: u64, va: u64) -> bool {
    if is_open(cr3, va) { kernel_has(va) } else { is_kernel_slot(va) }
}

/// True if `va` falls in a slot shared with the kernel (see module docs), in
/// which case a user mapping there would leak into every address space.
pub fn is_kernel_slot(va: u64) -> bool {
    let va = VirtAddr::new(va);
    let p4 = usize::from(va.p4_index());
    if p4 != 0 {
        return table(kernel_cr3())[p4].flags().contains(PageTableFlags::PRESENT);
    }
    match kernel_low_pdpt() {
        Some(pdpt) => pdpt[usize::from(va.p3_index())].flags().contains(PageTableFlags::PRESENT),
        None => false,
    }
}

/// If any of `base..base + size` is in a slot shared with the kernel, the
/// end of the first such slot: where to look next for a user address.
/// Firmware may put devices' registers anywhere, a whole 512 GiB slot up
/// included, so nothing that picks an address may skip this.
pub fn past_kernel_slot(base: u64, size: u64) -> Option<u64> {
    let mut p = base & !(GIB - 1);
    while p < base.saturating_add(size) {
        if is_kernel_slot(p) {
            let slot = if p >> 39 == 0 { GIB } else { 1 << 39 };
            return Some((p & !(slot - 1)) + slot);
        }
        p += GIB;
    }
    None
}

/// Build a new address space: kernel mappings shared, nothing else mapped.
/// Returns the physical address of its PML4.
pub fn create() -> Option<u64> {
    let pml4_frame = crate::mm::memory::allocate_frame()?;
    let pdpt_frame = match crate::mm::memory::allocate_frame() {
        Some(f) => f,
        None => {
            crate::mm::memory::deallocate_frame(pml4_frame);
            return None;
        }
    };
    let pml4_phys = pml4_frame.start_address().as_u64();
    let pdpt_phys = pdpt_frame.start_address().as_u64();

    let kernel = table(kernel_cr3());
    let pml4 = table(pml4_phys);
    let pdpt = table(pdpt_phys);
    pml4.zero();
    pdpt.zero();

    for i in 1..512 {
        pml4[i] = kernel[i].clone();
    }
    if let Some(kpdpt) = kernel_low_pdpt() {
        for j in 0..512 {
            pdpt[j] = kpdpt[j].clone();
        }
    }
    pml4[0].set_addr(
        PhysAddr::new(pdpt_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE,
    );
    Some(pml4_phys)
}

/// A mapper for the address space whose PML4 is at `cr3`. It need not be the
/// active one; pages it maps are reachable only once `cr3` is loaded.
pub fn mapper_for(cr3: u64) -> OffsetPageTable<'static> {
    unsafe { OffsetPageTable::new(table(cr3), crate::mm::memory::get_phys_mem_offset()) }
}

/// Load `cr3` (the kernel's if 0) into CR3, unless it is already active.
pub fn activate(cr3: u64) {
    let cr3 = if cr3 == 0 { kernel_cr3() } else { cr3 };
    let (current, _) = Cr3::read();
    if current.start_address().as_u64() != cr3 {
        // Before the load, so a CPU that changes these tables and then finds
        // this one not in them knows the load will see the change.
        LOADED[crate::arch::smp::cpu_index()].store(cr3, Ordering::SeqCst);
        let frame = PhysFrame::containing_address(PhysAddr::new(cr3));
        unsafe { Cr3::write(frame, Cr3Flags::empty()) };
    }
}

/// The tables each CPU runs on (0 until it first changes them: the kernel's).
static LOADED: [AtomicU64; crate::arch::smp::MAX_CPUS] = [const { AtomicU64::new(0) }; crate::arch::smp::MAX_CPUS];

/// True if CPU `cpu` is on the tables at `cr3`, or about to be.
pub fn loaded_on(cpu: usize, cr3: u64) -> bool {
    LOADED[cpu].load(Ordering::SeqCst) == cr3
}

/// Forget what this CPU remembers of user pages: loads CR3 again.
pub fn flush_here() {
    let (frame, flags) = Cr3::read();
    unsafe { Cr3::write(frame, flags) };
}

/// Pages of the address space at `cr3` were taken away or restricted: make
/// every CPU running it forget them, this one too. Only then may the frames
/// be given to anyone else. False if a CPU never answered.
#[must_use]
pub fn flush_everywhere(cr3: u64) -> bool {
    if active() == cr3 {
        flush_here();
    }
    crate::arch::smp::flush_others(cr3)
}

/// Pages of the kernel's own, which every address space has, were taken away:
/// make every CPU forget them, as `flush_everywhere`.
#[must_use]
pub fn flush_kernel_everywhere() -> bool {
    x86_64::instructions::interrupts::without_interrupts(|| {
        flush_here();
        crate::arch::smp::flush_all_others()
    })
}

/// The page-table entries that hold something in [start, end) of the tables at
/// `cr3`, in order, until `f` returns false. Tables that aren't there are
/// stepped over whole, so an empty terabyte costs a thousand steps. Slots
/// shared with the kernel and large pages are left out. Returns the address
/// it stopped at.
pub fn for_each_entry(cr3: u64, start: u64, end: u64, mut f: impl FnMut(u64, &mut PageTableEntry) -> bool) -> Option<u64> {
    let there = |e: &PageTableEntry| e.flags().contains(PageTableFlags::PRESENT) && !e.flags().contains(PageTableFlags::HUGE_PAGE);
    let mut va = start & !0xFFF;
    let l4 = table(cr3);
    while va < end {
        let index = |level: u32| ((va >> (12 + 9 * level)) & 511) as usize;
        let after = |level: u32| (va | ((1u64 << (12 + 9 * level)) - 1)) + 1;
        let e4 = &l4[index(3)];
        if !there(e4) {
            va = after(3);
            continue;
        }
        let e3 = &table(e4.addr().as_u64())[index(2)];
        if !there(e3) || is_kernel_slot(va) && !is_open(cr3, va) {
            va = after(2);
            continue;
        }
        let e2 = &table(e3.addr().as_u64())[index(1)];
        if !there(e2) || is_shared(cr3, va) {
            va = after(1);
            continue;
        }
        let l1 = table(e2.addr().as_u64());
        let stop = after(1).min(end);
        while va < stop {
            let e = &mut l1[((va >> 12) & 511) as usize];
            if !e.is_unused() && !f(va, e) {
                return Some(va);
            }
            va += 0x1000;
        }
    }
    None
}

/// The 2 MiB pages with any of [start, end) in the tables at `cr3`: where each
/// starts, and its entry. Slots shared with the kernel are left out.
pub fn for_each_large(cr3: u64, start: u64, end: u64, mut f: impl FnMut(u64, &mut PageTableEntry)) {
    let l4 = table(cr3);
    let mut va = start & !(LARGE - 1);
    while va < end {
        let e4 = &l4[((va >> 39) & 511) as usize];
        if !e4.flags().contains(PageTableFlags::PRESENT) {
            va = (va | ((1 << 39) - 1)) + 1;
            continue;
        }
        let e3 = &table(e4.addr().as_u64())[((va >> 30) & 511) as usize];
        if !e3.flags().contains(PageTableFlags::PRESENT) || e3.flags().contains(PageTableFlags::HUGE_PAGE) || is_kernel_slot(va) && !is_open(cr3, va) {
            va = (va | ((1 << 30) - 1)) + 1;
            continue;
        }
        let e2 = &mut table(e3.addr().as_u64())[((va >> 21) & 511) as usize];
        if e2.flags().contains(PageTableFlags::PRESENT | PageTableFlags::HUGE_PAGE) && !is_shared(cr3, va) {
            f(va, e2);
        }
        va += LARGE;
    }
}

pub fn active() -> u64 {
    Cr3::read().0.start_address().as_u64()
}

/// Run `f` with `cr3` loaded, then restore the previous CR3. Kernel memory
/// stays reachable throughout (it is shared). `f` keeps the CPU; if it can't,
/// see `kthread::with_cr3`.
pub fn with<R>(cr3: u64, f: impl FnOnce() -> R) -> R {
    let previous = active();
    activate(cr3);
    let r = f();
    // `f` must not give up the CPU: this thread comes back on its own tables.
    #[cfg(feature = "autorun")]
    if cr3 != 0 && active() != cr3 {
        crate::serial_println!("[CHECK] the CPU was given up while in another address space ({:#x}, then {:#x})", cr3, active());
    }
    activate(previous);
    r
}

/// Who's at work in a process's address space, so that it isn't taken down
/// under them: other programs' system calls (ReadProcessMemory), and the
/// kernel's own. (`Process::in_memory`.)
pub struct Hold(core::sync::atomic::AtomicU32);

/// It's going or gone: nobody gets in any more.
const GONE: u32 = 1 << 31;

impl Hold {
    pub const fn new() -> Self {
        Hold(core::sync::atomic::AtomicU32::new(0))
    }

    /// `with` for the address space at `cr3`, which this is the hold on. None,
    /// and `f` isn't run, once it's gone.
    pub fn with<R>(&self, cr3: u64, f: impl FnOnce() -> R) -> Option<R> {
        self.0.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n & GONE == 0).then(|| n + 1)).ok()?;
        let r = with(cr3, f);
        self.0.fetch_sub(1, Ordering::SeqCst);
        Some(r)
    }

    /// Let nobody in any more, and wait for those who are. They're on other
    /// CPUs, don't give theirs up, and answer a TLB flush (an NMI) however this
    /// one waits. False if one never came out: the tables must stay then.
    #[must_use]
    pub fn end(&self) -> bool {
        self.0.fetch_or(GONE, Ordering::SeqCst);
        let start = crate::arch::time::now_ms();
        while self.0.load(Ordering::SeqCst) != GONE {
            if crate::arch::time::now_ms().saturating_sub(start) > 10_000 {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }
}

/// Free the page-table frames private to the address space at `cr3`: its
/// PML4, its low PDPT, and every table under a slot it doesn't share with the
/// kernel. Leaf frames are not touched: the process's own teardown
/// (`loader::release_process_memory`) frees the pages it mapped. `cr3` must
/// not be active on any CPU.
pub fn destroy(cr3: u64) {
    if cr3 == 0 || cr3 == kernel_cr3() {
        return;
    }
    assert!(active() != cr3, "[ASPACE] destroying the active address space");

    let kernel = table(kernel_cr3());
    let pml4 = table(cr3);
    let mut freed = 0usize;

    // PML4[0]: the private PDPT; free whatever hangs off its private slots.
    let low = &pml4[0];
    if low.flags().contains(PageTableFlags::PRESENT) {
        let pdpt_phys = low.addr().as_u64();
        let pdpt = table(pdpt_phys);
        let kpdpt = kernel_low_pdpt();
        // Directories of its own for the lowest GiBs (`open_low`): what the
        // kernel has in them isn't this address space's.
        for j in 0..2 {
            if is_open(cr3, j as u64 * GIB) {
                for (i, e) in table(pdpt[j].addr().as_u64()).iter_mut().enumerate() {
                    if kernel_has(j as u64 * GIB + i as u64 * LARGE) {
                        e.set_unused();
                    }
                }
            }
        }
        for j in 0..512 {
            let e = &pdpt[j];
            if !e.flags().contains(PageTableFlags::PRESENT) { continue; }
            let shared = kpdpt.as_ref().is_some_and(|k| k[j].addr() == e.addr()
                && k[j].flags().contains(PageTableFlags::PRESENT));
            if !shared && !e.flags().contains(PageTableFlags::HUGE_PAGE) {
                freed += free_subtree(e.addr().as_u64(), 2);
            }
        }
        free_table(pdpt_phys);
        freed += 1;
    }

    for i in 1..512 {
        let e = &pml4[i];
        if !e.flags().contains(PageTableFlags::PRESENT) { continue; }
        let shared = kernel[i].flags().contains(PageTableFlags::PRESENT) && kernel[i].addr() == e.addr();
        if !shared {
            freed += free_subtree(e.addr().as_u64(), 3);
        }
    }
    free_table(cr3);
    freed += 1;
    crate::trace_println!("[ASPACE] freed {} page-table frames of address space {:#x}", freed, cr3);
}

/// Free the table at `phys` (a level-`level` table: 3 = PDPT, 2 = PD, 1 = PT)
/// and every table below it. Returns how many table frames were freed.
fn free_subtree(phys: u64, level: u8) -> usize {
    let mut freed = 0;
    if level > 1 {
        let t = table(phys);
        for e in t.iter() {
            let f = e.flags();
            if f.contains(PageTableFlags::PRESENT) && !f.contains(PageTableFlags::HUGE_PAGE) {
                freed += free_subtree(e.addr().as_u64(), level - 1);
            }
        }
    }
    free_table(phys);
    freed + 1
}

fn free_table(phys: u64) {
    crate::mm::memory::deallocate_frame(PhysFrame::containing_address(PhysAddr::new(phys)));
}
