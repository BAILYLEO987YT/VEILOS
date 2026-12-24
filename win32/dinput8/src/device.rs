//! IDirectInputDevice8, and its predecessors, whose methods it begins with.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use nt_abi::raw_input::{Batch, Event, BATCH, GRAB_KEYS, GRAB_MOUSE, GRAB_WIN_KEY, KEY, MOUSE};

use crate::com::*;
use crate::dllrt::Lock;
use crate::objects::*;
use crate::raw;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(hwnd: usize) -> i32;
    fn GetAncestor(hwnd: usize, kind: u32) -> usize;
    fn GetForegroundWindow() -> usize;
    fn GetWindowThreadProcessId(hwnd: usize, pid: *mut u32) -> u32;
    fn ShowCursor(show: i32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetEvent(h: usize) -> i32;
    fn GetCurrentProcessId() -> u32;
}

const DISCL_EXCLUSIVE: u32 = 1;
const DISCL_NONEXCLUSIVE: u32 = 2;
const DISCL_FOREGROUND: u32 = 4;
const DISCL_BACKGROUND: u32 = 8;
const DISCL_NOWINKEY: u32 = 0x10;

const WHEEL_DELTA: i32 = 120;

/// The program's data format: where each object's data goes.
struct Format {
    size: u32,
    /// (object number, offset, an axis).
    map: Vec<(usize, u32, bool)>,
}

/// A buffered change (DIDEVICEOBJECTDATA).
#[derive(Clone, Copy)]
struct Change {
    offset: u32,
    data: u32,
    time: u32,
    seq: u32,
    app: usize,
}

struct State {
    hwnd: usize,
    /// DISCL_*.
    level: u32,
    format: Option<Format>,
    absolute: bool,
    buffer: u32,
    queue: VecDeque<Change>,
    overflow: bool,
    acquired: bool,
    /// Acquired until another window took the foreground, and not asked
    /// about since.
    lost: bool,
    event: usize,
    /// The next kernel event to read.
    since: u32,
    /// By object number: a key's or button's 0x80 or 0.
    down: [u8; 256],
    axes: [i32; 3],
    /// DIPROP_APPDATA, by object number.
    app: Vec<(usize, usize)>,
}

/// An interface pointer: the ANSI or the Unicode one of a device.
#[repr(C)]
pub struct Iface {
    vtbl: *const *const (),
    dev: *const Device,
    wide: bool,
}

pub struct Device {
    faces: [Iface; 2],
    refs: AtomicU32,
    kind: Kind,
    guid: Guid,
    /// Made by DirectInput 8 (dwDevType's numbers differ).
    v8: bool,
    s: Lock<State>,
}

/// The device `guid` names, if there is one.
pub fn kind_of(guid: &Guid) -> Option<Kind> {
    match *guid {
        g if g == GUID_SYSKEYBOARD || GUID_KEYBOARD_EM.contains(&g) => Some(Kind::Keyboard),
        g if g == GUID_SYSMOUSE || GUID_MOUSE_EM.contains(&g) => Some(Kind::Mouse),
        _ => None,
    }
}

/// A device, with the interface pointer for ANSI or Unicode.
pub fn create(kind: Kind, guid: Guid, v8: bool, wide: bool) -> *mut Iface {
    let d = Box::into_raw(Box::new(Device {
        faces: [false, true].map(|wide| Iface { vtbl: VTBL.0.as_ptr(), dev: core::ptr::null(), wide }),
        refs: AtomicU32::new(1),
        kind,
        guid,
        v8,
        s: Lock::new(State {
            hwnd: 0,
            level: 0,
            format: None,
            absolute: false,
            buffer: 0,
            queue: VecDeque::new(),
            overflow: false,
            acquired: false,
            lost: false,
            event: 0,
            since: 0,
            down: [0; 256],
            axes: [0; 3],
            app: Vec::new(),
        }),
    }));
    unsafe {
        (*d).faces[0].dev = d;
        (*d).faces[1].dev = d;
    }
    raw::add(d);
    unsafe { &raw mut (*d).faces[wide as usize] }
}

impl State {
    /// Object `i`'s new value `v`, buffered if the format has the object.
    fn change(&mut self, i: usize, v: u32, e: &Event) {
        let Some(&(_, offset, _)) = self.format.as_ref().and_then(|f| f.map.iter().find(|m| m.0 == i)) else { return };
        if self.buffer == 0 {
            return;
        }
        if self.queue.len() >= self.buffer as usize {
            self.overflow = true;
            return;
        }
        let app = self.app.iter().find(|a| a.0 == i).map_or(0, |a| a.1);
        self.queue.push_back(Change { offset, data: v, time: e.time, seq: e.seq, app });
    }

    fn set(&mut self, i: usize, down: bool, e: &Event) {
        let v = if down { 0x80 } else { 0 };
        if self.down[i] != v {
            self.down[i] = v;
            self.change(i, v as u32, e);
        }
    }

    fn event(&mut self, kind: Kind, e: &Event) {
        match kind {
            Kind::Keyboard if e.kind == KEY => self.set(dik(e.code) as usize, e.down != 0, e),
            Kind::Mouse if e.kind == MOUSE => {
                for (i, d) in [e.dx, e.dy, e.wheel * WHEEL_DELTA].into_iter().enumerate() {
                    if d != 0 {
                        self.axes[i] = self.axes[i].wrapping_add(d);
                        let v = if self.absolute { self.axes[i] } else { d };
                        self.change(i, v as u32, e);
                    }
                }
                for b in 0..MOUSE_BUTTONS {
                    self.set(3 + b, e.buttons >> b & 1 != 0, e);
                }
            }
            _ => {}
        }
    }

    /// The keys or buttons as the kernel has them now. Those that differ are
    /// changes when `report`ed (events were missed).
    fn sync(&mut self, kind: Kind, b: &Batch, report: bool) {
        let e = Event { time: b.now, seq: b.next, ..Default::default() };
        let one = |s: &mut State, i: usize, down: bool| {
            if report {
                s.set(i, down, &e);
            } else {
                s.down[i] = if down { 0x80 } else { 0 };
            }
        };
        match kind {
            Kind::Keyboard => {
                for c in 0..=255u8 {
                    one(self, dik(c) as usize, b.keys[c as usize / 32] >> (c % 32) & 1 != 0);
                }
            }
            Kind::Mouse => {
                for i in 0..MOUSE_BUTTONS {
                    one(self, 3 + i, b.buttons >> i & 1 != 0);
                }
            }
        }
    }

    /// May the device have input now, as far as DISCL_FOREGROUND goes?
    fn in_front(&self, b: &Batch) -> bool {
        self.level & DISCL_FOREGROUND == 0
            || b.focused != 0 && unsafe { IsWindow(self.hwnd) != 0 && GetAncestor(self.hwnd, 2) == GetForegroundWindow() }
    }

    /// The device's error while it isn't acquired: the first call after
    /// losing it says so.
    fn not_acquired(&mut self) -> HResult {
        if core::mem::take(&mut self.lost) { DIERR_INPUTLOST } else { DIERR_NOTACQUIRED }
    }
}

impl Device {
    /// What the kernel keeps for the device while it's acquired.
    fn keeps(&self, level: u32) -> u32 {
        match self.kind {
            Kind::Mouse if level & DISCL_EXCLUSIVE != 0 => GRAB_MOUSE,
            Kind::Keyboard if level & DISCL_EXCLUSIVE != 0 => GRAB_KEYS | GRAB_WIN_KEY,
            Kind::Keyboard if level & DISCL_NOWINKEY != 0 => GRAB_WIN_KEY,
            _ => 0,
        }
    }

    fn let_go(&self, s: &mut State) {
        s.acquired = false;
        raw::keep(self, 0);
        if self.kind == Kind::Mouse && s.level & DISCL_EXCLUSIVE != 0 {
            unsafe { ShowCursor(1) };
        }
    }

    /// Bring an acquired device up to date with the kernel's events.
    fn pull(&self, s: &mut State) {
        while s.acquired {
            let Some(b) = raw::read(Some(s.since)) else { return };
            if !s.in_front(&b) {
                self.let_go(s);
                s.lost = true;
                return;
            }
            s.since = b.next;
            for e in &b.events[..b.count as usize] {
                s.event(self.kind, e);
            }
            let done = (b.count as usize) < BATCH;
            if b.lost != 0 {
                s.overflow |= s.buffer != 0;
            }
            if done {
                // The kernel's word on what's down, whatever was missed.
                s.sync(self.kind, &b, true);
                break;
            }
        }
        if self.keeps(s.level) != 0 {
            raw::renew();
        }
    }

    /// The notification thread: signal the program's event if there's
    /// something new. False if the device doesn't need watching.
    pub fn notify(&self) -> bool {
        let mut s = self.s.lock();
        if !s.acquired || s.event == 0 {
            return false;
        }
        let before = (s.since, s.queue.len(), s.down, s.axes);
        self.pull(&mut s);
        if !s.acquired || (s.queue.len(), s.down, s.axes) != (before.1, before.2, before.3) {
            unsafe { SetEvent(s.event) };
        }
        s.acquired
    }

    fn free(&self) {
        raw::remove(self);
        {
            let mut s = self.s.lock();
            if s.acquired {
                self.let_go(&mut s);
            }
        }
        drop(unsafe { Box::from_raw(self as *const Device as *mut Device) });
    }
}

fn dev<'a>(this: *mut Iface) -> &'a Device {
    unsafe { &*(*this).dev }
}

// -----| IUnknown |-----

pub unsafe extern "system" fn QueryInterface(this: *mut Iface, iid: *const Guid, out: *mut *mut Iface) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let (d, iid) = (dev(this), unsafe { *iid });
    // IDirectInputDevice8 is DirectInput 8's alone, the others its
    // predecessors'.
    let mine = if d.v8 { &IID_DEV[3..] } else { &IID_DEV[..3] };
    let wide = match iid {
        i if i == IID_IUNKNOWN => 0,
        i if mine.iter().any(|p| p.0 == i) => 0,
        i if mine.iter().any(|p| p.1 == i) => 1,
        _ => {
            unsafe { *out = core::ptr::null_mut() };
            return E_NOINTERFACE;
        }
    };
    d.refs.fetch_add(1, Ordering::AcqRel);
    unsafe { *out = &d.faces[wide] as *const Iface as *mut Iface };
    DI_OK
}

unsafe extern "system" fn AddRef(this: *mut Iface) -> u32 {
    dev(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

pub unsafe extern "system" fn Release(this: *mut Iface) -> u32 {
    let d = dev(this);
    let n = d.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        d.free();
    }
    n
}

// -----| what the device is |-----

unsafe extern "system" fn GetCapabilities(this: *mut Iface, out: *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let size: u32 = unsafe { get(out, 0) };
    // DIDEVCAPS, and DirectX 3's.
    if size != 44 && size != 24 {
        return DIERR_INVALIDPARAM;
    }
    let d = dev(this);
    let count = |mask: u32| d.kind.objects().filter(|o| o.kind & mask != 0).count() as u32;
    let mut v = [0u32; 11];
    // DIDC_ATTACHED, and DIDC_EMULATED: read through the system's input.
    (v[0], v[1], v[2]) = (size, 0x0000_0005, d.kind.dev_type(d.v8));
    (v[3], v[4]) = (count(DIDFT_AXIS), count(DIDFT_BUTTON));
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr() as *const u8, out, size as usize) };
    DI_OK
}

type EnumObjectsCallback = unsafe extern "system" fn(*const u8, usize) -> i32;

/// DIDEVICEOBJECTINSTANCE for `o` at `out`, `size` bytes of it, all but
/// dwSize. The offset is the program's if its data format has the object.
unsafe fn fill_object(out: *mut u8, size: usize, o: &Object, wide: bool, usage: (u16, u16)) {
    unsafe {
        core::ptr::write_bytes(out.add(4), 0, size - 4);
        put(out, 4, o.guid);
        put(out, 20, o.offset);
        put(out, 24, o.kind);
        put_name(out.add(32), o.name, wide);
        // Past DirectX 3's: wUsagePage and wUsage.
        let after = 32 + 260 * if wide { 2 } else { 1 };
        if size > after {
            put(out, after + 12, usage.0);
            put(out, after + 14, usage.1);
        }
    }
}

const OBJECT_SIZES: [[u32; 2]; 2] = [[292, 316], [552, 576]];

unsafe extern "system" fn EnumObjects(this: *mut Iface, f: Option<EnumObjectsCallback>, arg: usize, flags: u32) -> HResult {
    let Some(f) = f else { return DIERR_INVALIDPARAM };
    // DIDFT_* only: types, an instance, and the attributes no object here has.
    if flags & 0xF000_0000 != 0 {
        return DIERR_INVALIDPARAM;
    }
    let (kind, wide) = (dev(this).kind, unsafe { (*this).wide });
    let size = OBJECT_SIZES[wide as usize][1];
    for o in kind.objects() {
        // Force feedback actuators and triggers, vendor-defined, output...
        if flags & 0x0F00_0000 != 0 || flags & 0xFF != 0 && o.kind & flags & 0xFF == 0 {
            continue;
        }
        let mut b = [0u64; 72];
        let p = b.as_mut_ptr() as *mut u8;
        unsafe {
            put(p, 0, size);
            fill_object(p, size as usize, &o, wide, (0, 0));
            if f(p, arg) == 0 {
                break;
            }
        }
    }
    DI_OK
}

unsafe extern "system" fn GetObjectInfo(this: *mut Iface, out: *mut u8, obj: u32, how: u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let wide = unsafe { (*this).wide };
    let size: u32 = unsafe { get(out, 0) };
    if !OBJECT_SIZES[wide as usize].contains(&size) || how == 0 || how > 3 {
        return DIERR_INVALIDPARAM;
    }
    let d = dev(this);
    let Some(o) = find_object(d, &d.s.lock(), how, obj) else { return DIERR_OBJECTNOTFOUND };
    unsafe { fill_object(out, size as usize, &o, wide, (0, 0)) };
    DI_OK
}

/// The object `obj` names as `how` (DIPH_*) says. Offsets are the program's
/// data format's, or the device's own before one is set.
fn find_object(d: &Device, s: &State, how: u32, obj: u32) -> Option<Object> {
    d.kind.find(how, obj, |off| match &s.format {
        Some(f) => f.map.iter().find(|m| m.1 == off).map(|m| m.0),
        None => d.kind.objects().find(|o| o.offset == off).map(|o| o.index),
    })
}

/// DIDEVICEINSTANCE's sizes: ANSI and Unicode, DirectX 3's and now.
pub const INSTANCE_SIZES: [[u32; 2]; 2] = [[560, 580], [1080, 1100]];

/// A DIDEVICEINSTANCE at `out`, `size` bytes of it.
pub unsafe fn fill_instance(out: *mut u8, size: u32, kind: Kind, guid: Guid, v8: bool, wide: bool) {
    let name = 260 * if wide { 2 } else { 1 };
    unsafe {
        core::ptr::write_bytes(out, 0, size as usize);
        put(out, 0, size);
        put(out, 4, guid);
        put(out, 20, kind.guid());
        put(out, 36, kind.dev_type(v8));
        put_name(out.add(40), kind.name(), wide);
        put_name(out.add(40 + name), kind.name(), wide);
        if size as usize > 40 + 2 * name {
            let u = kind.usage();
            put(out, 40 + 2 * name + 16, u.0);
            put(out, 40 + 2 * name + 18, u.1);
        }
    }
}

unsafe extern "system" fn GetDeviceInfo(this: *mut Iface, out: *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let wide = unsafe { (*this).wide };
    let size: u32 = unsafe { get(out, 0) };
    if !INSTANCE_SIZES[wide as usize].contains(&size) {
        return DIERR_INVALIDPARAM;
    }
    let d = dev(this);
    unsafe { fill_instance(out, size, d.kind, d.guid, d.v8, wide) };
    DI_OK
}

// -----| properties |-----

const PROP_BUFFERSIZE: usize = 1;
const PROP_AXISMODE: usize = 2;
const PROP_GRANULARITY: usize = 3;
const PROP_RANGE: usize = 4;
const PROP_INSTANCENAME: usize = 13;
const PROP_PRODUCTNAME: usize = 14;
const PROP_PHYSICALRANGE: usize = 18;
const PROP_LOGICALRANGE: usize = 19;
const PROP_KEYNAME: usize = 20;
const PROP_APPDATA: usize = 22;
const PROP_SCANCODE: usize = 23;

/// DIPROPHEADER at `p`: (dwObj, dwHow), if the sizes are right for `prop`.
unsafe fn header(prop: usize, p: *const u8) -> Result<(u32, u32), HResult> {
    if p.is_null() {
        return Err(E_POINTER);
    }
    let (size, head, obj, how): (u32, u32, u32, u32) = unsafe { (get(p, 0), get(p, 4), get(p, 8), get(p, 12)) };
    let want = match prop {
        PROP_RANGE | PROP_PHYSICALRANGE | PROP_LOGICALRANGE | PROP_APPDATA => 24,
        PROP_INSTANCENAME | PROP_PRODUCTNAME | PROP_KEYNAME => 536,
        PROP_BUFFERSIZE | PROP_AXISMODE | PROP_GRANULARITY | PROP_SCANCODE => 20,
        // Not here at all.
        _ => return Err(DIERR_UNSUPPORTED),
    };
    if head != 16 || size != want || how > 3 || how == 0 && obj != 0 {
        return Err(DIERR_INVALIDPARAM);
    }
    Ok((obj, how))
}

unsafe extern "system" fn GetProperty(this: *mut Iface, prop: usize, p: *mut u8) -> HResult {
    let (obj, how) = match unsafe { header(prop, p) } {
        Ok(h) => h,
        Err(e) => return e,
    };
    let d = dev(this);
    let s = d.s.lock();
    let o = if how == 0 { None } else {
        match find_object(d, &s, how, obj) {
            Some(o) => Some(o),
            None => return DIERR_OBJECTNOTFOUND,
        }
    };
    let axis = o.filter(|o| o.kind & DIDFT_AXIS != 0);
    unsafe {
        match (prop, o) {
            (PROP_BUFFERSIZE, None) => put(p, 16, s.buffer),
            // DIPROPAXISMODE_ABS is 0, _REL 1.
            (PROP_AXISMODE, None) => put(p, 16, !s.absolute as u32),
            (PROP_GRANULARITY, _) if axis.is_some() => put(p, 16, if axis.is_some_and(|o| o.index == 2) { WHEEL_DELTA } else { 1 }),
            // DIPROPRANGE_NOMIN and _NOMAX: no limits.
            (PROP_RANGE | PROP_PHYSICALRANGE | PROP_LOGICALRANGE, _) if axis.is_some() => {
                put(p, 16, i32::MIN);
                put(p, 20, i32::MAX);
            }
            (PROP_INSTANCENAME | PROP_PRODUCTNAME, None) => put_name(p.add(16), d.kind.name(), true),
            (PROP_KEYNAME, Some(o)) => put_name(p.add(16), o.name, true),
            (PROP_SCANCODE, Some(o)) if d.kind == Kind::Keyboard => put(p, 16, o.index as u32),
            (PROP_APPDATA, Some(o)) => put(p, 16, s.app.iter().find(|a| a.0 == o.index).map_or(0, |a| a.1)),
            _ => return DIERR_UNSUPPORTED,
        }
    }
    DI_OK
}

unsafe extern "system" fn SetProperty(this: *mut Iface, prop: usize, p: *const u8) -> HResult {
    let (obj, how) = match unsafe { header(prop, p) } {
        Ok(h) => h,
        Err(e) => return e,
    };
    let d = dev(this);
    let mut s = d.s.lock();
    match prop {
        PROP_BUFFERSIZE | PROP_AXISMODE if how != 0 => return DIERR_INVALIDPARAM,
        PROP_BUFFERSIZE | PROP_AXISMODE if s.acquired => return DIERR_ACQUIRED,
        PROP_BUFFERSIZE => {
            s.buffer = unsafe { get(p, 16) };
            s.queue.clear();
            s.overflow = false;
        }
        PROP_AXISMODE => match unsafe { get::<u32>(p, 16) } {
            m @ 0..=1 => s.absolute = m == 0,
            _ => return DIERR_INVALIDPARAM,
        },
        PROP_APPDATA if how != 0 => {
            let Some(o) = find_object(d, &s, how, obj) else { return DIERR_OBJECTNOTFOUND };
            if s.acquired {
                return DIERR_ACQUIRED;
            }
            s.app.retain(|a| a.0 != o.index);
            s.app.push((o.index, unsafe { get(p, 16) }));
        }
        PROP_GRANULARITY | PROP_PHYSICALRANGE | PROP_LOGICALRANGE | PROP_KEYNAME | PROP_SCANCODE => return DIERR_READONLY,
        // The axes have no limits, and nothing else is kept.
        _ => return DIERR_UNSUPPORTED,
    }
    DI_OK
}

// -----| acquiring |-----

unsafe extern "system" fn SetDataFormat(this: *mut Iface, f: *const u8) -> HResult {
    if f.is_null() {
        return E_POINTER;
    }
    // DIDATAFORMAT and its DIOBJECTDATAFORMATs.
    let (size, objsize, flags, data, n): (u32, u32, u32, u32, u32) = unsafe { (get(f, 0), get(f, 4), get(f, 8), get(f, 12), get(f, 16)) };
    let objs: *const u8 = unsafe { get(f, 24) };
    if size != 32 || objsize != 24 || objs.is_null() && n != 0 || flags & 3 == 3 {
        return DIERR_INVALIDPARAM;
    }
    let d = dev(this);
    let mut map: Vec<(usize, u32, bool)> = Vec::new();
    for i in 0..n as usize {
        let e = unsafe { objs.add(i * 24) };
        let (guid, ofs, kind): (*const Guid, u32, u32) = unsafe { (get(e, 0), get(e, 8), get(e, 12)) };
        let guid = unsafe { guid.as_ref() };
        let inst = kind & DIDFT_ANYINSTANCE;
        let o = d.kind.objects().find(|o| {
            guid.is_none_or(|g| *g == o.guid)
                && kind & o.kind & 0xFF != 0
                && (inst == DIDFT_ANYINSTANCE || inst == o.kind & DIDFT_ANYINSTANCE)
                && !map.iter().any(|m| m.0 == o.index)
        });
        match o {
            Some(o) => {
                let axis = o.kind & DIDFT_AXIS != 0;
                // An axis takes 4 bytes, on a multiple of 4; a button 1.
                if axis && ofs % 4 != 0 || ofs as u64 + if axis { 4 } else { 1 } > data as u64 {
                    return DIERR_INVALIDPARAM;
                }
                map.push((o.index, ofs, axis));
            }
            None if kind & DIDFT_OPTIONAL != 0 => {}
            None => return DIERR_INVALIDPARAM,
        }
    }
    let mut s = d.s.lock();
    if s.acquired {
        return DIERR_ACQUIRED;
    }
    s.format = Some(Format { size: data, map });
    s.queue.clear();
    // DIDF_ABSAXIS, DIDF_RELAXIS.
    if flags & 3 != 0 {
        s.absolute = flags & 1 != 0;
    }
    DI_OK
}

unsafe extern "system" fn SetEventNotification(this: *mut Iface, h: usize) -> HResult {
    let mut s = dev(this).s.lock();
    if s.acquired {
        return DIERR_ACQUIRED;
    }
    s.event = h;
    DI_OK
}

unsafe extern "system" fn SetCooperativeLevel(this: *mut Iface, hwnd: usize, level: u32) -> HResult {
    let one = |a: u32, b: u32| (level & a != 0) != (level & b != 0);
    if !one(DISCL_EXCLUSIVE, DISCL_NONEXCLUSIVE) || !one(DISCL_FOREGROUND, DISCL_BACKGROUND) || level & !0x1F != 0 {
        return DIERR_INVALIDPARAM;
    }
    if hwnd == 0 {
        // Only a program that wants nothing of a window needs none.
        if level != DISCL_NONEXCLUSIVE | DISCL_BACKGROUND {
            return E_HANDLE;
        }
    } else {
        // A top-level window of this process.
        let mut pid = 0;
        if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != GetCurrentProcessId() || GetAncestor(hwnd, 2) != hwnd } {
            return E_HANDLE;
        }
    }
    if level & DISCL_EXCLUSIVE != 0 && level & DISCL_BACKGROUND != 0 {
        return DIERR_UNSUPPORTED;
    }
    let mut s = dev(this).s.lock();
    if s.acquired {
        return DIERR_ACQUIRED;
    }
    (s.hwnd, s.level) = (hwnd, level);
    DI_OK
}

unsafe extern "system" fn Acquire(this: *mut Iface) -> HResult {
    let d = dev(this);
    let mut s = d.s.lock();
    // Lost since the last call: then it isn't acquired.
    d.pull(&mut s);
    if s.acquired {
        return DI_NOEFFECT;
    }
    if s.format.is_none() {
        return DIERR_INVALIDPARAM;
    }
    let Some(b) = raw::read(None) else { return DIERR_NOTACQUIRED };
    if !s.in_front(&b) || !raw::keep(d, d.keeps(s.level)) {
        return DIERR_OTHERAPPHASPRIO;
    }
    s.since = b.next;
    s.queue.clear();
    (s.overflow, s.lost, s.acquired) = (false, false, true);
    if !s.absolute {
        s.axes = [0; 3];
    }
    s.sync(d.kind, &b, false);
    if d.kind == Kind::Mouse && s.level & DISCL_EXCLUSIVE != 0 {
        unsafe { ShowCursor(0) };
    }
    if s.event != 0 {
        drop(s);
        raw::watch();
    }
    DI_OK
}

unsafe extern "system" fn Unacquire(this: *mut Iface) -> HResult {
    let d = dev(this);
    let mut s = d.s.lock();
    s.lost = false;
    if !s.acquired {
        return DI_NOEFFECT;
    }
    d.let_go(&mut s);
    DI_OK
}

// -----| the data |-----

unsafe extern "system" fn GetDeviceState(this: *mut Iface, size: u32, out: *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let d = dev(this);
    let mut s = d.s.lock();
    d.pull(&mut s);
    if !s.acquired {
        return s.not_acquired();
    }
    let s = &mut *s;
    let Some(f) = s.format.as_ref().filter(|f| f.size == size) else { return DIERR_INVALIDPARAM };
    unsafe {
        core::ptr::write_bytes(out, 0, size as usize);
        for &(i, ofs, axis) in &f.map {
            if axis {
                put(out, ofs as usize, s.axes[i]);
            } else {
                put(out, ofs as usize, s.down[i]);
            }
        }
    }
    // Relative axes count from one call to the next.
    if !s.absolute {
        s.axes = [0; 3];
    }
    DI_OK
}

const DIGDD_PEEK: u32 = 1;

unsafe extern "system" fn GetDeviceData(this: *mut Iface, size: u32, out: *mut u8, n: *mut u32, flags: u32) -> HResult {
    if n.is_null() {
        return E_POINTER;
    }
    // DIDEVICEOBJECTDATA, and DirectX 3's without uAppData.
    if size != 24 && size != 16 || flags & !DIGDD_PEEK != 0 {
        return DIERR_INVALIDPARAM;
    }
    let d = dev(this);
    let mut s = d.s.lock();
    d.pull(&mut s);
    if s.buffer == 0 {
        return DIERR_NOTBUFFERED;
    }
    if !s.acquired {
        return s.not_acquired();
    }
    let count = s.queue.len().min(unsafe { *n } as usize);
    if !out.is_null() {
        for (i, c) in s.queue.iter().take(count).enumerate() {
            let at = unsafe { out.add(i * size as usize) };
            unsafe {
                put(at, 0, [c.offset, c.data, c.time, c.seq]);
                if size == 24 {
                    put(at, 16, c.app);
                }
            }
        }
    }
    unsafe { *n = count as u32 };
    let overflow = s.overflow;
    if flags & DIGDD_PEEK == 0 {
        s.queue.drain(..count);
        s.overflow = false;
    }
    if overflow { DI_NOEFFECT } else { DI_OK }
}

/// Neither device needs polling.
unsafe extern "system" fn Poll(this: *mut Iface) -> HResult {
    let d = dev(this);
    let mut s = d.s.lock();
    d.pull(&mut s);
    if s.acquired { DI_NOEFFECT } else { s.not_acquired() }
}

// -----| what a keyboard or mouse doesn't have |-----

/// The control panel, force feedback, sending data, action maps, images.
unsafe extern "system" fn unsupported() -> HResult {
    DIERR_UNSUPPORTED
}

/// There are no effects to enumerate, which isn't an error.
unsafe extern "system" fn enumerate_none(_this: *mut Iface, f: usize) -> HResult {
    if f == 0 { DIERR_INVALIDPARAM } else { DI_OK }
}

unsafe extern "system" fn Initialize(_this: *mut Iface, _inst: usize, version: u32, _guid: *const Guid) -> HResult {
    if version == 0 { DIERR_NOTINITIALIZED } else { DI_NOEFFECT }
}

struct Vtbl([*const (); 32]);
unsafe impl Sync for Vtbl {}

static VTBL: Vtbl = Vtbl([
    QueryInterface as *const (),
    AddRef as *const (),
    Release as *const (),
    GetCapabilities as *const (),
    EnumObjects as *const (),
    GetProperty as *const (),
    SetProperty as *const (),
    Acquire as *const (),
    Unacquire as *const (),
    GetDeviceState as *const (),
    GetDeviceData as *const (),
    SetDataFormat as *const (),
    SetEventNotification as *const (),
    SetCooperativeLevel as *const (),
    GetObjectInfo as *const (),
    GetDeviceInfo as *const (),
    unsupported as *const (), // RunControlPanel
    Initialize as *const (),
    // IDirectInputDevice2
    unsupported as *const (),    // CreateEffect
    enumerate_none as *const (), // EnumEffects
    unsupported as *const (),    // GetEffectInfo
    unsupported as *const (),    // GetForceFeedbackState
    unsupported as *const (),    // SendForceFeedbackCommand
    enumerate_none as *const (), // EnumCreatedEffectObjects
    unsupported as *const (),    // Escape
    Poll as *const (),
    unsupported as *const (), // SendDeviceData
    // IDirectInputDevice7
    unsupported as *const (), // EnumEffectsInFile
    unsupported as *const (), // WriteEffectToFile
    // IDirectInputDevice8
    unsupported as *const (), // BuildActionMap
    unsupported as *const (), // SetActionMap
    unsupported as *const (), // GetImageInfo
]);
