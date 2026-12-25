// =============================================================================
// VEILOS: window stations and desktops (WIN32_DESIGN.md)
// =============================================================================
//
// A process runs in a window station and each of its threads on a desktop
// there: `WinSta0\Default`, what's on the screen, unless it or its parent said
// otherwise. `WinSta0` also has `Winlogon` (the sign-in screen's), which no
// program may open. A program can make more of both. One not permanent goes
// with the last handle, process or thread that uses it.
//
// Only `Default` is ever on the screen, so windows made on another desktop
// exist, get messages and can be drawn in, and are never seen
// (nt/user.rs, `create_window`). Switching to another desktop fails.
//
// A security descriptor set on one of these objects is kept, given back, and
// what a sandbox's token is checked against (security/token.rs): as it opens
// one, and at each call that uses the screen or the clipboard (`allows`). One
// with none is its user's.
//
// `VEIL_WINSTA` (nt_abi::winsta) answers with Win32 error codes, as user32's
// calls report them.

use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use nt_abi::{winsta as op, NtStatus};
use spin::Mutex;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::ptr_ok;
use crate::nt::objects::{KernelObjectRef, HANDLE_NO_INHERIT};
use crate::sched::process::Process;
use crate::security::token::{Descriptor, Rights, Token};

const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_INVALID_HANDLE: i32 = 6;
const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_INVALID_PARAMETER: i32 = 87;
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
const ERROR_INVALID_NAME: i32 = 123;
const ERROR_BUSY: i32 = 170;
const ERROR_ALREADY_EXISTS: i32 = 183;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const ERROR_NOACCESS: i32 = 998;

/// Longest security descriptor kept (Windows' own limit on an ACL).
const MAX_SECURITY: usize = 0xFFFF;

pub struct Station {
    name: String,
    desktops: Mutex<Vec<Weak<Desktop>>>,
    security: Mutex<Vec<u8>>,
}

pub struct Desktop {
    name: String,
    station: Arc<Station>,
    security: Mutex<Vec<u8>>,
}

impl Station {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Desktop {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Is it the one on the screen?
    pub fn on_screen(self: &Arc<Self>) -> bool {
        Arc::ptr_eq(self, &fixed().default)
    }
}

/// Where a process is: its window station, and the desktop its threads start
/// on. The handles are the ones GetProcessWindowStation and GetThreadDesktop
/// give it (0: not asked for yet).
#[derive(Clone)]
pub struct Place {
    pub station: Arc<Station>,
    pub desktop: Arc<Desktop>,
    station_handle: u32,
    desktop_handle: u32,
}

impl Place {
    fn new(station: Arc<Station>, desktop: Arc<Desktop>) -> Self {
        Self { station, desktop, station_handle: 0, desktop_handle: 0 }
    }
}

/// The station and desktops there always are.
struct Fixed {
    station: Arc<Station>,
    default: Arc<Desktop>,
    winlogon: Arc<Desktop>,
}

static FIXED: spin::Once<Fixed> = spin::Once::new();
/// Every station but WinSta0.
static STATIONS: Mutex<Vec<Weak<Station>>> = Mutex::new(Vec::new());

fn fixed() -> &'static Fixed {
    FIXED.call_once(|| {
        let station = Arc::new(Station { name: String::from("WinSta0"), desktops: Mutex::new(Vec::new()), security: Mutex::new(Vec::new()) });
        let make = |name: &str| {
            let d = Arc::new(Desktop { name: String::from(name), station: station.clone(), security: Mutex::new(Vec::new()) });
            station.desktops.lock().push(Arc::downgrade(&d));
            d
        };
        let (default, winlogon) = (make("Default"), make("Winlogon"));
        Fixed { station, default, winlogon }
    })
}

fn stations() -> Vec<Arc<Station>> {
    let mut all = alloc::vec![fixed().station.clone()];
    let mut others = STATIONS.lock();
    others.retain(|s| s.strong_count() > 0);
    all.extend(others.iter().filter_map(|s| s.upgrade()));
    all
}

fn desktops(station: &Station) -> Vec<Arc<Desktop>> {
    let mut list = station.desktops.lock();
    list.retain(|d| d.strong_count() > 0);
    list.iter().filter_map(|d| d.upgrade()).collect()
}

fn find_station(name: &str) -> Option<Arc<Station>> {
    stations().into_iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

fn find_desktop(station: &Station, name: &str) -> Option<Arc<Desktop>> {
    desktops(station).into_iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

/// `f` on the process's place, WinSta0\Default if it was never set.
fn with_place<R>(proc: &Process, f: impl FnOnce(&mut Place) -> R) -> R {
    let mut place = proc.place.lock();
    f(place.get_or_insert_with(|| Place::new(fixed().station.clone(), fixed().default.clone())))
}

/// Where a child of `parent` starts: the station and desktop `wanted` names
/// (STARTUPINFO's lpDesktop: "station\desktop" or just "desktop"), or its
/// parent's. None: there's no such desktop, or it isn't for programs.
pub fn place_for_child(parent: &Process, wanted: Option<&str>) -> Option<Place> {
    let (station, desktop) = with_place(parent, |p| (p.station.clone(), p.desktop.clone()));
    let Some(name) = wanted.filter(|n| !n.is_empty()) else { return Some(Place::new(station, desktop)) };
    let (station, name) = match name.split_once('\\') {
        Some((s, d)) => (find_station(s)?, d),
        None => (station, name),
    };
    let desktop = find_desktop(&station, name).filter(|d| !Arc::ptr_eq(d, &fixed().winlogon))?;
    Some(Place::new(station, desktop))
}

/// `descriptor` for a desktop. The user's is for programs of low integrity
/// too, as on Windows: they have their windows there, and what they may do to
/// others' is seen to call by call (nt/user.rs, `token::gate`). The station
/// isn't: it has the clipboard.
fn desktop_descriptor(d: &Arc<Desktop>) -> Option<Descriptor> {
    let own = descriptor(&d.security);
    if Arc::ptr_eq(d, &fixed().default) { own.map(Descriptor::for_low) } else { own }
}

/// Who may use a station or desktop, by the descriptor set on it. One that
/// can't be read lets nobody in.
fn descriptor(security: &Mutex<Vec<u8>>) -> Option<Descriptor> {
    let bytes = security.lock().clone();
    if bytes.is_empty() { Some(Descriptor::for_user()) } else { Descriptor::parse(&bytes).ok() }
}

/// Does `token` have these rights to the station `proc` is on, and to the
/// calling thread's desktop?
pub fn allows(proc: &Process, token: &Token, station: u32, desktop: u32) -> bool {
    let on = with_place(proc, |p| p.station.clone());
    let may = |d: Option<Descriptor>, rights, wanted| wanted == 0 || d.is_some_and(|d| token.check(&d, rights, wanted).is_ok());
    may(descriptor(&on.security), Rights::STATION, station) && may(desktop_descriptor(&current_desktop(proc)), Rights::DESKTOP, desktop)
}

/// A sandbox opening one, or changing who may (WRITE_DAC).
fn may_open(proc: &Process, security: &Mutex<Vec<u8>>, rights: Rights, wanted: u32, name: &str) -> Result<(), i32> {
    let d = descriptor(security).ok_or(ERROR_ACCESS_DENIED)?;
    crate::security::token::may_open(proc, &d, rights, wanted, name).map_err(|_| ERROR_ACCESS_DENIED)
}

/// The calling thread's desktop.
pub fn current_desktop(proc: &Process) -> Arc<Desktop> {
    let own = crate::nt::process::current_thread(proc).and_then(|t| t.desktop.lock().as_ref().map(|(d, _)| d.clone()));
    own.unwrap_or_else(|| with_place(proc, |p| p.desktop.clone()))
}

/// The process has ended: it holds its station and desktop no longer.
pub fn process_exited(proc: &Process) {
    *proc.place.lock() = None;
    for t in proc.threads.lock().iter() {
        *t.desktop.lock() = None;
    }
}

fn give(proc: &Process, object: KernelObjectRef, inherit: bool) -> u32 {
    proc.handles.lock().allocate_ref(object, 0x000F_037F, if inherit { 0 } else { HANDLE_NO_INHERIT })
}

fn station_of(proc: &Process, h: u64) -> Option<Arc<Station>> {
    match crate::nt::process::object(proc, h)? {
        KernelObjectRef::Station(s) => Some(s),
        _ => None,
    }
}

fn desktop_of(proc: &Process, h: u64) -> Option<Arc<Desktop>> {
    match crate::nt::process::object(proc, h)? {
        KernelObjectRef::Desktop(d) => Some(d),
        _ => None,
    }
}

/// `held` if it's still a handle to `d` (a program may have closed it with
/// CloseHandle), or a new one.
fn desktop_handle(proc: &Process, held: u32, d: &Arc<Desktop>) -> u32 {
    match desktop_of(proc, held as u64) {
        Some(o) if Arc::ptr_eq(&o, d) => held,
        _ => give(proc, KernelObjectRef::Desktop(d.clone()), true),
    }
}

/// Is `h` the handle a thread of the process is on its desktop by?
fn desktop_in_use(proc: &Process, h: u32) -> bool {
    with_place(proc, |p| p.desktop_handle == h)
        || proc.threads.lock().iter().any(|t| t.desktop.lock().as_ref().is_some_and(|(_, held)| *held == h))
}

fn read_name(p: u64) -> Result<String, i32> {
    let name = crate::nt::ipc::read_name(p).ok_or(ERROR_NOACCESS)?;
    if name.is_empty() || name.contains('\\') {
        return Err(ERROR_INVALID_NAME);
    }
    Ok(name)
}

fn write_u64s(p: u64, v: &[u64]) -> i32 {
    if !ptr_ok(p, v.len() * 8) {
        return ERROR_NOACCESS;
    }
    for (i, &v) in v.iter().enumerate() {
        unsafe { core::ptr::write_unaligned((p as *mut u64).add(i), v) };
    }
    ERROR_SUCCESS
}

/// `data` into the caller's buffer, and its size to `needed`.
fn write_out(data: &[u8], out: u64, size: u64, needed: u64) -> i32 {
    if needed != 0 {
        if !ptr_ok(needed, 4) {
            return ERROR_NOACCESS;
        }
        unsafe { core::ptr::write_unaligned(needed as *mut u32, data.len() as u32) };
    }
    if (size as usize) < data.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !ptr_ok(out, data.len()) {
        return ERROR_NOACCESS;
    }
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out as *mut u8, data.len()) };
    ERROR_SUCCESS
}

fn wide_z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

/// VEIL_WINSTA(op, a, b, c, d, e).
pub fn call(proc: &Arc<Process>, what: u64, a: u64, b: u64, c: u64) -> NtStatus {
    let (d, e) = (stack(4).unwrap_or(0), stack(5).unwrap_or(0));
    run(proc, what, a, b, c, d, e).unwrap_or_else(|e| e)
}

fn run(proc: &Arc<Process>, what: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> Result<i32, i32> {
    // The object `h` names, of either sort.
    let object = |h: u64| match crate::nt::process::object(proc, h) {
        Some(o @ (KernelObjectRef::Station(_) | KernelObjectRef::Desktop(_))) => Ok(o),
        _ => Err(ERROR_INVALID_HANDLE),
    };
    // Checked before anything is made: a handle nobody was told of leaks.
    let out_ok = |p: u64, n: usize| if ptr_ok(p, n * 8) { Ok(()) } else { Err(ERROR_NOACCESS) };
    Ok(match what {
        op::PROCESS_STATION => {
            out_ok(a, 1)?;
            let h = with_place(proc, |p| {
                let good = station_of(proc, p.station_handle as u64).is_some_and(|s| Arc::ptr_eq(&s, &p.station));
                if !good {
                    p.station_handle = give(proc, KernelObjectRef::Station(p.station.clone()), true);
                }
                p.station_handle
            });
            write_u64s(a, &[h as u64])
        }
        op::SET_PROCESS_STATION => {
            let s = station_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?;
            with_place(proc, |p| {
                p.station = s;
                p.station_handle = a as u32;
            });
            ERROR_SUCCESS
        }
        op::CREATE_STATION => {
            out_ok(d, 2)?;
            let name = if a == 0 { String::new() } else { crate::nt::ipc::read_name(a).ok_or(ERROR_NOACCESS)? };
            // Unnamed: after the logon session, one for each.
            let name = if name.is_empty() { String::from("Service-0x0-3e9$") } else { name };
            if name.contains('\\') {
                return Err(ERROR_INVALID_NAME);
            }
            let (station, existed) = match find_station(&name) {
                Some(_) if b != 0 => return Err(ERROR_ALREADY_EXISTS),
                Some(s) => (s, true),
                None => {
                    let s = Arc::new(Station { name, desktops: Mutex::new(Vec::new()), security: Mutex::new(Vec::new()) });
                    STATIONS.lock().push(Arc::downgrade(&s));
                    (s, false)
                }
            };
            let h = give(proc, KernelObjectRef::Station(station), c != 0);
            write_u64s(d, &[h as u64, existed as u64])
        }
        op::OPEN_STATION => {
            out_ok(c, 1)?;
            let s = find_station(&read_name(a)?).ok_or(ERROR_FILE_NOT_FOUND)?;
            may_open(proc, &s.security, Rights::STATION, Rights::STATION.read, &s.name)?;
            write_u64s(c, &[give(proc, KernelObjectRef::Station(s), b != 0) as u64])
        }
        op::CLOSE_STATION => {
            station_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?;
            if with_place(proc, |p| p.station_handle == a as u32) {
                return Err(ERROR_BUSY);
            }
            proc.close_handle(a as u32);
            ERROR_SUCCESS
        }
        op::CREATE_DESKTOP => {
            out_ok(c, 2)?;
            let name = read_name(a)?;
            let station = with_place(proc, |p| p.station.clone());
            let (desktop, existed) = match find_desktop(&station, &name) {
                Some(d) if Arc::ptr_eq(&d, &fixed().winlogon) => return Err(ERROR_ACCESS_DENIED),
                Some(d) => (d, true),
                None => {
                    let d = Arc::new(Desktop { name, station: station.clone(), security: Mutex::new(Vec::new()) });
                    station.desktops.lock().push(Arc::downgrade(&d));
                    (d, false)
                }
            };
            write_u64s(c, &[give(proc, KernelObjectRef::Desktop(desktop), b != 0) as u64, existed as u64])
        }
        op::OPEN_DESKTOP => {
            out_ok(c, 1)?;
            let station = with_place(proc, |p| p.station.clone());
            let d = find_desktop(&station, &read_name(a)?).ok_or(ERROR_FILE_NOT_FOUND)?;
            if Arc::ptr_eq(&d, &fixed().winlogon) {
                return Err(ERROR_ACCESS_DENIED);
            }
            may_open(proc, &d.security, Rights::DESKTOP, Rights::DESKTOP.read, &d.name)?;
            write_u64s(c, &[give(proc, KernelObjectRef::Desktop(d), b != 0) as u64])
        }
        op::OPEN_INPUT_DESKTOP => {
            out_ok(b, 1)?;
            // Only from the station that has the screen.
            if !with_place(proc, |p| Arc::ptr_eq(&p.station, &fixed().station)) {
                return Err(ERROR_ACCESS_DENIED);
            }
            write_u64s(b, &[give(proc, KernelObjectRef::Desktop(fixed().default.clone()), a != 0) as u64])
        }
        op::CLOSE_DESKTOP => {
            desktop_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?;
            if desktop_in_use(proc, a as u32) {
                return Err(ERROR_BUSY);
            }
            proc.close_handle(a as u32);
            ERROR_SUCCESS
        }
        op::THREAD_DESKTOP => {
            out_ok(b, 1)?;
            // This process's threads: the handle is one it has already.
            let t = proc.threads.lock().iter().find(|t| t.tid as u64 == a).cloned().ok_or(ERROR_INVALID_PARAMETER)?;
            let mut own = t.desktop.lock();
            let h = match own.as_mut() {
                Some((desktop, held)) => {
                    *held = desktop_handle(proc, *held, desktop);
                    *held
                }
                None => with_place(proc, |p| {
                    p.desktop_handle = desktop_handle(proc, p.desktop_handle, &p.desktop);
                    p.desktop_handle
                }),
            };
            write_u64s(b, &[h as u64])
        }
        op::SET_THREAD_DESKTOP => {
            let d = desktop_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?;
            let t = crate::nt::process::current_thread(proc).ok_or(ERROR_INVALID_HANDLE)?;
            // Its windows can't move with it.
            if !Arc::ptr_eq(&current_desktop(proc), &d) && crate::nt::user::thread_has_windows(t.tid) {
                return Err(ERROR_BUSY);
            }
            *t.desktop.lock() = Some((d, a as u32));
            ERROR_SUCCESS
        }
        op::INFO => {
            const UOI_FLAGS: u64 = 1;
            const UOI_NAME: u64 = 2;
            const UOI_TYPE: u64 = 3;
            const UOI_USER_SID: u64 = 4;
            const UOI_IO: u64 = 6;
            const WSF_VISIBLE: u32 = 1;
            let o = object(a)?;
            // On the screen, and so with a user in front of it.
            let visible = match &o {
                KernelObjectRef::Station(s) => Arc::ptr_eq(s, &fixed().station),
                KernelObjectRef::Desktop(d) => d.on_screen(),
                _ => false,
            };
            let data = match b {
                // USEROBJECTFLAGS: fInherit, fReserved, dwFlags.
                UOI_FLAGS => {
                    let inherit = proc.handles.lock().inheritable(a as u32).unwrap_or(false);
                    let flags = if visible && matches!(o, KernelObjectRef::Station(_)) { WSF_VISIBLE } else { 0 };
                    [inherit as u32, 0, flags].iter().flat_map(|v| v.to_le_bytes()).collect()
                }
                UOI_NAME => wide_z(match &o {
                    KernelObjectRef::Station(s) => &s.name,
                    KernelObjectRef::Desktop(d) => &d.name,
                    _ => "",
                }),
                UOI_TYPE => wide_z(if matches!(o, KernelObjectRef::Station(_)) { "WindowStation" } else { "Desktop" }),
                // The user signed in there: none on a station with no screen.
                UOI_USER_SID => {
                    let station = match &o {
                        KernelObjectRef::Desktop(d) => d.station.clone(),
                        KernelObjectRef::Station(s) => s.clone(),
                        _ => return Err(ERROR_INVALID_HANDLE),
                    };
                    if Arc::ptr_eq(&station, &fixed().station) { nt_abi::USER_SID.to_vec() } else { Vec::new() }
                }
                UOI_IO if matches!(o, KernelObjectRef::Desktop(_)) => (visible as u32).to_le_bytes().to_vec(),
                // UOI_HEAPSIZE among them: desktops have no heap here.
                _ => return Err(ERROR_INVALID_PARAMETER),
            };
            write_out(&data, c, d, e)
        }
        op::GET_SECURITY => {
            let data = match object(a)? {
                KernelObjectRef::Station(s) => s.security.lock().clone(),
                KernelObjectRef::Desktop(d) => d.security.lock().clone(),
                _ => return Err(ERROR_INVALID_HANDLE),
            };
            write_out(&data, b, c, d)
        }
        op::SET_SECURITY => {
            let o = object(a)?;
            let n = c as usize;
            if n > MAX_SECURITY {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if !ptr_ok(b, n) {
                return Err(ERROR_NOACCESS);
            }
            let data = unsafe { core::slice::from_raw_parts(b as *const u8, n) }.to_vec();
            const WRITE_DAC_OWNER: u32 = 0xC_0000;
            match &o {
                KernelObjectRef::Station(s) => may_open(proc, &s.security, Rights::STATION, WRITE_DAC_OWNER, &s.name)?,
                KernelObjectRef::Desktop(d) => may_open(proc, &d.security, Rights::DESKTOP, WRITE_DAC_OWNER, &d.name)?,
                _ => {}
            }
            match o {
                KernelObjectRef::Station(s) => *s.security.lock() = data,
                KernelObjectRef::Desktop(d) => *d.security.lock() = data,
                _ => return Err(ERROR_INVALID_HANDLE),
            }
            ERROR_SUCCESS
        }
        op::ENUM => {
            let name = if a == 0 {
                stations().get(b as usize).map(|s| s.name.clone())
            } else {
                let s = station_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?;
                desktops(&s).get(b as usize).map(|d| d.name.clone())
            };
            write_out(&wide_z(&name.ok_or(ERROR_NO_MORE_ITEMS)?), c, d.saturating_mul(2), 0)
        }
        op::SWITCH_DESKTOP => {
            if desktop_of(proc, a).ok_or(ERROR_INVALID_HANDLE)?.on_screen() { ERROR_SUCCESS } else { ERROR_NOT_SUPPORTED }
        }
        _ => ERROR_INVALID_PARAMETER,
    })
}
