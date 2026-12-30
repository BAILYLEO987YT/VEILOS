// =============================================================================
// VEILOS: access tokens, and what a confined program may do (BROWSER_DESIGN.md, B6)
// =============================================================================
//
// A token says who a Windows program acts as: the account, its groups, and how
// far it's to be trusted (its integrity level). Every program starts with a
// copy of its parent's, and CreateProcessAsUser gives it a lesser one, made by
// CreateRestrictedToken:
//
//   - SIDs "for deny only": they no longer open anything;
//   - restricting SIDs: an access list has to let one of these in as well;
//   - an integrity level below medium: nothing of a higher level can be
//     written to.
//
// `Token::check` decides as Windows' AccessCheck does. A token with any of
// these is *reduced*, and a process with one is *confined*:
//
//   - What it opens is checked against an access list: the object's own, where
//     it keeps one (files, named objects, stations, desktops, processes, tokens), or
//     what Windows would have there (`file_descriptor`, `key_descriptor`).
//     This is on top of the account's own rules (security/access.rs), never
//     instead of them.
//   - `gate` lists the system calls it may make. One that isn't listed is
//     refused, so a call added later is closed to a sandbox until somebody has
//     thought about it. VEILOS's older call numbers and the native ones
//     (NATIVE_ABI_DESIGN.md) are all refused.
//
// As on Windows, handles it was given stay good for what they allow.
//
// An AppContainer's token (NtCreateLowBoxToken) names the container it's for
// and what that may do (capabilities). An access list has to let the user in
// *and*, by an entry of its own, the container, one of its capabilities or
// every container; a "less privileged" one isn't counted among every
// container. So what nobody thought of is closed to it. Stricter than Windows:
// an object with no access list at all is closed too, and so is the user's
// desktop. The network goes by capabilities (`may_net`), and the ports on this
// machine by whose sockets they are (nt/socket.rs, `connect`). Native apps,
// which go by their manifests, don't start in a sandbox (`starts_confined`).
//
// Not here: privileges (nobody holds one but SeChangeNotifyPrivilege).
// Asking for them fails.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use nt_abi::{status, sys, NtStatus, CURRENT_PROCESS, CURRENT_THREAD, USER_SID};
use spin::Mutex;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::mm::memory::{user_ptr_ok as ptr_ok, user_ptr_writable as out_ok};
use crate::nt::objects::{KernelObjectRef, HANDLE_NO_INHERIT};
use crate::nt::process::object;
use crate::sched::process::Process;
use crate::security::access::{Keeping, Op};
use crate::security::file_acl;

// -----| SIDs |-----

pub type Sid = Vec<u8>;

fn sid(authority: u8, subs: &[u32]) -> Sid {
    let mut s = alloc::vec![1, subs.len() as u8, 0, 0, 0, 0, 0, authority];
    subs.iter().for_each(|v| s.extend_from_slice(&v.to_le_bytes()));
    s
}

fn user() -> Sid { USER_SID.to_vec() }
fn everyone() -> Sid { sid(1, &[0]) }
fn system() -> Sid { sid(5, &[18]) }
fn users() -> Sid { sid(5, &[32, 545]) }
fn administrators() -> Sid { sid(5, &[32, 544]) }
fn authenticated() -> Sid { sid(5, &[11]) }
/// Restricted code: what an access list names to let restricted tokens in.
fn restricted() -> Sid { sid(5, &[12]) }
/// Every AppContainer, but the less privileged; and those too.
fn all_packages() -> Sid { sid(15, &[2, 1]) }
fn all_restricted_packages() -> Sid { sid(15, &[2, 2]) }
/// The capability `registryRead`: S-1-15-3-1024 and the SHA-256 of its name.
fn registry_read() -> Sid {
    sid(15, &[3, 1024, 1065365936, 1281604716, 3511738428, 1654721687, 432734479, 3232135806, 4053264122, 3456934681])
}
/// What a container may do on the network: be a client on the internet, a
/// server too, and reach this machine and those near it.
const INTERNET_CLIENT: u32 = 1;
const INTERNET_SERVER: u32 = 2;
const PRIVATE_NETWORK: u32 = 3;

/// A package's SID: S-1-15-2 and seven or eleven numbers more.
fn is_package(s: &[u8]) -> bool {
    matches!(s.len(), 40 | 56) && s[7] == 15 && s[8..12] == [2, 0, 0, 0]
}

/// "S-1-15-2-...".
fn sid_text(s: &[u8]) -> alloc::string::String {
    let mut t = alloc::format!("S-1-{}", s.get(7).copied().unwrap_or(0));
    s.get(8..).unwrap_or(&[]).chunks_exact(4).for_each(|c| t.push_str(&alloc::format!("-{}", u32::from_le_bytes(c.try_into().unwrap()))));
    t
}

/// The user's sign-in. There's one session, so one of these.
fn logon() -> Sid { sid(5, &[5, 0, 0x3E7]) }
/// The primary group of the user's account.
fn primary_group() -> Sid { sid(5, &[21, 1000, 1000, 1000, 513]) }

const SID_MAX: usize = 8 + 15 * 4;

/// The SID at the start of `b`.
fn sid_in(b: &[u8]) -> Option<Sid> {
    let n = 8 + 4 * *b.get(1)? as usize;
    (b[0] == 1 && n <= SID_MAX).then(|| b.get(..n).map(|s| s.to_vec())).flatten()
}

// -----| access lists and descriptors |-----

const READ_CONTROL: u32 = 0x2_0000;
const WRITE_DAC: u32 = 0x4_0000;
const DELETE: u32 = 0x1_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x100_0000;
const MAXIMUM_ALLOWED: u32 = 0x200_0000;
const GENERIC_ALL: u32 = 0x1000_0000;

/// What GENERIC_READ, _WRITE, _EXECUTE and _ALL mean for a kind of object.
#[derive(Clone, Copy)]
pub struct Rights {
    pub read: u32,
    pub write: u32,
    pub execute: u32,
    pub all: u32,
}

impl Rights {
    pub const FILE: Rights = Rights { read: 0x12_0089, write: 0x12_0116, execute: 0x12_00A0, all: 0x1F_01FF };
    pub const KEY: Rights = Rights { read: 0x2_0019, write: 0x2_0006, execute: 0x2_0019, all: 0xF_003F };
    /// (On Windows, ending a process counts as executing, which programs of a
    /// lower level may do. Here it's writing: a sandbox doesn't end the
    /// user's programs.)
    pub const PROCESS: Rights = Rights { read: 0x2_0410, write: 0x2_0BEB, execute: 0x12_1000, all: 0x1F_FFFF };
    pub const THREAD: Rights = Rights { read: 0x2_0048, write: 0x2_0437, execute: 0x12_0800, all: 0x1F_FFFF };
    /// Events, mutexes, semaphores and timers.
    pub const SYNC: Rights = Rights { read: 0x2_0001, write: 0x2_0002, execute: 0x12_0000, all: 0x1F_0003 };
    pub const SECTION: Rights = Rights { read: 0x2_0005, write: 0x2_0002, execute: 0x2_0008, all: 0xF_001F };
    pub const DIRECTORY: Rights = Rights { read: 0x2_0003, write: 0x2_000C, execute: 0x2_0003, all: 0xF_000F };
    pub const STATION: Rights = Rights { read: 0x2_0303, write: 0x2_001C, execute: 0x2_0060, all: 0xF_037F };
    pub const DESKTOP: Rights = Rights { read: 0x2_0041, write: 0x2_00BE, execute: 0x2_0100, all: 0xF_01FF };
    /// (Impersonating is with changing here, duplicating too: they're how a
    /// token is used, not looked at.)
    const TOKEN: Rights = Rights { read: 0x2_0008, write: 0x2_00E7, execute: 0x2_0000, all: 0xF_01FF };

    pub fn map(&self, access: u32) -> u32 {
        let mut a = access & 0x0FFF_FFFF & !GENERIC_ALL;
        for (generic, means) in [(0x8000_0000, self.read), (0x4000_0000, self.write), (0x2000_0000, self.execute), (GENERIC_ALL, self.all)] {
            if access & generic != 0 {
                a |= means;
            }
        }
        a
    }
}

#[derive(Clone)]
struct Ace {
    deny: bool,
    mask: u32,
    sid: Sid,
}

/// Who may do what to an object.
#[derive(Clone, Default)]
pub struct Descriptor {
    owner: Option<Sid>,
    /// None: anybody may do anything.
    dacl: Option<Vec<Ace>>,
    /// Its integrity level and what's kept from lower ones; medium, and
    /// writing, if it doesn't say.
    label: Option<(u32, u32)>,
}

const LOW: u32 = 0x1000;
const MEDIUM: u32 = 0x2000;
const NO_WRITE_UP: u32 = 1;
const NO_READ_UP: u32 = 2;
const NO_EXECUTE_UP: u32 = 4;

const INVALID_ACL: NtStatus = 0xC000_0077u32 as NtStatus;
const INVALID_SECURITY_DESCR: NtStatus = 0xC000_0079u32 as NtStatus;

/// An ACL's entries, as (type, flags, mask, SID).
fn entries(acl: &[u8]) -> Result<Vec<(u8, u8, u32, Sid)>, NtStatus> {
    let size = acl.get(2..4).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).filter(|&n| (8..=acl.len()).contains(&n)).ok_or(INVALID_ACL)?;
    let mut at = 8;
    let mut list = Vec::new();
    for _ in 0..u16::from_le_bytes([acl[4], acl[5]]) {
        let head = acl[..size].get(at..at + 4).ok_or(INVALID_ACL)?;
        let n = u16::from_le_bytes([head[2], head[3]]) as usize;
        let body = acl[..size].get(at..at + n).filter(|b| b.len() >= 16).ok_or(INVALID_ACL)?;
        let mask = u32::from_le_bytes(body[4..8].try_into().unwrap());
        // Object and conditional entries aren't understood. One that lets
        // somebody in may be passed over; one that keeps somebody out can't.
        match head[0] {
            0 | 1 | 0x11 => list.push((head[0], head[1], mask, sid_in(&body[8..]).ok_or(INVALID_ACL)?)),
            6 | 10 | 12 => return Err(INVALID_ACL),
            _ => {}
        }
        at += n;
    }
    Ok(list)
}

fn dacl_of(acl: &[u8]) -> Result<Vec<Ace>, NtStatus> {
    const INHERIT_ONLY: u8 = 8;
    Ok(entries(acl)?.into_iter().filter(|e| e.0 <= 1 && e.1 & INHERIT_ONLY == 0).map(|(kind, _, mask, sid)| Ace { deny: kind == 1, mask, sid }).collect())
}

fn label_of(sacl: &[u8]) -> Result<Option<(u32, u32)>, NtStatus> {
    Ok(entries(sacl)?.into_iter().find(|e| e.0 == 0x11).and_then(|(_, _, policy, sid)| Some((level_in(&sid)?, policy))))
}

/// The level a mandatory label's SID (S-1-16-N) stands for.
fn level_in(sid: &[u8]) -> Option<u32> {
    (sid.len() == 12 && sid[7] == 16).then(|| u32::from_le_bytes(sid[8..12].try_into().unwrap()))
}

impl Descriptor {
    /// `all` for the user, the system and the user's session.
    pub fn for_user() -> Descriptor {
        let list = [user(), system(), logon()].map(|sid| Ace { deny: false, mask: GENERIC_ALL, sid }).to_vec();
        Descriptor { owner: Some(user()), dacl: Some(list), label: None }
    }

    /// The same, but for programs of low integrity too, if nothing else is
    /// said of it.
    pub fn for_low(mut self) -> Descriptor {
        self.label.get_or_insert((LOW, NO_WRITE_UP));
        self
    }

    fn of(owner: Sid, allowed: &[(Sid, u32)]) -> Descriptor {
        let list = allowed.iter().map(|(sid, mask)| Ace { deny: false, mask: *mask, sid: sid.clone() }).collect();
        Descriptor { owner: Some(owner), dacl: Some(list), label: None }
    }

    /// From a self-relative descriptor's bytes.
    pub fn parse(b: &[u8]) -> Result<Descriptor, NtStatus> {
        const DACL_PRESENT: u16 = 4;
        const SACL_PRESENT: u16 = 0x10;
        let word = |at: usize| b.get(at..at + 4).map(|v| u32::from_le_bytes(v.try_into().unwrap()) as usize).ok_or(INVALID_SECURITY_DESCR);
        let (control, owner) = (word(0)? >> 16, word(4)?);
        let (sacl, dacl) = (word(12)?, word(16)?);
        let part = |at: usize| b.get(at..).ok_or(INVALID_SECURITY_DESCR);
        let has = |bit: u16, at: usize| control as u16 & bit != 0 && at != 0;
        Ok(Descriptor {
            owner: if owner != 0 { sid_in(part(owner)?) } else { None },
            dacl: if has(DACL_PRESENT, dacl) { Some(dacl_of(part(dacl)?)?) } else { None },
            label: if has(SACL_PRESENT, sacl) { label_of(part(sacl)?)? } else { None },
        })
    }

    /// The caller's SECURITY_DESCRIPTOR at `p`, in either form.
    fn read(p: u64) -> Result<Descriptor, NtStatus> {
        const SELF_RELATIVE: u16 = 0x8000;
        let head = bytes(p, 20)?;
        let control = u16::from_le_bytes([head[2], head[3]]);
        // The parts, and where each is.
        let at: [u64; 4] = if control & SELF_RELATIVE != 0 {
            core::array::from_fn(|i| match u32::from_le_bytes(head[4 + i * 4..8 + i * 4].try_into().unwrap()) {
                0 => 0,
                n => p.wrapping_add(n as u64),
            })
        } else {
            let b = bytes(p, 40)?;
            core::array::from_fn(|i| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap()))
        };
        let [owner, _, sacl, dacl] = at;
        Ok(Descriptor {
            owner: if owner != 0 { Some(read_sid(owner)?) } else { None },
            dacl: if control & 4 != 0 && dacl != 0 { Some(dacl_of(&read_acl(dacl)?)?) } else { None },
            label: if control & 0x10 != 0 && sacl != 0 { label_of(&read_acl(sacl)?)? } else { None },
        })
    }
}

// -----| tokens |-----

/// SE_GROUP_*: always on, on by default, on, and only for keeping out.
const GROUP_ON: u32 = 7;
const GROUP_OWNER: u32 = 8;
const GROUP_ENABLED: u32 = 4;
const GROUP_DENY_ONLY: u32 = 0x10;
const GROUP_LOGON: u32 = 0xC000_0000;

/// SeChangeNotifyPrivilege, on by default: the one everybody has.
const CHANGE_NOTIFY: (u64, u32) = (23, 3);

/// An AppContainer: its package's SID, and its capabilities.
#[derive(Clone)]
struct Container {
    sid: Sid,
    capabilities: Vec<(Sid, u32)>,
    /// Not one of ALL APPLICATION PACKAGES.
    less: bool,
    number: u32,
}

impl Container {
    fn has(&self, s: &Sid) -> bool {
        *s == self.sid || *s == all_restricted_packages() || !self.less && *s == all_packages()
            || self.capabilities.iter().any(|(c, how)| c == s && how & GROUP_ENABLED != 0)
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(0x1_0000);

pub struct Token {
    id: u64,
    /// The tokens it was made from.
    from: Vec<u64>,
    user_deny_only: bool,
    groups: Vec<(Sid, u32)>,
    /// None: not restricted. (With none in it, nothing gets past.)
    restricting: Option<Vec<Sid>>,
    /// The restricting SIDs count for writing only.
    write_restricted: bool,
    privileges: Vec<(u64, u32)>,
    container: Option<Container>,
    /// The impersonation level; None: a primary token, a process's.
    level: Option<u32>,
    integrity: AtomicU32,
    /// An ACL, for what's made without a descriptor (None: anybody).
    default_dacl: Mutex<Option<Vec<u8>>>,
    /// Who may open the token itself.
    security: Mutex<Descriptor>,
}

fn acl(allowed: &[(Sid, u32)]) -> Vec<u8> {
    let mut b = alloc::vec![2, 0, 0, 0, allowed.len() as u8, 0, 0, 0];
    for (sid, mask) in allowed {
        b.extend_from_slice(&[0, 0, (8 + sid.len()) as u8, 0]);
        b.extend_from_slice(&mask.to_le_bytes());
        b.extend_from_slice(sid);
    }
    let n = b.len() as u16;
    b[2..4].copy_from_slice(&n.to_le_bytes());
    b
}

impl Token {
    /// The signed-in user's.
    pub fn for_user() -> Arc<Token> {
        let groups = [(primary_group(), GROUP_ON), (everyone(), GROUP_ON), (users(), GROUP_ON), (authenticated(), GROUP_ON), (logon(), GROUP_ON | GROUP_LOGON)];
        Arc::new(Token {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            from: Vec::new(),
            user_deny_only: false,
            groups: groups.to_vec(),
            restricting: None,
            write_restricted: false,
            privileges: alloc::vec![CHANGE_NOTIFY],
            container: None,
            level: None,
            integrity: AtomicU32::new(MEDIUM),
            default_dacl: Mutex::new(Some(acl(&[(user(), GENERIC_ALL), (system(), GENERIC_ALL), (logon(), 0xA000_0000)]))),
            security: Mutex::new(Descriptor::for_user()),
        })
    }

    /// One like it, of its own.
    pub fn copy(&self, level: Option<u32>) -> Token {
        let mut from = self.from.clone();
        from.push(self.id);
        Token {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            from,
            user_deny_only: self.user_deny_only,
            groups: self.groups.clone(),
            restricting: self.restricting.clone(),
            write_restricted: self.write_restricted,
            privileges: self.privileges.clone(),
            container: self.container.clone(),
            level,
            integrity: AtomicU32::new(self.integrity()),
            default_dacl: Mutex::new(self.default_dacl.lock().clone()),
            security: Mutex::new(self.security.lock().clone()),
        }
    }

    pub fn integrity(&self) -> u32 {
        self.integrity.load(Ordering::Acquire)
    }

    /// Does it allow nothing that `other` doesn't? (Not every one that does
    /// is seen to: only those made from it, or alike.)
    fn no_more_than(&self, other: &Token) -> bool {
        let denied = |t: &Token| {
            let mut d: Vec<Sid> = t.groups.iter().filter(|g| g.1 & GROUP_DENY_ONLY != 0).map(|g| g.0.clone()).collect();
            d.extend(t.user_deny_only.then(user));
            d
        };
        let own = denied(self);
        let restricted = match (&self.restricting, &other.restricting) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => a.iter().all(|s| b.contains(s)) && (!self.write_restricted || other.write_restricted),
        };
        let contained = match (&self.container, &other.container) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => a.sid == b.sid && (a.less || !b.less) && a.capabilities.iter().all(|c| b.capabilities.contains(c)),
        };
        self.integrity() <= other.integrity() && restricted && contained && denied(other).iter().all(|s| own.contains(s))
    }

    /// Does it allow less than the user's own?
    pub fn reduced(&self) -> bool {
        self.user_deny_only || self.container.is_some() || self.restricting.is_some() || self.integrity() < MEDIUM || self.groups.iter().any(|g| g.1 & GROUP_DENY_ONLY != 0)
    }

    /// Does it have an administrator's groups (`raise`)?
    pub fn raised(&self) -> bool {
        self.groups.iter().any(|(g, how)| *g == administrators() && how & GROUP_DENY_ONLY == 0)
    }

    /// Whether `sid` is one it has, for being let in or being kept out.
    fn has(&self, sid: &Sid, deny: bool) -> bool {
        if sid[..] == USER_SID {
            return deny || !self.user_deny_only;
        }
        self.groups.iter().any(|(g, how)| g == sid && if deny { how & (GROUP_ENABLED | GROUP_DENY_ONLY) != 0 } else { how & GROUP_ENABLED != 0 && how & GROUP_DENY_ONLY == 0 })
    }

    /// Everything `d` lets it do, to a kind of object with these `rights`.
    fn granted(&self, d: &Descriptor, rights: Rights) -> u32 {
        // In order: what an entry denies, a later one can't allow, and the
        // other way round.
        let pass = |has: &dyn Fn(&Sid, bool) -> bool| {
            let mut allowed = match &d.dacl {
                None => return rights.all,
                Some(_) if d.owner.as_ref().is_some_and(|o| has(o, false)) => READ_CONTROL | WRITE_DAC,
                Some(_) => 0,
            };
            let mut denied = 0;
            for a in d.dacl.iter().flatten().filter(|a| has(&a.sid, a.deny)) {
                let mask = rights.map(a.mask);
                if a.deny { denied |= mask & !allowed } else { allowed |= mask & !denied }
            }
            allowed
        };
        let mut all = pass(&|s, deny| self.has(s, deny));
        if let Some(list) = &self.restricting {
            let second = pass(&|s, _| list.contains(s));
            let free = if self.write_restricted { rights.read | rights.execute } else { 0 };
            all &= second | free;
        }
        if let Some(c) = &self.container {
            // What lets the container in does so whatever the integrity level
            // (they're all low): giving it a folder is enough.
            return if d.dacl.is_none() { 0 } else { all & rights.all & pass(&|s, _| c.has(s)) };
        }
        let (level, policy) = d.label.unwrap_or((MEDIUM, NO_WRITE_UP));
        if self.integrity() < level {
            let kept = [(NO_READ_UP, rights.read), (NO_EXECUTE_UP, rights.execute), (NO_WRITE_UP, rights.write)];
            all &= kept.iter().filter(|(bit, _)| policy & bit == 0).fold(0, |m, (_, r)| m | r);
        }
        all & rights.all
    }

    /// May it have `wanted` (generic rights and MAXIMUM_ALLOWED among them) of
    /// an object with `d`? What it then has.
    pub fn check(&self, d: &Descriptor, rights: Rights, wanted: u32) -> Result<u32, NtStatus> {
        if wanted & ACCESS_SYSTEM_SECURITY != 0 {
            return Err(PRIVILEGE_NOT_HELD);
        }
        let need = rights.map(wanted & !MAXIMUM_ALLOWED);
        let all = self.granted(d, rights);
        if need & !all != 0 || all == 0 {
            return Err(status::ACCESS_DENIED);
        }
        Ok(if wanted & MAXIMUM_ALLOWED != 0 { all } else { need })
    }

    /// Who may open this token: as said of it, but it's never of a higher
    /// level than what it allows, and lower ones don't look at it either.
    fn descriptor(&self) -> Descriptor {
        let mut d = self.security.lock().clone();
        let (level, policy) = d.label.unwrap_or((MEDIUM, 0));
        d.label = Some((level.min(self.integrity()), policy | NO_WRITE_UP | NO_READ_UP));
        d
    }

    /// The descriptor of something made with this token, and given none.
    pub fn default_descriptor(&self) -> Descriptor {
        let dacl = self.default_dacl.lock().as_ref().map(|a| dacl_of(a).unwrap_or_default());
        Descriptor { owner: Some(user()), dacl, label: Some((self.integrity(), NO_WRITE_UP)) }
    }
}

const PRIVILEGE_NOT_HELD: NtStatus = 0xC000_0061u32 as NtStatus;
const NO_TOKEN: NtStatus = 0xC000_007Cu32 as NtStatus;
const BAD_IMPERSONATION_LEVEL: NtStatus = 0xC000_00A5u32 as NtStatus;
const BAD_TOKEN_TYPE: NtStatus = 0xC000_00A8u32 as NtStatus;

// -----| whose token counts |-----

/// The token a call by the running thread of `proc` is judged by: the one it
/// impersonates with, or its process's.
pub fn effective(proc: &Process) -> Arc<Token> {
    let own = crate::nt::process::current_thread(proc).and_then(|t| t.token.lock().clone());
    own.unwrap_or_else(|| proc.token.lock().clone())
}

/// The token, if it's a reduced one: then there's more to check.
fn reduced(proc: &Process) -> Option<Arc<Token>> {
    let t = effective(proc);
    t.reduced().then_some(t)
}

pub fn confined(proc: &Process) -> bool {
    proc.confined.load(Ordering::Acquire)
}

/// Give a process being made its token: `given`, or a copy of its parent's.
/// Its descriptor is what its parent's token gives new things.
pub fn start(process: &Process, given: Option<Arc<Token>>, parent: Option<&Process>) {
    let token = match (given, parent) {
        (Some(t), _) => t,
        (None, Some(p)) => {
            let t = p.token.lock().clone();
            let new = t.copy(None);
            *new.security.lock() = effective(p).default_descriptor();
            Arc::new(new)
        }
        (None, None) => Token::for_user(),
    };
    *process.security.lock() = parent.map_or_else(Token::for_user, effective).default_descriptor();
    process.confined.store(token.reduced(), Ordering::Release);
    if let Some(c) = &token.container {
        let how = if c.less { ", less privileged," } else { "" };
        crate::serial_println!("[SANDBOX] pid {} is in container {}{} with {} capabilities", process.pid, sid_text(&c.sid), how, c.capabilities.len());
    }
    *process.token.lock() = token;
}

/// Whether the user a process runs as is an administrator, whose programs may
/// say so if they need to (`raise`).
pub fn may_raise(uid: u32) -> bool {
    let who = crate::security::access::Actor::of_uid(uid);
    who.admin || who.root
}

/// Give a process being made an administrator's token, if its user is one and
/// its token isn't a reduced one: it asks for that in its manifest, or was
/// started so ("runas"). An administrator's programs may change what's the
/// system's with either token; this one says so, which installers look for.
pub fn raise(process: &Process) {
    let mut token = process.token.lock();
    if token.reduced() || token.raised() || !may_raise(process.uid.load(Ordering::Acquire)) {
        return;
    }
    let mut new = token.copy(None);
    new.groups.push((administrators(), GROUP_ON | GROUP_OWNER));
    *token = Arc::new(new);
    crate::serial_println!("[SECURITY] pid {} runs as an administrator", process.pid);
}

/// Will a process that's given `token`, or else its parent's, be confined?
pub fn starts_confined(token: Option<&Token>, parent: u32) -> bool {
    match token {
        Some(t) => t.reduced(),
        None => crate::sched::process::PROCESSOR.lock().find(parent).is_some_and(|p| confined(&p)),
    }
}

// -----| what's checked |-----

/// Said once for each process and thing refused. What was said goes with the
/// process.
pub fn refused(proc: &Process, what: &str) {
    let mut said = proc.refusals_said.lock();
    if said.len() > 256 {
        said.clear();
    }
    if said.insert(alloc::string::String::from(what)) {
        crate::serial_println!("[SANDBOX] pid {}: refused {}", proc.pid, what);
    }
}

/// What Windows would have on a file there to begin with, for one that the
/// account may do `op` to already: its owner, and who's let in.
fn begins_with(path: &str) -> (Sid, Vec<(Sid, u32)>) {
    let f = Rights::FILE;
    let kept = crate::security::access::kept(path);
    let p = crate::fs::vfs::clean_path(path).to_ascii_lowercase();
    let in_system = ["/system", "/fonts", "/program files", "/program files (x86)"].iter().any(|d| p.strip_prefix(d).is_some_and(|r| r.is_empty() || r.starts_with('/')));
    let everybody = f.read | f.execute;
    match kept {
        // Read and run by everybody; C:\Windows and C:\Program Files by
        // containers too.
        Keeping::System => {
            let mut list = alloc::vec![(system(), GENERIC_ALL), (users(), everybody), (user(), GENERIC_ALL)];
            if in_system {
                list.extend([(all_packages(), everybody), (all_restricted_packages(), everybody)]);
            }
            (system(), list)
        }
        // (Whose it is isn't known: the one who asks may as well be.)
        Keeping::Shared => (user(), alloc::vec![(system(), GENERIC_ALL), (authenticated(), f.read | f.write | f.execute | DELETE)]),
        Keeping::Private => (user(), alloc::vec![(user(), GENERIC_ALL), (system(), GENERIC_ALL)]),
    }
}

/// A file's or folder's list as Windows would show it: its owner, the entries
/// (None: anybody may do anything), whether it's cut off from above, and its
/// label.
fn file_list(path: &str, folder: bool) -> (Sid, Option<Vec<file_acl::Entry>>, bool, Option<file_acl::Label>) {
    let (owner, begins) = begins_with(path);
    let set = file_acl::of(path, folder);
    let label = set.as_ref().and_then(|l| l.label);
    if set.as_ref().is_some_and(|l| l.open) {
        return (owner, None, set.is_some_and(|l| l.cut_off), label);
    }
    let (mut list, add, cut_off) = set.map_or((Vec::new(), true, false), |l| (l.entries, l.begins, l.cut_off));
    if add {
        let flags = file_acl::FROM_ABOVE | if folder { file_acl::FOR_FILES | file_acl::FOR_FOLDERS } else { 0 };
        list.extend(begins.into_iter().map(|(sid, mask)| file_acl::Entry { deny: false, flags, mask: Rights::FILE.map(mask), sid }));
    }
    (owner, Some(list), cut_off, label)
}

fn file_descriptor(path: &str, folder: bool) -> Descriptor {
    let (owner, list, _, label) = file_list(path, folder);
    let aces = |l: Vec<file_acl::Entry>| l.into_iter().filter(|e| e.flags & file_acl::ONLY_INSIDE == 0).map(|e| Ace { deny: e.deny, mask: e.mask, sid: e.sid }).collect();
    let label = label.filter(|l| l.flags & file_acl::ONLY_INSIDE == 0).map(|l| (l.level, l.policy));
    Descriptor { owner: Some(owner), dacl: list.map(aces), label }
}

/// `op` on the file at `path`, for the running thread (its account's rules
/// have been asked already).
pub fn may_file(proc: &Process, path: &str, op: Op) -> Result<(), NtStatus> {
    let token = effective(proc);
    // What's to be asked of a file with no list of its own or from above has
    // been: the account's rules.
    if !token.reduced() && file_acl::of(path, false).is_none() {
        return Ok(());
    }
    let folder = |p: &str| crate::fs::vfs::VFS.stat(p).is_some_and(|s| s.is_dir);
    let wanted = match op {
        Op::Read => Rights::FILE.read,
        Op::Write => Rights::FILE.write,
        Op::Delete => DELETE,
    };
    let mut r = token.check(&file_descriptor(path, folder(path)), Rights::FILE, wanted);
    if r.is_err() && op == Op::Delete {
        // Or the folder it's in lets what's inside be deleted.
        const DELETE_CHILD: u32 = 0x40;
        if let Some((dir, _)) = path.trim_end_matches('/').rsplit_once('/').filter(|(d, _)| !d.is_empty()) {
            r = token.check(&file_descriptor(dir, true), Rights::FILE, DELETE_CHILD);
        }
    }
    if r.is_err() {
        refused(proc, &alloc::format!("{:?} {}", op, path));
    }
    r.map(|_| ())
}

/// Opening the file at `path` with what of `access` is about its list.
pub fn may_see_list(proc: &Process, path: &str, access: u32) -> Result<(), NtStatus> {
    let about = access & (READ_CONTROL | WRITE_DAC | WRITE_OWNER);
    let token = effective(proc);
    // (Read access brings READ_CONTROL with it: that's `may_file`'s.)
    if about & !READ_CONTROL == 0 && access & 1 != 0 || about == 0 || !token.reduced() && file_acl::of(path, false).is_none() {
        return Ok(());
    }
    let folder = crate::fs::vfs::VFS.stat(path).is_some_and(|s| s.is_dir);
    token.check(&file_descriptor(path, folder), Rights::FILE, about).map(|_| ())
}

/// `may_file` for reading, by whichever process's call the running thread is
/// in (the module loader's reads). The kernel's own reads aren't asked about.
pub fn may_load(path: &str) -> bool {
    crate::sched::process::syscall_process().is_none_or(|p| may_file(p, path, Op::Read).is_ok())
}

/// Reading (`write`: changing) a registry key: the user's own, or the
/// machine's.
pub fn may_key(proc: &Process, users_own: bool, write: bool) -> bool {
    let Some(token) = reduced(proc) else { return true };
    let k = Rights::KEY;
    let d = if users_own {
        Descriptor::of(user(), &[(user(), GENERIC_ALL), (system(), GENERIC_ALL), (restricted(), k.read), (all_packages(), k.read), (registry_read(), k.read)])
    } else {
        Descriptor::of(system(), &[(user(), GENERIC_ALL), (system(), GENERIC_ALL), (users(), k.read), (all_packages(), k.read), (registry_read(), k.read)])
    };
    token.check(&d, k, if write { k.write } else { k.read }).is_ok()
}

/// Opening an object with descriptor `d` for `wanted`, if a reduced token asks.
pub fn may_open(proc: &Process, d: &Descriptor, rights: Rights, wanted: u32, what: &str) -> Result<(), NtStatus> {
    let Some(token) = reduced(proc) else { return Ok(()) };
    let r = token.check(d, rights, wanted);
    if r.is_err() {
        refused(proc, what);
    }
    r.map(|_| ())
}

/// The descriptor for an object being made: the one at `given` (the caller's
/// SECURITY_DESCRIPTOR), or the token's default. A lower level's objects are
/// that level's, whatever was given.
pub fn descriptor_for_new(proc: &Process, given: u64) -> Result<Descriptor, NtStatus> {
    let token = effective(proc);
    let default = token.default_descriptor();
    if given == 0 {
        return Ok(default);
    }
    let mut d = Descriptor::read(given)?;
    if d.label.is_none_or(|l| l.0 > token.integrity()) {
        d.label = default.label;
    }
    Ok(d)
}

/// Opening `target`, or a thread of it, for `wanted`: what the handle may do.
pub fn open_process(proc: &Process, target: &Process, rights: Rights, wanted: u32) -> Result<u32, NtStatus> {
    let all = if wanted & MAXIMUM_ALLOWED != 0 { rights.all } else { rights.map(wanted) };
    if target.pid == proc.pid {
        return Ok(all);
    }
    let Some(token) = reduced(proc) else { return Ok(all) };
    let mut d = target.security.lock().clone();
    d.label = Some((target.token.lock().integrity(), NO_WRITE_UP | NO_READ_UP));
    let r = token.check(&d, rights, wanted);
    if r.is_err() {
        refused(proc, &alloc::format!("opening pid {}", target.pid));
    }
    r
}

/// Sound, for programs of low integrity too, as on Windows: a browser plays
/// from a process of its own that is one. Refused, it finds no device, and
/// plays everything in silence. Pages' own processes (untrusted) go without.
fn may_play(proc: &Process) -> Result<(), NtStatus> {
    may_open(proc, &Descriptor::for_user().for_low(), Rights::STATION, GENERIC_ALL, "sound")
}

/// The user's session: its console.
fn may_session(proc: &Process, what: &str) -> Result<(), NtStatus> {
    may_open(proc, &Descriptor::for_user(), Rights::STATION, GENERIC_ALL, what)
}

/// What Windows lets everybody open: the socket and named pipe devices.
fn may_device(proc: &Process, what: &str) -> Result<(), NtStatus> {
    let everybody = [everyone(), all_packages(), all_restricted_packages()].map(|s| (s, GENERIC_ALL));
    may_open(proc, &Descriptor::of(system(), &everybody).labelled(0), Rights::FILE, 0xC000_0000, what)
}

/// Where a socket's to go.
#[derive(Clone, Copy, PartialEq)]
pub enum Net {
    /// Not said yet: a socket, or a name to look up.
    Any,
    /// Out to an address.
    To([u8; 4]),
    /// Others are to come to it.
    Serve,
}

/// The container a program is in, if it's in one.
pub fn container_of(proc: &Process) -> Option<Sid> {
    effective(proc).container.as_ref().map(|c| c.sid.clone())
}

/// May an AppContainer use the network so? Others may, as far as this goes.
/// What's on this machine is a near one, but of its ports a container has
/// only those that are its own: nt/socket.rs, `connect`.
pub fn may_net(proc: &Process, net: Net) -> bool {
    let t = effective(proc);
    let Some(c) = &t.container else { return true };
    let can = |n: u32| c.capabilities.iter().any(|(s, how)| *s == sid(15, &[3, n]) && how & GROUP_ENABLED != 0);
    let near = |ip: [u8; 4]| matches!(ip, [127, ..] | [10, ..] | [192, 168, ..] | [169, 254, ..] | [0, ..] | [224..=255, ..]) || ip[0] == 172 && ip[1] & 0xF0 == 16;
    let ok = match net {
        Net::Any => can(INTERNET_CLIENT) || can(INTERNET_SERVER) || can(PRIVATE_NETWORK),
        Net::To(ip) if near(ip) => can(PRIVATE_NETWORK),
        Net::To(_) => can(INTERNET_CLIENT) || can(INTERNET_SERVER),
        Net::Serve => can(INTERNET_SERVER) || can(PRIVATE_NETWORK),
    };
    if !ok {
        refused(proc, "the network");
    }
    ok
}

/// What a container's names for objects are kept under, so that they're its
/// own; whoever knows the container can name them so.
pub fn names_of(proc: &Process) -> Option<alloc::string::String> {
    proc.token.lock().container.as_ref().map(|c| alloc::format!("AppContainerNamedObjects\\{}\\", sid_text(&c.sid)))
}

impl Descriptor {
    fn labelled(mut self, level: u32) -> Descriptor {
        self.label = Some((level, NO_WRITE_UP));
        self
    }
}

/// The rights on a process's or thread's handle that `need` names, any of
/// them. The caller's own pseudo-handles have all.
fn handle_has(proc: &Process, h: u64, need: u32) -> Result<(), NtStatus> {
    if h == CURRENT_PROCESS || h == CURRENT_THREAD || h == 0 {
        return Ok(());
    }
    match u32::try_from(h).ok().and_then(|h| proc.handles.lock().access(h)) {
        Some(a) if a & need == 0 => Err(status::ACCESS_DENIED),
        // (No such handle: the call says so.)
        _ => Ok(()),
    }
}

/// What a call needs of the process or thread handle it's given. Everybody's:
/// a handle passed to a sandbox with less has less.
pub fn handle_rights(proc: &Process, id: u32, a0: u64, a1: u64, a2: u64) -> Result<(), NtStatus> {
    let is_thread = |h: u64| matches!(object(proc, h), Some(KernelObjectRef::Thread(_)));
    match id {
        sys::NT_TERMINATE_PROCESS | sys::NT_TERMINATE_THREAD => handle_has(proc, a0, 1),
        sys::NT_READ_VIRTUAL_MEMORY => handle_has(proc, a0, 0x10),
        sys::NT_WRITE_VIRTUAL_MEMORY => handle_has(proc, a0, 0x20),
        sys::NT_ALLOCATE_VIRTUAL_MEMORY | sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX | sys::NT_FREE_VIRTUAL_MEMORY
        | sys::NT_PROTECT_VIRTUAL_MEMORY | sys::NT_UNMAP_VIEW_OF_SECTION | sys::NT_UNMAP_VIEW_OF_SECTION_EX | sys::NT_FLUSH_VIRTUAL_MEMORY => handle_has(proc, a0, 8),
        sys::NT_MAP_VIEW_OF_SECTION | sys::NT_MAP_VIEW_OF_SECTION_EX => handle_has(proc, a1, 8),
        sys::NT_QUERY_INFORMATION_PROCESS | sys::NT_QUERY_VIRTUAL_MEMORY => handle_has(proc, a0, 0x1400),
        sys::NT_QUERY_INFORMATION_THREAD => handle_has(proc, a0, 0x840),
        sys::VEIL_PROCESS_INFO => handle_has(proc, a1, if is_thread(a1) { 0x840 } else { 0x1410 }),
        sys::NT_RESUME_THREAD | sys::NT_SUSPEND_THREAD => handle_has(proc, a0, 2),
        sys::NT_GET_CONTEXT_THREAD => handle_has(proc, a0, 8),
        sys::NT_SET_CONTEXT_THREAD => handle_has(proc, a0, 0x10),
        sys::NT_SUSPEND_PROCESS | sys::NT_RESUME_PROCESS => handle_has(proc, a0, 0x800),
        sys::NT_SET_INFORMATION_PROCESS => handle_has(proc, a0, 0x200),
        sys::NT_SET_INFORMATION_THREAD if a1 as u32 == nt_abi::token::THREAD_IMPERSONATION => handle_has(proc, a0, 0x80),
        sys::NT_SET_INFORMATION_THREAD => handle_has(proc, a0, 0x420),
        // PROCESS_DUP_HANDLE, on both sides.
        sys::NT_DUPLICATE_OBJECT => handle_has(proc, a0, 0x40).and_then(|_| handle_has(proc, a2, 0x40)),
        // PROCESS_SET_QUOTA and PROCESS_TERMINATE.
        sys::NT_ASSIGN_PROCESS_TO_JOB_OBJECT => handle_has(proc, a1, 0x100).and_then(|_| handle_has(proc, a1, 1)),
        _ => Ok(()),
    }
}

/// The system calls of a confined process. Those that go by a handle, or by
/// its own memory and threads, are open; those that reach something by name or
/// share something with the rest of the session are checked, here or where the
/// name is read (said beside them). The rest are refused.
pub fn gate(proc: &Arc<Process>, id: u32, a0: u64, a1: u64, _a2: u64, _a3: u64) -> Result<(), NtStatus> {
    use nt_abi::{pipe as np, winsta};
    let screen = |station: u32, desktop: u32| {
        let ok = reduced(proc).is_none_or(|t| crate::nt::winsta::allows(proc, &t, station, desktop));
        if ok { Ok(()) } else { Err(status::ACCESS_DENIED) }
    };
    // Windows of more trusted programs aren't sent anything.
    let to_window = |hwnd: u64| {
        let Some(owner) = crate::nt::user::owner_of(hwnd).map(|w| w.0).filter(|&p| p != proc.pid) else { return Ok(()) };
        let theirs = crate::sched::process::PROCESSOR.lock().find(owner).map_or(MEDIUM, |p| p.token.lock().integrity());
        if proc.token.lock().integrity() < theirs { Err(status::ACCESS_DENIED) } else { Ok(()) }
    };
    match id {
        // Its own memory, threads, time, and what its handles allow.
        sys::NT_TERMINATE_PROCESS | sys::NT_WRITE_FILE | sys::NT_READ_FILE | sys::NT_CLOSE | sys::NT_DELAY_EXECUTION
        | sys::NT_ALLOCATE_VIRTUAL_MEMORY | sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX | sys::NT_FREE_VIRTUAL_MEMORY | sys::NT_PROTECT_VIRTUAL_MEMORY
        | sys::NT_QUERY_VIRTUAL_MEMORY | sys::NT_READ_VIRTUAL_MEMORY | sys::NT_WRITE_VIRTUAL_MEMORY | sys::NT_FLUSH_VIRTUAL_MEMORY
        | sys::NT_QUERY_INFORMATION_FILE | sys::NT_QUERY_DIRECTORY_FILE | sys::NT_FLUSH_BUFFERS_FILE | sys::NT_DEVICE_IO_CONTROL_FILE
        | sys::NT_QUERY_VOLUME_INFORMATION_FILE | sys::NT_LOCK_FILE | sys::NT_UNLOCK_FILE | sys::NT_NOTIFY_CHANGE_DIRECTORY_FILE | sys::NT_FS_CONTROL_FILE
        | sys::NT_WAIT_FOR_SINGLE_OBJECT | sys::NT_WAIT_FOR_MULTIPLE_OBJECTS | sys::NT_YIELD_EXECUTION
        | sys::NT_QUERY_INFORMATION_PROCESS | sys::NT_QUERY_INFORMATION_THREAD | sys::NT_RESUME_THREAD | sys::NT_TERMINATE_THREAD
        | sys::NT_SUSPEND_THREAD | sys::NT_GET_CONTEXT_THREAD | sys::NT_SET_CONTEXT_THREAD | sys::NT_SUSPEND_PROCESS | sys::NT_RESUME_PROCESS
        | sys::NT_SET_INFORMATION_THREAD | sys::NT_SET_INFORMATION_PROCESS | sys::NT_DUPLICATE_OBJECT | sys::NT_COMPARE_OBJECTS
        | sys::NT_MAP_VIEW_OF_SECTION | sys::NT_UNMAP_VIEW_OF_SECTION | sys::NT_MAP_VIEW_OF_SECTION_EX | sys::NT_UNMAP_VIEW_OF_SECTION_EX | sys::NT_QUERY_SECTION
        | sys::NT_QUERY_EVENT | sys::NT_QUERY_SEMAPHORE | sys::NT_QUERY_TIMER | sys::NT_SET_TIMER | sys::NT_CANCEL_TIMER
        | sys::NT_QUERY_SYMBOLIC_LINK_OBJECT | sys::NT_QUERY_DIRECTORY_OBJECT | sys::NT_SET_INFORMATION_OBJECT | sys::NT_QUERY_OBJECT
        | sys::NT_CREATE_IO_COMPLETION | sys::NT_SET_IO_COMPLETION | sys::NT_REMOVE_IO_COMPLETION_EX
        | sys::NT_CANCEL_IO_FILE | sys::NT_CANCEL_IO_FILE_EX | sys::NT_CANCEL_SYNCHRONOUS_IO_FILE | sys::VEIL_IO_DONE
        | sys::VEIL_CREATE_THREAD | sys::VEIL_CREATE_PIPE | sys::VEIL_MUTEX | sys::VEIL_WAIT_ADDRESS | sys::VEIL_WAKE_ADDRESS
        | sys::VEIL_GET_PROC_ADDRESS | sys::VEIL_DEBUG_PRINT | sys::VEIL_PROCESS_INFO | sys::VEIL_SYSINFO
        | sys::NT_IS_PROCESS_IN_JOB | sys::NT_ASSIGN_PROCESS_TO_JOB_OBJECT | sys::NT_SET_INFORMATION_JOB_OBJECT
        | sys::NT_QUERY_INFORMATION_JOB_OBJECT | sys::NT_TERMINATE_JOB_OBJECT => Ok(()),
        // A handle to wait on isn't one to set.
        sys::NT_SET_EVENT | sys::NT_RESET_EVENT | sys::NT_RELEASE_SEMAPHORE => handle_has(proc, a0, 2),
        // Tokens: checked here, below.
        sys::NT_OPEN_PROCESS_TOKEN | sys::NT_OPEN_PROCESS_TOKEN_EX | sys::NT_OPEN_THREAD_TOKEN | sys::NT_OPEN_THREAD_TOKEN_EX
        | sys::NT_DUPLICATE_TOKEN | sys::NT_FILTER_TOKEN | sys::NT_QUERY_INFORMATION_TOKEN | sys::NT_SET_INFORMATION_TOKEN | sys::NT_ACCESS_CHECK
        | sys::NT_CREATE_LOW_BOX_TOKEN => Ok(()),
        // Files by name: security::mode::require_access and nt/file.rs ask
        // `may_file`; the loader, `may_load`.
        sys::NT_CREATE_FILE | sys::NT_OPEN_FILE | sys::NT_SET_INFORMATION_FILE | sys::NT_QUERY_ATTRIBUTES_FILE
        | sys::NT_QUERY_FULL_ATTRIBUTES_FILE | sys::NT_DELETE_FILE | sys::VEIL_AT_RESTART
        | sys::VEIL_LOAD_DLL | sys::VEIL_CREATE_PROCESS => Ok(()),
        // A file's or token's list by its handle: checked below.
        sys::NT_QUERY_SECURITY_OBJECT | sys::NT_SET_SECURITY_OBJECT => Ok(()),
        // Processes and threads by number: nt/process.rs asks `open_process`.
        sys::NT_OPEN_PROCESS | sys::NT_OPEN_THREAD => Ok(()),
        // Named objects: nt/ipc.rs asks `may_open`.
        sys::NT_CREATE_EVENT | sys::NT_CREATE_MUTANT | sys::NT_CREATE_SEMAPHORE | sys::NT_CREATE_TIMER | sys::NT_CREATE_SECTION
        | sys::NT_CREATE_DIRECTORY_OBJECT | sys::NT_CREATE_SYMBOLIC_LINK_OBJECT | sys::NT_OPEN_EVENT | sys::NT_OPEN_MUTANT
        | sys::NT_OPEN_SEMAPHORE | sys::NT_OPEN_SECTION | sys::NT_OPEN_DIRECTORY_OBJECT | sys::NT_OPEN_SYMBOLIC_LINK_OBJECT
        | sys::VEIL_NAME_OBJECT | sys::VEIL_OPEN_NAMED => Ok(()),
        // Jobs are only known by name in one place, with no descriptor.
        sys::NT_CREATE_JOB_OBJECT if crate::nt::ipc::attr_name(proc, _a2).is_ok_and(|(n, _)| n.is_none_or(|n| n.is_empty())) => Ok(()),
        // The registry asks `may_key`.
        sys::VEIL_REG => Ok(()),
        sys::VEIL_SOCKET if a0 != 0 => Ok(()),
        sys::VEIL_SOCKET => may_device(proc, "a socket").and_then(|_| if may_net(proc, Net::Any) { Ok(()) } else { Err(status::ACCESS_DENIED) }),
        sys::VEIL_PIPE => match a0 {
            // Opening one: nt/pipe.rs asks `may_open`.
            np::OPEN | np::OPEN_CLIENT_OF | np::NUL | np::PROCESS_ID | np::WAIT => Ok(()),
            np::CREATE => may_device(proc, "making a pipe"),
            _ => may_session(proc, "the console"),
        },
        sys::VEIL_CONSOLE => may_session(proc, "the console"),
        sys::VEIL_SOUND => may_play(proc),
        sys::VEIL_WINSTA => match a0 {
            // Which it's on, and what it has a handle to.
            winsta::PROCESS_STATION | winsta::THREAD_DESKTOP | winsta::INFO | winsta::GET_SECURITY | winsta::SET_PROCESS_STATION
            | winsta::SET_THREAD_DESKTOP | winsta::CLOSE_STATION | winsta::CLOSE_DESKTOP
            // (nt/winsta.rs asks.)
            | winsta::OPEN_STATION | winsta::OPEN_DESKTOP | winsta::SET_SECURITY => Ok(()),
            _ => screen(8, 0),
        },
        // Its own messages and timers.
        sys::VEIL_USER_GET_MESSAGE | sys::VEIL_USER_TIMER | sys::VEIL_USER_WAIT | sys::VEIL_USER_REPLY => Ok(()),
        sys::VEIL_USER_CREATE_WINDOW => screen(0, 2),
        sys::VEIL_USER_SHOW_WINDOW | sys::VEIL_USER_SET_POS => {
            screen(0, 0x81)?;
            to_window(a0)
        }
        // (The others that change a window look whose it is.)
        sys::VEIL_USER_DESTROY_WINDOW | sys::VEIL_USER_SET_TEXT
        | sys::VEIL_USER_GET_POS | sys::VEIL_USER_PRESENT | sys::VEIL_USER_QUERY | sys::VEIL_USER_SECURE | sys::VEIL_USER_LOOK
        | sys::VEIL_USER_INFO | sys::VEIL_USER_SURFACE | sys::VEIL_USER_OPEN_SURFACE | sys::VEIL_USER_LAYER | sys::VEIL_USER_SHAPE
        | sys::VEIL_USER_AT | sys::VEIL_USER_CURSOR => screen(0, 0x81),
        sys::VEIL_USER_POST => {
            screen(0, 0x81)?;
            // To a thread, by its number: one of its own.
            let thread = if a0 == 0 { stack(4).unwrap_or(0) } else { 0 };
            if thread != 0 && !proc.threads.lock().iter().any(|t| t.tid as u64 == thread) {
                return Err(status::ACCESS_DENIED);
            }
            to_window(a0)
        }
        sys::VEIL_USER_SENT => {
            screen(0, 0x81)?;
            if a0 == nt_abi::sent::ASK { to_window(a1) } else { Ok(()) }
        }
        sys::VEIL_GPU3D => screen(0, 0x81),
        // The user's clipboard.
        sys::VEIL_CLIP_SET | sys::VEIL_CLIP_GET | sys::VEIL_CLIP_PUBLISH | sys::VEIL_CLIP_FORMATS | sys::VEIL_CLIP_READ => screen(4, 0),
        // Not: display drivers (VEIL_D3DKMT), saved passwords (VEIL_CRED),
        // what the user types elsewhere (VEIL_USER_RAW, VEIL_USER_MOUSE),
        // dragged files (VEIL_DRAG, VEIL_USER_DRAG, VEIL_USER_DROP), jobs by
        // name, files chosen outside what it may see (VEIL_FILE_PICKER), the
        // Terminal's commands (VEIL_TERMINAL).
        _ => {
            refused(proc, &alloc::format!("system call {}", id - sys::BASE));
            Err(status::ACCESS_DENIED)
        }
    }
}

// -----| the caller's memory |-----

const MANY: u32 = 1024;

fn bytes(p: u64, n: usize) -> Result<Vec<u8>, NtStatus> {
    if !ptr_ok(p, n) {
        return Err(status::ACCESS_VIOLATION);
    }
    Ok(unsafe { core::slice::from_raw_parts(p as *const u8, n) }.to_vec())
}

fn read_u32(p: u64) -> Result<u32, NtStatus> {
    Ok(u32::from_le_bytes(bytes(p, 4)?.try_into().unwrap()))
}

fn read_u64(p: u64) -> Result<u64, NtStatus> {
    Ok(u64::from_le_bytes(bytes(p, 8)?.try_into().unwrap()))
}

fn read_sid(p: u64) -> Result<Sid, NtStatus> {
    let n = 8 + 4 * bytes(p, 8)?[1] as usize;
    // Read again whole: `sid_in` goes by these bytes alone.
    sid_in(&bytes(p, n)?).ok_or(INVALID_SID)
}
const INVALID_SID: NtStatus = 0xC000_0078u32 as NtStatus;

fn read_acl(p: u64) -> Result<Vec<u8>, NtStatus> {
    let head = bytes(p, 8)?;
    bytes(p, (u16::from_le_bytes([head[2], head[3]]) as usize).max(8))
}

/// A TOKEN_GROUPS (a count, then a SID* and attributes for each); 0: none.
fn read_groups(p: u64) -> Result<Vec<(Sid, u32)>, NtStatus> {
    let n = if p == 0 { 0 } else { read_u32(p)? };
    if n > MANY {
        return Err(status::INVALID_PARAMETER);
    }
    (0..n as u64).map(|i| Ok((read_sid(read_u64(p + 8 + 16 * i)?)?, read_u32(p + 16 + 16 * i)?))).collect()
}

fn write<T: Copy>(p: u64, v: T) -> Result<(), NtStatus> {
    if !out_ok(p, core::mem::size_of::<T>()) {
        return Err(status::ACCESS_VIOLATION);
    }
    unsafe { core::ptr::write_unaligned(p as *mut T, v) };
    Ok(())
}

// -----| the system calls |-----

const TOKEN_ASSIGN_PRIMARY: u32 = 1;
const TOKEN_DUPLICATE: u32 = 2;
const TOKEN_IMPERSONATE: u32 = 4;
const TOKEN_QUERY: u32 = 8;
const TOKEN_ADJUST_DEFAULT: u32 = 0x80;

/// The token `h` stands for, if it allows `need`: a handle, or the process's
/// (-4), the thread's (-5) or whichever counts (-6), which are for looking.
fn token_at(proc: &Process, h: u64, need: u32) -> Result<Arc<Token>, NtStatus> {
    match h as i64 {
        -6..=-4 if need != TOKEN_QUERY => return Err(status::ACCESS_DENIED),
        -4 => return Ok(proc.token.lock().clone()),
        -5 => return crate::nt::process::current_thread(proc).and_then(|t| t.token.lock().clone()).ok_or(NO_TOKEN),
        -6 => return Ok(effective(proc)),
        _ => {}
    }
    match object(proc, h) {
        Some(KernelObjectRef::Token(t)) => handle_has(proc, h, need).map(|_| t),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

fn give(proc: &Process, t: Arc<Token>, access: u32, attributes: u32, out: u64) -> Result<(), NtStatus> {
    if !out_ok(out, 8) {
        return Err(status::ACCESS_VIOLATION);
    }
    let access = if access & MAXIMUM_ALLOWED != 0 { Rights::TOKEN.all } else { Rights::TOKEN.map(access) };
    let kept = if attributes & 2 != 0 { 0 } else { HANDLE_NO_INHERIT }; // OBJ_INHERIT
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Token(t), access, kept);
    write(out, h as u64)
}

/// The token for a new process: `h`, a primary one with TOKEN_ASSIGN_PRIMARY.
/// A confined caller may only pass on what was made from its own.
/// `less`: an AppContainer's, and not one of ALL APPLICATION PACKAGES.
pub fn for_child(proc: &Process, h: u64, less: bool) -> Result<Arc<Token>, NtStatus> {
    let t = token_at(proc, h, TOKEN_ASSIGN_PRIMARY)?;
    if t.level.is_some() {
        return Err(BAD_TOKEN_TYPE);
    }
    if confined(proc) && !t.from.contains(&proc.token.lock().id) {
        return Err(PRIVILEGE_NOT_HELD);
    }
    let mut t = t.copy(None);
    match &mut t.container {
        Some(c) => c.less |= less,
        None if less => return Err(status::INVALID_PARAMETER),
        None => {}
    }
    Ok(Arc::new(t))
}

/// NtSetInformationThread(thread, ThreadImpersonationToken, token*): the thread
/// acts by that token from now on, or by its process's again (0).
pub fn impersonate(proc: &Process, thread: &crate::nt::process::ThreadObj, info: u64) -> NtStatus {
    let r = read_u64(info).and_then(|h| {
        if h == 0 {
            *thread.token.lock() = None;
            return Ok(());
        }
        let t = token_at(proc, h, TOKEN_IMPERSONATE)?;
        match t.level {
            None => return Err(BAD_TOKEN_TYPE),
            // SecurityImpersonation: below that it only says who somebody is.
            Some(l) if l < 2 => return Err(BAD_IMPERSONATION_LEVEL),
            Some(_) => {}
        }
        // Never up from what its process is: Windows' rule. (There it would be
        // given the token to look at only; here it's told.)
        let process = if thread.pid == proc.pid { proc.token.lock().clone() } else {
            crate::sched::process::PROCESSOR.lock().find(thread.pid).ok_or(status::INVALID_HANDLE)?.token.lock().clone()
        };
        // A container's threads act for the same container.
        let same = |c: &Container| t.container.as_ref().is_some_and(|o| o.sid == c.sid);
        if process.container.as_ref().is_some_and(|c| !same(c)) {
            return Err(status::ACCESS_DENIED);
        }
        if t.integrity() > process.integrity() || t.restricting.is_some() != process.restricting.is_some() {
            return Err(status::ACCESS_DENIED);
        }
        // Windows leaves it at that. But a sandbox may have come by a token
        // that its own only denies more than: it gets nothing by that.
        if confined(proc) && !t.no_more_than(&proc.token.lock()) {
            refused(proc, "acting by a stronger token");
            return Err(status::ACCESS_DENIED);
        }
        *thread.token.lock() = Some(t);
        Ok(())
    });
    r.err().unwrap_or(status::SUCCESS)
}

pub fn call(proc: &Arc<Process>, id: u32, a0: u64, a1: u64, a2: u64, a3: u64) -> NtStatus {
    let r = match id {
        sys::NT_OPEN_PROCESS_TOKEN => open_process_token(proc, a0, a1 as u32, 0, a2),
        sys::NT_OPEN_PROCESS_TOKEN_EX => open_process_token(proc, a0, a1 as u32, a2 as u32, a3),
        sys::NT_OPEN_THREAD_TOKEN => open_thread_token(proc, a0, a1 as u32, a2 as u8 != 0, 0, a3),
        sys::NT_OPEN_THREAD_TOKEN_EX => open_thread_token(proc, a0, a1 as u32, a2 as u8 != 0, a3 as u32, stack(4).unwrap_or(0)),
        sys::NT_DUPLICATE_TOKEN => duplicate(proc, a0, a1 as u32, a2),
        sys::NT_FILTER_TOKEN => filter(proc, a0, a1 as u32, a2, a3),
        sys::NT_QUERY_INFORMATION_TOKEN => query(proc, a0, a1 as u32, a2, a3 as u32 as usize),
        sys::NT_SET_INFORMATION_TOKEN => set(proc, a0, a1 as u32, a2, a3 as u32 as usize),
        sys::NT_CREATE_LOW_BOX_TOKEN => low_box(proc, a0, a1, a2 as u32, a3),
        sys::NT_QUERY_SECURITY_OBJECT => query_security(proc, a0, a1 as u32, a2, a3 as u32 as usize),
        sys::NT_SET_SECURITY_OBJECT => set_security(proc, a0, a1 as u32, a2),
        sys::NT_ACCESS_CHECK => access_check(proc, a0, a1, a2 as u32, a3),
        _ => Err(status::NOT_IMPLEMENTED),
    };
    r.err().unwrap_or(status::SUCCESS)
}

fn open_process_token(proc: &Arc<Process>, h: u64, access: u32, attributes: u32, out: u64) -> Result<(), NtStatus> {
    let Some(KernelObjectRef::Process(p)) = crate::nt::process::object_or_self(proc, h) else { return Err(status::INVALID_HANDLE) };
    handle_has(proc, h, 0x1400)?; // PROCESS_QUERY_INFORMATION, or _LIMITED_
    let t = p.token.lock().clone();
    let access = may_token(proc, &effective(proc), &t, access)?;
    give(proc, t, access, attributes, out)
}

/// What `who` gets of token `t` when asking for `access`. (A process's own is
/// no exception: its list may leave it out, as Chromium's sandbox has it.)
fn may_token(proc: &Process, who: &Token, t: &Token, access: u32) -> Result<u32, NtStatus> {
    who.check(&t.descriptor(), Rights::TOKEN, access).inspect_err(|_| refused(proc, "opening a token"))
}

/// `as_self`: asking as the process, whoever its thread acts for.
fn open_thread_token(proc: &Arc<Process>, h: u64, access: u32, as_self: bool, attributes: u32, out: u64) -> Result<(), NtStatus> {
    write(out, 0u64)?;
    let Some(KernelObjectRef::Thread(t)) = crate::nt::process::object_or_self(proc, h) else { return Err(status::INVALID_HANDLE) };
    handle_has(proc, h, 0x840)?;
    let token = t.token.lock().clone().ok_or(NO_TOKEN)?;
    let who = if as_self { proc.token.lock().clone() } else { effective(proc) };
    let access = may_token(proc, &who, &token, access)?;
    give(proc, token, access, attributes, out)
}

/// NtDuplicateToken(token, access, attributes*, effective_only, type, out*).
fn duplicate(proc: &Process, h: u64, access: u32, attributes: u64) -> Result<(), NtStatus> {
    let (kind, out) = (stack(4).unwrap_or(0) as u32, stack(5).unwrap_or(0));
    let t = token_at(proc, h, TOKEN_DUPLICATE)?;
    // OBJECT_ATTRIBUTES: its flags, and SECURITY_QUALITY_OF_SERVICE's level.
    let (mut flags, mut level, mut given) = (0, 0, 0);
    if attributes != 0 {
        flags = read_u32(attributes + 24)?;
        given = read_u64(attributes + 32)?;
        let service = read_u64(attributes + 40)?;
        if service != 0 {
            level = read_u32(service + 4)?;
        }
    }
    let level = match kind {
        1 if t.level.is_some_and(|l| l < 2) => return Err(BAD_IMPERSONATION_LEVEL),
        1 => None,
        2 if level > 3 || t.level.is_some_and(|l| level > l) => return Err(BAD_IMPERSONATION_LEVEL),
        2 => Some(level),
        _ => return Err(status::INVALID_PARAMETER),
    };
    // (DUPLICATE_SAME_ACCESS is spelt 0 here.)
    let had = proc.handles.lock().access(h as u32).unwrap_or(0);
    let new = t.copy(level);
    *new.security.lock() = descriptor_for_new(proc, given)?;
    give(proc, Arc::new(new), if access == 0 { had } else { access }, flags, out)
}

/// NtFilterToken(token, flags, SIDs to disable*, privileges to delete*,
/// restricting SIDs*, out*): CreateRestrictedToken.
fn filter(proc: &Process, h: u64, flags: u32, disable: u64, delete: u64) -> Result<(), NtStatus> {
    const DISABLE_MAX_PRIVILEGE: u32 = 1;
    const SANDBOX_INERT: u32 = 2;
    const WRITE_RESTRICTED: u32 = 8;
    let (restrict, out) = (stack(4).unwrap_or(0), stack(5).unwrap_or(0));
    // (LUA_TOKEN, 4, is about administrators' tokens. There are none.)
    if flags & !(DISABLE_MAX_PRIVILEGE | SANDBOX_INERT | WRITE_RESTRICTED) != 0 {
        return Err(status::INVALID_PARAMETER);
    }
    let old = token_at(proc, h, TOKEN_DUPLICATE)?;
    let mut t = old.copy(old.level);
    for (sid, _) in read_groups(disable)? {
        if sid[..] == USER_SID {
            t.user_deny_only = true;
        }
        for g in t.groups.iter_mut().filter(|g| g.0 == sid) {
            g.1 = g.1 & !GROUP_ON | GROUP_DENY_ONLY;
        }
    }
    if flags & DISABLE_MAX_PRIVILEGE != 0 {
        t.privileges.retain(|p| p.0 == CHANGE_NOTIFY.0);
    }
    if delete != 0 {
        let n = read_u32(delete)?;
        if n > MANY {
            return Err(status::INVALID_PARAMETER);
        }
        for i in 0..n as u64 {
            let luid = read_u64(delete + 4 + 12 * i)?;
            t.privileges.retain(|p| p.0 != luid);
        }
    }
    let more: Vec<Sid> = read_groups(restrict)?.into_iter().map(|g| g.0).collect();
    if !more.is_empty() {
        // Restricted before: only what both lists have.
        t.restricting = Some(match &old.restricting {
            Some(had) => had.iter().filter(|s| more.contains(s)).cloned().collect(),
            None => more,
        });
        t.write_restricted = flags & WRITE_RESTRICTED != 0 && (old.restricting.is_none() || old.write_restricted);
    }
    // Everything a token's maker may do with it, but no more than it could with
    // the one it was made from.
    let access = proc.handles.lock().access(h as u32).unwrap_or(0);
    *t.security.lock() = descriptor_for_new(proc, 0)?;
    give(proc, Arc::new(t), access, 0, out)
}

/// NtCreateLowBoxToken(out*, token, access, attributes*, package, count,
/// capabilities*, handle_count, handles*): `token`, for a container. (The
/// handles are ones for the token to keep open: there's no need here, so none
/// can be given.)
fn low_box(proc: &Process, out: u64, h: u64, access: u32, attributes: u64) -> Result<(), NtStatus> {
    let more = |i| stack(i).ok_or(status::ACCESS_VIOLATION);
    let (package, count, list, handles) = (more(4)?, more(5)? as u32, more(6)?, more(7)? as u32);
    if handles != 0 || count > MANY {
        return Err(status::INVALID_PARAMETER);
    }
    let package = read_sid(package)?;
    if !is_package(&package) {
        return Err(INVALID_SID);
    }
    let old = token_at(proc, h, TOKEN_DUPLICATE)?;
    if old.container.is_some() {
        return Err(status::ACCESS_DENIED); // One in one: no.
    }
    let capabilities: Vec<(Sid, u32)> = (0..count as u64).map(|i| {
        let s = read_sid(read_u64(list + 16 * i)?)?;
        // Only capabilities: S-1-15-3-...
        if s[7] != 15 || s.get(8..12) != Some(&[3, 0, 0, 0]) { Err(status::INVALID_PARAMETER) } else { Ok((s, GROUP_ENABLED)) }
    }).collect::<Result<_, _>>()?;
    static NUMBER: AtomicU32 = AtomicU32::new(1);
    let mut t = old.copy(old.level);
    // What it makes, it can open again.
    let mut dacl = match &*old.default_dacl.lock() {
        Some(acl) => entries(acl)?.into_iter().filter(|e| e.0 == 0).map(|(_, _, mask, sid)| (sid, mask)).collect(),
        None => alloc::vec![(user(), GENERIC_ALL), (system(), GENERIC_ALL)],
    };
    dacl.push((package.clone(), GENERIC_ALL));
    // The token too: a process in a container may open its own.
    let (inherit, given) = if attributes != 0 { (read_u32(attributes + 24)?, read_u64(attributes + 32)?) } else { (0, 0) };
    let mut security = descriptor_for_new(proc, given)?;
    if let Some(list) = security.dacl.as_mut().filter(|_| given == 0) {
        list.push(Ace { deny: false, mask: Rights::TOKEN.all, sid: package.clone() });
    }
    t.security = Mutex::new(security);
    t.default_dacl = Mutex::new(Some(acl(&dacl)));
    t.integrity = AtomicU32::new(old.integrity().min(LOW));
    t.container = Some(Container { sid: package, capabilities, less: false, number: NUMBER.fetch_add(1, Ordering::Relaxed) });
    give(proc, Arc::new(t), access, inherit, out)
}

const OWNER: u32 = 1;
const GROUP: u32 = 2;
const DACL: u32 = 4;
const LABEL: u32 = 0x10;
const SE_SACL_PRESENT: u16 = 0x10;
const SE_DACL_PRESENT: u16 = 4;
const SE_DACL_AUTO_INHERITED: u16 = 0x400;
const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_SELF_RELATIVE: u16 = 0x8000;

/// What has a list that can be told and changed.
enum Listed {
    /// By its path, and whether it's a folder.
    File(alloc::string::String, bool),
    Token(Arc<Token>),
}

/// The file, folder or token `h` is, by a handle that allows `need`.
fn listed(proc: &Process, h: u64, need: u32) -> Result<Listed, NtStatus> {
    match object(proc, h) {
        Some(KernelObjectRef::File(f)) => handle_has(proc, h, need).map(|_| Listed::File(f.current_path(), f.shared().is_none())),
        Some(KernelObjectRef::Token(t)) => handle_has(proc, h, need).map(|_| Listed::Token(t)),
        // Other objects' lists are given as they're made, and aren't told or
        // changed later (but a window station's and desktop's: nt/winsta.rs).
        Some(_) => Err(status::NOT_SUPPORTED),
        None => Err(status::INVALID_HANDLE),
    }
}

/// NtQuerySecurityObject(file or token, information, descriptor*, length, needed*).
fn query_security(proc: &Process, h: u64, info: u32, out: u64, length: usize) -> Result<(), NtStatus> {
    let needed = stack(4).unwrap_or(0);
    let mut control = SE_SELF_RELATIVE;
    let (owner, list, cut_off, label) = match listed(proc, h, READ_CONTROL)? {
        Listed::File(path, folder) => {
            if info & DACL != 0 {
                control |= SE_DACL_AUTO_INHERITED;
            }
            file_list(&path, folder)
        }
        Listed::Token(t) => {
            let d = t.descriptor();
            let list = d.dacl.map(|l| l.into_iter().map(|a| file_acl::Entry { deny: a.deny, flags: 0, mask: Rights::TOKEN.map(a.mask), sid: a.sid }).collect());
            (d.owner.unwrap_or_else(user), list, false, d.label.map(|(level, policy)| file_acl::Label { flags: 0, policy, level }))
        }
    };
    let mut b = alloc::vec![0u8; 20];
    b[0] = 1;
    let part = |b: &mut Vec<u8>, at: usize, bytes: &[u8]| {
        let to = b.len() as u32;
        b[at..at + 4].copy_from_slice(&to.to_le_bytes());
        b.extend_from_slice(bytes);
    };
    if info & OWNER != 0 {
        part(&mut b, 4, &owner);
    }
    if info & GROUP != 0 {
        part(&mut b, 8, &primary_group());
    }
    if info & DACL != 0 {
        control |= SE_DACL_PRESENT | if cut_off { SE_DACL_PROTECTED } else { 0 };
        if let Some(list) = list {
            let mut acl = alloc::vec![2u8, 0, 0, 0];
            acl.extend_from_slice(&(list.len() as u32).to_le_bytes());
            for e in &list {
                acl.extend_from_slice(&[e.deny as u8, e.flags]);
                acl.extend_from_slice(&(8 + e.sid.len() as u16).to_le_bytes());
                acl.extend_from_slice(&e.mask.to_le_bytes());
                acl.extend_from_slice(&e.sid);
            }
            let n = u16::try_from(acl.len()).map_err(|_| INVALID_ACL)?;
            acl[2..4].copy_from_slice(&n.to_le_bytes());
            part(&mut b, 16, &acl);
        }
    }
    if let Some(l) = label.filter(|_| info & LABEL != 0) {
        control |= SE_SACL_PRESENT;
        let mut acl = alloc::vec![2u8, 0, 28, 0, 1, 0, 0, 0, 0x11, l.flags, 20, 0];
        acl.extend_from_slice(&l.policy.to_le_bytes());
        acl.extend_from_slice(&sid(16, &[l.level]));
        part(&mut b, 12, &acl);
    }
    b[2..4].copy_from_slice(&control.to_le_bytes());
    if needed != 0 {
        write(needed, b.len() as u32)?;
    }
    if length < b.len() {
        return Err(status::BUFFER_TOO_SMALL);
    }
    if !out_ok(out, b.len()) {
        return Err(status::ACCESS_VIOLATION);
    }
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, b.len()) };
    Ok(())
}

/// NtSetSecurityObject(file, information, descriptor*): its access list, and
/// its label, no higher than the caller's own. Not its owner, which goes by
/// whose the folder is.
fn set_security(proc: &Process, h: u64, info: u32, descriptor: u64) -> Result<(), NtStatus> {
    const PROTECTED: u32 = 0x8000_0000;
    const UNPROTECTED: u32 = 0x2000_0000;
    if info & !(DACL | LABEL | PROTECTED | UNPROTECTED) != 0 || info & (DACL | LABEL) == 0 {
        return Err(status::NOT_SUPPORTED);
    }
    let need = if info & DACL != 0 { WRITE_DAC } else { 0 } | if info & LABEL != 0 { WRITE_OWNER } else { 0 };
    // (Each of them: `file_at` is content with one.)
    [WRITE_DAC, WRITE_OWNER].into_iter().filter(|r| need & r != 0).try_for_each(|r| listed(proc, h, r).map(|_| ()))?;
    let object = listed(proc, h, need)?;
    let token = effective(proc);
    let rights = match &object {
        Listed::File(path, folder) => {
            // The account may change the file, and the token its list.
            let who = crate::security::access::process_actor(proc);
            if !crate::security::access::may_access(who, path, Op::Write) {
                return Err(status::ACCESS_DENIED);
            }
            token.check(&file_descriptor(path, *folder), Rights::FILE, need).inspect_err(|_| refused(proc, &alloc::format!("changing who may use {}", path)))?;
            Rights::FILE
        }
        Listed::Token(_) => Rights::TOKEN,
    };
    let head = bytes(descriptor, 20)?;
    let control = u16::from_le_bytes([head[2], head[3]]);
    // Where a part is, and None if there's none or it's null: in a
    // self-relative descriptor by an offset, otherwise an address.
    let part = |bit: u16, relative: u64, absolute: u64| -> Result<Option<u64>, NtStatus> {
        let at = match control & SE_SELF_RELATIVE != 0 {
            true => match read_u32(descriptor + relative)? { 0 => 0, n => descriptor.wrapping_add(n as u64) },
            false => read_u64(descriptor + absolute)?,
        };
        Ok(Some(at).filter(|&a| a != 0 && control & bit != 0))
    };
    let mut dacl = None;
    if info & DACL != 0 {
        dacl = Some(match part(SE_DACL_PRESENT, 16, 32)? {
            None => None,
            Some(at) => {
                let acl = read_acl(at)?;
                let list = entries(&acl)?;
                // One of a kind that isn't understood wouldn't be kept.
                if list.len() != u16::from_le_bytes([acl[4], acl[5]]) as usize || list.iter().any(|e| e.0 > 1) {
                    return Err(INVALID_ACL);
                }
                Some(list.into_iter().map(|(kind, flags, mask, sid)| file_acl::Entry { deny: kind == 1, flags: flags & 0x1F, mask: rights.map(mask), sid }).collect::<Vec<_>>())
            }
        });
    }
    let mut label = None;
    if info & LABEL != 0 {
        label = Some(match part(SE_SACL_PRESENT, 12, 24)? {
            None => None,
            Some(at) => match entries(&read_acl(at)?)?.into_iter().find(|e| e.0 == 0x11) {
                None => None,
                Some((_, flags, policy, sid)) => {
                    let level = level_in(&sid).ok_or(INVALID_SID)?;
                    if level > token.integrity() {
                        return Err(PRIVILEGE_NOT_HELD);
                    }
                    Some(file_acl::Label { flags: flags & 0xF, policy: policy & 7, level })
                }
            },
        });
    }
    let path = match object {
        Listed::File(path, _) => path,
        Listed::Token(t) => {
            // (Nothing's in a token to pass entries on to: their flags say
            // nothing, but that one isn't for the token itself.)
            const INHERIT_ONLY: u8 = 8;
            let mut d = t.security.lock();
            if let Some(list) = dacl {
                d.dacl = list.map(|l| l.into_iter().filter(|e| e.flags & INHERIT_ONLY == 0).map(|e| Ace { deny: e.deny, mask: e.mask, sid: e.sid }).collect());
            }
            if let Some(label) = label {
                d.label = label.map(|l| (l.level, l.policy));
            }
            return Ok(());
        }
    };
    file_acl::change(&path, |own| {
        if let Some(list) = dacl {
            own.open = list.is_none();
            own.entries = list.unwrap_or_default();
            own.cut_off = info & PROTECTED != 0 || info & UNPROTECTED == 0 && (own.cut_off || control & SE_DACL_PROTECTED != 0);
        }
        if let Some(label) = label {
            own.label = label;
        }
    });
    Ok(())
}

/// What NtQueryInformationToken answers with: a fixed part, then what its
/// pointers lead to.
struct Answer {
    data: Vec<u8>,
    /// Where a pointer goes, and what it leads to.
    pointers: Vec<(usize, usize)>,
}

impl Answer {
    fn new(fixed: usize) -> Answer {
        Answer { data: alloc::vec![0; fixed], pointers: Vec::new() }
    }

    fn numbers(v: &[u32]) -> Answer {
        Answer { data: v.iter().flat_map(|v| v.to_le_bytes()).collect(), pointers: Vec::new() }
    }

    fn put(mut self, at: usize, v: u32) -> Answer {
        self.data[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self
    }

    fn lead(mut self, at: usize, to: &[u8]) -> Answer {
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self.pointers.push((at, self.data.len()));
        self.data.extend_from_slice(to);
        self
    }

    /// A TOKEN_GROUPS.
    fn groups(list: &[(Sid, u32)]) -> Answer {
        let a = Answer::new(8 + 16 * list.len()).put(0, list.len() as u32);
        list.iter().enumerate().fold(a, |a, (i, (sid, how))| a.put(16 + 16 * i, *how).lead(8 + 16 * i, sid))
    }
}

/// NtQueryInformationToken(token, class, out*, length, needed*).
fn query(proc: &Process, h: u64, class: u32, out: u64, length: usize) -> Result<(), NtStatus> {
    let needed = stack(4).unwrap_or(0);
    let t = token_at(proc, h, TOKEN_QUERY)?;
    let a = match class {
        // TokenUser.
        1 => Answer::new(16).put(8, if t.user_deny_only { GROUP_DENY_ONLY } else { 0 }).lead(0, &USER_SID),
        // TokenGroups, TokenRestrictedSids, TokenLogonSid.
        2 => Answer::groups(&t.groups),
        11 => Answer::groups(&t.restricting.iter().flatten().map(|s| (s.clone(), GROUP_ON)).collect::<Vec<_>>()),
        28 => Answer::groups(&t.groups.iter().filter(|g| g.1 & GROUP_LOGON == GROUP_LOGON).cloned().collect::<Vec<_>>()),
        // TokenPrivileges.
        3 => {
            let mut v = alloc::vec![t.privileges.len() as u32];
            t.privileges.iter().for_each(|p| v.extend_from_slice(&[p.0 as u32, (p.0 >> 32) as u32, p.1]));
            Answer::numbers(&v)
        }
        // TokenOwner, TokenPrimaryGroup.
        4 => Answer::new(8).lead(0, &USER_SID),
        5 => Answer::new(8).lead(0, &primary_group()),
        // TokenDefaultDacl.
        6 => match &*t.default_dacl.lock() {
            Some(acl) => Answer::new(8).lead(0, acl),
            None => Answer::new(8),
        },
        // TokenSource.
        7 => {
            let mut a = Answer::new(16);
            a.data[..8].copy_from_slice(b"User32  ");
            a
        }
        // TokenType, TokenImpersonationLevel.
        8 => Answer::numbers(&[if t.level.is_some() { 2 } else { 1 }]),
        9 => Answer::numbers(&[t.level.ok_or(status::INVALID_INFO_CLASS)?]),
        // TokenStatistics: its id, the sign-in's, when it expires, type,
        // level, memory, counts, and an id that changes with it.
        10 => {
            let kind = if t.level.is_some() { 2 } else { 1 };
            let id = [t.id as u32, (t.id >> 32) as u32];
            Answer::numbers(&[id[0], id[1], 0x3E7, 0, u32::MAX, 0x7FFF_FFFF, kind, t.level.unwrap_or(0), 0, 0, t.groups.len() as u32, t.privileges.len() as u32, id[0], id[1]])
        }
        // TokenSessionId.
        12 => Answer::numbers(&[1]),
        // TokenElevationType: default, or full; TokenElevation.
        18 => Answer::numbers(&[if t.raised() { 2 } else { 1 }]),
        20 => Answer::numbers(&[t.raised() as u32]),
        // TokenIsAppContainer, TokenCapabilities, TokenAppContainerSid (none:
        // null), TokenAppContainerNumber, TokenIsLessPrivilegedAppContainer.
        29 => Answer::numbers(&[t.container.is_some() as u32]),
        30 => Answer::groups(t.container.as_ref().map_or(&[], |c| &c.capabilities[..])),
        31 => match &t.container {
            Some(c) => Answer::new(8).lead(0, &c.sid),
            None => Answer::new(8),
        },
        32 => Answer::numbers(&[t.container.as_ref().map_or(0, |c| c.number)]),
        46 => Answer::numbers(&[t.container.as_ref().is_some_and(|c| c.less) as u32]),
        // TokenSandBoxInert, TokenVirtualizationAllowed and Enabled,
        // TokenUIAccess: no.
        15 | 23 | 24 | 26 => Answer::numbers(&[0]),
        // TokenHasRestrictions: whether it was ever filtered.
        21 => Answer::numbers(&[t.reduced() as u32]),
        // TokenIntegrityLevel.
        25 => Answer::new(16).put(8, 0x60).lead(0, &sid(16, &[t.integrity()])),
        // TokenMandatoryPolicy: no writing up.
        27 => Answer::numbers(&[NO_WRITE_UP]),
        // TokenIsRestricted.
        40 => Answer::numbers(&[t.restricting.is_some() as u32]),
        _ => return Err(status::INVALID_INFO_CLASS),
    };
    if needed != 0 {
        write(needed, a.data.len() as u32)?;
    }
    if length < a.data.len() || out == 0 {
        return Err(status::BUFFER_TOO_SMALL);
    }
    if !out_ok(out, a.data.len()) {
        return Err(status::ACCESS_VIOLATION);
    }
    unsafe { core::ptr::copy_nonoverlapping(a.data.as_ptr(), out as *mut u8, a.data.len()) };
    a.pointers.iter().try_for_each(|&(at, to)| write(out + at as u64, out + to as u64))
}

/// NtSetInformationToken(token, class, info*, length): its default access list,
/// and its integrity level, which only goes down.
fn set(proc: &Process, h: u64, class: u32, info: u64, length: usize) -> Result<(), NtStatus> {
    let t = token_at(proc, h, TOKEN_ADJUST_DEFAULT)?;
    match class {
        6 if length >= 8 => {
            let acl = match read_u64(info)? {
                0 => None,
                p => {
                    let acl = read_acl(p)?;
                    dacl_of(&acl)?;
                    Some(acl)
                }
            };
            *t.default_dacl.lock() = acl;
            Ok(())
        }
        25 if length >= 16 => {
            let level = level_in(&read_sid(read_u64(info)?)?).ok_or(INVALID_SID)?;
            if t.integrity.fetch_min(level, Ordering::AcqRel) < level {
                return Err(PRIVILEGE_NOT_HELD);
            }
            // Its process is confined from here on, if it wasn't.
            for p in crate::sched::process::PROCESSOR.lock().all() {
                if Arc::ptr_eq(&p.token.lock(), &t) && t.reduced() {
                    p.confined.store(true, Ordering::Release);
                }
            }
            Ok(())
        }
        6 | 25 => Err(status::INFO_LENGTH_MISMATCH),
        _ => Err(status::NOT_SUPPORTED),
    }
}

/// NtAccessCheck(descriptor*, token, wanted, mapping*, privileges*, length*,
/// granted*, answer*): by an impersonation token.
fn access_check(proc: &Process, descriptor: u64, h: u64, wanted: u32, mapping: u64) -> Result<(), NtStatus> {
    let (privileges, length) = (stack(4).unwrap_or(0), stack(5).unwrap_or(0));
    let (granted, answer) = (stack(6).unwrap_or(0), stack(7).unwrap_or(0));
    let t = token_at(proc, h, TOKEN_QUERY)?;
    if t.level.is_none() {
        return Err(0xC000_005Cu32 as NtStatus); // STATUS_NO_IMPERSONATION_TOKEN
    }
    if wanted & 0xF000_0000 != 0 {
        return Err(0xC000_00E6u32 as NtStatus); // STATUS_GENERIC_NOT_MAPPED
    }
    let m: [u32; 4] = {
        let b = bytes(mapping, 16)?;
        core::array::from_fn(|i| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()))
    };
    let d = Descriptor::read(descriptor)?;
    // A PRIVILEGE_SET: none were needed.
    if length != 0 {
        let room = read_u32(length)?;
        write(length, 20u32)?;
        if room < 20 {
            return Err(status::BUFFER_TOO_SMALL);
        }
        write(privileges, [0u32; 5])?;
    }
    let r = t.check(&d, Rights { read: m[0], write: m[1], execute: m[2], all: m[3] }, wanted);
    write(granted, r.unwrap_or(0))?;
    write(answer, r.err().unwrap_or(status::SUCCESS))
}
