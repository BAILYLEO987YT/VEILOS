//! Starts the kernel VEILOS's record says to (src/sys/update/record.rs).
//!
//! The firmware runs this as efi/boot/bootx64.efi. It starts an unchanged
//! bootloader 0.11 UEFI stage: the one beside it (veilos/loader.efi, with the
//! partition's own kernel), or one from /boot/<slot> on the VEILOS volume of
//! the same disk, where an online update puts a new kernel.
//!
//! A new kernel is on trial: the record's `tries` is counted down on the disk
//! *before* it is started, so whatever then goes wrong (a crash, a hang, the
//! power) the next start is back on the kernel that works. If the count can't
//! be written, the new kernel isn't started at all.
//!
//! The bootloader opens `kernel-x86_64` at the root of the file system of the
//! device it was loaded from. For a slot, that device is one made here, whose
//! file system is the slot's folder.

#![no_main]
#![no_std]

#[path = "../../../src/sys/update/record.rs"]
#[allow(dead_code)]
mod record;

use core::ffi::c_void;
use core::ptr::{self, null_mut};
use record::{Name, Record};
use uefi::prelude::*;
use uefi::CStr16;
use uefi_raw::protocol::device_path::DevicePathProtocol;
use uefi_raw::protocol::file_system::{FileAttribute, FileInfo, FileMode, FileProtocolV1, SimpleFileSystemProtocol};
use uefi_raw::protocol::loaded_image::LoadedImageProtocol;
use uefi_raw::table::boot::{BootServices, InterfaceType, MemoryType};
use uefi_raw::Handle as RawHandle;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // The firmware's watchdog (below) resets the machine.
    loop {
        core::hint::spin_loop();
    }
}

const RECORD: &CStr16 = cstr16!("\\veilos\\bootsel.dat");
const OWN_LOADER: &CStr16 = cstr16!("\\veilos\\loader.efi");
/// Until the kernel takes over: a loader that hangs restarts the machine.
const WATCHDOG_S: usize = 300;

type Fs = *mut SimpleFileSystemProtocol;
type File = *mut FileProtocolV1;

fn bs() -> &'static BootServices {
    // SAFETY: set by the entry macro; boot services last while this runs.
    unsafe { &*uefi::table::system_table_raw().unwrap().as_ref().boot_services }
}

fn say(parts: &[&CStr16]) {
    let _ = uefi::system::with_stdout(|out| {
        for p in parts {
            let _ = out.output_string(p);
        }
        out.output_string(cstr16!("\r\n"))
    });
}

unsafe fn protocol<T>(h: RawHandle, guid: &uefi::Guid) -> Option<*mut T> {
    let mut p: *mut c_void = null_mut();
    let ok = (bs().handle_protocol)(h, guid, &mut p).is_success();
    (ok && !p.is_null()).then_some(p.cast())
}

/// `a` followed by `b`, ending in 0.
fn wide(parts: &[&str]) -> [u16; 96] {
    let mut out = [0u16; 96];
    let all = parts.iter().flat_map(|p| p.bytes());
    for (o, c) in out[..95].iter_mut().zip(all) {
        *o = c as u16;
    }
    out
}

unsafe fn open(fs: Fs, path: *const u16, mode: FileMode) -> Option<File> {
    let mut root: File = null_mut();
    if !((*fs).open_volume)(fs, &mut root).is_success() {
        return None;
    }
    let mut f: File = null_mut();
    let r = ((*root).open)(root, &mut f, path, mode, FileAttribute::empty());
    let _ = ((*root).close)(root);
    r.is_success().then_some(f)
}

/// A whole file, in pool memory.
unsafe fn read_all(fs: Fs, path: *const u16) -> Option<&'static mut [u8]> {
    let f = open(fs, path, FileMode::READ)?;
    let mut info = [0u64; 64];
    let mut n = core::mem::size_of_val(&info);
    let mut out = None;
    if ((*f).get_info)(f, &FileInfo::ID, &mut n, info.as_mut_ptr().cast()).is_success() {
        // FileInfo: size, then file_size.
        let len = info[1] as usize;
        let mut p: *mut u8 = null_mut();
        if len > 0 && (bs().allocate_pool)(MemoryType::LOADER_DATA, len, &mut p).is_success() {
            let mut got = 0;
            while got < len {
                let mut n = len - got;
                if !((*f).read)(f, &mut n, p.add(got).cast()).is_success() || n == 0 {
                    break;
                }
                got += n;
            }
            if got == len {
                out = Some(core::slice::from_raw_parts_mut(p, len));
            }
        }
    }
    let _ = ((*f).close)(f);
    out
}

/// Write `r` over the older record, and read it back.
unsafe fn write_record(fs: Fs, at: usize, r: &Record) -> bool {
    let Some(f) = open(fs, RECORD.as_ptr().cast(), FileMode::READ | FileMode::WRITE) else { return false };
    let sector = r.sector();
    let mut n = sector.len();
    let ok = ((*f).set_position)(f, (at * record::SECTOR) as u64).is_success()
        && ((*f).write)(f, &mut n, sector.as_ptr().cast()).is_success()
        && n == sector.len()
        && ((*f).flush)(f).is_success();
    let _ = ((*f).close)(f);
    ok && read_all(fs, RECORD.as_ptr().cast()).and_then(|b| Record::read(b)).is_some_and(|(got, _)| got == *r)
}

// -----| a device whose file system is a slot's folder |-----

#[repr(C)]
struct SlotFs {
    /// First: the bootloader calls through a pointer to this.
    fs: SimpleFileSystemProtocol,
    real: Fs,
    folder: [u16; 96],
}

unsafe extern "efiapi" fn open_slot(this: Fs, root: *mut File) -> Status {
    let s = &*this.cast::<SlotFs>();
    match open(s.real, s.folder.as_ptr(), FileMode::READ) {
        Some(f) => {
            *root = f;
            Status::SUCCESS
        }
        None => Status::NOT_FOUND,
    }
}

#[repr(C, align(8))]
struct Path([u8; 24]);
/// A vendor-defined hardware node of VEILOS's own, and the end node.
static mut SLOT_PATH: Path = Path([
    1, 4, 20, 0, 0x5B, 0x1C, 0x7E, 0x9A, 0x33, 0x42, 0x4F, 0x4E, 0x8D, 0x21, 0x56, 0x45, 0x49, 0x4C, 0x4F, 0x53, //
    0x7F, 0xFF, 4, 0,
]);

unsafe fn slot_device(real: Fs, folder: [u16; 96]) -> Option<RawHandle> {
    let mut p: *mut u8 = null_mut();
    if !(bs().allocate_pool)(MemoryType::LOADER_DATA, core::mem::size_of::<SlotFs>(), &mut p).is_success() {
        return None;
    }
    let s = p.cast::<SlotFs>();
    s.write(SlotFs { fs: SimpleFileSystemProtocol { revision: 0x0001_0000, open_volume: open_slot }, real, folder });
    let mut h: RawHandle = null_mut();
    let path = &raw mut SLOT_PATH;
    let ok = (bs().install_protocol_interface)(&mut h, &DevicePathProtocol::GUID, InterfaceType::NATIVE_INTERFACE, path.cast()).is_success()
        && (bs().install_protocol_interface)(&mut h, &SimpleFileSystemProtocol::GUID, InterfaceType::NATIVE_INTERFACE, s.cast()).is_success();
    ok.then_some(h)
}

// -----| finding and starting |-----

/// The part of a device path that names the disk: up to its partition node.
unsafe fn disk_of(h: RawHandle) -> Option<&'static [u8]> {
    let start: *const u8 = protocol::<u8>(h, &DevicePathProtocol::GUID)?;
    let mut at = 0;
    loop {
        let (kind, sub) = (*start.add(at), *start.add(at + 1));
        let len = u16::from_le_bytes([*start.add(at + 2), *start.add(at + 3)]) as usize;
        if kind == 0x7F || len < 4 {
            return None;
        }
        if (kind, sub) == (4, 1) {
            return Some(core::slice::from_raw_parts(start, at));
        }
        at += len;
    }
}

/// Load `loader` from `fs` and run it as if it came from `device`. Returns
/// only if that failed.
unsafe fn start(fs: Fs, loader: *const u16, device: RawHandle) {
    let Some(code) = read_all(fs, loader) else { return };
    let mut image: RawHandle = null_mut();
    let me = uefi::boot::image_handle().as_ptr();
    if !(bs().load_image)(false.into(), me, ptr::null(), code.as_ptr(), code.len(), &mut image).is_success() {
        return;
    }
    let Some(info) = protocol::<LoadedImageProtocol>(image, &LoadedImageProtocol::GUID) else { return };
    (*info).device_handle = device;
    let (mut n, mut why) = (0usize, null_mut());
    let _ = (bs().start_image)(image, &mut n, &mut why);
}

/// Start `slot` from the VEILOS volume on the disk `esp` is on.
unsafe fn start_slot(esp: RawHandle, slot: &Name) {
    let Some(disk) = disk_of(esp) else { return };
    let mut count = 0;
    let mut all: *mut RawHandle = null_mut();
    if !(bs().locate_handle_buffer)(2, &SimpleFileSystemProtocol::GUID, ptr::null(), &mut count, &mut all).is_success() {
        return;
    }
    let folder = wide(&["\\boot\\", slot.as_str()]);
    let loader = wide(&["\\boot\\", slot.as_str(), "\\loader.efi"]);
    let kernel = wide(&["\\boot\\", slot.as_str(), "\\kernel-x86_64"]);
    for &h in core::slice::from_raw_parts(all, count) {
        if h == esp || disk_of(h) != Some(disk) {
            continue;
        }
        let Some(fs) = protocol::<SimpleFileSystemProtocol>(h, &SimpleFileSystemProtocol::GUID) else { continue };
        let Some(k) = open(fs, kernel.as_ptr(), FileMode::READ) else { continue };
        let _ = ((*k).close)(k);
        if let Some(device) = slot_device(fs, folder) {
            start(fs, loader.as_ptr(), device);
        }
        return;
    }
}

#[entry]
fn main() -> Status {
    unsafe {
        let _ = (bs().set_watchdog_timer)(WATCHDOG_S, 0x1_0000, 0, ptr::null());
        let me = uefi::boot::image_handle().as_ptr();
        let Some(info) = protocol::<LoadedImageProtocol>(me, &LoadedImageProtocol::GUID) else { return Status::LOAD_ERROR };
        let esp = (*info).device_handle;
        let Some(fs) = protocol::<SimpleFileSystemProtocol>(esp, &SimpleFileSystemProtocol::GUID) else { return Status::LOAD_ERROR };

        if let Some((mut r, at)) = read_all(fs, RECORD.as_ptr().cast()).and_then(|b| Record::read(b)) {
            if !r.trial.is_none() && r.tries > 0 {
                r.seq = r.seq.wrapping_add(1);
                r.tries -= 1;
                r.result = record::RESULT_STARTED;
                if write_record(fs, 1 - at, &r) {
                    say(&[cstr16!("VEILOS boot: trying the updated system")]);
                    start_slot(esp, &r.trial);
                    r.seq = r.seq.wrapping_add(1);
                    r.result = record::RESULT_NOT_LOADED;
                    r.tries = 0;
                    write_record(fs, at, &r);
                    say(&[cstr16!("VEILOS boot: the updated system couldn't be loaded")]);
                } else {
                    say(&[cstr16!("VEILOS boot: can't write the boot record; the update isn't tried")]);
                }
            } else if !r.trial.is_none() {
                say(&[cstr16!("VEILOS boot: the updated system didn't start properly; back to the one before")]);
            }
            if !r.good.is_none() {
                start_slot(esp, &r.good);
                say(&[cstr16!("VEILOS boot: the installed system couldn't be loaded; starting the boot partition's own")]);
            }
        }
        start(fs, OWN_LOADER.as_ptr().cast(), esp);
    }
    say(&[cstr16!("VEILOS boot: no kernel could be loaded")]);
    Status::LOAD_ERROR
}
