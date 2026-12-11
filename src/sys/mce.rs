// -----| Machine checks |-----
//
// The CPU reports hardware errors (a PCIe transaction that failed, a memory
// error) as a machine check: exception 18, on every core at once for most.
// Without CR4.MCE a machine check shuts the CPU down; without a handler it
// is an unhandled exception. On the test PC, NVIDIA's mode set stopped the
// whole PC (every CPU, the watchdog too) with nothing logged: this module
// makes a machine check a crash report (the handler) and, as the banks
// survive a reset (not a power-off), reports at the next start what one
// left behind.
//
// IA32_MCG_CAP 0x179 (bits 0-7: banks; bit 8: MCG_CTL present),
// IA32_MCG_STATUS 0x17A (bit 0 RIPV, 1 EIPV, 2 MCIP), bank i: CTL 0x400+4i,
// STATUS 0x401+4i (bit 63 VAL, 61 UC, 60 EN, 59 MISCV, 58 ADDRV, 57 PCC;
// bits 0-15 MCA error code, 16-31 model specific), ADDR 0x402+4i,
// MISC 0x403+4i.

use core::fmt::Write;
use x86_64::registers::model_specific::Msr;

const MCG_CAP: u32 = 0x179;
const MCG_STATUS: u32 = 0x17A;
const MC0_STATUS: u32 = 0x401;

fn rd(msr: u32) -> u64 {
    unsafe { Msr::new(msr).read() }
}

fn banks() -> u32 {
    if !supported() {
        return 0;
    }
    (rd(MCG_CAP) & 0xFF) as u32
}

/// CPUID.1:EDX bit 7 (MCE) and bit 14 (MCA).
fn supported() -> bool {
    let r = unsafe { core::arch::x86_64::__cpuid(1) };
    r.edx & (1 << 7) != 0 && r.edx & (1 << 14) != 0
}

/// This CPU: machine checks raise exception 18 (CR4.MCE). Each CPU, once.
pub fn enable() {
    if !supported() {
        return;
    }
    use x86_64::registers::control::{Cr4, Cr4Flags};
    unsafe { Cr4::update(|f| f.insert(Cr4Flags::MACHINE_CHECK_EXCEPTION)) };
}

/// A line built without allocating (the handler may have stopped the
/// heap's holder).
pub struct Text {
    b: [u8; 1024],
    len: usize,
}

impl Text {
    pub const fn new() -> Self {
        Text { b: [0; 1024], len: 0 }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("?")
    }
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(self.b.len() - self.len);
        self.b[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// The banks holding an error, one line each, into `w`; how many.
fn write_banks(w: &mut dyn Write) -> u32 {
    let mut found = 0;
    for i in 0..banks() {
        let status = rd(MC0_STATUS + 4 * i);
        if status >> 63 == 0 {
            continue;
        }
        found += 1;
        let _ = write!(w, "bank {}: status {:#018x}", i, status);
        if status & (1 << 58) != 0 {
            let _ = write!(w, " addr {:#x}", rd(MC0_STATUS + 4 * i + 1));
        }
        if status & (1 << 59) != 0 {
            let _ = write!(w, " misc {:#x}", rd(MC0_STATUS + 4 * i + 2));
        }
        let _ = write!(
            w,
            " ({}{}code {:#06x}, model {:#06x})\n",
            if status & (1 << 61) != 0 { "uncorrected, " } else { "corrected, " },
            if status & (1 << 57) != 0 { "context corrupt, " } else { "" },
            status & 0xFFFF,
            (status >> 16) & 0xFFFF
        );
    }
    found
}

/// Exception 18 on this CPU: the banks into a panic (the crash report).
pub fn on_machine_check(rip: u64) -> ! {
    let mut t = Text::new();
    let _ = write!(t, "machine check on CPU {} at {:#x}, MCG_STATUS {:#x}\n", crate::arch::smp::cpu_index(), rip, rd(MCG_STATUS));
    write_banks(&mut t);
    panic!("{}", t.as_str());
}

/// At start, after the filesystem: errors a machine check left in the
/// banks before a reset, to the log and /var/log/mce.log; then cleared.
pub fn report_previous() {
    let mut t = Text::new();
    let n = write_banks(&mut t);
    if n == 0 {
        crate::serial_println!("[MCE] {} bank(s), none holds an error", banks());
        return;
    }
    crate::serial_println!("[MCE] the banks hold {} error(s) from before this start:\n{}", n, t.as_str());
    let vfs = &crate::fs::vfs::VFS;
    let mut text = vfs.read_file("/var/log/mce.log").unwrap_or_default();
    let now = crate::vsh::shell::wall_clock();
    text.extend_from_slice(alloc::format!("start at {:04}-{:02}-{:02} {:02}:{:02}:{:02}:\n", now.year, now.month, now.day, now.hour, now.minute, now.second).as_bytes());
    text.extend_from_slice(t.as_str().as_bytes());
    if vfs.write_file("/var/log/mce.log", &text).is_ok() {
        crate::fs::block::flush_all();
    }
    crate::gui::desktop::notify(
        crate::gui::desktop::NotifCategory::Warning,
        "VEILOS",
        "The CPU recorded a hardware error before this start: see Logs, under Hardware errors (/var/log/mce.log)",
    );
    for i in 0..banks() {
        if rd(MC0_STATUS + 4 * i) >> 63 != 0 {
            unsafe { Msr::new(MC0_STATUS + 4 * i).write(0) };
        }
    }
}
