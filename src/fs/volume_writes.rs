// =============================================================================
// VEILOS: turning writing on for a volume that isn't VEILOS's
// =============================================================================
//
// VEILOS writes to its own volume and mounts everything else read-only
// (block.rs). This is the way to ask for more, for one exFAT volume (a USB
// stick) at a time: VOLUME <path> WRITE ON in the terminal, administrators
// only, written to the security log. Nothing remembers it: it ends with WRITE
// OFF, when the disk is unplugged, before the PC sleeps, restarts or powers
// off, when INSTALL or UPDATE takes the disk, and when a write fails. A stick
// plugged in again is a new mount, read-only like any other.
//
// Refused whatever anyone asks: VEILOS's own volume and every filesystem but
// exFAT (`FileSystem::begin_writes`), an EFI System Partition whatever is in
// it, and a partition that overlaps another or the partition table. The
// filesystem checks its volume before the first write (exfat.rs).
//
// Both locks open together and close together: the mount's `opened`, which
// programs meet, and the disk's own range (`Disk::set_volume_window`).

use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::Ordering;
use spin::Mutex;

use crate::fs::block::{Disk, PartitionInfo};
use crate::fs::vfs::{clean_path, MountedFileSystem, VFS};

/// A volume writing is on for.
#[derive(Clone)]
struct On {
    mount: Arc<MountedFileSystem>,
    disk: Arc<Disk>,
    start: u64,
    sectors: u64,
}

static ON: Mutex<Vec<On>> = Mutex::new(Vec::new());
/// Held while writing is turned on, so two terminals can't do it at once.
static TURNING_ON: Mutex<()> = Mutex::new(());

/// Why partition `p`, among all of its disk's, must not be written to.
fn refused(p: &PartitionInfo, all: &[PartitionInfo]) -> Option<&'static str> {
    if p.esp {
        return Some("it is an EFI System Partition");
    }
    let end = p.start + p.sectors;
    if all.iter().any(|o| o.start != p.start && o.start < end && p.start < o.start + o.sectors) {
        return Some("it overlaps another partition");
    }
    // The GPT's header and entries: 33 sectors from the second on.
    if p.kind.starts_with("GPT") && p.start < 34 {
        return Some("it overlaps the partition table");
    }
    None
}

/// Turn writing on for the volume mounted at `path`. The caller has checked
/// that the user may (Action::AdminTask).
pub fn turn_on(path: &str) -> Result<String, String> {
    let _one = TURNING_ON.lock();
    let path = clean_path(path);
    let mount = VFS.mount_at(&path).ok_or_else(|| format!("no volume is mounted at {}", path))?;
    if !mount.is_read_only() {
        return Err(format!("{} can be written to already", mount.path));
    }
    let not = |why: &str| format!("{} stays read-only: {}", mount.path, why);
    let (disk, start) = mount.device.on_disk().ok_or_else(|| not("it isn't on a disk"))?;
    // By the partition table as it is now.
    disk.reread(0, 34);
    let parts = crate::fs::block::read_partitions(&disk);
    let same: Vec<&PartitionInfo> = parts.iter().filter(|p| p.start == start).collect();
    let [part] = same[..] else { return Err(not("its partition isn't in the disk's table any more")) };
    if let Some(why) = refused(part, &parts) {
        return Err(not(why));
    }
    disk.reread(start, part.sectors);
    // Nothing can be written yet: this only checks.
    mount.fs.begin_writes(&*mount.device, part.sectors).map_err(not)?;
    disk.set_volume_window(start, part.sectors, true);
    ON.lock().push(On { mount: mount.clone(), disk: disk.clone(), start, sectors: part.sectors });
    mount.opened.store(true, Ordering::Release);
    let what = format!("{} on disk {} at {}", mount.fs.fs_name(), disk.name, mount.path);
    crate::serial_println!("[VOLUME] writing turned on: {}", what);
    crate::security::access::seclog(&format!("turned on writing to {}", what));
    Ok(mount.path.clone())
}

/// Close `on`: programs are refused from here on, what is under way finishes,
/// and the volume is marked clean. False if it needs checking.
fn end(on: &On, why: &str) -> bool {
    on.mount.opened.store(false, Ordering::Release);
    let clean = on.mount.fs.end_writes(&*on.mount.device);
    on.disk.set_volume_window(on.start, on.sectors, false);
    crate::serial_println!(
        "[VOLUME] writing turned off: {} ({}){}",
        on.mount.path, why, if clean { "" } else { ": NOT CLEAN, it needs checking" }
    );
    clean
}

/// Take out the volumes `which` picks and close them. Whether each was clean.
fn end_where(which: impl Fn(&On) -> bool, why: &str) -> Vec<bool> {
    let picked: Vec<On> = ON.lock().extract_if(.., |o| which(o)).collect();
    picked.iter().map(|o| end(o, why)).collect()
}

/// Turn writing off for the volume at `path`. When this returns Ok, all of it
/// is on the disk and it can be unplugged.
pub fn turn_off(path: &str) -> Result<String, String> {
    let path = clean_path(path);
    match end_where(|o| o.mount.path.eq_ignore_ascii_case(&path), "asked to")[..] {
        [] => Err(format!("writing isn't on for {}", path)),
        [true, ..] => Ok(path),
        [false, ..] => Err(format!("{} is read-only again, but a write to it failed: check it with chkdsk or fsck.exfat", path)),
    }
}

/// Before the PC sleeps (another stick may be there when it wakes), restarts
/// or powers off.
pub fn end_all(why: &str) {
    end_where(|_| true, why);
}

/// Disk `name` is about to be erased or replaced (VfsManager::unmount_disk).
pub fn end_disk(name: &str) {
    end_where(|o| o.disk.name == name, "its disk is being installed on");
}

/// Mark volumes that have been idle for a moment as clean, so pulling one out
/// then is harmless; all of them now if `force`. From block::tick and
/// block::flush_all. A volume that is gone, or that a write failed on, ends:
/// then this is false.
pub fn settle(force: bool) -> bool {
    let all: Vec<On> = match ON.try_lock() {
        Some(on) if !on.is_empty() => on.clone(),
        _ => return true,
    };
    let mut ok = true;
    for o in all {
        let why = if !o.disk.present() {
            "it was unplugged"
        } else if !o.mount.fs.mark_clean(&*o.mount.device, force) {
            "a write to it failed"
        } else {
            continue;
        };
        if end_where(|x| Arc::ptr_eq(&x.mount, &o.mount), why).is_empty() {
            continue; // someone else just did
        }
        ok = false;
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Disks",
            &format!("Writing to {} was turned off: {}", o.mount.path, why),
        );
    }
    ok
}

/// VOLUME alone: every volume, a line each.
pub fn describe() -> Vec<String> {
    VFS.volumes()
        .into_iter()
        .map(|v| {
            let on = ON.lock().iter().any(|o| o.mount.path == v.path);
            let how = if on { "writing is ON" } else if v.read_only { "read-only" } else { "VEILOS's own" };
            format!("  {:<14} {:<6} {:>7} MiB  {}", v.path, v.fs, v.total.unwrap_or(0) >> 20, how)
        })
        .collect()
}
