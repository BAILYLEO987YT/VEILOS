// =============================================================================
// VEILOS: section objects, and writing another process's memory (S6)
// =============================================================================
//
// NtCreateSection makes a SectionObject (nt/objects.rs): pages that belong to
// the section, from zeros or a file. NtMapViewOfSection adds a region to an
// address space whose faults map the section's own pages (or, copy-on-write,
// a private copy), so views in different processes share memory, as the
// MSYS2/Cygwin runtime's shared regions need. A section over a file reads the
// file once per page; writes to it aren't carried back.
//
// A section handle carries the access it was opened with, and mapping checks it:
// a program that gives another a read-only handle to its memory relies on that
// (Chromium does for every read-only region, and checks that it holds).
//
// NtWriteVirtualMemory, for a process starting a child (Cygwin's fork copies
// its memory into the child this way), writes through the physical map, so a
// read-only page takes the write as Windows' does. A DLL's page that programs
// share becomes the target's own first, and shared memory that the target can
// only read doesn't take it (nt/demand.rs, `for_writing`).
//
// A section of an image (SEC_IMAGE) is a promise that its file was one its
// maker could load, and that it stays as it was. The loader takes one from a
// program that can't load the file by itself (LoadLibrary, under the signature
// policy: security/mitigation.rs): that's how Chromium's browser lets its
// renderers have chrome.dll. It can't be mapped as a view.

use alloc::sync::Arc;
use nt_abi::{status, NtStatus};
use x86_64::structures::paging::PageTableFlags;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::{KernelObjectRef, SectionObject};
use crate::sched::process::Process;

const SEC_IMAGE: u32 = 0x0100_0000;
const STATUS_INVALID_VIEW_SIZE: NtStatus = 0xC000_001Fu32 as NtStatus;
const STATUS_NOT_MAPPED_VIEW: NtStatus = 0xC000_0019u32 as NtStatus;
const STATUS_MAPPED_ALIGNMENT: NtStatus = 0xC000_0220u32 as NtStatus;
const STATUS_NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as NtStatus;
const STATUS_SECTION_NOT_IMAGE: NtStatus = 0xC000_0049u32 as NtStatus;
const STATUS_PARTIAL_COPY: NtStatus = 0x8000_000Du32 as NtStatus;

pub const SECTION_QUERY: u32 = 1;
pub const SECTION_MAP_WRITE: u32 = 2;
pub const SECTION_MAP_READ: u32 = 4;
pub const SECTION_MAP_EXECUTE: u32 = 8;
const SECTION_ALL_ACCESS: u32 = 0x000F_001F;

/// The access asked for, with GENERIC_* and MAXIMUM_ALLOWED as what they
/// mean for a section.
pub fn map_generic(access: u32) -> u32 {
    let standard = 0x0002_0000; // READ_CONTROL
    let mut specific = access & 0x01FF_FFFF;
    for (bit, means) in [
        (0x8000_0000u32, standard | SECTION_QUERY | SECTION_MAP_READ),
        (0x4000_0000, standard | SECTION_MAP_WRITE),
        (0x2000_0000, standard | SECTION_MAP_EXECUTE),
        (0x1000_0000, SECTION_ALL_ACCESS),
        (0x0200_0000, SECTION_ALL_ACCESS),
    ] {
        if access & bit != 0 {
            specific |= means;
        }
    }
    specific
}

/// Whether OBJECT_ATTRIBUTES `attrs` has a security descriptor whose DACL
/// is there and empty, which grants nobody anything. (Other lists of an
/// object's aren't looked at.)
fn grants_nobody(attrs: u64) -> bool {
    const SE_DACL_PRESENT: u16 = 4;
    const SE_SELF_RELATIVE: u16 = 0x8000;
    if attrs == 0 {
        return false;
    }
    let Some(sd) = read_u64(attrs + 32).filter(|&sd| sd != 0 && ptr_ok(sd, 20)) else { return false };
    let control = unsafe { core::ptr::read_unaligned((sd + 2) as *const u16) };
    let dacl = if control & SE_SELF_RELATIVE != 0 {
        match unsafe { core::ptr::read_unaligned((sd + 16) as *const u32) } {
            0 => 0,
            offset => sd + offset as u64,
        }
    } else {
        read_u64(sd + 32).unwrap_or(0)
    };
    // A DACL that's there but null lets everybody in.
    control & SE_DACL_PRESENT != 0 && dacl != 0 && ptr_ok(dacl, 8) && unsafe { core::ptr::read_unaligned((dacl + 4) as *const u16) } == 0
}

fn read_u64(p: u64) -> Option<u64> {
    ptr_ok(p, 8).then(|| unsafe { core::ptr::read_unaligned(p as *const u64) })
}

fn process_of(proc: &Arc<Process>, h: u64) -> Option<Arc<Process>> {
    match crate::nt::process::object_or_self(proc, h)? {
        KernelObjectRef::Process(p) => Some(p),
        _ => None,
    }
}

/// NtCreateSection(out*, access, attrs*, max_size*, protect, alloc_attrs, file).
pub fn create_section(proc: &Arc<Process>, out: u64, access: u64, attrs: u64, max_size: u64) -> NtStatus {
    let protect = stack(4).unwrap_or(0) as u32;
    let alloc_attrs = stack(5).unwrap_or(0) as u32;
    let file = stack(6).unwrap_or(0);
    if alloc_attrs & SEC_IMAGE != 0 {
        return create_image(proc, out, access, attrs, protect, file);
    }
    let shared = if file != 0 {
        match crate::nt::process::object(proc, file) {
            Some(KernelObjectRef::File(f)) => match f.shared() {
                // Views that write to the file take a handle that can.
                Some(_) if !file_allows(proc, file, protect) => return status::ACCESS_DENIED,
                Some(s) => Some(s),
                None => return status::INVALID_PARAMETER,
            },
            Some(_) => return status::OBJECT_TYPE_MISMATCH,
            None => return status::INVALID_HANDLE,
        }
    } else {
        None
    };
    let asked = if max_size != 0 { read_u64(max_size).unwrap_or(0) } else { 0 };
    let size = if asked != 0 { asked } else { shared.as_ref().map_or(0, |f| f.len()) };
    if size == 0 {
        return if shared.is_some() { status::MAPPED_FILE_SIZE_ZERO } else { status::INVALID_PARAMETER };
    }
    if let Some(f) = shared.as_ref().filter(|f| size > f.len()) {
        // One that can write makes its file as long as itself.
        if !matches!(protect & 0xFF, 0x04 | 0x40) {
            return status::SECTION_TOO_BIG;
        }
        let s = f.grow(size);
        if s != status::SUCCESS {
            return s;
        }
    }
    let guarded = grants_nobody(attrs);
    crate::nt::ipc::create_named(proc, out, map_generic(access as u32) as u64, attrs, crate::nt::ipc::KIND_SECTION, move || {
        let mut section = SectionObject::new(size, protect, shared);
        section.guarded = guarded;
        KernelObjectRef::Section(Arc::new(section))
    })
}

/// NtCreateSection for SEC_IMAGE. The file's handle has to allow running it.
fn create_image(proc: &Arc<Process>, out: u64, access: u64, attrs: u64, protect: u32, file: u64) -> NtStatus {
    const FILE_EXECUTE: u32 = 0x20;
    let shared = match crate::nt::process::object(proc, file) {
        Some(KernelObjectRef::File(f)) => match f.shared() {
            Some(s) => s,
            None => return status::INVALID_PARAMETER,
        },
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    let had = proc.handles.lock().access(file as u32).unwrap_or(0);
    let runs = matches!(protect & 0xFF, 0x10 | 0x20 | 0x40 | 0x80);
    if !(had & FILE_EXECUTE != 0 || !runs && crate::nt::file::can_read(had)) {
        return status::ACCESS_DENIED;
    }
    if !crate::security::mitigation::may_vouch_for(proc, &shared.path()) {
        return status::INVALID_IMAGE_HASH;
    }
    // Held before it's read: what was looked at is what will be loaded.
    let hold = crate::nt::file::ImageHold::new(shared.clone());
    let size = match crate::exec::modules::read_headers(&shared) {
        Ok(h) if crate::exec::executable::PeFile::parse(&h).is_ok() => size_of_image(&h),
        _ => None,
    };
    let Some(size) = size else { return status::INVALID_IMAGE_FORMAT };
    crate::nt::ipc::create_named(proc, out, map_generic(access as u32) as u64, attrs, crate::nt::ipc::KIND_SECTION, move || {
        KernelObjectRef::Section(Arc::new(SectionObject::of_image(size, protect, hold)))
    })
}

/// SizeOfImage, from an image's headers.
fn size_of_image(headers: &[u8]) -> Option<u64> {
    let word = |at: usize| headers.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    word(word(0x3C)? as usize + 24 + 56).map(u64::from)
}

/// The file of the image section `h`, for the loader: the handle has to let
/// it be mapped to run.
pub fn image_of(proc: &Process, h: u64) -> Result<Arc<crate::nt::file::SharedFile>, NtStatus> {
    let sec = match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Section(s)) => s,
        Some(_) => return Err(status::OBJECT_TYPE_MISMATCH),
        None => return Err(status::INVALID_HANDLE),
    };
    if !allows(proc, h, SECTION_MAP_EXECUTE) {
        return Err(status::ACCESS_DENIED);
    }
    sec.image.as_ref().map(|i| i.file().clone()).ok_or(STATUS_SECTION_NOT_IMAGE)
}

/// NtQuerySection(section, class, info*, length, return_length*):
/// SectionBasicInformation (base, allocation attributes, size).
pub fn query_section(proc: &Arc<Process>, h: u64, class: u64, out: u64, length: u64) -> NtStatus {
    const SEC_FILE: u64 = 0x0080_0000;
    const SEC_COMMIT: u64 = 0x0800_0000;
    let ret = stack(4).unwrap_or(0);
    let sec = match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Section(s)) => s,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    if !allows(proc, h, SECTION_QUERY) {
        return status::ACCESS_DENIED;
    }
    match class as u32 {
        0 => {}
        1 if sec.image.is_none() => return STATUS_SECTION_NOT_IMAGE, // SectionImageInformation
        1 => return STATUS_NOT_SUPPORTED,
        _ => return status::INVALID_INFO_CLASS,
    }
    if length < 24 {
        return 0xC000_0004u32 as NtStatus; // STATUS_INFO_LENGTH_MISMATCH
    }
    if !out_ok(out, 24) || (ret != 0 && !out_ok(ret, 8)) {
        return status::ACCESS_VIOLATION;
    }
    let attributes = match (&sec.image, &sec.file) {
        (Some(_), _) => SEC_FILE | SEC_IMAGE as u64,
        (_, Some(_)) => SEC_FILE,
        _ => SEC_COMMIT,
    };
    unsafe {
        core::ptr::write_unaligned(out as *mut [u64; 3], [0, attributes, sec.size]);
        if ret != 0 {
            core::ptr::write_unaligned(ret as *mut u64, 24);
        }
    }
    status::SUCCESS
}

/// Whether the file's handle `h` can back a section of this protection.
fn file_allows(proc: &Process, h: u64, protect: u32) -> bool {
    let access = proc.handles.lock().access(h as u32).unwrap_or(0);
    let writes = matches!(protect & 0xFF, 0x04 | 0x40); // PAGE_READWRITE, PAGE_EXECUTE_READWRITE
    crate::nt::file::can_read(access) && (!writes || access & nt_abi::file::WRITE_DATA != 0)
}

fn allows(proc: &Process, h: u64, access: u32) -> bool {
    proc.handles.lock().access(h as u32).is_some_and(|a| a & access == access)
}

/// The access a view of this protection takes.
fn view_access(protect: u32) -> u32 {
    match protect & 0xFF {
        0x04 => SECTION_MAP_WRITE,                               // PAGE_READWRITE
        0x10 => SECTION_MAP_EXECUTE,                             // PAGE_EXECUTE
        0x20 | 0x80 => SECTION_MAP_EXECUTE | SECTION_MAP_READ,   // PAGE_EXECUTE_READ, _WRITECOPY
        0x40 => SECTION_MAP_EXECUTE | SECTION_MAP_WRITE,         // PAGE_EXECUTE_READWRITE
        _ => SECTION_MAP_READ,                                   // PAGE_READONLY, _WRITECOPY, _NOACCESS
    }
}

/// Whether a section made with protection `section` can have a view with
/// `view`: one can't write to a section that's only for reading, though it
/// can have copies to write to.
fn fits(section: u32, view: u32) -> bool {
    let (section, view) = (section & 0xFF, view & 0xFF);
    let executes = matches!(section, 0x10 | 0x20 | 0x40 | 0x80);
    match view {
        0x04 => matches!(section, 0x04 | 0x40),
        0x40 => section == 0x40,
        0x10 | 0x20 | 0x80 => executes,
        _ => true,
    }
}

/// NtFlushVirtualMemory(process, base*, size*, iosb*): what a view of a file
/// changed goes to the file. A size of 0 is to the view's end.
pub fn flush_view(proc: &Arc<Process>, process: u64, base_ptr: u64, size_ptr: u64, iosb: u64) -> NtStatus {
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    let (Some(base), Some(size)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    if !out_ok(iosb, 16) {
        return status::ACCESS_VIOLATION;
    }
    let Some((section, from, end)) = crate::mm::address_space::with(target.cr3, || crate::nt::demand::section_at(base)) else {
        return status::NOT_MAPPED_DATA;
    };
    let to = if size == 0 { end } else { from.saturating_add(size).min(end) };
    // (Memory with no file behind it has nowhere to go.)
    let s = match section.file.as_ref().map(|f| f.write_back(from, to)) {
        Some(Err(_)) => status::DISK_FULL,
        _ => status::SUCCESS,
    };
    unsafe { (iosb as *mut nt_abi::IoStatusBlock).write_unaligned(nt_abi::IoStatusBlock { status: s as u32 as u64, information: 0 }) };
    s
}

/// Page flags for a view's protection, and whether it's copy-on-write.
fn view_flags(protect: u32) -> (PageTableFlags, bool) {
    let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    let w = PageTableFlags::WRITABLE;
    let nx = PageTableFlags::NO_EXECUTE;
    match protect & 0xFF {
        0x04 => (user | w | nx, false),       // PAGE_READWRITE
        0x08 => (user | w | nx, true),        // PAGE_WRITECOPY
        0x10 | 0x20 => (user, false),         // PAGE_EXECUTE(_READ)
        0x40 => (user | w, false),            // PAGE_EXECUTE_READWRITE
        0x80 => (user | w, true),             // PAGE_EXECUTE_WRITECOPY
        _ => (user | nx, false),              // PAGE_READONLY, PAGE_NOACCESS
    }
}

/// NtMapViewOfSection(section, process, base*, zero_bits, commit_size,
/// offset*, view_size*, inherit, alloc_type, protect).
pub fn map_view(proc: &Arc<Process>, section: u64, process: u64, base_ptr: u64) -> NtStatus {
    let offset_ptr = stack(5).unwrap_or(0);
    let size_ptr = stack(6).unwrap_or(0);
    let protect = stack(9).unwrap_or(0) as u32;
    let sec = match crate::nt::process::object(proc, section) {
        Some(KernelObjectRef::Section(s)) => s,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    if !allows(proc, section, view_access(protect)) {
        return status::ACCESS_DENIED;
    }
    if sec.image.is_some() {
        crate::serial_println!("[NT] pid {}: a view of an image's section isn't implemented", proc.pid);
        return STATUS_NOT_SUPPORTED;
    }
    if !fits(sec.page_protection, protect) {
        return status::SECTION_PROTECTION;
    }
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    // Both are written to once the view is there.
    if !out_ok(base_ptr, 8) || !out_ok(size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    let (Some(want), Some(view)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    let offset = if offset_ptr != 0 { read_u64(offset_ptr).ok_or(status::ACCESS_VIOLATION).unwrap_or(u64::MAX) } else { 0 };
    if offset == u64::MAX {
        return status::ACCESS_VIOLATION;
    }
    if offset & 0xFFF != 0 || want & 0xFFF != 0 {
        return STATUS_MAPPED_ALIGNMENT;
    }
    if offset >= sec.size {
        return STATUS_INVALID_VIEW_SIZE;
    }
    let size = if view == 0 { sec.size - offset } else { view };
    if offset.checked_add(size).is_none_or(|end| end > sec.size.next_multiple_of(4096)) {
        return STATUS_INVALID_VIEW_SIZE;
    }
    let size = size.next_multiple_of(4096);
    let (flags, private) = view_flags(protect);
    let mapped = crate::mm::address_space::with(target.cr3, || {
        let base = target.vad.lock().record_view(want, size as usize, protect, sec.clone(), offset)?;
        crate::nt::demand::add_section_view(base, size, sec, offset, flags, private);
        Ok::<u64, u64>(base)
    });
    match mapped {
        Ok(base) => {
            unsafe {
                (base_ptr as *mut u64).write_unaligned(base);
                (size_ptr as *mut u64).write_unaligned(size);
            }
            status::SUCCESS
        }
        Err(e) => e as u32 as NtStatus,
    }
}

/// NtUnmapViewOfSection(process, base).
pub fn unmap_view(proc: &Arc<Process>, process: u64, base: u64) -> NtStatus {
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    let base = base & !0xFFF;
    // Sealed (veil_mem_seal): stays until the program ends.
    if target.vad.lock().sealed_region_at(base) {
        return status::ACCESS_DENIED;
    }
    let removed = crate::mm::address_space::with(target.cr3, || crate::nt::demand::remove_section_view(base));
    match removed {
        Some(_) => {
            let _ = target.vad.lock().unmap_view_of_section(base);
            status::SUCCESS
        }
        None => STATUS_NOT_MAPPED_VIEW,
    }
}

/// NtWriteVirtualMemory(process, address, buffer*, size, written*): a page
/// at a time through a kernel buffer, written through the physical map.
pub fn write_memory(proc: &Arc<Process>, process: u64, addr: u64, buf: u64, size: u64) -> NtStatus {
    let written_out = stack(4).unwrap_or(0);
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    if !ptr_ok(buf, size as usize) {
        return status::ACCESS_VIOLATION;
    }
    let mut done = 0u64;
    let mut page = alloc::vec![0u8; 0x1000];
    let mut result = status::SUCCESS;
    while done < size {
        let at = addr.wrapping_add(done);
        let n = (0x1000 - (at & 0xFFF)).min(size - done) as usize;
        // Another program's secret memory (sec.secret) isn't written.
        if target.pid != proc.pid && target.vad.lock().is_secret(at, n as u64) {
            crate::nt::process::secret_refused(proc, &target, "write to");
            result = if done == 0 { nt_abi::status::ACCESS_DENIED } else { STATUS_PARTIAL_COPY };
            break;
        }
        unsafe { core::ptr::copy_nonoverlapping((buf + done) as *const u8, page.as_mut_ptr(), n) };
        let ok = crate::mm::address_space::with(target.cr3, || {
            // Brings the page in if it isn't yet.
            if !ptr_ok(at, n) {
                return false;
            }
            let Some(phys) = crate::nt::demand::for_writing(at) else { return false };
            let dst = (crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8;
            unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), dst, n) };
            true
        });
        if !ok {
            result = STATUS_PARTIAL_COPY;
            break;
        }
        done += n as u64;
    }
    if out_ok(written_out, 8) {
        unsafe { (written_out as *mut u64).write_unaligned(done) };
    }
    result
}
