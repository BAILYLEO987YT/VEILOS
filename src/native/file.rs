// -----| native calls: files and the console |-----
//
// A native app's files are nt::file's SharedFiles, the same objects Windows
// programs open, so each sees the other's writes. Opening needs the ability
// the access asks for (files.read to read or stat, files.write to write,
// create or empty), even in the app's own folder, and then what any program
// of the user's needs: their role's capability (security::mode::require) and
// a say over the file (security::mode::require_access). A file outside the
// app's folder is logged when used (log.rs).
//
// Each read and write asks again for the ability it needs, so a handle
// loses what an ability dropped for good (sec.drop) or a mode switch took
// away allowed.
//
// How a write reaches the disk is the file's, not the app's mode
// (NATIVE_ABI_DESIGN.md §10, perf.writeback): written back by the lazy
// writer (fs/block.rs) when the perf.writeback grant is in force or the file
// is in a folder the app marked as scratch (veil_file_scratch), else written
// through, in Performance Mode too. veil_file_sync puts it on the disk.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use veil_abi::{ability, file_kind, open, status, FileEntry, FileInfo, Handle, Status};

use super::{log, put, vault, App, Object, VeilSubsystem};
use crate::arch::usercopy;
use crate::nt::file::{NativeOpenError, SharedFile};
use crate::sched::process::Process;

/// The longest path a call takes, in bytes.
const PATH_MAX: u64 = 4096;
/// Reads and writes go through a kernel buffer of this size: the file
/// system never works on the app's memory directly.
const CHUNK: usize = 64 * 1024;

/// A file the app has open (one of its handles, mod.rs).
pub struct OpenFile {
    shared: Arc<SharedFile>,
    read: bool,
    write: bool,
    /// A file of the app's vault (`vault:name`, sec.vault): reads and
    /// writes go through vault.rs, which encrypts them.
    vault: Option<vault::VaultFile>,
}

/// The most scratch folders an app marks.
const SCRATCH_MAX: usize = 16;

/// `path` (a VFS path) is `folder` or inside it, case aside (FAT).
fn inside(path: &str, folder: &str) -> bool {
    let (p, f) = (path.to_ascii_lowercase(), folder.to_ascii_lowercase());
    p == f || (p.len() > f.len() && p.starts_with(&f) && p.as_bytes()[f.len()] == b'/')
}

/// How the app's writes to `shared` go (kthread::WRITE_*).
pub(super) fn write_policy(sub: &VeilSubsystem, shared: &SharedFile) -> u8 {
    use crate::sched::kthread::{WRITE_BACK, WRITE_THROUGH};
    if sub.app.abilities() & ability::PERF_WRITEBACK != 0 {
        return WRITE_BACK;
    }
    let path = shared.path();
    if sub.scratch.lock().iter().any(|f| inside(&path, f)) { WRITE_BACK } else { WRITE_THROUGH }
}

/// Let go of `f`: the last reference writes the file's entry, by its policy.
pub(super) fn release(sub: &VeilSubsystem, f: OpenFile) {
    let policy = write_policy(sub, &f.shared);
    crate::sched::kthread::with_write_policy(policy, move || drop(f));
}

// -----| paths |-----

/// The app's path argument as text: UTF-8, no control characters, no
/// backslashes (VEILOS paths use `/`; a `\` would read as a name character
/// here and as a separator to Windows programs).
fn read_path(ptr: u64, len: u64) -> Result<String, Status> {
    if len == 0 || len > PATH_MAX {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_ok(ptr, len as usize) {
        return Err(status::BAD_POINTER);
    }
    let mut bytes = alloc::vec![0u8; len as usize];
    if !usercopy::read(ptr, &mut bytes) {
        return Err(status::BAD_POINTER);
    }
    let text = String::from_utf8(bytes).map_err(|_| status::INVALID_ARGUMENT)?;
    if text.chars().any(|c| c.is_control() || c == '\\') {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(text)
}

/// `path` as a VFS path: from the root if it starts with `/`, else from
/// `folder`. `.` is skipped and `..` goes up, never above the root.
pub(super) fn resolve(folder: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let start = if path.starts_with('/') { "" } else { folder };
    for part in start.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let mut out = String::new();
    for p in parts {
        out.push('/');
        out.push_str(p);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// What the user's own limits say about `proc` reading (and, if `write`,
/// changing) `path`. A refusal is logged here as well as by security::mode.
fn user_allows(proc: &Process, app: &App, path: &str, write: bool) -> Result<(), Status> {
    use crate::security::access::Op;
    role_allows(proc, app, path, write)?;
    for (needed, op) in [(true, Op::Read), (write, Op::Write)] {
        if needed && crate::security::mode::require_access(proc, path, op).is_err() {
            let bit = if op == Op::Write { ability::FILES_WRITE } else { ability::FILES_READ };
            log::refused(proc, app, bit, path, "the file isn't the user's to use", false);
            return Err(status::DENIED);
        }
    }
    Ok(())
}

/// What the user's role allows (reading, and if `write` changing, files):
/// `user_allows` less the file's owner, which for a vault's file is the
/// kernel's to decide (vault.rs).
fn role_allows(proc: &Process, app: &App, path: &str, write: bool) -> Result<(), Status> {
    use crate::security::capability::Capability as C;
    let caps = [(true, C::FsRead, "reading files"), (write, C::FsWrite, "writing files")];
    for (needed, cap, what) in caps {
        if needed && crate::security::mode::require(proc, cap, what).is_err() {
            let bit = if write { ability::FILES_WRITE } else { ability::FILES_READ };
            log::refused(proc, app, bit, path, "the user's account doesn't allow it", false);
            return Err(status::DENIED);
        }
    }
    Ok(())
}

/// `text` (an app's path) names a file of its vault: the name, checked.
fn vault_name(text: &str) -> Option<Result<&str, Status>> {
    let name = text.strip_prefix(veil_abi::VAULT_PREFIX)?;
    Some(if vault::name_ok(name) { Ok(name) } else { Err(status::INVALID_ARGUMENT) })
}

// -----| calls |-----

/// veil_file_open(path, path_len, flags, out).
pub fn open(sub: &VeilSubsystem, proc: &Process, path: u64, path_len: u64, flags: u32, out: u64) -> Result<Status, Status> {
    let (read, write) = (flags & open::READ != 0, flags & open::WRITE != 0);
    let (create, truncate, exclusive) = (flags & open::CREATE != 0, flags & open::TRUNCATE != 0, flags & open::EXCLUSIVE != 0);
    if flags & !open::ALL != 0 || !(read || write) || (truncate && !write) || (exclusive && !create) {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    let app = &sub.app;
    let text = read_path(path, path_len)?;
    // Creating or emptying a file changes it as much as writing does.
    let changes = write || create || truncate;
    if let Some(name) = vault_name(&text) {
        let name = name?;
        let target = alloc::format!("{}{}", veil_abi::VAULT_PREFIX, name);
        if read {
            sub.need(proc, ability::FILES_READ, &target)?;
        }
        if changes {
            sub.need(proc, ability::FILES_WRITE, &target)?;
        }
        role_allows(proc, app, &target, changes)?;
        let vf = vault::open(sub, proc, name, create, exclusive, truncate)?;
        let file = OpenFile { shared: vf.shared.clone(), read, write, vault: Some(vf) };
        let handle = sub.handles.lock().insert(Object::File(file)).ok_or(status::NO_MEMORY)?;
        if let Err(e) = put(out, handle) {
            sub.handles.lock().remove(handle);
            return Err(e);
        }
        return Ok(status::OK);
    }
    let path = resolve(&app.folder, &text);
    if read {
        sub.need(proc, ability::FILES_READ, &path)?;
    }
    if changes {
        sub.need(proc, ability::FILES_WRITE, &path)?;
    }
    user_allows(proc, app, &path, changes)?;
    if !app.owns(&path) {
        let bit = if changes { ability::FILES_WRITE } else { ability::FILES_READ };
        log::allowed(proc, app, bit, &path);
    }

    let (shared, created) = crate::nt::file::native_open(&path, create, exclusive, truncate).map_err(|e| match e {
        NativeOpenError::NotFound => status::NOT_FOUND,
        NativeOpenError::IsFolder => status::IS_FOLDER,
        NativeOpenError::Exists => status::ALREADY_EXISTS,
        NativeOpenError::Busy => status::BUSY,
        NativeOpenError::ReadOnly => status::DENIED,
        NativeOpenError::Io => status::IO_ERROR,
    })?;
    if created {
        crate::security::access::note_created(proc.uid.load(core::sync::atomic::Ordering::Relaxed), &path);
    }
    let handle = sub.handles.lock().insert(Object::File(OpenFile { shared, read, write, vault: None })).ok_or(status::NO_MEMORY)?;
    if let Err(e) = put(out, handle) {
        sub.handles.lock().remove(handle);
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_file_read / veil_file_write(file, offset, buf, len, done).
pub fn io(sub: &VeilSubsystem, proc: &Process, handle: Handle, offset: u64, buf: u64, len: u64, done: u64, writing: bool) -> Result<Status, Status> {
    if done != 0 && !crate::mm::memory::user_ptr_writable(done, 8) {
        return Err(status::BAD_POINTER);
    }
    let (moved, result) = io_moved(sub, proc, handle, offset, buf, len, writing);
    if done != 0 {
        put(done, moved)?;
    }
    result
}

/// A read or write (`io` without `done`, and a ring's entry, ring.rs): the
/// bytes moved, and how it ended.
pub(super) fn io_moved(sub: &VeilSubsystem, proc: &Process, handle: Handle, offset: u64, buf: u64, len: u64, writing: bool) -> (u64, Result<Status, Status>) {
    match io_checked(sub, proc, handle, offset, buf, len, writing) {
        Ok(r) => r,
        Err(e) => (0, Err(e)),
    }
}

fn io_checked(sub: &VeilSubsystem, proc: &Process, handle: Handle, offset: u64, buf: u64, len: u64, writing: bool) -> Result<(u64, Result<Status, Status>), Status> {
    let (shared, vault) = {
        let handles = sub.handles.lock();
        let Some(Object::File(f)) = handles.get(handle) else { return Err(status::BAD_HANDLE) };
        if (writing && !f.write) || (!writing && !f.read) {
            return Err(status::DENIED);
        }
        (f.shared.clone(), f.vault.clone())
    };
    // The ability, in force now (it may have been dropped, or gone with a
    // switch, since the file was opened).
    let bit = if writing { ability::FILES_WRITE } else { ability::FILES_READ };
    if sub.app.abilities() & bit == 0 {
        log::refused(proc, &sub.app, bit, &shared.path(), "no longer in force", true);
        return Err(status::DENIED);
    }
    // A vault's file: the grant too (a switch or a drop may have taken it).
    if vault.is_some() && sub.app.abilities() & ability::SEC_VAULT == 0 {
        log::refused(proc, &sub.app, ability::SEC_VAULT, "its vault", "no longer in force", true);
        return Err(status::DENIED);
    }
    let policy = if writing { write_policy(sub, &shared) } else { crate::sched::kthread::WRITE_BY_MODE };
    if len != 0 {
        let ok = if writing {
            crate::mm::memory::user_ptr_ok(buf, len as usize)
        } else {
            crate::mm::memory::user_ptr_writable(buf, len as usize)
        };
        if !ok || len > isize::MAX as u64 {
            return Err(status::BAD_POINTER);
        }
        if offset.checked_add(len).is_none() {
            return Err(status::INVALID_ARGUMENT);
        }
    }

    let mut chunk = alloc::vec![0u8; (len as usize).min(CHUNK)];
    let mut moved: u64 = 0;
    let mut result = Ok(status::OK);
    while moved < len {
        let n = ((len - moved) as usize).min(CHUNK);
        let at = buf + moved;
        if writing {
            // Another of the app's threads may have freed the buffer since
            // it was checked: then the call stops there.
            if !usercopy::read(at, &mut chunk[..n]) {
                result = Err(status::BAD_POINTER);
                break;
            }
            let w = crate::sched::kthread::with_write_policy(policy, || match &vault {
                Some(vf) => vault::write_at(vf, offset + moved, &chunk[..n]),
                None => shared.write_at(offset + moved, &chunk[..n]).map_err(vfs_status),
            });
            if let Err(e) = w {
                result = Err(e);
                break;
            }
            moved += n as u64;
        } else {
            let r = match &vault {
                Some(vf) => vault::read_at(vf, offset + moved, &mut chunk[..n]),
                None => shared.read_at(offset + moved, &mut chunk[..n]).map_err(vfs_status),
            };
            match r {
                Ok(got) => {
                    if !usercopy::write(at, &chunk[..got]) {
                        result = Err(status::BAD_POINTER);
                        break;
                    }
                    moved += got as u64;
                    if got < n {
                        break; // the end of the file
                    }
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
    }
    // A vault's bytes, in the clear: not left in the kernel's heap.
    if vault.is_some() {
        zeroize::Zeroize::zeroize(&mut chunk);
    }
    Ok((moved, result))
}

fn vfs_status(e: crate::fs::vfs::VfsError) -> Status {
    match e {
        crate::fs::vfs::VfsError::ReadOnly => status::DENIED,
        // A running program's image: sealed while it runs.
        crate::fs::vfs::VfsError::InUse => status::BUSY,
        _ => status::IO_ERROR,
    }
}

/// veil_file_close(file).
pub fn close(sub: &VeilSubsystem, handle: Handle) -> Result<Status, Status> {
    // Dropped outside the lock: the last reference writes the file back.
    let f = sub.handles.lock().remove_if(handle, |o| matches!(o, Object::File(_))).ok_or(status::BAD_HANDLE)?;
    if let Object::File(f) = f {
        release(sub, f);
    }
    Ok(status::OK)
}

/// veil_file_sync(file): its entry, then every sector the disk cache holds
/// dirty (the cache doesn't know which file a sector is: what other
/// programs left there goes too, earlier than the lazy writer would).
pub fn sync(sub: &VeilSubsystem, handle: Handle) -> Result<Status, Status> {
    let shared = {
        let handles = sub.handles.lock();
        let Some(Object::File(f)) = handles.get(handle) else { return Err(status::BAD_HANDLE) };
        f.shared.clone()
    };
    let r = crate::sched::kthread::with_write_policy(crate::sched::kthread::WRITE_THROUGH, || shared.sync());
    let flushed = crate::fs::block::flush_all();
    r.map_err(vfs_status)?;
    if flushed { Ok(status::OK) } else { Err(status::IO_ERROR) }
}

/// veil_file_scratch(path, path_len).
pub fn scratch(sub: &VeilSubsystem, proc: &Process, path: u64, path_len: u64) -> Result<Status, Status> {
    let app = &sub.app;
    let path = resolve(&app.folder, &read_path(path, path_len)?);
    sub.need(proc, ability::FILES_WRITE, &path)?;
    // Inside the app's own folder, and not all of it: its settings and
    // data stay written through.
    if !app.owns(&path) || path.eq_ignore_ascii_case(&app.folder) {
        log::refused(proc, app, ability::FILES_WRITE, &path, "a scratch folder must be inside the app's own folder", false);
        return Err(status::DENIED);
    }
    match crate::nt::file::native_stat(&path) {
        Some((true, _, _)) => {}
        Some(_) => return Err(status::INVALID_ARGUMENT),
        None => return Err(status::NOT_FOUND),
    }
    {
        let mut list = sub.scratch.lock();
        if !list.iter().any(|f| f.eq_ignore_ascii_case(&path)) {
            if list.len() >= SCRATCH_MAX {
                return Err(status::NO_MEMORY);
            }
            list.push(path.clone());
        }
    }
    log::grant(proc, app, alloc::format!("scratch folder {} (written back)", path));
    Ok(status::OK)
}

/// FILETIME (100 ns since 1601) to ms since 1970; 0 stays unknown.
fn ms(mtime: i64) -> u64 {
    const EPOCH_DIFF: i64 = 116_444_736_000_000_000;
    if mtime > EPOCH_DIFF { ((mtime - EPOCH_DIFF) / 10_000) as u64 } else { 0 }
}

/// veil_file_list(path, path_len, first, out, max).
pub fn list(sub: &VeilSubsystem, proc: &Process, path: u64, path_len: u64, first: u64, out: u64, max: u64) -> Result<Status, Status> {
    let app = &sub.app;
    let text = read_path(path, path_len)?;
    if vault_name(&text).is_some() || max == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let stride = super::get::<u32>(out)? as u64;
    if stride < core::mem::size_of::<FileEntry>() as u64 {
        return Err(status::TOO_SMALL);
    }
    let path = resolve(&app.folder, &text);
    sub.need(proc, ability::FILES_READ, &path)?;
    user_allows(proc, app, &path, false)?;
    if !app.owns(&path) {
        log::allowed(proc, app, ability::FILES_READ, &path);
    }
    match crate::nt::file::native_stat(&path) {
        Some((true, _, _)) => {}
        Some(_) => return Err(status::INVALID_ARGUMENT),
        None => return Err(status::NOT_FOUND),
    }
    let all = crate::nt::file::native_list(&path).map_err(vfs_status)?;
    let mut wrote = 0u64;
    for (name, is_dir, length, mtime) in all.into_iter().skip(usize::try_from(first).unwrap_or(usize::MAX)) {
        if wrote == max {
            break;
        }
        let mut e = FileEntry {
            kind: if is_dir { file_kind::FOLDER } else { file_kind::FILE },
            length,
            modified_ms: ms(mtime),
            ..Default::default()
        };
        // A name on a disk always fits, with its NUL.
        let mut n = name.len().min(veil_abi::FILE_NAME_MAX - 1);
        while !name.is_char_boundary(n) {
            n -= 1;
        }
        e.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        e.name_len = n as u32;
        let at = wrote.checked_mul(stride).and_then(|o| out.checked_add(o)).ok_or(status::BAD_POINTER)?;
        put(at, e)?;
        wrote += 1;
    }
    Ok(wrote as Status)
}

/// veil_file_stat(path, path_len, info).
pub fn stat(sub: &VeilSubsystem, proc: &Process, path: u64, path_len: u64, info: u64) -> Result<Status, Status> {
    const SIZE: usize = core::mem::size_of::<FileInfo>();
    if !crate::mm::memory::user_ptr_ok(info, 4) {
        return Err(status::BAD_POINTER);
    }
    let given: u32 = usercopy::get(info).ok_or(status::BAD_POINTER)?;
    if (given as usize) < SIZE {
        return Err(status::TOO_SMALL);
    }
    if !crate::mm::memory::user_ptr_writable(info, SIZE) {
        return Err(status::BAD_POINTER);
    }
    let app = &sub.app;
    let text = read_path(path, path_len)?;
    if let Some(name) = vault_name(&text) {
        let name = name?;
        let target = alloc::format!("{}{}", veil_abi::VAULT_PREFIX, name);
        sub.need(proc, ability::FILES_READ, &target)?;
        role_allows(proc, app, &target, false)?;
        let (length, mtime) = vault::stat(sub, proc, name)?;
        put(info, FileInfo { size: SIZE as u32, kind: file_kind::FILE, length, modified_ms: ms(mtime) })?;
        return Ok(status::OK);
    }
    let path = resolve(&app.folder, &text);
    sub.need(proc, ability::FILES_READ, &path)?;
    user_allows(proc, app, &path, false)?;
    if !app.owns(&path) {
        log::allowed(proc, app, ability::FILES_READ, &path);
    }
    let (is_dir, length, mtime) = crate::nt::file::native_stat(&path).ok_or(status::NOT_FOUND)?;
    let modified_ms = ms(mtime);
    let out = FileInfo {
        size: SIZE as u32,
        kind: if is_dir { file_kind::FOLDER } else { file_kind::FILE },
        length: if is_dir { 0 } else { length },
        modified_ms,
    };
    put(info, out)?;
    Ok(status::OK)
}

/// veil_console_write(text, len).
pub fn console_write(proc: &Process, text: u64, len: u64) -> Result<Status, Status> {
    if len == 0 {
        return Ok(status::OK);
    }
    if len > isize::MAX as u64 || !crate::mm::memory::user_ptr_ok(text, len as usize) {
        return Err(status::BAD_POINTER);
    }
    let console = proc.current_console();
    let mut chunk = alloc::vec![0u8; (len as usize).min(CHUNK)];
    let mut at = 0u64;
    while at < len {
        let mut n = ((len - at) as usize).min(CHUNK);
        if !usercopy::read(text + at, &mut chunk[..n]) {
            return Err(status::BAD_POINTER);
        }
        // A character cut by the chunk's end goes with the next chunk, so
        // the console doesn't show it as two bad ones.
        if at + (n as u64) < len {
            n = complete_utf8(&chunk[..n]);
        }
        match &console {
            Some(c) => c.write(&chunk[..n]),
            None => crate::serial_println!("[NATIVE {}] {}", proc.pid, String::from_utf8_lossy(&chunk[..n]).trim_end()),
        }
        at += n as u64;
    }
    Ok(status::OK)
}

/// How much of `b` is whole UTF-8 characters, leaving out a character that
/// starts in its last 3 bytes and doesn't end in it.
fn complete_utf8(b: &[u8]) -> usize {
    for back in 1..=b.len().min(3) {
        let c = b[b.len() - back];
        if c & 0xC0 == 0x80 {
            continue; // a continuation byte: look further back for the lead
        }
        let need = match c {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        return if need > back { b.len() - back } else { b.len() };
    }
    b.len()
}
