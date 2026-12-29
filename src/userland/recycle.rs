//! The Recycle Bin. Delete, in the File Manager or on the desktop, moves
//! things into the signed-in user's bin folder, `<home>/.recycle`, rather
//! than deleting them. Each one there keeps a note of where it was and when
//! it was deleted, so it can be put back (Restore) or deleted for good
//! (Delete in the bin, Empty Recycle Bin).
//!
//! A move into the bin is a rename, so only what's on the same volume as
//! the bin folder can go into it. Anything else (a file on a USB disk, say)
//! is deleted at once, and the question asked first says so.
//!
//! In the folder, for each thing deleted: `R1234ABC`, the file or folder
//! itself, and `R1234ABC.inf`, its note: lines `path=` (where it was),
//! `deleted=` (a FILETIME), `size=` (bytes, a folder's all counted) and
//! `dir=` (1 for a folder). The note is written before the move and taken
//! away after a restore, so a note whose file is gone is left over from one
//! of those cut short, and is removed when the bin is read.

use alloc::string::String;
use alloc::vec::Vec;
use crate::fs::vfs::VFS;
use crate::userland::apps::{join_in, parent_dir};

/// What a File Manager shows the bin as, where a folder's path would be.
/// It isn't a path (no leading '/'), so no file can be taken for it.
pub const BIN: &str = "Recycle Bin";

/// The bin folder's name in a home folder.
const FOLDER: &str = ".recycle";

/// One thing in the bin.
#[derive(Clone, Debug)]
pub struct Item {
    /// Its name in the bin folder ("R1234ABC").
    pub id: String,
    /// Where it was: its whole path. Empty if its note is missing (put
    /// there some other way): it can only be deleted.
    pub origin: String,
    /// When it was deleted (FILETIME; 0: not known).
    pub deleted: i64,
    pub size: u64,
    pub is_dir: bool,
}

impl Item {
    /// The name it had (or, with no note, the one it has in the bin).
    pub fn name(&self) -> &str {
        if self.origin.is_empty() { &self.id } else { self.origin.rsplit('/').next().unwrap_or(&self.origin) }
    }

    /// The folder it was in ("" if not known).
    pub fn folder(&self) -> String {
        if self.origin.is_empty() { String::new() } else { parent_dir(&self.origin) }
    }
}

/// Is `cwd` (a File Manager's) the bin?
pub fn is_bin(cwd: &str) -> bool {
    cwd == BIN
}

/// The signed-in user's home folder. None: nobody is signed in.
pub fn home() -> Option<String> {
    let name = {
        let s = crate::security::users::SESSION.lock();
        if !s.logged_in || s.username.is_empty() {
            return None;
        }
        s.username.clone()
    };
    let db = crate::security::users::USER_DB.lock();
    db.find(&name).map(|u| u.home_dir.clone())
}

/// The signed-in user's bin folder (it may not have been made yet).
pub fn folder() -> Option<String> {
    home().map(|h| join_in(&h, FOLDER))
}

/// Is `path` `dir` or inside it?
fn within(path: &str, dir: &str) -> bool {
    let (p, d) = (path.trim_end_matches('/'), dir.trim_end_matches('/'));
    p.eq_ignore_ascii_case(d)
        || (p.len() > d.len() && p.is_char_boundary(d.len()) && p[..d.len()].eq_ignore_ascii_case(d) && p.as_bytes()[d.len()] == b'/')
}

/// Is `path` the bin folder, or in it?
pub fn in_bin_folder(path: &str) -> bool {
    folder().is_some_and(|b| within(path, &b))
}

/// Can `path` be moved into the bin (rather than deleted at once)? Not the
/// bin folder or anything in it, nor a folder holding it (a home folder),
/// and only from the bin's volume.
pub fn can_recycle(path: &str) -> bool {
    why_not(path).is_none()
}

/// Why `path` can't go into the bin ("it's on another disk"). None: it can.
pub fn why_not(path: &str) -> Option<&'static str> {
    let Some(bin) = folder() else { return Some("nobody is signed in") };
    if within(path, &bin) {
        Some("it's in the Recycle Bin's own folder")
    } else if within(&bin, path) {
        Some("it holds the Recycle Bin")
    } else if !VFS.same_volume(path, &bin) {
        Some("it's on another disk")
    } else {
        None
    }
}

/// Is `name` one of the bin's notes ("R1234ABC.inf")?
fn note_id(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".inf").or_else(|| name.strip_suffix(".INF"))?;
    is_id(id).then_some(id)
}

/// "R" and seven hex digits.
fn is_id(s: &str) -> bool {
    s.len() == 8 && (s.starts_with('R') || s.starts_with('r')) && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

fn note_path(bin: &str, id: &str) -> String {
    join_in(bin, &alloc::format!("{}.inf", id))
}

/// Read a note: (origin, deleted, size, is_dir).
fn read_note(path: &str) -> Option<(String, i64, u64, bool)> {
    let bytes = VFS.read_file(path).ok()?;
    let text = core::str::from_utf8(&bytes).ok()?;
    let (mut origin, mut deleted, mut size, mut dir) = (None, 0i64, 0u64, false);
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "path" => origin = Some(String::from(v)),
            "deleted" => deleted = v.parse().unwrap_or(0),
            "size" => size = v.parse().unwrap_or(0),
            "dir" => dir = v == "1",
            _ => {}
        }
    }
    origin.filter(|o| o.starts_with('/')).map(|o| (o, deleted, size, dir))
}

/// Everything in the bin, newest first. Notes whose file is gone are
/// removed (see the module's comment).
pub fn list() -> Vec<Item> {
    let Some(bin) = folder() else { return Vec::new() };
    let Ok(entries) = VFS.list_dir(&bin) else { return Vec::new() };
    let names: Vec<(String, bool, u64)> = entries
        .into_iter()
        .filter(|e| e.name != "." && e.name != "..")
        .map(|e| (e.name, e.file_type == crate::fs::vfs::FileType::Directory, e.size))
        .collect();
    let mut items = Vec::new();
    for (name, is_dir, size) in names.iter() {
        if let Some(id) = note_id(name) {
            if !names.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(id)) {
                let _ = VFS.delete_file(&join_in(&bin, name));
            }
            continue;
        }
        let item = match read_note(&note_path(&bin, name)) {
            Some((origin, deleted, noted, dir)) => Item { id: name.clone(), origin, deleted, size: noted, is_dir: dir },
            None => Item { id: name.clone(), origin: String::new(), deleted: 0, size: *size, is_dir: *is_dir },
        };
        items.push(item);
    }
    items.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    items
}

/// The item kept at `path` in the bin folder, if that's where it is.
pub fn item_at(path: &str) -> Option<Item> {
    let bin = folder()?;
    let id = path.strip_prefix(bin.as_str())?.strip_prefix('/')?;
    if id.contains('/') {
        return None;
    }
    list().into_iter().find(|i| i.id.eq_ignore_ascii_case(id))
}

/// Where item `id` is kept.
pub fn stored_path(id: &str) -> Option<String> {
    folder().map(|b| join_in(&b, id))
}

/// A name for the next thing in the bin: one more than the highest there.
fn next_id(bin: &str) -> Option<String> {
    let taken: Vec<u32> = VFS
        .list_dir(bin)
        .ok()?
        .iter()
        .filter_map(|e| {
            let id = note_id(&e.name).unwrap_or(&e.name);
            is_id(id).then(|| u32::from_str_radix(&id[1..], 16).ok()).flatten()
        })
        .collect();
    let start = taken.iter().max().map_or(1, |m| (m + 1) & 0x0FFF_FFFF);
    (0..0x1000_0000u32)
        .map(|k| (start + k) & 0x0FFF_FFFF)
        .find(|n| !taken.contains(n))
        .map(|n| alloc::format!("R{:07X}", n))
}

/// May the signed-in user delete `path` and everything in it? As
/// apps::delete_tree decides, without deleting: the top one says why not
/// in a notification, the rest are checked quietly.
fn may_delete_tree(path: &str, top: bool) -> bool {
    use crate::security::access::{user_may, user_may_quiet, Op};
    let allowed = if top { user_may(path, Op::Delete) } else { user_may_quiet(path, Op::Delete) };
    if !allowed || VFS.holds_mount(path) {
        return false;
    }
    if !VFS.stat(path).is_some_and(|s| s.is_dir) {
        return true;
    }
    match VFS.list_dir(path) {
        Ok(list) => list
            .iter()
            .filter(|e| e.name != "." && e.name != "..")
            .all(|e| may_delete_tree(&join_in(path, &e.name), false)),
        Err(_) => false,
    }
}

/// Why something couldn't go into the bin, or come out of it.
pub enum Refused {
    /// Already said (security::access's notification).
    Said,
    /// For the notification: "X couldn't be ...: {why}" (empty: no more
    /// is known).
    Because(&'static str),
}

/// Move `path` into the bin: its name there (Item::id).
pub fn recycle(path: &str) -> Result<String, Refused> {
    let bin = folder().ok_or(Refused::Because("nobody is signed in"))?;
    if let Some(why) = why_not(path) {
        return Err(Refused::Because(why));
    }
    let st = VFS.stat(path).ok_or(Refused::Because("it isn't there any more"))?;
    if !may_delete_tree(path, true) {
        return Err(Refused::Said);
    }
    if VFS.stat(&bin).is_none() && VFS.create_dir(&bin).is_err() {
        return Err(Refused::Because("the Recycle Bin folder can't be made"));
    }
    let id = next_id(&bin).ok_or(Refused::Because("the Recycle Bin is full"))?;
    let size = if st.is_dir { crate::userland::apps::tally(path).2 } else { st.size };
    let now = crate::nt::kusd::system_time() as i64;
    let note = alloc::format!("path={}\ndeleted={}\nsize={}\ndir={}\n", path, now, size, if st.is_dir { 1 } else { 0 });
    let note_at = note_path(&bin, &id);
    VFS.write_file(&note_at, note.as_bytes()).map_err(|_| Refused::Because("the Recycle Bin can't be written"))?;
    if let Err(e) = VFS.rename(path, &join_in(&bin, &id)) {
        let _ = VFS.delete_file(&note_at);
        return Err(Refused::Because(match e {
            crate::fs::vfs::VfsError::ReadOnly => "the disk is read-only",
            _ => "",
        }));
    }
    Ok(id)
}

/// Put `item` back where it was: its folder is made again if it's gone,
/// and if its name there has been taken since, it comes back as
/// "name (2)". The path it went back to.
pub fn restore(item: &Item) -> Result<String, Refused> {
    use crate::security::mode::user_may_change;
    if item.origin.is_empty() {
        return Err(Refused::Because("where it came from isn't known"));
    }
    let bin = folder().ok_or(Refused::Because("nobody is signed in"))?;
    let stored = join_in(&bin, &item.id);
    if VFS.stat(&stored).is_none() {
        return Err(Refused::Because("it isn't in the Recycle Bin any more"));
    }
    // Its folder, and any above it that have gone.
    let dir = item.folder();
    let mut missing = Vec::new();
    let mut d = dir.clone();
    while VFS.stat(&d).is_none() && d != "/" {
        missing.push(d.clone());
        d = parent_dir(&d);
    }
    if !VFS.stat(&d).is_some_and(|s| s.is_dir) {
        return Err(Refused::Because("its folder isn't a folder any more"));
    }
    for m in missing.iter().rev() {
        if !user_may_change(m, false) {
            return Err(Refused::Said);
        }
        if VFS.create_dir(m).is_err() {
            return Err(Refused::Because("its folder can't be made again"));
        }
    }
    let to = if VFS.stat(&item.origin).is_some() {
        crate::gui::file_ops::free_name(&item.origin, item.is_dir).ok_or(Refused::Because("its name is taken"))?
    } else {
        item.origin.clone()
    };
    if !user_may_change(&to, false) {
        return Err(Refused::Said);
    }
    VFS.rename(&stored, &to).map_err(|e| Refused::Because(match e {
        crate::fs::vfs::VfsError::GenericError => "its disk isn't there",
        crate::fs::vfs::VfsError::ReadOnly => "the disk is read-only",
        _ => "",
    }))?;
    let _ = VFS.delete_file(&note_path(&bin, &item.id));
    Ok(to)
}

/// Delete `item` from the bin for good. False if anything of it stayed
/// (said why, if it was the user's leave).
pub fn purge(item: &Item) -> bool {
    let Some(bin) = folder() else { return false };
    let stored = join_in(&bin, &item.id);
    let gone = VFS.stat(&stored).is_none() || crate::userland::apps::delete_tree(&stored, true);
    if gone {
        let _ = VFS.delete_file(&note_path(&bin, &item.id));
    }
    gone
}

/// Every File Manager showing the bin reads it again.
pub fn refresh_views() {
    crate::userland::apps::refresh_file_managers_in(BIN);
}

/// The Properties panel of `items` in the bin.
pub fn properties(items: &[Item]) -> (String, Vec<(String, String)>) {
    use crate::userland::apps::{filetime_text, human_size};
    let row = |k: &str, v: String| (String::from(k), v);
    let mut rows = Vec::new();
    if items.len() == 1 {
        let it = &items[0];
        rows.push(row("Name", String::from(it.name())));
        rows.push(row("Type", crate::gui::file_icons::type_label(it.name(), it.is_dir)));
        let from = it.folder();
        rows.push(row("From", if from.is_empty() { String::from("Not known") } else { from }));
        if it.deleted > 0 {
            rows.push(row("Deleted", filetime_text(it.deleted)));
        }
        rows.push(row("Size", human_size(it.size)));
        (alloc::format!("{} properties", it.name()), rows)
    } else {
        let bytes: u64 = items.iter().map(|i| i.size).sum();
        rows.push(row("Location", String::from(BIN)));
        rows.push(row("Size", human_size(bytes)));
        (alloc::format!("{} items", items.len()), rows)
    }
}
