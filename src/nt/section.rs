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
// renderers have chrome.dll. A view of it is the image as the loader would
// have it: its sections at their places, with their own protections, and
// relocated. A page that's written to is the program's own from then on. It
// isn't a module: nothing it imports is loaded, and nothing in it is run.
// A section made only to be read (SEC_IMAGE_NO_EXECUTE) promises nothing, so
// any program may have one, no page of it can be run, and the loader doesn't
// take it.

use alloc::sync::Arc;
use nt_abi::{status, NtStatus};
use x86_64::structures::paging::PageTableFlags;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::memory::{MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER};
use crate::nt::objects::{KernelObjectRef, SectionObject};
use crate::nt::syscalls::Requirements;
use crate::sched::process::Process;

const SEC_IMAGE: u32 = 0x0100_0000;
const SEC_IMAGE_NO_EXECUTE: u32 = 0x1100_0000;
const STATUS_INVALID_VIEW_SIZE: NtStatus = 0xC000_001Fu32 as NtStatus;
const STATUS_NOT_MAPPED_VIEW: NtStatus = 0xC000_0019u32 as NtStatus;
const STATUS_MAPPED_ALIGNMENT: NtStatus = 0xC000_0220u32 as NtStatus;
const STATUS_NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as NtStatus;
const STATUS_SECTION_NOT_IMAGE: NtStatus = 0xC000_0049u32 as NtStatus;
const STATUS_IMAGE_NOT_AT_BASE: NtStatus = 0x4000_0003;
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
        return create_image(proc, out, access, attrs, protect, alloc_attrs & SEC_IMAGE_NO_EXECUTE == SEC_IMAGE_NO_EXECUTE, file);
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

/// NtCreateSection for SEC_IMAGE. The file's handle has to allow running it,
/// unless it's only to be read.
fn create_image(proc: &Arc<Process>, out: u64, access: u64, attrs: u64, protect: u32, no_execute: bool, file: u64) -> NtStatus {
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
    if !(had & FILE_EXECUTE != 0 || !runs && crate::nt::file::can_read(had)) || no_execute && !crate::nt::file::can_read(had) {
        return status::ACCESS_DENIED;
    }
    if !no_execute && !crate::security::mitigation::may_vouch_for(proc, &shared.path()) {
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
        KernelObjectRef::Section(Arc::new(SectionObject::of_image(size, protect, hold, no_execute)))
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
    sec.image.as_ref().filter(|_| !sec.no_execute).map(|i| i.file().clone()).ok_or(STATUS_SECTION_NOT_IMAGE)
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
        (Some(_), _) if sec.no_execute => SEC_FILE | SEC_IMAGE_NO_EXECUTE as u64,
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
    let Some((section, from, end)) = target.in_memory(|| crate::nt::demand::section_at(base)).flatten() else {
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
    let (Some(offset_ptr), Some(size_ptr), Some(kind), Some(protect)) = (stack(5), stack(6), stack(8), stack(9)) else { return status::ACCESS_VIOLATION };
    // Placeholders are for the call with extended parameters.
    if kind as u32 & MEM_REPLACE_PLACEHOLDER != 0 {
        return status::INVALID_PARAMETER;
    }
    map(proc, section, process, View { base_ptr, offset_ptr, size_ptr, protect: protect as u32, within: None, replace: false })
}

/// NtMapViewOfSectionEx(section, process, base*, offset*, view_size*,
/// alloc_type, protect, params*, count).
pub fn map_view_ex(proc: &Arc<Process>, section: u64, process: u64, base_ptr: u64, offset_ptr: u64) -> NtStatus {
    // MEM_EXTENDED_PARAMETER's types.
    const REQUIREMENTS: u64 = 1;
    const NUMA_NODE: u64 = 2;
    const ATTRIBUTES: u64 = 5;
    const MACHINE: u64 = 6;
    const AMD64: u64 = 0x8664;
    // A section's views are committed from the start, so reserving says nothing.
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_TOP_DOWN: u32 = 0x10_0000;
    let (Some(size_ptr), Some(kind), Some(protect), Some(params), Some(count)) = (stack(4), stack(5), stack(6), stack(7), stack(8)) else {
        return status::ACCESS_VIOLATION;
    };
    let kind = kind as u32;
    if kind & !(MEM_RESERVE | MEM_TOP_DOWN | MEM_REPLACE_PLACEHOLDER) != 0 {
        return status::INVALID_PARAMETER;
    }
    let list = match crate::nt::syscalls::extended_parameters(params, count as u32) {
        Ok(l) => l,
        Err(s) => return s,
    };
    let mut within = None;
    for (what, value) in list {
        match what {
            REQUIREMENTS => match crate::nt::syscalls::read_requirements(value) {
                Ok(r) => within = Some(r),
                Err(s) => return s,
            },
            // A wish, and there's one node.
            NUMA_NODE => {}
            ATTRIBUTES if value == 0 => {}
            MACHINE if matches!(value, 0 | AMD64) => {}
            _ => {
                crate::serial_println!("[NT] pid {}: a view's parameter {} ({:#x}) isn't implemented", proc.pid, what, value);
                return STATUS_NOT_SUPPORTED;
            }
        }
    }
    let replace = kind & MEM_REPLACE_PLACEHOLDER != 0;
    map(proc, section, process, View { base_ptr, offset_ptr, size_ptr, protect: protect as u32, within, replace })
}

/// What a program asks of a view. The pointers are its own.
struct View {
    base_ptr: u64,
    offset_ptr: u64,
    size_ptr: u64,
    protect: u32,
    within: Option<Requirements>,
    /// In place of the placeholder that's there.
    replace: bool,
}

fn map(proc: &Arc<Process>, section: u64, process: u64, v: View) -> NtStatus {
    let sec = match crate::nt::process::object(proc, section) {
        Some(KernelObjectRef::Section(s)) => s,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    if !allows(proc, section, view_access(v.protect)) {
        return status::ACCESS_DENIED;
    }
    if sec.image.is_none() && !fits(sec.page_protection, v.protect) {
        return status::SECTION_PROTECTION;
    }
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    // An image's pages have the protection its sections say, as when it's
    // loaded, and running those isn't making code. (Asked here, about the
    // section that's mapped: the handle may be another's by now.)
    if sec.image.is_none() {
        let allowed = crate::security::mitigation::code_allowed(&target, v.protect).and_then(|_| crate::security::mode::wx_check(proc, v.protect));
        if let Err(s) = allowed {
            return s;
        }
    }
    // Both are written to once the view is there.
    if !out_ok(v.base_ptr, 8) || !out_ok(v.size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    let (Some(want), Some(view)) = (read_u64(v.base_ptr), read_u64(v.size_ptr)) else { return status::ACCESS_VIOLATION };
    let offset = if v.offset_ptr != 0 { read_u64(v.offset_ptr).ok_or(status::ACCESS_VIOLATION).unwrap_or(u64::MAX) } else { 0 };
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
    let mapped = if sec.image.is_some() {
        if size != sec.size.next_multiple_of(4096) {
            crate::serial_println!("[NT] pid {}: a view of part of an image isn't implemented", proc.pid);
            return STATUS_NOT_SUPPORTED;
        }
        map_image(&target, want, size, sec, &v)
    } else {
        let (flags, private) = view_flags(v.protect);
        target.in_memory(|| {
            let base = target.vad.lock().record_view(want, size as usize, v.protect, sec.clone(), offset, v.within, v.replace)?;
            crate::nt::demand::add_section_view(base, size, sec, offset, flags, private);
            Ok((base, status::SUCCESS))
        })
        .unwrap_or(Err(status::PROCESS_IS_TERMINATING as u32 as u64))
        .map_err(|e: u64| e as u32 as NtStatus)
    };
    match mapped {
        Ok((base, s)) => {
            unsafe {
                (v.base_ptr as *mut u64).write_unaligned(base);
                (v.size_ptr as *mut u64).write_unaligned(size);
            }
            s
        }
        Err(e) => e,
    }
}

/// A view of all of an image: where it is, and whether that's where it was
/// made to be.
fn map_image(target: &Arc<Process>, want: u64, size: u64, sec: Arc<SectionObject>, v: &View) -> Result<(u64, NtStatus), NtStatus> {
    use crate::nt::demand::ImageUse;
    let file = sec.image.as_ref().ok_or(STATUS_SECTION_NOT_IMAGE)?.file().clone();
    let headers = crate::exec::modules::read_headers(&file).map_err(|_| status::INVALID_IMAGE_FORMAT)?;
    let pe = crate::exec::executable::PeFile::parse(&headers).map_err(|_| status::INVALID_IMAGE_FORMAT)?;
    let what = if sec.no_execute { ImageUse::DataView } else { ImageUse::View };
    let base = target
        .in_memory(|| target.vad.lock().record_view(want, size as usize, v.protect, sec, 0, v.within, v.replace).map_err(|e| e as u32 as NtStatus))
        .unwrap_or(Err(status::PROCESS_IS_TERMINATING))?;
    // What has to be read from the file is read here, where waiting for the
    // disk may give up the CPU. Nothing is at `base` till the image is.
    let put = crate::exec::modules::ready_image(&file, &headers, &pe, base).ok().and_then(|image| {
        target.in_memory(|| crate::nt::demand::add_ready_image(what, base, image))
    });
    if put.is_none() {
        target.vad.lock().forget_view(base, v.replace);
        return Err(status::INVALID_IMAGE_FORMAT);
    }
    Ok((base, if base == pe.image_base { status::SUCCESS } else { STATUS_IMAGE_NOT_AT_BASE }))
}

/// NtUnmapViewOfSection(process, base), and NtUnmapViewOfSectionEx with
/// `flags`: MEM_PRESERVE_PLACEHOLDER leaves one where the view was.
pub fn unmap_view(proc: &Arc<Process>, process: u64, base: u64, flags: u32) -> NtStatus {
    // About how the threads that touch it next are scheduled.
    const MEM_UNMAP_WITH_TRANSIENT_BOOST: u32 = 1;
    if flags & !(MEM_UNMAP_WITH_TRANSIENT_BOOST | MEM_PRESERVE_PLACEHOLDER) != 0 {
        return status::INVALID_PARAMETER;
    }
    let Some(target) = process_of(proc, process) else { return status::INVALID_HANDLE };
    let base = base & !0xFFF;
    // Sealed (veil_mem_seal): stays until the program ends.
    if target.vad.lock().sealed_region_at(base) {
        return status::ACCESS_DENIED;
    }
    let removed = target.in_memory(|| crate::nt::demand::remove_section_view(base)).flatten();
    match removed {
        Some(_) => {
            target.vad.lock().forget_view(base, flags & MEM_PRESERVE_PLACEHOLDER != 0);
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
        let ok = target.in_memory(|| {
            // Brings the page in if it isn't yet.
            if !ptr_ok(at, n) {
                return false;
            }
            let Some(phys) = crate::nt::demand::for_writing(at) else { return false };
            let dst = (crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8;
            unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), dst, n) };
            true
        });
        if ok != Some(true) {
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
