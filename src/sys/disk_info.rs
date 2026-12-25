//! What a disk is, for people: its model, which the block layer doesn't keep
//! (block.rs), noted by each disk driver as it finds the disk.

use alloc::{string::String, vec::Vec};
use spin::Mutex;

static MODELS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// From a disk driver: disk `name` ("d0") identified itself as `model`.
pub fn note(name: &str, model: &str) {
    // ATA and SCSI pad with spaces, some disks with anything at all.
    let model: String = model.chars().map(|c| if c == ' ' || c.is_ascii_graphic() { c } else { ' ' }).collect();
    let model = model.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut models = MODELS.lock();
    models.retain(|(n, _)| n != name);
    models.push((String::from(name), model));
}

/// The model of disk `name` ("" if it didn't say).
pub fn model(name: &str) -> String {
    MODELS.lock().iter().find(|(n, _)| n == name).map_or(String::new(), |(_, m)| m.clone())
}

/// How it is connected, from the name its driver gave it.
pub fn bus(name: &str) -> &'static str {
    if name.starts_with("nvme") {
        "NVMe"
    } else if name.starts_with("usb") {
        "USB"
    } else if name == "ram" {
        "memory"
    } else {
        "SATA"
    }
}
