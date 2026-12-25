// =============================================================================
// VEILOS: access lists on files and folders (BROWSER_DESIGN.md, B6)
// =============================================================================
//
// FAT keeps none, so they're kept here by path, in /etc/access.vdb and its
// copy: only the entries somebody set. What a file has besides is worked out
// when it's asked for:
//
//   its own      those set on it
//   from above   those of the folders it's in that say they're for what's
//                inside, nearest first
//   to begin with   what Windows would have there, by whose the file is
//                (security/token.rs, `begins_with`)
//
// A list can be cut off from what's above it (SE_DACL_PROTECTED), for itself
// and what's inside. Nothing is copied to the files inside a folder as on
// Windows, so there's nothing to bring up to date; a file moved elsewhere has
// what it has there, and its own.
//
// A list is on top of the account's rules (security/access.rs), never instead
// of them. Every Windows program is held to one that was set; VEILOS's own
// programs (the desktop, the terminal) go by the account's rules alone.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::security::access::Place;
use crate::security::kept::{Found, Kept};

/// An access control entry: allow (0) or deny (1), its flags, rights and SID.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub deny: bool,
    pub flags: u8,
    pub mask: u32,
    pub sid: Vec<u8>,
}

pub const FOR_FILES: u8 = 1; // OBJECT_INHERIT_ACE
pub const FOR_FOLDERS: u8 = 2; // CONTAINER_INHERIT_ACE
const ONE_LEVEL: u8 = 4; // NO_PROPAGATE_INHERIT_ACE
pub const ONLY_INSIDE: u8 = 8; // INHERIT_ONLY_ACE
pub const FROM_ABOVE: u8 = 0x10; // INHERITED_ACE

/// An integrity label: which level writing to it takes (and reading, by the
/// policy's bits), and whether it's for what's inside too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Label {
    pub flags: u8,
    pub policy: u32,
    pub level: u32,
}

/// What was set on one path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub entries: Vec<Entry>,
    /// Nothing comes from above.
    pub cut_off: bool,
    /// Everybody may do anything (a null list).
    pub open: bool,
    pub label: Option<Label>,
}

struct Lists {
    loaded: bool,
    lists: Vec<(String, Own)>,
}

static LISTS: Mutex<Lists> = Mutex::new(Lists { loaded: false, lists: Vec::new() });
/// There are any. (Most files are opened with none anywhere.)
static ANY: AtomicBool = AtomicBool::new(true);

const FILE: Kept = Kept { path: "/etc/access.vdb", copy: "/etc/access.bak", whole };
const HEAD: &str = "# VEILOS access lists - path, how (- or c cut off, o open), entries (a|d flags rights sid), label (flags policy level)";

fn whole(text: &str) -> bool {
    text.starts_with(HEAD) && text.lines().skip(1).all(|l| line(l).is_some())
}

fn line(l: &str) -> Option<(String, Own)> {
    let mut f = l.split('\t');
    let (path, how, list) = (f.next()?, f.next()?, f.next()?);
    let entries = list.split(',').filter(|e| !e.is_empty()).map(|e| {
        let mut p = e.split(' ');
        let deny = match p.next()? { "a" => false, "d" => true, _ => return None };
        let (flags, mask, sid) = (u8::from_str_radix(p.next()?, 16).ok()?, u32::from_str_radix(p.next()?, 16).ok()?, p.next()?);
        let sid = (0..sid.len()).step_by(2).map(|i| sid.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect::<Option<Vec<u8>>>()?;
        (sid.len() >= 8 && sid.len() == 8 + 4 * sid[1] as usize).then_some(Entry { deny, flags, mask, sid })
    }).collect::<Option<Vec<_>>>()?;
    let label = match f.next()? {
        "" => None,
        l => {
            let mut p = l.split(' ').map(|n| u32::from_str_radix(n, 16).ok());
            Some(Label { flags: p.next()?? as u8, policy: p.next()??, level: p.next()?? })
        }
    };
    path.starts_with('/').then(|| (String::from(path), Own { entries, cut_off: how.contains('c'), open: how.contains('o'), label }))
}

impl Lists {
    fn load(&mut self) {
        if core::mem::replace(&mut self.loaded, true) {
            return;
        }
        let text = match FILE.read() {
            Found::Text(t) | Found::Copy(t) => t,
            Found::Nothing => String::new(),
            Found::Damaged => {
                FILE.set_aside();
                crate::security::access::warn("The access lists programs had set on files were lost.");
                String::new()
            }
        };
        self.lists = text.lines().filter_map(line).collect();
        ANY.store(!self.lists.is_empty(), Ordering::Release);
    }

    fn save(&self) {
        ANY.store(!self.lists.is_empty(), Ordering::Release);
        let mut text = format!("{HEAD}\n");
        for (path, own) in &self.lists {
            let how = format!("-{}{}", if own.cut_off { "c" } else { "" }, if own.open { "o" } else { "" });
            let entries: Vec<String> = own.entries.iter().map(|e| {
                let sid: String = e.sid.iter().map(|b| format!("{b:02x}")).collect();
                format!("{} {:x} {:x} {}", if e.deny { "d" } else { "a" }, e.flags, e.mask, sid)
            }).collect();
            let label = own.label.map_or(String::new(), |l| format!("{:x} {:x} {:x}", l.flags, l.policy, l.level));
            text.push_str(&format!("{path}\t{how}\t{}\t{label}\n", entries.join(",")));
        }
        FILE.write(&text);
    }
}

/// What `path`'s list is made of.
pub struct List {
    /// Anybody may do anything.
    pub open: bool,
    /// Its own entries, then those from above (marked so), nearest first.
    pub entries: Vec<Entry>,
    /// Is what it would begin with in it as well?
    pub begins: bool,
    /// Its own is cut off from what's above.
    pub cut_off: bool,
    /// Its label, or the nearest from above.
    pub label: Option<Label>,
}

pub fn init() {
    LISTS.lock().load();
}

/// The list of `path`; None if nobody set one there or above.
pub fn of(path: &str, folder: bool) -> Option<List> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let at = Place::of(path);
    let mut t = LISTS.lock();
    t.load();
    let mut over: Vec<&(String, Own)> = t.lists.iter().filter(|(p, _)| at.inside(p)).collect();
    if over.is_empty() {
        return None;
    }
    let depth = |p: &str| if p == "/" { 0 } else { p.matches('/').count() };
    over.sort_by_key(|(p, _)| core::cmp::Reverse(depth(p)));
    let here = depth(&at.path);
    let wanted = if folder { FOR_FOLDERS } else { FOR_FILES };
    let label = over.iter().find_map(|(p, own)| match own.label {
        Some(l) if depth(p) == here => Some(l),
        l => l.filter(|l| l.flags & wanted != 0 && (here - depth(p) == 1 || l.flags & ONE_LEVEL == 0)).map(|l| Label { flags: l.flags | FROM_ABOVE, ..l }),
    });
    let mut list = List { open: false, entries: Vec::new(), begins: true, cut_off: false, label };
    for (p, own) in over {
        let up = here.saturating_sub(depth(p));
        if up == 0 {
            list.open = own.open;
            list.cut_off = own.cut_off;
            list.entries.extend(own.entries.iter().cloned());
        } else {
            // Which of them come down here. One for files only goes through
            // the folders between, for what's in those.
            let down = own.entries.iter().filter(|e| e.flags & wanted != 0 && (up == 1 || e.flags & ONE_LEVEL == 0));
            list.entries.extend(down.map(|e| {
                let kept = if folder && e.flags & ONE_LEVEL == 0 { e.flags & (FOR_FILES | FOR_FOLDERS) } else { 0 };
                Entry { flags: kept | FROM_ABOVE, ..e.clone() }
            }));
        }
        if own.cut_off {
            list.begins = false;
            break;
        }
    }
    Some(list)
}

/// Change `path`'s own (what came from above isn't its own, and isn't kept).
pub fn change(path: &str, f: impl FnOnce(&mut Own)) {
    let at = Place::of(path);
    let mut t = LISTS.lock();
    t.load();
    let mut own = t.lists.iter().position(|(p, _)| at.is(p)).map(|i| t.lists.swap_remove(i).1).unwrap_or_default();
    f(&mut own);
    own.entries.retain(|e| e.flags & FROM_ABOVE == 0);
    if own != Own::default() {
        t.lists.push((at.path.clone(), own));
    }
    t.save();
}

/// A file or folder was deleted: what was set on it and inside it goes too.
pub fn deleted(path: &str) {
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    let mut t = LISTS.lock();
    if !t.loaded {
        return; // before `init` (boot)
    }
    let at = Place::of(path);
    let before = t.lists.len();
    t.lists.retain(|(p, _)| !at.holds(p));
    if t.lists.len() != before {
        t.save();
    }
}

/// And renamed: they go with it.
pub fn renamed(from: &str, to: &str) {
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    let mut t = LISTS.lock();
    if !t.loaded {
        return;
    }
    let (at, new) = (Place::of(from), Place::of(to));
    let depth = at.path.matches('/').count();
    // What was there before is gone (unless it's the same, spelt anew).
    let before = t.lists.len();
    t.lists.retain(|(p, _)| at.holds(p) || !new.holds(p));
    let mut changed = t.lists.len() != before;
    for (p, _) in t.lists.iter_mut().filter(|(p, _)| at.holds(p)) {
        let rest = p.match_indices('/').nth(depth).map_or("", |(i, _)| &p[i..]);
        *p = format!("{}{}", new.path, rest);
        changed = true;
    }
    if changed {
        t.save();
    }
}
