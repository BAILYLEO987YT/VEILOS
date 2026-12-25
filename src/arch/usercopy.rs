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

// -----| for calls that take what a program says |-----

use crate::mm::memory::{user_ptr_ok, user_ptr_writable};

/// An address a program gave, for a `T`, looked at each time it's used: what
/// isn't the program's own memory reads as `T`'s default and isn't written;
/// nor is what it may only read. Any address will do, odd ones too. (For the
/// older system calls, which have no error to give for a bad one; the NT ones
/// check first and say so.)
#[derive(Clone, Copy)]
pub struct User<T>(u64, core::marker::PhantomData<T>);

impl<T: Copy + Default> User<T> {
    pub fn at(addr: u64) -> User<T> {
        User(addr, core::marker::PhantomData)
    }

    /// The `n`th after this one.
    pub fn add(self, n: usize) -> User<T> {
        User::at(self.0.wrapping_add((n as u64).wrapping_mul(core::mem::size_of::<T>() as u64)))
    }

    pub fn cast<U: Copy + Default>(self) -> User<U> {
        User::at(self.0)
    }

    pub fn get(self) -> T {
        if !user_ptr_ok(self.0, core::mem::size_of::<T>()) {
            return T::default();
        }
        get(self.0).unwrap_or_default()
    }

    pub fn put(self, value: T) {
        if user_ptr_writable(self.0, core::mem::size_of::<T>()) {
            put(self.0, value);
        }
    }

    /// All of `list`, from here on, or none of it.
    pub fn put_all(self, list: &[T]) {
        let len = core::mem::size_of_val(list);
        if user_ptr_writable(self.0, len) {
            write(self.0, unsafe { core::slice::from_raw_parts(list.as_ptr() as *const u8, len) });
        }
    }
}

/// `len` bytes of the program's at `dst` set to `byte`, if all are its own.
pub fn fill(dst: u64, byte: u8, len: usize) {
    if user_ptr_writable(dst, len) {
        unsafe { core::ptr::write_bytes(dst as *mut u8, byte, len) };
    }
}

/// `len` bytes from `src` to `dst`, both the program's own, overlapping or not.
pub fn copy(dst: u64, src: u64, len: usize) {
    if user_ptr_ok(src, len) && user_ptr_writable(dst, len) {
        unsafe { core::ptr::copy(src as *const u8, dst as *mut u8, len) };
    }
}

// What a call has checked with `user_ptr_ok` (to write to it, with
// `user_ptr_writable`), or has no bytes: x86 doesn't mind an odd address, nor
// any address for nothing, but a Rust slice or reference made of one is
// undefined.

/// `n` of `T` at `src`, copied out.
///
/// # Safety
/// They can be read, and any bytes make a `T`.
pub unsafe fn list<T: Copy>(src: u64, n: usize) -> alloc::vec::Vec<T> {
    let mut v = alloc::vec::Vec::with_capacity(n);
    unsafe {
        core::ptr::copy_nonoverlapping(src as *const u8, v.as_mut_ptr() as *mut u8, n * core::mem::size_of::<T>());
        v.set_len(n);
    }
    v
}

/// `list` copied to `dst`.
///
/// # Safety
/// It can be written there.
pub unsafe fn put_list<T: Copy>(dst: u64, list: &[T]) {
    unsafe { core::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, dst as *mut u8, core::mem::size_of_val(list)) };
}

/// The `len` bytes at `src`, where they are.
///
/// # Safety
/// They can be read for as long as the slice is used.
pub unsafe fn bytes<'a>(src: u64, len: usize) -> &'a [u8] {
    if len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(src as *const u8, len) } }
}

/// The same, to write to.
///
/// # Safety
/// They can be written for as long as the slice is used, by nothing else.
pub unsafe fn bytes_mut<'a>(dst: u64, len: usize) -> &'a mut [u8] {
    if len == 0 { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(dst as *mut u8, len) } }
}
