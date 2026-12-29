// =============================================================================
// VEILOS: installing to an internal disk, and updating one
// =============================================================================
//
// `start` (the Install VEILOS window, userland/installer.rs, or `INSTALL
// <disk> ERASE` in the terminal; administrators) puts the running system on
// another disk, erasing it, so the PC starts without the USB stick:
//
//   1. Everything is worked out and checked first: both disks, and whether
//      the files fit. Up to here nothing on the target has changed.
//   2. The target's partition tables are erased. From here until the last
//      step it has none, so an install that stops halfway leaves a blank
//      disk, never one that half starts (or an older VEILOS on it whose
//      kernel and files no longer belong together).
//   3. The boot partitions of the disk `/` is on are copied sector for
//      sector to the same places, and read back.
//   4. A new FAT32 VEILOS volume is made after them, to the end of the disk
//      (at most 2 TiB, FAT32's limit), and every file of `/` is copied onto
//      it: users, settings, Wi-Fi networks, programs (not this PC's mesh
//      identity and pairings, nor safe boot's record: see stays_here). It is closed cleanly, as at a
//      shutdown.
//   5. Last, the partition table.
//
// The new disk starts the way the running one did. The two kinds of boot
// disk (tools/mkimage) are:
//
//   UEFI  GPT; one boot partition, the EFI System Partition with the
//         bootloader and kernel. The new table gets fresh GUIDs, and a
//         backup at the end of the disk.
//   BIOS  MBR. The boot code in sector 0 loads the partition in entry 0
//         (type 0x20, the bootloader's second stage, from sector 1), which
//         loads the kernel from the FAT partition in the next entry. Both
//         are found through the table, so the volume may be anywhere after
//         them. Sector 0 is the boot code and the table in one write.
//
// The bootloader's files for the other kind aren't on the running disk, so a
// UEFI disk can only be made from a UEFI start and a BIOS disk from a BIOS
// start: also the kind this PC is known to start from.
//
// The bootloader makes its FAT partition just big enough for the kernel, so
// a later build's can be bigger. `start` therefore leaves room: the volume
// begins BOOT_ROOM into the disk (when the disk is big enough to spare it),
// and `start_update` can put bigger boot partitions there.
//
// `start_update` (`UPDATE <disk>`; administrators) upgrades a VEILOS already
// on another disk from the running one, keeping its users and data:
//
//   1. Its boot partitions are rewritten from the running disk's (the new
//      bootloader and kernel). Both disks must be the same kind, with the
//      same boot partitions in order; where they moved or grew, the
//      target's table is corrected, as long as they end before its volume.
//   2. Every file of `/` is copied onto its VEILOS volume, overwriting what
//      is there, except what belongs to the people using it: `/etc` (users,
//      the last user, settings, the registry, Wi-Fi networks and keys),
//      `/home`, `/var`, `/tmp`, `/net` and `/config.vsh` only get what is
//      missing there. `/system` and `/tests` are replaced: files the new
//      build doesn't have are removed, and so are RETIRED ones. It is journaled as `/` is
//      (CRASH_SAFETY_DESIGN.md), and closed cleanly at the end.
//
// A disk in use is refused: VEILOS's own, one writing was turned on for
// (volume_writes.rs), and one with files open on it.
//
// From a RAM-disk start neither is possible: that image's boot partition
// carries the RAM disk, and copied it would start from memory too.
//
// The block layer lets a disk be written only inside ranges opened for it;
// the whole target is opened for the length of the job and closed after, and
// what was mounted from it is unmounted first (its read-only mounts would
// otherwise read the new data as the old filesystem). Every write goes
// straight to the target, past the write-back cache, so one that fails is
// seen here, whatever mode the system is in.
//
// One job runs at a time, on a kernel thread of its own; `progress` (the
// window) and `state` (`INSTALL STATUS`) show how far it is.
//
// -----| installing beside another system: why not yet |-----
//
// Adding our partitions to free space, leaving the others as they are, would
// be safe for the data. What it can't do is make a VEILOS that starts:
//
//   BIOS  Impossible without changing what is there. Sector 0's boot code is
//         the other system's; ours must replace it. Ours also insists on
//         entry 0 of the table for its second stage (bootloader 0.11,
//         boot-sector's get_partition(table, 0)), an entry the other system
//         already uses, and VEILOS needs three of the four primary entries.
//   UEFI  Our EFI System Partition would be the disk's second. Firmware
//         starts a system from its boot entries (variables), or, for a disk
//         without one, \EFI\BOOT\BOOTX64.EFI of the first ESP that has it:
//         the other system's (Windows and most Linux installers put one
//         there). So VEILOS needs a boot entry of its own, and can't make
//         one: that takes the firmware's SetVariable, and bootloader 0.11
//         exits boot services without passing the EFI system table on
//         (BootInfo has no field for it) or keeping the runtime services'
//         memory mapped. The other way in, a loader or menu in the existing
//         ESP, changes a partition that isn't ours.
//
// So it needs, first, a bootloader that hands over the system table and the
// runtime memory map, and a runtime-services driver in the kernel.

use alloc::{format, string::String, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::fs::block::{Disk, Partition};
use crate::fs::vfs::{BlockDevice, FileSystem, FileType, VfsError};

const SECTOR: usize = 512;
/// Copy and zero in pieces this big.
const CHUNK: usize = 1 << 20;
/// The smallest VEILOS volume worth installing.
const MIN_VOLUME: u64 = 2 << 30;
/// Where a new disk's volume starts, in sectors (256 MiB): room before it
/// for later builds' boot partitions.
const BOOT_ROOM: u64 = (256 << 20) / SECTOR as u64;
/// The bootloader's second stage on a BIOS disk.
const MBR_STAGE2: u8 = 0x20;
const MBR_FAT32: u8 = 0x0C;
/// The boot code's part of sector 0, and the disk signature after it (which
/// bootloader 0.11's code leaves zero).
const MBR_CODE: usize = 440;
const MBR_TABLE: usize = 446;

// -----| what is running |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Job {
    Install,
    Update,
}

/// How far the job is, or how the last one ended.
#[derive(Clone)]
pub struct Progress {
    pub job: Job,
    /// The disk's name and model.
    pub disk: String,
    pub model: String,
    /// What it is doing now.
    pub step: &'static str,
    /// Bytes, of about how many.
    pub done: u64,
    pub total: u64,
    /// How it ended: what to tell the user either way.
    pub outcome: Option<Result<String, String>>,
}

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<String> = Mutex::new(String::new());
static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

fn status(s: String) {
    crate::serial_println!("[INSTALL] {}", s);
    *STATE.lock() = s;
}

/// The last thing the installer said ("" before any install).
pub fn state() -> String {
    STATE.lock().clone()
}

/// The job running or the last one that ended (None before any).
pub fn progress() -> Option<Progress> {
    PROGRESS.lock().clone()
}

/// Forget how the last job ended (the window, once it has been read).
pub fn clear_outcome() {
    let mut p = PROGRESS.lock();
    if p.as_ref().is_some_and(|p| p.outcome.is_some()) {
        *p = None;
    }
}

/// Is an install or update under way?
pub fn busy() -> bool {
    RUNNING.load(Ordering::Acquire)
}

/// Stop the job at the next file or piece. An install then leaves a blank
/// disk; an update, one that has to be updated again.
pub fn cancel() {
    if busy() {
        CANCEL.store(true, Ordering::Release);
    }
}

fn step(name: &'static str) {
    if let Some(p) = PROGRESS.lock().as_mut() {
        p.step = name;
    }
}

/// `bytes` more done; Err if the user cancelled.
fn advance(bytes: u64) -> Result<(), String> {
    if let Some(p) = PROGRESS.lock().as_mut() {
        p.done += bytes;
    }
    if CANCEL.load(Ordering::Acquire) {
        return Err(String::from("Cancelled"));
    }
    crate::sched::kthread::yield_if_slice_used(10);
    Ok(())
}

// -----| the disks |-----

/// A disk other than the one VEILOS runs from, for the window's list.
pub struct Target {
    pub disk: Arc<Disk>,
    pub name: String,
    pub model: String,
    /// "SATA", "USB", "NVMe".
    pub bus: &'static str,
    pub bytes: u64,
    /// What is on it, a line each.
    pub contents: Vec<String>,
    /// Whether it can be erased and installed on, or why not.
    pub install: Result<(), String>,
    /// Whether the VEILOS on it can be updated, or why not. None if it
    /// has no VEILOS.
    pub update: Option<Result<(), String>>,
}

pub fn size_text(bytes: u64) -> String {
    if bytes < 1 << 20 {
        return format!("{} KiB", bytes >> 10);
    }
    let (unit, name) = if bytes >= 1 << 40 { (1u64 << 40, "TiB") } else if bytes >= 1 << 30 { (1 << 30, "GiB") } else { (1 << 20, "MiB") };
    let tenths = (bytes as u128 * 10 / unit as u128) as u64;
    if tenths >= 1000 || tenths % 10 == 0 || name == "MiB" {
        format!("{} {}", tenths / 10, name)
    } else {
        format!("{}.{} {}", tenths / 10, tenths % 10, name)
    }
}

/// The disk `/` is on, and the volume's start and sectors, if VEILOS can be
/// copied from it.
fn source() -> Result<(Arc<Disk>, u64), String> {
    let (src, start, _) = crate::fs::block::root_location().ok_or_else(|| String::from("no VEILOS volume at /"))?;
    if src.name == "ram" || crate::fs::block::boot_disks().iter().any(|(_, ramdisk)| *ramdisk) {
        return Err(String::from(
            "This VEILOS runs from a RAM disk, and the boot partition it started from carries that RAM disk: \
             copied, it would make the other disk start from memory too. Start from the disk image \
             (veilos-uefi-disk.img or veilos-bios-disk.img) instead.",
        ));
    }
    if crate::sys::update::on_trial() {
        return Err(String::from("This VEILOS was just updated and hasn't proved itself yet. Try again in a minute."));
    }
    Ok((src, start))
}

/// Why VEILOS can't be installed or updated from here at all, if it can't.
pub fn source_problem() -> Option<String> {
    let check = || -> Result<(), String> {
        let (src, start) = source()?;
        Table::read(&src).and_then(|t| t.layout(&src, start).map(|_| ()))
            .map_err(|e| format!("The disk VEILOS runs from can't be copied: {}.", e))
    };
    check().err()
}

/// Is `disk` the one VEILOS is running from (`/` is on it)?
fn in_use(disk: &Disk) -> Option<String> {
    if disk.name == "ram" {
        return Some(String::from("it is the RAM disk VEILOS started with"));
    }
    if crate::fs::block::root_location().is_some_and(|(d, _, _)| d.name == disk.name) {
        return Some(String::from("VEILOS is running from it"));
    }
    None
}

/// Why `disk` mustn't be erased although `/` isn't on it: it held the running
/// kernel at start. When two disks carry the same build, nothing says which
/// one the firmware started (block.rs's choose_root guesses). Updating it is
/// fine, and needed: an update that stopped halfway leaves it like this.
fn same_build(disk: &Disk) -> Option<String> {
    if crate::fs::block::boot_disks().iter().any(|(d, _)| *d == disk.name) {
        return Some(format!(
            "{} can't be erased: it holds the same build of VEILOS that is running, so this PC may have started from it",
            disk.name.to_ascii_uppercase()
        ));
    }
    None
}

/// Err if something is using what is mounted from `disk`: writing is on for
/// it (VOLUME ... WRITE ON), or a program has files open there.
fn idle(disk: &Disk) -> Result<(), String> {
    let vfs = &crate::fs::vfs::VFS;
    let ours = format!("/mnt/{}p", disk.name);
    let paths = vfs.mount_points().into_iter()
        .filter(|p| p.strip_prefix(&ours).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())));
    for mount in paths.filter_map(|p| vfs.mount_at(&p)) {
        if !mount.is_read_only() {
            return Err(format!(
                "{} is in use: writing is turned on for {} (VOLUME {} WRITE OFF in the terminal ends that)",
                disk.name.to_ascii_uppercase(), mount.path, mount.path
            ));
        }
        // The mount table's, this one, and each file open on it.
        if Arc::strong_count(&mount) > 2 {
            return Err(format!("{} is in use: a program has files open on {}. Close it first", disk.name.to_ascii_uppercase(), mount.path));
        }
    }
    Ok(())
}

/// The disks VEILOS isn't running from.
pub fn disks() -> Vec<Target> {
    let src = source().ok();
    let from = src.as_ref().and_then(|(d, start)| Table::read(d).ok().map(|t| (t, *start, d)));
    let mut out = Vec::new();
    for disk in crate::fs::block::disks() {
        if in_use(&disk).is_some() || !disk.present() {
            continue;
        }
        let (install, update) = match &from {
            Some((table, start, src)) => (
                Plan::new(src, table, *start, &disk).and_then(|_| idle(&disk)).and_then(|_| same_build(&disk).map_or(Ok(()), Err)),
                find_volume(&disk).map(|_| Update::new(src, *start, &disk).and_then(|_| idle(&disk))),
            ),
            None => (Err(String::from("VEILOS can't be copied from the disk it runs from")), None),
        };
        out.push(Target {
            name: disk.name.to_ascii_uppercase(),
            model: crate::sys::disk_info::model(&disk.name),
            bus: crate::sys::disk_info::bus(&disk.name),
            bytes: disk.sectors * SECTOR as u64,
            contents: contents(&disk),
            install,
            update,
            disk,
        });
    }
    out
}

/// The disks left out of `disks`, and why: "D0: VEILOS is running from it".
pub fn left_out() -> Vec<String> {
    crate::fs::block::disks().iter()
        .filter_map(|d| in_use(d).map(|why| format!("{}: {}", d.name.to_ascii_uppercase(), why)))
        .collect()
}

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// GPT partition types worth naming.
const GPT_TYPES: [([u8; 16], &str); 8] = [
    (guid(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]), "EFI system partition"),
    (guid(0xE3C9E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]), "Microsoft reserved"),
    (guid(0xDE94BBA4, 0x06D1, 0x4D40, [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]), "Windows recovery"),
    (guid(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]), "Data partition"),
    (guid(0x0FC63DAF, 0x8483, 0x4772, [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]), "Linux"),
    (guid(0x0657FD6D, 0xA4AB, 0x43C4, [0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F, 0x4F]), "Linux swap"),
    (guid(0x7C3457EF, 0x0000, 0x11AA, [0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC]), "Apple APFS"),
    (guid(0x700EFA60, 0x219D, 0x4B2F, [0x9F, 0x39, 0xB2, 0xEA, 0x24, 0xD5, 0x64, 0x42]), "VEILOS"),
];

/// What is on `disk`, for people: "Windows (NTFS), 118 GiB".
fn contents(disk: &Disk) -> Vec<String> {
    // The filesystem block.rs mounted there, and whose it looks like.
    let volumes = crate::fs::vfs::VFS.volumes();
    let mounted = |n: usize| -> Option<String> {
        let at = format!("/mnt/{}p{}", disk.name, n);
        let fs = volumes.iter().find(|v| v.path == at)?.fs;
        let has = |p: &str| crate::fs::vfs::VFS.stat(&format!("{}{}", at, p)).is_some();
        let whose = if has("/VEILOS.VOL") {
            "VEILOS"
        } else if has("/Windows/System32") {
            "Windows"
        } else if has("/kernel-x86_64") {
            "VEILOS boot files"
        } else if has("/EFI") {
            "EFI system partition"
        } else {
            "Files"
        };
        Some(format!("{} ({})", whose, fs))
    };
    let mut first = [0u8; SECTOR];
    if !disk.read(0, &mut first) {
        return vec![String::from("It can't be read")];
    }
    let table = match Table::read(disk) {
        Ok(t) => t,
        Err(_) => {
            return vec![mounted(0).unwrap_or_else(|| {
                String::from(if first.iter().all(|&b| b == 0) { "Empty: no partitions" } else { "Something VEILOS can't read" })
            })];
        }
    };
    let mut out = Vec::new();
    // Counted as block.rs's read_partitions does, which numbers the mounts:
    // it leaves out MBR extended partitions.
    let mut n = 0;
    for p in &table.parts {
        let extended = table.gpt.is_none() && matches!(p.kind[0], 0x05 | 0x0F | 0x85);
        let known = if extended { None } else { mounted(n) };
        if !extended {
            n += 1;
        }
        let what = known.unwrap_or_else(|| {
            if table.gpt.is_some() {
                String::from(GPT_TYPES.iter().find(|(g, _)| *g == p.kind).map_or("Unknown partition", |t| t.1))
            } else {
                match p.kind[0] {
                    0x05 | 0x0F | 0x85 => String::from("Extended partition (may hold more)"),
                    0x07 => String::from("NTFS or exFAT partition"),
                    0x82 => String::from("Linux swap"),
                    0x83 => String::from("Linux"),
                    MBR_STAGE2 => String::from("VEILOS bootloader"),
                    t => format!("Partition of type {:#04x}", t),
                }
            }
        });
        out.push(format!("{}, {}", what, size_text((p.last + 1 - p.first) * SECTOR as u64)));
    }
    if out.is_empty() {
        // A filesystem over the whole disk (a stick) has no table either:
        // its boot sector's place for one is empty.
        out.push(mounted(0).unwrap_or_else(|| {
            let bare = table.gpt.is_some() || first[..MBR_TABLE].iter().all(|&b| b == 0);
            String::from(if bare { "Empty: no partitions" } else { "Something VEILOS can't read" })
        }));
    }
    out
}

fn lines(only_veilos: bool) -> Vec<String> {
    let mut out = Vec::new();
    for t in disks() {
        if only_veilos && t.update.is_none() {
            continue;
        }
        let model = if t.model.is_empty() { String::from(t.bus) } else { format!("{} ({})", t.model, t.bus) };
        out.push(format!("  {}: {}, {}", t.name, size_text(t.bytes), model));
        out.extend(t.contents.iter().map(|c| format!("      {}", c)));
        let problem = if only_veilos { t.update.and_then(|u| u.err()) } else { t.install.err() };
        // In lines the terminal has room for.
        let mut line = String::from("      Not possible:");
        for word in problem.iter().flat_map(|p| p.split_whitespace()) {
            if line.len() + 1 + word.len() > 58 {
                out.push(core::mem::replace(&mut line, String::from("       ")));
            }
            line.push(' ');
            line.push_str(word);
        }
        if problem.is_some() {
            out.push(line);
        }
    }
    out
}

/// Disks the system could be installed on, for the terminal: every disk
/// VEILOS isn't running from, with what is on it now.
pub fn targets() -> Vec<String> {
    lines(false)
}

/// Disks UPDATE could upgrade: those of `targets` with a VEILOS on them.
pub fn update_targets() -> Vec<String> {
    lines(true)
}

fn find_disk(name: &str) -> Result<Arc<Disk>, String> {
    crate::fs::block::disks()
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(name) && d.present())
        .ok_or_else(|| format!("There is no disk {}", name))
}

/// Start installing onto disk `target` (a name from `disks`), erasing it.
/// Checks what it can first; the copy itself runs on its own thread.
/// Callers check that the user may (AdminTask).
pub fn start(target: &str) -> Result<(), String> {
    let (src, root_start) = source()?;
    let dst = find_disk(target)?;
    if let Some(why) = in_use(&dst) {
        return Err(format!("{} can't be erased: {}", dst.name.to_ascii_uppercase(), why));
    }
    if let Some(why) = same_build(&dst) {
        return Err(why);
    }
    idle(&dst)?;
    let plan = Plan::new(&src, &Table::read(&src)?, root_start, &dst)?;
    launch(Job::Install, src, dst, move |src, dst, touched| plan.run(src, dst, touched))
}

/// Start updating the VEILOS installed on disk `target` from the running
/// one, keeping its users and data. Checks what it can first; the copy runs
/// on its own thread. Callers check that the user may (AdminTask).
pub fn start_update(target: &str) -> Result<(), String> {
    let (src, root_start) = source()?;
    let dst = find_disk(target)?;
    if Arc::ptr_eq(&src, &dst) {
        return Err(String::from("that is the disk VEILOS is running from"));
    }
    idle(&dst)?;
    let plan = Update::new(&src, root_start, &dst)?;
    launch(Job::Update, src, dst, move |src, dst, touched| plan.run(src, dst, touched))
}

/// Run a job on a thread of its own, and say how it ended. `work` sets its
/// last argument just before it first changes the target.
fn launch(
    job: Job,
    src: Arc<Disk>,
    dst: Arc<Disk>,
    work: impl FnOnce(&Arc<Disk>, &Arc<Disk>, &mut bool) -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return Err(String::from("an install or update is already running"));
    }
    CANCEL.store(false, Ordering::Release);
    *PROGRESS.lock() = Some(Progress {
        job,
        disk: dst.name.to_ascii_uppercase(),
        model: crate::sys::disk_info::model(&dst.name),
        step: "Checking the disks",
        done: 0,
        total: 0,
        outcome: None,
    });
    status(match job {
        Job::Install => format!("starting: {} onto {}", src.name, dst.name),
        Job::Update => format!("starting: updating {} from {}", dst.name, src.name),
    });
    // The last application processor, if there is one, so the desktop's CPU
    // keeps drawing (as file_ops.rs does for copies).
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    let cpu = if online == 0 { 0 } else { 63 - online.leading_zeros() as usize };
    crate::sched::kthread::spawn_on(cpu, "install", move || {
        let mut touched = false;
        let result = work(&src, &dst, &mut touched);
        dst.set_install_window(false);
        let name = dst.name.to_ascii_uppercase();
        let outcome = result.map_err(|e| match (job, touched) {
            (_, false) => format!("{}. Nothing on {} was changed.", e, name),
            (Job::Install, true) => format!(
                "{}. {} has been erased and VEILOS isn't on it: it won't start. \
                 Install again to use it, or pick another disk.", e, name),
            (Job::Update, true) => format!(
                "{}. {} is only partly updated and may not start until an update of it finishes: \
                 update it again. Its users, home folders and settings are still there.", e, name),
        });
        status(match &outcome {
            Ok(m) => format!("DONE: {}", m),
            Err(e) => format!("FAILED: {}", e),
        });
        if let Some(p) = PROGRESS.lock().as_mut() {
            p.outcome = Some(outcome);
        }
        RUNNING.store(false, Ordering::Release);
    });
    Ok(())
}

// -----| partition tables |-----

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// A partition: its entry's index, its type (a GUID, or an MBR type byte
/// first), and its first and last sectors.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Part {
    index: usize,
    kind: [u8; 16],
    first: u64,
    last: u64,
}

/// A disk's partition table: sector 0, and the GPT if it has one.
struct Table {
    sector0: [u8; SECTOR],
    gpt: Option<Gpt>,
    /// The entries used, in order.
    parts: Vec<Part>,
}

struct Gpt {
    header: [u8; SECTOR],
    entries: Vec<u8>,
    entry_size: usize,
    count: usize,
    entry_sectors: u64,
}

impl Table {
    fn read(disk: &Disk) -> Result<Self, String> {
        let name = disk.name.to_ascii_uppercase();
        let mut sector0 = [0u8; SECTOR];
        if !disk.read(0, &mut sector0) {
            return Err(format!("{} can't be read", name));
        }
        if sector0[510..512] != [0x55, 0xAA] {
            return Err(format!("{} has no partition table", name));
        }
        let mut parts = Vec::new();
        for index in 0..4 {
            let e = &sector0[MBR_TABLE + index * 16..MBR_TABLE + (index + 1) * 16];
            let (first, count) = (u32_at(e, 8) as u64, u32_at(e, 12) as u64);
            if e[4] == 0xEE {
                return Gpt::read(disk).map(|(gpt, parts)| Self { sector0, gpt: Some(gpt), parts });
            }
            if e[4] == 0 {
                continue;
            }
            // A FAT boot sector has code here, not a table (block.rs).
            if e[0] & 0x7F != 0 || first == 0 || count == 0 || first + count > disk.sectors {
                return Err(format!("{} has no partition table", name));
            }
            let mut kind = [0u8; 16];
            kind[0] = e[4];
            parts.push(Part { index, kind, first, last: first + count - 1 });
        }
        Ok(Self { sector0, gpt: None, parts })
    }

    fn kind_name(&self) -> &'static str {
        if self.gpt.is_some() { "UEFI" } else { "BIOS" }
    }

    /// Split into the VEILOS volume's entry (the one starting at
    /// `volume_start`) and the boot partitions (every other), checked: they
    /// must be ones the bootloader starts from, all before the volume.
    fn layout(&self, disk: &Disk, volume_start: u64) -> Result<(Part, Vec<Part>), String> {
        let name = disk.name.to_ascii_uppercase();
        let volume = *self.parts.iter().find(|p| p.first == volume_start)
            .ok_or_else(|| format!("the VEILOS volume of {} isn't in its partition table", name))?;
        let boot: Vec<Part> = self.parts.iter().copied().filter(|p| p.first != volume_start).collect();
        if boot.is_empty() {
            return Err(format!("{} has no boot partition", name));
        }
        if boot.iter().any(|p| p.last >= volume_start) {
            return Err(format!("{} has other partitions after its VEILOS volume", name));
        }
        if self.gpt.is_none() {
            let is = |i: usize, kind: u8| boot.get(i).is_some_and(|p| p.index == i && p.kind[0] == kind);
            if boot.len() != 2 || !is(0, MBR_STAGE2) || !is(1, MBR_FAT32) {
                return Err(format!("{} doesn't have VEILOS's BIOS boot partitions", name));
            }
        }
        Ok((volume, boot))
    }
}

impl Gpt {
    fn read(disk: &Disk) -> Result<(Self, Vec<Part>), String> {
        let name = disk.name.to_ascii_uppercase();
        let bad = |what: &str| format!("the partition table (GPT) of {} {}", name, what);
        let mut header = [0u8; SECTOR];
        if !disk.read(1, &mut header) {
            return Err(bad("can't be read"));
        }
        if &header[0..8] != b"EFI PART" {
            return Err(bad("is missing"));
        }
        let header_size = u32_at(&header, 12) as usize;
        let entries_lba = u64_at(&header, 72);
        let count = u32_at(&header, 80) as usize;
        let entry_size = u32_at(&header, 84) as usize;
        if !(92..=SECTOR).contains(&header_size) || !(128..=SECTOR).contains(&entry_size)
            || SECTOR % entry_size != 0 || count == 0 || count > 1024
        {
            return Err(bad("has a layout VEILOS doesn't know"));
        }
        let entry_sectors = (count * entry_size).div_ceil(SECTOR) as u64;
        let mut entries = vec![0u8; entry_sectors as usize * SECTOR];
        if !disk.read(entries_lba, &mut entries) {
            return Err(bad("can't be read"));
        }
        let mut unsummed = header;
        unsummed[16..20].fill(0);
        if crc32(&unsummed[..header_size]) != u32_at(&header, 16) || crc32(&entries[..count * entry_size]) != u32_at(&header, 88) {
            return Err(bad("is damaged (its checksum is wrong)"));
        }
        let parts = (0..count)
            .filter_map(|index| {
                let e = &entries[index * entry_size..(index + 1) * entry_size];
                let (first, last) = (u64_at(e, 32), u64_at(e, 40));
                let used = e[0..16].iter().any(|&b| b != 0) && last >= first && last < disk.sectors;
                used.then(|| Part { index, kind: e[0..16].try_into().unwrap(), first, last })
            })
            .collect();
        Ok((Self { header, entries, entry_size, count, entry_sectors }, parts))
    }

    fn set_range(&mut self, index: usize, first: u64, last: u64) {
        let e = &mut self.entries[index * self.entry_size..(index + 1) * self.entry_size];
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
    }

    /// Put this table on `dst`, which has `total` sectors: the backup at its
    /// end, then the primary.
    fn write(&self, dst: &Disk, total: u64) -> bool {
        let entries_crc = crc32(&self.entries[..self.count * self.entry_size]);
        let backup_entries = total - 1 - self.entry_sectors;
        let header_size = u32_at(&self.header, 12) as usize;
        let make = |my: u64, other: u64, entries_lba: u64| {
            let mut h = self.header;
            h[24..32].copy_from_slice(&my.to_le_bytes());
            h[32..40].copy_from_slice(&other.to_le_bytes());
            h[48..56].copy_from_slice(&(backup_entries - 1).to_le_bytes());
            h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
            h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
            h[16..20].fill(0);
            let crc = crc32(&h[..header_size]);
            h[16..20].copy_from_slice(&crc.to_le_bytes());
            h
        };
        dst.write_through(backup_entries, &self.entries)
            && dst.write_through(total - 1, &make(total - 1, 1, backup_entries))
            && dst.write_through(2, &self.entries)
            && dst.write_through(1, &make(1, total - 1, 2))
    }
}

/// An MBR entry over sectors `first..=last` (its CHS fields "use the LBA").
fn mbr_entry(active: bool, kind: u8, first: u64, last: u64) -> [u8; 16] {
    let mut e = [0u8; 16];
    e[0] = if active { 0x80 } else { 0 };
    e[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    e[4] = kind;
    e[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    e[8..12].copy_from_slice(&(first as u32).to_le_bytes());
    e[12..16].copy_from_slice(&((last + 1 - first) as u32).to_le_bytes());
    e
}

/// Sector 0 of a BIOS disk: the boot code of `code`, the disk signature
/// `signature`, these boot partitions and this volume. (Should a bootloader's
/// code ever reach the signature's bytes, they stay code.)
fn bios_sector0(code: &[u8; SECTOR], signature: [u8; 6], boot: &[Part], volume: (usize, u64, u64)) -> [u8; SECTOR] {
    let mut s = *code;
    if s[MBR_CODE - 16..MBR_CODE].iter().all(|&b| b == 0) {
        s[MBR_CODE..MBR_TABLE].copy_from_slice(&signature);
    }
    s[MBR_TABLE..510].fill(0);
    let mut put = |index: usize, e: [u8; 16]| s[MBR_TABLE + index * 16..MBR_TABLE + (index + 1) * 16].copy_from_slice(&e);
    for p in boot {
        // Only the first is active: some PCs won't start a disk with more
        // (tools/mkdisk.py).
        put(p.index, mbr_entry(p.index == 0, p.kind[0], p.first, p.last));
    }
    put(volume.0, mbr_entry(false, MBR_FAT32, volume.1, volume.2));
    s[510..512].copy_from_slice(&[0x55, 0xAA]);
    s
}

// -----| copying |-----

fn write_failed(dst: &Disk, sector: u64) -> String {
    format!(
        "Writing to {} failed (sector {}): the disk may be faulty, write-protected or unplugged",
        dst.name.to_ascii_uppercase(), sector
    )
}

/// Copy the boot partitions of `src` to the same places on `dst`, then read
/// them back.
fn copy_boot(src: &Disk, dst: &Disk, boot: &[Part]) -> Result<(), String> {
    step("Copying the bootloader and kernel");
    let mut buf = vec![0u8; CHUNK];
    let mut back = vec![0u8; CHUNK];
    for p in boot {
        let mut lba = p.first;
        while lba <= p.last {
            let n = ((p.last + 1 - lba) as usize).min(CHUNK / SECTOR);
            let (b, r) = (&mut buf[..n * SECTOR], &mut back[..n * SECTOR]);
            if !src.read(lba, b) {
                return Err(format!("Reading {} failed (sector {})", src.name.to_ascii_uppercase(), lba));
            }
            if !dst.write_through(lba, b) {
                return Err(write_failed(dst, lba));
            }
            if !dst.read(lba, r) || r != b {
                return Err(format!(
                    "What was written to {} doesn't read back the same (sector {}): the disk is faulty",
                    dst.name.to_ascii_uppercase(), lba
                ));
            }
            lba += n as u64;
            advance((n * SECTOR) as u64)?;
        }
    }
    crate::sys::update::bootslot::settle_copy(dst).map_err(|e| format!("{}: {}", dst.name.to_ascii_uppercase(), e))
}

fn boot_bytes(boot: &[Part]) -> u64 {
    boot.iter().map(|p| (p.last + 1 - p.first) * SECTOR as u64).sum()
}

/// The target's volume. Writes go straight to the disk (Disk::write_through)
/// so a failed one is reported here and now: through the write-back cache
/// it would only be a line in the log, later.
struct Volume {
    part: Partition,
}

impl BlockDevice for Volume {
    fn read_sectors(&self, lba: u64, count: u32, buffer_virt: u64) -> bool {
        self.part.read_sectors(lba, count, buffer_virt)
    }
    fn write_sectors(&self, lba: u64, count: u32, buffer_virt: u64) -> bool {
        if !lba.checked_add(count as u64).is_some_and(|end| end <= self.part.sectors) {
            return false;
        }
        // SAFETY: as Partition's: the caller's buffer of `count` sectors.
        let buf = unsafe { core::slice::from_raw_parts(buffer_virt as *const u8, count as usize * SECTOR) };
        self.part.disk.write_through(self.part.start + lba, buf)
    }
    fn sync(&self) -> bool {
        self.part.sync()
    }
}

/// One side of a copy.
#[derive(Clone, Copy)]
struct Side<'a> {
    fs: &'a dyn FileSystem,
    dev: &'a dyn BlockDevice,
}

fn reading(path: &str, e: VfsError) -> String {
    format!("Reading {} from the running VEILOS failed ({:?})", path, e)
}

fn writing(disk: &str, path: &str, e: VfsError) -> String {
    match e {
        VfsError::NoSpace => format!("{} is full: {} doesn't fit", disk, path),
        VfsError::WriteError => format!("Writing {} to {} failed: the disk may be faulty, write-protected or unplugged", path, disk),
        VfsError::ReadError => format!("Reading {} back while writing {} failed: the disk may be faulty or unplugged", disk, path),
        e => format!("Writing {} to {} failed ({:?})", path, disk, e),
    }
}

/// Files that are this PC's alone, never copied to another disk: its mesh
/// identity, and the nodes paired with that. Two PCs with one identity can't
/// pair, and each could pass for the other. The new system makes its own.
/// Nor the record of what mesh sync has seen in /mesh: what isn't on the
/// other disk would be taken as deleted there.
pub(crate) fn stays_here(path: &str) -> bool {
    use crate::net::mesh_trust::{NODE_KEY_PATH, PAIRED_PATH};
    let recovery = [BOOT_STATE, DRIVERS_OFF, RECOVERY_DIR];
    // An online update in the making is for this disk's kernel and files.
    let update = [crate::sys::update::DIR];
    [NODE_KEY_PATH, PAIRED_PATH, crate::net::mesh_sync::STATE_PATH].iter().chain(&recovery).chain(&update).any(|p| path.eq_ignore_ascii_case(p))
        // Damaged files kept (security::kept).
        || (path.starts_with("/etc/") && path.ends_with(".bad"))
}

/// Safe boot's files (sys/recovery) stay too: a new disk starts with a clean
/// record, an updated one keeps its own. The boot record of a running system
/// says a start is under way: on another disk, that would count as a start
/// that failed. The drivers turned off are this PC's (`turned_off` tells the
/// user), and the copies of replaced settings files are this disk's history.
const BOOT_STATE: &str = "/etc/boot.state";
const DRIVERS_OFF: &str = "/etc/drivers.off";
const RECOVERY_DIR: &str = "/etc/recovery";

/// What to tell the user about drivers turned off here, which are on again
/// on a new disk ("" if there are none).
fn turned_off(from: Side) -> String {
    let text = from.fs.read_file(from.dev, DRIVERS_OFF).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    // "veilos NAME" or "windows NAME" a line.
    let names: Vec<&str> = text.lines().filter_map(|l| l.trim().split_once(' ')).map(|(_, n)| n.trim()).collect();
    if names.is_empty() {
        return String::new();
    }
    format!(" Drivers turned off here are on again there: {}.", names.join(", "))
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{}", name) } else { format!("{}/{}", dir, name) }
}

/// Bytes `size` bytes of file take in clusters of `cluster`.
fn on_disk(size: u64, cluster: u64) -> u64 {
    size.div_ceil(cluster) * cluster
}

/// What each file counts for in the progress besides its bytes: opening,
/// its directory entry, the FAT.
const PER_FILE: u64 = 16 << 10;

/// What a copy of `dir` and all in it will write: (progress, room it needs
/// beyond what is there), where `mode` and `to` are as for `copy_tree`.
fn measure(from: Side, to: Option<Side>, dir: &str, mode: Mode, updating: bool, cluster: u64) -> Result<(u64, i64), String> {
    let mut sum = (0u64, 0i64);
    for entry in from.fs.list_dir(from.dev, dir).map_err(|e| reading(dir, e))? {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        let child = join(dir, &entry.name);
        if stays_here(&child) || (updating && its_own(&child)) {
            continue;
        }
        let mode = if dir == "/" { mode_for(&entry.name) } else { mode };
        let there = to.and_then(|t| t.fs.stat(t.dev, &child));
        if entry.file_type == FileType::Directory {
            let m = measure(from, to.filter(|_| there.is_some()), &child, mode, updating, cluster)?;
            sum.0 += m.0;
            sum.1 += m.1 + if there.is_some() { 0 } else { cluster as i64 };
        } else if there.is_none() || mode != Mode::MissingOnly {
            sum.0 += entry.size + PER_FILE;
            sum.1 += on_disk(entry.size, cluster) as i64 - there.map_or(0, |s| on_disk(s.size, cluster) as i64);
        }
        advance(0)?;
    }
    Ok(sum)
}

#[derive(Default)]
struct Counts {
    written: u64,
    bytes: u64,
    kept: u64,
    removed: u64,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    /// Write every file, replacing what's there.
    Overwrite,
    /// As Overwrite, and remove files the source doesn't have.
    Replace,
    /// Write only files the target doesn't have: its users' data.
    MissingOnly,
}

/// What UPDATE does with a top-level name of the volume. (On a new, empty
/// volume every mode copies everything.)
pub(crate) fn mode_for(name: &str) -> Mode {
    const KEEP: [&str; 6] = ["etc", "home", "var", "tmp", "net", "config.vsh"];
    const REPLACE: [&str; 2] = ["system", "tests"];
    if KEEP.iter().any(|k| k.eq_ignore_ascii_case(name)) {
        Mode::MissingOnly
    } else if REPLACE.iter().any(|k| k.eq_ignore_ascii_case(name)) {
        Mode::Replace
    } else {
        Mode::Overwrite
    }
}

/// What older versions shipped at the top of the volume, where nothing else
/// is removed (`mode_for`), and this one doesn't: Microsoft's programs, which
/// aren't VEILOS's to give. An update removes them, but only as they were
/// shipped: a file with other contents is one the user put there.
pub(crate) const RETIRED: [(&str, &str); 4] = [
    ("/cmd.exe", "badf4752413cb0cbdc03fb95820ca167f0cdc63b597ccdb5ef43111180e088b0"),
    ("/notepad.exe", "468ffe129c395abf6b21a09efdf261910a95fb98aa982ead73caa7b2b684577e"),
    ("/en-US/cmd.exe.mui", "7042518384366216823d23036dd8cad3e28d95f8ec52dd20affb947c986d70ee"),
    ("/en-US/notepad.exe.mui", "8bb8f7cf5c9402be2c834d6519f4d605aa1116c588c08c44d5d5384ce657b4c4"),
];

/// Remove from `to` the RETIRED files `from` doesn't have.
fn remove_retired(from: Side, to: Side, disk: &str, n: &mut Counts) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    for (path, hash) in RETIRED {
        if from.fs.stat(from.dev, path).is_some() || to.fs.stat(to.dev, path).is_none() {
            continue;
        }
        let data = to.fs.read_file(to.dev, path).map_err(|e| writing(disk, path, e))?;
        if crate::sys::update::hex(&Sha256::digest(&data)) == hash {
            to.fs.delete_file(to.dev, path).map_err(|e| writing(disk, path, e))?;
            n.removed += 1;
        }
    }
    Ok(())
}

/// The accounts and who owns what, with their copies: never taken from this
/// disk by UPDATE, even where the target has none. It may have lost them, or
/// have them as an older build wrote them; its own next start sees to that.
pub(crate) fn its_own(path: &str) -> bool {
    [crate::security::users::USERS_FILE, crate::security::access::OWNERS_FILE].iter()
        .any(|k| k.path.eq_ignore_ascii_case(path) || k.copy.eq_ignore_ascii_case(path))
}

/// Files bigger than this are copied in pieces: a whole one may not fit in
/// the kernel's memory (a browser's main DLL is some 300 MB).
const IN_PIECES: u64 = 16 << 20;

/// Copy the big file `path` in pieces of CHUNK: its bytes, or None if it has
/// gone. One that is there already is replaced by a finished copy; only when
/// there's no room for both is it written over.
fn copy_big(from: Side, to: Side, disk: &str, path: &str) -> Result<Option<u64>, String> {
    if to.fs.stat(to.dev, path).is_none() {
        return copy_pieces(from, to, disk, path, path);
    }
    let part = format!("{}.part", path);
    let replace = |e| writing(disk, path, e);
    match copy_pieces(from, to, disk, path, &part) {
        Ok(Some(n)) => {
            to.fs.delete_file(to.dev, path).map_err(replace)?;
            to.fs.rename(to.dev, &part, path).map_err(replace)?;
            Ok(Some(n))
        }
        other => {
            let _ = to.fs.delete_file(to.dev, &part);
            match other {
                Err(e) if e == writing(disk, &part, VfsError::NoSpace) => copy_pieces(from, to, disk, path, path),
                other => other,
            }
        }
    }
}

fn copy_pieces(from: Side, to: Side, disk: &str, path: &str, onto: &str) -> Result<Option<u64>, String> {
    let mut src = match from.fs.open_file(from.dev, path) {
        Ok(f) => f,
        Err(VfsError::FileNotFound) => return Ok(None),
        Err(e) => return Err(reading(path, e)),
    };
    let failed = |e| writing(disk, onto, e);
    to.fs.write_file(to.dev, onto, &[]).map_err(failed)?;
    let mut dst = to.fs.open_file(to.dev, onto).map_err(failed)?;
    // As long as it is now, if it's being added to.
    let size = from.fs.size(from.dev, &mut src);
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0;
    while done < size {
        let want = (size - done).min(CHUNK as u64) as usize;
        let n = from.fs.read_at(from.dev, &mut src, done, &mut buf[..want]).map_err(|e| reading(path, e))?;
        if n == 0 {
            break;
        }
        to.fs.write_at(to.dev, &mut dst, done, &buf[..n]).map_err(failed)?;
        done += n as u64;
        advance(n as u64)?;
    }
    to.fs.sync(to.dev, &mut dst).map_err(failed)?;
    Ok(Some(done))
}

/// Copy directory `dir` of `from`, and everything in it, onto `to` (on the
/// disk called `disk`).
fn copy_tree(from: Side, to: Side, disk: &str, dir: &str, mode: Mode, updating: bool, n: &mut Counts) -> Result<(), String> {
    let mut names = Vec::new();
    for entry in from.fs.list_dir(from.dev, dir).map_err(|e| reading(dir, e))? {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        names.push(entry.name.to_ascii_lowercase());
        let child = join(dir, &entry.name);
        if stays_here(&child) || (updating && its_own(&child)) {
            continue;
        }
        let mode = if dir == "/" { mode_for(&entry.name) } else { mode };
        if entry.file_type == FileType::Directory {
            to.fs.create_dir(to.dev, &child).map_err(|e| writing(disk, &child, e))?;
            copy_tree(from, to, disk, &child, mode, updating, n)?;
            continue;
        }
        if mode == Mode::MissingOnly && to.fs.stat(to.dev, &child).is_some() {
            n.kept += 1;
            continue;
        }
        // The system is running: a log or temporary file can go between the
        // listing and here.
        let (bytes, counted) = if entry.size > IN_PIECES {
            match copy_big(from, to, disk, &child)? {
                Some(bytes) => (bytes, bytes),
                None => continue,
            }
        } else {
            let data = match from.fs.read_file(from.dev, &child) {
                Ok(d) => d,
                Err(VfsError::FileNotFound) => continue,
                Err(e) => return Err(reading(&child, e)),
            };
            to.fs.write_file(to.dev, &child, &data).map_err(|e| writing(disk, &child, e))?;
            (data.len() as u64, 0)
        };
        n.written += 1;
        n.bytes += bytes;
        if n.written % 50 == 0 {
            status(format!("copying files: {} ({} MiB)", n.written, n.bytes >> 20));
        }
        advance(bytes - counted + PER_FILE)?;
    }
    if mode == Mode::Replace && dir != "/" {
        // Files of the old build the new one doesn't ship.
        for entry in to.fs.list_dir(to.dev, dir).map_err(|e| writing(disk, dir, e))? {
            if entry.file_type != FileType::File || names.contains(&entry.name.to_ascii_lowercase()) {
                continue;
            }
            let child = join(dir, &entry.name);
            to.fs.delete_file(to.dev, &child).map_err(|e| writing(disk, &child, e))?;
            n.removed += 1;
        }
    }
    Ok(())
}

/// Stop using what is mounted from `dst` and let writes reach it.
fn take_over(dst: &Disk) {
    let gone = crate::fs::vfs::VFS.unmount_disk(&dst.name);
    if gone > 0 {
        status(format!("unmounted {} filesystem(s) of {}", gone, dst.name));
    }
    dst.set_install_window(true);
}

/// Close the volume as a shutdown does: complete, its journal empty, and
/// marked clean, so the first start from it has nothing to check.
fn close(fs: &dyn FileSystem, volume: &Volume) -> Result<(), String> {
    fs.settle(volume).map_err(|e| {
        format!("The VEILOS volume on {} couldn't be closed ({:?}): the disk may be faulty or unplugged",
            volume.part.disk.name.to_ascii_uppercase(), e)
    })
}

/// Everything written to `dst` out of its own cache too.
fn finish(dst: &Disk) -> Result<(), String> {
    if dst.sync() {
        Ok(())
    } else {
        Err(format!("{} didn't confirm that everything was written: it may be faulty or unplugged", dst.name.to_ascii_uppercase()))
    }
}

fn set_total(total: u64) {
    if let Some(p) = PROGRESS.lock().as_mut() {
        p.total = total;
        p.done = 0;
    }
}

// -----| INSTALL |-----

/// What goes where, worked out (and checked) before anything is written.
struct Plan {
    sector0: [u8; SECTOR],
    gpt: Option<Gpt>,
    /// Copied to the same places on the target.
    boot: Vec<Part>,
    /// The new volume: its entry in the table, where it starts and how many
    /// sectors.
    volume_index: usize,
    vol_start: u64,
    vol_sectors: u64,
}

impl Plan {
    fn new(src: &Disk, table: &Table, root_start: u64, dst: &Disk) -> Result<Self, String> {
        let (volume, boot) = table.layout(src, root_start)?;
        let total = dst.sectors;
        let too_small = || format!(
            "{} is too small: VEILOS needs {} or more",
            dst.name.to_ascii_uppercase(), size_text(MIN_VOLUME + (128 << 20))
        );
        // The first sector the volume can't use: the GPT's backup, or what
        // an MBR entry can't reach.
        let end = match &table.gpt {
            Some(g) => total.checked_sub(1 + g.entry_sectors).ok_or_else(too_small)?,
            None => total.min(u32::MAX as u64),
        };
        let boot_end = boot.iter().map(|p| p.last + 1).max().unwrap_or(0).next_multiple_of(2048);
        let sectors_from = |start: u64| end.saturating_sub(start).min(u32::MAX as u64) & !7;
        let enough = |start: u64| sectors_from(start) * SECTOR as u64 >= MIN_VOLUME;
        let vol_start = if enough(BOOT_ROOM.max(boot_end)) { BOOT_ROOM.max(boot_end) } else { boot_end };
        if !enough(vol_start) {
            return Err(too_small());
        }
        Ok(Self {
            sector0: table.sector0,
            gpt: table.gpt.as_ref().map(|g| Gpt { entries: g.entries.clone(), ..*g }),
            boot,
            volume_index: volume.index,
            vol_start,
            vol_sectors: sectors_from(vol_start),
        })
    }

    fn run(&self, src: &Arc<Disk>, dst: &Arc<Disk>, touched: &mut bool) -> Result<String, String> {
        let name = dst.name.to_ascii_uppercase();
        let root = crate::fs::vfs::VFS.root_mount().ok_or_else(|| String::from("Nothing is mounted at /"))?;
        let from = Side { fs: &*root.fs, dev: &*root.device };
        let room = fat32_room(self.vol_sectors);
        let (work, need) = measure(from, None, "/", Mode::Overwrite, false, room.1)?;
        if need as u64 > room.0 {
            return Err(format!(
                "{} is too small: the files of this VEILOS take {}, and it has room for {}",
                name, size_text(need as u64), size_text(room.0)
            ));
        }
        set_total(boot_bytes(&self.boot) + work);

        // 1. No partition table, until the end.
        step("Erasing the disk");
        take_over(dst);
        // Alone first: a write-protected disk is found out here, unchanged.
        if !dst.write_through(0, &[0u8; SECTOR]) {
            return Err(write_failed(dst, 0));
        }
        *touched = true;
        self.erase_tables(dst)?;

        // 2. The boot partitions, as they are.
        copy_boot(src, dst, &self.boot)?;
        status(format!("copied the boot partitions ({})", size_text(boot_bytes(&self.boot))));

        // 3. A new FAT32 volume, then every file of `/` onto it.
        step("Making the VEILOS volume");
        format_fat32(dst, self.vol_start, self.vol_sectors)?;
        status(format!("made a {} FAT32 volume", size_text(self.vol_sectors * SECTOR as u64)));
        let volume = Volume { part: Partition { disk: dst.clone(), start: self.vol_start, sectors: self.vol_sectors } };
        let (fs, _) = crate::fs::fat::detect(&volume.part)
            .ok_or_else(|| format!("The new volume on {} doesn't read back: the disk may be faulty", name))?;
        step("Copying VEILOS, its users and settings");
        let mut n = Counts::default();
        copy_tree(from, Side { fs: &*fs, dev: &volume }, &name, "/", Mode::Overwrite, false, &mut n)?;
        close(&*fs, &volume)?;
        finish(dst)?;
        status(format!("copied {} files ({} MiB)", n.written, n.bytes >> 20));

        // 4. The partition table, last.
        step("Writing the partition table");
        if let Err(e) = self.write_table(dst) {
            // Half a table is worse than none.
            let _ = self.erase_tables(dst);
            return Err(e);
        }
        Ok(format!(
            "VEILOS is on {} ({} volume, {} files). Remove the disk or USB stick you started from, then restart. \
             If the PC doesn't start VEILOS, choose {} in its boot menu ({}).{}",
            name,
            size_text(self.vol_sectors * SECTOR as u64),
            n.written,
            name_or(&crate::sys::disk_info::model(&dst.name), "the disk"),
            if self.gpt.is_some() { "UEFI" } else { "BIOS, or \"legacy\"" },
            turned_off(from),
        ))
    }

    /// Zero where partition tables live: both ends of the disk.
    fn erase_tables(&self, dst: &Disk) -> Result<(), String> {
        let zeros = [0u8; 34 * SECTOR];
        for lba in [0, dst.sectors - 34] {
            if !dst.write_through(lba, &zeros) {
                return Err(write_failed(dst, lba));
            }
        }
        Ok(())
    }

    fn write_table(&self, dst: &Disk) -> Result<(), String> {
        let total = dst.sectors;
        let vol_last = self.vol_start + self.vol_sectors - 1;
        let failed = || format!("Writing the partition table of {} failed: the disk may be faulty or unplugged", dst.name.to_ascii_uppercase());
        let sector0 = match &self.gpt {
            Some(gpt) => {
                let mut new = Gpt { entries: gpt.entries.clone(), ..*gpt };
                new.header[56..72].copy_from_slice(&new_guid());
                for e in new.entries[..new.count * new.entry_size].chunks_mut(new.entry_size) {
                    if e[0..16].iter().any(|&b| b != 0) {
                        e[16..32].copy_from_slice(&new_guid());
                    }
                }
                new.set_range(self.volume_index, self.vol_start, vol_last);
                if !new.write(dst, total) {
                    return Err(failed());
                }
                // The protective MBR: one entry over the whole disk.
                let mut s = self.sector0;
                s[MBR_TABLE..510].fill(0);
                let e = &mut s[MBR_TABLE..MBR_TABLE + 16];
                e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
                e[4] = 0xEE;
                e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
                e[8..12].copy_from_slice(&1u32.to_le_bytes());
                e[12..16].copy_from_slice(&((total - 1).min(0xFFFF_FFFF) as u32).to_le_bytes());
                s
            }
            None => {
                let mut signature = [0u8; 6];
                crate::security::entropy::fill(&mut signature[..4]);
                bios_sector0(&self.sector0, signature, &self.boot, (self.volume_index, self.vol_start, vol_last))
            }
        };
        if !dst.write_through(0, &sector0) {
            return Err(failed());
        }
        finish(dst)?;
        // What the firmware will read: ours, with the volume where it is.
        let back = Table::read(dst)?;
        let (volume, boot) = back.layout(dst, self.vol_start)?;
        if volume.last != vol_last || boot != self.boot {
            return Err(failed());
        }
        status(String::from("wrote the partition table"));
        Ok(())
    }
}

fn name_or<'a>(model: &'a str, otherwise: &'a str) -> &'a str {
    if model.is_empty() { otherwise } else { model }
}

// -----| UPDATE |-----

/// The VEILOS volume of `disk`: the partition whose filesystem carries the
/// marker, its first sector and the filesystem's name.
fn find_volume(disk: &Arc<Disk>) -> Option<(Part, &'static str)> {
    let table = Table::read(disk).ok()?;
    table.parts.iter().find_map(|p| {
        let part = Partition { disk: disk.clone(), start: p.first, sectors: p.last - p.first + 1 };
        crate::fs::block::open_veilos_volume(&part).map(|(_, fs)| (*p, fs))
    })
}

/// What UPDATE does, worked out (and checked) before anything is written.
struct Update {
    /// The running disk's boot partitions, and the same ones of the target
    /// now (which may be smaller or start elsewhere).
    boot: Vec<Part>,
    old_boot: Vec<Part>,
    sector0: [u8; SECTOR],
    /// The target's table and VEILOS volume.
    table: Table,
    volume: Part,
}

impl Update {
    fn new(src: &Disk, root_start: u64, dst: &Arc<Disk>) -> Result<Self, String> {
        let name = dst.name.to_ascii_uppercase();
        let from = Table::read(src)?;
        let (_, boot) = from.layout(src, root_start)?;
        let table = Table::read(dst).map_err(|e| format!("{}, so there is no VEILOS on it to update", e))?;
        let (volume, fs_name) = find_volume(dst).ok_or_else(|| format!("{} has no VEILOS on it to update", name))?;
        if !fs_name.starts_with("FAT") {
            return Err(format!("the VEILOS volume of {} is {}, which VEILOS can't write", name, fs_name));
        }
        if from.gpt.is_some() != table.gpt.is_some() {
            return Err(format!(
                "{} starts by {}, and the VEILOS running now was started by {}: only the same kind can update it. \
                 Start this PC from a {} VEILOS disk to update {}",
                name, table.kind_name(), from.kind_name(), table.kind_name(), name
            ));
        }
        let (_, old_boot) = table.layout(dst, volume.first)?;
        let kinds = |b: &[Part]| b.iter().map(|p| p.kind).collect::<Vec<_>>();
        if kinds(&old_boot) != kinds(&boot) {
            return Err(format!("the boot partitions of {} aren't the ones this VEILOS has, so it can't replace them", name));
        }
        let end = boot.iter().map(|p| p.last + 1).max().unwrap_or(0);
        if end > volume.first {
            return Err(format!(
                "the boot files of this build need {} at the start of the disk, and {} has {} before its VEILOS volume. \
                 It can only be installed again (which erases it)",
                size_text(end * SECTOR as u64), name, size_text(volume.first * SECTOR as u64)
            ));
        }
        Ok(Self { boot, old_boot, sector0: from.sector0, table, volume })
    }

    fn run(&self, src: &Arc<Disk>, dst: &Arc<Disk>, touched: &mut bool) -> Result<String, String> {
        let name = dst.name.to_ascii_uppercase();
        let root = crate::fs::vfs::VFS.root_mount().ok_or_else(|| String::from("Nothing is mounted at /"))?;
        let from = Side { fs: &*root.fs, dev: &*root.device };
        let volume = Volume { part: Partition {
            disk: dst.clone(), start: self.volume.first, sectors: self.volume.last + 1 - self.volume.first,
        } };
        let (fs, _) = crate::fs::block::open_veilos_volume(&volume.part)
            .ok_or_else(|| format!("The VEILOS volume of {} no longer reads as one", name))?;
        let to = Side { fs: &*fs, dev: &volume };
        let mut bpb = [0u8; SECTOR];
        if !dst.read(self.volume.first, &mut bpb) {
            return Err(format!("{} can't be read", name));
        }
        let (work, need) = measure(from, Some(to), "/", Mode::Overwrite, true, (bpb[13].max(1) as usize * SECTOR) as u64)?;
        if let Some(free) = fs.free_bytes(&volume).filter(|&f| need > f as i64) {
            return Err(format!("{} has {} free, and the update needs {}", name, size_text(free), size_text(need as u64)));
        }
        set_total(boot_bytes(&self.boot) + work);

        // 1. The new bootloader and kernel, and the table if they moved.
        *touched = true;
        take_over(dst);
        copy_boot(src, dst, &self.boot)?;
        self.fix_table(dst)?;
        status(format!("rewrote the boot partitions ({})", size_text(boot_bytes(&self.boot))));

        // 2. The system's files onto its volume, keeping its people's.
        step("Updating the system files");
        let mut n = Counts::default();
        let copied = copy_tree(from, to, &name, "/", Mode::Overwrite, true, &mut n)
            .and_then(|()| remove_retired(from, to, &name, &mut n));
        // Closed even if that stopped: its users' files are on it.
        let closed = close(&*fs, &volume);
        copied.and(closed)?;
        finish(dst)?;
        Ok(format!(
            "The VEILOS on {} is updated: {} of boot files and {} files ({} MiB) written, {} files of its users and settings kept, \
             {} old ones removed. Start from {} to use it.",
            name, size_text(boot_bytes(&self.boot)), n.written, n.bytes >> 20, n.kept, n.removed, name
        ))
    }

    /// The target's table, where the new boot partitions aren't where the
    /// old ones were; and on a BIOS disk the boot code in sector 0.
    fn fix_table(&self, dst: &Disk) -> Result<(), String> {
        let ok = match &self.table.gpt {
            Some(gpt) => {
                let same = |a: &Part, b: &Part| (a.first, a.last) == (b.first, b.last);
                if self.boot.iter().zip(&self.old_boot).all(|(a, b)| same(a, b)) {
                    return Ok(());
                }
                let mut new = Gpt { entries: gpt.entries.clone(), ..*gpt };
                for (from, to) in self.boot.iter().zip(&self.old_boot) {
                    new.set_range(to.index, from.first, from.last);
                }
                new.write(dst, dst.sectors)
            }
            None => {
                let mut signature = [0u8; 6];
                signature.copy_from_slice(&self.table.sector0[MBR_CODE..MBR_TABLE]);
                let s = bios_sector0(&self.sector0, signature, &self.boot, (self.volume.index, self.volume.first, self.volume.last));
                dst.write_through(0, &s)
            }
        };
        if !ok {
            return Err(format!("Writing the partition table of {} failed: the disk may be faulty or unplugged", dst.name.to_ascii_uppercase()));
        }
        status(String::from("corrected the partition table"));
        Ok(())
    }
}

// -----| a new FAT32 volume |-----

/// Sectors a cluster for a FAT32 volume of `sectors` (as tools/mkdisk.py and
/// Windows choose).
fn cluster_sectors(sectors: u64) -> u64 {
    match sectors * SECTOR as u64 {
        b if b <= 8 << 30 => 8,
        b if b <= 16 << 30 => 16,
        b if b <= 32 << 30 => 32,
        _ => 64,
    }
}

/// (bytes for files, bytes a cluster) of a new volume of `sectors`.
fn fat32_room(sectors: u64) -> (u64, u64) {
    let spc = cluster_sectors(sectors);
    let spf = (sectors / spc + 2) * 4 / SECTOR as u64 + 1;
    let journal = (crate::fs::journal::MAX_SECTORS as u64).next_multiple_of(spc);
    (((sectors - 32 - 2 * spf) / spc * spc - journal) * SECTOR as u64, spc * SECTOR as u64)
}

/// An empty FAT32 filesystem on `sectors` sectors at `start` of `disk`, laid
/// out as tools/mkdisk.py does (and Windows, for the cluster sizes).
fn format_fat32(disk: &Disk, start: u64, sectors: u64) -> Result<(), String> {
    const RESERVED: u64 = 32;
    const FATS: u64 = 2;
    let spc = cluster_sectors(sectors);
    let clusters_guess = sectors / spc;
    let spf = (clusters_guess + 2) * 4 / SECTOR as u64 + 1;
    let data_start = RESERVED + FATS * spf;
    let clusters = (sectors - data_start) / spc;
    if clusters < 65525 {
        return Err(String::from("volume too small for FAT32"));
    }

    // Zero the reserved sectors, both FATs and the root directory cluster.
    let zeros = vec![0u8; CHUNK];
    let mut lba = 0;
    let end = data_start + spc;
    while lba < end {
        let n = (end - lba).min((CHUNK / SECTOR) as u64);
        if !disk.write_through(start + lba, &zeros[..n as usize * SECTOR]) {
            return Err(write_failed(disk, start + lba));
        }
        lba += n;
        advance(0)?;
    }

    // The first FAT sector of each FAT: media, end-of-chain, and the root
    // directory (cluster 2) as a one-cluster chain.
    let mut fat0 = [0u8; SECTOR];
    fat0[0..4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
    fat0[4..8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    fat0[8..12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());

    let mut boot = [0u8; SECTOR];
    boot[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    boot[3..11].copy_from_slice(b"VEILOS  ");
    boot[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    boot[13] = spc as u8;
    boot[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
    boot[16] = FATS as u8;
    boot[21] = 0xF8;
    boot[24..26].copy_from_slice(&63u16.to_le_bytes());
    boot[26..28].copy_from_slice(&255u16.to_le_bytes());
    boot[28..32].copy_from_slice(&(start.min(0xFFFF_FFFF) as u32).to_le_bytes());
    boot[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    boot[36..40].copy_from_slice(&(spf as u32).to_le_bytes());
    boot[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster
    boot[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo
    boot[50..52].copy_from_slice(&6u16.to_le_bytes()); // backup boot sector
    boot[64] = 0x80;
    boot[66] = 0x29;
    let mut serial = [0u8; 4];
    crate::security::entropy::fill(&mut serial);
    boot[67..71].copy_from_slice(&serial);
    boot[71..82].copy_from_slice(b"VEILOS     ");
    boot[82..90].copy_from_slice(b"FAT32   ");
    boot[510] = 0x55;
    boot[511] = 0xAA;

    let mut info = [0u8; SECTOR];
    info[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    info[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    info[488..492].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // free count unknown
    info[492..496].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    info[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());

    let ok = (0..FATS).all(|k| disk.write_through(start + RESERVED + k * spf, &fat0))
        && [0u64, 6].iter().all(|&at| disk.write_through(start + at, &boot) && disk.write_through(start + at + 1, &info));
    if !ok {
        return Err(write_failed(disk, start));
    }
    Ok(())
}

/// A random (version 4) GUID, in the byte order GPT stores.
fn new_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    crate::security::entropy::fill(&mut g);
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    g
}

/// CRC-32 (IEEE, reflected), as GPT uses.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
