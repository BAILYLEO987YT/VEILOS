//! Windows' functions as the program calls them.
//!
//! `table.rs` says of each what its arguments are, in words with a space
//! between: a number is that many plain ones (a DWORD, pointer or handle:
//! sign-extended, as Windows does), `<X`, `>X` and `=X` point at a structure of
//! layout X that the function reads, fills in, or both, `>h` and `=h` at a
//! handle or pointer, `#h` at as many handles as the first argument says, `q` is
//! 64 bits by value, `I` a module (0 is the program, not wow64.exe), `M` a window message with its parameters (after its
//! window), `Pk` a function to be called back (callback.rs), `zX` the size of
//! X. `:q` first: the result has 64 bits. `:c` first: the caller takes the
//! arguments off the stack. `!n` is one of special.rs's, with n arguments, and
//! `=n:value` one that only answers `value`.
//!
//! A function that isn't in the table can't be called: an import of one ends
//! the program if it's used, with its name in the log, and GetProcAddress
//! doesn't find it.

use crate::gate::{stub, Regs, STUBS};
use crate::layout::{narrow, sizes, widen, Room};
use crate::rt::Lock;
use crate::{callback, com, message, special, sys};
use alloc::string::String;
use alloc::vec::Vec;

pub struct Call<'a> {
    pub args: *mut u32,
    pub regs: &'a mut Regs,
    pub native: u64,
}

impl Call<'_> {
    pub fn arg(&self, n: usize) -> u32 {
        unsafe { *self.args.add(n) }
    }
    pub fn wide(&self, n: usize) -> u64 {
        self.arg(n) as i32 as i64 as u64
    }
}

#[derive(Clone, Copy)]
pub enum Entry {
    /// Not used yet.
    None,
    Function { spec: &'static str, native: u64, special: Option<special::Special> },
    /// Method `slot` of an interface (com.rs).
    Method { spec: &'static str, slot: u16 },
    Missing(u32),
}

struct Entries {
    /// By stub.
    all: [Entry; STUBS],
    /// Which names have one.
    names: Vec<(&'static str, &'static str, u32)>,
    missing: Vec<String>,
    len: usize,
}

static ENTRIES: Lock<Entries> = Lock::new(Entries { all: [Entry::None; STUBS], names: Vec::new(), missing: Vec::new(), len: 0 });

fn new_stub(e: &mut Entries, entry: Entry) -> u32 {
    if e.len == STUBS {
        crate::fail("wow64: out of stubs");
    }
    e.all[e.len] = entry;
    e.len += 1;
    stub(e.len - 1)
}

pub fn method(spec: &'static str, slot: u16) -> u32 {
    new_stub(&mut ENTRIES.lock(), Entry::Method { spec, slot })
}

/// A stub that ends the program and says what's missing.
pub fn missing(name: &str) -> u32 {
    let mut e = ENTRIES.lock();
    let n = e.missing.len() as u32;
    e.missing.push(name.into());
    new_stub(&mut e, Entry::Missing(n))
}

/// Is `name` one of Windows' DLLs this knows? Its name in the table.
pub fn has_dll(name: &str) -> Option<&'static str> {
    let name = if name.starts_with("api-ms-win-crt") { "ucrtbase.dll" } else if name.starts_with("api-ms-win-") || name == "kernelbase.dll" {
        "kernel32.dll"
    } else if name == "shfolder.dll" {
        "shell32.dll"
    } else {
        name
    };
    crate::table::DLLS.iter().copied().find(|d| *d == name)
}

fn full_name(d: &str) -> &'static str {
    crate::table::DLLS.iter().copied().find(|f| f.len() == d.len() + 4 && f.starts_with(d)).unwrap_or("kernel32.dll")
}

/// (DLL, function, spec).
fn lines() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    crate::table::TABLE.lines().filter_map(|l| {
        let (dll, rest) = l.split_once(' ')?;
        let (name, spec) = rest.split_once(' ').unwrap_or((rest, ""));
        Some((dll, name, spec))
    })
}

/// The program's address for a function of Windows' `dll`; 0: none.
pub fn export(dll: &str, name: Result<&[u8], u16>) -> u32 {
    let short = &dll[..dll.len() - 4];
    let name: &[u8] = match name {
        Ok(n) => n,
        Err(n) => match crate::table::ORDINALS.iter().find(|o| o.0 == short && o.1 == n) {
            Some(o) => o.2.as_bytes(),
            None => return 0,
        },
    };
    if let Some(e) = ENTRIES.lock().names.iter().find(|e| e.0 == short && e.1.as_bytes() == name) {
        return e.2;
    }
    let Some((dll, name, spec)) = lines().find(|l| l.0 == short && l.1.as_bytes() == name) else { return 0 };
    let mut native = 0;
    let mut call = None;
    if spec.starts_with('!') {
        call = special::find(name);
        if call.is_none() {
            return 0;
        }
    }
    if !spec.starts_with("=") || spec.as_bytes().get(1).is_some_and(|c| !c.is_ascii_digit()) {
        let mut n = String::from(full_name(dll));
        n.push('\0');
        // (The C runtime's own names for its heap's functions.)
        let mut f = String::from(name.strip_prefix('_').and_then(|n| n.strip_suffix("_base")).unwrap_or(name));
        f.push('\0');
        native = unsafe { sys::GetProcAddress(sys::LoadLibraryA(n.as_ptr()), f.as_ptr()) };
        if native == 0 && call.is_none() {
            return 0;
        }
    }
    let mut e = ENTRIES.lock();
    let at = new_stub(&mut e, Entry::Function { spec, native, special: call });
    e.names.push((dll, name, at));
    at
}

/// The program called stub `n` (gate.rs), with its arguments at `args`.
pub unsafe extern "C" fn dispatch(n: u32, args: *mut u32, regs: &mut Regs) -> u64 {
    let entry = ENTRIES.lock().all[n as usize];
    #[cfg(feature = "trace")]
    trace(n, args, regs);
    match entry {
        Entry::Function { spec, native, special } => match special {
            Some(f) => {
                regs.pop = number(&spec.as_bytes()[1..]).0 * 4;
                f(&mut Call { args, regs, native })
            }
            None => by_spec(native, spec, args, regs, None),
        },
        Entry::Method { spec, slot } => com::method(spec, slot, args, regs),
        Entry::Missing(n) => {
            let name = ENTRIES.lock().missing[n as usize].clone();
            crate::fail(&alloc::format!("It uses a Windows function that VEILOS doesn't have for 32-bit programs yet: {name}"))
        }
        Entry::None => crate::fail("wow64: a call of nothing"),
    }
}

/// Every call, in the log (`--features trace`).
#[cfg(feature = "trace")]
fn trace(n: u32, args: *const u32, regs: &Regs) {
    let name = ENTRIES.lock().names.iter().find(|e| e.2 == stub(n as usize)).map_or("?", |e| e.1);
    let a = |i: usize| unsafe { *args.add(i) };
    crate::say(&alloc::format!("{:x} {name} {:x} {:x} {:x} {:x}", unsafe { *(regs.esp as *const u32) }, a(0), a(1), a(2), a(3)));
}

fn number(b: &[u8]) -> (u32, usize) {
    let n = b.iter().take_while(|c| c.is_ascii_digit()).count();
    (b[..n].iter().fold(0, |v, c| v * 10 + (c - b'0') as u32), n)
}

const MAX: usize = 20;

pub fn call64(f: u64, a: &[u64; MAX], n: usize) -> u64 {
    type F4 = unsafe extern "system" fn(u64, u64, u64, u64) -> u64;
    type F8 = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
    type F20 = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
    unsafe {
        match n {
            0..=4 => core::mem::transmute::<u64, F4>(f)(a[0], a[1], a[2], a[3]),
            5..=8 => core::mem::transmute::<u64, F8>(f)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]),
            _ => core::mem::transmute::<u64, F20>(f)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19]),
        }
    }
}

/// Call `native` as `spec` says. `this`: a method's object.
pub fn by_spec(native: u64, spec: &str, args: *const u32, regs: &mut Regs, this: Option<u64>) -> u64 {
    if let Some(rest) = spec.strip_prefix('=') {
        let (n, used) = number(rest.as_bytes());
        if used > 0 {
            regs.pop = n * 4;
            let value = &rest[used + 1..];
            return u32::from_str_radix(value, 16).unwrap_or(0) as u64;
        }
    }
    let mut a = [0u64; MAX];
    let mut n = 0; // 64-bit arguments
    let mut at = 0; // 32-bit ones
    if let Some(this) = this {
        a[0] = this;
        (n, at) = (1, 1);
    }
    let get = |i: usize| unsafe { *args.add(i) };
    let plain = |i: usize| get(i) as i32 as i64 as u64;
    let (mut wide_result, mut cdecl) = (false, false);
    // Structures' 64-bit forms: (32-bit address, name, whether it goes back).
    let mut rooms: [Room; 3] = [[0; 128]; 3];
    let mut held: [(u32, &str, bool); 3] = [(0, "", false); 3];
    let mut used = 0;
    let mut handles: Vec<u64> = Vec::new();
    let mut sent = None;
    for w in spec.split(' ').filter(|w| !w.is_empty()) {
        let b = w.as_bytes();
        match b[0] {
            b':' => {
                wide_result |= b[1] == b'q';
                cdecl |= b[1] == b'c';
            }
            b'0'..=b'9' => {
                for _ in 0..number(b).0 {
                    a[n] = plain(at);
                    n += 1;
                    at += 1;
                }
            }
            b'I' => {
                a[n] = if get(at) == 0 { crate::module::main_base() as u64 } else { plain(at) };
                n += 1;
                at += 1;
            }
            b'q' => {
                a[n] = get(at) as u64 | (get(at + 1) as u64) << 32;
                n += 1;
                at += 2;
            }
            b'z' => {
                a[n] = sizes(crate::layout::layout(&w[1..])).1 as u64;
                n += 1;
                at += 1;
            }
            b'P' => {
                a[n] = callback::wrap(get(at), b[1]);
                n += 1;
                at += 1;
            }
            b'#' => {
                let list = get(at) as *const u32;
                if !list.is_null() {
                    handles = (0..a[0].min(64) as usize).map(|i| unsafe { *list.add(i) } as i32 as i64 as u64).collect();
                    a[n] = handles.as_ptr() as u64;
                }
                n += 1;
                at += 1;
            }
            b'M' => {
                sent = Some((n, get(at), get(at + 1), get(at + 2)));
                a[n] = get(at) as u64;
                n += 3;
                at += 3;
            }
            _ => {
                let p = get(at);
                let name = &w[1..];
                if p < 0x1_0000 {
                    a[n] = p as u64;
                } else {
                    let room = rooms[used].as_mut_ptr() as *mut u8;
                    if name == "h" {
                        if b[0] == b'=' {
                            rooms[used][0] = unsafe { *(p as *const u32) } as i32 as i64 as u64;
                        }
                    } else {
                        // (A filled-in one may still have to say its size.)
                        widen(name, p, room);
                    }
                    a[n] = room as u64;
                    held[used] = (p, name, b[0] != b'<');
                    used += 1;
                }
                n += 1;
                at += 1;
            }
        }
    }
    regs.pop = if cdecl { 0 } else { at as u32 * 4 };
    let r = match sent {
        Some((i, message, wp, lp)) => message::from_program(a[0], None, message, wp, lp, |wp, lp| {
            a[i + 1] = wp;
            a[i + 2] = lp;
            call64(native, &a, n)
        }),
        None => call64(native, &a, n),
    };
    for (i, (p, name, back)) in held.iter().enumerate().take(used) {
        if *back {
            if *name == "h" {
                unsafe { (*p as *mut u32).write_unaligned(crate::layout::low(rooms[i][0])) };
            } else {
                narrow(name, rooms[i].as_mut_ptr() as *mut u8, *p);
            }
        }
    }
    drop(handles);
    if wide_result { r } else { r as u32 as u64 }
}
