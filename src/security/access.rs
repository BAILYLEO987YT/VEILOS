// =====================================================================
// -----| Who may touch which files (ACCOUNTS_DESIGN.md, sections 2, 5) |-----
// =====================================================================
//
// Every file has an owner: a user, "shared" (everyone) or "system".
// `may_access` is the one place that decides, for every way in: the Windows
// file layer (nt/file.rs, nt/syscalls.rs, through mode::require_change), the
// desktop, the kernel's own apps and the terminal. It holds in Security and
// Performance Mode alike.
//
//   sensitive   /etc/keys, /etc/vaults (apps' vaults, sec.vault: the
//               kernel reads and writes them itself), the user files,
//               /etc/owners.vdb, /etc/log:
//               admins read (logged), only root changes
//   protected   /system, /etc, /boot, /var/update (online updates) and
//               /var/browser (a browser's download, sys/browser): everyone
//               reads, only root changes
//   system      everyone reads, admins change (OS files, and anything
//               given to "system")
//   shared      everyone (/tmp, /desktop, /mnt: other disks)
//   a user      that user, users they granted it to, and admins (logged)
//
// What VEILOS finds by its place (`NEEDED`: the fonts, the themes, the shell's
// scripts, everybody's home...) stays there: only root deletes, moves or
// renames it, or a folder it's in. What is in a file or folder there is still
// its owner's to change, and a file may be replaced by another.
//
// Where the owner comes from, most specific first: the user file rules
// (/home/<name> is that user's, /tmp/guest the guest's), the ownership
// table (/etc/owners.vdb: owners and grants by path prefix), then its
// default. Files are owned by whoever creates them: `note_created` records
// a new file's creator where it would otherwise get the table's default.
//
// The default: on a new install, everything already on the disk is the
// system's (it is VEILOS itself). On an install from before ownership,
// it is the first admin's (who can hand it over with CHOWN), except the
// files VEILOS ships with, which are the system's.
//
// Paths are compared as their volume compares names, or a file would have
// paths its owner's entry doesn't cover: ignoring the case of ASCII letters
// (FAT, NTFS), and on exFAT of every letter its table knows (`Place`). FAT
// finds nothing by an 8.3 alias (fat.rs `lookup`).
//
// The security log (/etc/log/security.log) records sign-ins, account and
// key changes, ownership changes and every admin access to another user's
// files, with the wall-clock time and the user. Unlike the audit log it is
// always on, and only the kernel writes it.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::security::capability::Capability;
use crate::security::kept::{Found, Kept};
use crate::security::users::{self, UserRole};

pub const OWNERS_PATH: &str = "/etc/owners.vdb";
/// It and its copy.
pub const OWNERS_FILE: Kept = Kept { path: OWNERS_PATH, copy: "/etc/owners.bak", whole: owners_text };

/// The owner of files whose owner was lost with a damaged table: nobody's
/// uid (nor u32::MAX, which acts for commands from the mesh).
const UNKNOWN_UID: u32 = u32::MAX - 1;

/// An ownership table's line; None for a comment or one that can't be read.
fn entry_line(line: &str) -> Option<Entry> {
    if line.starts_with('#') {
        return None;
    }
    let mut f = line.split('\t');
    let (path, owner) = (f.next()?, f.next().and_then(Owner::decode)?);
    let grants = f.next().unwrap_or("").split(',').filter_map(|g| {
        let (uid, how) = g.split_once(':')?;
        Some((uid.parse().ok()?, how == "rw"))
    }).collect();
    Some(Entry { path: norm(path), owner, grants })
}

/// Every line of `text` reads, and it says who has the rest.
fn owners_text(text: &str) -> bool {
    let default = |l: &str| l.strip_prefix("@default=").is_some_and(|v| Owner::decode(v.trim()).is_some());
    text.lines().any(default) && text.lines().all(|l| l.is_empty() || l.starts_with('#') || default(l) || entry_line(l).is_some())
}

/// What an administrator is to be told once signed in.
static WARNINGS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Tell the security log now, and the next administrator to sign in.
pub fn warn(what: &'static str) {
    seclog_line("kernel", what);
    WARNINGS.lock().push(what);
}

/// `name`'s session has started: an administrator sees the warnings.
pub fn show_warnings(name: &str) {
    if users::USER_DB.lock().find(name).is_some_and(|u| u.role == UserRole::Admin) {
        for w in core::mem::take(&mut *WARNINGS.lock()) {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Disk damage", w);
        }
    }
}
pub const SECURITY_LOG_DIR: &str = "/etc/log";
pub const SECURITY_LOG_PATH: &str = "/etc/log/security.log";

/// What is being done to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Open, read, list, run.
    Read,
    /// Write, create, replace.
    Write,
    /// Delete or rename away.
    Delete,
}

/// Who owns a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    System,
    Shared,
    User(u32),
}

impl Owner {
    fn encode(self) -> String {
        match self {
            Owner::System => String::from("system"),
            Owner::Shared => String::from("shared"),
            Owner::User(uid) => format!("{}", uid),
        }
    }

    fn decode(s: &str) -> Option<Self> {
        match s {
            "system" => Some(Owner::System),
            "shared" => Some(Owner::Shared),
            n => n.parse().ok().map(Owner::User),
        }
    }

    /// For people: "system", "shared", or the username.
    pub fn describe(self) -> String {
        match self {
            Owner::User(UNKNOWN_UID) => String::from("unknown"),
            Owner::User(uid) => users::USER_DB.lock().users.iter().find(|u| u.uid == uid)
                .map_or_else(|| format!("uid {}", uid), |u| u.username.clone()),
            other => other.encode(),
        }
    }
}

/// An ownership table entry: everything under `path` (unless a longer
/// entry or rule says otherwise).
#[derive(Clone, Debug)]
struct Entry {
    /// Lower case, no trailing slash ("/" for the root).
    path: String,
    owner: Owner,
    /// (uid, may change): users the owner shared it with.
    grants: Vec<(u32, bool)>,
}

struct Owners {
    loaded: bool,
    /// The table on the disk can't be read or kept: it isn't written over.
    frozen: bool,
    default: Owner,
    entries: Vec<Entry>,
}

static OWNERS: Mutex<Owners> = Mutex::new(Owners { loaded: false, frozen: false, default: Owner::System, entries: Vec::new() });

/// What VEILOS ships at the top of its volume (storage/): the system's on
/// an install from before ownership, whatever the default. (/cmd.exe,
/// /notepad.exe and /en-us it shipped once: install::RETIRED.)
const SHIPPED: &[&str] = &[
    "/system", "/lib", "/fonts", "/themes", "/en-us", "/tests", "/shell.vsh", "/config.vsh",
    "/cmd.exe", "/notepad.exe", "/wallpapr.jpg", "/spin.gif", "/data.bin", "/large.txt",
    "/readme.md", "/veilos.vol",
];

/// What VEILOS looks for by its path and doesn't work right without: it isn't
/// deleted, moved or renamed, nor is any folder it's in (`is_needed`). What is
/// `protected` needn't be here, and accounts' homes are asked of the accounts.
/// Lower case, as the table's entries.
const NEEDED: &[&str] = &[
    "/system", "/etc", "/boot", "/var", "/var/log", "/var/cache/mesh", "/home", "/tmp", "/net", "/mnt",
    "/desktop", MESH_SHARED, "/program files", "/program files (x86)",
    "/veilos.vol", "/shell.vsh", "/icons.vsh", "/settings.vsh", "/config.vsh", "/wallpapr.jpg",
    "/themes/dark.vsh", "/themes/light.vsh", "/themes/high_contrast.vsh",
    // The desktop's two fonts, and those for other scripts, Windows programs
    // and PDFs.
    "/fonts/cascadiamono.ttf", "/fonts/poppins-medium.ttf", "/fonts/fallback", "/fonts/liberation", "/fonts/pdf",
    // Wi-Fi cards' firmware.
    "/lib/firmware/iwlwifi-7265d-29.ucode",
    "/lib/firmware/ath10k/qca9377/hw1.0/firmware-6.bin", "/lib/firmware/ath10k/qca9377/hw1.0/board-2.bin",
];

/// Shared by default (entries in the table, so admins can change them).
const SHARED_BY_DEFAULT: &[&str] = &["/tmp", "/desktop", "/mnt", MESH_SHARED];

/// The folder paired mesh nodes may read and write (net/distributed.rs
/// DistributedFs): shared, so every account here can put files in it and
/// read what other machines leave there.
pub const MESH_SHARED: &str = "/mesh";

/// Where this node keeps the modules of mesh kernels other nodes sent it
/// (net/mesh_kernel.rs): the system's, so no account here can change what
/// runs for another node (an administrator can).
pub const MESH_CACHE: &str = "/var/cache/mesh";

/// `path` as the table keeps it: the one path of its file (vfs::clean_path),
/// in lower case.
fn norm(path: &str) -> String {
    crate::fs::vfs::clean_path(&path.to_ascii_lowercase())
}

/// A path to look the table's entries up by.
pub(super) struct Place {
    /// As `norm` has it.
    pub(super) path: String,
    /// What to compare instead, on a volume that ignores the case of more
    /// than ASCII letters (vfs::case_key). Entries are kept as `norm` has
    /// them, and folded only to compare: their volume may not be there.
    key: Option<String>,
}

impl Place {
    pub(super) fn of(path: &str) -> Place {
        let path = norm(path);
        let key = crate::fs::vfs::VFS.case_key(&path);
        Place { path, key }
    }

    /// An entry's path, as this place's is compared.
    fn theirs(&self, entry: &str) -> String {
        self.key.as_ref().and_then(|_| crate::fs::vfs::VFS.case_key(entry)).unwrap_or_else(|| String::from(entry))
    }

    fn mine(&self) -> &str {
        self.key.as_deref().unwrap_or(&self.path)
    }

    /// Is this place the entry's, or inside it?
    pub(super) fn inside(&self, entry: &str) -> bool {
        match self.key {
            None => under(&self.path, entry),
            Some(_) => under(self.mine(), &self.theirs(entry)),
        }
    }

    /// Is the entry's path this place, or inside it?
    pub(super) fn holds(&self, entry: &str) -> bool {
        match self.key {
            None => under(entry, &self.path),
            Some(_) => under(&self.theirs(entry), self.mine()),
        }
    }

    pub(super) fn is(&self, entry: &str) -> bool {
        match self.key {
            None => self.path == entry,
            Some(_) => self.mine() == self.theirs(entry),
        }
    }
}

/// Is `path` `prefix` or inside it?
fn under(path: &str, prefix: &str) -> bool {
    prefix == "/" || path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

/// Only admins read these, only root changes them.
fn sensitive(p: &str) -> bool {
    under(p, "/etc/keys") || under(p, "/etc/vaults") || under(p, "/etc/log") || p == "/etc/users.vdb"
        // With their copies, and the damaged ones kept (security::kept).
        || p.starts_with("/etc/users2.") || p.starts_with("/etc/owners.")
}

/// Everyone reads these, only root changes them.
fn protected(p: &str) -> bool {
    under(p, "/system") || under(p, "/etc") || under(p, "/boot") || under(p, "/var/update") || under(p, "/var/browser")
}

// -----| the table on disk |-----

impl Owners {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        match OWNERS_FILE.read() {
            Found::Text(text) => self.read_text(&text),
            Found::Copy(text) => {
                if !OWNERS_FILE.set_aside() {
                    crate::serial_println!("[ACCESS] the damaged table could not be kept");
                }
                self.read_text(&text);
                warn("The list of file owners was damaged. Its copy was used.");
                self.save();
            }
            Found::Nothing if users::USER_DB.lock().setup != users::Setup::Damaged => self.create(),
            _ => self.lost(),
        }
    }

    fn read_text(&mut self, text: &str) {
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("@default=") {
                self.default = Owner::decode(v.trim()).unwrap_or(Owner::System);
                continue;
            }
            self.entries.extend(entry_line(line));
        }
        crate::serial_println!("[ACCESS] {} owner entries, default {}", self.entries.len(), self.default.encode());
    }

    /// Who owns what isn't known any more: what isn't in someone's home (or
    /// VEILOS's own) is for administrators only, until they say whose it is.
    /// The damaged table is kept; if it can't be, or the accounts can't be
    /// read either, nothing is written.
    fn lost(&mut self) {
        self.default = Owner::User(UNKNOWN_UID);
        for (list, owner) in [(SHARED_BY_DEFAULT, Owner::Shared), (SHIPPED, Owner::System)] {
            self.entries.extend(list.iter().map(|p| Entry { path: String::from(*p), owner, grants: Vec::new() }));
        }
        self.frozen = users::USER_DB.lock().setup == users::Setup::Damaged || !OWNERS_FILE.set_aside();
        crate::serial_println!("[ACCESS] the ownership table can't be read{}", if self.frozen { ": nothing is written" } else { ": a new one is made" });
        warn("The list of file owners was lost. Files outside home folders are now for administrators only (see CHOWN).");
        self.save();
    }

    /// No table yet: VEILOS was just installed, or is upgrading from before
    /// ownership (the users file existed already).
    fn create(&mut self) {
        let (fresh, first_admin) = {
            let db = users::USER_DB.lock();
            let first = db.users.iter().filter(|u| u.role == UserRole::Admin).map(|u| u.uid).min();
            (db.fresh_install, first)
        };
        self.default = match (fresh, first_admin) {
            (false, Some(uid)) => Owner::User(uid),
            _ => Owner::System,
        };
        for p in SHARED_BY_DEFAULT {
            self.entries.push(Entry { path: String::from(*p), owner: Owner::Shared, grants: Vec::new() });
        }
        if self.default != Owner::System {
            for p in SHIPPED {
                self.entries.push(Entry { path: String::from(*p), owner: Owner::System, grants: Vec::new() });
            }
        }
        crate::serial_println!("[ACCESS] ownership table made: files already here belong to {} ({})",
            self.default.encode(), if fresh { "new install" } else { "from before ownership" });
        self.save();
    }

    fn save(&self) {
        if self.frozen {
            return;
        }
        let mut text = String::from("# VEILOS file owners - path, owner (uid, shared, system), grants (uid:r|rw)\n");
        text.push_str(&format!("@default={}\n", self.default.encode()));
        for e in &self.entries {
            let grants: Vec<String> = e.grants.iter().map(|(u, rw)| format!("{}:{}", u, if *rw { "rw" } else { "r" })).collect();
            text.push_str(&format!("{}\t{}\t{}\n", e.path, e.owner.encode(), grants.join(",")));
        }
        let _ = crate::fs::vfs::VFS.create_dir("/etc");
        OWNERS_FILE.write(&text);
    }

    /// The owner of `p` and its grants, and whether that came from the
    /// table's default (nothing more specific covers it).
    fn effective(&self, at: &Place) -> (Owner, Vec<(u32, bool)>, bool) {
        let p = at.path.as_str();
        // The deepest table entry (of those over one path, the one with the
        // most names in it: folding can change a name's length).
        let entry = self.entries.iter().filter(|e| at.inside(&e.path)).max_by_key(|e| (e.path != "/", e.path.matches('/').count()));
        // The user file rules: /home/<name>, /tmp/guest.
        let rule: Option<(usize, Owner)> = if let Some(rest) = p.strip_prefix("/home/") {
            let name = rest.split('/').next().unwrap_or("");
            users::USER_DB.lock().find(name).map(|u| ("/home/".len() + name.len(), Owner::User(u.uid)))
        } else if p == "/home" {
            Some((5, Owner::System))
        } else if under(p, users::GUEST_HOME) {
            users::USER_DB.lock().find("guest").map(|u| (users::GUEST_HOME.len(), Owner::User(u.uid)))
        } else {
            None
        };
        match (entry, rule) {
            (Some(e), Some((len, _))) if e.path.len() >= len => (e.owner, e.grants.clone(), false),
            (_, Some((_, owner))) => (owner, Vec::new(), false),
            (Some(e), None) => (e.owner, e.grants.clone(), false),
            (None, None) => (self.default, Vec::new(), true),
        }
    }
}

/// Load (or make) the ownership table. After users::init.
pub fn init() {
    crate::security::file_acl::init();
    let mut o = OWNERS.lock();
    o.load();
    // Tables made before the mesh's shared folder existed: mark it shared
    // (unless an admin has already given it an owner).
    if !o.entries.iter().any(|e| e.path == MESH_SHARED) {
        o.entries.push(Entry { path: String::from(MESH_SHARED), owner: Owner::Shared, grants: Vec::new() });
        o.save();
    }
    // The mesh kernel module cache is the system's, whatever the table's
    // default (an install whose default is Shared).
    if !o.entries.iter().any(|e| e.path == MESH_CACHE) {
        o.entries.push(Entry { path: String::from(MESH_CACHE), owner: Owner::System, grants: Vec::new() });
        o.save();
    }
}

// -----| deciding |-----

/// Someone acting: a uid, and what their account may do.
#[derive(Clone, Copy, Debug)]
pub struct Actor {
    pub uid: u32,
    /// root (or the kernel itself, uid 0 with nobody signed in).
    pub root: bool,
    /// user.manage: sees everything (logged).
    pub admin: bool,
}

impl Actor {
    pub const KERNEL: Actor = Actor { uid: 0, root: true, admin: true };
    /// No account: shared and system files only (mesh commands).
    pub const NOBODY: Actor = Actor { uid: u32::MAX, root: false, admin: false };

    /// The account with this uid.
    pub fn of_uid(uid: u32) -> Actor {
        if uid == 0 {
            return Actor::KERNEL;
        }
        let db = users::USER_DB.lock();
        match db.users.iter().find(|u| u.uid == uid) {
            Some(u) => Actor {
                uid,
                root: u.role == UserRole::Root,
                admin: db.capability_set_for(&u.username).has(Capability::UserManage),
            },
            None => Actor { uid, root: false, admin: false },
        }
    }

    /// The signed-in user (the kernel's own apps and the terminal act for
    /// them). Nobody signed in: the kernel.
    pub fn session() -> Actor {
        if REMOTE.load(core::sync::atomic::Ordering::Acquire) {
            return Actor::NOBODY;
        }
        let (name, logged_in) = {
            let s = users::SESSION.lock();
            (s.username.clone(), s.logged_in)
        };
        if !logged_in {
            return Actor::KERNEL;
        }
        let uid = users::USER_DB.lock().find(&name).map(|u| u.uid);
        match uid {
            Some(uid) => Actor::of_uid(uid),
            None => Actor { uid: u32::MAX, root: false, admin: false },
        }
    }
}

/// The signed-in user's uid (0: nobody, the kernel).
pub fn session_uid() -> u32 {
    Actor::session().uid
}

/// A command from another machine on the mesh is running
/// (terminal::execute_remote_command): the terminal's file checks act as
/// nobody, not as whoever is signed in here.
pub static REMOTE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// (admin uid, owner uid, top folder) already logged this session.
static LOGGED: Mutex<BTreeSet<(u32, u32, String)>> = Mutex::new(BTreeSet::new());

/// Does VEILOS need `path` to stay where it is (NEEDED, a folder one of those
/// is in, or an account's home)?
pub fn is_needed(path: &str) -> bool {
    needed(&Place::of(path))
}

fn needed(at: &Place) -> bool {
    if NEEDED.iter().any(|n| at.holds(n)) {
        return true;
    }
    match at.path.strip_prefix("/home/") {
        // (Their Desktop too: its files are the icons on it.)
        Some(rest) => {
            let name = rest.strip_suffix("/desktop").unwrap_or(rest);
            !name.contains('/') && users::USER_DB.lock().find(name).is_some()
        }
        None => false,
    }
}

/// Why what `is_needed` can't be moved or deleted, for people.
pub fn needed_text(path: &str) -> String {
    let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
    format!("VEILOS needs {} where it is, so it can't be moved, renamed or deleted", name)
}

/// May `who` do `op` to `path`? Admin access to another user's files is
/// allowed and logged (once per user, owner and top folder a session).
pub fn may_access(who: Actor, path: &str, op: Op) -> bool {
    let (ok, as_admin) = decide(who, path, op);
    if let Some((owner, p)) = as_admin {
        log_admin_access(who, owner, &p);
    }
    ok
}

/// May `who` see what is in the folder at `path`? Nothing is logged: asked
/// for each change a program is watching for (nt/watch.rs), those made while
/// the table or the log is being written too.
pub fn may_list(who: Actor, path: &str) -> bool {
    decide(who, path, Op::Read).0
}

/// The answer, and where only being an admin made it yes: whose it is and its
/// path, for the log. /etc is answered without the table, which is kept there
/// (`save` holds its lock).
fn decide(who: Actor, path: &str, op: Op) -> (bool, Option<(u32, String)>) {
    if who.root {
        return (true, None);
    }
    let at = Place::of(path);
    let p = &at.path;
    if who.uid == u32::MAX && op != Op::Read {
        // Nobody only reads, but for a mesh command's files in the shared
        // folder: a paired node may write those anyway (DistributedFs).
        let ok = op == Op::Write
            && REMOTE.load(core::sync::atomic::Ordering::Acquire)
            && at.inside(MESH_SHARED)
            && !at.is(MESH_SHARED)
            && crate::fs::vfs::VFS.same_volume(p, MESH_SHARED);
        if ok {
            seclog_as(0, &format!("mesh: a paired PC's command writes {}", p));
        }
        return (ok, None);
    }
    if sensitive(p) {
        let ok = op == Op::Read && who.admin;
        return (ok, ok.then(|| (u32::MAX, p.clone())));
    }
    if protected(p) || op == Op::Delete && needed(&at) {
        return (op == Op::Read, None);
    }
    let (owner, grants) = {
        let mut o = OWNERS.lock();
        o.load();
        let (owner, grants, _) = o.effective(&at);
        (owner, grants)
    };
    match owner {
        Owner::Shared => (true, None),
        Owner::System => (op == Op::Read || who.admin, None),
        Owner::User(uid) if uid == who.uid => (true, None),
        Owner::User(uid) => {
            if let Some(&(_, rw)) = grants.iter().find(|(g, _)| *g == who.uid) {
                if op == Op::Read || rw {
                    return (true, None);
                }
            }
            (who.admin, who.admin.then(|| (uid, p.clone())))
        }
    }
}

/// How a file is kept, whoever asks: what a sandbox's token is checked
/// against (security/token.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keeping {
    /// VEILOS's own and the system's: everybody reads it.
    System,
    /// Everybody's.
    Shared,
    /// Some user's, or only for administrators.
    Private,
}

pub fn kept(path: &str) -> Keeping {
    let at = Place::of(path);
    if sensitive(&at.path) {
        return Keeping::Private;
    }
    if protected(&at.path) {
        return Keeping::System;
    }
    let mut o = OWNERS.lock();
    o.load();
    match o.effective(&at).0 {
        Owner::System => Keeping::System,
        Owner::Shared => Keeping::Shared,
        Owner::User(_) => Keeping::Private,
    }
}

fn log_admin_access(who: Actor, owner: u32, p: &str) {
    // The first two components: /home/bob, /etc/keys.
    let top: String = {
        let mut parts = p.splitn(4, '/');
        let _ = parts.next();
        let a = parts.next().unwrap_or("");
        let b = parts.next().unwrap_or("");
        if b.is_empty() { format!("/{}", a) } else { format!("/{}/{}", a, b) }
    };
    if LOGGED.lock().insert((who.uid, owner, top.clone())) {
        let whose = if owner == u32::MAX { String::from("system's protected files") } else { format!("{}'s files", Owner::User(owner).describe()) };
        seclog_as(who.uid, &format!("admin access to {} ({})", whose, top));
    }
}

/// The capability an operation needs from the account as well.
fn capability_for(op: Op) -> Capability {
    match op {
        Op::Read => Capability::FsRead,
        Op::Write => Capability::FsWrite,
        Op::Delete => Capability::FsModify,
    }
}

/// What the signed-in user may do, taken now, for work that goes on after
/// this on another thread (a copy: gui::file_ops). Its checks are made as
/// the person who started it, whoever is signed in by the time they run,
/// and say nothing: the work reports what it was refused.
#[derive(Clone, Copy, Debug)]
pub struct Permit {
    who: Actor,
    /// The account's capability for Read, Write and Delete.
    caps: [bool; 3],
}

impl Permit {
    pub fn of_session() -> Permit {
        let who = Actor::session();
        let caps = if who.root || who.uid == u32::MAX {
            [true; 3]
        } else {
            let name = users::SESSION.lock().username.clone();
            let set = users::USER_DB.lock().capability_set_for(&name);
            [Op::Read, Op::Write, Op::Delete].map(|op| set.has(capability_for(op)))
        };
        Permit { who, caps }
    }

    /// user_may_quiet, as the user this was taken for.
    pub fn may(&self, path: &str, op: Op) -> bool {
        let cap = match op { Op::Read => self.caps[0], Op::Write => self.caps[1], Op::Delete => self.caps[2] };
        cap && may_access(self.who, path, op)
    }

    /// May the file at `path` give way to another of its name? What VEILOS
    /// needs there may: there's still one.
    pub fn may_replace(&self, path: &str) -> bool {
        self.caps[2] && self.may(path, Op::Write)
    }

    /// Their uid (note_created).
    pub fn uid(&self) -> u32 {
        self.who.uid
    }
}

/// `user_may` without the notification (the file manager asks every refresh).
pub fn user_may_quiet(path: &str, op: Op) -> bool {
    let who = Actor::session();
    let cap_ok = who.root || who.uid == u32::MAX || {
        let name = users::SESSION.lock().username.clone();
        users::USER_DB.lock().capability_set_for(&name).has(capability_for(op))
    };
    cap_ok && may_access(who, path, op)
}

/// The signed-in user doing `op` to `path` through the kernel's own apps,
/// the terminal or the desktop: their account's capability and
/// `may_access`. False is shown as a notification.
pub fn user_may(path: &str, op: Op) -> bool {
    let who = Actor::session();
    let cap_ok = who.root || who.uid == u32::MAX || {
        let name = users::SESSION.lock().username.clone();
        users::USER_DB.lock().capability_set_for(&name).has(capability_for(op))
    };
    let ok = cap_ok && may_access(who, path, op);
    if !ok {
        let what = match op { Op::Read => "open", Op::Write => "change", Op::Delete => "delete" };
        let text = if op == Op::Delete && is_needed(path) { needed_text(path) } else { format!("You can't {} {}", what, path) };
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Access", &text);
    }
    ok
}

/// The uid a Windows process acts as (sched::process::Process::uid).
pub fn process_actor(proc: &crate::sched::process::Process) -> Actor {
    Actor::of_uid(proc.uid.load(core::sync::atomic::Ordering::Relaxed))
}

/// The uid a new process runs as: its parent's, else the signed-in user's
/// (nobody signed in: 0, the kernel).
pub fn uid_for_new(parent_pid: u32) -> u32 {
    if parent_pid != 0 {
        if let Some(p) = crate::sched::process::PROCESSOR.lock().find(parent_pid) {
            return p.uid.load(core::sync::atomic::Ordering::Relaxed);
        }
    }
    session_uid()
}

/// `uid` made `path`: where it would otherwise only get the table's default,
/// it is theirs (files belong to whoever creates them; in someone's home,
/// a shared folder or a system folder they belong to that).
pub fn note_created(uid: u32, path: &str) {
    if uid == 0 || uid == u32::MAX {
        return;
    }
    let at = Place::of(path);
    let p = &at.path;
    if sensitive(p) || protected(p) {
        return;
    }
    let mut o = OWNERS.lock();
    if !o.loaded {
        return; // before access::init (boot): nothing is owned yet
    }
    let (owner, _, from_default) = o.effective(&at);
    if from_default && owner != Owner::User(uid) {
        o.entries.push(Entry { path: p.clone(), owner: Owner::User(uid), grants: Vec::new() });
        o.save();
    }
}

/// A file or folder was deleted: drop its entries (and those under it).
pub fn note_deleted(path: &str) {
    crate::security::file_acl::deleted(path);
    let at = Place::of(path);
    let mut o = OWNERS.lock();
    if !o.loaded {
        return; // before access::init (boot): nothing is owned yet
    }
    let before = o.entries.len();
    o.entries.retain(|e| !at.holds(&e.path) || SHARED_BY_DEFAULT.contains(&e.path.as_str()));
    if o.entries.len() != before {
        o.save();
    }
}

/// The upgrade chose its first admin: files already on the disk (the
/// table's default, if it is a user) are theirs.
pub fn set_default_owner(uid: u32) {
    let mut o = OWNERS.lock();
    o.load();
    if matches!(o.default, Owner::User(_)) && o.default != Owner::User(uid) {
        o.default = Owner::User(uid);
        o.save();
    }
}

/// A file or folder was renamed: its entries (and those under it) follow.
pub fn note_renamed(from: &str, to: &str) {
    crate::userland::file_prefs::note_renamed(from, to);
    crate::security::file_acl::renamed(from, to);
    let (at, t) = (Place::of(from), norm(to));
    let depth = at.path.matches('/').count();
    let mut o = OWNERS.lock();
    if !o.loaded {
        return; // before access::init (boot): nothing is owned yet
    }
    let mut changed = false;
    for e in o.entries.iter_mut() {
        if at.holds(&e.path) && !SHARED_BY_DEFAULT.contains(&e.path.as_str()) {
            // What is after the names of `from` (which needn't be spelt, or be
            // as long, as in the entry).
            let rest = e.path.match_indices('/').nth(depth).map_or("", |(i, _)| &e.path[i..]);
            e.path = format!("{}{}", t, rest);
            changed = true;
        }
    }
    if changed {
        o.save();
    }
}

/// Whose a file or folder is, as the table says of its very path (nothing, if
/// that comes from the folder it's in): kept when it's moved, to be put back
/// with it (gui::file_ops, Undo).
#[derive(Clone, Debug)]
pub struct Ownership(Option<Entry>);

pub fn ownership(path: &str) -> Ownership {
    let at = Place::of(path);
    let mut o = OWNERS.lock();
    o.load();
    Ownership(o.entries.iter().find(|e| at.is(&e.path)).cloned())
}

/// `path` is back where `was` was taken: it's whose it was.
pub fn put_ownership(path: &str, was: &Ownership) {
    let at = Place::of(path);
    if sensitive(&at.path) || protected(&at.path) {
        return;
    }
    let mut o = OWNERS.lock();
    o.load();
    let same = |a: &Entry, b: &Entry| a.owner == b.owner && a.grants == b.grants;
    let now = o.entries.iter().find(|e| at.is(&e.path)).cloned();
    if match (&now, &was.0) { (None, None) => true, (Some(a), Some(b)) => same(a, b), _ => false } {
        return;
    }
    o.entries.retain(|e| !at.is(&e.path));
    if let Some(e) = &was.0 {
        o.entries.push(Entry { path: at.path.clone(), ..e.clone() });
    }
    o.save();
}

// -----| changing owners (terminal OWNER, CHOWN, GRANT) |-----

/// The owner of `path`, and its grants (uid, may change), for people.
pub fn describe(path: &str) -> (String, Vec<(String, bool)>) {
    let at = Place::of(path);
    let p = &at.path;
    if sensitive(p) {
        return (String::from("system (protected; admins read)"), Vec::new());
    }
    if protected(p) {
        return (String::from("system (protected)"), Vec::new());
    }
    let (owner, grants) = {
        let mut o = OWNERS.lock();
        o.load();
        let (owner, grants, _) = o.effective(&at);
        (owner, grants)
    };
    (owner.describe(), grants.into_iter().map(|(u, rw)| (Owner::User(u).describe(), rw)).collect())
}

/// An admin gives `path` (and what is under it) to `owner`.
pub fn set_owner(who: Actor, path: &str, owner: Owner) -> Result<(), &'static str> {
    if !who.admin {
        return Err("only an admin can change who owns something");
    }
    let at = Place::of(path);
    let p = &at.path;
    if sensitive(p) || protected(p) {
        return Err("system folders always belong to the system");
    }
    let mut o = OWNERS.lock();
    o.load();
    // The grants on that exact path are kept. What is inside it goes with
    // it: deeper entries are dropped (but not the shared folders' own).
    let grants = o.entries.iter().find(|e| at.is(&e.path)).map(|e| e.grants.clone()).unwrap_or_default();
    o.entries.retain(|e| !at.holds(&e.path) || (!at.is(&e.path) && SHARED_BY_DEFAULT.contains(&e.path.as_str())));
    o.entries.push(Entry { path: p.clone(), owner, grants });
    o.save();
    drop(o);
    seclog_as(who.uid, &format!("owner of {} set to {}", p, owner.describe()));
    Ok(())
}

/// The owner of `path` (or an admin) shares it with `uid`: read, read and
/// change, or (None) no longer.
pub fn set_grant(who: Actor, path: &str, uid: u32, grant: Option<bool>) -> Result<(), &'static str> {
    let at = Place::of(path);
    let p = &at.path;
    if sensitive(p) || protected(p) {
        return Err("system folders can't be shared out");
    }
    let mut o = OWNERS.lock();
    o.load();
    let (owner, grants, _) = o.effective(&at);
    let mine = owner == Owner::User(who.uid);
    if !(mine || who.admin) {
        return Err("only its owner or an admin can share it");
    }
    if !matches!(owner, Owner::User(_)) {
        return Err("only a user's own files are shared out (shared and system ones are everyone's to read)");
    }
    let mut grants = grants;
    grants.retain(|(u, _)| *u != uid);
    if let Some(rw) = grant {
        grants.push((uid, rw));
    }
    o.entries.retain(|e| !at.is(&e.path));
    o.entries.push(Entry { path: p.clone(), owner, grants });
    o.save();
    drop(o);
    let how = match grant { Some(true) => "read and change", Some(false) => "read", None => "nothing (removed)" };
    seclog_as(who.uid, &format!("{} granted {} on {}", Owner::User(uid).describe(), how, p));
    Ok(())
}

// -----| the security log |-----

/// Append a line to the security log: time, the signed-in user, `what`.
pub fn seclog(what: &str) {
    let name = users::SESSION.lock().username.clone();
    seclog_line(if name.is_empty() { "-" } else { &name }, what);
}

/// Append a line for the user with `uid`.
pub fn seclog_as(uid: u32, what: &str) {
    let name = if uid == 0 { String::from("kernel") } else { Owner::User(uid).describe() };
    seclog_line(&name, what);
}

/// Append a line naming `user`.
pub fn seclog_line(user: &str, what: &str) {
    let t = crate::vsh::shell::wall_clock();
    let line = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}: {}\n",
        t.year, t.month, t.day, t.hour, t.minute, t.second, user, what);
    crate::serial_println!("[SECLOG] {}", line.trim_end());
    let vfs = &crate::fs::vfs::VFS;
    let _ = vfs.create_dir("/etc");
    let _ = vfs.create_dir(SECURITY_LOG_DIR);
    let ok = match vfs.open(SECURITY_LOG_PATH) {
        Ok(f) => {
            let at = f.len();
            f.write_at(at, line.as_bytes()).and_then(|_| f.sync()).is_ok()
        }
        Err(_) => vfs.write_file(SECURITY_LOG_PATH, line.as_bytes()).is_ok(),
    };
    if !ok {
        crate::serial_println!("[SECLOG] not written to {}", SECURITY_LOG_PATH);
    }
}

/// At sign-out: admin accesses are logged again in the next session.
pub fn end_session() {
    LOGGED.lock().clear();
}
