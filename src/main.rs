// -----| VEILOS Kernel Entry |-----

#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]
// #![feature(naked_functions)] // Stable since 1.88

extern crate alloc;

// -----| kernel modules |-----

pub mod arch;      // GDT, interrupts, APICs, SMP, timebase
pub mod mm;        // physical memory, the heap, address spaces
pub mod sched;     // processes, threads, the scheduler
pub mod hal;       // device model, PCI, hot-plug
pub mod drivers;   // storage, network, USB, audio
pub mod fs;        // VFS, block layer, file systems
pub mod net;       // network stack, TLS, distributed mesh
pub mod security;  // capabilities, sandboxing, policy, users, crypto
pub mod exec;      // PE images and loaders
pub mod nt;        // the Windows NT personality
pub mod native;    // native VEILOS apps (NATIVE_ABI_DESIGN.md)
pub mod gfx;       // framebuffers and rendering
pub mod gui;       // windows, widgets, desktop
pub mod vsh;       // the shell and its language
pub mod sys;       // logging, crash, power, diagnostics
pub mod userland;  // native apps, packages, SDKs
pub mod task;      // async executor, input and the terminal
use core::panic::PanicInfo;
use core::fmt::{self, Write};
use spin::Mutex;
use uart_16550::SerialPort;
use pc_keyboard::{DecodedKey, HandleControl, Keyboard, ScancodeSet1};
use bootloader_api::{BootInfo, BootloaderConfig, entry_point};

/// Persistent keyboard decoder state — shared across all frames of the
/// gui_refresh_task so that modifier keys (Shift, Caps-Lock) are remembered.
/// The layout is the one in use (sys::keyboard_layout), read at each key.
static KB: spin::Mutex<Option<Keyboard<crate::sys::keyboard_layout::Active, ScancodeSet1>>> =
    spin::Mutex::new(None);

// -----| serial port |-----

/// The standard serial port address for COM1.
const COM1_ADDR: u16 = 0x3F8;

/// Global interface for serial port output.
pub static SERIAL_WRITER: Mutex<SerialPort> = Mutex::new(unsafe {
    SerialPort::new(COM1_ADDR)
});

/// Prints to the host across the serial port.
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => ($crate::_serial_print(format_args!($($arg)*)));
}

/// Prints to the host across the serial port, appending a newline.
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($($arg:tt)*) => ($crate::serial_print!("{}\n", format_args!($($arg)*)));
}

/// Detailed serial logging (loader, modules, thread and exit details): on in
/// Security Mode, where it is part of the audit trail, off in Performance
/// Mode, where each byte is an I/O-port write (a VM exit in a VM).
pub static VERBOSE_LOG: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

/// `serial_println!` while `VERBOSE_LOG` is on.
#[macro_export]
macro_rules! trace_println {
    ($($arg:tt)*) => {
        if $crate::VERBOSE_LOG.load(core::sync::atomic::Ordering::Relaxed) {
            $crate::serial_println!($($arg)*);
        }
    };
}

// -----| vga macros |-----

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::gfx::vga_buffer::_print(format_args!($($arg)*)));
}

#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

#[doc(hidden)]
pub fn _serial_print(args: fmt::Arguments) {
    // Interrupts off while the queue is held: an interrupt handler that
    // logs on this CPU would wait for itself.
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut q = if SERIAL_FORCE.load(core::sync::atomic::Ordering::Relaxed) {
            // A panic (maybe from an NMI that stopped the queue's holder on
            // this CPU): never wait for it.
            match SERIAL_QUEUE.try_lock() {
                Some(q) => q,
                None => {
                    unsafe { SERIAL_QUEUE.force_unlock() };
                    SERIAL_QUEUE.lock()
                }
            }
        } else {
            SERIAL_QUEUE.lock()
        };
        let _ = q.write_fmt(args);
        if SERIAL_ASYNC.load(core::sync::atomic::Ordering::Relaxed) {
            q.pump();
        } else {
            q.drain();
        }
    });
    // Kept in memory too, for DMESG on machines with no serial port.
    crate::sys::klog::record(args);
}

// Serial output goes through a queue. A real serial port takes about 90 µs
// a byte (115200 baud), and waiting for it with interrupts off, as every
// line once did, froze the whole PC for minutes while a driver trace
// logged thousands of lines: no mouse, no keyboard, no way to stop it.
// Now a line is queued and as much is sent as the port takes at once (its
// 16-byte FIFO); the timer interrupt sends more each millisecond, which
// keeps up with the port. A full queue drops output (the kernel log in
// memory still has it) and says how much. Before the timer runs, and from
// a panic on, output is sent straight away, waiting for the port.

/// From a panic on (`serial_sync`): the queue's lock is forced if held.
static SERIAL_FORCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Queued from the first timer tick on (`serial_tick`), until a panic.
static SERIAL_ASYNC: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

const SERIAL_QUEUE_SIZE: usize = 256 * 1024;
/// Bytes `pump` sends at most a call (more than a real port takes in a
/// millisecond, one timer tick).
const PUMP_MAX: usize = 2048;
/// Bytes `drain` sends at most (the newest): about 1.4 s at 115200 baud.
const DRAIN_MAX: usize = 16 * 1024;

struct SerialQueue {
    buf: [u8; SERIAL_QUEUE_SIZE],
    /// Next byte to send, and how many are waiting.
    head: usize,
    len: usize,
    /// Bytes dropped since the queue was last full.
    dropped: u64,
}

static SERIAL_QUEUE: Mutex<SerialQueue> = Mutex::new(SerialQueue { buf: [0; SERIAL_QUEUE_SIZE], head: 0, len: 0, dropped: 0 });

impl SerialQueue {
    fn push(&mut self, b: u8) {
        if self.len == SERIAL_QUEUE_SIZE {
            self.dropped += 1;
            return;
        }
        self.buf[(self.head + self.len) % SERIAL_QUEUE_SIZE] = b;
        self.len += 1;
    }

    fn pop(&mut self) -> u8 {
        let b = self.buf[self.head];
        self.head = (self.head + 1) % SERIAL_QUEUE_SIZE;
        self.len -= 1;
        b
    }

    /// Line status register: the transmitter is empty (bit 5).
    fn port_ready() -> bool {
        unsafe { x86_64::instructions::port::Port::<u8>::new(COM1_ADDR + 5).read() & 0x20 != 0 }
    }

    fn send(b: u8) {
        unsafe { x86_64::instructions::port::Port::<u8>::new(COM1_ADDR).write(b) };
    }

    /// Send what the port takes now, without waiting.
    fn pump(&mut self) {
        // With interrupts off: a missing port reads ready (0xFF) for every
        // byte, so at most PUMP_MAX a call (the timer sends more next tick).
        // Sending all of a queue a driver kept refilling held the BSP with
        // interrupts off for good on the test PC.
        let mut sent = 0;
        while self.len > 0 && sent < PUMP_MAX && Self::port_ready() {
            sent += 16;
            // An empty transmitter takes a FIFO's worth.
            for _ in 0..16 {
                if self.len == 0 {
                    break;
                }
                let b = self.pop();
                Self::send(b);
            }
        }
        self.note_dropped();
    }

    /// Send everything, waiting for the port.
    fn drain(&mut self) {
        // A missing port reads 0xFF (ready); a stuck one isn't waited for
        // past about a second a byte. At 115200 baud a full queue takes 22 s
        // with interrupts off (a driver's trace filled it on the test PC):
        // past DRAIN_MAX the rest is dropped (DMESG keeps it).
        if self.len > DRAIN_MAX {
            let drop = self.len - DRAIN_MAX;
            self.head = (self.head + drop) % SERIAL_QUEUE_SIZE;
            self.len -= drop;
            self.dropped += drop as u64;
        }
        while self.len > 0 {
            let mut n = 0u32;
            while !Self::port_ready() && n < 1_000_000 {
                core::hint::spin_loop();
                n += 1;
            }
            let b = self.pop();
            Self::send(b);
        }
        self.note_dropped();
    }

    /// Once there is room again, say how much was dropped.
    fn note_dropped(&mut self) {
        if self.dropped > 0 && self.len + 64 < SERIAL_QUEUE_SIZE {
            let n = self.dropped;
            self.dropped = 0;
            let _ = write!(self, "\n[SERIAL] {} bytes of output dropped (the port is slower; DMESG has them)\n", n);
        }
    }
}

impl core::fmt::Write for SerialQueue {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            self.push(b);
        }
        Ok(())
    }
}

/// From the BSP's timer interrupt: send what the port takes, and queue
/// output from now on.
pub fn serial_tick() {
    if SERIAL_FORCE.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    SERIAL_ASYNC.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(mut q) = SERIAL_QUEUE.try_lock() {
        q.pump();
    }
}

/// Output is queued for the port (or being queued): the tick is to send it.
pub fn serial_waiting() -> bool {
    SERIAL_QUEUE.try_lock().is_none_or(|q| q.len > 0)
}

/// Send what is queued now, waiting for the port (queueing stays on): for
/// a stretch without timer ticks, such as waking from sleep.
pub fn serial_flush() {
    SERIAL_QUEUE.lock().drain();
}

/// At a panic: send what is queued and everything after straight away.
pub fn serial_sync() {
    SERIAL_ASYNC.store(false, core::sync::atomic::Ordering::Relaxed);
    SERIAL_FORCE.store(true, core::sync::atomic::Ordering::Relaxed);
    if SERIAL_QUEUE.try_lock().is_none() {
        unsafe { SERIAL_QUEUE.force_unlock() };
    }
    SERIAL_QUEUE.lock().drain();
}

// -----| kernel entry point |-----

/// What the bootloader (0.11) sets up before kernel_main. The physical-memory
/// map and the bootloader's other mappings (stack, boot info, framebuffer)
/// go in the upper half: the low 512 GiB holds the kernel image and every
/// process's user space (address_space.rs).
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    use bootloader_api::config::Mapping;
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config.mappings.dynamic_range_start = Some(0xFFFF_8000_0000_0000);
    config.kernel_stack_size = 1024 * 1024;
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// Halt with a fatal message on critical boot failures.
/// Unlike panic!, this is intentionally minimal — it runs before the heap
/// or IDT are guaranteed to be live, so it only touches serial + VGA.
macro_rules! boot_assert {
    ($result:expr, $msg:literal) => {
        match $result {
            Ok(v) => v,
            Err(e) => {
                $crate::serial_println!("[BOOT FATAL] {}: {:?}", $msg, e);
                $crate::gfx::vga_buffer::VGA_WRITER.lock().set_colour(
                    $crate::gfx::vga_buffer::VgaColour::White,
                    $crate::gfx::vga_buffer::VgaColour::Red,
                );
                $crate::println!("\n[BOOT FATAL] {}", $msg);
                loop { unsafe { core::arch::asm!("hlt"); } }
            }
        }
    };
}

/// Keep what the bootloader found that the rest of boot needs: the
/// framebuffer (the boot console draws on it from here on) and the ACPI RSDP
/// (UEFI machines have none where smp.rs used to look).
fn take_boot_info(boot_info: &mut BootInfo) {
    use bootloader_api::info::PixelFormat;
    if let Some(rsdp) = boot_info.rsdp_addr.into_option() {
        crate::arch::smp::set_rsdp(rsdp);
    }
    if let Some(addr) = boot_info.ramdisk_addr.into_option() {
        crate::fs::block::set_ram_disk(addr, boot_info.ramdisk_len as usize);
    }
    // Where the kernel's ELF file is: fs::block::choose_root finds the disk it
    // came from by looking for it on each boot partition.
    crate::fs::block::set_kernel_image(boot_info.kernel_addr, boot_info.kernel_len);
    if let Some(fb) = boot_info.framebuffer.as_mut() {
        let info = fb.info();
        let virt = fb.buffer_mut().as_mut_ptr() as u64;
        let pixels = match info.pixel_format {
            PixelFormat::Rgb => Some(gfx::vga_buffer::Pixels::Rgb),
            PixelFormat::Bgr => Some(gfx::vga_buffer::Pixels::Bgr),
            PixelFormat::U8 => Some(gfx::vga_buffer::Pixels::Grey),
            _ => None,
        };
        serial_println!(
            "[BOOT] framebuffer {}x{}, {} bytes/pixel, {:?}, stride {}",
            info.width, info.height, info.bytes_per_pixel, info.pixel_format, info.stride
        );
        if let Some(pixels) = pixels {
            // The bootloader maps the framebuffer at `virt`; its physical
            // address is found again once paging is known (graphics.rs).
            gfx::vga_buffer::init_framebuffer(gfx::vga_buffer::FirmwareFb {
                virt,
                byte_len: info.byte_len,
                width: info.width,
                height: info.height,
                stride: info.stride,
                bytes_per_pixel: info.bytes_per_pixel,
                pixels,
            });
        }
    } else {
        serial_println!("[BOOT] no framebuffer from the firmware");
    }
}

/// No disk holds a VEILOS volume (block.rs: the `VEILOS.VOL` marker). Stop
/// here, before anything is written: every other volume stays untouched.
fn no_system_volume() -> ! {
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(gfx::vga_buffer::VgaColour::White, gfx::vga_buffer::VgaColour::Red);
    println!();
    println!(" VEILOS could not find its system volume.                                       ");
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(gfx::vga_buffer::VgaColour::LightGray, gfx::vga_buffer::VgaColour::Black);
    println!();
    println!(" No disk has a filesystem with {} at its root, so VEILOS has", crate::fs::block::VOLUME_MARKER);
    println!(" stopped here. It has written nothing to any disk. The volumes it found");
    println!(" are listed above; they were only read.");
    println!();
    println!(" Make a VEILOS disk with tools/mkdisk.py, or copy storage/VEILOS.VOL to the");
    println!(" root of the FAT32 volume VEILOS should use. Press any key to restart.");
    serial_println!("[BOOT] no VEILOS system volume ({} not found on any disk): stopped, nothing written", crate::fs::block::VOLUME_MARKER);
    // The same on a framebuffer, for machines with no VGA text mode (UEFI,
    // a display with no VGA core). Binding the display writes to no disk.
    crate::hal::bind(crate::hal::DeviceClass::Display);
    let volumes = crate::fs::block::found_volumes();
    let mut body = alloc::string::String::from("Volumes found (each was only read):\n");
    if volumes.is_empty() {
        body.push_str("  none\n");
    }
    for v in &volumes {
        body.push_str("  ");
        body.push_str(v);
        body.push('\n');
    }
    crate::sys::crash::paint_stop(
        b"VEILOS COULD NOT FIND ITS SYSTEM VOLUME.",
        &[
            b"NO DISK HAS A FILESYSTEM WITH VEILOS.VOL AT ITS ROOT, SO VEILOS STOPPED HERE.",
            b"IT HAS WRITTEN NOTHING TO ANY DISK.",
            b"MAKE A VEILOS DISK WITH TOOLS/MKDISK.PY, OR COPY STORAGE/VEILOS.VOL TO THE ROOT",
            b"OF THE FAT32 VOLUME VEILOS SHOULD USE. PRESS ANY KEY TO RESTART.",
        ],
        body.as_bytes(),
    );
    crate::sys::power::wait_key_then_reset()
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // -----| initialization |-----
    SERIAL_WRITER.lock().init();
    take_boot_info(boot_info);
    let boot_info: &'static BootInfo = boot_info;
    
    // Welcome message to Serial Terminal
    serial_println!("\n\n\n");
    serial_print!(
        r"
         ____   _______________.___.____    ________    _________
         \   \ /   /\_   _____/|   |    |   \_____  \  /   _____/
          \   Y   /  |    __)_ |   |    |    /   |   \ \_____  \ 
           \     /   |        \|   |    |___/    |    \/        \
            \___/   /_______  /|___|_______ \_______  /_______  /
                            \/             \/       \/        \/ 
        "
    );
    serial_println!("\n\n\n");
    
    // Welcome message to Screen
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::LightCyan, 
        gfx::vga_buffer::VgaColour::Black
    );
    println!("VEILOS v0.1.0");
    
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::LightGreen, 
        gfx::vga_buffer::VgaColour::Black
    );
    println!("System starting...");

    // Set up GDT and TSS for Double Fault handling
    arch::gdt::init();

    // Enable SSE on the BSP (APs do the same in arch::smp::ap_entry).
    crate::arch::smp::enable_sse();
    // Write-combining memory type for framebuffers (same PAT on every CPU).
    crate::arch::smp::init_pat();
    crate::arch::cpupower::init_cpu(true);
    crate::arch::cpuinfo::record(0);
    crate::serial_println!("[INIT] SSE enabled (CR4.OSFXSR+OSXMMEXCPT, CR0.EM/TS cleared)");

    // Calibrate the TSC against the PIT: the clock for delay_us and driver timeouts.
    crate::arch::time::init();
    crate::security::entropy::init();

    // Set up IDT and Hardware Interrupts (PIC)
    arch::interrupts::init_idt();
    unsafe { arch::interrupts::PICS.lock().initialize() };
    // Which lines start enabled: the timer, the keyboard and the cascade (the
    // mouse enables IRQ 12 itself). `initialize` keeps the firmware's masks,
    // and the I/O APIC set-up copies them: a BIOS leaves these open, but UEFI
    // firmware masks every line, and then no timer tick or key ever arrived.
    unsafe { arch::interrupts::PICS.lock().write_masks(0xF8, 0xFF) };
    x86_64::instructions::interrupts::enable();
    
    // Set up Advanced Memory Management (Paging and Frame Allocation)
    use x86_64::VirtAddr;
    
    let phys_mem_offset = VirtAddr::new(
        boot_info.physical_memory_offset.into_option().expect("the bootloader didn't map physical memory"),
    );
    let mut mapper = unsafe { mm::memory::init(phys_mem_offset) };
    mm::memory::init_frame_allocator(&boot_info.memory_regions);
    let mut frame_allocator = mm::memory::GlobalFrameAllocator;
    
    println!("Memory Map loaded.");
    
    // Set up Global Allocator for Heap memory (Vec, Box, String)
    boot_assert!(
        mm::allocator::init_heap(),
        "Heap initialization failed — cannot continue"
    );

    // Heap is now live — safe to initialise the adaptive scheduler.
    crate::sched::scheduler::init();
    // Windows drivers' pool and image region: before any process exists, so
    // every address space shares its tables (ntos/pool.rs).
    crate::nt::ntos::init();
    crate::nt::dxgk::init();
    println!("Heap Initialized with Physical RAM Paging.");
    // Without PIT channel 2 or a CPUID rate: the TSC against the HPET.
    crate::arch::time::calibrate_late();

    // Register kernel process (PID 0) with full capabilities for system services.
    crate::sched::process::PROCESSOR.lock().register_kernel();

    // -----| SMP: start Application Processors |-----
    // Must happen after the heap (so the LAPIC page can be mapped), after
    // GDT+IDT are live (APs load them immediately on wake), and before the
    // scheduler tries to dispatch work across CPUs.
    crate::arch::smp::init(&mut mapper, &mut frame_allocator);

    // Move device IRQs from the 8259 to the I/O APIC (needs the LAPIC from arch::smp::init).
    crate::arch::ioapic::init(&mut mapper, &mut frame_allocator);
    // ACPI power management: FADT, \_S5, ACPI mode, the power button.
    crate::sys::power::init();

    // -----| Hardware Enumeration |-----
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::LightCyan, 
        gfx::vga_buffer::VgaColour::Black
    );
    println!("\nScanning Peripheral Component Interconnect (PCI) Bus...");
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::White, 
        gfx::vga_buffer::VgaColour::Black
    );
    
    // Enumerate the bus once and populate the device registry. Every driver
    // queries the registry from here on; nothing may rescan the bus.
    hal::pci::init();
    crate::hal::init();
    // The IOMMU on (devices pass through) before any driver starts DMA.
    crate::hal::vtd::init();
    // Hot-plug slots: empty ones are powered off before drivers bind.
    crate::hal::hotplug::init();

    // Storage first: the filesystems are needed by most of the rest of boot.
    crate::fs::block::mount_ram_disk();
    crate::hal::bind(crate::hal::DeviceClass::Storage);
    // USB too before the root volume is settled: it may be on a USB stick.
    crate::hal::bind(crate::hal::DeviceClass::SerialBus);
    // Every disk is mounted read-only so far: make the VEILOS volume on the
    // disk the kernel booted from `/` (not just the first one found).
    crate::fs::block::choose_root();
    if !crate::fs::block::root_mounted() {
        no_system_volume();
    }
    // An online update waiting to be installed, tried or taken back: before the start
    // is counted, so that what a failed new build did isn't put down to this.
    crate::sys::update::at_boot();
    // Counts this start, and shows the recovery screen if the last ones
    // failed or F8 was pressed. Before anything is read from the volume.
    crate::sys::recovery::started();
    // The screen's brightness kept: before anything bright is drawn, and
    // after the count, in case the display's registers stop this start.
    crate::gfx::backlight::start();
    crate::fs::vfs::ensure_standard_dirs();
    crate::sched::scheduler::load_profiles();
    crate::sys::crash::prepare();
    // The time zone kept (local time, and what Windows programs are told).
    crate::sys::timezone::load();
    crate::arch::powermode::load();
    crate::sys::idle::load();
    // The volume, mute and output kept (audio.rs).
    crate::drivers::audio::load_settings();
    // The network's settings kept: DHCP or an address given, DNS.
    crate::net::netconfig::load();
    // The mesh's: this PC's role, and which apps may share work.
    crate::net::mesh_config::load();
    // The sign-in screen's keyboard layouts (each user's come at sign-in).
    crate::sys::keyboard_layout::load();
    crate::sys::mce::report_previous();
    crate::sys::sleep::report_previous();
    if crate::fs::block::root_on_ram_disk() {
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "VEILOS",
            "Running from memory (RAM disk): nothing you change is kept after a restart",
        );
    }

    // Phase 13: the network stack (VirtIO-net + smoltcp) starts when its NIC binds.
    crate::hal::bind(crate::hal::DeviceClass::Network);

    crate::sys::recovery::step("system services");
    // Phase 15: initialise the hypervisor (VT-x VMX + EPT).
    // Only detects support; VMX root mode is entered when a VM starts.
    crate::sys::hypervisor::init();

    // Phase 13 (TLS): load certificate store + initialise TLS layer.
    crate::net::tls::init();

    // Phase 16: distributed VEILOS (node mesh, DFS, remote exec, cloud gaming).
    crate::net::distributed::init();

    // Also check for legacy IDE hardware
    // drivers::storage::ide::init(&hardware_tree);

    // Let's reset the colour back to standard for general text
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::Yellow,
        gfx::vga_buffer::VgaColour::Black
    );
    println!("\nInterrupts enabled, Memory mapped, PCI Scanned. Ready. Type away!\n");
    gfx::vga_buffer::VGA_WRITER.lock().set_colour(
        gfx::vga_buffer::VgaColour::LightGray,
        gfx::vga_buffer::VgaColour::Black
    );

    // -----| multitasking setup |-----

    crate::hal::bind(crate::hal::DeviceClass::Display);
    crate::hal::bind(crate::hal::DeviceClass::Multimedia);
    // Every class is bound: devices nobody drives can sleep.
    crate::hal::power_down_idle();
    if crate::gfx::graphics::FRAMEBUFFER.lock().is_none() {
        println!("[GRAPHICS] No supported display adapter. Falling back to VGA Text Mode.");
    }

    crate::sys::recovery::step("subsystems");
    serial_println!("[BOOT] >> nt::objects::init ...");
    crate::nt::objects::init();
    serial_println!("[BOOT] >> nt::thread::init ...");
    crate::nt::thread::init();
    serial_println!("[BOOT] >> security::sandbox::init ...");
    crate::security::sandbox::init();
    serial_println!("[BOOT] >> gfx::gpu_driver::init ...");
    crate::gfx::gpu_driver::init();
    serial_println!("[BOOT] >> gfx::gfx_api::init ...");
    crate::gfx::gfx_api::init();
    serial_println!("[BOOT] >> gui::compositor::init ...");
    crate::gui::compositor::init();
    serial_println!("[BOOT] >> userland::toolchain::init ...");
    crate::userland::toolchain::init();
    serial_println!("[BOOT] >> sys::debugger::init ...");
    crate::sys::debugger::init();
    serial_println!("[BOOT] >> security::users::init ...");
    crate::security::users::init();
    crate::net::online::init();
    // Installed sign-in methods, before the login screen needs them.
    crate::security::signin::load_installed();
    crate::sys::recovery::step("the desktop's parts");
    crate::security::access::init();
    // What programs asked to have deleted or moved at the next start.
    crate::nt::restart::at_start();
    // The browser VEILOS got, and what was left half done of getting one.
    crate::sys::browser::at_start();
    serial_println!("[BOOT] >> gui::gui_toolkit::init ...");
    crate::gui::gui_toolkit::init();
    serial_println!("[BOOT] >> gui::desktop::init ...");
    crate::gui::desktop::init();
    serial_println!("[BOOT] >> userland::apps::init ...");
    crate::userland::apps::init();
    serial_println!("[BOOT] >> sys::stability::init ...");
    crate::sys::stability::init();
    serial_println!("[BOOT] >> userland::distribution::init ...");
    crate::userland::distribution::init();
    serial_println!("[BOOT] >> userland::vnr::init ...");
    crate::userland::vnr::init();
    serial_println!("[BOOT] >> userland::game_sdk::init ...");
    crate::userland::game_sdk::init();
    serial_println!("[BOOT] >> sys::compression::init ...");
    crate::sys::compression::init();
    serial_println!("[BOOT] << All subsystems initialised.");

    // Register Windows in WM
    crate::arch::interrupts::init_pit();
    crate::arch::interrupts::check_tick_source();
    crate::arch::rest::init();
    crate::gui::ui::init_back_buffer();

    // Initialize Input Subsystems
    task::keyboard::initialize();
    // NOTE: mouse hardware init (PS/2 reset, handshake, IRQ unmask) now runs
    // fully inside the async mouse_tick() task via hw_init().await, so a slow
    // or absent PS/2 controller can never block kernel_main from reaching
    // executor.run(). No synchronous mouse::initialize() call needed here.
    
    // Phase 18: the desktop starts at the login screen.
    // paint_desktop() will render the correct phase on the first vsync tick.
    
    crate::mm::address_space::log_kernel_layout();

    // A laptop's battery, lid and embedded controller, and its brightness keys.
    // It runs the firmware's own code: not in safe mode.
    crate::sys::recovery::step("the firmware's ACPI code");
    if !crate::sys::recovery::safe_mode() {
        crate::sys::acpi::start();
    }

    // The Wi-Fi networks kept: on one, if it's around.
    crate::drivers::net::wifi::start();

    use crate::arch::spent::{counted, Part};
    let mut executor = task::executor::Executor::new();
    
    // Spawn core kernel tasks
    executor.spawn(task::Task::new(task::mouse::mouse_tick()));
    executor.spawn(task::Task::new(counted(Part::Desktop, gui_refresh_task())));
    #[cfg(feature = "autorun")]
    executor.spawn(task::Task::new(crate::sys::autorun::task()));
    executor.spawn(task::Task::new(crate::sched::scheduler::reaper_task()));
    executor.spawn(task::Task::new(counted(Part::Usb, crate::drivers::usb::hotplug_task())));
    executor.spawn(task::Task::new(counted(Part::Heat, crate::sys::cooling::watch_task())));
    executor.spawn(task::Task::new(crate::hal::vtd::watch_task()));
    
    // (All non-blocking system apps are initialized in userland::apps::init())
    
    println!("Starting Coöperative App Scheduler...");
    #[cfg(feature = "fs-crash-test")]
    crate::fs::crash_test::start();
    executor.run();
}

// -----| async apps |-----

/// Atomic flag: set to 1 when the 0xE0 extended prefix has been seen,
/// so the next scancode 0x5B is recognised as Left Super.
static EXTENDED_PREFIX: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Where we are in the Pause key's E1 sequence: 0 outside it, else how many
/// of its six bytes have arrived.
static PAUSE_SEQ: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

// -----| Keyboard modifier state |-----
// Tracked at the raw scancode level so they are available globally
// for clipboard shortcuts (Ctrl+C/V/X), text selection (Shift+Click), etc.

pub static SHIFT_HELD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
pub static CTRL_HELD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
pub static ALT_HELD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Either Windows key (E0 5B / E0 5C) is down. Shortcuts are Win+key; the
/// Windows key alone opens the Start menu, and reaches programs too, as on
/// Windows.
pub static WIN_HELD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// The Windows key is down and no other key has been pressed with it: let
/// go, it opens the Start menu.
static WIN_ALONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The key that finished a Win+key shortcut (its make code, 0xE0xx when
/// extended): its repeats and release are swallowed too, so programs don't
/// see a release with no press.
static SHORTCUT_KEY: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
/// Ctrl+Shift+C (1) or V (2) went to the clipboard, not a console program:
/// its release is kept from the program too.
static CLIP_KEY: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// The magnifier's keys (gui::magnifier), on the sign-in and lock screens
/// too: Win+Plus on and nearer, Win+Minus further, Win+Esc off; by the
/// layout's virtual key, as on Windows. False if `code` isn't one.
fn magnifier_key(code: u16) -> bool {
    if code == 0x01 {
        return crate::gui::magnifier::off();
    }
    match crate::sys::keyboard_layout::vk_of_scan(code) {
        Some(0xBB | 0x6B) => crate::gui::magnifier::zoom_in(),
        Some(0xBD | 0x6D) => crate::gui::magnifier::zoom_out(),
        _ => return false,
    }
    true
}

/// Does the key `code` (a make code, 0xE0xx when extended) type a character?
/// Not Space, Enter and Tab, which work what has the keyboard, and the
/// numeric keypad's digits only with Num Lock on.
fn types_character(code: u16) -> bool {
    match code {
        // The number row, the letters and signs, and the key ISO, Brazilian
        // and Japanese keyboards have more of.
        0x02..=0x0D | 0x10..=0x1B | 0x1E..=0x29 | 0x2B..=0x35 | 0x56 | 0x73 | 0x7D => true,
        // The keypad's * - + and /.
        0x37 | 0x4A | 0x4E | 0xE035 => true,
        0x47..=0x53 => {
            use crate::drivers::usb::hid;
            hid::LOCK_LIGHTS.load(core::sync::atomic::Ordering::Relaxed) & hid::NUM_LOCK != 0
        }
        _ => false,
    }
}

/// Run the Win+key shortcut for `code` (a make code, 0xE0xx when extended).
/// False if it isn't one, and the key goes on as usual.
fn win_shortcut(code: u16) -> bool {
    use pc_keyboard::KeyCode;
    // The letter shortcuts go by the key that types the letter in the
    // layout in use (Win+L on AZERTY or Dvorak is the key marked L), as on
    // Windows.
    let letter = if code < 0x80 { crate::sys::keyboard_layout::letter_of_scan(code as u8) } else { None };
    match (code, letter) {
        // Win+L: lock the desktop.
        (_, Some('l')) => crate::gui::desktop::lock_desktop(),
        // Win+D: show the desktop, or bring the windows back.
        (_, Some('d')) => crate::gui::desktop::show_desktop(),
        // Win+E: a File Manager.
        (_, Some('e')) => crate::vsh::shell::open_app("files"),
        // Win+N: the notification centre.
        (_, Some('n')) => crate::gui::notif_center::toggle(),
        // Win+S: Search.
        (_, Some('s')) => crate::gui::search::toggle(),
        // Win+arrows: move the focused window between tiles.
        (0xE048, _) => crate::gui::desktop::tile_focused(KeyCode::ArrowUp),
        (0xE050, _) => crate::gui::desktop::tile_focused(KeyCode::ArrowDown),
        (0xE04B, _) => crate::gui::desktop::tile_focused(KeyCode::ArrowLeft),
        (0xE04D, _) => crate::gui::desktop::tile_focused(KeyCode::ArrowRight),
        _ => return false,
    }
    true
}

/// True when pointer motion ALONE must trigger a full-scene repaint.
///
/// Plain hover motion (no buttons, no menu/dialog, no drag in progress) only needs the
/// hardware cursor moved -- see the cheap cursor path in `gui_refresh_task`. Everything that
/// genuinely redraws on motion is listed here; when in doubt (a lock is contended) this
/// answers `true`, i.e. falls back to the old always-repaint behaviour.
fn motion_needs_repaint() -> bool {
    use crate::gui::desktop::{CONTEXT_MENU, DESKTOP_WM, PENDING_ROLE_DIALOG};
    // A window being moved or resized: where it was and where it is now are
    // drawn (gui::damage's watch).
    if DESKTOP_WM.try_lock().is_some_and(|wm| wm.dragging_id.is_some() || wm.resizing_id.is_some()) { return false; }
    // Any other button held: file drag-and-drop and in-app drags (text
    // selection, scrollbars) all redraw on every move.
    {
        let s = crate::task::mouse::MOUSE_STATE.lock();
        if s.left_button || s.right_button { return true; }
    }
    // The context menu highlights the hovered row.
    if CONTEXT_MENU.try_lock().map(|m| m.visible).unwrap_or(true) { return true; }
    // The notification centre's toasts held under the pointer, and its own
    // panel.
    if crate::gui::notif_center::is_open() || crate::gui::flyout::is_open() || crate::gui::search::is_open() { return true; }
    // The role-confirmation dialog repaints (countdown / hit areas).
    PENDING_ROLE_DIALOG.try_lock().map(|d| d.visible).unwrap_or(true)
}

async fn gui_refresh_task() {
    // ---- Boot diagnostics — visible immediately on the serial console ----
    // These fire before the first frame is rendered, making it trivial to
    // distinguish "task never started" from "task started but can't render".
    serial_println!("[GUI] gui_refresh_task started.");
    serial_println!("[GUI] TICKS      = {}",
        crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed));
    serial_println!("[GUI] FRAMEBUFFER present = {}",
        crate::gfx::graphics::FRAMEBUFFER.lock().is_some());
    serial_println!("[GUI] BACK_BUFFER present = {}",
        crate::gui::ui::BACK_BUFFER.lock().is_some());
    // ---- end diagnostics ----

    // What windows, buttons and boxes look like, the sign-in screen's too.
    crate::gui::look::load();

    let mut last_mb = false;
    let mut last_mx = 512;
    let mut last_my = 384;
    let mut last_half: u64 = 0;
    let mut last_phase = crate::gui::desktop::DesktopPhase::Login;
    let mut last_sec = 0;
    let mut last_mesh_debug_sec: u64 = 0;
    let mut last_mesh_peers: Option<usize> = None;

    // Frame-time diagnostics, printed to serial every 5 s of kernel time.
    let mut diag_sec: u64 = 0;
    let mut diag_tsc0: u64 = unsafe { core::arch::x86_64::_rdtsc() };
    let mut diag_ticks0: u64 = 0;
    let mut diag_iters: u64 = 0;
    // Frames that drew all of the screen, and only parts of it; the pixels
    // of both.
    let mut diag_full: u64 = 0;
    let mut diag_part: u64 = 0;
    let mut diag_pixels: u64 = 0;
    let mut diag_cursor: u64 = 0;
    let mut diag_cycles: u64 = 0;
    // Per-stage split of frames: (paint, flush) cycles.
    let mut diag_stage: [u64; 2] = [0; 2];
    // The longest time between two passes of the loop (ms): a stall the
    // averages above would hide, such as the desktop waiting out another
    // thread's time slice on this CPU.
    // Cycles spent in the passes themselves, drawing included.
    let mut diag_passes: u64 = 0;
    let mut diag_last_ms: u64 = 0;
    let mut diag_max_gap: u64 = 0;

    loop {
        let pass_t0 = unsafe { core::arch::x86_64::_rdtsc() };
        let ms = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        // The power button: shut down, saving what power-off saves.
        if crate::sys::power::take_button_press() {
            crate::serial_println!("[POWER] power button pressed");
            crate::gui::session_end::request(crate::gui::session_end::Action::Shutdown);
        }
        // A power mode chosen in the battery's flyout.
        crate::gui::flyout::work();
        if let Some(pct) = crate::sys::acpi::take_low_battery() {
            crate::gui::desktop::notify(
                crate::gui::desktop::NotifCategory::Warning,
                "Battery low",
                &alloc::format!("{}% left. Plug in the charger, or save your work.", pct),
            );
        }
        diag_iters += 1;
        if diag_last_ms != 0 {
            diag_max_gap = diag_max_gap.max(ms.saturating_sub(diag_last_ms));
        }
        diag_last_ms = ms;
        let mut ui_dirty = false;
        // A display change from Settings (or one not kept, undone): made
        // here, before anything draws (gfx::graphics::apply_pending).
        if crate::gfx::graphics::apply_pending(ms) {
            ui_dirty = true;
        }
        // A sign-out, shutdown or restart asking programs first.
        if crate::gui::session_end::tick() {
            ui_dirty = true;
        }
        // A key went to the desktop (damage::key works out what that changes).
        let mut key_typed = false;
        // Another half second began. Nothing is drawn just for that: what
        // blinks or counts says so itself (gui::damage).
        let half = ms / 500 != last_half;
        last_half = ms / 500;
        let sec = ms / 1_000;
        if sec != last_sec {
            last_sec = sec;
            // The built-in panel's clock (the VSH shell has its own).
            if !crate::vsh::shell::is_active() {
                crate::gui::damage::rect(crate::gfx::render2d::IRect::new(
                    0, 0, crate::gui::ui::screen_w() as i32, crate::gui::desktop::PANEL_HEIGHT as i32));
            }
        }

        // Drain profiler ISR ticks from safe task context (no locks in ISR).
        crate::sys::debugger::pump_profiler_ticks();


        // Drain all pending scancodes and route them through the desktop
        // keyboard dispatcher.  Handles login screen, lock screen, desktop
        // app forwarding, and the Super+L global lock shortcut.
        {
            // Initialise the decoder on first frame.
            {
                let mut kb_guard = KB.lock();
                if kb_guard.is_none() {
                    *kb_guard = Some(Keyboard::new(
                        ScancodeSet1::new(),
                        crate::sys::keyboard_layout::Active,
                        HandleControl::Ignore,
                    ));
                }
            }
            // A key held on a USB keyboard, pressed again when it's due.
            crate::drivers::usb::hid::repeat();
            loop {
                let sc = match crate::task::keyboard::pop_scancode() {
                    Some(s) => s,
                    None    => break,
                };
                // Every key event (PS/2 and USB, presses, releases and
                // modifiers alone) is activity for the idle lock.
                crate::security::users::note_input();
                // With the screen off it only brings that back.
                if crate::sys::idle::swallows() {
                    EXTENDED_PREFIX.store(false, core::sync::atomic::Ordering::Relaxed);
                    continue;
                }
                // Detect extended prefix (0xE0) for Super/arrow keys. The
                // decoder needs it too, or End, the arrows and the other
                // grey keys decode as their numeric-keypad twins.
                if sc == 0xE0 {
                    EXTENDED_PREFIX.store(true, core::sync::atomic::Ordering::Relaxed);
                    if let Some(kb) = KB.lock().as_mut() {
                        let _ = kb.add_byte(sc);
                    }
                    continue;
                }
                // Pause is the one key with an E1 sequence, E1 1D 45 E1 9D C5,
                // sent all at once on press (nothing on release). pc-keyboard
                // reads it as Right Ctrl and Num Lock, so it never reached a
                // program: take the six bytes here as Pause down (at 45) and up
                // (at C5), and keep them from the decoder and the Ctrl state.
                let mut pause_event = None;
                {
                    use core::sync::atomic::Ordering::Relaxed;
                    let at = PAUSE_SEQ.load(Relaxed);
                    if at == 0 && sc == 0xE1 {
                        PAUSE_SEQ.store(1, Relaxed);
                        continue;
                    }
                    if at != 0 {
                        PAUSE_SEQ.store(if at >= 5 { 0 } else { at + 1 }, Relaxed);
                        let state = match (at, sc) {
                            (2, 0x45) => pc_keyboard::KeyState::Down,
                            (5, 0xC5) => pc_keyboard::KeyState::Up,
                            _ => continue,
                        };
                        pause_event = Some(pc_keyboard::KeyEvent::new(pc_keyboard::KeyCode::PauseBreak, state));
                    }
                }
                let extended = EXTENDED_PREFIX.swap(false, core::sync::atomic::Ordering::Relaxed);

                // -----| Track modifier key state from raw scancodes |-----
                if pause_event.is_none() { match sc {
                    // E0 2A / E0 AA are not Shift: a keyboard sends them
                    // around the extended keys (arrows, Home, ...) as "fake
                    // shifts", E0 AA before one while Shift is held. Taking
                    // them as Shift up lost Shift for Shift+arrow selection.
                    0x2A | 0x36 if !extended => { SHIFT_HELD.store(true, core::sync::atomic::Ordering::Relaxed); } // LShift/RShift down
                    0xAA | 0xB6 if !extended => { SHIFT_HELD.store(false, core::sync::atomic::Ordering::Relaxed); } // LShift/RShift up
                    0x1D        => { CTRL_HELD.store(true, core::sync::atomic::Ordering::Relaxed); }  // LCtrl down (also RCtrl via 0xE0 prefix)
                    0x9D        => { CTRL_HELD.store(false, core::sync::atomic::Ordering::Relaxed); } // LCtrl/RCtrl up
                    // Right Alt (E0 38) is Alt too, but not on a layout
                    // where it's AltGr: AltGr+Q types @ on German, it's no
                    // Alt shortcut.
                    0x38 if !(extended && crate::sys::keyboard_layout::info().altgr) => { ALT_HELD.store(true, core::sync::atomic::Ordering::Relaxed); }   // Alt down
                    // Caps Lock pressed: the login screen warns while it's on.
                    0x3A        => { crate::gui::login::CAPS_LOCK.fetch_xor(true, core::sync::atomic::Ordering::Relaxed); }
                    0xB8 if !(extended && crate::sys::keyboard_layout::info().altgr) => { ALT_HELD.store(false, core::sync::atomic::Ordering::Relaxed); }  // Alt up
                    _ => {}
                } }

                let on_desktop = crate::gui::desktop::DesktopPhase::from_u8(
                    crate::gui::desktop::DESKTOP_PHASE.load(core::sync::atomic::Ordering::Acquire),
                ) == crate::gui::desktop::DesktopPhase::Desktop;
                // The Windows keys (E0 5B left, E0 5C right; E0 DB / E0 DC
                // released). They go on to the decoder and programs, as on
                // Windows. Pressed and let go with no other key between,
                // the Start menu opens (or closes).
                {
                    use core::sync::atomic::Ordering::Relaxed;
                    match sc {
                        // Off while a DirectInput program has it so.
                        0x5B | 0x5C if extended && !crate::nt::raw_input::win_key_off() => {
                            // Its repeats while held don't make it alone again.
                            if !WIN_HELD.swap(true, Relaxed) {
                                WIN_ALONE.store(true, Relaxed);
                            }
                        }
                        0xDB | 0xDC if extended => {
                            WIN_HELD.store(false, Relaxed);
                            if WIN_ALONE.swap(false, Relaxed) && on_desktop && pause_event.is_none() {
                                crate::vsh::shell::start_key();
                                ui_dirty = true;
                            }
                        }
                        // Any other key pressed with it: a Win+key, not the menu.
                        s if s < 0x80 => WIN_ALONE.store(false, Relaxed),
                        _ => {}
                    }
                }
                // Win+key shortcuts: the key's press, repeats and release are
                // the shell's, not the focused program's. The byte still goes
                // through the decoder (not process_keyevent), which after an
                // E0 is waiting for it and would misread the next key.
                if pause_event.is_none() {
                    use core::sync::atomic::Ordering::Relaxed;
                    let code = if extended { 0xE000 | sc as u16 } else { sc as u16 };
                    let held = SHORTCUT_KEY.load(Relaxed);
                    let (alt, ctrl, shift) = (ALT_HELD.load(Relaxed), CTRL_HELD.load(Relaxed), SHIFT_HELD.load(Relaxed));
                    let swallow = if crate::gui::switcher::is_open() {
                        // Alt+Tab's switcher has every key until Alt is let
                        // go, which switches; that release goes on to the
                        // program, to keep its Alt state right.
                        if sc == 0xB8 {
                            crate::gui::switcher::commit();
                            false
                        } else {
                            if held != 0 && code == (held | 0x80) {
                                SHORTCUT_KEY.store(0, Relaxed);
                            }
                            if sc < 0x80 && sc != 0x38 {
                                crate::gui::switcher::on_key(code, shift);
                            }
                            true
                        }
                    } else if held != 0 && code == (held | 0x80) {
                        SHORTCUT_KEY.store(0, Relaxed);
                        true
                    } else if held != 0 && code == held {
                        // The key repeating while held: the shortcut ran once.
                        true
                    } else if sc == 0x39 && WIN_HELD.load(Relaxed) {
                        // Win+Space: the next keyboard layout (on the
                        // sign-in and lock screens too).
                        if crate::sys::keyboard_layout::next().is_some() {
                            crate::gui::login::mark_dirty();
                        }
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if sc < 0x80 && WIN_HELD.load(Relaxed) && magnifier_key(code) {
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if sc >= 0x80 || !on_desktop {
                        false
                    } else if code == 0xE037 || code == 0x54 {
                        // Print Screen (E0 37; with Alt the keyboard sends
                        // SysRq, 54): a screenshot of the screen, or with
                        // Alt of the active window (gui::screenshot).
                        crate::gui::screenshot::take(code == 0x54);
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if WIN_HELD.load(Relaxed) && win_shortcut(code) {
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if alt && !ctrl && code == 0x0F && crate::gui::switcher::tab(shift) {
                        // Alt+Tab, Alt+Shift+Tab: the window switcher.
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if alt && !ctrl && code == 0x3E && crate::gui::desktop::close_focused() {
                        // Alt+F4: close the active window (a Windows
                        // program's own DefWindowProc does it for its own).
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && code == 0x01 && crate::gui::search::is_open() {
                        // Esc: Search closes.
                        crate::gui::search::close();
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && crate::gui::flyout::key(code) {
                        // A tray flyout: Esc closes it, the arrows move the
                        // volume.
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && code == 0x01 && crate::gui::notif_center::is_open() {
                        // Esc: the notification centre closes.
                        crate::gui::notif_center::close();
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && !crate::gui::desktop::dialog_has_keys()
                        && !crate::gui::search::is_open() && crate::vsh::shell::nav_key(code, shift)
                    {
                        // The shell has the keyboard (Start, Settings, the
                        // taskbar): Tab, the arrows, Home/End, Enter, Space.
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && !crate::gui::desktop::dialog_has_keys()
                        && !crate::gui::search::is_open() && crate::native::ui::nav_key(code, shift)
                    {
                        // A native app's window: Tab between its elements;
                        // the arrows, Home/End, Enter and Space while one has
                        // the focus (native/ui.rs).
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && code == 0x01 && !crate::gui::desktop::dialog_has_keys()
                        && crate::vsh::shell::escape()
                    {
                        // Esc: the Start menu closes (its on_dismiss).
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if ctrl && shift && !alt && code == 0x01 {
                        // Ctrl+Shift+Esc: the Task Manager, as on Windows.
                        crate::userland::task_manager::open();
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if ctrl && !alt && code == 0x01 {
                        // Ctrl+Esc: the Start menu, as the Windows key.
                        crate::vsh::shell::start_key();
                        SHORTCUT_KEY.store(code, Relaxed);
                        true
                    } else if !ctrl && !alt && !WIN_HELD.load(Relaxed) && types_character(code)
                        && !crate::gui::desktop::dialog_has_keys() && !crate::gui::search::is_open()
                        && crate::vsh::shell::type_to_search()
                    {
                        // Typing with Start open: Search opens, and the key
                        // goes on to be decoded and typed into it (whatever
                        // the layout makes of it, dead keys too).
                        crate::gui::search::open();
                        ui_dirty = true;
                        false
                    } else {
                        false
                    };
                    if swallow {
                        ui_dirty = true;
                        crate::security::users::SESSION.lock().touch();
                        if let Some(kb) = KB.lock().as_mut() {
                            let _ = kb.add_byte(sc);
                        }
                        continue;
                    }
                }
                // Decode and dispatch.
                let mut maybe_event = pause_event.take();
                if maybe_event.is_none() {
                    let mut kb_guard = KB.lock();
                    if let Some(kb) = kb_guard.as_mut() {
                        maybe_event = kb.add_byte(sc).ok().flatten();
                    }
                }

                if let Some(ev) = maybe_event {
                    // Who has secure input, for this key (the field with
                    // the keyboard may have changed since the last).
                    crate::security::secure_input::refresh();
                    // The lock keys' lights on USB keyboards follow the
                    // decoder's toggles.
                    if ev.state == pc_keyboard::KeyState::Down {
                        use crate::drivers::usb::hid;
                        match ev.code {
                            pc_keyboard::KeyCode::CapsLock => hid::toggle_lock(hid::CAPS_LOCK),
                            pc_keyboard::KeyCode::NumpadLock => hid::toggle_lock(hid::NUM_LOCK),
                            pc_keyboard::KeyCode::ScrollLock => hid::toggle_lock(hid::SCROLL_LOCK),
                            _ => {}
                        }
                    }
                    // An app window that asked hears of the key itself.
                    crate::native::ui::key_change(ev.code, ev.state);
                    // A Windows program's window gets the key itself too.
                    let program_key = crate::nt::user::key_event(ev.code, ev.state);
                    let key_name = match ev.code {
                        pc_keyboard::KeyCode::Escape => "ESC",
                        pc_keyboard::KeyCode::Return => "ENTER",
                        pc_keyboard::KeyCode::Spacebar => "SPACE",
                        _ => "OTHER",
                    };
                    let action_name = match ev.state {
                        pc_keyboard::KeyState::Down => "HOLD",
                        pc_keyboard::KeyState::Up => "RELEASE",
                        pc_keyboard::KeyState::SingleShot => "PRESS",
                    };

                    let mut filters = alloc::collections::BTreeMap::new();
                    filters.insert(alloc::string::String::from("key"), alloc::string::String::from(key_name));
                    filters.insert(alloc::string::String::from("action"), alloc::string::String::from(action_name));
                    
                    // Scripts get key events on the desktop only: on the login
                    // and lock screens they could count and time the keys of
                    // a password being typed.
                    let on_desktop = crate::gui::desktop::DesktopPhase::from_u8(
                        crate::gui::desktop::DESKTOP_PHASE.load(core::sync::atomic::Ordering::Acquire),
                    ) == crate::gui::desktop::DesktopPhase::Desktop;
                    // Nor while a password is typed into a secure field
                    // (security/secure_input.rs).
                    if on_desktop && !crate::security::secure_input::on() {
                        let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
                        let _ = eng.trigger_event("key_event", Some(&filters));
                    }

                    let maybe_key = {
                        let mut kb_guard = KB.lock();
                        kb_guard.as_mut().unwrap().process_keyevent(ev.clone())
                    };
                    // Dead keys (^ then e is ê): a dead key types nothing
                    // yet; the key after it types the letter they make, or
                    // the dead key's own character first (`before`). Not
                    // with Ctrl, whose keys are shortcuts.
                    let mut before = None;
                    let maybe_key = match maybe_key {
                        Some(DecodedKey::Unicode(ch)) if !CTRL_HELD.load(core::sync::atomic::Ordering::Relaxed) => {
                            let (b, c) = crate::sys::keyboard_layout::typed(ev.code, ch);
                            before = b;
                            c.map(DecodedKey::Unicode)
                        }
                        other => other,
                    };

                    // A built-in app's own Ctrl shortcuts (a terminal's tabs
                    // and text size), before a program running in it.
                    if !program_key && on_desktop && ev.state == pc_keyboard::KeyState::Down
                        && CTRL_HELD.load(core::sync::atomic::Ordering::Relaxed)
                        && !crate::gui::desktop::dialog_has_keys() && !crate::gui::search::is_open()
                        && crate::native::builtin::shortcut(ev.code, SHIFT_HELD.load(core::sync::atomic::Ordering::Relaxed))
                    {
                        crate::security::users::SESSION.lock().touch();
                        ui_dirty = true;
                        continue;
                    }

                    // Ctrl+Shift+C / Ctrl+Shift+V copy and paste in a
                    // terminal running a console program, which otherwise
                    // has every key (its Ctrl+C is a break, as on Windows).
                    // The key's release is kept from the program too.
                    if !program_key && on_desktop {
                        use core::sync::atomic::Ordering::Relaxed;
                        // The keys that type C and V in the layout in use.
                        let code = match crate::sys::keyboard_layout::letter(ev.code) {
                            Some('c') => 1,
                            Some('v') => 2,
                            _ => 0,
                        };
                        if code != 0 {
                            if ev.state == pc_keyboard::KeyState::Up {
                                if CLIP_KEY.load(Relaxed) == code {
                                    CLIP_KEY.store(0, Relaxed);
                                    continue;
                                }
                            } else if CTRL_HELD.load(Relaxed) && SHIFT_HELD.load(Relaxed)
                                && crate::userland::apps::console_has_keyboard()
                            {
                                CLIP_KEY.store(code, Relaxed);
                                crate::security::users::SESSION.lock().touch();
                                if code == 1 {
                                    crate::gui::clipboard::clipboard_copy();
                                } else {
                                    crate::gui::clipboard::clipboard_paste();
                                }
                                key_typed = true;
                                continue;
                            }
                        }
                    }

                    // A terminal running a console program takes keys whole:
                    // key events with VK codes and modifiers, down and up.
                    // Not while a context menu or the desktop's question is open: those
                    // have the keys.
                    if !program_key && !crate::gui::desktop::dialog_has_keys() && crate::gui::desktop::DesktopPhase::from_u8(crate::gui::desktop::DESKTOP_PHASE.load(core::sync::atomic::Ordering::Acquire)) == crate::gui::desktop::DesktopPhase::Desktop {
                        let decoded = match maybe_key { Some(DecodedKey::Unicode(c)) => Some(c), _ => None };
                        // AltGr comes with left Ctrl, as on Windows (nt::user
                        // key_event has it for window programs).
                        if matches!(ev.code, pc_keyboard::KeyCode::RAltGr | pc_keyboard::KeyCode::RAlt2)
                            && crate::sys::keyboard_layout::info().altgr
                        {
                            crate::userland::apps::console_key(pc_keyboard::KeyCode::LControl, ev.state, None, None);
                        }
                        if crate::userland::apps::console_key(ev.code, ev.state, decoded, before) {
                            crate::security::users::SESSION.lock().touch();
                            key_typed = true;
                            continue;
                        }
                    }

                    if let Some(key) = maybe_key {
                        key_typed = true;
                        match key {
                            DecodedKey::Unicode(ch) => {
                                crate::security::users::SESSION.lock().touch();
                                // Intercept Ctrl+letter for clipboard / selection shortcuts.
                                if CTRL_HELD.load(core::sync::atomic::Ordering::Relaxed) && !program_key {
                                    let lower = ch.to_ascii_lowercase();
                                    match lower {
                                        'c' => { crate::gui::clipboard::clipboard_copy(); continue; }
                                        'v' => { crate::gui::clipboard::clipboard_paste(); continue; }
                                        'x' => { crate::gui::clipboard::clipboard_cut(); continue; }
                                        'a' => { crate::gui::clipboard::clipboard_select_all(); continue; }
                                        's' => { crate::gui::desktop::save_focused(); continue; }
                                        // The Text Editor's undo, redo, find and replace.
                                        'z' | 'y' | 'f' | 'h' => { crate::gui::desktop::editor_ctrl(lower); continue; }
                                        // Any other Ctrl+letter has no meaning to the
                                        // built-in apps: it used to type the bare letter.
                                        c if c.is_ascii_alphabetic() => continue,
                                        _ => {} // Fall through to normal dispatch
                                    }
                                }
                                if let Some(b) = before {
                                    crate::gui::desktop::dispatch_key(b);
                                }
                                crate::gui::desktop::dispatch_key(ch);
                            }
                            DecodedKey::RawKey(key) => {
                                crate::security::users::SESSION.lock().touch();
                                crate::gui::desktop::dispatch_raw_key(key);
                            }
                        }
                    }
                }
            }
        }

        // The screen off, sleep, and the lid: before anything is drawn.
        crate::sys::idle::tick();
        let dark = crate::sys::idle::screen_off();

        // Tick always-on subsystems.
        // Drive the smoltcp network stack — processes incoming Ethernet
        // frames, runs DHCP/DNS, and delivers UDP/TCP data to sockets.
        {
            let _t = crate::arch::spent::on(crate::arch::spent::Part::Network);
            crate::net::network::poll();
        }
        // Performance Mode's lazy writer (block.rs).
        crate::fs::block::tick(crate::arch::time::now_ms());
        // Memory the heap has and nobody wants, given back.
        crate::mm::allocator::tick(crate::arch::time::now_ms());
        crate::sched::scheduler::flush_if_due(crate::arch::time::now_ms());
        crate::security::mode::flush_audit(crate::arch::time::now_ms());
        crate::native::log::flush(crate::arch::time::now_ms());
        // The user's APP_PLACEMENT, copied for the loader and veil_hw_place.
        crate::native::hw::poll_policy();
        crate::native::mode::poll(crate::arch::time::now_ms());
        // The clock, set from the internet.
        crate::sys::clock_sync::tick();
        
        // Drive the distributed mesh layer — sends LAN announcements,
        // polls the discovery UDP socket, and processes incoming packets.
        let tick_ms = ms / 1000;
        {
            let _t = crate::arch::spent::on(crate::arch::spent::Part::Network);
            crate::net::distributed::tick();
        }
        crate::net::mesh_sleep::sleep_if_idle();
        crate::sys::sleeptest::service();
        // The mesh's peer count, logged when it changes (checked every
        // few seconds) rather than every 5 s whatever it is.
        if tick_ms % 5 == 0 && tick_ms != last_mesh_debug_sec {
            last_mesh_debug_sec = tick_ms;
            let peer_count = crate::net::distributed::NODE_MESH.lock().peer_count();
            if last_mesh_peers != Some(peer_count) {
                last_mesh_peers = Some(peer_count);
                crate::serial_println!("[MESH] Active peers: {}", peer_count);
            }
        }

        // Tick all live terminal pool slots (cursor blink, etc.).
        for slot in &crate::userland::apps::TERMINAL_POOL {
            if let Some(mut term) = slot.try_lock() {
                if term.window_id != 0 { term.tick(ms); }
            }
        }
        // crate::gui::compositor::COMPOSITOR.lock().tick(ms); // Disabled: competing with new Desktop WM and causing lag.

        // How far this start has got; before a script of the user's runs.
        crate::sys::recovery::tick(ms);
        // Sign-in, sign-out, lock and unlock: the user's script and the VSH
        // events (vsh::shell), with no lock held.
        crate::vsh::shell::drain_session_events();

        let phase = crate::gui::desktop::DesktopPhase::from_u8(
            crate::gui::desktop::DESKTOP_PHASE.load(core::sync::atomic::Ordering::Acquire)
        );

        // Read mouse state once — used in both Desktop and login/lock branches.
        let (mx, my, mb) = {
            let state = crate::task::mouse::MOUSE_STATE.lock();
            (state.x as usize, state.y as usize, state.left_button)
        };

        if mb != last_mb { ui_dirty = true; }
        if phase == crate::gui::desktop::DesktopPhase::Desktop && crate::userland::apps::refresh_changed(mb) {
            ui_dirty = true;
        }
        // Text lacked a character (Chinese, an emoji...): the fallback fonts
        // are read now, once, and everything is drawn again with them.
        if crate::gfx::render2d_kernel::fallbacks_if_wanted() {
            ui_dirty = true;
        }
        // Signed in, or unlocked: the desktop is drawn whole.
        if phase != last_phase {
            last_phase = phase;
            ui_dirty = true;
            crate::gui::damage::all();
        }

        // ----------------------------------------------------------------
        // LOGIN / LOCK phases — full-screen takeover.
        // Skip the WM entirely, paint directly to hardware, no cursor.
        // ----------------------------------------------------------------
        if phase != crate::gui::desktop::DesktopPhase::Desktop {
            // Presses here are this screen's (not replayed on the desktop).
            let pressed = crate::gui::desktop::take_press(true) | (mb && !last_mb);
            let wheel = core::mem::take(&mut crate::task::mouse::MOUSE_STATE.lock().wheel);
            if wheel != 0 {
                crate::gui::login::wheel(wheel);
            }
            if crate::gui::login::pointer(mx as i32, my as i32, pressed) {
                // The login and lock screens use the mouse (gui::login).
                ui_dirty = true;
            }
            // The caret's blink, a sign-in countdown, the clock.
            if crate::gui::login::needs_repaint(ms) {
                ui_dirty = true;
            }
            if dark {
                (ui_dirty, key_typed) = (false, false);
            }
            // The arrow here (gui::pointer).
            let cursor_moved = (mx != last_mx || my != last_my) | crate::gui::pointer::update(mx as i32, my as i32);
            // The magnifier's view follows the pointer (gui::magnifier):
            // when it moves, the whole display shows the new part.
            let view_moved = (mx != last_mx || my != last_my)
                && crate::gui::magnifier::follow(mx as i32, my as i32, false);
            if ui_dirty | key_typed {
                crate::gui::desktop::paint_login(ms);
            } else if cursor_moved && !view_moved {
                crate::gui::pointer::erase();
            }
            if view_moved {
                crate::gui::ui::commit_back_buffer();
            }
            if ui_dirty || key_typed || cursor_moved {
                let mut wm = crate::gui::ui::WINDOW_MANAGER.lock();
                wm.cursor_x = mx;
                wm.cursor_y = my;
                wm.draw_cursor_hw();
            }
            last_mb = mb;
            last_mx = mx;
            last_my = my;
            crate::gui::pace::next_pass((ui_dirty || key_typed) && !half, false).await;
            continue;
        }

        // ----------------------------------------------------------------
        // DESKTOP phase — WM input handling + single composite per frame.
        // ----------------------------------------------------------------

        // One-shot: load /config.vsh the first time we reach the Desktop phase.
        // This is deferred from userland::apps::init() because the VFS has no mounts
        // until after AHCI init completes — which happens well after init().
        {
            static CONFIG_LOADED: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !CONFIG_LOADED.swap(true, core::sync::atomic::Ordering::AcqRel) {
                crate::userland::apps::load_config_vsh();
            }
        }

        // Poll centrally — this handles window buttons, drags, and content clicks.
        // It works both here and in the timer ISR while a process is running.
        crate::gui::desktop::poll_input();
        crate::nt::registry::tick(ms);

        // Drain any desktop icon / app launcher clicks that the timer ISR
        // deferred (they involve heavy heap allocations — PNG decode, PE loading —
        // and must not run inside the ISR where the allocator may already be locked).
        crate::gui::desktop::drain_deferred_clicks();

        // VSH shell: handlers, window events, live values, layout, OS actions.
        let scripts = crate::arch::spent::on(crate::arch::spent::Part::Scripts);
        if crate::vsh::shell::pump(ms) {
            ui_dirty = true;
        }
        // The windows Windows programs open and save files with.
        if crate::userland::file_picker::tick() {
            ui_dirty = true;
        }
        // Native apps' windows: their handlers, live values and layout.
        crate::native::ui::pump(ms);
        drop(scripts);
        // Who has secure input (sec.input), as the frame leaves things: a
        // click may have moved the focus.
        crate::security::secure_input::refresh();
        // Where the apps' windows are, for the next to open there.
        crate::gui::window_places::tick(ms);
        // Once a second: windows not responding, the Task Manager's figures.
        if crate::userland::task_manager::tick(ms) {
            ui_dirty = true;
        }
        // Install VEILOS: what was asked for there, and its progress.
        crate::userland::installer::tick(ms);
        // Music: the time and what's playing.
        crate::userland::music_player::tick();
        // A PDF's pages drawn, found or copied by its thread.
        crate::userland::pdf_viewer::tick();
        crate::userland::apps::release_closed_tick(ms);
        // Sound: headphones plugged in or out, the test tone, the settings
        // kept.
        {
            let _t = crate::arch::spent::on(crate::arch::spent::Part::Sound);
            crate::drivers::audio::poll(ms);
        }
        // The brightness kept.
        crate::gfx::backlight::poll(ms);

        // Repaint if anything changed. Plain pointer motion only moves the hardware cursor:
        // it must NOT force a full clear + paint_desktop + flush, otherwise the cursor can only
        // update as fast as a whole frame renders. (This used to set `ui_dirty` on any motion,
        // which also made the lightweight cursor branch below unreachable.)
        let cursor_moved = mx != last_mx || my != last_my;
        if mb != last_mb || (cursor_moved && motion_needs_repaint()) {
            ui_dirty = true;
        }

        // A thumbnail made (gui/thumbs.rs): drawn in place of its icon.
        if crate::gui::thumbs::take_updated() {
            ui_dirty = true;
        }
        // A copy's progress card, or a copy ended (gui/file_ops.rs).
        if crate::gui::file_ops::poll(ms) {
            ui_dirty = true;
        }

        if crate::gui::ui::take_full_repaint() {
            ui_dirty = true;
        }
        // A mesh pairing moved on (gui::pair_dialog).
        if crate::gui::pair_dialog::changed() {
            ui_dirty = true;
        }
        // A package's install dialog (gui::install_dialog).
        if crate::gui::install_dialog::changed() {
            ui_dirty = true;
        }
        // "Get a browser" (gui::browser_dialog), and its daily look for a
        // newer version.
        crate::sys::browser::tick(ms);
        if crate::gui::browser_dialog::changed() {
            ui_dirty = true;
        }
        // A program that wants to go online (net::online).
        crate::net::online::tick(ms);
        if crate::gui::online_dialog::changed() {
            ui_dirty = true;
        }
        // The follow-or-stay popup after a mode switch (gui::mode_dialog).
        if crate::gui::mode_dialog::changed() {
            ui_dirty = true;
        }
        // Terminals' output and animated pictures.
        crate::userland::apps::tick_animations(ms, half);
        if key_typed {
            crate::gui::damage::key();
        }
        // The idle lock, the wallpaper, and what the desktop itself draws,
        // compared with the last pass.
        if !crate::gui::desktop::tick(ms, half) {
            continue;
        }
        if ui_dirty {
            crate::gui::damage::all();
        }
        // What to draw: everything, or the parts that changed.
        let screen = crate::gui::damage::screen();
        let parts = match crate::gui::damage::take() {
            _ if dark => alloc::vec::Vec::new(),
            crate::gui::damage::Frame::Nothing => alloc::vec::Vec::new(),
            crate::gui::damage::Frame::All => alloc::vec![screen],
            crate::gui::damage::Frame::Parts(p) => p,
        };
        let drawn = !parts.is_empty();
        let whole = parts.first() == Some(&screen);

        // The pointer's shape for what is under it (gui::pointer): worked
        // out again when it moves or something was drawn under it; a new
        // shape is drawn as a move would be.
        let cursor_moved = if crate::gui::pointer::take_chosen() || cursor_moved || drawn {
            crate::gui::pointer::update(mx as i32, my as i32) | cursor_moved
        } else {
            cursor_moved
        };
        // The magnifier's view follows the pointer (gui::magnifier): when it
        // moves, the whole display shows the new part.
        let view_moved = cursor_moved && crate::gui::magnifier::follow(mx as i32, my as i32, false);

        let frame_t0 = unsafe { core::arch::x86_64::_rdtsc() };

        // Whether the pointer has to be put back on the screen.
        let mut pointer_gone = cursor_moved;
        if drawn {
            let _t = crate::arch::spent::on(crate::arch::spent::Part::Drawing);
            // A moved pointer's old place, unless all of it is drawn anyway.
            if cursor_moved && !view_moved && !whole {
                crate::gui::pointer::erase();
            }
            // Acquire the back-buffer lock ONCE for the entire frame.
            // While _painter is live, every call to draw_rect_atomic,
            // draw_string_atomic, and commit_dirty_rect — including those
            // made deep inside paint_all — bypasses the per-call Mutex
            // and writes directly through the guard's raw pointer.
            // This collapses ~30 lock/unlock round-trips per frame down to 1.
            let _painter = crate::gui::ui::BackBufferGuard::acquire();

            let rdtsc = || unsafe { core::arch::x86_64::_rdtsc() };
            for part in &parts {
                let t_a = rdtsc();
                // (a) The desktop from its background up, only inside the part.
                crate::gui::ui::limit_set(*part);
                crate::gui::desktop::paint_all(ms);
                crate::gui::ui::limit_reset();
                let t_b = rdtsc();

                // (b) That part to hardware (also uses the fast path).
                crate::gui::ui::commit_dirty_rect(part.x as usize, part.y as usize, part.w as usize, part.h as usize);
                let t_c = rdtsc();
                diag_stage[0] += t_b - t_a;
                diag_stage[1] += t_c - t_b;

                let (cx, cy, cw, ch) = crate::gui::pointer::drawn_area();
                pointer_gone |= !part.intersect(&crate::gfx::render2d::IRect::new(cx as i32, cy as i32, cw as i32, ch as i32)).is_empty();
            }
            // The magnifier moved: the whole display shows another part.
            if view_moved && !whole {
                crate::gui::ui::commit_back_buffer();
            }
            // The guard is dropped here, which restores normal per-call locking.
        } else if view_moved {
            crate::gui::ui::commit_back_buffer();
        } else if cursor_moved {
            // Lightweight cursor movement: restore the pixels under the old cursor from the
            // back buffer, then stamp the new cursor on the hardware framebuffer.
            crate::gui::pointer::erase();
        }
        // The cursor is drawn directly on hardware — never in the back buffer.
        if pointer_gone {
            let mut wm = crate::gui::ui::WINDOW_MANAGER.lock();
            wm.cursor_x = mx;
            wm.cursor_y = my;
            wm.draw_cursor_hw();
        }
        #[cfg(feature = "damage-check")]
        if half {
            crate::gui::damage::check(ms);
            crate::gui::ui::WINDOW_MANAGER.lock().draw_cursor_hw();
        }

        // Process GPU command batches queued since the last iteration.
        crate::gfx::gpu_driver::tick();

        // Cards inserted into or removed from PCIe hot-plug slots.
        crate::hal::hotplug::poll();

        // An app the user closed that kept running without windows.
        crate::nt::user::check_close_watch();

        // ---- frame-time diagnostics ----
        if drawn {
            diag_full += whole as u64;
            diag_part += !whole as u64;
            diag_pixels += parts.iter().map(|p| p.w as u64 * p.h as u64).sum::<u64>();
            diag_cycles += unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(frame_t0);
        } else if cursor_moved {
            diag_cursor += 1;
        }
        if sec >= diag_sec + 5 {
            let now_tsc = unsafe { core::arch::x86_64::_rdtsc() };
            let frames = diag_full + diag_part;
            let per = |c: u64| c / frames.max(1) / 100_000; // tenths of Mcycles
            let (dl_flushes, dl_ops, dl_cycles) = crate::gfx::lgpu::take_stats();
            let shell_cycles = crate::vsh::shell::take_paint_cycles();
            // In tenths of a whole screen.
            let screens = diag_pixels * 10 / (screen.w as u64 * screen.h as u64).max(1);
            serial_println!(
                "[GUI] perf: {} loop iters, {} full frames, {} partial ({}.{} screens drawn in all; avg {}.{} Mcycles each: paint {}.{} flush {}.{}; display list {} flushes, {} ops, {}.{} rendering; shell {}.{}), {} cursor-only, longest gap {} ms; {} of {} Mcycles in passes over {} ticks",
                diag_iters, diag_full, diag_part, screens / 10, screens % 10,
                per(diag_cycles) / 10, per(diag_cycles) % 10,
                per(diag_stage[0]) / 10, per(diag_stage[0]) % 10,
                per(diag_stage[1]) / 10, per(diag_stage[1]) % 10,
                dl_flushes / frames.max(1), dl_ops / frames.max(1),
                per(dl_cycles) / 10, per(dl_cycles) % 10,
                per(shell_cycles) / 10, per(shell_cycles) % 10,
                diag_cursor, diag_max_gap, diag_passes / 1_000_000,
                now_tsc.wrapping_sub(diag_tsc0) / 1_000_000,
                ms.wrapping_sub(diag_ticks0));
            diag_stage = [0; 2];
            diag_part = 0;
            diag_pixels = 0;
            diag_sec = sec;
            diag_tsc0 = now_tsc;
            diag_ticks0 = ms;
            diag_iters = 0;
            diag_full = 0;
            diag_cursor = 0;
            diag_cycles = 0;
            diag_max_gap = 0;
            diag_passes = 0;
        }

        last_mb = mb;
        last_mx = mx;
        last_my = my;

        diag_passes += unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(pass_t0);
        crate::gui::pace::next_pass(drawn && !half, true).await;
    }
}

// example_task removed

// -----| panic handler |-----

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // Log reliably to the serial port: what is queued first, then straight.
    serial_sync();
    serial_println!("\n!!! KERNEL PANIC !!!\n{}", info);
    // Stop the other CPUs, show the crash screen, save the report (crash.rs).
    crate::sys::crash::on_panic(info);
    crate::sys::update::after_panic();

    // Tell the user on the screen! (best-effort: if VGA_WRITER is itself the
    // thing that was locked when we panicked, this could still hang here —
    // but the serial_println! above already got the diagnostic out.)
    if let Some(mut w) = gfx::vga_buffer::VGA_WRITER.try_lock() {
        w.set_colour(
            gfx::vga_buffer::VgaColour::White, 
            gfx::vga_buffer::VgaColour::Red
        );
    }
    println!("\n[KERNEL PANIC]\n{}", info);
    println!("Press any key to restart.");

    // The crash screen says any key restarts: poll the keyboard with
    // interrupts off (power.rs), then reset without saving anything.
    crate::sys::power::wait_key_then_reset()
}
