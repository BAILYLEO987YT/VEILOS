// =============================================================================
// VEILOS: named objects and address waits (WIN32_DESIGN.md, S1)
// =============================================================================
//
// Named objects: one table of (name, kind) -> object, shared by every process.
// An entry holds a reference of its own, and goes once it's the only one left.
//
// Address waits (WaitOnAddress) sleep in the scheduler's address waits
// (sched/futex.rs), as a native app's veil_wait does. Pipes are nt/pipe.rs's.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::KernelObjectRef;
use crate::sched::process::Process;
use crate::security::token::{self, Descriptor, Rights};

const STATUS_OBJECT_NAME_NOT_FOUND: NtStatus = status::OBJECT_NAME_NOT_FOUND;
const STATUS_OBJECT_TYPE_MISMATCH: NtStatus = 0xC000_0024u32 as NtStatus;
const STATUS_TIMEOUT: NtStatus = 0x0000_0102;
const NAME_MAX: usize = 520;
/// The longest whole name, that of the directories it's in included: with what
/// `full_name` puts before it, it fits a UNICODE_STRING (65,534 bytes).
const PATH_MAX: usize = 32_000;
const NAME_TOO_LONG: NtStatus = 0xC000_0106u32 as NtStatus;

/// A NUL-terminated UTF-16 string from the caller.
pub fn read_name(p: u64) -> Option<String> {
    let mut units = Vec::new();
    while units.len() < NAME_MAX {
        let a = p + units.len() as u64 * 2;
        if !ptr_ok(a, 2) {
            return None;
        }
        let u = unsafe { core::ptr::read_unaligned(a as *const u16) };
        if u == 0 {
            return Some(char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect());
        }
        units.push(u);
    }
    None
}

// -----| small questions |-----

/// VEIL_SYSINFO(op, out*, size).
pub fn sys_info(op: u64, out: u64, size: u64) -> NtStatus {
    if !out_ok(out, size as usize) {
        return status::ACCESS_VIOLATION;
    }
    match op {
        0 => {
            fill_random(unsafe { core::slice::from_raw_parts_mut(out as *mut u8, size as usize) });
            status::SUCCESS
        }
        1 if size >= 16 => {
            // What a program can have of it.
            let free = crate::mm::memory::available_frame_count().saturating_sub(crate::mm::memory::left_for_heap()) as u64 * 4096;
            let total = crate::mm::memory::total_frame_count() as u64 * 4096;
            unsafe {
                (out as *mut u64).write_unaligned(total.max(free));
                (out as *mut u64).add(1).write_unaligned(free);
                if size >= 40 {
                    let own = crate::nt::demand::committed_bytes(crate::mm::address_space::active());
                    (out as *mut u64).add(2).write_unaligned(crate::nt::commit::limit());
                    (out as *mut u64).add(3).write_unaligned(crate::nt::commit::committed());
                    (out as *mut u64).add(4).write_unaligned(own);
                }
            }
            status::SUCCESS
        }
        // Missing calls return 0 for this process (VEILOS_MISSING_CALLS=zero).
        2 => match crate::sched::process::PROCESSOR.lock().get_active() {
            Some(p) => {
                p.missing_calls_return_zero.store(true, core::sync::atomic::Ordering::Relaxed);
                status::SUCCESS
            }
            None => status::INVALID_HANDLE,
        },
        // Log this process's system calls (VEILOS_TRACE_SYSCALLS=1).
        3 => match crate::sched::process::PROCESSOR.lock().get_active() {
            Some(p) => {
                p.trace_syscalls.store(true, core::sync::atomic::Ordering::Relaxed);
                status::SUCCESS
            }
            None => status::INVALID_HANDLE,
        },
        // Log only its socket calls and waits (VEILOS_TRACE_NET=1).
        4 => match crate::sched::process::PROCESSOR.lock().get_active() {
            Some(p) => {
                p.trace_net.store(true, core::sync::atomic::Ordering::Relaxed);
                status::SUCCESS
            }
            None => status::INVALID_HANDLE,
        },
        // SYSTEM_POWER_STATUS, as GetSystemPowerStatus gives it (acpi.rs).
        5 if size >= 12 => {
            let s = crate::sys::acpi::status();
            let mut v = [0u8; 12];
            v[0] = s.ac.map_or(1, |on| on as u8);
            v[4..].fill(0xFF);
            match &s.battery {
                Some(b) => {
                    // High above 66%, low below 33%, critical below 5%; charging.
                    v[1] = if b.percent > 66 { 1 } else if b.percent < 5 { 4 } else if b.percent < 33 { 2 } else { 0 };
                    v[1] |= if b.charging { 8 } else { 0 };
                    v[2] = b.percent;
                    if let (true, Some(m)) = (b.discharging, b.minutes) {
                        v[4..8].copy_from_slice(&(m * 60).to_le_bytes());
                    }
                }
                None => (v[1], v[2]) = (128, 255),
            }
            unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out as *mut u8, 12) };
            status::SUCCESS
        }
        // The network adapter.
        7 if size as usize == core::mem::size_of::<nt_abi::net::Adapter>() => {
            let adapter = crate::net::network::adapter();
            unsafe { core::ptr::write_unaligned(out as *mut nt_abi::net::Adapter, adapter) };
            status::SUCCESS
        }
        // The account it runs as, and that one's home.
        6 => {
            let Some(p) = crate::sched::process::PROCESSOR.lock().get_active() else { return status::INVALID_HANDLE };
            let (name, home) = profile_of(p.uid.load(core::sync::atomic::Ordering::Relaxed));
            let text: Vec<u16> = alloc::format!("{}\0{}\0", name, home).encode_utf16().collect();
            if text.len() * 2 > size as usize {
                return 0xC000_0023u32 as NtStatus; // STATUS_BUFFER_TOO_SMALL
            }
            unsafe { core::ptr::copy_nonoverlapping(text.as_ptr() as *const u8, out as *mut u8, text.len() * 2) };
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}

/// An account's name and home folder, as Windows programs see them. Programs
/// started with nobody signed in have the folder all homes are in.
pub fn profile_of(uid: u32) -> (String, String) {
    let db = crate::security::users::USER_DB.lock();
    match db.users.iter().find(|u| u.uid == uid && uid != 0) {
        Some(u) => (u.username.clone(), alloc::format!("C:{}", u.home_dir.replace('/', "\\"))),
        None => (String::from("user"), String::from("C:\\home")),
    }
}

/// Random bytes for ProcessPrng and friends: the kernel's pool (entropy.rs).
fn fill_random(out: &mut [u8]) {
    crate::security::entropy::fill(out);
}

// -----| named objects |-----

/// With each, who may open it (only a sandbox is held to that so far:
/// security/token.rs).
static NAMED: Mutex<BTreeMap<String, (u32, KernelObjectRef, Descriptor)>> = Mutex::new(BTreeMap::new());

/// What the access rights of a kind of object mean.
fn rights_of(kind: u32) -> Rights {
    match kind {
        KIND_SECTION => Rights::SECTION,
        KIND_DIRECTORY | KIND_LINK => Rights::DIRECTORY,
        _ => Rights::SYNC,
    }
}

/// Named objects there are (sys/counters.rs).
pub fn named_count() -> usize { NAMED.lock().len() }

fn still_held(o: &KernelObjectRef) -> bool {
    match o {
        KernelObjectRef::Event(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Semaphore(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Mutex(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Section(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Directory(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Timer(a) => Arc::strong_count(a) > 1,
        KernelObjectRef::Link(a) => Arc::strong_count(a) > 1,
        _ => false,
    }
}

// Kinds in the table (kernel32 uses the first three by number).
pub const KIND_EVENT: u32 = 1;
pub const KIND_MUTEX: u32 = 2;
pub const KIND_SEMAPHORE: u32 = 3;
pub const KIND_SECTION: u32 = 4;
pub const KIND_DIRECTORY: u32 = 5;
pub const KIND_TIMER: u32 = 6;
pub const KIND_LINK: u32 = 7;

const STATUS_OBJECT_NAME_EXISTS: NtStatus = 0x4000_0000;
const STATUS_OBJECT_NAME_COLLISION: NtStatus = 0xC000_0035u32 as NtStatus;
const OBJ_OPENIF: u32 = 0x80;

/// One namespace, one session: Win32's Global\ and Local\, NT's
/// \BaseNamedObjects and each session's, and \Sessions\BNOLINKS\N all lead
/// to the same place. The name without any of them.
pub fn canonical(name: &str) -> String {
    fn strip<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
        (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
    }
    fn digits(s: &str) -> &str {
        s.trim_start_matches(|c: char| c.is_ascii_digit())
    }
    let mut n = name;
    loop {
        let before = n.len();
        if let Some(r) = strip(n, "\\Sessions\\BNOLINKS\\") {
            n = digits(r);
        } else if let Some(r) = strip(n, "\\Sessions\\") {
            let r = digits(r);
            n = strip(r, "\\BaseNamedObjects").unwrap_or(r);
        } else if let Some(r) = strip(n, "\\BaseNamedObjects") {
            n = r;
        } else if let Some(r) = strip(n, "Global\\").or_else(|| strip(n, "Local\\")) {
            n = r;
        }
        n = n.trim_start_matches('\\');
        if n.len() == before {
            return String::from(n);
        }
    }
}

/// A UNICODE_STRING (Length, MaximumLength, Buffer at 8) from the caller.
fn read_unicode_string(us: u64) -> Option<String> {
    if !ptr_ok(us, 16) {
        return None;
    }
    let len = unsafe { core::ptr::read_unaligned(us as *const u16) } as usize / 2;
    let buf = unsafe { core::ptr::read_unaligned((us + 8) as *const u64) };
    if len > NAME_MAX || (len > 0 && !ptr_ok(buf, len * 2)) {
        return None;
    }
    let units = unsafe { crate::arch::usercopy::list::<u16>(buf, len) };
    Some(char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect())
}

/// The name OBJECT_ATTRIBUTES give (ObjectName under RootDirectory, if a
/// directory object), canonical; and its Attributes. None: no name.
pub fn attr_name(proc: &Process, attrs: u64) -> Result<(Option<String>, u32), NtStatus> {
    if attrs == 0 {
        return Ok((None, 0));
    }
    if !ptr_ok(attrs, 48) {
        return Err(status::ACCESS_VIOLATION);
    }
    let (root, name_ptr, flags) = unsafe {
        (
            core::ptr::read_unaligned((attrs + 8) as *const u64),
            core::ptr::read_unaligned((attrs + 16) as *const u64),
            core::ptr::read_unaligned((attrs + 24) as *const u32),
        )
    };
    if name_ptr == 0 {
        return Ok((None, flags));
    }
    let name = read_unicode_string(name_ptr).ok_or(status::ACCESS_VIOLATION)?;
    let full = if root != 0 {
        match crate::nt::process::object(proc, root) {
            Some(KernelObjectRef::Directory(d)) if d.name.is_empty() => name,
            Some(KernelObjectRef::Directory(d)) => alloc::format!("{}\\{}", d.name, name.trim_start_matches('\\')),
            Some(_) => return Err(STATUS_OBJECT_TYPE_MISMATCH),
            None => return Err(status::INVALID_HANDLE),
        }
    } else {
        name
    };
    let whole = own_name(proc, &full);
    if whole.encode_utf16().count() > PATH_MAX {
        return Err(NAME_TOO_LONG);
    }
    Ok((Some(whole), flags))
}

/// `canonical`, for a name `proc` gives: an AppContainer's are its own, but
/// for those it says are global (or whole).
fn own_name(proc: &Process, name: &str) -> String {
    let is_global = ["Global\\", "\\BaseNamedObjects\\Global\\"].iter().any(|p| name.get(..p.len()).is_some_and(|n| n.eq_ignore_ascii_case(p)));
    let c = canonical(name);
    match token::names_of(proc) {
        Some(own) if !c.is_empty() && !is_global && !c.starts_with(&own) => own + &c,
        _ => c,
    }
}

/// Whether its security descriptor lets nobody open it.
fn guarded(o: &KernelObjectRef) -> bool {
    matches!(o, KernelObjectRef::Section(s) if s.guarded)
}

/// Create an object of `kind` (made by `make`), named as `attrs` say. A name
/// in use: with OBJ_OPENIF the object there (STATUS_OBJECT_NAME_EXISTS),
/// otherwise STATUS_OBJECT_NAME_COLLISION.
pub fn create_named(proc: &Process, out: u64, access: u64, attrs: u64, kind: u32, make: impl FnOnce() -> KernelObjectRef) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let (name, flags) = match attr_name(proc, attrs) {
        Ok(n) => n,
        Err(s) => return s,
    };
    // (attr_name has seen that all of `attrs` is there.)
    let descriptor = if attrs == 0 { 0 } else { unsafe { core::ptr::read_unaligned((attrs + 32) as *const u64) } };
    let named = name.as_ref().is_some_and(|n| !n.is_empty());
    let descriptor = match if named { token::descriptor_for_new(proc, descriptor) } else { Ok(Descriptor::default()) } {
        Ok(d) => d,
        Err(s) => return s,
    };
    let mut table = NAMED.lock();
    let (obj, st) = match name {
        Some(name) if !name.is_empty() => {
            table.retain(|_, (_, o, _)| still_held(o));
            match table.get(&name) {
                Some((k, o, d)) if *k == kind && flags & OBJ_OPENIF != 0 => {
                    if guarded(o) {
                        return status::ACCESS_DENIED;
                    }
                    if let Err(s) = token::may_open(proc, d, rights_of(kind), access as u32, &name) {
                        return s;
                    }
                    (o.clone(), STATUS_OBJECT_NAME_EXISTS)
                }
                Some(_) => return STATUS_OBJECT_NAME_COLLISION,
                None => {
                    let o = make();
                    table.insert(name, (kind, o.clone(), descriptor));
                    (o, status::SUCCESS)
                }
            }
        }
        _ => (make(), status::SUCCESS),
    };
    drop(table);
    let h = proc.handles.lock().allocate_ref(obj, access as u32, 0);
    unsafe { (out as *mut u64).write_unaligned(h as u64) };
    if proc.trace_syscalls.load(Ordering::Relaxed) {
        let name = attr_name(proc, attrs).ok().and_then(|(n, _)| n).unwrap_or_default();
        // Who asked: code addresses among the caller's first stack words.
        let rsp = crate::arch::smp::current_syscall_user_rsp();
        let mut trail = String::new();
        // Not for a program with secret memory (sec.secret): its stack may
        // hold copies.
        let words = if proc.vad.lock().has_secret() { 0 } else { 40u64 };
        for i in 0..words {
            let a = rsp + i * 8;
            if !ptr_ok(a, 8) {
                break;
            }
            let v = unsafe { core::ptr::read_unaligned(a as *const u64) };
            if (0x1_0000_0000..0x3_0000_0000).contains(&v) {
                trail.push_str(&alloc::format!(" {:x}", v));
            }
        }
        crate::serial_println!("[OBJ] pid {}: kind {} {:#x} {:?} -> {:#x} from{}", proc.pid, kind, h, name, st as u32, trail);
    }
    st
}

/// NtOpen{Event,Mutant,Semaphore,Section,DirectoryObject}(out*, access, attrs*).
/// The namespace's root directory always exists.
pub fn open_by_attrs(proc: &Process, out: u64, access: u64, attrs: u64, kind: u32) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let name = match attr_name(proc, attrs) {
        Ok((Some(n), _)) => n,
        Ok((None, _)) => return 0xC000_0033u32 as NtStatus, // STATUS_OBJECT_NAME_INVALID
        Err(s) => return s,
    };
    // A device, not a link: how Cygwin finds out that a device exists.
    if kind == KIND_LINK && name.eq_ignore_ascii_case("Device\\Null") {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    let obj = if kind == KIND_DIRECTORY && name.is_empty() {
        KernelObjectRef::Directory(Arc::new(crate::nt::objects::DirectoryObject { name }))
    } else {
        let mut table = NAMED.lock();
        table.retain(|_, (_, o, _)| still_held(o));
        match table.get(&name) {
            None => return STATUS_OBJECT_NAME_NOT_FOUND,
            Some((k, _, _)) if *k != kind => return STATUS_OBJECT_TYPE_MISMATCH,
            Some((_, o, _)) if guarded(o) => return status::ACCESS_DENIED,
            Some((_, o, d)) => match token::may_open(proc, d, rights_of(kind), access as u32, &name) {
                Ok(()) => o.clone(),
                Err(s) => return s,
            },
        }
    };
    let access = if kind == KIND_SECTION { crate::nt::section::map_generic(access as u32) as u64 } else { access };
    let h = proc.handles.lock().allocate_ref(obj, access as u32, 0);
    unsafe { (out as *mut u64).write_unaligned(h as u64) };
    status::SUCCESS
}

/// NtCreateSymbolicLinkObject(out*, access, attrs*, target*).
pub fn create_link(proc: &Process, out: u64, access: u64, attrs: u64, target: u64) -> NtStatus {
    if !ptr_ok(target, 16) {
        return status::ACCESS_VIOLATION;
    }
    let len = unsafe { core::ptr::read_unaligned(target as *const u16) } as usize / 2;
    let buf = unsafe { core::ptr::read_unaligned((target + 8) as *const u64) };
    if len > NAME_MAX || (len > 0 && !ptr_ok(buf, len * 2)) {
        return status::ACCESS_VIOLATION;
    }
    let units = unsafe { crate::arch::usercopy::list::<u16>(buf, len) };
    create_named(proc, out, access, attrs, KIND_LINK, move || {
        KernelObjectRef::Link(Arc::new(crate::nt::objects::LinkObject { target: units }))
    })
}

/// NtQuerySymbolicLinkObject(link, target* (a UNICODE_STRING to fill), length*).
pub fn query_link(proc: &Process, h: u64, target: u64, ret: u64) -> NtStatus {
    let Some(KernelObjectRef::Link(link)) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    if !out_ok(target, 16) {
        return status::ACCESS_VIOLATION;
    }
    let bytes = link.target.len() * 2;
    if out_ok(ret, 4) {
        unsafe { core::ptr::write_unaligned(ret as *mut u32, bytes as u32) };
    }
    let max = unsafe { core::ptr::read_unaligned((target + 2) as *const u16) } as usize;
    let buf = unsafe { core::ptr::read_unaligned((target + 8) as *const u64) };
    if max < bytes || !out_ok(buf, bytes) {
        return status::BUFFER_TOO_SMALL;
    }
    unsafe {
        crate::arch::usercopy::put_list(buf, &link.target);
        core::ptr::write_unaligned(target as *mut u16, bytes as u16);
    }
    status::SUCCESS
}

/// Windows' name for an object kind, as NtQueryDirectoryObject reports it.
fn type_name(kind: u32) -> &'static str {
    match kind {
        KIND_EVENT => "Event",
        KIND_MUTEX => "Mutant",
        KIND_SEMAPHORE => "Semaphore",
        KIND_SECTION => "Section",
        KIND_DIRECTORY => "Directory",
        KIND_TIMER => "Timer",
        KIND_LINK => "SymbolicLink",
        _ => "Unknown",
    }
}

const STATUS_MORE_ENTRIES: NtStatus = 0x0000_0105;
const STATUS_NO_MORE_ENTRIES: NtStatus = 0x8000_001Au32 as NtStatus;

/// NtQueryDirectoryObject(dir, buffer*, length, single, restart, context*,
/// returned*): the named objects directly in `dir`, in name order. The buffer
/// gets OBJECT_DIRECTORY_INFORMATION entries (name and type name, two
/// UNICODE_STRINGs) ending with an empty one, then the strings. `context` is
/// where the next call carries on. (Cygwin lists its processes this way.)
#[allow(clippy::too_many_arguments)]
pub fn query_directory(proc: &Process, h: u64, buf: u64, len: u64, single: u64, restart: u64, context: u64, returned: u64) -> NtStatus {
    let dir = match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Directory(d)) => d,
        Some(_) => return STATUS_OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    if !out_ok(context, 4) || (returned != 0 && !out_ok(returned, 4)) || (len > 0 && !out_ok(buf, len as usize)) {
        return status::ACCESS_VIOLATION;
    }
    let start = if restart as u8 != 0 { 0 } else { (unsafe { core::ptr::read_unaligned(context as *const u32) }) as usize };
    let prefix = if dir.name.is_empty() { String::new() } else { alloc::format!("{}\\", dir.name).to_ascii_lowercase() };
    let entries: Vec<(Vec<u16>, &'static str)> = {
        let mut table = NAMED.lock();
        table.retain(|_, (_, o, _)| still_held(o));
        table
            .iter()
            .filter_map(|(name, (kind, _, _))| {
                let lower = name.to_ascii_lowercase();
                let rest = lower.strip_prefix(prefix.as_str()).map(|_| &name[prefix.len()..])?;
                (!rest.is_empty() && !rest.contains('\\')).then(|| (rest.encode_utf16().collect(), type_name(*kind)))
            })
            .collect()
    };
    let put_len = |n: usize| {
        if returned != 0 {
            unsafe { core::ptr::write_unaligned(returned as *mut u32, n as u32) };
        }
    };
    if start >= entries.len() {
        put_len(0);
        return STATUS_NO_MORE_ENTRIES;
    }
    // How many fit: the entries, an empty one to end them, then the strings.
    let string_bytes = |e: &(Vec<u16>, &str)| (e.0.len() + 1 + e.1.len() + 1) * 2;
    let limit = if single as u8 != 0 { 1 } else { entries.len() - start };
    let mut count = 0;
    let mut strings = 0;
    while count < limit {
        let more = string_bytes(&entries[start + count]);
        if (count + 2) * 32 + strings + more > len as usize {
            break;
        }
        strings += more;
        count += 1;
    }
    if count == 0 {
        put_len(2 * 32 + string_bytes(&entries[start]));
        return status::BUFFER_TOO_SMALL;
    }
    let mut at = buf + (count as u64 + 1) * 32;
    let mut write_string = |entry: u64, units: &[u16]| unsafe {
        let p = at as *mut u16;
        for (i, &u) in units.iter().enumerate() {
            core::ptr::write_unaligned(p.add(i), u);
        }
        core::ptr::write_unaligned(p.add(units.len()), 0);
        core::ptr::write_unaligned(entry as *mut u16, (units.len() * 2) as u16);
        core::ptr::write_unaligned((entry + 2) as *mut u16, (units.len() * 2 + 2) as u16);
        core::ptr::write_unaligned((entry + 4) as *mut u32, 0);
        core::ptr::write_unaligned((entry + 8) as *mut u64, at);
        at += (units.len() as u64 + 1) * 2;
    };
    for (i, (name, kind)) in entries[start..start + count].iter().enumerate() {
        let entry = buf + i as u64 * 32;
        write_string(entry, name);
        let kind: Vec<u16> = kind.encode_utf16().collect();
        write_string(entry + 16, &kind);
    }
    unsafe { core::ptr::write_bytes((buf + count as u64 * 32) as *mut u8, 0, 32) };
    unsafe { core::ptr::write_unaligned(context as *mut u32, (start + count) as u32) };
    put_len((at - buf) as usize);
    if single as u8 == 0 && start + count < entries.len() { STATUS_MORE_ENTRIES } else { status::SUCCESS }
}

/// NtCreateDirectoryObject(out*, access, attrs*).
pub fn create_directory(proc: &Process, out: u64, access: u64, attrs: u64) -> NtStatus {
    let name = match attr_name(proc, attrs) {
        Ok((n, _)) => n.unwrap_or_default(),
        Err(s) => return s,
    };
    create_named(proc, out, access, attrs, KIND_DIRECTORY, move || {
        KernelObjectRef::Directory(Arc::new(crate::nt::objects::DirectoryObject { name }))
    })
}

/// The name `o` goes by, if it has one.
pub fn name_of(o: &KernelObjectRef) -> Option<String> {
    NAMED.lock().iter().find(|(_, (_, held, _))| held.same(o)).map(|(name, _)| name.clone())
}

/// VEIL_NAME_OBJECT(handle, name*, kind, descriptor*): give the object at
/// `handle` a name, and say who may open it.
pub fn name_object(proc: &Process, h: u64, name: u64, kind: u64, descriptor: u64) -> NtStatus {
    let Some(name) = read_name(name).map(|n| own_name(proc, &n)) else { return status::ACCESS_VIOLATION };
    let Some(obj) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    let descriptor = match token::descriptor_for_new(proc, descriptor) {
        Ok(d) => d,
        Err(s) => return s,
    };
    let mut table = NAMED.lock();
    table.retain(|_, (_, o, _)| still_held(o));
    // A sandbox doesn't take a name others may be using.
    if token::confined(proc) && table.contains_key(&name) {
        return STATUS_OBJECT_NAME_COLLISION;
    }
    table.insert(name, (kind as u32, obj, descriptor));
    status::SUCCESS
}

/// VEIL_OPEN_NAMED(name*, kind, out*, access). A name held by another kind of object
/// is STATUS_OBJECT_TYPE_MISMATCH.
pub fn open_named(proc: &Process, name: u64, kind: u64, out: u64, access: u32) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let Some(name) = read_name(name).map(|n| own_name(proc, &n)) else { return status::ACCESS_VIOLATION };
    let found = {
        let mut table = NAMED.lock();
        table.retain(|_, (_, o, _)| still_held(o));
        table.get(&name).cloned()
    };
    match found {
        None => STATUS_OBJECT_NAME_NOT_FOUND,
        Some((k, _, _)) if k != kind as u32 => STATUS_OBJECT_TYPE_MISMATCH,
        Some((k, _, d)) if token::may_open(proc, &d, rights_of(k), access, &name).is_err() => status::ACCESS_DENIED,
        Some((_, obj, _)) => {
            let h = proc.handles.lock().allocate_ref(obj, rights_of(kind as u32).map(access), 0);
            unsafe { (out as *mut u64).write_unaligned(h as u64) };
            status::SUCCESS
        }
    }
}

// -----| NT-style creation, queries and timers |-----

/// NtCreateMutant(out*, access, attrs*, initially_owned).
pub fn create_mutant(proc: &Process, out: u64, access: u64, attrs: u64, owned: u64) -> NtStatus {
    use crate::nt::objects::MutexObject;
    crate::nt::ipc::create_named(proc, out, access, attrs, KIND_MUTEX, || {
        let m = Arc::new(MutexObject::new(None, false));
        if owned as u8 != 0 {
            m.try_acquire(MutexObject::current_owner());
        }
        KernelObjectRef::Mutex(m)
    })
}

/// NtCreateEvent(out*, access, attrs*, type, initial): type 0 notification
/// (manual reset), 1 synchronization.
pub fn create_event(proc: &Process, out: u64, access: u64, attrs: u64, kind: u64, initial: u64) -> NtStatus {
    create_named(proc, out, access, attrs, KIND_EVENT, || {
        KernelObjectRef::Event(Arc::new(crate::nt::objects::EventObject::new(None, kind as u32 == 1, initial as u8 != 0)))
    })
}

/// NtCreateSemaphore(out*, access, attrs*, initial, maximum).
pub fn create_semaphore(proc: &Process, out: u64, access: u64, attrs: u64, initial: i32, max: i32) -> NtStatus {
    if max <= 0 || initial < 0 || initial > max {
        return status::INVALID_PARAMETER;
    }
    create_named(proc, out, access, attrs, KIND_SEMAPHORE, || {
        KernelObjectRef::Semaphore(Arc::new(crate::nt::objects::SemaphoreObject::new(None, initial, max)))
    })
}

/// Write an 8-byte basic-information answer (two i32s) for a query.
fn answer(out: u64, length: u64, ret: u64, a: i32, b: i32) -> NtStatus {
    if length < 8 {
        return 0xC000_0004u32 as NtStatus; // STATUS_INFO_LENGTH_MISMATCH
    }
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    unsafe {
        core::ptr::write_unaligned(out as *mut i32, a);
        core::ptr::write_unaligned((out + 4) as *mut i32, b);
    }
    if out_ok(ret, 4) {
        unsafe { core::ptr::write_unaligned(ret as *mut u32, 8) };
    }
    status::SUCCESS
}

/// NtQueryEvent(h, EventBasicInformation, info*, length, ret*): type, state.
pub fn query_event(proc: &Process, h: u64, class: u64, out: u64, length: u64, ret: u64) -> NtStatus {
    let Some(KernelObjectRef::Event(e)) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    if class != 0 {
        return status::INVALID_INFO_CLASS;
    }
    answer(out, length, ret, e.auto_reset as i32, e.is_signaled() as i32)
}

/// NtQuerySemaphore(h, SemaphoreBasicInformation, info*, length, ret*): count, maximum.
pub fn query_semaphore(proc: &Process, h: u64, class: u64, out: u64, length: u64, ret: u64) -> NtStatus {
    let Some(KernelObjectRef::Semaphore(sem)) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    if class != 0 {
        return status::INVALID_INFO_CLASS;
    }
    answer(out, length, ret, sem.current_count(), sem.max_count)
}

/// NtCreateTimer(out*, access, attrs*, type): 0 notification, 1 synchronization.
pub fn create_timer(proc: &Process, out: u64, access: u64, attrs: u64, kind: u64) -> NtStatus {
    create_named(proc, out, access, attrs, KIND_TIMER, || {
        KernelObjectRef::Timer(Arc::new(crate::nt::objects::TimerObject::new(kind as u32 == 0)))
    })
}

fn timer(proc: &Process, h: u64) -> Option<Arc<crate::nt::objects::TimerObject>> {
    match crate::nt::process::object(proc, h)? {
        KernelObjectRef::Timer(t) => Some(t),
        _ => None,
    }
}

/// NtSetTimer(h, due*, apc, context, resume, period_ms, previous*). Due
/// times in 100 ns units, negative relative, else a FILETIME. APC routines
/// aren't run.
pub fn set_timer(proc: &Process, h: u64, due: u64) -> NtStatus {
    let period = crate::arch::interrupts::syscall_stack_arg(5).unwrap_or(0) as u32 as i32;
    let prev = crate::arch::interrupts::syscall_stack_arg(6).unwrap_or(0);
    let Some(t) = timer(proc, h) else { return status::INVALID_HANDLE };
    if !ptr_ok(due, 8) {
        return status::ACCESS_VIOLATION;
    }
    let d = unsafe { core::ptr::read_unaligned(due as *const i64) };
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    let ms = if d < 0 {
        d.unsigned_abs().div_ceil(10_000)
    } else {
        (d as u64).saturating_sub(crate::nt::kusd::system_time()).div_ceil(10_000)
    };
    let was = t.fired.put(false);
    t.period.store(period.max(0) as u32, Ordering::Release);
    t.due.store((now + ms).max(1), Ordering::Release);
    crate::sched::futex::wake(crate::nt::io::key_of(&t.due), u32::MAX);
    if out_ok(prev, 1) {
        unsafe { *(prev as *mut u8) = was as u8 };
    }
    status::SUCCESS
}

/// NtCancelTimer(h, current*).
pub fn cancel_timer(proc: &Process, h: u64, current: u64) -> NtStatus {
    let Some(t) = timer(proc, h) else { return status::INVALID_HANDLE };
    let was = t.check();
    t.due.store(0, Ordering::Release);
    if out_ok(current, 1) {
        unsafe { *(current as *mut u8) = was as u8 };
    }
    status::SUCCESS
}

/// NtQueryTimer(h, TimerBasicInformation, info*, length, ret*): the time
/// left (100 ns units), and whether it's signalled.
pub fn query_timer(proc: &Process, h: u64, class: u64, out: u64, length: u64, ret: u64) -> NtStatus {
    let Some(t) = timer(proc, h) else { return status::INVALID_HANDLE };
    if class != 0 {
        return status::INVALID_INFO_CLASS;
    }
    if length < 16 {
        return 0xC000_0004u32 as NtStatus;
    }
    if !out_ok(out, 16) {
        return status::ACCESS_VIOLATION;
    }
    let state = t.check();
    let due = t.due.load(Ordering::Acquire);
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    let left = if due > now { (due - now) as i64 * 10_000 } else { 0 };
    unsafe {
        core::ptr::write_unaligned(out as *mut i64, left);
        core::ptr::write_unaligned((out + 8) as *mut u8, state as u8);
    }
    if out_ok(ret, 4) {
        unsafe { core::ptr::write_unaligned(ret as *mut u32, 16) };
    }
    status::SUCCESS
}

/// VEIL_MUTEX(op, a, b). Op 0, create: initially owned, out*. Op 1, release: handle.
pub fn mutex_call(proc: &Process, op: u64, a: u64, b: u64) -> NtStatus {
    use crate::nt::objects::MutexObject;
    match op {
        0 => {
            if !out_ok(b, 8) {
                return status::ACCESS_VIOLATION;
            }
            let m = Arc::new(MutexObject::new(None, false));
            if a != 0 {
                m.try_acquire(MutexObject::current_owner());
            }
            let h = proc.handles.lock().allocate_mutex(m, 0x1F_0001);
            unsafe { (b as *mut u64).write_unaligned(h as u64) };
            status::SUCCESS
        }
        1 => match crate::nt::process::object(proc, a) {
            Some(KernelObjectRef::Mutex(m)) => match m.release(MutexObject::current_owner()) {
                Ok(_) => status::SUCCESS,
                Err(_) => 0xC000_0046u32 as NtStatus, // STATUS_MUTANT_NOT_OWNED
            },
            _ => status::INVALID_HANDLE,
        },
        _ => status::INVALID_PARAMETER,
    }
}

// -----| address waits |-----

/// VEIL_WAIT_ADDRESS(addr, compare*, size, ms; u64::MAX: forever).
pub fn wait_address(proc: &Process, addr: u64, compare: u64, size: u64, ms: u64) -> NtStatus {
    use crate::sched::futex::{self, Waited};
    let size = size as usize;
    if !matches!(size, 1 | 2 | 4 | 8) {
        return status::INVALID_PARAMETER;
    }
    if !ptr_ok(addr, size) || !ptr_ok(compare, size) {
        return status::ACCESS_VIOLATION;
    }
    let mut old = [0u8; 8];
    if !crate::arch::usercopy::read(compare, &mut old[..size]) {
        return status::ACCESS_VIOLATION;
    }
    let same = || {
        let mut now = [0u8; 8];
        crate::arch::usercopy::read(addr, &mut now[..size]).then(|| now == old)
    };
    let until = (ms != u64::MAX).then(|| crate::arch::interrupts::TICKS.load(Ordering::Relaxed).saturating_add(ms));
    let mut note = crate::nt::syscalls::WaitNote::new("WaitOnAddress");
    let key = futex::Key { space: proc.pid, addr };
    loop {
        match futex::wait(key, same, Some(note.until(until))) {
            Err(()) => return status::ACCESS_VIOLATION,
            Ok(Waited::Woken | Waited::Changed) => return status::SUCCESS,
            Ok(Waited::Stopped) => {
                return crate::nt::process::STOPPED;
            }
            Ok(Waited::TimedOut) => {
                if until.is_some_and(|t| crate::arch::interrupts::TICKS.load(Ordering::Relaxed) >= t) {
                    return STATUS_TIMEOUT;
                }
                note.tick();
            }
        }
    }
}

/// VEIL_WAKE_ADDRESS(addr).
pub fn wake_address(proc: &Process, addr: u64) -> NtStatus {
    crate::sched::futex::wake(crate::sched::futex::Key { space: proc.pid, addr }, u32::MAX);
    status::SUCCESS
}
