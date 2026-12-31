// =============================================================================
// VEILOS: KUSER_SHARED_DATA (WIN32_DESIGN.md, W4)
// =============================================================================
//
// The page at 0x7FFE0000 that every Windows process can read: OS version,
// tick count, interrupt time, system time, the performance-counter
// frequency. One physical frame, mapped read-only into each process; the
// kernel writes it through the physical-memory map, and the BSP's timer
// keeps the clocks current (`tick`).
//
// System time comes from the CMOS clock read once, at the first program
// start, plus the time since: FILETIME units (100 ns since 1601-01-01), UTC.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

use nt_abi::kusd as off;

pub const ADDRESS: u64 = 0x7FFE_0000;

/// Physical address of the shared frame (0 until the first program starts).
static FRAME: AtomicU64 = AtomicU64::new(0);
/// System time (FILETIME) at kernel time 0.
static BOOT_FILETIME: AtomicU64 = AtomicU64::new(0);

/// Kernel address of the page, if it exists.
fn page() -> Option<*mut u8> {
    let phys = FRAME.load(Ordering::Acquire);
    (phys != 0).then(|| (crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8)
}

/// Days from 1601-01-01 to `y-m-d` (proleptic Gregorian).
pub fn days_since_1601(y: i64, m: i64, d: i64) -> i64 {
    // days_from_civil (Howard Hinnant), epoch moved from 1970 to 1601.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + 134_774
}

/// The time now, as a FILETIME (what the page's SystemTime says).
pub fn system_time() -> u64 {
    let Some(p) = page() else { return 0 };
    loop {
        unsafe {
            let high1 = core::ptr::read_volatile(p.add(0x18) as *const u32);
            let low = core::ptr::read_volatile(p.add(0x14) as *const u32);
            let high2 = core::ptr::read_volatile(p.add(0x1C) as *const u32);
            if high1 == high2 {
                return (high1 as u64) << 32 | low as u64;
            }
        }
    }
}

fn write_ksystem_time(p: *mut u8, offset: usize, value: u64) {
    // Readers loop until High1Time == High2Time, so High2 goes first.
    unsafe {
        core::ptr::write_volatile(p.add(offset + 8) as *mut u32, (value >> 32) as u32);
        core::ptr::write_volatile(p.add(offset) as *mut u32, value as u32);
        core::ptr::write_volatile(p.add(offset + 4) as *mut u32, (value >> 32) as u32);
    }
}

/// Create and fill the page (once).
fn ensure() -> Result<(), &'static str> {
    if FRAME.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let frame = crate::mm::memory::allocate_frame().ok_or("no frame for KUSER_SHARED_DATA")?;
    let phys = frame.start_address().as_u64();
    let p = (crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8;
    let ms = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    set_boot_time(ms);
    let now = crate::sys::timezone::date_of((BOOT_FILETIME.load(Ordering::Relaxed) / 10_000_000) as i64 + ms as i64 / 1000);
    unsafe {
        core::ptr::write_bytes(p, 0, 4096);
        let w32 = |o: usize, v: u32| core::ptr::write_unaligned(p.add(o) as *mut u32, v);
        w32(off::TICK_COUNT_MULTIPLIER, 1 << 24); // tick count is in ms
        w32(off::NT_BUILD_NUMBER, 19041);
        w32(off::NT_PRODUCT_TYPE, 1); // NtProductWinNt
        *p.add(off::PRODUCT_TYPE_IS_VALID) = 1;
        core::ptr::write_unaligned(p.add(off::NATIVE_PROCESSOR_ARCHITECTURE) as *mut u16, 9); // AMD64
        w32(off::NT_MAJOR_VERSION, 10);
        w32(off::NT_MINOR_VERSION, 0);
        core::ptr::write_unaligned(p.add(off::QPC_FREQUENCY) as *mut u64, crate::arch::time::tsc_hz());
        w32(off::COOKIE, (crate::arch::time::rdtsc() as u32) | 1);
    }
    FRAME.store(phys, Ordering::Release);
    tick(ms);
    crate::serial_println!("[KUSD] shared page at {:#x}, {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC", phys,
        now.year, now.month, now.day, now.hour, now.minute, now.second);
    Ok(())
}

/// System time at kernel time 0, from the clock chip now (UTC, whatever
/// it keeps: sys::timezone).
fn set_boot_time(now_ms: u64) {
    let secs = crate::sys::timezone::utc_from_rtc(&crate::vsh::shell::rtc_now());
    BOOT_FILETIME.store((secs as u64 * 10_000_000).saturating_sub(now_ms * 10_000), Ordering::Release);
}

/// The clock was set, or the time zone (or what the clock chip keeps)
/// changed: the system time again from the clock chip, and the bias.
pub fn resync() {
    let Some(_) = page() else { return };
    let ms = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    set_boot_time(ms);
    LAST_BIAS_SEC.store(u64::MAX, Ordering::Relaxed);
    tick(ms);
}

/// The time is `utc` (as a FILETIME) now: finer than the clock chip's.
pub fn set_time(utc: u64) {
    let ms = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    BOOT_FILETIME.store(utc.saturating_sub(ms * 10_000), Ordering::Release);
    LAST_BIAS_SEC.store(u64::MAX, Ordering::Relaxed);
    tick(ms);
}

/// When the bias was last worked out (seconds of kernel time).
static LAST_BIAS_SEC: AtomicU64 = AtomicU64::new(u64::MAX);

/// Map the page read-only at 0x7FFE0000 in the address space `mapper` edits.
pub fn map_into(mapper: &mut impl Mapper<Size4KiB>, fa: &mut impl FrameAllocator<Size4KiB>) -> Result<(), &'static str> {
    ensure()?;
    let frame = PhysFrame::containing_address(PhysAddr::new(FRAME.load(Ordering::Acquire)));
    let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    crate::mm::memory::map_page_checked(Page::containing_address(VirtAddr::new(ADDRESS)), frame, flags, mapper, fa)
}

/// Where kernel-mode code reads the page: Windows drivers (nt/ntos) read
/// KUSER_SHARED_DATA at this fixed address directly (the WDK's
/// KeQueryInterruptTime and SharedUserData macros), not at 0x7FFE0000.
pub const KERNEL_ADDRESS: u64 = 0xFFFF_F780_0000_0000;

/// Map the page read-only at `KERNEL_ADDRESS` in the kernel's address
/// space. At boot, before any process exists: processes share the kernel's
/// upper-half tables as they are when the process is made.
pub fn map_kernel_view() -> Result<(), &'static str> {
    ensure()?;
    let frame = PhysFrame::containing_address(PhysAddr::new(FRAME.load(Ordering::Acquire)));
    let flags = PageTableFlags::PRESENT | PageTableFlags::GLOBAL | PageTableFlags::NO_EXECUTE;
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    crate::mm::memory::map_page_checked(Page::containing_address(VirtAddr::new(KERNEL_ADDRESS)), frame, flags, &mut mapper, &mut fa)
}

/// The BSP's timer (or, while it is held off, the hang watchdog on CPU 1):
/// update the clocks to kernel time `now_ms`. While the BSP rests, any CPU
/// that is awake (arch/rest.rs). One at a time, and never back.
pub fn tick(now_ms: u64) {
    static WRITING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let Some(p) = page() else { return };
    if WRITING.swap(true, Ordering::Acquire) {
        return;
    }
    if now_ms >= LAST.load(Ordering::Relaxed) {
        LAST.store(now_ms, Ordering::Relaxed);
        write_clocks(p, now_ms);
    }
    WRITING.store(false, Ordering::Release);
}

fn write_clocks(p: *mut u8, now_ms: u64) {
    let interrupt_time = now_ms * 10_000;
    write_ksystem_time(p, off::INTERRUPT_TIME, interrupt_time);
    let system = BOOT_FILETIME.load(Ordering::Relaxed) + interrupt_time;
    write_ksystem_time(p, off::SYSTEM_TIME, system);
    // The time zone's bias in force (daylight saving time starts and ends
    // as time goes on): worked out once a second.
    let sec = now_ms / 1000;
    if LAST_BIAS_SEC.swap(sec, Ordering::Relaxed) != sec {
        let (bias, dst) = crate::sys::timezone::bias_now((system / 10_000_000) as i64);
        write_ksystem_time(p, off::TIME_ZONE_BIAS, (bias as i64 * 60 * 10_000_000) as u64);
        let id: u32 = if !crate::sys::timezone::zone().rule.has_daylight() { 0 } else if dst { 2 } else { 1 };
        unsafe { core::ptr::write_volatile(p.add(off::TIME_ZONE_ID) as *mut u32, id) };
    }
    write_ksystem_time(p, off::TICK_COUNT, now_ms);
    unsafe { core::ptr::write_volatile(p.add(off::TICK_COUNT_LOW_DEPRECATED) as *mut u32, now_ms as u32) };
}
