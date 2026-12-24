//! mkimage KERNEL OUT_DIR [--bios] [--uefi] [--selector EFI] [--ramdisk IMAGE]
//!
//! Boot disk images for the kernel ELF, with bootloader 0.11:
//!
//!   OUT_DIR/veilos-bios.img  MBR, BIOS boot (QEMU's SeaBIOS, PCs with CSM)
//!   OUT_DIR/veilos-uefi.img  GPT with an EFI System Partition (UEFI PCs, OVMF)
//!
//! Both by default. The firmware loads the kernel from them. VEILOS's own
//! volume (the one with VEILOS.VOL) is added as a partition after them by
//! `tools/mkdisk.py --boot` (one disk), or is a separate disk.
//!
//! --ramdisk IMAGE puts a disk image (tools/mkdisk.py) beside the kernel:
//! the firmware loads it into memory with the kernel and VEILOS runs from it
//! (src/fs/block.rs), for machines where VEILOS can't reach its disk yet (a USB
//! stick). Those images are named veilos-bios-ram.img and veilos-uefi-ram.img.
//!
//! --selector EFI (tools/bootselect) makes the UEFI image start that program,
//! which picks the kernel: this image's, or a newer one an online update put
//! on the VEILOS volume. The bootloader's own file moves to veilos/loader.efi
//! and is also written to OUT_DIR/loader.efi, for update packages.
//!
//! Run through tools/build.sh, which builds the kernel first and runs this
//! from outside the repo (the repo's .cargo/config.toml is for the bare-metal
//! kernel, not for a host program).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::exit;

#[path = "../../../src/sys/update/record.rs"]
#[allow(dead_code)]
mod record;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut paths = Vec::new();
    let (mut bios, mut uefi, mut ramdisk) = (false, false, None);
    let mut selector = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bios" => bios = true,
            "--uefi" => uefi = true,
            "--selector" => selector = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            "--ramdisk" => ramdisk = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            s if s.starts_with("--") => usage(),
            _ => paths.push(PathBuf::from(a)),
        }
    }
    if paths.len() != 2 {
        usage();
    }
    if !bios && !uefi {
        (bios, uefi) = (true, true);
    }
    let (kernel, out) = (paths.remove(0), paths.remove(0));
    if !kernel.is_file() {
        eprintln!("mkimage: no kernel at {}", kernel.display());
        exit(1);
    }
    std::fs::create_dir_all(&out).expect("can't make the output folder");

    let mut builder = bootloader::DiskImageBuilder::new(kernel);
    let suffix = match &ramdisk {
        Some(r) if !r.is_file() => {
            eprintln!("mkimage: no RAM disk image at {}", r.display());
            exit(1);
        }
        Some(r) => {
            builder.set_ramdisk(r.clone());
            "-ram"
        }
        None => "",
    };
    if bios {
        let path = out.join(format!("veilos-bios{}.img", suffix));
        builder.create_bios_image(&path).unwrap_or_else(|e| fail("BIOS", e));
        println!("{}", path.display());
    }
    if uefi {
        let path = out.join(format!("veilos-uefi{}.img", suffix));
        builder.create_uefi_image(&path).unwrap_or_else(|e| fail("UEFI", e));
        if let Some(s) = &selector {
            add_selector(&path, s, &out).unwrap_or_else(|e| fail("UEFI", e));
        }
        println!("{}", path.display());
    }
}

fn usage() -> ! {
    eprintln!("usage: mkimage KERNEL OUT_DIR [--bios] [--uefi] [--selector EFI] [--ramdisk IMAGE]");
    exit(2);
}

fn fail(what: &str, e: anyhow::Error) -> ! {
    eprintln!("mkimage: the {} image failed: {:#}", what, e);
    exit(1);
}

/// One partition of an image, as fatfs reads and writes it.
struct Part {
    f: File,
    start: u64,
    len: u64,
    at: u64,
}

impl Read for Part {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = b.len().min((self.len - self.at) as usize);
        self.f.seek(SeekFrom::Start(self.start + self.at))?;
        let n = self.f.read(&mut b[..n])?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Write for Part {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = b.len().min((self.len - self.at) as usize);
        self.f.seek(SeekFrom::Start(self.start + self.at))?;
        let n = self.f.write(&b[..n])?;
        self.at += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}

impl Seek for Part {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.len as i64 + n,
            SeekFrom::Current(n) => self.at as i64 + n,
        };
        if at < 0 || at as u64 > self.len {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        self.at = at as u64;
        Ok(self.at)
    }
}

/// Put the selector in front of the bootloader on the image's boot partition
/// (its size stays), with a record that says "this partition's own kernel".
fn add_selector(image: &Path, selector: &Path, out: &Path) -> anyhow::Result<()> {
    const FIRMWARE_STARTS: &str = "efi/boot/bootx64.efi";
    let mut f = File::options().read(true).write(true).open(image)?;
    // The bootloader makes a GPT with one entry, at sector 2.
    let mut gpt = [0u8; 3 * 512];
    f.read_exact(&mut gpt)?;
    let lba = |o: usize| u64::from_le_bytes(gpt[o..o + 8].try_into().unwrap());
    anyhow::ensure!(&gpt[512..520] == b"EFI PART" && lba(512 + 72) == 2, "not the GPT expected");
    let (first, last) = (lba(1024 + 32), lba(1024 + 40));
    let part = Part { f, start: first * 512, len: (last + 1 - first) * 512, at: 0 };
    let fs = fatfs::FileSystem::new(part, fatfs::FsOptions::new())?;
    {
        let root = fs.root_dir();
        let mut loader = Vec::new();
        root.open_file(FIRMWARE_STARTS)?.read_to_end(&mut loader)?;
        std::fs::write(out.join("loader.efi"), &loader)?;
        root.create_dir("veilos")?;
        root.rename(FIRMWARE_STARTS, &root, "veilos/loader.efi")?;
        root.create_file(FIRMWARE_STARTS)?.write_all(&std::fs::read(selector)?)?;
        let first = record::Record::FIRST;
        let mut file = first.sector().to_vec();
        file.extend(record::Record { seq: first.seq + 1, ..first }.sector());
        root.create_file("veilos/bootsel.dat")?.write_all(&file)?;
    }
    fs.unmount()?;
    Ok(())
}
