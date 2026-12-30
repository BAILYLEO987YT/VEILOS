//! COM objects of the 64-bit DLLs, for the program: an object of its own for
//! each, whose methods are stubs. Only the interfaces below; others say
//! E_NOINTERFACE.

use crate::api::{by_spec, Call};
use crate::gate::Regs;
use crate::rt::Lock;
use crate::sys;
use alloc::boxed::Box;

struct Interface {
    iid: u128,
    /// Its methods after IUnknown's three, as api.rs has functions.
    methods: &'static [&'static str],
}

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> u128 {
    a as u128 | (b as u128) << 32 | (c as u128) << 48 | (u64::from_le_bytes(d) as u128) << 64
}
const COM: [u8; 8] = [0xC0, 0, 0, 0, 0, 0, 0, 0x46];

const LINK: &[&str] = &["4", "1 >h", "1", "2", "1", "2", "1", "2", "1", "1", "1", "1", "1", "3", "2", "2", "2", "1"];
static KNOWN: [Interface; 8] = [
    Interface { iid: guid(0, 0, 0, COM), methods: &[] },
    // IShellLinkW, IShellLinkA
    Interface { iid: guid(0x000214F9, 0, 0, COM), methods: LINK },
    Interface { iid: guid(0x000214EE, 0, 0, COM), methods: LINK },
    // IPersistFile
    Interface { iid: guid(0x0000010B, 0, 0, COM), methods: &["1", "", "2", "2", "1", ">h"] },
    // ITaskbarList, 2, 3
    Interface { iid: guid(0x56FDF342, 0xFD6D, 0x11D0, [0x95, 0x8A, 0, 0x60, 0x97, 0xC9, 0xA0, 0x90]), methods: TASKBAR },
    Interface { iid: guid(0x602D4995, 0xB13A, 0x429B, [0xA6, 0x6E, 0x19, 0x35, 0xE4, 0x4F, 0x43, 0x17]), methods: TASKBAR },
    Interface { iid: guid(0xEA1AFB91, 0x9E28, 0x4B86, [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF]), methods: TASKBAR },
    // IPropertyStore (Inno Setup sets a shortcut's AppUserModel.ID with it)
    Interface { iid: guid(0x886D8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]), methods: &["1", "2", "1 >PV", "1 <PV", ""] },
];
const TASKBAR: &[&str] = &["", "1", "1", "1", "1", "2", "1 q q", "2", "1", "1", "2", "3", "3", "3", "2", "3", "2", "2"];

#[repr(C)]
struct Object {
    /// The program's side: its methods' addresses.
    table: u32,
    uses: u32,
    native: u64,
    kind: usize,
}

static TABLES: Lock<[u32; 8]> = Lock::new([0; 8]);

fn table(kind: usize) -> u32 {
    let mut t = TABLES.lock();
    if t[kind] == 0 {
        let mut all = alloc::vec![crate::api::method("query", 0), crate::api::method("add", 1), crate::api::method("release", 2)];
        for (i, m) in KNOWN[kind].methods.iter().enumerate() {
            all.push(crate::api::method(m, i as u16 + 3));
        }
        t[kind] = all.leak().as_ptr() as u32;
    }
    t[kind]
}

fn known(iid: u32) -> Option<usize> {
    let iid = unsafe { (iid as *const u128).read_unaligned() };
    KNOWN.iter().position(|k| k.iid == iid)
}

/// The program's object for a native one, whose reference it takes.
fn wrap(native: u64, kind: usize) -> u32 {
    Box::into_raw(Box::new(Object { table: table(kind), uses: 1, native, kind })) as u32
}

const E_NOINTERFACE: u32 = 0x8000_4002;

/// CoCreateInstance(class, outer, context, iid, out).
pub fn create(call: &mut Call) -> u64 {
    let out = call.arg(4) as *mut u32;
    unsafe {
        *out = 0;
        let Some(kind) = known(call.arg(3)) else {
            let iid = (call.arg(3) as *const u128).read_unaligned();
            crate::say(&alloc::format!("wow64: interface {:08x} isn't there for 32-bit programs", iid as u32));
            return E_NOINTERFACE as u64;
        };
        let mut native = 0;
        let r = sys::CoCreateInstance(call.arg(0) as *const u8, 0, call.arg(2), call.arg(3) as *const u8, &mut native);
        if r >= 0 && native != 0 {
            *out = wrap(native, kind);
        }
        r as u32 as u64
    }
}

pub fn method(spec: &str, slot: u16, args: *const u32, regs: &mut Regs) -> u64 {
    unsafe {
        let o = *args as *mut Object;
        let native = (*o).native;
        let f = *((*(native as *const u64) + slot as u64 * 8) as *const u64);
        match slot {
            0 => {
                regs.pop = 12;
                let out = *args.add(2) as *mut u32;
                *out = 0;
                let Some(kind) = known(*args.add(1)) else { return E_NOINTERFACE as u64 };
                if kind == (*o).kind {
                    (*o).uses += 1;
                    *out = o as u32;
                    return 0;
                }
                let mut got = 0u64;
                let query: extern "system" fn(u64, u64, *mut u64) -> i32 = core::mem::transmute(f);
                let r = query(native, *args.add(1) as u64, &mut got);
                if r >= 0 {
                    *out = wrap(got, kind);
                }
                r as u32 as u64
            }
            1 => {
                regs.pop = 4;
                (*o).uses += 1;
                (*o).uses as u64
            }
            2 => {
                regs.pop = 4;
                (*o).uses -= 1;
                let left = (*o).uses;
                if left == 0 {
                    let release: extern "system" fn(u64) -> u32 = core::mem::transmute(f);
                    release(native);
                    drop(Box::from_raw(o));
                }
                left as u64
            }
            _ => by_spec(f, spec, args, regs, Some(native)),
        }
    }
}
