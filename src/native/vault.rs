// -----| sec.vault: an app's encrypted folder (NATIVE_ABI_DESIGN.md §10) |-----
//
// `vault:name` paths (veil_abi::VAULT_PREFIX) in veil_file_open and
// veil_file_stat name files in the app's vault: one folder per user and app,
// whose files only this app, for the signed-in user, can read. It needs the
// sec.vault grant in force, and a user signed in (their master key,
// security/encryption.rs Section 8, opens the vault's key).
//
// On the disk (/etc/vaults, which no program may open by path:
// security/access.rs `sensitive`):
//
//   /etc/vaults/<user>/<app id>.vk     the vault's key file
//       "VVK1", then AES-256-GCM(master key) of [key 32] [exe path], with
//       "veilos vault key\0<user>\0<app id>" as associated data, so it opens
//       only as this user's key for this app.
//   /etc/vaults/<user>/<app id>/<hash>.vf   one file of the vault
//       <hash>: HMAC-SHA256(key, "name\0" + name), 32 hex digits, so the
//       disk doesn't show what the app keeps.
//       [0..64)  "VVF1", file id (16 random bytes), then the length sealed:
//                nonce 12, AES-GCM of the length (u64) 8, tag 16; 8 zeros.
//                Associated data "VVF1 header\0" + id + name: a file moved
//                to another name doesn't open.
//       then block i of 4096 bytes (the last one padded with zeros) at
//                64 + i * 4124: nonce 12, ciphertext 4096, tag 16, with
//                "VVF1 block\0" + id + i as associated data: a block can't
//                be moved to another place or into another file.
//
// The binding (the user's choice when this was built): a vault belongs to
// the app id and to the exe that first opened it. App ids aren't signed yet,
// so a program declaring another app's id is refused here unless it is that
// exe; an update in place still opens it. The terminal's VAULT BIND moves a
// vault to another exe, VAULT DELETE removes it.
//
// Not protected against: someone who can write the disk putting back an
// older copy of a whole file, or of one block of it (each still opens), and
// a crash between writing a block and the header (the bytes past the old
// length are then lost; a block torn by the crash reads as VEIL_DAMAGED).

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use spin::Mutex;
use veil_abi::{ability, status, Status, VAULT_FILE_MAX, VAULT_NAME_MAX};
use zeroize::Zeroizing;

use super::{log, VeilSubsystem};
use crate::nt::file::{NativeOpenError, SharedFile};
use crate::sched::process::Process;

const ROOT: &str = "/etc/vaults";
const KEY_MAGIC: &[u8; 4] = b"VVK1";
const FILE_MAGIC: &[u8; 4] = b"VVF1";
const HEADER: u64 = 64;
const BLOCK: u64 = 4096;
/// A block on the disk: nonce, ciphertext, tag.
const SEALED: u64 = 12 + BLOCK + 16;

/// Every vault operation's reads and writes (a header and its blocks
/// change together). The vault isn't where speed matters.
static IO: Mutex<()> = Mutex::new(());
/// Goes up when a vault is bound elsewhere or deleted: vaults open in
/// running apps are then closed (their next use opens it again, or fails).
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// An app's vault, open: its key, whose and which.
pub struct Vault {
    key: Zeroizing<[u8; 32]>,
    user: String,
    id: String,
    /// The folder of its files (no trailing slash).
    dir: String,
    generation: u64,
}

/// A file of the vault open in the app (a handle's, native/file.rs).
#[derive(Clone)]
pub struct VaultFile {
    vault: Arc<Vault>,
    pub shared: Arc<SharedFile>,
    name: String,
}

// -----| names and paths |-----

/// The name after `vault:`: one name, no `/`, not `.` or `..`, no more than
/// VAULT_NAME_MAX bytes (read_path already refused control characters and
/// backslashes).
pub fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= VAULT_NAME_MAX && !name.contains('/') && name != "." && name != ".."
}

/// An app id that can name a vault's folder: veil_abi::valid_id, and not
/// starting with a dot (".." is a valid id).
fn id_ok(id: &str) -> bool {
    veil_abi::valid_id(id) && !id.starts_with('.')
}

fn user_dir(user: &str) -> String {
    format!("{}/{}", ROOT, user)
}

fn key_path(user: &str, id: &str) -> String {
    format!("{}/{}/{}.vk", ROOT, user, id)
}

fn key_aad(user: &str, id: &str) -> Vec<u8> {
    format!("veilos vault key\0{}\0{}", user, id).into_bytes()
}

fn data_path(v: &Vault, name: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&v.key[..]).expect("HMAC takes any key length");
    mac.update(b"name\0");
    mac.update(name.as_bytes());
    let tag = mac.finalize().into_bytes();
    let mut hex = String::with_capacity(32);
    for b in &tag[..16] {
        hex.push_str(&format!("{:02x}", b));
    }
    format!("{}/{}.vf", v.dir, hex)
}

fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) // FAT: case doesn't tell files apart
}

// -----| the key file |-----

/// A key file's contents: the key and the exe it's bound to.
struct KeyFile {
    key: Zeroizing<[u8; 32]>,
    exe: String,
}

enum KeyRead {
    Missing,
    /// It's there but the master key doesn't open it (sealed by saved keys
    /// a password reset lost), or it isn't a key file.
    Unopened,
    Io,
    Ok(KeyFile),
}

fn read_key(master: &[u8; 32], user: &str, id: &str) -> KeyRead {
    let bytes = match crate::fs::vfs::VFS.read_file(&key_path(user, id)) {
        Ok(b) => b,
        Err(crate::fs::vfs::VfsError::FileNotFound) | Err(crate::fs::vfs::VfsError::NotADirectory) => return KeyRead::Missing,
        Err(_) => return KeyRead::Io,
    };
    if bytes.len() < 4 || &bytes[..4] != KEY_MAGIC {
        return KeyRead::Unopened;
    }
    let Some(plain) = crate::security::encryption::open_aad(master, &bytes[4..], &key_aad(user, id)) else {
        return KeyRead::Unopened;
    };
    let plain = Zeroizing::new(plain);
    if plain.len() < 32 {
        return KeyRead::Unopened;
    }
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&plain[..32]);
    match core::str::from_utf8(&plain[32..]) {
        Ok(exe) => KeyRead::Ok(KeyFile { key, exe: String::from(exe) }),
        Err(_) => KeyRead::Unopened,
    }
}

fn write_key(master: &[u8; 32], user: &str, id: &str, kf: &KeyFile) -> Result<(), ()> {
    let mut plain = Zeroizing::new(Vec::with_capacity(32 + kf.exe.len()));
    plain.extend_from_slice(&kf.key[..]);
    plain.extend_from_slice(kf.exe.as_bytes());
    let sealed = crate::security::encryption::seal_aad(master, &plain, &key_aad(user, id)).ok_or(())?;
    let mut file = KEY_MAGIC.to_vec();
    file.extend(sealed);
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir(ROOT);
    let _ = vfs.create_dir(&user_dir(user));
    vfs.write_file(&key_path(user, id), &file).map(|_| ()).map_err(|_| ())
}

// -----| opening the vault |-----

/// The app's vault, opened (or made, the first time) for the signed-in
/// user, if the grant is in force and this exe is the one it's bound to.
/// Refusals are logged as sec.vault's (the activity log, the security log
/// and a notification).
fn open_vault(sub: &VeilSubsystem, proc: &Process) -> Result<Arc<Vault>, Status> {
    let app = &sub.app;
    sub.need(proc, ability::SEC_VAULT, "its vault")?;
    let refuse = |why: &'static str| {
        log::refused(proc, app, ability::SEC_VAULT, "its vault", why, true);
        Err(status::DENIED)
    };
    if !id_ok(&app.id) {
        return refuse("its id can't name a vault");
    }
    let Some((master, user)) = crate::security::encryption::signed_in() else {
        return refuse("nobody is signed in");
    };
    let master = Zeroizing::new(master);
    if proc.uid.load(Ordering::Relaxed) != crate::security::access::session_uid() {
        return refuse("it doesn't run as the signed-in user");
    }
    let generation = GENERATION.load(Ordering::Acquire);
    if let Some(v) = sub.vault.lock().as_ref() {
        if v.user == user && v.generation == generation {
            return Ok(v.clone());
        }
    }

    let _io = IO.lock();
    let kf = match read_key(&master, &user, &app.id) {
        KeyRead::Ok(kf) => {
            if !same_path(&kf.exe, &app.exe) {
                crate::serial_println!("[VAULT] pid {} ({}): the vault is bound to {}, not {}", proc.pid, app.id, kf.exe, app.exe);
                return refuse("it is bound to another program (VAULT BIND moves it)");
            }
            kf
        }
        KeyRead::Missing => {
            let mut key = Zeroizing::new([0u8; 32]);
            crate::security::entropy::fill(&mut key[..]);
            let kf = KeyFile { key, exe: app.exe.clone() };
            if write_key(&master, &user, &app.id, &kf).is_err() {
                crate::serial_println!("[VAULT] pid {} ({}): the vault's key file wasn't written", proc.pid, app.id);
                return Err(status::IO_ERROR);
            }
            log::grant(proc, app, format!("sec.vault: a new vault for {}, bound to {}", user, app.exe));
            kf
        }
        KeyRead::Unopened => {
            crate::serial_println!("[VAULT] pid {} ({}): {} doesn't open with {}'s saved keys", proc.pid, app.id, key_path(&user, &app.id), user);
            return refuse("its key doesn't open (were the saved keys reset? VAULT DELETE starts a new vault)");
        }
        KeyRead::Io => return Err(status::IO_ERROR),
    };
    let dir = format!("{}/{}/{}", ROOT, user, app.id);
    let _ = crate::fs::vfs::VFS.create_dir(&dir);
    let v = Arc::new(Vault { key: kf.key, user, id: app.id.clone(), dir, generation });
    *sub.vault.lock() = Some(v.clone());
    log::grant(proc, app, String::from("sec.vault: vault opened"));
    Ok(v)
}

// -----| a file's header and blocks |-----

fn cipher(v: &Vault) -> Aes256Gcm {
    Aes256Gcm::new_from_slice(&v.key[..]).expect("a 32-byte key")
}

fn damaged(vf: &VaultFile, what: &str) -> Status {
    crate::serial_println!("[VAULT] {} (vault of {}): {} of `{}` failed its check", vf.vault.id, vf.vault.user, what, vf.name);
    status::DAMAGED
}

fn io_status(e: crate::fs::vfs::VfsError) -> Status {
    match e {
        crate::fs::vfs::VfsError::ReadOnly => status::DENIED,
        _ => status::IO_ERROR,
    }
}

fn header_aad(id: &[u8; 16], name: &str) -> Vec<u8> {
    let mut a = b"VVF1 header\0".to_vec();
    a.extend_from_slice(id);
    a.extend_from_slice(name.as_bytes());
    a
}

fn block_aad(id: &[u8; 16], index: u64) -> Vec<u8> {
    let mut a = b"VVF1 block\0".to_vec();
    a.extend_from_slice(id);
    a.extend_from_slice(&index.to_le_bytes());
    a
}

/// The file's id and length.
fn read_header(vf: &VaultFile) -> Result<([u8; 16], u64), Status> {
    let mut h = [0u8; HEADER as usize];
    let got = vf.shared.read_at(0, &mut h).map_err(io_status)?;
    if got < HEADER as usize || &h[..4] != FILE_MAGIC {
        return Err(damaged(vf, "the header"));
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&h[4..20]);
    let aad = header_aad(&id, &vf.name);
    let plain = cipher(&vf.vault)
        .decrypt(Nonce::from_slice(&h[20..32]), Payload { msg: &h[32..56], aad: &aad })
        .map_err(|_| damaged(vf, "the header"))?;
    let len = u64::from_le_bytes(plain[..8].try_into().map_err(|_| damaged(vf, "the header"))?);
    if len > VAULT_FILE_MAX {
        return Err(damaged(vf, "the header"));
    }
    Ok((id, len))
}

fn write_header(vf: &VaultFile, id: &[u8; 16], len: u64) -> Result<(), Status> {
    let nonce: [u8; 12] = random();
    let aad = header_aad(id, &vf.name);
    let sealed = cipher(&vf.vault)
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: &len.to_le_bytes(), aad: &aad })
        .map_err(|_| status::IO_ERROR)?;
    let mut h = [0u8; HEADER as usize];
    h[..4].copy_from_slice(FILE_MAGIC);
    h[4..20].copy_from_slice(id);
    h[20..32].copy_from_slice(&nonce);
    h[32..56].copy_from_slice(&sealed);
    vf.shared.write_at(0, &h).map_err(io_status)
}

fn read_block(vf: &VaultFile, id: &[u8; 16], index: u64, out: &mut [u8]) -> Result<(), Status> {
    let mut sealed = vec![0u8; SEALED as usize];
    let got = vf.shared.read_at(HEADER + index * SEALED, &mut sealed).map_err(io_status)?;
    if got < SEALED as usize {
        return Err(damaged(vf, "a block"));
    }
    let aad = block_aad(id, index);
    let plain = Zeroizing::new(
        cipher(&vf.vault)
            .decrypt(Nonce::from_slice(&sealed[..12]), Payload { msg: &sealed[12..], aad: &aad })
            .map_err(|_| damaged(vf, "a block"))?,
    );
    out.copy_from_slice(&plain);
    Ok(())
}

fn write_block(vf: &VaultFile, id: &[u8; 16], index: u64, plain: &[u8]) -> Result<(), Status> {
    let nonce: [u8; 12] = random();
    let aad = block_aad(id, index);
    let ct = cipher(&vf.vault)
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad: &aad })
        .map_err(|_| status::IO_ERROR)?;
    let mut sealed = Vec::with_capacity(SEALED as usize);
    sealed.extend_from_slice(&nonce);
    sealed.extend(ct);
    vf.shared.write_at(HEADER + index * SEALED, &sealed).map_err(io_status)
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    crate::security::entropy::fill(&mut b);
    b
}

/// The vault this file is in is still the one its app opened (not bound
/// elsewhere or deleted since).
fn current(vf: &VaultFile) -> Result<(), Status> {
    if vf.vault.generation == GENERATION.load(Ordering::Acquire) {
        Ok(())
    } else {
        Err(status::DENIED)
    }
}

// -----| for native/file.rs |-----

/// veil_file_open of `vault:name` (the abilities and the user's limits
/// already checked).
pub fn open(sub: &VeilSubsystem, proc: &Process, name: &str, create: bool, exclusive: bool, truncate: bool) -> Result<VaultFile, Status> {
    let vault = open_vault(sub, proc)?;
    let path = data_path(&vault, name);
    let (shared, created) = crate::nt::file::native_open(&path, create, exclusive, truncate).map_err(|e| match e {
        NativeOpenError::NotFound => status::NOT_FOUND,
        NativeOpenError::IsFolder => status::IS_FOLDER,
        NativeOpenError::Exists => status::ALREADY_EXISTS,
        NativeOpenError::Busy => status::BUSY,
        NativeOpenError::ReadOnly => status::DENIED,
        NativeOpenError::Io => status::IO_ERROR,
    })?;
    let vf = VaultFile { vault, shared, name: String::from(name) };
    let _io = IO.lock();
    // New, emptied, or made and never written (a crash right after): a new
    // header, under a new id, so no old block can be read back into it.
    if created || truncate || vf.shared.len() == 0 {
        write_header(&vf, &random(), 0)?;
    } else {
        read_header(&vf)?;
    }
    Ok(vf)
}

/// veil_file_stat of `vault:name`: its length (the app's bytes) and when it
/// last changed (a FILETIME, 0 if not known).
pub fn stat(sub: &VeilSubsystem, proc: &Process, name: &str) -> Result<(u64, i64), Status> {
    let vault = open_vault(sub, proc)?;
    let path = data_path(&vault, name);
    let (_, _, mtime) = crate::nt::file::native_stat(&path).ok_or(status::NOT_FOUND)?;
    let (shared, _) = crate::nt::file::native_open(&path, false, false, false).map_err(|_| status::NOT_FOUND)?;
    let vf = VaultFile { vault, shared, name: String::from(name) };
    let _io = IO.lock();
    let len = if vf.shared.len() == 0 { 0 } else { read_header(&vf)?.1 };
    Ok((len, mtime))
}

/// Read into `buf` at `offset` of the app's bytes: how many (0 at the end).
pub fn read_at(vf: &VaultFile, offset: u64, buf: &mut [u8]) -> Result<usize, Status> {
    current(vf)?;
    let _io = IO.lock();
    let (id, len) = read_header(vf)?;
    if offset >= len || buf.is_empty() {
        return Ok(0);
    }
    let n = (buf.len() as u64).min(len - offset);
    let end = offset + n;
    let mut plain = Zeroizing::new(vec![0u8; BLOCK as usize]);
    for b in offset / BLOCK..=(end - 1) / BLOCK {
        read_block(vf, &id, b, &mut plain)?;
        let start = b * BLOCK;
        let (from, to) = (offset.max(start), end.min(start + BLOCK));
        buf[(from - offset) as usize..(to - offset) as usize].copy_from_slice(&plain[(from - start) as usize..(to - start) as usize]);
    }
    Ok(n as usize)
}

/// Write `data` at `offset` of the app's bytes, growing the file (with
/// zeros up to `offset`) if needed.
pub fn write_at(vf: &VaultFile, offset: u64, data: &[u8]) -> Result<(), Status> {
    current(vf)?;
    if data.is_empty() {
        return Ok(());
    }
    let end = offset.checked_add(data.len() as u64).filter(|&e| e <= VAULT_FILE_MAX).ok_or(status::INVALID_ARGUMENT)?;
    let _io = IO.lock();
    let (id, len) = read_header(vf)?;
    let have = len.div_ceil(BLOCK);
    let (first, last) = (offset / BLOCK, (end - 1) / BLOCK);
    let zeros = vec![0u8; BLOCK as usize];
    for b in have..first {
        write_block(vf, &id, b, &zeros)?;
    }
    let mut plain = Zeroizing::new(vec![0u8; BLOCK as usize]);
    for b in first..=last {
        if b < have {
            read_block(vf, &id, b, &mut plain)?;
        } else {
            plain.fill(0);
        }
        let start = b * BLOCK;
        let (from, to) = (offset.max(start), end.min(start + BLOCK));
        plain[(from - start) as usize..(to - start) as usize].copy_from_slice(&data[(from - offset) as usize..(to - offset) as usize]);
        write_block(vf, &id, b, &plain)?;
    }
    if end > len {
        write_header(vf, &id, end)?;
    }
    Ok(())
}

// -----| the terminal's VAULT command |-----

/// One of the signed-in user's vaults, as VAULT lists it.
pub struct VaultInfo {
    pub id: String,
    /// The exe it's bound to, or why it can't be read.
    pub exe: Result<String, &'static str>,
    pub files: usize,
}

fn signed_in() -> Result<(Zeroizing<[u8; 32]>, String), &'static str> {
    crate::security::encryption::signed_in()
        .map(|(m, u)| (Zeroizing::new(m), u))
        .ok_or("your saved keys aren't open (sign in, or KEYS OPEN)")
}

/// The signed-in user's vaults.
pub fn list() -> Result<Vec<VaultInfo>, &'static str> {
    let (master, user) = signed_in()?;
    let _io = IO.lock();
    let mut out = Vec::new();
    let entries = crate::fs::vfs::VFS.list_dir(&user_dir(&user)).unwrap_or_default();
    for e in entries {
        let lower = e.name.to_ascii_lowercase();
        let Some(id) = lower.strip_suffix(".vk") else { continue };
        let exe = match read_key(&master, &user, id) {
            KeyRead::Ok(kf) => Ok(kf.exe),
            KeyRead::Unopened => Err("its key doesn't open with your saved keys"),
            KeyRead::Missing | KeyRead::Io => Err("its key file can't be read"),
        };
        let files = crate::fs::vfs::VFS
            .list_dir(&format!("{}/{}/{}", ROOT, user, id))
            .map(|l| l.iter().filter(|f| f.name.to_ascii_lowercase().ends_with(".vf")).count())
            .unwrap_or(0);
        out.push(VaultInfo { id: String::from(id), exe, files });
    }
    Ok(out)
}

/// Bind the signed-in user's vault of app `id` to the exe at `exe` (an
/// app moved, or a new build in another place). Its files are kept.
pub fn bind(id: &str, exe: &str) -> Result<(), &'static str> {
    if !id_ok(id) {
        return Err("that isn't an app id");
    }
    let (master, user) = signed_in()?;
    if crate::fs::vfs::VFS.stat(exe).is_none() {
        return Err("there's no file at that path");
    }
    let _io = IO.lock();
    let mut kf = match read_key(&master, &user, id) {
        KeyRead::Ok(kf) => kf,
        KeyRead::Missing => return Err("you have no vault for that app"),
        KeyRead::Unopened => return Err("its key doesn't open with your saved keys"),
        KeyRead::Io => return Err("its key file can't be read"),
    };
    kf.exe = String::from(exe);
    write_key(&master, &user, id, &kf).map_err(|_| "the key file wasn't written")?;
    GENERATION.fetch_add(1, Ordering::AcqRel);
    crate::security::access::seclog_line(&user, &format!("sec.vault: the vault of {} was bound to {}", id, exe));
    Ok(())
}

/// Delete the signed-in user's vault of app `id`: its key and its files
/// (they can't be read without the key). Returns how many files went.
pub fn delete(id: &str) -> Result<usize, &'static str> {
    if !id_ok(id) {
        return Err("that isn't an app id");
    }
    // Only the user whose vault it is, signed in, deletes it (its key file
    // can be deleted without opening it: a vault a reset left unopenable).
    let (_, user) = signed_in()?;
    let vfs = &crate::fs::vfs::VFS;
    let _io = IO.lock();
    let key = key_path(&user, id);
    if vfs.stat(&key).is_none() {
        return Err("you have no vault for that app");
    }
    let dir = format!("{}/{}/{}", ROOT, user, id);
    let mut gone = 0;
    for e in vfs.list_dir(&dir).unwrap_or_default() {
        if vfs.delete_file(&format!("{}/{}", dir, e.name)).is_ok() {
            gone += 1;
        }
    }
    vfs.delete_file(&key).map_err(|_| "the key file wasn't deleted")?;
    GENERATION.fetch_add(1, Ordering::AcqRel);
    crate::security::access::seclog_line(&user, &format!("sec.vault: the vault of {} was deleted ({} files)", id, gone));
    Ok(gone)
}
