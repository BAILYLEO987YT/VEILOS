// -----| Security Mode for Windows programs |-----
//
// Every Windows process carries a capability set (capability.rs). It's set
// when the process starts: a program started from the desktop gets what the
// signed-in user's role allows (`caps_for_new`), a child what its parent has.
// The NT services check it (`require`) where a program reaches past itself:
//
//   fs.write    open a disk file for writing, create, replace or truncate one
//   fs.modify   delete or rename (DELETE access, delete-on-close, NtDeleteFile)
//   fs.read     open a disk file at all
//   proc.fork   start a program
//   proc.kill   end a process outside its own family
//   proc.trace  read, write, map or allocate another process's memory, or
//               start a thread in it, outside its own family
//   net.connect / net.bind   reach or listen beyond this machine (nt/socket.rs)
//   gpu.submit  windows and 3D drawing
//
// "Its own family" is the process, its ancestors and its descendants: Git
// Bash's fork copies memory between parent and child, and programs end
// their own children. (Windows lets any process of the same user do these.)
// Anything denied answers STATUS_ACCESS_DENIED, which programs see as
// ERROR_ACCESS_DENIED, as on Windows. Each (process, capability) denial is
// logged once and shown as a notification.
//
// Performance Mode (P5) keeps the role's limits (a guest still can't write
// or reach the network) and relaxes only what Windows doesn't check either:
// between processes of the signed-in user, ending one or using its memory
// needs nothing.

use alloc::collections::BTreeSet;
use spin::Mutex;

use crate::security::capability::{Capability, CapabilitySet};
use crate::sched::process::Process;
use nt_abi::{status, NtStatus};

/// What every Windows program needs to run at all: read files, run
/// images, its own IPC and shared memory, draw.
const WIN32_BASE: u64 = Capability::FsRead.bit()
    | Capability::FsExec.bit()
    | Capability::IpcCreate.bit()
    | Capability::IpcSend.bit()
    | Capability::IpcReceive.bit()
    | Capability::IpcSharedMemory.bit()
    | Capability::GpuSubmit.bit()
    | Capability::GpuShader.bit();

/// What a role may add to that.
pub(crate) const WIN32_BY_ROLE: u64 = Capability::FsWrite.bit()
    | Capability::FsModify.bit()
    | Capability::NetConnect.bit()
    | Capability::NetBind.bit()
    | Capability::ProcFork.bit()
    | Capability::ProcKill.bit()
    | Capability::ProcTrace.bit()
    | Capability::MeshOffload.bit();

/// The capabilities of a new Windows process: its parent's (a live Win32
/// parent), else what the signed-in user's role allows. Nobody signed in
/// (boot-time tests) counts as the root account.
pub fn caps_for_new(parent_pid: u32) -> CapabilitySet {
    if parent_pid != 0 {
        // The parent's own set, as it is now (inherit_for_child keeps only
        // the inheritable bits, which nothing sets: a child would get none).
        if let Some(p) = crate::sched::process::PROCESSOR.lock().find(parent_pid) {
            let caps = p.capabilities.lock();
            let mut child = CapabilitySet::new(caps.permitted);
            child.effective = caps.effective;
            return child;
        }
    }
    let (user, logged_in) = {
        let s = crate::security::users::SESSION.lock();
        (s.username.clone(), s.logged_in)
    };
    let role_caps = if logged_in {
        crate::security::users::USER_DB.lock().capability_set_for(&user).permitted
    } else {
        u64::MAX
    };
    CapabilitySet::new(WIN32_BASE | (role_caps & WIN32_BY_ROLE))
}

static DENIED: Mutex<BTreeSet<(u32, u64)>> = Mutex::new(BTreeSet::new());

/// Process `pid` ended (loader::on_process_exit): its denials are over.
pub fn process_exited(pid: u32) {
    DENIED.lock().retain(|&(p, _)| p != pid);
}

/// Ok if `proc` has `cap` (or Performance Mode is on), else ACCESS_DENIED,
/// logged and shown once per process and capability.
pub fn require(proc: &Process, cap: Capability, what: &str) -> Result<(), NtStatus> {
    if proc.capabilities.lock().has(cap) {
        return Ok(());
    }
    let first = {
        let mut d = DENIED.lock();
        if d.len() > 4096 {
            d.clear();
        }
        d.insert((proc.pid, cap.bit()))
    };
    audit(proc.pid, &alloc::format!("denied {} (needs {})", what, cap.name()));
    if first {
        crate::serial_println!("[SECURITY] pid {}: {} denied (needs {})", proc.pid, what, cap.name());
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Security",
            &alloc::format!("A program was denied {} ({})", what, cap.name()),
        );
    }
    Err(status::ACCESS_DENIED)
}

/// `require` as an NtStatus: SUCCESS or ACCESS_DENIED.
pub fn check(proc: &Process, cap: Capability, what: &str) -> NtStatus {
    match require(proc, cap, what) {
        Ok(()) => status::SUCCESS,
        Err(s) => s,
    }
}

fn parent_of(pid: u32) -> Option<u32> {
    let p = crate::sched::process::PROCESSOR.lock().find(pid)?;
    let parent = p.parent_pid.load(core::sync::atomic::Ordering::Relaxed);
    (parent != 0).then_some(parent)
}

/// Is `b` an ancestor of `a`? (Parent pids, followed up to 64 steps.)
fn ancestor(a: u32, b: u32) -> bool {
    let mut cur = a;
    for _ in 0..64 {
        match parent_of(cur) {
            Some(p) if p == b => return true,
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

/// `proc` acting on process `target`: itself, an ancestor or a descendant
/// needs nothing more; anything else needs `cap`.
pub fn require_on(proc: &Process, target_pid: u32, cap: Capability, what: &str) -> Result<(), NtStatus> {
    if target_pid == proc.pid || ancestor(proc.pid, target_pid) || ancestor(target_pid, proc.pid) {
        return Ok(());
    }
    // Performance Mode: every program belongs to the signed-in user, which
    // is all Windows asks. The acting program's mode, and the target's: a
    // program held in Security Mode is checked when it reaches out, and
    // reached into only through the check, even on a Performance system.
    if crate::security::policy::performance_of(proc.pid) && crate::security::policy::performance_of(target_pid) {
        return Ok(());
    }
    require(proc, cap, what)
}

// -----| Security Mode's audit log (S5) and system folders (S6) |-----
//
// In Security Mode, what a program does that matters later is written to
// /var/log/audit.log: programs started, connections beyond this machine,
// denials, and changes to the system folders. Lines collect in memory and are
// appended every few seconds from the main loop (`flush_audit`), so no system
// call waits on the disk for them. And /system and /etc (DLLs, users, the
// registry) can be changed only by the root account's programs, as Windows
// keeps C:\Windows from programs that aren't elevated. Performance Mode does
// neither.

const AUDIT_PATH: &str = "/var/log/audit.log";
static AUDIT: Mutex<alloc::vec::Vec<u8>> = Mutex::new(alloc::vec::Vec::new());

/// Record an event of program `pid` (pid 0: the kernel's or the desktop's),
/// if that program runs in Security Mode (its own mode, §10 of
/// NATIVE_ABI_DESIGN.md: a program held in Security Mode is audited on a
/// Performance system too).
pub fn audit(pid: u32, what: &str) {
    if crate::security::policy::performance_of(pid) {
        return;
    }
    record(pid, what);
}

/// A program starting: recorded if the one starting it or the new one runs
/// in Security Mode (a program opened in Security Mode from a Performance
/// desktop is in the log from its start).
pub fn audit_start(parent_pid: u32, pid: u32, what: &str) {
    use crate::security::policy::performance_of;
    if performance_of(parent_pid) && performance_of(pid) {
        return;
    }
    record(parent_pid, what);
}

fn record(pid: u32, what: &str) {
    // The date and time (the shell's reading: the clock chip isn't read
    // here, where any CPU may be), or before there is one, the
    // milliseconds since this start (Logs shows them as uptime).
    let line = match crate::vsh::shell::wall_clock_cached() {
        Some(t) => alloc::format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} pid {}: {}\n",
            t.year, t.month, t.day, t.hour, t.minute, t.second, pid, what),
        None => alloc::format!("{} pid {}: {}\n", crate::arch::time::now_ms(), pid, what),
    };
    let mut a = AUDIT.lock();
    if a.len() < 1 << 20 {
        a.extend_from_slice(line.as_bytes());
    }
}

/// From the main loop (and at power-off with `now_ms` 0): append what has
/// collected to the log, at most every 5 s.
pub fn flush_audit(now_ms: u64) {
    static LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    use core::sync::atomic::Ordering;
    if now_ms != 0 && now_ms.wrapping_sub(LAST.load(Ordering::Relaxed)) < 5_000 {
        return;
    }
    LAST.store(now_ms, Ordering::Relaxed);
    let data = match AUDIT.try_lock() {
        Some(mut a) if !a.is_empty() => core::mem::take(&mut *a),
        _ => return,
    };
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/var");
    let _ = vfs.create_dir("/var/log");
    let ok = match vfs.open(AUDIT_PATH) {
        Ok(f) => {
            let at = f.len();
            f.write_at(at, &data).and_then(|_| f.sync()).is_ok()
        }
        Err(_) => vfs.write_file(AUDIT_PATH, &data).is_ok(),
    };
    if !ok {
        crate::serial_println!("[SECURITY] audit log not written ({} bytes)", data.len());
    }
}

/// /system or /etc, or something in them.
pub fn system_path(path: &str) -> bool {
    let p = crate::fs::vfs::clean_path(path).to_ascii_lowercase();
    ["/system", "/etc"].iter().any(|d| p == *d || p.starts_with(&alloc::format!("{}/", d)))
}

/// A Windows program doing `op` to `path`: who owns it decides
/// (security::access::may_access), in Security and Performance Mode alike.
/// Performance Mode used to open /system and /etc to every program.
/// Denials are logged and shown like a missing capability; changes to
/// system folders are audited.
pub fn require_access(proc: &Process, path: &str, op: crate::security::access::Op) -> Result<(), NtStatus> {
    use crate::security::access::{self, Op};
    if access::may_access(access::process_actor(proc), path, op) {
        // A sandbox's token may allow less than its account. (It's said in
        // the log only: programs try, and mean to be refused.)
        crate::security::token::may_file(proc, path, op)?;
        if op != Op::Read && system_path(path) {
            audit(proc.pid, &alloc::format!("changes {}", path));
        }
        return Ok(());
    }
    let what = match op { Op::Read => "opening", Op::Write => "changing", Op::Delete => "deleting" };
    let first = {
        let mut d = DENIED.lock();
        d.insert((proc.pid, 1u64 << 63 | op as u64))
    };
    audit(proc.pid, &alloc::format!("denied {} {} (owner)", what, path));
    if first {
        crate::serial_println!("[SECURITY] pid {}: {} {} denied (not its user's)", proc.pid, what, path);
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Security",
            &alloc::format!("A program was denied {} {}", what, path),
        );
    }
    Err(status::ACCESS_DENIED)
}

/// Changing `path` (creating, writing, renaming to it): require_access.
pub fn require_change(proc: &Process, path: &str) -> Result<(), NtStatus> {
    require_access(proc, path, crate::security::access::Op::Write)
}

/// The desktop changing `path` for the signed-in user (drag-and-drop copies
/// and moves in desktop.rs): security::access::user_may (their account's
/// capability and who owns it). False is shown as a notification.
pub fn user_may_change(path: &str, deleting: bool) -> bool {
    use crate::security::access::{user_may, Op};
    user_may(path, if deleting { Op::Delete } else { Op::Write })
}

// -----| W^X (Security Mode) |-----
//
// No memory is writable and executable at once. A program that allocates some
// so, or asks for it later (PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY),
// gets pages that are one or the other, on every CPU: writable first, and
// turned by the fault when they're used the other way (nt/demand.rs, `swap`).
// Every program made with Delphi has such memory, for its windows' procedures,
// Inno Setup's installers among them. It gives a program nothing new: writing
// code and then making it executable (RW, then RX) is allowed. An instruction
// that writes to the page it's on is let do that alone. Mapping a section so
// answers STATUS_DYNAMIC_CODE_BLOCKED, as Windows' Arbitrary Code Guard does. Programs
// that generate code at run time (JavaScript, Java and .NET runtimes,
// browsers) are exempt: a built-in list, and /etc/wx-exempt.txt (one program
// name per line; /etc changes only by root's programs). So is every program
// built on the MSYS2 or Cygwin runtime (msys-2.0.dll, cygwin1.dll): it needs
// writable code, and Git Bash, and with it claude.exe's shell tool, run on it.

const DYNAMIC_CODE_BLOCKED: NtStatus = 0xC000_0604u32 as i32;
const WX_EXEMPT: &[&str] = &[
    "claude.exe", "node.exe", "bun.exe", "deno.exe", "java.exe", "javaw.exe", "dotnet.exe",
    "firefox.exe", "chrome.exe", "msedge.exe", "brave.exe", "content_shell.exe", "electron.exe", "code.exe",
];
static WX_FILE: Mutex<Option<alloc::vec::Vec<alloc::string::String>>> = Mutex::new(None);

fn wx_exempt(name: &str) -> bool {
    if WX_EXEMPT.contains(&name) {
        return true;
    }
    let mut f = WX_FILE.lock();
    let list = f.get_or_insert_with(|| {
        let text = crate::fs::vfs::VFS.read_file("/etc/wx-exempt.txt").unwrap_or_default();
        core::str::from_utf8(&text).unwrap_or("").lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    });
    list.iter().any(|n| n == name)
}

/// Is `protect` writable and executable, in Security Mode, for a program that
/// isn't exempt?
pub fn wx_kept_apart(proc: &Process, protect: u32) -> bool {
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;
    const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
    if !matches!(protect & 0xFF, PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) || crate::security::policy::performance_of(proc.pid) {
        return false;
    }
    let (name, cygwin) = match proc.linker.lock().as_ref() {
        Some(l) => (l.exe_name().unwrap_or_default(), l.has_module("msys-2.0.dll") || l.has_module("cygwin1.dll")),
        None => (alloc::string::String::new(), false),
    };
    if cygwin || wx_exempt(&name) {
        return false;
    }
    true
}

/// For mapping a section: refused if it would be both.
pub fn wx_check(proc: &Process, protect: u32) -> Result<(), NtStatus> {
    if !wx_kept_apart(proc, protect) {
        return Ok(());
    }
    let name = proc.linker.lock().as_ref().and_then(|l| l.exe_name()).unwrap_or_default();
    let first = {
        let mut d = DENIED.lock();
        d.insert((proc.pid, u64::MAX))
    };
    if first {
        crate::serial_println!("[SECURITY] pid {} ({}): writable and executable memory refused (W^X)", proc.pid, name);
        audit(proc.pid, &alloc::format!("{}: writable and executable memory refused", name));
    }
    Err(DYNAMIC_CODE_BLOCKED)
}
