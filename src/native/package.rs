//! Native packages (`.vpk`, NATIVE_ABI_DESIGN.md §11): installing,
//! updating and removing an app for the signed-in user.
//!
//! - The package's layout is checked by `veil_abi::Package`, its signature
//!   here (Ed25519, the key in the package), and every file's BLAKE3 hash
//!   as it is copied into a staging folder. Nothing in the app's folder is
//!   touched until all of it has passed.
//! - The first install of an app ID pins the package's key to it for this
//!   account; a package of that ID signed by another key is refused, after
//!   removal too, until `forget`, unless it carries a handover chain from
//!   the pinned key to its own, each link signed by the key it leaves
//!   (`veil_abi::Handover`): then the pin moves to the new key.
//! - What was installed is recorded in `/etc/packages/<user>/<id>.rec`,
//!   which only the kernel writes: the key, the app's name and version, the
//!   entry program, and each file's path and hash. Updates and removal go
//!   by it, and sec.self_check compares the files against it
//!   (native/selfcheck.rs).
//! - Only the user installs, from the terminal (`PKG`) or the dialog shown
//!   when a `.vpk` is opened (gui/install_dialog.rs). No app can.
//!
//! One operation at a time (`IO`). Checking and installing a package read,
//! hash and write all of it, which takes seconds for a large one, so the
//! dialog and `PKG INFO`/`INSTALL` run them on a kernel thread of their own
//! (`check_in_background`, `install_in_background`) and the desktop stays
//! usable; while one runs, the calls the desktop makes itself (`list`,
//! `remove`, `forget`) are refused rather than waiting for it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use spin::Mutex;
use veil_abi::Package;

use crate::fs::vfs::VFS;

const RECORDS: &str = "/etc/packages";
const RECORD_MAGIC: &str = "VPR1";
/// How much is read and hashed at a time.
const CHUNK: usize = 64 * 1024;
/// Room kept free on the volume besides the package's files.
const SPARE: u64 = 4 << 20;

/// One operation at a time.
static IO: Mutex<()> = Mutex::new(());
/// A package checked and staged, waiting for the dialog's answer.
static PENDING: Mutex<Option<Offer>> = Mutex::new(None);
/// Changes when `PENDING` does (the dialog repaints).
pub static GENERATION: AtomicU32 = AtomicU32::new(0);

/// What an install would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The first install of this ID for this user: its key is pinned now.
    New,
    /// An update of the installed app, signed by its pinned key.
    Update { from: String },
    /// An app that was removed, installed again with its pinned key.
    Reinstall,
}

/// A package checked and staged: what the user is asked to confirm.
#[derive(Clone, Debug)]
pub struct Offer {
    pub package: String,
    pub user: String,
    pub id: String,
    pub name: String,
    pub version: String,
    /// Abilities in both modes, and the extra grants of each.
    pub abilities: String,
    pub security_grants: String,
    pub performance_grants: String,
    pub fingerprint: String,
    pub kind: Kind,
    /// The pinned key's fingerprint when the package is signed by another
    /// key that the pinned one handed the app over to: installing moves the
    /// pin.
    pub handover_from: Option<String>,
    pub bytes: u64,
    key: [u8; 32],
    /// The pinned key the handover replaces.
    replaces: Option<[u8; 32]>,
    entry: String,
    files: Vec<FileRec>,
}

impl Offer {
    pub fn files(&self) -> usize {
        self.files.len()
    }
}

#[derive(Clone, Debug)]
struct FileRec {
    path: String,
    size: u64,
    hash: [u8; 32],
}

/// The kernel's record of an app installed (or removed, its key still
/// pinned) for a user.
#[derive(Clone, Debug)]
pub struct Record {
    pub id: String,
    pub installed: bool,
    pub name: String,
    pub version: String,
    pub fingerprint: String,
    /// The entry program, relative to the app's folder.
    pub entry: String,
    key: [u8; 32],
    files: Vec<FileRec>,
}

impl Record {
    pub fn files(&self) -> usize {
        self.files.len()
    }
}

// -----| paths |-----

fn session_user() -> Result<String, String> {
    let s = crate::security::users::SESSION.lock();
    if s.logged_in && !s.username.is_empty() {
        Ok(s.username.clone())
    } else {
        Err(String::from("sign in first: an app is installed for the account that installs it"))
    }
}

fn apps_dir(user: &str) -> String {
    format!("/home/{}/apps", user)
}

/// Where the app `id` is installed for `user`.
pub fn app_folder(user: &str, id: &str) -> String {
    format!("{}/{}", apps_dir(user), id)
}

fn staging_dir(user: &str) -> String {
    format!("{}/.staging", apps_dir(user))
}

fn record_path(user: &str, id: &str) -> String {
    format!("{}/{}/{}.rec", RECORDS, user, id)
}

pub fn fingerprint(key: &[u8; 32]) -> String {
    let h = blake3::hash(key);
    let fp: [u8; 16] = h.as_bytes()[..16].try_into().expect("16 bytes");
    String::from_utf8(veil_abi::format_fingerprint(&fp).to_vec()).expect("hex")
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Text for one line of a record: no control characters.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

// -----| the folder tree |-----

/// Make `dir` and its parents.
fn make_dirs(dir: &str) -> Result<(), String> {
    let mut at = String::new();
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        at.push('/');
        at.push_str(part);
        match VFS.stat(&at) {
            Some(s) if s.is_dir => {}
            Some(_) => return Err(format!("{} is a file, where a folder must be", at)),
            None => VFS.create_dir(&at).map_err(|e| format!("can't make {}: {:?}", at, e))?,
        }
    }
    Ok(())
}

/// Delete `path` and, if it's a folder, everything in it. How many files
/// went.
fn remove_tree(path: &str) -> usize {
    let mut gone = 0;
    if VFS.stat(path).is_some_and(|s| s.is_dir) {
        for e in VFS.list_dir(path).unwrap_or_default() {
            if e.name == "." || e.name == ".." {
                continue;
            }
            gone += remove_tree(&format!("{}/{}", path, e.name));
        }
        let _ = VFS.delete_file(path);
    } else if VFS.delete_file(path).is_ok() {
        gone += 1;
    }
    gone
}

/// Remove the folders `rel`'s parents (inside `folder`) that are empty now.
fn prune_parents(folder: &str, rel: &str) {
    let mut parts: Vec<&str> = rel.split('/').collect();
    parts.pop();
    while !parts.is_empty() {
        let dir = format!("{}/{}", folder, parts.join("/"));
        let empty = VFS.list_dir(&dir).map(|l| l.iter().all(|e| e.name == "." || e.name == "..")).unwrap_or(false);
        if !empty || VFS.delete_file(&dir).is_err() {
            return;
        }
        parts.pop();
    }
}

/// A running process that runs a file in `folder` (its exe or one of its
/// DLLs): pid and name.
pub(crate) fn in_use(folder: &str) -> Option<(u32, String)> {
    let prefix = format!("{}/", folder.to_ascii_lowercase());
    let procs: Vec<_> = crate::sched::process::PROCESSOR.lock().processes.clone();
    for p in procs {
        if !p.is_alive() {
            continue;
        }
        // (Not from its linker, which it may hold for long: this holds IO.)
        if crate::nt::demand::code_files(p.cr3).iter().any(|f| f.path().to_ascii_lowercase().starts_with(&prefix)) {
            return Some((p.pid, p.name.clone()));
        }
    }
    None
}

/// The first of `paths` (in the app's folder) that is open: a running
/// image, or a file a program has open (nt/file.rs). Files are replaced and
/// deleted here on the VFS directly, so one that is open would be left
/// under its program as a file that is gone (and the next open of its path
/// would still find that one).
fn open_file<'a>(folder: &str, mut paths: impl Iterator<Item = &'a str>) -> Option<String> {
    paths.find_map(|p| {
        let path = format!("{}/{}", folder, p);
        crate::nt::file::in_use(&path).then_some(path)
    })
}

// -----| records |-----

fn read_record(user: &str, id: &str) -> Option<Record> {
    let text = String::from_utf8(VFS.read_file(&record_path(user, id)).ok()?).ok()?;
    let mut lines = text.lines();
    if lines.next()? != RECORD_MAGIC {
        return None;
    }
    let mut r = Record {
        id: String::from(id),
        installed: false,
        name: String::new(),
        version: String::new(),
        fingerprint: String::new(),
        entry: String::new(),
        key: [0; 32],
        files: Vec::new(),
    };
    let mut have_key = false;
    for line in lines {
        let (k, v) = line.split_once(' ').unwrap_or((line, ""));
        match k {
            "installed" => r.installed = v == "yes",
            "key" => {
                r.key = unhex32(v)?;
                have_key = true;
            }
            "name" => r.name = String::from(v),
            "version" => r.version = String::from(v),
            "entry" => r.entry = String::from(v),
            "file" => {
                let mut it = v.splitn(3, ' ');
                let hash = unhex32(it.next()?)?;
                let size = it.next()?.parse().ok()?;
                let path = String::from(it.next()?);
                r.files.push(FileRec { path, size, hash });
            }
            _ => {}
        }
    }
    if !have_key {
        return None;
    }
    r.fingerprint = fingerprint(&r.key);
    Some(r)
}

fn write_record(user: &str, r: &Record) -> Result<(), String> {
    make_dirs(&format!("{}/{}", RECORDS, user))?;
    let mut t = format!(
        "{}\ninstalled {}\nkey {}\nname {}\nversion {}\nentry {}\n",
        RECORD_MAGIC,
        if r.installed { "yes" } else { "no" },
        hex(&r.key),
        one_line(&r.name),
        one_line(&r.version),
        r.entry
    );
    for f in &r.files {
        t.push_str(&format!("file {} {} {}\n", hex(&f.hash), f.size, f.path));
    }
    VFS.write_file(&record_path(user, &r.id), t.as_bytes()).map_err(|e| format!("the install record wasn't written: {:?}", e))
}

/// The signed-in user's record of app `id`, if any.
pub fn record(id: &str) -> Option<Record> {
    let user = session_user().ok()?;
    read_record(&user, &id.to_ascii_lowercase())
}

/// What sec.self_check compares an app against (native/selfcheck.rs).
pub struct Installed {
    /// The app's folder.
    pub folder: String,
    /// The entry program, relative to it.
    pub entry: String,
    /// The first 16 bytes of the BLAKE3 hash of the signing key.
    pub fingerprint: [u8; 16],
    /// Each file: its path relative to the folder, size and BLAKE3 hash.
    pub files: Vec<(String, u64, [u8; 32])>,
}

/// The record of app `id` installed for `user` (not removed), if any. Read
/// without `IO`: a record changes only by an install, an update, a removal
/// or `forget`, and each of them is refused while the app runs.
pub fn installed(user: &str, id: &str) -> Option<Installed> {
    let id = id.to_ascii_lowercase();
    let r = read_record(user, &id).filter(|r| r.installed)?;
    let fingerprint = blake3::hash(&r.key).as_bytes()[..16].try_into().expect("16 bytes");
    Some(Installed {
        folder: app_folder(user, &id),
        entry: r.entry,
        fingerprint,
        files: r.files.into_iter().map(|f| (f.path, f.size, f.hash)).collect(),
    })
}

/// The signed-in user's records: apps installed, and IDs whose key stays
/// pinned after removal.
pub fn list() -> Result<Vec<Record>, String> {
    let user = session_user()?;
    not_busy()?;
    let _io = IO.lock();
    let mut out = Vec::new();
    for e in VFS.list_dir(&format!("{}/{}", RECORDS, user)).unwrap_or_default() {
        let lower = e.name.to_ascii_lowercase();
        if let Some(id) = lower.strip_suffix(".rec") {
            if let Some(r) = read_record(&user, id) {
                out.push(r);
            }
        }
    }
    Ok(out)
}

/// The installed app whose entry program is `path`, by its name: the Start
/// menu's label for it.
pub fn label_for(path: &str) -> Option<String> {
    let user = session_user().ok()?;
    let rest = path.strip_prefix(&apps_dir(&user))?.strip_prefix('/')?;
    let (id, entry) = rest.split_once('/')?;
    let r = read_record(&user, &id.to_ascii_lowercase())?;
    (r.installed && r.entry.eq_ignore_ascii_case(entry) && !r.name.is_empty()).then_some(r.name)
}

/// Is `path` the entry program of the app `id`, installed by the signed-in
/// user?
pub fn is_entry_of(id: &str, path: &str) -> bool {
    let Ok(user) = session_user() else { return false };
    installed(&user, id).is_some_and(|i| path.eq_ignore_ascii_case(&format!("{}/{}", i.folder, i.entry)))
}

// -----| install |-----

fn read_exact(f: &crate::fs::vfs::VfsFile, mut off: u64, buf: &mut [u8]) -> Result<(), String> {
    let mut done = 0;
    while done < buf.len() {
        let n = f.read_at(off, &mut buf[done..]).map_err(|e| format!("can't read the package: {:?}", e))?;
        if n == 0 {
            return Err(String::from("the package ended early"));
        }
        done += n;
        off += n as u64;
    }
    Ok(())
}

/// Check the package at `vpk` and stage its files for the signed-in user:
/// what an install would do, for the user to confirm with `commit`.
pub fn prepare(vpk: &str) -> Result<Offer, String> {
    let user = session_user()?;
    if !crate::security::access::user_may(vpk, crate::security::access::Op::Read) {
        return Err(String::from("you can't read that file"));
    }
    discard();
    let _io = IO.lock();
    let staging = staging_dir(&user);
    remove_tree(&staging);
    match stage(&user, vpk, &staging) {
        Ok(offer) => Ok(offer),
        Err(e) => {
            remove_tree(&staging);
            Err(e)
        }
    }
}

fn stage(user: &str, vpk: &str, staging: &str) -> Result<Offer, String> {
    let f = VFS.open(vpk).map_err(|_| String::from("can't open the package"))?;
    let total = f.len();
    let mut start = [0u8; 12];
    read_exact(&f, 0, &mut start)?;
    let size = Package::header_size(&start).map_err(|e| String::from(e.describe()))?;
    let mut header = alloc::vec![0u8; size];
    read_exact(&f, 0, &mut header)?;
    let pkg = Package::parse(&header, total).map_err(|e| String::from(e.describe()))?;
    let key = *pkg.key();
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&key).map_err(|_| String::from("the package's key isn't a valid Ed25519 key"))?;
    // A package changed after it was signed is worth the security log, as
    // a key that isn't the pinned one is: someone may have meant it to pass.
    let tampered = |what: &str| {
        crate::security::access::seclog_line(user, &format!("package: refused {}: {} (key {})", vpk, what, fingerprint(&key)));
        format!("{}: the package was changed after it was signed", what)
    };
    vk.verify_strict(pkg.signed(), &ed25519_dalek::Signature::from_bytes(pkg.signature()))
        .map_err(|_| tampered("its signature doesn't match its key"))?;

    let need = pkg.content_size();
    if let Some(free) = VFS.free_bytes(&apps_dir(user)).or_else(|| VFS.free_bytes("/")) {
        if free < need.saturating_add(SPARE) {
            return Err(format!("not enough room: the app needs {} bytes, the disk has {} free", need, free));
        }
    }

    // Every file, hashed as it's copied.
    TOTAL.store(need, Ordering::Release);
    make_dirs(staging)?;
    let mut files = Vec::new();
    let mut buf = alloc::vec![0u8; CHUNK];
    for e in pkg.entries() {
        let dest = format!("{}/{}", staging, e.path);
        if let Some((dir, _)) = dest.rsplit_once('/') {
            make_dirs(dir)?;
        }
        VFS.write_file(&dest, &[]).map_err(|err| format!("can't write {}: {:?}", e.path, err))?;
        let out = VFS.open(&dest).map_err(|_| format!("can't write {}", e.path))?;
        let mut hasher = blake3::Hasher::new();
        let mut done = 0u64;
        while done < e.size {
            if CANCEL.load(Ordering::Acquire) {
                return Err(String::from("cancelled"));
            }
            let n = (e.size - done).min(CHUNK as u64) as usize;
            read_exact(&f, e.offset + done, &mut buf[..n])?;
            hasher.update(&buf[..n]);
            out.write_at(done, &buf[..n]).map_err(|err| format!("can't write {}: {:?}", e.path, err))?;
            done += n as u64;
            advance(n as u64);
        }
        if hasher.finalize().as_bytes() != &e.hash {
            return Err(tampered(&format!("{} doesn't match its signed hash", e.path)));
        }
        files.push(FileRec { path: String::from(e.path), size: e.size, hash: e.hash });
    }

    // The program's manifest, read as a start reads it: who the app is.
    let entry = String::from(pkg.entry_program().path);
    let app = crate::exec::loader::app_of(&format!("{}/{}", staging, entry)).map_err(|e| format!("its program: {}", e))?;
    let id = app.id.to_ascii_lowercase();
    let fp = fingerprint(&key);
    // Every handover the package carries, signed by the key it leaves for
    // this app, whichever of them this account needs: a bad one means the
    // package isn't what its developer made.
    for h in pkg.handovers() {
        let mut m = [0u8; veil_abi::package::HANDOVER_MESSAGE_MAX];
        let signed = veil_abi::handover_message(&id, h.old, h.new, &mut m).is_some_and(|n| {
            ed25519_dalek::VerifyingKey::from_bytes(h.old)
                .is_ok_and(|k| k.verify_strict(&m[..n], &ed25519_dalek::Signature::from_bytes(h.signature)).is_ok())
        });
        if !signed {
            return Err(tampered(&format!(
                "the handover from key {} to key {} isn't signed by the old key for {}",
                fingerprint(h.old),
                fingerprint(h.new),
                id
            )));
        }
    }
    let record = read_record(user, &id);
    // A pinned key the package's handovers lead from, to its own key.
    let replaces = record.as_ref().filter(|r| r.key != key && pkg.handovers_from(&r.key).is_some()).map(|r| r.key);
    let kind = match record {
        Some(r) if r.key != key && replaces.is_none() => {
            crate::security::access::seclog_line(
                user,
                &format!(
                    "package: refused {} from {}: signed by key {}, not {} which is pinned to that app{}",
                    id,
                    vpk,
                    fp,
                    r.fingerprint,
                    if pkg.handovers().next().is_some() { ", and no handover in it starts from the pinned key" } else { "" }
                ),
            );
            return Err(format!(
                "refused: {} is pinned to another developer key ({}); this package is signed by {} \
                 and carries no handover from the pinned key. It isn't an update from the app's developer.",
                id, r.fingerprint, fp
            ));
        }
        Some(r) if r.installed => Kind::Update { from: r.version },
        Some(_) => Kind::Reinstall,
        None => Kind::New,
    };
    let handover_from = replaces.map(|k| fingerprint(&k));
    let offer = Offer {
        package: String::from(vpk),
        user: String::from(user),
        id,
        name: app.name.clone(),
        version: app.version.clone(),
        abilities: crate::native::ability_names(app.base),
        security_grants: crate::native::ability_names(app.security_grants),
        performance_grants: crate::native::ability_names(app.performance_grants),
        fingerprint: fp,
        kind,
        handover_from,
        bytes: need,
        key,
        replaces,
        entry,
        files,
    };
    Ok(offer)
}

/// Install what `prepare` staged. A message saying what was done.
pub fn commit(offer: Offer) -> Result<String, String> {
    let user = session_user()?;
    if user != offer.user {
        return Err(String::from("another account is signed in now; open the package again"));
    }
    let _io = IO.lock();
    let staging = staging_dir(&user);
    let result = commit_staged(&user, &offer, &staging);
    remove_tree(&staging);
    result
}

fn commit_staged(user: &str, offer: &Offer, staging: &str) -> Result<String, String> {
    let folder = app_folder(user, &offer.id);
    if let Some((pid, name)) = in_use(&folder) {
        return Err(format!("{} is running (pid {}, {}): close it first", offer.name, pid, name));
    }
    // The pin again: nothing may have changed it since `prepare`, but this
    // is what decides.
    let old = read_record(user, &offer.id);
    if let Some(r) = &old {
        if r.key != offer.key && Some(r.key) != offer.replaces {
            return Err(String::from("the app's pinned key changed since the package was checked; open it again"));
        }
    }
    // Every file this replaces or deletes: the new package's, and the old
    // one's.
    let old_files = old.iter().filter(|r| r.installed).flat_map(|r| r.files.iter().map(|f| f.path.as_str()));
    if let Some(path) = open_file(&folder, offer.files.iter().map(|f| f.path.as_str()).chain(old_files)) {
        return Err(format!("{} is open: close what uses it first", path));
    }
    make_dirs(&folder)?;

    // The new files over the old (any of them may not be there).
    for f in &offer.files {
        let to = format!("{}/{}", folder, f.path);
        if let Some((dir, _)) = to.rsplit_once('/') {
            make_dirs(dir)?;
        }
        match VFS.stat(&to) {
            Some(s) if s.is_dir => return Err(format!("{} is a folder in the app's folder; the package has a file there", f.path)),
            Some(_) => VFS.delete_file(&to).map_err(|e| format!("can't replace {}: {:?}", f.path, e))?,
            None => {}
        }
        VFS.rename(&format!("{}/{}", staging, f.path), &to).map_err(|e| format!("can't put {} in place: {:?}", f.path, e))?;
    }
    // The old package's files that the new one doesn't have.
    let mut dropped = 0;
    if let Some(r) = old.as_ref().filter(|r| r.installed) {
        for f in &r.files {
            if !offer.files.iter().any(|n| n.path.eq_ignore_ascii_case(&f.path)) {
                if VFS.delete_file(&format!("{}/{}", folder, f.path)).is_ok() {
                    dropped += 1;
                }
                prune_parents(&folder, &f.path);
            }
        }
    }

    write_record(
        user,
        &Record {
            id: offer.id.clone(),
            installed: true,
            name: offer.name.clone(),
            version: offer.version.clone(),
            fingerprint: offer.fingerprint.clone(),
            entry: offer.entry.clone(),
            key: offer.key,
            files: offer.files.clone(),
        },
    )?;

    let exe = format!("{}/{}", folder, offer.entry);
    let mut notes = Vec::new();
    // The program moved within its folder: its vault (sec.vault) goes with
    // it, the same key having signed both.
    if let Some(r) = old.as_ref().filter(|r| r.installed && !r.entry.eq_ignore_ascii_case(&offer.entry)) {
        crate::userland::start_pins::unpin(&format!("{}/{}", folder, r.entry));
        match crate::native::vault::bind(&offer.id, &exe) {
            Ok(()) => notes.push(String::from("its vault now opens for the new program")),
            Err("you have no vault for that app") => {}
            Err(e) => notes.push(format!("its vault wasn't moved to the new program ({}): VAULT BIND {} {}", e, offer.id, exe)),
        }
    }
    if !crate::userland::start_pins::is_pinned(&exe) {
        crate::userland::start_pins::pin(&exe);
    }

    let what = match &offer.kind {
        Kind::New => format!("installed {} {} (key {} pinned)", offer.id, offer.version, offer.fingerprint),
        Kind::Update { from } if *from == offer.version => format!("replaced the files of {} {} (key {})", offer.id, offer.version, offer.fingerprint),
        Kind::Update { from } => format!("updated {} from {} to {} (key {})", offer.id, from, offer.version, offer.fingerprint),
        Kind::Reinstall => format!("installed {} {} again (key {})", offer.id, offer.version, offer.fingerprint),
    };
    crate::security::access::seclog_line(user, &format!("package: {}", what));
    if let Some(from) = &offer.handover_from {
        crate::security::access::seclog_line(
            user,
            &format!("package: {} moved from key {} to key {}, which the old key handed it over to", offer.id, from, offer.fingerprint),
        );
        notes.insert(0, format!("its key moved from {} to this one, handed over by the old key", from));
    }
    let mut msg = format!("{}: {} file(s) in {}", what, offer.files.len(), folder);
    if dropped > 0 {
        msg.push_str(&format!("; {} file(s) the old version had are gone", dropped));
    }
    for n in notes {
        msg.push_str("; ");
        msg.push_str(&n);
    }
    Ok(msg)
}

/// What `PKG INFO` says about a checked package.
pub fn describe(o: &Offer) -> Vec<String> {
    let same = if o.handover_from.is_some() { "a new key the pinned one handed it over to" } else { "same key" };
    let kind = match &o.kind {
        Kind::New => String::from("a new app: installing pins this key to it"),
        Kind::Update { from } if *from == o.version => format!("{} is installed: installing replaces its files; {}", from, same),
        Kind::Update { from } => format!("an update from {}; {}", from, same),
        Kind::Reinstall => format!("installed before and removed; {}", same),
    };
    let mut lines = alloc::vec![
        format!("  \"{}\" ({}) version {}: {}", o.name, o.id, o.version, kind),
        format!("  {} file(s), {} bytes; key {}", o.files(), o.bytes, o.fingerprint),
        format!("  abilities: {}", o.abilities),
        format!("  Security Mode grants: {}; Performance Mode grants: {}", o.security_grants, o.performance_grants),
    ];
    if let Some(from) = &o.handover_from {
        lines.push(format!("  the pinned key {} handed this app over to {}: installing pins the new key", from, o.fingerprint));
    }
    lines
}

/// Drop what `prepare` staged for `o`, without installing it.
fn unstage(o: &Offer) {
    let _io = IO.lock();
    remove_tree(&staging_dir(&o.user));
}

// -----| in the background |-----

/// A check or install is running on its thread.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Asked to stop: the check stops before its next chunk. Putting the
/// staged files in place (renames) isn't stopped.
static CANCEL: AtomicBool = AtomicBool::new(false);
/// Bytes of the package checked so far, of `TOTAL`.
static DONE: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// What runs: (installing, not checking; shown in the dialog; label).
static JOB: Mutex<Option<(bool, bool, String)>> = Mutex::new(None);
/// Lines for the terminal that started the job (`take_lines`).
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What the dialog shows while a job it started runs.
#[derive(Clone, Debug)]
pub struct Progress {
    pub installing: bool,
    pub label: String,
    pub done: u64,
    pub total: u64,
}

/// Where a check's result goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Then {
    /// The install dialog asks (a `.vpk` opened on the desktop).
    Ask,
    /// `PKG INFO`: what it is, nothing installed.
    Describe,
    /// `PKG INSTALL`: installed if it passes.
    Install,
}

pub fn busy() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// Stop the check that's running, if one is (the dialog's Cancel; signing
/// out).
pub fn cancel() {
    if busy() {
        CANCEL.store(true, Ordering::Release);
    }
}

fn not_busy() -> Result<(), String> {
    if busy() {
        Err(String::from("a package is being checked or installed; try again when it's done"))
    } else {
        Ok(())
    }
}

/// The job the dialog started, while it runs.
pub fn progress() -> Option<Progress> {
    let j = JOB.lock();
    let (installing, shown, label) = j.as_ref()?;
    shown.then(|| Progress {
        installing: *installing,
        label: label.clone(),
        done: DONE.load(Ordering::Acquire),
        total: TOTAL.load(Ordering::Acquire),
    })
}

/// The result lines of a `PKG INFO`/`INSTALL` that finished (a terminal's
/// tick).
pub fn take_lines() -> Vec<String> {
    x86_64::instructions::interrupts::without_interrupts(|| match LINES.try_lock() {
        Some(mut l) if !l.is_empty() => core::mem::take(&mut *l),
        _ => Vec::new(),
    })
}

fn say(lines: impl IntoIterator<Item = String>) {
    x86_64::instructions::interrupts::without_interrupts(|| LINES.lock().extend(lines));
}

/// `n` more bytes checked: the dialog repaints at each whole percent.
fn advance(n: u64) {
    let total = TOTAL.load(Ordering::Acquire).max(1);
    let before = DONE.fetch_add(n, Ordering::AcqRel);
    if before * 100 / total != (before + n) * 100 / total {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

/// The last application processor online, so the desktop's CPU (the BSP)
/// keeps drawing; the BSP itself when it's the only one.
pub(crate) fn worker_cpu() -> usize {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    if online == 0 { 0 } else { 63 - online.leading_zeros() as usize }
}

fn start(installing: bool, shown: bool, label: String, job: impl FnOnce() + Send + 'static) -> Result<(), String> {
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(String::from("another package is being checked or installed; try again when it's done"));
    }
    CANCEL.store(false, Ordering::Release);
    DONE.store(0, Ordering::Release);
    TOTAL.store(0, Ordering::Release);
    *JOB.lock() = Some((installing, shown, label));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    let work = move || {
        let t0 = crate::arch::time::now_ms();
        crate::serial_println!("[PKG] {} on CPU {}", if installing { "installing" } else { "checking" }, crate::arch::smp::cpu_index());
        job();
        crate::serial_println!("[PKG] done in {} ms, {} bytes checked", crate::arch::time::now_ms().saturating_sub(t0), DONE.load(Ordering::Acquire));
        *JOB.lock() = None;
        BUSY.store(false, Ordering::Release);
        GENERATION.fetch_add(1, Ordering::AcqRel);
    };
    match worker_cpu() {
        0 => crate::sched::kthread::spawn("package", work),
        cpu => crate::sched::kthread::spawn_on(cpu, "package", work),
    };
    Ok(())
}

/// Check and stage the package at `vpk` on a thread of its own; `then`
/// says what follows. Refused while another job runs.
pub fn check_in_background(vpk: &str, then: Then) -> Result<(), String> {
    session_user()?;
    not_busy()?;
    // A package the dialog was asking about goes: the staging folder is
    // the new one's now. Done here, not by `prepare` on the thread, so the
    // dialog never offers it while the new one is checked.
    discard();
    let vpk = String::from(vpk);
    let label = String::from(vpk.rsplit('/').next().unwrap_or(&vpk));
    start(false, then == Then::Ask, label, move || {
        let checked = prepare(&vpk);
        match (then, checked) {
            (Then::Ask, Ok(o)) => offer(o),
            (Then::Ask, Err(e)) if e == "cancelled" => {}
            (Then::Ask, Err(e)) => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Can't install", &e);
            }
            (Then::Describe, Ok(o)) => {
                say(describe(&o));
                unstage(&o);
            }
            (Then::Install, Ok(o)) => say([match commit(o) {
                Ok(m) => format!("PKG: {}", m),
                Err(e) => format!("PKG: {}", e),
            }]),
            (_, Err(e)) => say([format!("PKG: {}", e)]),
        }
    })
}

/// Install the package the dialog offered (its Install button) on a thread
/// of its own; the result is a notification.
pub fn install_in_background(o: Offer) -> Result<(), String> {
    let name = o.name.clone();
    start(true, true, name.clone(), move || {
        match commit(o) {
            Ok(msg) => crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Installed", &format!("{}: {}", name, msg)),
            Err(e) => crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Not installed", &format!("{}: {}", name, e)),
        };
    })
}

/// Hand a staged package to the dialog.
pub fn offer(o: Offer) {
    *PENDING.lock() = Some(o);
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// The package the dialog shows, if any.
pub fn pending() -> Option<Offer> {
    PENDING.lock().clone()
}

/// Take the pending package (the dialog's Install).
pub fn take_pending() -> Option<Offer> {
    let o = PENDING.lock().take();
    GENERATION.fetch_add(1, Ordering::AcqRel);
    o
}

/// Drop the pending package and its staged files (Cancel, or another
/// package opened).
pub fn discard() {
    let Some(o) = PENDING.lock().take() else { return };
    GENERATION.fetch_add(1, Ordering::AcqRel);
    let _io = IO.lock();
    remove_tree(&staging_dir(&o.user));
}

// -----| remove, forget |-----

/// Remove the signed-in user's app `id`: the package's files, or with
/// `all` its whole folder. Its key stays pinned.
pub fn remove(id: &str, all: bool) -> Result<String, String> {
    let user = session_user()?;
    let id = id.to_ascii_lowercase();
    if !veil_abi::valid_id(&id) {
        return Err(String::from("that isn't an app id"));
    }
    not_busy()?;
    let _io = IO.lock();
    let mut r = read_record(&user, &id).filter(|r| r.installed).ok_or(format!("{} isn't installed for you", id))?;
    let folder = app_folder(&user, &id);
    if let Some((pid, name)) = in_use(&folder) {
        return Err(format!("{} is running (pid {}, {}): close it first", r.name, pid, name));
    }
    let open = if all { crate::nt::file::open_under(&folder) } else { open_file(&folder, r.files.iter().map(|f| f.path.as_str())) };
    if let Some(path) = open {
        return Err(format!("{} is open: close what uses it first", path));
    }
    let mut gone = 0;
    for f in &r.files {
        if VFS.delete_file(&format!("{}/{}", folder, f.path)).is_ok() {
            gone += 1;
        }
        prune_parents(&folder, &f.path);
    }
    let left = if all {
        gone += remove_tree(&folder);
        0
    } else {
        let n = VFS.list_dir(&folder).map(|l| l.iter().filter(|e| e.name != "." && e.name != "..").count()).unwrap_or(0);
        if n == 0 {
            let _ = VFS.delete_file(&folder);
        }
        n
    };
    crate::userland::start_pins::unpin(&format!("{}/{}", folder, r.entry));
    r.installed = false;
    r.files.clear();
    write_record(&user, &r)?;
    crate::security::access::seclog_line(&user, &format!("package: removed {} {} ({} files{})", id, r.version, gone, if all { ", its folder" } else { "" }));
    let mut msg = format!("removed {} ({} file(s)); its key stays pinned (PKG FORGET {} drops it)", id, gone, id);
    if left > 0 {
        msg.push_str(&format!("; {} item(s) the app made are left in {} (PKG REMOVE {} ALL deletes them)", left, folder, id));
    }
    if crate::native::vault::list().map(|l| l.iter().any(|v| v.id == id)).unwrap_or(false) {
        msg.push_str(&format!("; its vault stays (VAULT DELETE {} CONFIRM deletes it)", id));
    }
    Ok(msg)
}

/// Drop the pinned key of app `id`, which must not be installed: a package
/// of that ID signed by any key may then be installed.
pub fn forget(id: &str) -> Result<String, String> {
    let user = session_user()?;
    let id = id.to_ascii_lowercase();
    not_busy()?;
    let _io = IO.lock();
    let r = read_record(&user, &id).ok_or(format!("no key is pinned for {}", id))?;
    if r.installed {
        return Err(format!("{} is installed: remove it first", id));
    }
    VFS.delete_file(&record_path(&user, &id)).map_err(|e| format!("the record wasn't deleted: {:?}", e))?;
    crate::security::access::seclog_line(&user, &format!("package: forgot the key {} pinned to {}", r.fingerprint, id));
    Ok(format!("forgot the key {} pinned to {}", r.fingerprint, id))
}
