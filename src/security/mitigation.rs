// =============================================================================
// VEILOS: what a program gives up for good (BROWSER_DESIGN.md, B6)
// =============================================================================
//
// Windows' process mitigation policies: a program, or whoever starts it, turns
// off things it doesn't need, so that code that has broken into it can't use
// them either. They only ever go on, and a policy that isn't kept here is
// refused: one that's set holds. The ones there are:
//
//   dynamic code      no memory becomes executable but by loading a DLL
//   strict handles    using a handle that isn't one is an exception
//   system calls      none that reach the screen, windows or the clipboard
//   signatures        only DLLs from /system are loaded, and those it was
//                     given an image section of (nt/section.rs)
//   child processes   it starts none
//   images            ones that can't be moved aren't loaded
//   heap              it ends if its heap is found damaged (ntdll does this,
//                     as it's the program's own memory)
//
// Some hold for every program, so turning them on is only noted: data is never
// executable, no other program's DLLs come into one (there are no extension
// points), nothing is loaded over the network, a low-integrity program can't
// leave a DLL anywhere, and /system is looked in first. Fonts a program brings
// are read by gdi32 inside that program, which asks for this policy.
//
// Programs that care (Chromium) ask first which there are: `KEPT`.

use core::sync::atomic::{AtomicU32, Ordering};
use nt_abi::{mitigation as abi, status, sys, NtStatus};

use crate::sched::process::Process;

const DYNAMIC_CODE_BLOCKED: NtStatus = 0xC000_0604u32 as NtStatus;

/// The flags of each policy that's on.
#[derive(Default)]
pub struct Policies([AtomicU32; abi::COUNT]);

impl Policies {
    pub fn get(&self, policy: usize) -> u32 {
        self.0[policy].load(Ordering::Acquire)
    }
}

fn on(proc: &Process, policy: usize) -> bool {
    proc.mitigations.get(policy) & 1 != 0
}

/// The flags there are of `policy`, for being set later (None: it can't be).
fn known(policy: usize) -> Option<u32> {
    Some(match policy {
        // Each with only what's kept of it here: not the kinds that only log.
        abi::DEP => 3,
        abi::ASLR => abi::ASLR_BOTTOM_UP | abi::ASLR_FORCE_RELOCATE | abi::ASLR_HIGH_ENTROPY | abi::ASLR_NO_STRIPPED,
        // (Threads can't opt out, so letting them changes nothing.)
        abi::DYNAMIC_CODE => 7,
        abi::STRICT_HANDLES => 3,
        abi::SYSTEM_CALLS | abi::EXTENSION_POINTS | abi::SIGNATURES | abi::FONTS | abi::CHILD_PROCESSES | abi::HEAP => 1,
        abi::IMAGE_LOAD => 7,
        _ => return None,
    })
}

/// Turn on `flags` of `policy`.
pub fn set(proc: &Process, policy: usize, flags: u32) -> Result<(), NtStatus> {
    let refuse = |what: u32| {
        crate::serial_println!("[MITIGATION] pid {}: policy {} flags {:#x} isn't kept here: refused", proc.pid, policy, what);
        Err(status::NOT_SUPPORTED)
    };
    let Some(all) = known(policy) else { return refuse(flags) };
    if flags & !all != 0 {
        return refuse(flags & !all);
    }
    if policy == abi::ASLR && flags & (abi::ASLR_BOTTOM_UP | abi::ASLR_HIGH_ENTROPY) != 0 && proc.vad.lock().bottom_up_offset() == 0 {
        // Performance Mode, and not asked for as it was started.
        return refuse(flags & (abi::ASLR_BOTTOM_UP | abi::ASLR_HIGH_ENTROPY));
    }
    let p = &proc.mitigations.0[policy];
    p.fetch_update(Ordering::AcqRel, Ordering::Acquire, |had| (had & !flags == 0).then_some(flags)).map(|_| ()).map_err(|_| status::ACCESS_DENIED)
}

/// What a policy says of `proc` (GetProcessMitigationPolicy).
pub fn query(proc: &Process, policy: usize) -> Result<u32, NtStatus> {
    match policy {
        abi::DEP => Ok(1),
        abi::BRANCHES | abi::SHADOW_STACKS | abi::CONTROL_FLOW => Ok(0),
        _ => known(policy).map(|_| proc.mitigations.get(policy)).ok_or(status::INVALID_PARAMETER),
    }
}

/// What whoever starts a program asks for it: PROC_THREAD_ATTRIBUTE_
/// MITIGATION_POLICY's two numbers (four bits for each: 1 on, 2 off, 3 on in
/// another way) and whether it may start others.
#[derive(Clone, Copy, Default)]
pub struct Wanted {
    pub bits: [u64; 2],
    pub no_children: bool,
}

impl Wanted {
    fn field(&self, word: usize, at: u32) -> u64 {
        self.bits[word] >> at & 3
    }

    /// Its memory is to be at random places, whatever the system's mode.
    pub fn random_places(&self) -> bool {
        self.field(0, 16) & 1 != 0 || self.field(0, 20) & 1 != 0
    }

    /// The policies those are: (which, flags). Err: one isn't kept here.
    fn policies(&self) -> Result<alloc::vec::Vec<(usize, u32)>, NtStatus> {
        // Each field's lowest bit is "on". (4 is SEHOP, 32-bit programs'
        // exception chains.)
        let on = [self.bits[0] & 0x1111_1111_1111_1117, self.bits[1] & 0x1111_1111_1111_1111];
        if on[0] & !abi::KEPT[0] != 0 || on[1] & !abi::KEPT[1] != 0 {
            crate::serial_println!("[MITIGATION] a program's to be started with {:#x} {:#x}, not all of which is kept here: refused", self.bits[0], self.bits[1]);
            return Err(status::NOT_SUPPORTED);
        }
        let mut list = alloc::vec::Vec::new();
        let relocate = self.field(0, 8);
        let aslr = if relocate & 1 != 0 { abi::ASLR_FORCE_RELOCATE } else { 0 }
            | if relocate == 3 { abi::ASLR_NO_STRIPPED } else { 0 }
            | if self.field(0, 16) & 1 != 0 { abi::ASLR_BOTTOM_UP } else { 0 }
            | if self.field(0, 20) & 1 != 0 { abi::ASLR_HIGH_ENTROPY } else { 0 };
        let images = (0..3).filter(|i| self.field(0, 52 + 4 * i) & 1 != 0).fold(0, |m, i| m | 1 << i);
        list.extend([(abi::ASLR, aslr), (abi::IMAGE_LOAD, images), (abi::CHILD_PROCESSES, self.no_children as u32)]);
        for (at, policy, flags) in [
            (12, abi::HEAP, 1), (24, abi::STRICT_HANDLES, 3), (28, abi::SYSTEM_CALLS, 1), (32, abi::EXTENSION_POINTS, 1),
            (36, abi::DYNAMIC_CODE, 1), (44, abi::SIGNATURES, 1), (48, abi::FONTS, 1),
        ] {
            if self.field(0, at) & 1 != 0 {
                list.push((policy, flags));
            }
        }
        list.retain(|p| p.1 != 0);
        Ok(list)
    }

    pub fn check(&self) -> Result<(), NtStatus> {
        self.policies().map(|_| ())
    }

    /// On a process that hasn't run yet.
    pub fn apply(&self, proc: &Process) {
        for (policy, flags) in self.policies().unwrap_or_default() {
            proc.mitigations.0[policy].fetch_or(flags, Ordering::AcqRel);
        }
    }
}

// -----| where they hold |-----

/// May `target`'s memory get this protection, by a system call?
pub fn code_allowed(target: &Process, protect: u32) -> Result<(), NtStatus> {
    const EXECUTABLE: u32 = 0xF0;
    if protect & EXECUTABLE != 0 && on(target, abi::DYNAMIC_CODE) {
        crate::security::token::refused(target, "memory that can be run");
        return Err(DYNAMIC_CODE_BLOCKED);
    }
    Ok(())
}

/// The system calls a process has given up.
pub fn call_allowed(proc: &Process, id: u32) -> Result<(), NtStatus> {
    let refused = match id {
        sys::VEIL_CREATE_PROCESS => on(proc, abi::CHILD_PROCESSES),
        // Windows, messages, the pointer, desktops, the clipboard, dragging
        // and drawing: win32k's on Windows. (By range, for those added later.)
        sys::VEIL_USER_CREATE_WINDOW..=sys::VEIL_USER_QUERY | sys::VEIL_USER_REPLY | sys::VEIL_USER_DROP | sys::VEIL_USER_SECURE
        | sys::VEIL_USER_LOOK | sys::VEIL_USER_INFO | sys::VEIL_USER_SURFACE..=sys::VEIL_USER_WAIT | sys::VEIL_USER_SENT
        | sys::VEIL_CLIP_SET | sys::VEIL_CLIP_GET | sys::VEIL_CLIP_PUBLISH | sys::VEIL_CLIP_FORMATS | sys::VEIL_CLIP_READ
        | sys::VEIL_DRAG | sys::VEIL_FILE_PICKER | sys::VEIL_WINSTA | sys::VEIL_GPU3D | sys::VEIL_D3DKMT => on(proc, abi::SYSTEM_CALLS),
        _ => false,
    };
    if refused { Err(status::ACCESS_DENIED) } else { Ok(()) }
}

/// May `proc` make an image section of the file at `path`? One it makes is as
/// good as loading it, for whoever it's given to.
pub fn may_vouch_for(proc: &Process, path: &str) -> bool {
    !on(proc, abi::SIGNATURES) || path.get(..8).is_some_and(|d| d.eq_ignore_ascii_case("/system/"))
}

/// May the calling process load the DLL at `path`? (`vouched`: it has an image
/// section of it.) And one that can't be moved (`stripped`)? The kernel's own
/// loads, for a program it's making, aren't asked about.
pub fn image_allowed(path: &str, stripped: bool, vouched: bool) -> Result<(), NtStatus> {
    let Some(p) = crate::sched::process::syscall_process() else { return Ok(()) };
    if stripped && p.mitigations.get(abi::ASLR) & abi::ASLR_NO_STRIPPED != 0 {
        crate::security::token::refused(p, &alloc::format!("loading {}", path));
        return Err(status::INVALID_IMAGE_FORMAT);
    }
    if vouched || may_vouch_for(p, path) { Ok(()) } else { Err(status::INVALID_IMAGE_HASH) }
}

/// `id` answered that a handle isn't one. Is it an exception, for a program
/// with strict handles? (Not where the answer is about something else: a handle
/// to another kind of object, or a thread that has none.)
pub fn bad_handle(proc: &Process, id: u32, a0: u64, a1: u64) -> bool {
    if !on(proc, abi::STRICT_HANDLES) {
        return false;
    }
    let h = match id {
        sys::NT_CLOSE | sys::NT_READ_FILE | sys::NT_WRITE_FILE | sys::NT_SET_EVENT | sys::NT_RESET_EVENT | sys::NT_WAIT_FOR_SINGLE_OBJECT
        | sys::NT_RELEASE_SEMAPHORE | sys::NT_QUERY_INFORMATION_FILE | sys::NT_SET_INFORMATION_FILE | sys::NT_MAP_VIEW_OF_SECTION | sys::NT_MAP_VIEW_OF_SECTION_EX
        | sys::NT_QUERY_INFORMATION_PROCESS | sys::NT_TERMINATE_PROCESS | sys::NT_RESUME_THREAD | sys::NT_SUSPEND_THREAD => a0,
        sys::NT_DUPLICATE_OBJECT if a0 == nt_abi::CURRENT_PROCESS => a1,
        _ => return false,
    };
    // The pseudo-handles are the last few numbers.
    h != 0 && h < u64::MAX - 16 && crate::nt::process::object(proc, h).is_none()
}
