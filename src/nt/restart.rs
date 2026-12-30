//! Files to delete or move when the PC next starts: MoveFileEx's
//! MOVEFILE_DELAY_UNTIL_REBOOT, which installers use for files that are in
//! use, and for their own temporary ones.
//!
//! The list is VEILOS's own (`/etc/restart.lst`, which only the kernel
//! writes), with who asked for each: they must be allowed to do it when they
//! ask, and again when it's done. Windows keeps its list in the registry,
//! where programs look to see whether a restart is waited for, so what is
//! asked for is shown there too. Any program can write to the registry here,
//! so it's never read from there.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::security::access::{may_access, Actor, Op};
use crate::security::kept;

const LIST: &str = "/etc/restart.lst";
const HEAD: &str = "VEILOS restart 1";
/// Nobody asks for this many by using the PC.
const MOST: usize = 4096;
const KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager";
const VALUE: &str = "PendingFileRenameOperations";
const REG_MULTI_SZ: u32 = 7;

struct Change {
    uid: u32,
    /// May what is at `to` be replaced?
    replace: bool,
    from: String,
    /// Nowhere: it's deleted.
    to: Option<String>,
}

/// Held while the list is read and written.
static WRITING: Mutex<()> = Mutex::new(());

fn read() -> Vec<Change> {
    let Ok(bytes) = VFS.read_file(LIST) else { return Vec::new() };
    let Some(text) = kept::open(&bytes, |t| t.starts_with(HEAD)) else {
        crate::serial_println!("[RESTART] {} is damaged: nothing in it is done", LIST);
        return Vec::new();
    };
    text.lines().skip(1).filter_map(line).collect()
}

/// A line: uid, replace, from, to, with tabs between (no path has one).
fn line(l: &str) -> Option<Change> {
    let mut f = l.split('\t');
    let (uid, replace, from, to) = (f.next()?.parse().ok()?, f.next()? == "1", f.next()?, f.next()?);
    Some(Change { uid, replace, from: String::from(from), to: (!to.is_empty()).then(|| String::from(to)) })
}

/// Do this when the PC next starts. The caller has asked whether `uid` may.
pub fn add(uid: u32, from: &str, to: Option<&str>, replace: bool) -> NtStatus {
    let _writing = WRITING.lock();
    let mut list = read();
    if list.len() >= MOST {
        return status::NO_MEMORY;
    }
    list.push(Change { uid, replace, from: String::from(from), to: to.map(String::from) });
    let mut text = format!("{HEAD}\n");
    for c in &list {
        text.push_str(&format!("{}\t{}\t{}\t{}\n", c.uid, c.replace as u8, c.from, c.to.as_deref().unwrap_or("")));
    }
    if VFS.write_file(LIST, kept::seal(&text).as_bytes()).is_err() {
        return status::ACCESS_DENIED;
    }
    show(&list);
    status::SUCCESS
}

/// What is waited for, where Windows programs look.
fn show(list: &[Change]) {
    let dos = |p: &str| format!("\\??\\C:{}", p.replace('/', "\\"));
    let mut data = Vec::new();
    for c in list {
        let to = c.to.as_ref().map_or(String::new(), |t| format!("{}{}", if c.replace { "!" } else { "" }, dos(t)));
        for s in [dos(&c.from), to] {
            data.extend(s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()));
        }
    }
    data.extend([0, 0]);
    if crate::nt::registry::kernel_key(KEY, true).is_some() {
        crate::nt::registry::kernel_set(KEY, VALUE, REG_MULTI_SZ, data);
    }
}

fn carry_out(c: &Change) -> Result<(), &'static str> {
    let who = Actor::of_uid(c.uid);
    let Some(at) = VFS.stat(&c.from) else { return Err("isn't there") };
    if !may_access(who, &c.from, Op::Delete) {
        return Err("may not be changed by who asked");
    }
    let Some(to) = &c.to else {
        if at.is_dir && !VFS.list_dir(&c.from).unwrap_or_default().is_empty() {
            return Err("isn't empty");
        }
        return VFS.delete_file(&c.from).map_err(|_| "can't be deleted");
    };
    if !may_access(who, to, Op::Write) {
        return Err("may not go there");
    }
    if !c.from.eq_ignore_ascii_case(to) {
        if let Some(there) = VFS.stat(to) {
            if !c.replace || there.is_dir || !may_access(who, to, Op::Delete) {
                return Err("would replace what's there");
            }
            VFS.delete_file(to).map_err(|_| "can't replace what's there")?;
        }
    }
    VFS.rename(&c.from, to).map_err(|_| "can't be moved")
}

/// At start, before any program: do what was asked for, in that order.
pub fn at_start() {
    if VFS.stat(LIST).is_none() {
        return;
    }
    for c in read() {
        match carry_out(&c) {
            Ok(()) => crate::serial_println!("[RESTART] {} {}", if c.to.is_some() { "moved" } else { "deleted" }, c.from),
            Err(why) => crate::serial_println!("[RESTART] {} {}", c.from, why),
        }
    }
    if VFS.delete_file(LIST).is_err() {
        crate::serial_println!("[RESTART] {} can't be deleted", LIST);
    }
    crate::nt::registry::kernel_delete(KEY, Some(VALUE));
}
