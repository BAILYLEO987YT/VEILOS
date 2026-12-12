// Kernel handles (what Zw* calls and PsCreateSystemThread hand drivers) and
// the object manager calls drivers make on them.
//
// Kernel handles have the top bit set, as Windows' do. Objects here are
// either a registry key (by path) or a dispatcher object in pool (a thread):
// ObReferenceObjectByHandle gives the latter's address, which drivers wait
// on. Reference counts aren't kept: objects live until the handle closes or
// the thread they stand for ends.

use alloc::{collections::BTreeMap, string::String, sync::Arc};
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

use super::{NtStatus, STATUS_SUCCESS};

const STATUS_INVALID_HANDLE: NtStatus = 0xC000_0008u32 as i32;

#[derive(Clone)]
pub enum Object {
    /// A registry key: its hive-rooted path ("HKLM\SYSTEM\...").
    Key(String),
    /// A dispatcher object in pool (a system thread's, an event's).
    Dispatcher(usize),
    /// A file on the VFS (zw.rs).
    File(Arc<super::zw::KFile>),
    /// A directory on the VFS, by path.
    Directory(String),
    /// A driver's device, opened by name.
    Device(Arc<super::io::DeviceHandle>),
    /// A symbolic link: its target.
    Link(String),
    /// Any other object a driver opened by pointer (ObOpenObjectByPointer).
    Pointer(usize),
}

static HANDLES: Mutex<BTreeMap<u64, Object>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(4);

pub fn insert(o: Object) -> u64 {
    let h = 0xFFFF_FFFF_8000_0000 | NEXT.fetch_add(4, Ordering::Relaxed);
    x86_64::instructions::interrupts::without_interrupts(|| HANDLES.lock().insert(h, o));
    h
}

pub fn get(h: u64) -> Option<Object> {
    x86_64::instructions::interrupts::without_interrupts(|| HANDLES.lock().get(&h).cloned())
}

pub extern "win64" fn ZwClose(h: u64) -> NtStatus {
    match x86_64::instructions::interrupts::without_interrupts(|| HANDLES.lock().remove(&h)) {
        Some(Object::Dispatcher(p)) => {
            super::zw::dispatcher_closed(p);
            STATUS_SUCCESS
        }
        Some(_) => STATUS_SUCCESS,
        None => STATUS_INVALID_HANDLE,
    }
}

/// ObReferenceObjectByHandle(Handle, DesiredAccess, ObjectType, AccessMode,
/// Object*, HandleInformation*).
pub extern "win64" fn ObReferenceObjectByHandle(h: u64, _access: u32, _ty: u64, _mode: u8, out: *mut u64, _info: *mut u8) -> NtStatus {
    let found = match get(h) {
        Some(Object::Dispatcher(p)) | Some(Object::Pointer(p)) => Some(p),
        // Not a kernel handle: the calling program's own, which a driver
        // running for it was given (NVIDIA's escapes pass the user-mode
        // driver's events this way).
        None if h & (1 << 63) == 0 => {
            let k = program_event(h);
            super::trace_note(format_args!("ObReferenceObjectByHandle: the program's handle {:#x} -> {}", h,
                if k.is_some() { "its event, tied to a kernel event" } else { "not an event of the calling program" }));
            k
        }
        _ => None,
    };
    match found {
        Some(p) => {
            unsafe { out.write(p as u64) };
            STATUS_SUCCESS
        }
        None => STATUS_INVALID_HANDLE,
    }
}

// -----| Programs' events, as kernel events |-----
//
// A driver given a program's event handle references it, then sets it with
// KeSetEvent when work it was asked about is done. It gets a KEVENT in pool
// tied to the program's event: setting or clearing the KEVENT does the same
// to the program's, which is what the program waits on. One KEVENT per
// program event, kept until the program's event goes (the tie is dropped
// when the program's last reference is the tie's own).

use crate::nt::objects::{EventObject, KernelObjectRef};

static TIED: Mutex<alloc::vec::Vec<(usize, Arc<EventObject>)>> = Mutex::new(alloc::vec::Vec::new());

fn program_event(h: u64) -> Option<usize> {
    let proc = crate::sched::process::PROCESSOR.lock().get_active()?;
    let KernelObjectRef::Event(e) = crate::nt::process::object(&proc, h)? else { return None };
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut list = TIED.lock();
        // Ties whose program event is gone (only the tie holds it).
        list.retain(|(_, x)| Arc::strong_count(x) > 1);
        if let Some(&(k, _)) = list.iter().find(|(_, x)| Arc::ptr_eq(x, &e)) {
            return Some(k);
        }
        let k = super::pool::alloc_tracked(0x18);
        if k.is_null() {
            return None;
        }
        super::ke::KeInitializeEvent(k, e.auto_reset as u32, e.signaled.load(Ordering::Acquire) as u8);
        list.push((k as usize, e));
        Some(k as usize)
    })
}

/// The program event a KEVENT is tied to, if it is one.
pub fn tied_event(k: *mut u8) -> Option<Arc<EventObject>> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        TIED.lock().iter().find(|(p, _)| *p == k as usize).map(|(_, e)| e.clone())
    })
}

pub extern "win64" fn ObfReferenceObject(_o: u64) -> i64 {
    1
}

pub extern "win64" fn ObfDereferenceObject(_o: u64) -> i64 {
    0
}

pub extern "win64" fn ObDereferenceObjectDeferDelete(_o: u64) {}
