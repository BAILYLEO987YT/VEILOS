//! Sign-in methods (ACCOUNTS_DESIGN.md section 3, stage A7).
//!
//! Every way of meeting a sign-in step is a method in one registry: the two
//! built-in ones (password and PIN, checked in users.rs) and plug-in
//! methods. A plug-in method is a Windows kernel driver (`.sys`) that an
//! admin installs with `SIGNIN INSTALL`: VEILOS keeps its own copy under
//! `/etc/signin/` and loads it at boot, before the login screen. From its
//! DriverEntry the driver calls `VeilRegisterSignInMethod` (found with
//! `MmGetSystemRoutineAddress`) once per method it offers.
//!
//! What a driver can't do:
//! - register while it isn't being loaded as an installed sign-in method
//!   (a graphics driver loaded with DRIVER LOAD can't add a way in);
//! - replace password or PIN, or take a name already used;
//! - be the only way into an account: a plug-in method is always an
//!   alternative in a step that also has the account's password or PIN;
//! - sign in to an account whose password an admin set (must change): only
//!   the password or PIN, until the holder replaces it.
//!
//! Like every driver it runs in the kernel and is trusted that far: it can
//! read memory, and a fault in it is a fault in the kernel. That is why only
//! admins install methods, and why scripts never can.
//!
//! The interface (C, Microsoft x64 calling convention):
//!
//! ```c
//! typedef struct VEIL_SIGNIN_METHOD {
//!     ULONG Size;             // sizeof(VEIL_SIGNIN_METHOD): 56
//!     ULONG Version;          // 1
//!     PCWSTR Name;            // id: a-z, 0-9 and '-', at most 24
//!     PCWSTR Label;           // shown to people, at most 40 characters
//!     ULONG Prompt;           // 0: a text field; 1: waits for a device
//!     ULONG Flags;            // 1: Verify gives a stable secret (16-64 bytes)
//!     NTSTATUS (*Enroll)(PVOID Context, PCWSTR User, PCWSTR Input,
//!                        PUCHAR Data, ULONG DataMax, PULONG DataLength);
//!     NTSTATUS (*Verify)(PVOID Context, PCWSTR User, const UCHAR *Data,
//!                        ULONG DataLength, PCWSTR Input, PUCHAR Secret,
//!                        ULONG SecretMax, PULONG SecretLength);
//!     PVOID Context;
//! } VEIL_SIGNIN_METHOD;
//! NTSTATUS VeilRegisterSignInMethod(const VEIL_SIGNIN_METHOD *Method);
//! ```
//!
//! Enroll sets the method up for `User` (Input: what they typed; empty for a
//! device) and returns up to 512 bytes VEILOS keeps with the account. Verify
//! gets them back with what was typed at sign-in (empty for a device) and
//! returns STATUS_SUCCESS if it matches, with the secret if the method has
//! one: it then gets its own key slot, so signing in with it also opens the
//! user's saved keys. Both are called at PASSIVE_LEVEL from the sign-in
//! screens and the terminal, and should come back within a few seconds.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

/// What VEILOS keeps per method of an account, at most.
pub const DATA_MAX: usize = 512;
/// The longest secret a method may give (a key slot's input).
pub const SECRET_MAX: usize = 64;
/// The shortest secret that gets a key slot.
pub const SECRET_MIN: usize = 16;
const NAME_MAX: usize = 24;
const LABEL_MAX: usize = 40;

/// Where installed methods live (root-only: `/etc`).
pub const DIR: &str = "/etc/signin";
/// The installed drivers: `file|method,method` per line.
pub const LIST: &str = "/etc/signin/methods.vdb";

/// How a method asks for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// Something typed into the step's field.
    Text,
    /// Nothing typed: the method waits for its device when Sign in is
    /// pressed with the field empty.
    Device,
}

#[derive(Clone, Copy, Debug)]
enum Impl {
    Builtin,
    Driver { enroll: usize, verify: usize, context: usize },
}

/// A method in the registry.
#[derive(Clone, Debug)]
pub struct MethodInfo {
    pub name: String,
    pub label: String,
    pub prompt: Prompt,
    /// Verify gives a secret (a key slot can be made for it).
    pub gives_secret: bool,
    /// The driver that registered it; None for password and PIN.
    pub driver: Option<String>,
    imp: Impl,
}

static METHODS: Mutex<Vec<MethodInfo>> = Mutex::new(Vec::new());
/// The installed driver being loaded now (the only one that may register).
static LOADING: Mutex<Option<String>> = Mutex::new(None);

fn builtins() -> [MethodInfo; 2] {
    [
        MethodInfo { name: String::from("password"), label: String::from("Password"), prompt: Prompt::Text, gives_secret: true, driver: None, imp: Impl::Builtin },
        MethodInfo { name: String::from("pin"), label: String::from("PIN"), prompt: Prompt::Text, gives_secret: true, driver: None, imp: Impl::Builtin },
    ]
}

/// Every method: password and PIN first, then the installed ones.
pub fn list() -> Vec<MethodInfo> {
    let mut all: Vec<MethodInfo> = builtins().into();
    all.extend(METHODS.lock().iter().cloned());
    all
}

/// An installed (plug-in) method, if it is loaded.
pub fn find(name: &str) -> Option<MethodInfo> {
    METHODS.lock().iter().find(|m| m.name == name).cloned()
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= NAME_MAX
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && n != "password" && n != "pin"
}

// =====================================================================
// -----| the driver side |-----
// =====================================================================

/// VEIL_SIGNIN_METHOD, as a driver hands it over.
#[repr(C)]
struct RawMethod {
    size: u32,
    version: u32,
    name: *const u16,
    label: *const u16,
    prompt: u32,
    flags: u32,
    enroll: usize,
    verify: usize,
    context: usize,
}
const RAW_SIZE: u32 = 56;
const _: () = assert!(core::mem::size_of::<RawMethod>() == RAW_SIZE as usize);

const STATUS_SUCCESS: i32 = 0;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
const STATUS_REVISION_MISMATCH: i32 = 0xC000_0059u32 as i32;

/// A NUL-terminated UTF-16 string from a driver, at most `max` characters
/// (None: null, too long, or not printable).
fn wide(p: *const u16, max: usize) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..=max {
        let c = unsafe { p.add(i).read_unaligned() };
        if c == 0 {
            let s = String::from_utf16(&units).ok()?;
            return (!s.chars().any(|c| c.is_control())).then_some(s);
        }
        units.push(c);
    }
    None
}

/// A string for a driver: UTF-16, NUL-terminated.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// VeilRegisterSignInMethod: exported to drivers (nt/ntos/exports.rs).
#[allow(non_snake_case)]
pub extern "win64" fn VeilRegisterSignInMethod(method: *const u8) -> i32 {
    let Some(driver) = LOADING.lock().clone() else {
        crate::serial_println!("[SIGNIN] a driver that isn't an installed sign-in method tried to register one; refused");
        return STATUS_ACCESS_DENIED;
    };
    if method.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let raw = unsafe { (method as *const RawMethod).read_unaligned() };
    if raw.version != 1 || raw.size < RAW_SIZE {
        crate::serial_println!("[SIGNIN] {}: interface version {} (size {}) not supported", driver, raw.version, raw.size);
        return STATUS_REVISION_MISMATCH;
    }
    let (Some(name), Some(label)) = (wide(raw.name, NAME_MAX), wide(raw.label, LABEL_MAX)) else {
        return STATUS_INVALID_PARAMETER;
    };
    let prompt = match raw.prompt {
        0 => Prompt::Text,
        1 => Prompt::Device,
        _ => return STATUS_INVALID_PARAMETER,
    };
    if !valid_name(&name) || label.is_empty() || raw.enroll == 0 || raw.verify == 0 {
        crate::serial_println!("[SIGNIN] {}: method '{}' refused (name, label or functions)", driver, name);
        return STATUS_INVALID_PARAMETER;
    }
    let mut methods = METHODS.lock();
    if methods.iter().any(|m| m.name == name) {
        crate::serial_println!("[SIGNIN] {}: method '{}' already exists; refused", driver, name);
        return STATUS_OBJECT_NAME_COLLISION;
    }
    crate::serial_println!("[SIGNIN] {}: method '{}' ({}) registered", driver, name, label);
    methods.push(MethodInfo {
        name,
        label,
        prompt,
        gives_secret: raw.flags & 1 != 0,
        driver: Some(driver),
        imp: Impl::Driver { enroll: raw.enroll, verify: raw.verify, context: raw.context },
    });
    STATUS_SUCCESS
}

/// The driver `driver` is being unloaded: its methods go first, so nothing
/// calls into code that is gone. (nt/ntos/image.rs)
pub fn forget_driver(driver: &str) {
    let mut methods = METHODS.lock();
    let before = methods.len();
    methods.retain(|m| m.driver.as_deref() != Some(driver));
    if methods.len() != before {
        crate::serial_println!("[SIGNIN] {}: {} method(s) removed", driver, before - methods.len());
    }
}

type EnrollFn = extern "win64" fn(usize, *const u16, *const u16, *mut u8, u32, *mut u32) -> i32;
type VerifyFn = extern "win64" fn(usize, *const u16, *const u8, u32, *const u16, *mut u8, u32, *mut u32) -> i32;

/// Set `method` up for `user`: the data to keep with the account.
pub fn enroll(method: &str, user: &str, input: &str) -> Result<Vec<u8>, String> {
    let m = find(method).ok_or_else(|| format!("'{}' isn't installed", method))?;
    let Impl::Driver { enroll, context, .. } = m.imp else {
        return Err(String::from("password and PIN are set with PASSWD"));
    };
    let f: EnrollFn = unsafe { core::mem::transmute(enroll) };
    let (u, i) = (to_wide(user), to_wide(input));
    let mut data = alloc::vec![0u8; DATA_MAX];
    let mut len: u32 = 0;
    let status = f(context, u.as_ptr(), i.as_ptr(), data.as_mut_ptr(), DATA_MAX as u32, &mut len);
    crate::nt::ntos::ke::set_irql(0);
    if status < 0 {
        return Err(format!("{} refused ({:#010x})", m.label, status as u32));
    }
    if len as usize > DATA_MAX {
        return Err(format!("{} returned too much data", m.label));
    }
    data.truncate(len as usize);
    Ok(data)
}

/// Does `input` meet `method` for `user`, given its kept data? Some(secret
/// if it gives one) when it does. A method that isn't installed (or loaded)
/// never does.
pub fn verify(method: &str, user: &str, data: &[u8], input: &str) -> Option<Option<Vec<u8>>> {
    let m = find(method)?;
    let Impl::Driver { verify, context, .. } = m.imp else { return None };
    // A text method gets what was typed; a device method an empty field
    // (Sign in pressed with nothing typed).
    match m.prompt {
        Prompt::Text if input.is_empty() => return None,
        Prompt::Device if !input.is_empty() => return None,
        _ => {}
    }
    let f: VerifyFn = unsafe { core::mem::transmute(verify) };
    let (u, i) = (to_wide(user), to_wide(input));
    let mut secret = [0u8; SECRET_MAX];
    let mut len: u32 = 0;
    let status = f(context, u.as_ptr(), data.as_ptr(), data.len() as u32, i.as_ptr(), secret.as_mut_ptr(), SECRET_MAX as u32, &mut len);
    crate::nt::ntos::ke::set_irql(0);
    let out = if status < 0 {
        None
    } else if m.gives_secret && (SECRET_MIN..=SECRET_MAX).contains(&(len as usize)) {
        Some(Some(secret[..len as usize].to_vec()))
    } else {
        Some(None)
    };
    secret.iter_mut().for_each(|b| *b = 0);
    out
}

// =====================================================================
// -----| installing |-----
// =====================================================================

/// The installed drivers and the methods each registered last time.
fn read_list() -> Vec<(String, String)> {
    let Ok(bytes) = crate::fs::vfs::VFS.read_file(LIST) else { return Vec::new() };
    String::from_utf8_lossy(&bytes).lines()
        .map(|l| l.trim())
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('|'))
        .map(|(f, n)| (String::from(f.trim()), String::from(n.trim())))
        .filter(|(f, _)| !f.is_empty())
        .collect()
}

fn write_list(list: &[(String, String)]) -> Result<(), String> {
    let mut text = String::from("# Installed sign-in methods (SIGNIN INSTALL): driver file | methods\n");
    for (f, n) in list {
        text.push_str(&format!("{}|{}\n", f, n));
    }
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir(DIR);
    vfs.write_file(LIST, text.as_bytes()).map_err(|e| format!("{} not written: {:?}", LIST, e))
}

/// The driver name ntos gives `file` (its stem, lower case).
fn driver_name(file: &str) -> String {
    file.trim_end_matches(".sys").trim_end_matches(".SYS").to_ascii_lowercase()
}

/// Load one installed driver, letting it register: the methods it did.
fn load_one(file: &str) -> Result<Vec<String>, String> {
    let driver = driver_name(file);
    *LOADING.lock() = Some(driver.clone());
    let loaded = crate::nt::ntos::image::load(&format!("{}/{}", DIR, file));
    *LOADING.lock() = None;
    let (_, status) = loaded?;
    let names: Vec<String> = METHODS.lock().iter().filter(|m| m.driver.as_deref() == Some(driver.as_str())).map(|m| m.name.clone()).collect();
    if status < 0 {
        return Err(format!("its DriverEntry failed ({:#010x})", status as u32));
    }
    Ok(names)
}

/// At boot, before the login screen: load every installed method.
pub fn load_installed() {
    for (file, expected) in read_list() {
        match load_one(&file) {
            Ok(names) => {
                let got = names.join(",");
                if got != expected {
                    crate::serial_println!("[SIGNIN] {}: registered '{}' (installed with '{}')", file, got, expected);
                }
                crate::serial_println!("[SIGNIN] {} loaded: {}", file, if got.is_empty() { "no methods" } else { &got });
            }
            Err(e) => crate::serial_println!("[SIGNIN] {} not loaded: {} (its methods won't sign anyone in)", file, e),
        }
    }
}

/// SIGNIN INSTALL: copy the driver at `path` under /etc/signin, load it,
/// and keep it if it registered at least one method. The caller has
/// checked that the user is an admin who may read `path`.
pub fn install(path: &str) -> Result<Vec<String>, String> {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if !file.ends_with(".sys") || file.len() <= 4 {
        return Err(String::from("a sign-in method is a .sys driver"));
    }
    let mut list = read_list();
    if list.iter().any(|(f, _)| *f == file) {
        return Err(format!("{} is already installed", file));
    }
    let vfs = &crate::fs::vfs::VFS;
    let bytes = vfs.read_file(path).map_err(|e| format!("reading {}: {:?}", path, e))?;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir(DIR);
    // VEILOS's own copy: the file at `path` may be changed later by whoever
    // owns it; /etc can only be changed by the kernel.
    let copy = format!("{}/{}", DIR, file);
    vfs.write_file(&copy, &bytes).map_err(|e| format!("{} not written: {:?}", copy, e))?;
    let names = match load_one(&file) {
        Ok(n) if !n.is_empty() => n,
        Ok(_) => {
            let _ = crate::nt::ntos::image::unload(&driver_name(&file));
            let _ = vfs.delete_file(&copy);
            return Err(String::from("it registered no sign-in method (VeilRegisterSignInMethod); not installed"));
        }
        Err(e) => {
            let _ = vfs.delete_file(&copy);
            return Err(format!("{}; not installed", e));
        }
    };
    list.push((file, names.join(",")));
    write_list(&list)?;
    Ok(names)
}

/// SIGNIN REMOVE: `what` is a method or a driver file. Its methods stop at
/// once (accounts keep them; they fail until it is installed again), the
/// driver is unloaded if it can be, and it no longer loads at boot. Gives
/// the driver file and its methods.
pub fn remove(what: &str) -> Result<(String, Vec<String>), String> {
    let what = what.to_ascii_lowercase();
    let mut list = read_list();
    let at = list.iter().position(|(f, names)| {
        *f == what || driver_name(f) == what || names.split(',').any(|n| n == what)
    }).ok_or_else(|| format!("'{}' isn't an installed sign-in method", what))?;
    let (file, recorded) = list.remove(at);
    let driver = driver_name(&file);
    // What it registers now, or (not loaded) what it registered when installed.
    let mut names: Vec<String> = METHODS.lock().iter().filter(|m| m.driver.as_deref() == Some(driver.as_str())).map(|m| m.name.clone()).collect();
    if names.is_empty() {
        names = recorded.split(',').filter(|n| !n.is_empty()).map(String::from).collect();
    }
    forget_driver(&driver);
    if crate::nt::ntos::image::is_loaded(&driver) {
        if let Err(e) = crate::nt::ntos::image::unload(&driver) {
            // Not unloadable: it stays in memory until restart, with no methods.
            crate::serial_println!("[SIGNIN] {}: {} (stays loaded until restart, without its methods)", driver, e);
        }
    }
    write_list(&list)?;
    let _ = crate::fs::vfs::VFS.delete_file(&format!("{}/{}", DIR, file));
    Ok((file, names))
}

/// The installed drivers (file, methods registered now or at install).
pub fn installed() -> Vec<(String, String)> {
    read_list()
}

/// Bytes as lower-case hex (a method's data in the user file).
pub fn to_hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}
