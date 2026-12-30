//! Shortcuts: IShellLink, and the .lnk files it reads and writes ([MS-SHLLINK]).
//! What's kept is the program or file it opens (its path; ID lists hold no
//! more here), its arguments, the folder it starts in, a description, an icon,
//! how its window shows and its key.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::dllrt::Lock;
use crate::props::{self, Prop, Value};
use crate::{ansi, places, wstr, WideCharToMultiByte};

pub const CLSID: Guid = Guid(0x00021401, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_LINK_A: Guid = Guid(0x000214EE, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_LINK_W: Guid = Guid(0x000214F9, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_PERSIST: Guid = Guid(0x0000010C, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_PERSIST_FILE: Guid = Guid(0x0000010B, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

const IID_PROPERTY_STORE: Guid = Guid(0x886D8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);

const S_FALSE: HResult = 1;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const INVALID_HANDLE: u64 = u64::MAX;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u64) -> u64;
    fn ReadFile(h: u64, to: *mut u8, n: u32, done: *mut u32, overlapped: usize) -> i32;
    fn WriteFile(h: u64, from: *const u8, n: u32, done: *mut u32, overlapped: usize) -> i32;
    fn GetFileSize(h: u64, high: *mut u32) -> u32;
    fn GetLastError() -> u32;
    fn ExpandEnvironmentStringsW(from: *const u16, to: *mut u16, n: u32) -> u32;
}

/// What a shortcut says.
#[derive(Clone, Default)]
pub struct Shortcut {
    pub target: Vec<u16>,
    pub arguments: Vec<u16>,
    pub folder: Vec<u16>,
    pub description: Vec<u16>,
    pub icon: Vec<u16>,
    pub icon_index: i32,
    pub show: u32,
    pub key: u16,
    pub props: Vec<Prop>,
}

// -----| .lnk files |-----

const HEADER: usize = 0x4C;
// LinkFlags.
const HAS_ID_LIST: u32 = 1;
const HAS_INFO: u32 = 2;
/// The texts, in the order they come in: description, relative path, folder,
/// arguments, icon.
const TEXTS: [u32; 5] = [4, 8, 0x10, 0x20, 0x40];
const UNICODE: u32 = 0x80;
/// A block with the target as it was given, "%ProgramFiles%\..." perhaps.
const HAS_ENVIRONMENT: u32 = 0x200;
const ENVIRONMENT_BLOCK: u32 = 0xA000_0001;

fn text(s: &[u16]) -> Vec<u8> {
    s.iter().flat_map(|u| u.to_le_bytes()).collect()
}

impl Shortcut {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = alloc::vec![0u8; HEADER];
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(0, &(HEADER as u32).to_le_bytes());
        put(4, &[1, 0x14, 2, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
        let texts = [&self.description, &Vec::new(), &self.folder, &self.arguments, &self.icon];
        let has = texts.iter().zip(TEXTS).filter(|(t, _)| !t.is_empty()).fold(HAS_INFO | UNICODE, |f, (_, bit)| f | bit);
        put(0x14, &has.to_le_bytes());
        let kind = crate::item::attributes(&self.target);
        put(0x18, &(if kind == crate::item::NONE { 0x20 } else { kind }).to_le_bytes());
        put(0x38, &self.icon_index.to_le_bytes());
        put(0x3C, &(if self.show == 0 { 1 } else { self.show }).to_le_bytes());
        put(0x40, &self.key.to_le_bytes());
        // LinkInfo: the volume it's on (a fixed disk without a name), its path
        // in single bytes and in UTF-16, and that nothing follows either.
        let narrow: Vec<u8> = self.target.iter().map(|&u| if u < 0x80 { u as u8 } else { b'?' }).chain([0]).collect();
        let volume = 0x24u32;
        let path = volume + 0x11;
        let after = path + narrow.len() as u32;
        let wide = (after + 1).next_multiple_of(2);
        let wide_after = wide + self.target.len() as u32 * 2 + 2;
        let info = [wide_after + 2, 0x24, 1, volume, path, 0, after, wide, wide_after];
        let start = b.len();
        info.iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
        [0x11u32, 3, 0, 0x10].iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
        b.push(0);
        b.extend_from_slice(&narrow);
        b.resize(start + wide as usize, 0);
        b.extend(text(&self.target));
        b.resize(start + info[0] as usize, 0);
        for t in texts.iter().filter(|t| !t.is_empty()) {
            b.extend_from_slice(&(t.len() as u16).to_le_bytes());
            b.extend(text(&t[..t.len() as u16 as usize]));
        }
        b.extend(props::to_block(&self.props));
        b.extend_from_slice(&[0; 4]); // No more blocks.
        b
    }

    pub fn parse(b: &[u8]) -> Option<Shortcut> {
        let u32_at = |at: usize| Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?));
        let u16_at = |at: usize| Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?));
        let bytes_at = |at: usize| Some(b.get(at..)?.iter().map(|&c| c as u16).take_while(|&c| c != 0).collect::<Vec<u16>>());
        let wide_at = |at: usize| Some(b.get(at..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect::<Vec<u16>>());
        if u32_at(0)? as usize != HEADER || b.get(4..8)? != [1, 0x14, 2, 0] {
            return None;
        }
        let flags = u32_at(0x14)?;
        let mut s = Shortcut { icon_index: u32_at(0x38)? as i32, show: u32_at(0x3C)?, key: u16_at(0x40)?, ..Default::default() };
        let mut at = HEADER;
        if flags & HAS_ID_LIST != 0 {
            at += 2 + u16_at(at)? as usize;
        }
        if flags & HAS_INFO != 0 {
            let (size, header, kind) = (u32_at(at)? as usize, u32_at(at + 4)?, u32_at(at + 8)?);
            if kind & 1 != 0 {
                s.target = if header >= 0x24 {
                    let mut p = wide_at(at.checked_add(u32_at(at + 28)? as usize)?)?;
                    p.extend(wide_at(at.checked_add(u32_at(at + 32)? as usize)?)?);
                    p
                } else {
                    let mut p = bytes_at(at.checked_add(u32_at(at + 16)? as usize)?)?;
                    p.extend(bytes_at(at.checked_add(u32_at(at + 24)? as usize)?)?);
                    p
                };
            }
            at = at.checked_add(size)?;
        }
        let mut texts: [Vec<u16>; 5] = Default::default();
        for (t, bit) in texts.iter_mut().zip(TEXTS) {
            if flags & bit != 0 {
                let n = u16_at(at)? as usize;
                at += 2;
                if flags & UNICODE != 0 {
                    *t = b.get(at..at + n * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    at += n * 2;
                } else {
                    *t = b.get(at..at + n)?.iter().map(|&c| c as u16).collect();
                    at += n;
                }
            }
        }
        [s.description, _, s.folder, s.arguments, s.icon] = texts;
        s.props = props::from_blocks(b.get(at..)?);
        while s.target.is_empty() && flags & HAS_ENVIRONMENT != 0 {
            let size = u32_at(at).filter(|&n| n >= 4)? as usize;
            if u32_at(at + 4)? == ENVIRONMENT_BLOCK {
                s.target = expand(&wide_at(at + 8 + 260)?);
                break;
            }
            at += size;
        }
        Some(s)
    }

    pub fn read(path: &[u16]) -> Result<Shortcut, HResult> {
        let b = unsafe {
            // GENERIC_READ, OPEN_EXISTING
            let h = CreateFileW(crate::item::z(path).as_ptr(), 0x8000_0000, 7, 0, 3, 0, 0);
            if h == INVALID_HANDLE {
                return Err(last());
            }
            let mut b = alloc::vec![0u8; GetFileSize(h, null_mut()).min(1 << 20) as usize];
            let mut n = 0;
            let ok = ReadFile(h, b.as_mut_ptr(), b.len() as u32, &mut n, 0);
            let e = last();
            crate::CloseHandle(h);
            if ok == 0 {
                return Err(e);
            }
            b.truncate(n as usize);
            b
        };
        Shortcut::parse(&b).ok_or(E_FAIL)
    }
}

fn last() -> HResult {
    0x8007_0000u32 as i32 | (unsafe { GetLastError() } & 0xFFFF) as i32
}

/// With what %NAME%s stand for.
pub fn expand(s: &[u16]) -> Vec<u16> {
    let z = crate::item::z(s);
    let mut out = alloc::vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(z.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    if n == 0 || n > out.len() { s.to_vec() } else { out[..n - 1].to_vec() }
}

// -----| the object |-----

struct State {
    link: Shortcut,
    /// Changed since it was read or written.
    changed: bool,
    file: Vec<u16>,
}

pub struct Link {
    ansi: Side,
    file: Side,
    store: Side,
    state: Lock<State>,
}
type This = *mut Obj<Link>;

static LINK: Kind = Kind::of::<Link, 21>(&[], &WIDE);

macro_rules! of_link {
    ($f:ident, $this:ident $(, $a:ident : $t:ty)*) => {{
        unsafe extern "system" fn wide($this: This $(, $a: $t)*) -> HResult { unsafe { $f::<Wide>(&(*$this).body.state $(, $a as _)*) } }
        wide as *const ()
    }};
}
macro_rules! of_side {
    ($f:ident, $this:ident $(, $a:ident : $t:ty)*) => {{
        unsafe extern "system" fn narrow($this: *mut Side $(, $a: $t)*) -> HResult { unsafe { $f::<Narrow>(state($this) $(, $a as _)*) } }
        narrow as *const ()
    }};
}

unsafe fn state<'a>(side: *mut Side) -> &'a Lock<State> {
    unsafe { &(*((*side).owner as This)).body.state }
}

static WIDE: Vtbl<21> = Vtbl([
    query_link as *const (),
    add_ref as *const (),
    release as *const (),
    of_link!(get_path, t, out: *mut u8, cap: i32, find: *mut u8, flags: u32),
    of_link!(get_id_list, t, out: *mut *mut u8),
    of_link!(set_id_list, t, list: *const u16),
    of_link!(get_description, t, out: *mut u8, cap: i32),
    of_link!(set_description, t, s: *const u8),
    of_link!(get_folder, t, out: *mut u8, cap: i32),
    of_link!(set_folder, t, s: *const u8),
    of_link!(get_arguments, t, out: *mut u8, cap: i32),
    of_link!(set_arguments, t, s: *const u8),
    of_link!(get_key, t, out: *mut u16),
    of_link!(set_key, t, key: u16),
    of_link!(get_show, t, out: *mut u32),
    of_link!(set_show, t, show: u32),
    of_link!(get_icon, t, out: *mut u8, cap: i32, index: *mut i32),
    of_link!(set_icon, t, s: *const u8, index: i32),
    of_link!(set_relative, t, s: *const u8, reserved: u32),
    of_link!(resolve, t, window: u64, flags: u32),
    of_link!(set_path, t, s: *const u8),
]);
static NARROW: Vtbl<21> = side_vtbl!(
    of_side!(get_path, t, out: *mut u8, cap: i32, find: *mut u8, flags: u32),
    of_side!(get_id_list, t, out: *mut *mut u8),
    of_side!(set_id_list, t, list: *const u16),
    of_side!(get_description, t, out: *mut u8, cap: i32),
    of_side!(set_description, t, s: *const u8),
    of_side!(get_folder, t, out: *mut u8, cap: i32),
    of_side!(set_folder, t, s: *const u8),
    of_side!(get_arguments, t, out: *mut u8, cap: i32),
    of_side!(set_arguments, t, s: *const u8),
    of_side!(get_key, t, out: *mut u16),
    of_side!(set_key, t, key: u16),
    of_side!(get_show, t, out: *mut u32),
    of_side!(set_show, t, show: u32),
    of_side!(get_icon, t, out: *mut u8, cap: i32, index: *mut i32),
    of_side!(set_icon, t, s: *const u8, index: i32),
    of_side!(set_relative, t, s: *const u8, reserved: u32),
    of_side!(resolve, t, window: u64, flags: u32),
    of_side!(set_path, t, s: *const u8),
);
static FILE: Vtbl<9> = side_vtbl!(class_id, is_dirty, load, save, save_completed, current_file);
static STORE: Vtbl<8> = side_vtbl!(count, key_at, get_value, set_value, commit);

unsafe extern "system" fn query_link(this: *mut Head, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        let b = &(*(this as This)).body;
        match *iid {
            IUNKNOWN | IID_LINK_W => {
                add_ref(this);
                *out = this;
                S_OK
            }
            IID_LINK_A => b.ansi.give(out),
            IID_PERSIST | IID_PERSIST_FILE => b.file.give(out),
            IID_PROPERTY_STORE => b.store.give(out),
            _ => {
                *out = null_mut();
                E_NOINTERFACE
            }
        }
    }
}

/// A new one, with one reference.
pub fn make() -> *mut Head {
    let state = State { link: Shortcut::default(), changed: false, file: Vec::new() };
    let made = new(&LINK, Link { ansi: Side::new(&NARROW), file: Side::new(&FILE), store: Side::new(&STORE), state: Lock::new(state) });
    unsafe {
        (*made).body.ansi.of(made as *mut Head);
        (*made).body.file.of(made as *mut Head);
        (*made).body.store.of(made as *mut Head);
    }
    made as *mut Head
}

/// How an interface has its text.
trait Text {
    unsafe fn read(s: *const u8) -> Vec<u16>;
    /// As much of it as fits, with a NUL.
    unsafe fn write(s: &[u16], out: *mut u8, cap: i32);
}
struct Wide;
struct Narrow;
impl Text for Wide {
    unsafe fn read(s: *const u8) -> Vec<u16> {
        unsafe { wstr(s as *const u16) }
    }
    unsafe fn write(s: &[u16], out: *mut u8, cap: i32) {
        let n = s.len().min(cap as usize - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), out as *mut u16, n);
            *(out as *mut u16).add(n) = 0;
        }
    }
}
impl Text for Narrow {
    unsafe fn read(s: *const u8) -> Vec<u16> {
        unsafe { ansi(s) }
    }
    unsafe fn write(s: &[u16], out: *mut u8, cap: i32) {
        let n = unsafe { WideCharToMultiByte(0, 0, s.as_ptr(), s.len() as i32, out, cap - 1, 0, 0) }.max(0);
        unsafe { *out.add(n as usize) = 0 };
    }
}

unsafe fn give_text<T: Text>(s: &[u16], out: *mut u8, cap: i32) -> HResult {
    if out.is_null() || cap <= 0 {
        return E_INVALIDARG;
    }
    unsafe { T::write(s, out, cap) };
    S_OK
}

macro_rules! texts {
    ($($get:ident $set:ident $field:ident),*) => { $(
        unsafe fn $get<T: Text>(s: &Lock<State>, out: *mut u8, cap: i32) -> HResult {
            unsafe { give_text::<T>(&s.lock().link.$field, out, cap) }
        }
        unsafe fn $set<T: Text>(s: &Lock<State>, text: *const u8) -> HResult {
            let text = unsafe { T::read(text) };
            let mut s = s.lock();
            s.link.$field = text;
            s.changed = true;
            S_OK
        }
    )* };
}
texts! { get_description set_description description, get_folder set_folder folder, get_arguments set_arguments arguments }

/// `find`: a WIN32_FIND_DATA of the target as it was, of which only the
/// attributes are known.
unsafe fn get_path<T: Text>(s: &Lock<State>, out: *mut u8, cap: i32, find: *mut u8, _flags: u32) -> HResult {
    let target = s.lock().link.target.clone();
    if !find.is_null() {
        unsafe {
            core::ptr::write_bytes(find, 0, 44);
            *(find as *mut u32) = crate::item::attributes(&target);
        }
    }
    let hr = unsafe { give_text::<T>(&target, out, cap) };
    if hr == S_OK && target.is_empty() { S_FALSE } else { hr }
}
unsafe fn set_path<T: Text>(s: &Lock<State>, path: *const u8) -> HResult {
    let p = expand(&unsafe { T::read(path) });
    // In quotes, it's what's between them.
    let quote = b'"' as u16;
    let p = p.strip_prefix(&[quote]).and_then(|p| p.strip_suffix(&[quote])).unwrap_or(&p).to_vec();
    let mut s = s.lock();
    s.link.target = p;
    s.changed = true;
    S_OK
}
unsafe fn get_id_list<T: Text>(s: &Lock<State>, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let target = s.lock().link.target.clone();
    unsafe { *out = if target.is_empty() { null_mut() } else { places::id_list(&target) } };
    if target.is_empty() { S_FALSE } else if unsafe { *out }.is_null() { E_OUTOFMEMORY } else { S_OK }
}
unsafe fn set_id_list<T: Text>(s: &Lock<State>, list: *const u16) -> HResult {
    let Some(p) = places::path_of(list) else { return E_INVALIDARG };
    let mut s = s.lock();
    s.link.target = p;
    s.changed = true;
    S_OK
}
unsafe fn get_key<T: Text>(s: &Lock<State>, out: *mut u16) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = s.lock().link.key };
    S_OK
}
unsafe fn set_key<T: Text>(s: &Lock<State>, key: u16) -> HResult {
    let mut s = s.lock();
    s.link.key = key;
    s.changed = true;
    S_OK
}
unsafe fn get_show<T: Text>(s: &Lock<State>, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = s.lock().link.show.max(1) };
    S_OK
}
unsafe fn set_show<T: Text>(s: &Lock<State>, show: u32) -> HResult {
    let mut s = s.lock();
    s.link.show = show;
    s.changed = true;
    S_OK
}
unsafe fn get_icon<T: Text>(s: &Lock<State>, out: *mut u8, cap: i32, index: *mut i32) -> HResult {
    let s = s.lock();
    if !index.is_null() {
        unsafe { *index = s.link.icon_index };
    }
    unsafe { give_text::<T>(&s.link.icon, out, cap) }
}
unsafe fn set_icon<T: Text>(s: &Lock<State>, path: *const u8, index: i32) -> HResult {
    let path = unsafe { T::read(path) };
    let mut s = s.lock();
    s.link.icon = path;
    s.link.icon_index = index;
    s.changed = true;
    S_OK
}
/// Where the file will be: its target is kept whole, so nothing is worked out
/// from it.
unsafe fn set_relative<T: Text>(_s: &Lock<State>, _path: *const u8, _reserved: u32) -> HResult {
    S_OK
}
/// Is its target there? One that has moved isn't looked for.
unsafe fn resolve<T: Text>(s: &Lock<State>, _window: u64, _flags: u32) -> HResult {
    let target = s.lock().link.target.clone();
    if crate::item::attributes(&target) == crate::item::NONE { S_FALSE } else { S_OK }
}

// -----| IPersistFile |-----

unsafe extern "system" fn class_id(_this: *mut Side, out: *mut Guid) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = CLSID };
    S_OK
}
unsafe extern "system" fn is_dirty(this: *mut Side) -> HResult {
    if unsafe { state(this) }.lock().changed { S_OK } else { S_FALSE }
}
unsafe extern "system" fn load(this: *mut Side, name: *const u16, _mode: u32) -> HResult {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let name = unsafe { wstr(name) };
    match Shortcut::read(&name) {
        Ok(link) => {
            *unsafe { state(this) }.lock() = State { link, changed: false, file: name };
            S_OK
        }
        Err(e) => e,
    }
}
/// Null: to the file it came from. `keep`: it's now that file's.
unsafe extern "system" fn save(this: *mut Side, name: *const u16, keep: i32) -> HResult {
    let (bytes, own) = {
        let s = unsafe { state(this) }.lock();
        (s.link.to_bytes(), s.file.clone())
    };
    let to = if name.is_null() { own } else { unsafe { wstr(name) } };
    if to.is_empty() {
        return E_INVALIDARG;
    }
    unsafe {
        // GENERIC_WRITE, CREATE_ALWAYS
        let h = CreateFileW(crate::item::z(&to).as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0);
        if h == INVALID_HANDLE {
            return last();
        }
        let mut n = 0;
        let ok = WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut n, 0);
        let e = last();
        crate::CloseHandle(h);
        if ok == 0 {
            return e;
        }
    }
    if keep != 0 || name.is_null() {
        let mut s = unsafe { state(this) }.lock();
        s.changed = false;
        s.file = to;
    }
    S_OK
}
unsafe extern "system" fn save_completed(_this: *mut Side, _name: *const u16) -> HResult {
    S_OK
}
unsafe extern "system" fn current_file(this: *mut Side, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let file = unsafe { state(this) }.lock().file.clone();
    let hr = unsafe { crate::item::text_out(if file.is_empty() { &[b'*' as u16, b'.' as u16, b'l' as u16, b'n' as u16, b'k' as u16] } else { &file }, out) };
    if hr == S_OK && file.is_empty() { S_FALSE } else { hr }
}

// -----| IPropertyStore |-----

/// PROPERTYKEY.
#[repr(C)]
struct Key {
    set: [u8; 16],
    id: u32,
}
/// PROPVARIANT: its kind, then a number or where the value is. (24 bytes: some
/// kinds have two words.)
#[repr(C)]
struct Variant {
    vt: u16,
    reserved: [u16; 3],
    value: [u8; 8],
    more: u64,
}
const VT_BSTR: u16 = 8;

unsafe extern "system" fn count(this: *mut Side, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = state(this).lock().link.props.len() as u32 };
    S_OK
}
unsafe extern "system" fn key_at(this: *mut Side, i: u32, out: *mut Key) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let s = unsafe { state(this) }.lock();
    let Some(p) = s.link.props.get(i as usize) else { return E_INVALIDARG };
    unsafe { out.write_unaligned(Key { set: p.set, id: p.id }) };
    S_OK
}
/// A property that isn't there is VT_EMPTY.
unsafe extern "system" fn get_value(this: *mut Side, key: *const Key, out: *mut Variant) -> HResult {
    if key.is_null() || out.is_null() {
        return E_POINTER;
    }
    let key = unsafe { key.read_unaligned() };
    let mut v = Variant { vt: 0, reserved: [0; 3], value: [0; 8], more: 0 };
    let found = unsafe { state(this) }.lock().link.props.iter().find(|p| p.set == key.set && p.id == key.id).map(|p| p.value.clone());
    // The caller's to free.
    let copy = |b: &[u8]| unsafe {
        let p = crate::CoTaskMemAlloc(b.len());
        if !p.is_null() {
            core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
        }
        p as u64
    };
    let at = match found {
        None => None,
        Some(Value::Plain(vt, b)) => {
            (v.vt, v.value) = (vt, b);
            None
        }
        Some(Value::Text(t)) => {
            v.vt = props::VT_LPWSTR;
            Some(copy(&text(&crate::item::z(&t))))
        }
        Some(Value::Guid(g)) => {
            v.vt = props::VT_CLSID;
            Some(copy(&g))
        }
    };
    if let Some(p) = at {
        if p == 0 {
            v.vt = 0;
        }
        v.value = p.to_le_bytes();
    }
    unsafe { out.write_unaligned(v) };
    if at == Some(0) { E_OUTOFMEMORY } else { S_OK }
}
/// VT_EMPTY takes the property away.
unsafe extern "system" fn set_value(this: *mut Side, key: *const Key, v: *const Variant) -> HResult {
    if key.is_null() || v.is_null() {
        return E_POINTER;
    }
    let (key, vt, raw) = unsafe { (key.read_unaligned(), (*v).vt, (*v).value) };
    let at = u64::from_le_bytes(raw);
    let value = match vt {
        0 => None,
        VT_BSTR | props::VT_LPWSTR => Some(Value::Text(if at == 0 { Vec::new() } else { unsafe { wstr(at as *const u16) } })),
        props::VT_CLSID if at != 0 => Some(Value::Guid(unsafe { (at as *const [u8; 16]).read_unaligned() })),
        _ => {
            let Some(n) = props::plain_size(vt) else { return E_INVALIDARG };
            let mut b = [0; 8];
            b[..n].copy_from_slice(&raw[..n]);
            Some(Value::Plain(vt, b))
        }
    };
    let mut s = unsafe { state(this) }.lock();
    match value {
        Some(value) => props::put(&mut s.link.props, Prop { set: key.set, id: key.id, value }),
        None => s.link.props.retain(|p| p.set != key.set || p.id != key.id),
    }
    s.changed = true;
    S_OK
}
/// They're written with the rest, by IPersistFile::Save.
unsafe extern "system" fn commit(_this: *mut Side) -> HResult {
    S_OK
}
