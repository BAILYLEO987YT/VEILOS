//! The kernel's side of the boot selector (record.rs, tools/bootselect):
//! reading and writing its record on the boot partition, and knowing which
//! slot this kernel was started from.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use spin::Mutex;

use super::record::{Record, FILE_BYTES, SECTOR};
use crate::fs::block::{Disk, Partition};

const FILE: &str = "/veilos/bootsel.dat";
/// Where the slots are, on the VEILOS volume.
pub const SLOTS: &str = "/boot";
pub const KERNEL: &str = "kernel-x86_64";
pub const LOADER: &str = "loader.efi";

/// The slot holding the running kernel, on which disk (block::choose_root's
/// search tells). None: it came from a boot partition.
static RUNNING: Mutex<Option<(String, String)>> = Mutex::new(None);

pub fn note_running(disk: &str, slot: &str) {
    let mut r = RUNNING.lock();
    if r.is_none() {
        *r = Some((disk.to_string(), slot.to_string()));
    }
}

/// "" if the running kernel is the boot partition's own.
pub fn running() -> String {
    RUNNING.lock().as_ref().map(|r| r.1.clone()).unwrap_or_default()
}

/// The record's two sectors, on the disk `/` is on.
fn place() -> Result<(Arc<Disk>, [u64; 2]), String> {
    let (disk, root_start, _) = crate::fs::block::root_location().ok_or("no VEILOS volume at /")?;
    if disk.name == "ram" {
        return Err("VEILOS runs from memory (a RAM disk), so nothing on it is kept".into());
    }
    for p in crate::fs::block::read_partitions(&disk) {
        if p.start == root_start {
            continue;
        }
        let part = Partition { disk: disk.clone(), start: p.start, sectors: p.sectors };
        let Some((fs, _)) = crate::fs::fat::detect(&part) else { continue };
        let Some(lbas) = fs.file_sectors(&part, FILE) else { continue };
        if let [a, b] = lbas[..] {
            return Ok((disk, [p.start + a, p.start + b]));
        }
    }
    Err("this VEILOS was started without the boot selector updates need (a BIOS disk image, or one from before online updates)".into())
}

fn read_at(disk: &Disk, at: &[u64; 2]) -> Result<(Record, usize), String> {
    let mut file = [0u8; FILE_BYTES];
    for (i, lba) in at.iter().enumerate() {
        if !disk.read(*lba, &mut file[i * SECTOR..(i + 1) * SECTOR]) {
            return Err("the boot record can't be read".into());
        }
    }
    Record::read(&file).ok_or_else(|| "the boot record is damaged".into())
}

pub fn read() -> Result<Record, String> {
    let (disk, at) = place()?;
    Ok(read_at(&disk, &at)?.0)
}

/// Change the record: written over the older of the two, flushed and read
/// back. The one now in force stays whole until then.
pub fn change(f: impl FnOnce(&mut Record)) -> Result<Record, String> {
    static OPEN: Mutex<Option<[u64; 2]>> = Mutex::new(None);
    let (disk, at) = place()?;
    let (mut r, which) = read_at(&disk, &at)?;
    f(&mut r);
    r.seq = r.seq.wrapping_add(1);
    {
        let mut open = OPEN.lock();
        if *open != Some(at) {
            // Only these two sectors of the boot partition.
            disk.allow_writes(at[0], 1);
            disk.allow_writes(at[1], 1);
            *open = Some(at);
        }
    }
    if !disk.write_through(at[1 - which], &r.sector()) || !disk.sync() {
        return Err("the boot record can't be written".into());
    }
    match read_at(&disk, &at)? {
        (got, _) if got == r => Ok(r),
        _ => Err("the boot record didn't take the change".into()),
    }
}

pub fn dir(slot: &str) -> String {
    format!("{}/{}", SLOTS, slot)
}
