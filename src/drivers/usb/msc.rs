// =============================================================================
// VEILOS: USB mass storage (bulk-only transport, SCSI)
// =============================================================================
//
// A USB stick or disk: each request is a 31-byte Command Block Wrapper on the
// bulk-OUT endpoint, the data on bulk-IN or bulk-OUT, and a 13-byte Command
// Status Wrapper on bulk-IN. The commands are SCSI: INQUIRY, TEST UNIT
// READY (retried while the medium spins up), READ CAPACITY, READ/WRITE
// (10, or 16 past 2 TiB). A `UsbMsc` is a `block::Transport`, so the disk
// mounts like any other and its VEILOS volume can be `/`.

use alloc::{boxed::Box, format, string::String, sync::Arc};
use spin::Mutex;

use crate::mm::memory::DmaRegion;

use super::xhci::{Controller, MscFound, CC_STALL};
use super::Endpoint;

const SECTOR: usize = 512;
/// Data moved per SCSI command (and the DMA buffer's size).
const CHUNK: usize = 64 * 1024;
const CBW_SIG: u32 = 0x4342_5355; // "USBC"
const CSW_SIG: u32 = 0x5342_5355; // "USBS"

pub struct UsbMsc {
    ctrl: Arc<Mutex<Controller>>,
    slot: u8,
    /// The slot's generation when found: the device is gone once it moves on.
    generation: u32,
    bulk_in: Endpoint,
    bulk_out: Endpoint,
    /// Where it is plugged in, and its size: after sleep, the device found
    /// there with this size is this disk again (`attach_after_wake`).
    path: String,
    /// Vendor and product, for sys::disk_info.
    model: String,
    sectors: u64,
    tag: u32,
    /// CBW at +0, CSW at +512.
    cmd_phys: u64,
    cmd: *mut u8,
    buf_phys: u64,
    buf: *mut u8,
    /// It answered that it has no SYNCHRONIZE CACHE (see `flush`).
    no_sync: bool,
    /// What `cmd` and `buf` are in.
    mem: Option<[DmaRegion; 2]>,
    /// A transfer never ended: the controller may still use the memory.
    unfinished: bool,
}

impl Drop for UsbMsc {
    fn drop(&mut self) {
        if self.unfinished {
            core::mem::forget(self.mem.take());
        }
    }
}

// DMA buffers owned by this device, used under the disk's lock.
unsafe impl Send for UsbMsc {}

static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Disks mounted: where each is plugged in, and its size.
static KNOWN: Mutex<alloc::vec::Vec<(String, u64)>> = Mutex::new(alloc::vec::Vec::new());

/// A disk found again after sleep: its new slot, for the `UsbMsc` that was
/// it to take on its next command.
struct Again {
    path: String,
    sectors: u64,
    ctrl: Arc<Mutex<Controller>>,
    slot: u8,
    generation: u32,
    bulk_in: Endpoint,
    bulk_out: Endpoint,
}
static AGAIN: Mutex<alloc::vec::Vec<Again>> = Mutex::new(alloc::vec::Vec::new());

/// Forget those that are gone again (another sleep, unplugged) before their
/// disk was used: their slot may be another device's now. Takes the
/// controllers' locks, so none may be held.
fn forget_gone(again: &mut alloc::vec::Vec<Again>) {
    again.retain(|a| a.ctrl.lock().slot_alive(a.slot, a.generation));
}

/// After sleep (xhci::resume): a disk where one of ours was, of its size,
/// is that disk again; anything else is a new one.
pub fn attach_after_wake(ctrl: Arc<Mutex<Controller>>, found: MscFound) {
    let path = found.path.clone();
    let (slot, generation, interface, bulk_in, bulk_out) = (found.slot, found.generation, found.interface, found.bulk_in, found.bulk_out);
    let sectors = match UsbMsc::new(ctrl.clone(), found) {
        Ok((_, sectors)) => sectors,
        Err(e) => {
            crate::serial_println!("[USB] disk at port {} after waking: {}", path, e);
            return;
        }
    };
    if KNOWN.lock().iter().any(|(p, s)| *p == path && *s == sectors) {
        crate::serial_println!("[USB] disk at port {} is back (slot {})", path, slot);
        let mut again = AGAIN.lock();
        forget_gone(&mut again);
        again.push(Again { path, sectors, ctrl, slot, generation, bulk_in, bulk_out });
        return;
    }
    let name = format!("usb{}", NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed));
    crate::serial_println!("[USB] a different disk at port {} after waking: mounted as {}", path, name);
    let found = MscFound { slot, generation, interface, bulk_in, bulk_out, path };
    attach_named(ctrl, found, name);
}

/// Start a mass-storage device found by xhci::enumerate and mount it.
pub fn attach(ctrl: Arc<Mutex<Controller>>, found: MscFound) {
    let name = format!("usb{}", NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed));
    attach_named(ctrl, found, name);
}

fn attach_named(ctrl: Arc<Mutex<Controller>>, found: MscFound, name: String) {
    match UsbMsc::new(ctrl, found) {
        Ok((dev, sectors)) => {
            KNOWN.lock().push((dev.path.clone(), sectors));
            crate::println!("     - USB disk {}: {} MiB", name, sectors / 2048);
            crate::sys::disk_info::note(&name, &dev.model);
            crate::fs::block::mount_disk(crate::fs::block::Disk::new(Box::new(dev), name, sectors));
        }
        Err(e) => crate::serial_println!("[USB] {}: {}", name, e),
    }
}

impl UsbMsc {
    fn new(ctrl: Arc<Mutex<Controller>>, f: MscFound) -> Result<(Self, u64), String> {
        let cmd_mem = DmaRegion::new(1024).ok_or("no DMA memory")?;
        let buf_mem = DmaRegion::new(CHUNK).ok_or("no DMA memory")?;
        let (cmd_phys, cmd, buf_phys, buf) = (cmd_mem.phys(), cmd_mem.as_mut_ptr(), buf_mem.phys(), buf_mem.as_mut_ptr());
        let mut dev = Self { ctrl, slot: f.slot, generation: f.generation, bulk_in: f.bulk_in, bulk_out: f.bulk_out, path: f.path, model: String::new(), sectors: 0, tag: 1, cmd_phys, cmd, buf_phys, buf, no_sync: false, mem: Some([cmd_mem, buf_mem]), unfinished: false };

        let inq = dev.scsi_in(&[0x12, 0, 0, 0, 36, 0], 36)?;
        let text = |r: core::ops::Range<usize>| String::from_utf8_lossy(&inq[r.start.min(inq.len())..r.end.min(inq.len())]).trim().into();
        let (vendor, product): (String, String) = (text(8..16), text(16..32));
        if inq.first().is_some_and(|&t| t & 0x1F != 0) {
            return Err(format!("{} {} is not a disk (SCSI type {})", vendor, product, inq[0] & 0x1F));
        }
        // The medium may need a moment (a card reader, a disk spinning up).
        let mut ready = false;
        for _ in 0..20 {
            if dev.scsi(&[0, 0, 0, 0, 0, 0], 0, true, None).is_ok() {
                ready = true;
                break;
            }
            let _ = dev.scsi_in(&[0x03, 0, 0, 0, 18, 0], 18); // REQUEST SENSE clears the condition
            crate::arch::time::delay_ms(100);
        }
        if !ready {
            return Err(format!("{} {}: not ready (no medium?)", vendor, product));
        }
        let cap = dev.scsi_in(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8)?;
        if cap.len() < 8 {
            return Err(String::from("short READ CAPACITY"));
        }
        let mut last = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]) as u64;
        let mut block = u32::from_be_bytes([cap[4], cap[5], cap[6], cap[7]]);
        if last == 0xFFFF_FFFF {
            let mut cb = [0u8; 16];
            cb[0] = 0x9E;
            cb[1] = 0x10;
            cb[13] = 32;
            let c16 = dev.scsi_in(&cb, 32)?;
            if c16.len() >= 12 {
                last = u64::from_be_bytes(c16[0..8].try_into().unwrap());
                block = u32::from_be_bytes(c16[8..12].try_into().unwrap());
            }
        }
        crate::serial_println!("[USB] {} {}: {} sectors of {} bytes", vendor, product, last + 1, block);
        if block as usize != SECTOR {
            return Err(format!("{}-byte sectors aren't supported yet", block));
        }
        dev.model = format!("{} {}", vendor, product);
        dev.sectors = last + 1;
        Ok((dev, last + 1))
    }

    /// Gone from its slot: if it was found again after sleep, take its new
    /// one. True if it did.
    fn find_again(&mut self) -> bool {
        let mut again = AGAIN.lock();
        forget_gone(&mut again);
        let Some(i) = again.iter().position(|a| a.path == self.path && a.sectors == self.sectors) else { return false };
        let a = again.swap_remove(i);
        self.ctrl = a.ctrl;
        self.slot = a.slot;
        self.generation = a.generation;
        self.bulk_in = a.bulk_in;
        self.bulk_out = a.bulk_out;
        true
    }

    /// One SCSI command: CBW, data (IN into `buf`, or OUT from `out`), CSW.
    /// Returns the data bytes moved.
    fn scsi(&mut self, cb: &[u8], len: usize, data_in: bool, out: Option<&[u8]>) -> Result<usize, String> {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        let mut cbw = [0u8; 31];
        cbw[0..4].copy_from_slice(&CBW_SIG.to_le_bytes());
        cbw[4..8].copy_from_slice(&tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        cbw[12] = if data_in { 0x80 } else { 0 };
        cbw[14] = cb.len() as u8;
        cbw[15..15 + cb.len()].copy_from_slice(cb);
        unsafe { core::ptr::copy_nonoverlapping(cbw.as_ptr(), self.cmd, 31) };
        if let Some(out) = out {
            unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), self.buf, len) };
        }

        let alive = self.ctrl.lock().slot_alive(self.slot, self.generation);
        if !alive && !self.find_again() {
            return Err(String::from("the device was unplugged"));
        }
        let ctrl = self.ctrl.clone();
        let mut c = ctrl.lock();
        // Unplugged since: the slot may be another device's.
        if !c.slot_alive(self.slot, self.generation) {
            return Err(String::from("the device was unplugged"));
        }
        let (slot, bin, bout) = (self.slot, self.bulk_in, self.bulk_out);
        // Only a stall is cleaned up after; any other failure may leave the
        // transfer queued.
        if let Err(cc) = c.bulk(slot, bout.dci(), self.cmd_phys, 31, 1_000_000) {
            self.unfinished = true;
            return Err(format!("CBW failed: code {}", cc));
        }
        let mut moved = 0;
        if len > 0 {
            let ep = if data_in { bin } else { bout };
            match c.bulk(slot, ep.dci(), self.buf_phys, len, 5_000_000) {
                Ok(n) => moved = n,
                Err(CC_STALL) => c.recover_endpoint(slot, &ep), // the CSW still follows
                Err(cc) => {
                    self.unfinished = true;
                    return Err(format!("data stage failed: code {}", cc));
                }
            }
        }
        let csw_phys = self.cmd_phys + 512;
        let mut status = c.bulk(slot, bin.dci(), csw_phys, 13, 1_000_000);
        if status == Err(CC_STALL) {
            c.recover_endpoint(slot, &bin);
            status = c.bulk(slot, bin.dci(), csw_phys, 13, 1_000_000);
        }
        drop(c);
        if let Err(cc) = status {
            self.unfinished = true;
            return Err(format!("CSW failed: code {}", cc));
        }
        let csw = unsafe { core::slice::from_raw_parts(self.cmd.add(512), 13) };
        let sig = u32::from_le_bytes(csw[0..4].try_into().unwrap());
        let ctag = u32::from_le_bytes(csw[4..8].try_into().unwrap());
        if sig != CSW_SIG || ctag != tag {
            return Err(String::from("bad CSW"));
        }
        match csw[12] {
            0 => Ok(moved),
            1 => Err(format!("command {:#04x} failed", cb[0])),
            _ => Err(format!("phase error on command {:#04x}", cb[0])),
        }
    }

    fn scsi_in(&mut self, cb: &[u8], len: usize) -> Result<alloc::vec::Vec<u8>, String> {
        let n = self.scsi(cb, len, true, None)?;
        let mut v = alloc::vec![0u8; n];
        unsafe { core::ptr::copy_nonoverlapping(self.buf, v.as_mut_ptr(), n) };
        Ok(v)
    }

    /// READ/WRITE (10), or (16) past the 32-bit LBA range.
    fn rw_cb(write: bool, lba: u64, count: u32) -> ([u8; 16], usize) {
        let mut cb = [0u8; 16];
        if lba + count as u64 <= 0xFFFF_FFFF {
            cb[0] = if write { 0x2A } else { 0x28 };
            cb[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            cb[7..9].copy_from_slice(&(count as u16).to_be_bytes());
            (cb, 10)
        } else {
            cb[0] = if write { 0x8A } else { 0x88 };
            cb[2..10].copy_from_slice(&lba.to_be_bytes());
            cb[10..14].copy_from_slice(&count.to_be_bytes());
            (cb, 16)
        }
    }
}

impl crate::fs::block::Transport for UsbMsc {
    fn present(&mut self) -> bool {
        // Not used since the PC slept: it is there, in another slot.
        let alive = self.ctrl.lock().slot_alive(self.slot, self.generation);
        alive || self.find_again()
    }

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> bool {
        for (i, chunk) in buf.chunks_mut(CHUNK).enumerate() {
            let at = lba + (i * CHUNK / SECTOR) as u64;
            let (cb, n) = Self::rw_cb(false, at, (chunk.len() / SECTOR) as u32);
            match self.scsi(&cb[..n], chunk.len(), true, None) {
                Ok(m) if m == chunk.len() => unsafe { core::ptr::copy_nonoverlapping(self.buf, chunk.as_mut_ptr(), m) },
                Ok(m) => {
                    crate::serial_println!("[USB] read at {}: {} of {} bytes", at, m, chunk.len());
                    return false;
                }
                Err(e) => {
                    crate::serial_println!("[USB] read at {}: {}", at, e);
                    return false;
                }
            }
        }
        true
    }

    fn write(&mut self, lba: u64, buf: &[u8]) -> bool {
        for (i, chunk) in buf.chunks(CHUNK).enumerate() {
            let at = lba + (i * CHUNK / SECTOR) as u64;
            let (cb, n) = Self::rw_cb(true, at, (chunk.len() / SECTOR) as u32);
            if let Err(e) = self.scsi(&cb[..n], chunk.len(), false, Some(chunk)) {
                crate::serial_println!("[USB] write at {}: {}", at, e);
                return false;
            }
        }
        true
    }

    /// SYNCHRONIZE CACHE (10): the device's own cache to its medium. Many
    /// sticks don't have the command; one that says so (sense key 5, illegal
    /// request) is written to without it from then on, and the log says it.
    fn flush(&mut self) -> bool {
        if self.no_sync {
            return true;
        }
        let Err(e) = self.scsi(&[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, false, None) else { return true };
        let sense = self.scsi_in(&[0x03, 0, 0, 0, 18, 0], 18).unwrap_or_default();
        if sense.len() > 2 && sense[2] & 0x0F == 5 {
            crate::serial_println!("[USB] this disk has no SYNCHRONIZE CACHE: what its own cache holds can't be forced out");
            self.no_sync = true;
            return true;
        }
        crate::serial_println!("[USB] flush: {}", e);
        false
    }
}
