//! Functions whose arguments a table can't describe, and those that are about
//! the program's own modules, threads and memory.

use crate::api::{call64, Call};
use crate::gate::call32;
use crate::layout::{narrow, sizes, widen, Room};
use crate::{callback, com, message, module, seh, sys, thread};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub type Special = fn(&mut Call) -> u64;

pub fn find(name: &str) -> Option<Special> {
    Some(match name {
        "CreateThread" => |c| thread::create(sa(c.arg(0)).as_ptr(), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5) as *mut u32),
        "ExitThread" => |c| {
            thread::leave();
            unsafe { sys::ExitThread(c.arg(0)) }
        },
        "InitializeCriticalSection" | "InitializeCriticalSectionAndSpinCount" | "InitializeCriticalSectionEx" => |c| {
            let s = c.arg(0) as *mut u32;
            unsafe { [0, u32::MAX, 0, 0, 0, 0].iter().enumerate().for_each(|(i, v)| *s.add(i) = *v) };
            1
        },
        "DeleteCriticalSection" => |_| 0,
        "EnterCriticalSection" => |c| enter(c.arg(0), true),
        "TryEnterCriticalSection" => |c| enter(c.arg(0), false),
        "LeaveCriticalSection" => |c| leave(c.arg(0)),
        "FormatMessageA" | "FormatMessageW" => format_message,
        "GetCommandLineA" => |_| {
            static COPY: AtomicU32 = AtomicU32::new(0);
            copied(&COPY, || unsafe { core::ffi::CStr::from_ptr(sys::GetCommandLineA() as *const i8) }.to_bytes_with_nul().to_vec())
        },
        "GetCommandLineW" => |_| {
            static COPY: AtomicU32 = AtomicU32::new(0);
            copied(&COPY, || {
                let from = unsafe { sys::GetCommandLineW() };
                let n = (0..).take_while(|i| unsafe { *from.add(*i) } != 0).count();
                (0..=n).flat_map(|i| unsafe { *from.add(i) }.to_le_bytes()).collect()
            })
        },
        "GetModuleHandleA" => |c| handle(narrow_text(c.arg(0)), c.arg(0) == 0),
        "GetModuleHandleW" => |c| handle(wide_text(c.arg(0)), c.arg(0) == 0),
        "GetModuleHandleExW" => |c| {
            let h = if c.arg(0) & 4 != 0 {
                let a = c.arg(1);
                module::find(|m| a.wrapping_sub(m.base) < m.size).map_or(0, |m| m.base as u64)
            } else {
                handle(wide_text(c.arg(1)), c.arg(1) == 0)
            };
            unsafe { *(c.arg(2) as *mut u32) = h as u32 };
            (h != 0) as u64
        },
        "LoadLibraryA" => |c| load(narrow_text(c.arg(0)), 0, 0),
        "LoadLibraryW" => |c| load(wide_text(c.arg(0)), 0, 0),
        "LoadLibraryExA" | "LoadLibraryExW" => |c| {
            // (Both forms are given to it: the native function tells them.)
            let wide = unsafe { *(c.arg(0) as *const u8).add(1) } == 0;
            let path = if wide { wide_text(c.arg(0)) } else { narrow_text(c.arg(0)) };
            load(path, c.arg(2), if wide { c.native } else { 0 })
        },
        "FreeLibrary" => |c| module::unload(c.arg(0)) as u64,
        "DisableThreadLibraryCalls" => |_| 1,
        "GetModuleFileNameA" => |c| file_name(c, false),
        "GetModuleFileNameW" => |c| file_name(c, true),
        "GetProcAddress" => |c| {
            let (base, name) = (c.arg(0), c.arg(1));
            let what = if name < 0x1_0000 { Err(name as u16) } else { Ok(unsafe { core::ffi::CStr::from_ptr(name as *const i8) }.to_bytes()) };
            let found = module::find(|m| m.base == if base == 0 { module::main_base() } else { base }).map_or(0, |m| module::export(&m, what));
            if found == 0 {
                let name = match what {
                    Ok(n) => alloc::string::String::from_utf8_lossy(n).into_owned(),
                    Err(n) => alloc::format!("#{n}"),
                };
                let of = module::find(|m| m.base == base).map_or_else(|| alloc::format!("{base:#x}"), |m| m.name);
                crate::say(&alloc::format!("wow64: GetProcAddress({of}, {name}) not found"));
                unsafe { sys::SetLastError(127) };
            }
            found as u64
        },
        "GetSystemInfo" => |c| {
            let mut room: Room = [0; 128];
            let r = call64(c.native, &with(&[room.as_mut_ptr() as u64]), 1);
            narrow("SYSINFO", room.as_mut_ptr() as *mut u8, c.arg(0));
            unsafe {
                *(c.arg(0) as *mut u16) = 0; // an x86 processor
                *(c.arg(0) as *mut u32).add(3) = 0x7FFE_FFFF;
            }
            r
        },
        "IsWow64Process" => |c| {
            unsafe { *(c.arg(1) as *mut u32) = 1 };
            1
        },
        "IsWow64Process2" => |c| {
            unsafe {
                *(c.arg(1) as *mut u16) = 0x14C; // x86, on x64
                if c.arg(2) != 0 {
                    *(c.arg(2) as *mut u16) = 0x8664;
                }
            }
            1
        },
        "RaiseException" => seh::raise,
        "RtlUnwind" => seh::unwind,
        "SetUnhandledExceptionFilter" => seh::set_filter,
        "VirtualQuery" => |c| query(c, 0),
        "VirtualQueryEx" => |c| query(c, 1),
        "InterlockedIncrement" => |c| word(c).fetch_add(1, Ordering::SeqCst).wrapping_add(1) as u64,
        "InterlockedDecrement" => |c| word(c).fetch_sub(1, Ordering::SeqCst).wrapping_sub(1) as u64,
        "InterlockedExchange" => |c| word(c).swap(c.arg(1), Ordering::SeqCst) as u64,
        "InterlockedExchangeAdd" => |c| word(c).fetch_add(c.arg(1), Ordering::SeqCst) as u64,
        "InterlockedCompareExchange" => |c| word(c).compare_exchange(c.arg(2), c.arg(1), Ordering::SeqCst, Ordering::SeqCst).unwrap_or_else(|v| v) as u64,
        "CallWindowProcA" | "CallWindowProcW" => |c| {
            let f = callback::unwrap(c.arg(0) as u64);
            if !callback::is_native(f) {
                return call32(f, &[c.arg(1), c.arg(2), c.arg(3), c.arg(4)]);
            }
            let (hwnd, m) = (c.wide(1), c.arg(2));
            message::from_program(hwnd, Some(f), m, c.arg(3), c.arg(4), |wp, lp| call64(c.native, &with(&[f as u64, hwnd, m as u64, wp, lp]), 5))
        },
        "SendDlgItemMessageA" | "SendDlgItemMessageW" => |c| {
            let (dlg, id, m) = (c.wide(0), c.wide(1), c.arg(2));
            let hwnd = unsafe { sys::GetDlgItem(dlg, id as i32) };
            message::from_program(hwnd, None, m, c.arg(3), c.arg(4), |wp, lp| call64(c.native, &with(&[dlg, id, m as u64, wp, lp]), 5))
        },
        "GetWindowLongA" => |c| window_long(c, false, None),
        "GetWindowLongW" => |c| window_long(c, true, None),
        "SetWindowLongA" => |c| window_long(c, false, Some(c.arg(2))),
        "SetWindowLongW" => |c| window_long(c, true, Some(c.arg(2))),
        "GetClassLongA" | "GetClassLongW" => |c| callback::unwrap(unsafe { sys::GetClassLongPtrW(c.wide(0), c.arg(1) as i32) }) as u64,
        "SetClassLongA" | "SetClassLongW" => |c| {
            let i = c.arg(1) as i32;
            let v = if i == -24 { callback::wrap(c.arg(2), b'w') } else { c.wide(2) };
            callback::unwrap(unsafe { sys::SetClassLongPtrW(c.wide(0), i, v) }) as u64
        },
        "SetWindowsHookExA" | "SetWindowsHookExW" => |c| {
            let f = callback::wrap(c.arg(1), if c.arg(0) == 3 { b'g' } else { b'3' });
            call64(c.native, &with(&[c.wide(0), f, c.wide(2), c.wide(3)]), 4)
        },
        "GetKeyboardLayoutList" => |c| {
            let mut list = [0u64; 64];
            let n = c.arg(0).min(64);
            let got = call64(c.native, &with(&[n as u64, if n == 0 { 0 } else { list.as_mut_ptr() as u64 }]), 2);
            for i in 0..(got as u32).min(n) as usize {
                unsafe { *(c.arg(1) as *mut u32).add(i) = list[i] as u32 };
            }
            got
        },
        "MsgWaitForMultipleObjects" => |c| wait(c, &[c.arg(2) as u64, c.arg(3) as u64, c.arg(4) as u64]),
        "MsgWaitForMultipleObjectsEx" => |c| wait(c, &[c.arg(2) as u64, c.arg(3) as u64, c.arg(4) as u64]),
        "wsprintfA" => |c| print_narrow(c, unsafe { c.args.add(2) }),
        "wvsprintfA" => |c| print_narrow(c, c.arg(2) as *const u32),
        "wsprintfW" => |c| print_wide(c, unsafe { c.args.add(2) }),
        "wvsprintfW" => |c| print_wide(c, c.arg(2) as *const u32),
        "LoadStringW" => |c| {
            // No room given: where to put the text's address.
            let mut at = 0u64;
            let asks = c.arg(3) == 0 && c.arg(2) != 0;
            let r = call64(c.native, &with(&[if c.arg(0) == 0 { module::main_base() as u64 } else { c.wide(0) }, c.arg(1) as u64, if asks { &raw mut at as u64 } else { c.arg(2) as u64 }, c.wide(3)]), 4);
            if asks && r as u32 != 0 {
                unsafe { *(c.arg(2) as *mut u32) = at as u32 };
            }
            r
        },
        "GetObjectA" | "GetObjectW" => object,
        "GetTokenInformation" => token,
        "InitializeSecurityDescriptor" => |c| {
            unsafe {
                core::ptr::write_bytes(c.arg(0) as *mut u8, 0, 20);
                *(c.arg(0) as *mut u8) = 1;
            }
            1
        },
        "SetSecurityDescriptorDacl" => |c| {
            let sd = c.arg(0);
            unsafe {
                let control = (sd + 2) as *mut u16;
                *control = *control & !0xC | if c.arg(1) != 0 { 4 } else { 0 } | if c.arg(3) != 0 { 8 } else { 0 };
                *(sd as *mut u32).add(4) = c.arg(2);
            }
            1
        },
        "CommandLineToArgvW" => |c| {
            // The native one's array of pointers, then its strings: the
            // pointers can be made smaller where they are.
            let list = call64(c.native, &with(&[c.wide(0), c.wide(1)]), 2);
            if list != 0 {
                for i in 0..=unsafe { *(c.arg(1) as *const u32) } as u64 {
                    unsafe { *((list + i * 4) as *mut u32) = *((list + i * 8) as *const u64) as u32 };
                }
            }
            list
        },
        "CoCreateInstance" => com::create,
        "VariantInit" => |c| {
            unsafe { *(c.arg(0) as *mut u64) = 0 };
            0
        },
        "VariantClear" => |c| {
            let mut v = variant(c.arg(0));
            let r = call64(c.native, &with(&[v.as_mut_ptr() as u64]), 1);
            put_variant(&v, c.arg(0));
            r
        },
        "VariantCopy" | "VariantCopyInd" | "VariantChangeType" | "VariantChangeTypeEx" => |c| {
            let (mut to, mut from) = (variant(c.arg(0)), variant(c.arg(1)));
            let r = call64(c.native, &with(&[to.as_mut_ptr() as u64, from.as_mut_ptr() as u64, c.arg(2) as u64, c.arg(3) as u64, c.arg(4) as u64]), 5);
            put_variant(&to, c.arg(0));
            r
        },
        "NtOpenFile" | "NtCreateFile" => |c| {
            // (handle, access, OBJECT_ATTRIBUTES with a UNICODE_STRING, status, ...)
            let mut rooms: [Room; 3] = [[0; 128]; 3];
            let [attributes, name, status] = &mut rooms;
            widen("OA", c.arg(2), attributes.as_mut_ptr() as *mut u8);
            if attributes[2] != 0 {
                widen("UNICODE_STRING", attributes[2] as u32, name.as_mut_ptr() as *mut u8);
                attributes[2] = name.as_ptr() as u64;
            }
            let mut handle = 0u64;
            let mut a = [&raw mut handle as u64, c.wide(1), attributes.as_ptr() as u64, status.as_mut_ptr() as u64, 0, 0, 0, 0, 0, 0, 0];
            let n = c.regs.pop as usize / 4;
            (4..n).for_each(|i| a[i] = c.wide(i));
            let r = call64(c.native, &with(&a), n);
            unsafe { *(c.arg(0) as *mut u32) = handle as u32 };
            narrow("IOSB", status.as_mut_ptr() as *mut u8, c.arg(3));
            r
        },
        "RtlCaptureContext" => |c| {
            seh::capture(c);
            0
        },
        // SLIST_HEADER: the first entry, how many (16 bits), and a number that
        // changes with each change.
        "InitializeSListHead" => |c| {
            list(c).store(0, Ordering::SeqCst);
            0
        },
        "InterlockedPushEntrySList" => |c| {
            let entry = c.arg(1);
            list(c).fetch_update(Ordering::SeqCst, Ordering::SeqCst, |old| {
                unsafe { *(entry as *mut u32) = old as u32 };
                Some(entry as u64 | ((old >> 32) as u32).wrapping_add(0x1_0001) as u64 * (1 << 32))
            }).unwrap_or(0) as u32 as u64
        },
        "InterlockedFlushSList" => |c| list(c).fetch_and(0xFFFF_0000_0000_0000, Ordering::SeqCst) as u32 as u64,
        _ => return crate::crt::find(name),
    })
}

fn list<'a>(c: &Call) -> &'a AtomicU64 {
    unsafe { &*(c.arg(0) as *const AtomicU64) }
}

pub fn with(a: &[u64]) -> [u64; 20] {
    let mut all = [0; 20];
    all[..a.len()].copy_from_slice(a);
    all
}

fn word<'a>(c: &Call) -> &'a AtomicU32 {
    unsafe { &*(c.arg(0) as *const AtomicU32) }
}

fn sa(p: u32) -> Vec<u8> {
    let mut room = alloc::vec![0u8; 24];
    if p != 0 {
        widen("SA", p, room.as_mut_ptr());
    } else {
        room[0] = 24;
    }
    room
}

/// Text that the native function has up high, once more in low memory.
fn copied(place: &AtomicU32, make: impl FnOnce() -> Vec<u8>) -> u64 {
    if place.load(Ordering::Acquire) == 0 {
        // (Aligned for either kind of character.)
        let text = make();
        let at = thread::alloc(text.len(), 4);
        unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len()) };
        let _ = place.compare_exchange(0, at, Ordering::AcqRel, Ordering::Relaxed);
    }
    place.load(Ordering::Acquire) as u64
}

// -----| CRITICAL_SECTION32: debug, lock count, depth, owner, state, spin |-----
//
// Its fourth field, a semaphore elsewhere, is what's waited for here: 0 free,
// 1 held, 2 held and maybe waited for.

fn enter(s: u32, wait: bool) -> u64 {
    let me = unsafe { sys::GetCurrentThreadId() };
    unsafe {
        let p = s as *mut u32;
        if (*p.add(3)) == me {
            *p.add(2) += 1;
            return 1;
        }
        let state = &*(p.add(4) as *const AtomicU32);
        if state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            if !wait {
                return 0;
            }
            while state.swap(2, Ordering::Acquire) != 0 {
                sys::WaitOnAddress(p.add(4), &2, 4, u32::MAX);
            }
        }
        *p.add(3) = me;
        *p.add(2) = 1;
        *p.add(1) = 0;
    }
    1
}

fn leave(s: u32) -> u64 {
    unsafe {
        let p = s as *mut u32;
        *p.add(2) -= 1;
        if *p.add(2) == 0 {
            *p.add(3) = 0;
            *p.add(1) = u32::MAX;
            if (*(p.add(4) as *const AtomicU32)).swap(0, Ordering::Release) == 2 {
                sys::WakeByAddressSingle(p.add(4));
            }
        }
    }
    0
}

// -----| modules |-----

fn wide_text(p: u32) -> Vec<u16> {
    if p == 0 {
        return alloc::vec![0];
    }
    let p = p as *const u16;
    let n = (0..).take_while(|i| unsafe { p.add(*i).read_unaligned() } != 0).count();
    (0..=n).map(|i| unsafe { p.add(i).read_unaligned() }).collect()
}

fn narrow_text(p: u32) -> Vec<u16> {
    if p == 0 {
        return alloc::vec![0];
    }
    unsafe {
        let n = sys::MultiByteToWideChar(0, 0, p as *const u8, -1, core::ptr::null_mut(), 0);
        let mut out = alloc::vec![0u16; n.max(1) as usize];
        sys::MultiByteToWideChar(0, 0, p as *const u8, -1, out.as_mut_ptr(), n);
        out
    }
}

fn handle(name: Vec<u16>, main: bool) -> u64 {
    if main {
        return module::main_base() as u64;
    }
    match module::loaded(&name) {
        Some(m) => m.base as u64,
        None => {
            unsafe { sys::SetLastError(126) };
            0
        }
    }
}

fn load(path: Vec<u16>, flags: u32, native: u64) -> u64 {
    // As data only (LOAD_LIBRARY_AS_DATAFILE and the like): the native loader's
    // handle does for the resource functions.
    if flags & 0x62 != 0 && native != 0 {
        return call64(native, &with(&[path.as_ptr() as u64, 0, flags as u64]), 3);
    }
    match module::load(&path) {
        Ok(base) => base as u64,
        Err(e) => {
            unsafe { sys::SetLastError(e) };
            0
        }
    }
}

fn file_name(c: &mut Call, wide: bool) -> u64 {
    let h = if c.arg(0) == 0 { module::main_base() } else { c.arg(0) };
    let Some(m) = module::find(|m| m.base == h) else {
        unsafe { sys::SetLastError(6) };
        return 0;
    };
    let (out, room) = (c.arg(1), c.arg(2) as usize);
    if room == 0 {
        return 0;
    }
    let len = if wide {
        let n = m.path.len().min(room);
        unsafe {
            core::ptr::copy_nonoverlapping(m.path.as_ptr(), out as *mut u16, n);
            *(out as *mut u16).add(n - 1) = 0;
        }
        m.path.len()
    } else {
        let mut text = [0u8; 1024];
        let n = unsafe { sys::WideCharToMultiByte(0, 0, m.path.as_ptr(), -1, text.as_mut_ptr(), 1024, 0, 0) }.max(1) as usize;
        let k = n.min(room);
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), out as *mut u8, k);
            *(out as *mut u8).add(k - 1) = 0;
        }
        n
    };
    if len > room {
        unsafe { sys::SetLastError(122) };
        return room as u64;
    }
    unsafe { sys::SetLastError(0) };
    len as u64 - 1
}

// -----| the rest |-----

fn format_message(c: &mut Call) -> u64 {
    const ALLOCATE: u32 = 0x100;
    const ARRAY: u32 = 0x2000;
    let flags = c.arg(0);
    let mut inserts = [0u64; 16];
    let list = c.arg(6);
    if list != 0 {
        // An array, or a va_list*: the same once it's followed.
        let from = if flags & ARRAY != 0 { list } else { unsafe { *(list as *const u32) } } as *const i32;
        for (i, v) in inserts.iter_mut().enumerate() {
            *v = unsafe { *from.add(i) } as i64 as u64;
        }
    }
    let mut made = 0u64;
    let out = if flags & ALLOCATE != 0 { &raw mut made as u64 } else { c.wide(4) };
    let a = [(flags | if list != 0 { ARRAY } else { 0 }) as u64, c.wide(1), c.arg(2) as u64, c.arg(3) as u64, out, c.arg(5) as u64, if list != 0 { inserts.as_ptr() as u64 } else { 0 }];
    let r = call64(c.native, &with(&a), 7);
    if flags & ALLOCATE != 0 {
        unsafe { *(c.arg(4) as *mut u32) = made as u32 };
    }
    r
}

fn query(c: &mut Call, first: usize) -> u64 {
    if c.arg(first + 2) < 28 {
        unsafe { sys::SetLastError(24) };
        return 0;
    }
    let mut room: Room = [0; 128];
    let mut a = [0u64; 4];
    a[0] = c.wide(0);
    a[first] = c.arg(first) as u64;
    a[first + 1] = room.as_mut_ptr() as u64;
    a[first + 2] = 48;
    if call64(c.native, &with(&a), 4) == 0 {
        return 0;
    }
    // Free memory goes on past what the program can have.
    room[3] = room[3].min(0x8000_0000 - room[0].min(0x7FFF_0000));
    narrow("MBI", room.as_mut_ptr() as *mut u8, c.arg(first + 1));
    28
}

fn window_long(c: &mut Call, wide: bool, value: Option<u32>) -> u64 {
    let (hwnd, index) = (c.wide(0), c.arg(1) as i32);
    let mut name = [0u8; 16];
    let dialog = index >= 0 && {
        let n = unsafe { sys::GetClassNameA(hwnd, name.as_mut_ptr(), 16) };
        &name[..n.clamp(0, 16) as usize] == b"#32770"
    };
    // DWL_MSGRESULT, DWL_DLGPROC and DWL_USER are twice as wide in a 64-bit
    // dialog, and what follows them comes later.
    let index = if dialog {
        match index {
            0 | 4 | 8 => index * 2,
            _ => index + 24,
        }
    } else {
        index
    };
    let procedure = index == -4 || dialog && index == 8;
    unsafe {
        if index >= 0 && !(dialog && index <= 16) {
            return match value {
                None => sys::GetWindowLongW(hwnd, index) as u64,
                Some(v) => sys::SetWindowLongW(hwnd, index, v) as u64,
            };
        }
        let old = match value {
            None if wide => sys::GetWindowLongPtrW(hwnd, index),
            None => sys::GetWindowLongPtrA(hwnd, index),
            Some(v) => {
                let v = if index == -4 { callback::wrap(v, if wide { b'w' } else { b'a' }) } else if procedure { callback::wrap(v, b't') } else { v as i32 as i64 as u64 };
                if wide { sys::SetWindowLongPtrW(hwnd, index, v) } else { sys::SetWindowLongPtrA(hwnd, index, v) }
            }
        };
        if procedure { callback::unwrap(old) as u64 } else { old as u32 as u64 }
    }
}

fn wait(c: &mut Call, rest: &[u64; 3]) -> u64 {
    let n = c.arg(0).min(64) as usize;
    let handles: Vec<u64> = (0..n).map(|i| unsafe { *(c.arg(1) as *const i32).add(i) } as i64 as u64).collect();
    call64(c.native, &with(&[n as u64, handles.as_ptr() as u64, rest[0], rest[1], rest[2]]), 5)
}

fn print_narrow(c: &mut Call, args: *const u32) -> u64 {
    let fmt = unsafe { core::ffi::CStr::from_ptr(c.arg(1) as *const i8) }.to_bytes();
    let a = variable(fmt.iter().map(|c| *c as u16), args);
    unsafe { sys::wvsprintfA(c.arg(0) as *mut u8, c.arg(1) as *const u8, a.as_ptr()) as u32 as u64 }
}

fn print_wide(c: &mut Call, args: *const u32) -> u64 {
    let fmt = c.arg(1) as *const u16;
    let a = variable((0..).map(|i| unsafe { *fmt.add(i) }).take_while(|c| *c != 0), args);
    unsafe { sys::wvsprintfW(c.arg(0) as *mut u16, fmt, a.as_ptr()) as u32 as u64 }
}

/// A printf's arguments as 32-bit code has them in a row, each in the 8 bytes that
/// 64-bit code gives it.
pub fn variable(fmt: impl Iterator<Item = u16>, args: *const u32) -> Vec<u64> {
    let arg = |n: usize| unsafe { *args.add(n) };
    let fmt: Vec<u8> = fmt.map(|c| c.min(255) as u8).collect();
    let mut out = Vec::new();
    let (mut i, mut at) = (0, 0);
    while i < fmt.len() {
        i += 1;
        if fmt[i - 1] != b'%' {
            continue;
        }
        let mut long = 0;
        while i < fmt.len() {
            let ch = fmt[i];
            i += 1;
            match ch {
                b'*' => {
                    out.push(arg(at) as i32 as i64 as u64);
                    at += 1;
                }
                b'-' | b'+' | b' ' | b'#' | b'.' | b'0'..=b'9' | b'h' | b'w' | b'z' | b't' | b'L' => {}
                b'j' => long = 2,
                b'l' => long += 1,
                b'I' if fmt[i..].starts_with(b"64") => {
                    long = 2;
                    i += 2;
                }
                b'I' if fmt[i..].starts_with(b"32") => i += 2,
                b'I' => {}
                b'%' => break,
                _ => {
                    let two = long >= 2 && matches!(ch, b'd' | b'i' | b'u' | b'o' | b'x' | b'X') || matches!(ch, b'a' | b'A' | b'e'..=b'g' | b'E'..=b'G');
                    out.push(if two { arg(at) as u64 | (arg(at + 1) as u64) << 32 } else { arg(at) as i32 as i64 as u64 });
                    at += if two { 2 } else { 1 };
                    break;
                }
            }
        }
    }
    out.push(0);
    out
}

fn object(c: &mut Call) -> u64 {
    let (h, n, out) = (c.wide(0), c.arg(1), c.arg(2));
    let name = match unsafe { sys::GetObjectType(h) } {
        2 => "LOGBRUSH",
        7 if n == 84 => "DIBSECTION",
        7 => "BITMAP",
        _ => return call64(c.native, &with(&[h, n as u64, out as u64]), 3),
    };
    let (small, large) = sizes(crate::layout::layout(name));
    if out == 0 {
        return small as u64;
    }
    if (n as usize) < small {
        return 0;
    }
    let mut room: Room = [0; 128];
    let got = call64(c.native, &with(&[h, large as u64, room.as_mut_ptr() as u64]), 3);
    if got as u32 == 0 {
        return 0;
    }
    if name == "DIBSECTION" && (got as usize) < large {
        narrow("BITMAP", room.as_mut_ptr() as *mut u8, out);
        return 24;
    }
    narrow(name, room.as_mut_ptr() as *mut u8, out);
    small as u64
}

fn token(c: &mut Call) -> u64 {
    let (class, out, room, need) = (c.arg(1), c.arg(2), c.arg(3), c.arg(4) as *mut u32);
    // Those with pointers: user, groups, owner, primary group, default DACL,
    // linked token, integrity level.
    if !matches!(class, 1 | 2 | 4 | 5 | 6 | 19 | 25) {
        return call64(c.native, &with(&[c.wide(0), class as u64, out as u64, room as u64, need as u64]), 5);
    }
    let mut full = 0u32;
    let mut data = alloc::vec![0u64; 1024];
    let at = data.as_mut_ptr() as u64;
    if call64(c.native, &with(&[c.wide(0), class as u64, at, 8192, &raw mut full as u64]), 5) as u32 == 0 {
        return 0;
    }
    // The fixed part, then the SIDs and ACL it points at, each as long as it
    // says it is.
    let entries = match class {
        2 => data[0] as u32 as usize,
        _ => 1,
    };
    let mut small: Vec<u8> = Vec::new();
    let (first, step, from) = match class {
        2 => (4, 8, 8),
        1 | 25 => (0, 8, 0),
        _ => (0, 4, 0),
    };
    small.resize(first + entries * step, 0);
    if class == 2 {
        small[..4].copy_from_slice(&(entries as u32).to_le_bytes());
    }
    for i in 0..entries {
        let wide_step = if step == 8 { 16 } else { 8 };
        let e = at + from + (i * wide_step) as u64;
        let p = unsafe { *(e as *const u64) };
        let place = first + i * step;
        if class == 19 || p == 0 {
            small[place..place + 4].copy_from_slice(&(p as u32).to_le_bytes());
            continue;
        }
        let len = unsafe { if class == 6 { *((p + 2) as *const u16) as usize } else { 8 + *((p + 1) as *const u8) as usize * 4 } };
        let to = out as usize + small.len();
        small[place..place + 4].copy_from_slice(&(to as u32).to_le_bytes());
        if step == 8 {
            small[place + 4..place + 8].copy_from_slice(&unsafe { *((e + 8) as *const u32) }.to_le_bytes());
        }
        small.extend_from_slice(unsafe { core::slice::from_raw_parts(p as *const u8, len) });
    }
    if !need.is_null() {
        unsafe { *need = small.len() as u32 };
    }
    if (room as usize) < small.len() || out == 0 {
        unsafe { sys::SetLastError(122) };
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(small.as_ptr(), out as *mut u8, small.len()) };
    1
}

/// VARIANT: 16 bytes in 32-bit code, 24 in 64-bit.
fn variant(p: u32) -> [u64; 3] {
    if p == 0 {
        return [0; 3];
    }
    let (kind, value) = unsafe { ((p as *const u64).read_unaligned(), (p as *const u64).add(1).read_unaligned()) };
    let pointer = matches!(kind as u16, 8 | 9 | 13) || kind as u16 & 0x6000 != 0;
    [kind, if pointer { value as u32 as u64 } else { value }, 0]
}

fn put_variant(v: &[u64; 3], p: u32) {
    unsafe {
        (p as *mut u64).write_unaligned(v[0]);
        (p as *mut u64).add(1).write_unaligned(v[1]);
    }
}
