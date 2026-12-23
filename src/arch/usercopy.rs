// =============================================================================
// VEILOS: copies to and from an app's memory that survive a missing page
// =============================================================================
//
// A system call checks an app's pointer (mm::memory::user_ptr_ok: user
// pages, present) and then copies. With more than one thread, another thread
// of the app can free those pages in between (veil_mem_free on another CPU),
// and the copy would fault in the kernel. These routines make that fault an
// error: each instruction that touches the app's memory is listed with a
// place to resume, and the page fault handler (interrupts.rs) sends a kernel
// fault at one of them there (`fixup_for`), after demand paging has had its
// chance. The checks still come first: they keep the kernel's own memory
// (its heap is in the lower half too, without the USER bit) out of reach;
// these routines only make the gap between check and copy safe.
//
// SMAP: they run inside the system call's user-access window
// (smp::user_access_begin), like the rest of the call.

/// Copy `len` bytes from `src` to `dst`; 0, or 1 if a page was missing.
#[unsafe(naked)]
unsafe extern "C" fn copy_raw(_dst: *mut u8, _src: *const u8, _len: usize) -> u64 {
    core::arch::naked_asm!(
        "mov rcx, rdx",
        ".globl veil_usercopy_movs",
        "veil_usercopy_movs:",
        "rep movsb",
        "xor eax, eax",
        "ret",
        ".globl veil_usercopy_movs_fixup",
        "veil_usercopy_movs_fixup:",
        "mov eax, 1",
        "ret",
    )
}

/// Read the 4 bytes at `src` with one load (so a value another thread
/// writes is seen whole or not at all) into `*out`; 0, or 1 if missing.
#[unsafe(naked)]
unsafe extern "C" fn load32_raw(_src: *const u32, _out: *mut u32) -> u64 {
    core::arch::naked_asm!(
        ".globl veil_usercopy_load32",
        "veil_usercopy_load32:",
        "mov eax, dword ptr [rdi]",
        "mov dword ptr [rsi], eax",
        "xor eax, eax",
        "ret",
        ".globl veil_usercopy_load32_fixup",
        "veil_usercopy_load32_fixup:",
        "mov eax, 1",
        "ret",
    )
}

unsafe extern "C" {
    static veil_usercopy_movs: u8;
    static veil_usercopy_movs_fixup: u8;
    static veil_usercopy_load32: u8;
    static veil_usercopy_load32_fixup: u8;
}

/// Where to resume after a fault at `rip`, if `rip` is one of the listed
/// instructions.
pub fn fixup_for(rip: u64) -> Option<u64> {
    let table = [
        (&raw const veil_usercopy_movs as u64, &raw const veil_usercopy_movs_fixup as u64),
        (&raw const veil_usercopy_load32 as u64, &raw const veil_usercopy_load32_fixup as u64),
    ];
    table.iter().find(|(at, _)| *at == rip).map(|(_, fixup)| *fixup)
}

/// The range is in the user half and doesn't wrap.
fn user_range(addr: u64, len: usize) -> bool {
    addr.checked_add(len as u64).is_some_and(|end| end <= 0x0000_8000_0000_0000)
}

/// Copy `out.len()` bytes from the app's memory at `src` into `out`. The
/// pointer must have been checked (user_ptr_ok). False if a page went
/// missing since.
pub fn read(src: u64, out: &mut [u8]) -> bool {
    if out.is_empty() {
        return true;
    }
    user_range(src, out.len()) && unsafe { copy_raw(out.as_mut_ptr(), src as *const u8, out.len()) } == 0
}

/// Copy `data` to the app's memory at `dst` (checked with
/// user_ptr_writable). False if a page went missing or lost its write
/// permission since.
pub fn write(dst: u64, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    user_range(dst, data.len()) && unsafe { copy_raw(dst as *mut u8, data.as_ptr(), data.len()) } == 0
}

/// The 4-byte value at `src` (4-byte aligned, checked), read in one go.
pub fn load_u32(src: u64) -> Option<u32> {
    if src & 3 != 0 || !user_range(src, 4) {
        return None;
    }
    let mut v = 0u32;
    (unsafe { load32_raw(src as *const u32, &mut v) } == 0).then_some(v)
}

/// Write `value` to the app's memory at `dst` (checked).
pub fn put<T: Copy>(dst: u64, value: T) -> bool {
    let bytes = unsafe { core::slice::from_raw_parts(&value as *const T as *const u8, core::mem::size_of::<T>()) };
    write(dst, bytes)
}

/// Read a `T` from the app's memory at `src` (checked).
pub fn get<T: Copy + Default>(src: u64) -> Option<T> {
    let mut v = T::default();
    let bytes = unsafe { core::slice::from_raw_parts_mut(&mut v as *mut T as *mut u8, core::mem::size_of::<T>()) };
    read(src, bytes).then_some(v)
}
