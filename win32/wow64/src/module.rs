//! The program's modules: its own image, the 32-bit DLLs it brings, and
//! Windows' DLLs, of which it sees an empty image each and stubs (api.rs).

use crate::gate::call32;
use crate::rt::Lock;
use crate::{api, say, sys, thread};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

static MAIN: AtomicU32 = AtomicU32::new(0);

pub fn main_base() -> u32 {
    MAIN.load(Ordering::Relaxed)
}

#[derive(Clone)]
pub struct Module {
    pub base: u32,
    pub size: u32,
    /// The file's name, in small letters.
    pub name: String,
    pub path: Vec<u16>,
    /// One of Windows' own.
    pub system: bool,
    uses: u32,
    /// Its place in each thread's thread-local array, plus one.
    tls: u32,
    attached: bool,
}

static MODULES: Lock<Vec<Module>> = Lock::new(Vec::new());

pub fn find(test: impl Fn(&Module) -> bool) -> Option<Module> {
    MODULES.lock().iter().find(|m| test(m)).cloned()
}

fn change(base: u32, f: impl FnOnce(&mut Module)) {
    if let Some(m) = MODULES.lock().iter_mut().find(|m| m.base == base) {
        f(m);
    }
}

/// Is `a` in one of the program's own modules?
pub fn holds(a: u32) -> bool {
    MODULES.lock().iter().any(|m| !m.system && a.wrapping_sub(m.base) < m.size)
}

// -----| images |-----

#[derive(Clone, Copy)]
pub struct Headers {
    nt: u32,
}

fn u32_at(a: u32) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}
fn u16_at(a: u32) -> u16 {
    unsafe { (a as *const u16).read_unaligned() }
}
fn put(a: u32, v: u32) {
    unsafe { (a as *mut u32).write_unaligned(v) }
}
fn text_at(a: u32) -> &'static [u8] {
    unsafe { core::ffi::CStr::from_ptr(a as *const i8) }.to_bytes()
}

impl Headers {
    pub fn at(base: u32) -> Self {
        Headers { nt: base + u32_at(base + 0x3C) }
    }
    fn dir(&self, n: u32) -> (u32, u32) {
        if n >= u32_at(self.nt + 24 + 92) {
            return (0, 0);
        }
        (u32_at(self.nt + 24 + 96 + n * 8), u32_at(self.nt + 28 + 96 + n * 8))
    }
    pub fn entry(&self) -> u32 {
        u32_at(self.nt + 24 + 16)
    }
    fn image_base(&self) -> u32 {
        u32_at(self.nt + 24 + 28)
    }
    fn size(&self) -> u32 {
        u32_at(self.nt + 24 + 56)
    }
    pub fn stack_reserve(&self) -> usize {
        u32_at(self.nt + 24 + 72) as usize
    }
    /// (RVA, size in memory, offset in the file, size there, flags).
    fn sections(&self) -> impl Iterator<Item = (u32, u32, u32, u32, u32)> {
        let first = self.nt + 24 + u16_at(self.nt + 20) as u32;
        (0..u16_at(self.nt + 6) as u32).map(move |i| {
            let s = first + i * 40;
            (u32_at(s + 12), u32_at(s + 8), u32_at(s + 20), u32_at(s + 16), u32_at(s + 36))
        })
    }
}

fn protect(at: u32, size: u32, how: u32) -> u32 {
    let mut old = 0;
    unsafe { sys::VirtualProtect(at as u64, size.max(1) as usize, how, &mut old) };
    old
}

/// Read a DLL and put it in memory as Windows would.
fn map(file: &[u8]) -> Result<u32, u32> {
    const BAD_EXE_FORMAT: u32 = 193;
    let at = file.as_ptr() as u32;
    let bad = file.len() < 0x40 || u16_at(at) != 0x5A4D || u32_at(at + 0x3C) as usize + 0x100 > file.len();
    if bad {
        return Err(BAD_EXE_FORMAT);
    }
    let h = Headers::at(at);
    if u32_at(h.nt) != 0x4550 || u16_at(h.nt + 24) != 0x10B || u16_at(h.nt + 4) != 0x14C {
        return Err(BAD_EXE_FORMAT);
    }
    let size = h.size();
    let headers = u32_at(h.nt + 24 + 60) as usize;
    if headers > file.len() || headers > size as usize {
        return Err(BAD_EXE_FORMAT);
    }
    let want = h.image_base();
    let mut base = if want & 0xFFFF == 0 { unsafe { sys::VirtualAlloc(want as u64, size as usize, 0x3000, 4) } } else { 0 };
    if base != want as u64 || base == 0 {
        base = thread::alloc(size as usize, 4) as u64;
    }
    let base = base as u32;
    unsafe { core::ptr::copy_nonoverlapping(file.as_ptr(), base as *mut u8, headers) };
    for (rva, room, from, len, _) in h.sections() {
        let len = len.min(if room == 0 { len } else { room.next_multiple_of(4096) }) as usize;
        if len == 0 || from == 0 {
            continue;
        }
        if from as usize + len > file.len() || rva as usize + len > size as usize {
            return Err(BAD_EXE_FORMAT);
        }
        unsafe { core::ptr::copy_nonoverlapping(file.as_ptr().add(from as usize), (base + rva) as *mut u8, len) };
    }
    let m = Headers::at(base);
    let delta = base.wrapping_sub(want);
    if delta != 0 {
        let (rva, len) = m.dir(5);
        if rva == 0 {
            return Err(BAD_EXE_FORMAT);
        }
        let mut p = base + rva;
        let end = p + len;
        while p + 8 <= end {
            let (page, block) = (u32_at(p), u32_at(p + 4));
            if block < 8 {
                break;
            }
            for k in 0..(block - 8) / 2 {
                let e = u16_at(p + 8 + k * 2) as u32;
                let to = page + (e & 0xFFF);
                if e >> 12 == 3 && to + 4 <= size {
                    put(base + to, u32_at(base + to).wrapping_add(delta));
                }
            }
            p += block;
        }
    }
    Ok(base)
}

/// Each section's own protection, once nothing more is written to it.
fn seal(base: u32) {
    let h = Headers::at(base);
    protect(base, u32_at(h.nt + 24 + 60), 2);
    for (rva, room, _, len, flags) in h.sections() {
        let how = match (flags >> 29 & 1 != 0, flags >> 31 != 0) {
            (true, true) => 0x40,
            (true, false) => 0x20,
            (false, true) => 4,
            (false, false) => 2,
        };
        protect(base + rva, room.max(len), how);
    }
}

// -----| binding |-----

/// What `name` of `module` is: an address the program can call.
pub fn export(module: &Module, name: Result<&[u8], u16>) -> u32 {
    if module.system {
        return api::export(&module.name, name);
    }
    let h = Headers::at(module.base);
    let (rva, len) = h.dir(0);
    if rva == 0 {
        return 0;
    }
    let e = module.base + rva;
    let at = |field: u32| module.base + u32_at(e + field);
    let n = match name {
        Err(ordinal) => (ordinal as u32).wrapping_sub(u32_at(e + 16)),
        Ok(name) => {
            let (names, places) = (at(32), at(36));
            match (0..u32_at(e + 24)).find(|i| text_at(module.base + u32_at(names + i * 4)) == name) {
                Some(i) => u16_at(places + i * 2) as u32,
                None => return 0,
            }
        }
    };
    if n >= u32_at(e + 20) {
        return 0;
    }
    let f = u32_at(at(28) + n * 4);
    if f == 0 {
        return 0;
    }
    if f.wrapping_sub(rva) < len {
        // "dll.name": another's.
        let to = text_at(module.base + f);
        let Some(dot) = to.iter().rposition(|c| *c == b'.') else { return 0 };
        let dll = format!("{}.dll", String::from_utf8_lossy(&to[..dot]));
        let name = &to[dot + 1..];
        let Ok(other) = load(&wide(&dll)) else { return 0 };
        let Some(other) = find(|m| m.base == other) else { return 0 };
        if name.first() == Some(&b'#') {
            let n = name[1..].iter().fold(0u16, |n, c| n.wrapping_mul(10).wrapping_add((c - b'0') as u16));
            return export(&other, Err(n));
        }
        return export(&other, Ok(name));
    }
    module.base + f
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn bind(base: u32) -> Result<(), u32> {
    let h = Headers::at(base);
    let (rva, _) = h.dir(1);
    if rva == 0 {
        return Ok(());
    }
    let mut d = base + rva;
    while u32_at(d + 12) != 0 {
        let dll = String::from_utf8_lossy(text_at(base + u32_at(d + 12))).into_owned();
        let from = load(&wide(&dll))?;
        let from = find(|m| m.base == from).ok_or(126u32)?;
        let table = base + u32_at(d + 16);
        let names = if u32_at(d) != 0 { base + u32_at(d) } else { table };
        let count = (0..).take_while(|i| u32_at(names + i * 4) != 0).count() as u32;
        let old = protect(table, count * 4 + 4, 4);
        for i in 0..count {
            let n = u32_at(names + i * 4);
            let what = if n >> 31 != 0 { Err(n as u16) } else { Ok(text_at(base + n + 2)) };
            let mut at = export(&from, what);
            if at == 0 {
                let name = match what {
                    Ok(name) => String::from_utf8_lossy(name).into_owned(),
                    Err(n) => format!("#{n}"),
                };
                if !from.system {
                    say(&format!("wow64: {dll} has no {name}"));
                    return Err(127);
                }
                at = api::missing(&format!("{dll}!{name}"));
            }
            put(table + i * 4, at);
        }
        protect(table, count * 4 + 4, if old == 0 { 4 } else { old });
        d += 20;
    }
    Ok(())
}

// -----| loading |-----

/// `path`'s last part in small letters, with ".dll" if it has no dot.
fn file_name(path: &[u16]) -> String {
    let path = &path[..path.iter().position(|c| *c == 0).unwrap_or(path.len())];
    let from = path.iter().rposition(|c| *c == b'\\' as u16 || *c == b'/' as u16).map_or(0, |i| i + 1);
    let mut name = String::from_utf16_lossy(&path[from..]).to_ascii_lowercase();
    if !name.contains('.') {
        name.push_str(".dll");
    }
    while name.ends_with('.') {
        name.pop();
    }
    name
}

fn add(base: u32, size: u32, name: String, path: Vec<u16>, system: bool) {
    let mut tls = 0;
    if !system && Headers::at(base).dir(9).0 != 0 {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        tls = NEXT.fetch_add(1, Ordering::Relaxed);
        if tls as usize > thread::TLS_MODULES {
            crate::fail("wow64: too many modules with thread-local storage");
        }
    }
    MODULES.lock().push(Module { base, size, name, path, system, uses: 1, tls, attached: system });
}

/// One of Windows' DLLs: an image with nothing in it.
fn system(name: &str) -> u32 {
    let base = thread::alloc(0x1000, 4);
    unsafe {
        let b = base as *mut u8;
        *(b as *mut u16) = 0x5A4D;
        *(b.add(0x3C) as *mut u32) = 0x80;
        *(b.add(0x80) as *mut u32) = 0x4550;
        *(b.add(0x84) as *mut u16) = 0x14C;
        *(b.add(0x94) as *mut u16) = 0xE0;
        *(b.add(0x96) as *mut u16) = 0x2102;
        *(b.add(0x98) as *mut u16) = 0x10B;
        put(base + 0x98 + 28, base);
        put(base + 0x98 + 32, 0x1000);
        put(base + 0x98 + 36, 0x200);
        put(base + 0x98 + 56, 0x1000);
        put(base + 0x98 + 60, 0x1000);
        put(base + 0x98 + 92, 16);
    }
    protect(base, 0x1000, 2);
    add(base, 0x1000, name.into(), wide(&format!("C:\\SYSTEM\\{name}")), true);
    base
}

fn read(path: &[u16]) -> Result<Vec<u8>, u32> {
    unsafe {
        let h = sys::CreateFileW(path.as_ptr(), 0x8000_0000, 5, 0, 3, 0, 0);
        if h == -1 {
            return Err(sys::GetLastError());
        }
        let size = sys::GetFileSize(h, core::ptr::null_mut()) as usize;
        let mut data = alloc::vec![0u8; size];
        let mut got = 0;
        let ok = sys::ReadFile(h, data.as_mut_ptr(), size as u32, &mut got, 0);
        sys::CloseHandle(h);
        if ok == 0 || got as usize != size {
            return Err(30);
        }
        Ok(data)
    }
}

/// LoadLibrary: the module's base, or an error's number.
pub fn load(path: &[u16]) -> Result<u32, u32> {
    let name = file_name(path);
    let known = api::has_dll(&name);
    let mut full = [0u16; 1024];
    if known.is_none() {
        let ext = wide(".dll");
        let n = unsafe { sys::SearchPathW(core::ptr::null(), path.as_ptr(), ext.as_ptr(), 1024, full.as_mut_ptr(), core::ptr::null_mut()) };
        if n == 0 || n >= 1024 {
            say(&format!("wow64: {name} not found"));
            return Err(126);
        }
    }
    let len = full.iter().position(|c| *c == 0).unwrap_or(0);
    let same = |m: &Module| if let Some(known) = known { m.system && m.name == known } else { !m.system && m.path.len() == len + 1 && m.path[..len].iter().zip(&full[..len]).all(|(a, b)| lower(*a) == lower(*b)) };
    if let Some(m) = find(same) {
        change(m.base, |m| m.uses += 1);
        return Ok(m.base);
    }
    if let Some(known) = known {
        // The real one too: a program may want only the window classes it
        // registers (rich edit controls).
        let mut name = String::from(known);
        name.push('\0');
        unsafe { sys::LoadLibraryA(name.as_ptr()) };
        return Ok(system(known));
    }
    let base = map(&read(&full)?)?;
    let size = Headers::at(base).size();
    say(&format!("wow64: {name} at {base:#x}"));
    add(base, size, name, full[..=len].to_vec(), false);
    if let Err(e) = bind(base) {
        MODULES.lock().retain(|m| m.base != base);
        return Err(e);
    }
    seal(base);
    if thread::teb32() as usize != 0 && MAIN_RUNS.load(Ordering::Relaxed) != 0 && !attach(base) {
        MODULES.lock().retain(|m| m.base != base);
        return Err(1114);
    }
    Ok(base)
}

/// GetModuleHandle's: by file name, or the whole path.
pub fn loaded(path: &[u16]) -> Option<Module> {
    let name = file_name(path);
    if let Some(known) = api::has_dll(&name) {
        // Those a Windows process always has are there without asking.
        if matches!(known, "kernel32.dll" | "ntdll.dll" | "user32.dll" | "gdi32.dll" | "advapi32.dll") {
            return load(path).ok().and_then(|b| find(|m| m.base == b));
        }
        return find(|m| m.system && m.name == known);
    }
    find(|m| !m.system && m.name == name)
}

fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}

pub fn unload(base: u32) -> bool {
    let Some(m) = find(|m| m.base == base) else { return false };
    if m.system || m.base == main_base() || m.uses > 1 {
        change(base, |m| m.uses = m.uses.saturating_sub(1).max(1));
        return true;
    }
    let h = Headers::at(base);
    if h.entry() != 0 && m.attached {
        call32(base + h.entry(), &[base, 0, 0]);
    }
    MODULES.lock().retain(|m| m.base != base);
    unsafe { sys::VirtualFree(base as u64, 0, 0x8000) };
    true
}

// -----| starting |-----

static MAIN_RUNS: AtomicU32 = AtomicU32::new(0);

/// The program itself, which the kernel has mapped.
pub fn start(base: u32) {
    MAIN.store(base, Ordering::Relaxed);
    let mut path = alloc::vec![0u16; 1024];
    let n = unsafe { sys::GetModuleFileNameW(0, path.as_mut_ptr(), 1024) } as usize;
    path.truncate(n + 1);
    add(base, Headers::at(base).size(), file_name(&path), path, false);
    if bind(base).is_err() {
        crate::fail("A DLL this program needs is missing, or doesn't have what it needs. (See the log.)");
    }
}

/// The program's thread-local data for a new thread: a copy of each module's.
pub fn thread_data(teb: *mut u32) {
    let all: Vec<Module> = MODULES.lock().clone();
    for m in all.iter().filter(|m| m.tls != 0) {
        thread_block(teb, m);
    }
}

fn thread_block(teb: *mut u32, m: &Module) {
    let d = m.base + Headers::at(m.base).dir(9).0;
    let (from, to, index, zeros) = (u32_at(d), u32_at(d + 4), u32_at(d + 8), u32_at(d + 16));
    let len = to.wrapping_sub(from) as usize;
    let block = thread::alloc((len + zeros as usize).max(1), 4);
    unsafe {
        core::ptr::copy_nonoverlapping(from as *const u8, block as *mut u8, len);
        let array = *teb.add(thread::teb::TLS) as *mut u32;
        *array.add(m.tls as usize - 1) = block;
    }
    if u32_at(index) != m.tls - 1 {
        let old = protect(index, 4, 4);
        put(index, m.tls - 1);
        protect(index, 4, if old == 0 { 4 } else { old });
    }
}

fn calls(m: &Module, reason: u32) -> bool {
    let h = Headers::at(m.base);
    let (tls, _) = h.dir(9);
    if tls != 0 {
        let mut list = u32_at(m.base + tls + 12);
        while list != 0 && u32_at(list) != 0 {
            call32(u32_at(list), &[m.base, reason, 0]);
            list += 4;
        }
    }
    if m.base == main_base() || h.entry() == 0 {
        return true;
    }
    // (lpvReserved: not 0 for a DLL that's there from the start.)
    let from_start = (MAIN_RUNS.load(Ordering::Relaxed) == 0 && reason == 1) as u32;
    call32(m.base + h.entry(), &[m.base, reason, from_start]) as u32 & 0xFF != 0 || reason != 1
}

fn attach(base: u32) -> bool {
    let Some(m) = find(|m| m.base == base) else { return false };
    if m.attached {
        return true;
    }
    change(base, |m| m.attached = true);
    if MAIN_RUNS.load(Ordering::Relaxed) != 0 && m.tls != 0 {
        thread_block(thread::teb32(), &m);
    }
    calls(&m, 1)
}

/// The DLLs' entry points, those others need first; then the program runs.
pub fn attach_all() {
    let all: Vec<Module> = MODULES.lock().iter().filter(|m| !m.system).cloned().collect();
    for m in all.iter().rev() {
        if !attach(m.base) {
            crate::fail("A DLL of this program didn't start.");
        }
    }
    MAIN_RUNS.store(1, Ordering::Relaxed);
}

/// Tell the DLLs of a thread that starts (2) or ends (3).
pub fn thread_calls(reason: u32) {
    let all: Vec<Module> = MODULES.lock().iter().filter(|m| !m.system && m.attached).cloned().collect();
    for m in &all {
        calls(m, reason);
    }
}
