// =============================================================================
// VEILOS: file churn to cut the power on (`--features fs-crash-test` only)
// =============================================================================
//
// The kernel's side of tools/fscrash/qemu.py: a kernel thread that works the
// volume at `/` through the VFS, as programs would, while QEMU records the
// disk's writes or is killed. What to do comes from /CRASH.CFG on the volume:
// "sec" or "perf" to churn in that mode until the end, "bench" to time each
// kind of operation in both and stop, "off", "restart" or "sleep" to churn a
// little and then power off, restart, or sleep and go on once woken,
// "install DISK" or "update DISK" to run the installer and power off. Whole files carry their own checksum,
// so the test can tell an old or new file from a mixture. Never in a normal
// build.

use alloc::{format, string::String, vec, vec::Vec};

use crate::fs::vfs::{VfsError, VFS};
use crate::security::policy::{PolicyMode, POLICY};

const MAGIC: &[u8; 8] = b"VEILTEST";

/// `len` bytes (24 at least): the magic, length, a sum of the rest, the rest.
fn contents(seed: u64, len: usize) -> Vec<u8> {
    let mut d = vec![0u8; len.max(24)];
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for w in d[24..].chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        w.copy_from_slice(&x.to_le_bytes()[..w.len()]);
    }
    let sum = d[24..].iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
    d[..8].copy_from_slice(MAGIC);
    let n = d.len() as u64;
    d[8..16].copy_from_slice(&n.to_le_bytes());
    d[16..24].copy_from_slice(&sum.to_le_bytes());
    d
}

fn mode(m: PolicyMode) {
    POLICY.lock().set_mode(m);
}

/// Start it, if the volume asks for it.
pub fn start() {
    let Ok(cfg) = VFS.read_file("/CRASH.CFG") else { return };
    let cfg = String::from(String::from_utf8_lossy(&cfg).trim());
    crate::serial_println!("[CRASHTEST] {}", cfg);
    crate::sched::kthread::spawn("crashtest", move || match cfg.as_str() {
        "bench" => {
            for m in [PolicyMode::Security, PolicyMode::Performance] {
                mode(m);
                if let Err(e) = bench(m) {
                    crate::serial_println!("[CRASHTEST] FAILED: {:?}", e);
                }
            }
            crate::serial_println!("[CRASHTEST] bench done");
        }
        c if c.starts_with("install ") || c.starts_with("update ") => {
            let (what, disk) = c.split_once(' ').unwrap_or((c, ""));
            let r = if what == "install" { crate::sys::install::start(disk) } else { crate::sys::install::start_update(disk) };
            crate::serial_println!("[CRASHTEST] {} {}: {:?}", what, disk, r);
            while r.is_ok() && !crate::sys::install::state().starts_with("DONE") && !crate::sys::install::state().starts_with("FAILED") {
                crate::sched::kthread::yield_now();
            }
            crate::vsh::shell::power_off();
        }
        _ => {
            mode(if cfg == "perf" { PolicyMode::Performance } else { PolicyMode::Security });
            if let Err(e) = churn(if matches!(cfg.as_str(), "off" | "restart" | "sleep") { 300 } else { u64::MAX }) {
                crate::serial_println!("[CRASHTEST] FAILED: {:?}", e);
            }
            if cfg == "restart" {
                crate::sys::power::reboot(crate::sys::power::Method::Any);
            }
            if cfg == "sleep" {
                crate::serial_println!("[CRASHTEST] slept: {:?}", crate::sys::sleep::suspend());
                if let Err(e) = churn(300) {
                    crate::serial_println!("[CRASHTEST] FAILED: {:?}", e);
                }
            }
            crate::vsh::shell::power_off();
        }
    });
}

fn timed(m: PolicyMode, what: &str, n: usize, f: impl FnOnce() -> Result<(), VfsError>) -> Result<(), VfsError> {
    let _ = crate::fs::block::flush_all();
    let t = crate::arch::time::now_us();
    f()?;
    let done = crate::arch::time::now_us() - t;
    // What it left for later counts too.
    let _ = crate::fs::block::flush_all();
    let all = crate::arch::time::now_us() - t;
    crate::serial_println!("[CRASHTEST] {:?} | {} | {} | {} | {}", m, what, n, done / n as u64, all / n as u64);
    Ok(())
}

fn bench(m: PolicyMode) -> Result<(), VfsError> {
    let small = contents(1, 4096);
    let big = contents(2, 8 << 20);
    VFS.create_dir("/bench")?;
    let each = |f: &dyn Fn(usize) -> Result<(), VfsError>| (0..200).try_for_each(f);
    for _ in 0..3 {
        timed(m, "create 4 KiB file", 200, || each(&|i| VFS.write_file(&format!("/bench/f{}", i), &small)))?;
        timed(m, "overwrite 4 KiB file", 200, || each(&|i| VFS.write_file(&format!("/bench/f{}", i), &small)))?;
        timed(m, "rename", 200, || each(&|i| VFS.rename(&format!("/bench/f{}", i), &format!("/bench/g{}", i))))?;
        timed(m, "delete", 200, || each(&|i| VFS.delete_file(&format!("/bench/g{}", i))))?;
        VFS.write_file("/bench/log", &[])?;
        timed(m, "append 4 KiB to an open file", 200, || {
            let f = VFS.open("/bench/log")?;
            each(&|i| f.write_at(i as u64 * 4096, &small))?;
            f.sync()
        })?;
        timed(m, "write 4 KiB and FlushFileBuffers", 50, || {
            let f = VFS.open("/bench/log")?;
            for i in 0..50 {
                f.write_at(i * 4096, &small)?;
                f.sync()?;
                let _ = crate::fs::block::flush_all();
            }
            Ok(())
        })?;
        timed(m, "write an 8 MiB file", 4, || (0..4).try_for_each(|i| VFS.write_file(&format!("/bench/big{}", i), &big)))?;
        for i in 0..4 {
            VFS.delete_file(&format!("/bench/big{}", i))?;
        }
    }
    Ok(())
}

fn churn(operations: u64) -> Result<(), VfsError> {
    VFS.create_dir("/crash")?;
    for n in 1..=operations {
        let r = n.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32;
        let dir = format!("/crash/d{}", r % 5);
        VFS.create_dir(&dir)?;
        let name = format!("{}/a file with a long name {}.dat", dir, r / 7 % 12);
        VFS.write_file(&name, &contents(n, (r % 60_000) as usize))?;
        if n % 3 == 0 {
            let to = format!("{}/renamed {}", dir, r % 9);
            let _ = VFS.delete_file(&to);
            VFS.rename(&name, &to)?;
        }
        if n % 4 == 0 {
            let log = "/crash/append.log";
            if VFS.stat(log).is_none_or(|s| s.size > 300_000) {
                VFS.write_file(log, &[])?;
            }
            let f = VFS.open(log)?;
            f.write_at(f.len(), &[b'x'; 777])?;
            f.sync()?;
        }
        if n % 5 == 0 {
            let _ = VFS.delete_file(&format!("/crash/d{}/a file with a long name {}.dat", r % 5, r % 12));
        }
        if n % 23 == 0 {
            let _ = crate::fs::block::flush_all();
            // Every file made so far, as many as were made, outlives a cut.
            crate::serial_println!("[CRASHTEST] {} operations", n);
        }
        crate::sched::kthread::yield_if_slice_used(10);
    }
    Ok(())
}
