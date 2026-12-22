//! The test rig's side in the kernel (`autorun` feature, tools/test_rig.py):
//! start the program QEMU was told to run, once the desktop is up, and log
//! how it ended. Never in a normal build: whoever starts the VM chooses what
//! runs, before anyone has signed in.
//!
//! The request is a fw_cfg file (QEMU's `-fw_cfg name=opt/veilos/autorun`),
//! so changing it doesn't mean changing the disk. Its lines:
//!
//!   run=/tests/ptr1.exe      the program (required)
//!   args=...                 what follows its name on the command line
//!   env=NAME=value           added to its environment (any number)
//!   stdout=log               log what it writes to its standard output and
//!                            error; for a GUI program, which has neither
//!   mode=performance         hold it in Performance Mode (default: it
//!                            follows the system's)
//!   get=/home/rig/x.png      log this file when the program has ended, as
//!                            "[GET path] base64" lines, then "[GET path] end"
//!
//! It logs "[AUTORUN] pid N", or "[AUTORUN] failed: why", then
//! "[AUTORUN] exit N" when the program is gone.

use alloc::string::String;
use alloc::vec::Vec;
use x86_64::instructions::port::Port;

const SELECTOR: u16 = 0x510;
const DATA: u16 = 0x511;
const KEY_SIGNATURE: u16 = 0;
const KEY_DIRECTORY: u16 = 0x19;
const FILE: &[u8] = b"opt/veilos/autorun";
/// A request longer than this isn't one.
const MAX_SIZE: u32 = 8 * 1024;
/// What `env` lines may add up to: the environment's page has room for it
/// beside the system's own variables.
const MAX_ENV: usize = 512;

fn select(key: u16) {
    unsafe { Port::<u16>::new(SELECTOR).write(key) }
}

fn read<const N: usize>() -> [u8; N] {
    core::array::from_fn(|_| unsafe { Port::<u8>::new(DATA).read() })
}

/// The request, if this is QEMU and it was given one.
fn request() -> Option<String> {
    select(KEY_SIGNATURE);
    if &read::<4>() != b"QEMU" {
        return None;
    }
    select(KEY_DIRECTORY);
    // Big-endian: a count, then size, key, 2 reserved bytes and a name each.
    for _ in 0..u32::from_be_bytes(read()) {
        let size = u32::from_be_bytes(read());
        let key = u16::from_be_bytes(read());
        let _reserved: [u8; 2] = read();
        let name: [u8; 56] = read();
        if name.split(|&b| b == 0).next() == Some(FILE) {
            if size > MAX_SIZE {
                return None;
            }
            select(key);
            let bytes: Vec<u8> = (0..size).map(|_| unsafe { Port::<u8>::new(DATA).read() }).collect();
            return String::from_utf8(bytes).ok();
        }
    }
    None
}

pub async fn task() {
    use crate::arch::interrupts::SleepFuture;
    let Some(request) = request() else {
        crate::serial_println!("[AUTORUN] nothing to run");
        return;
    };
    // The desktop first, as when someone starts a program.
    SleepFuture::new(1500).await;

    let (mut program, mut args, mut env, mut log_output, mut mode, mut get) = ("", "", Vec::new(), false, None, Vec::new());
    for line in request.lines() {
        match line.split_once('=') {
            Some(("run", v)) => program = v,
            Some(("args", v)) => args = v,
            Some(("env", v)) => env.push(String::from(v)),
            Some(("get", v)) => get.push(v),
            Some(("stdout", "log")) => log_output = true,
            Some(("mode", "performance")) => mode = Some(crate::security::policy::PolicyMode::Performance),
            _ => {
                crate::serial_println!("[AUTORUN] failed: don't know the line {:?}", line);
                return;
            }
        }
    }
    if env.iter().map(|v| v.len() + 1).sum::<usize>() > MAX_ENV {
        crate::serial_println!("[AUTORUN] failed: too much environment");
        return;
    }
    crate::serial_println!("[AUTORUN] {} {}", program, args);

    // Kept until the program ends: its buffer logs only while the console exists.
    let console = log_output.then(|| crate::nt::console::Console::new(0));
    let std_objects = console.as_ref().map(|c| {
        let out = || Some((crate::nt::objects::KernelObjectRef::ConsoleBuffer(c.active()), 0x001F_01FF));
        [None, out(), out()]
    });
    let dos_path = alloc::format!("C:{}", program.replace('/', "\\"));
    let options = crate::exec::loader::LaunchOptions {
        command_line: Some(alloc::format!("\"{}\" {}", dos_path, args)),
        extra_env: env,
        std_objects,
        mode,
        ..Default::default()
    };
    let process = match crate::exec::loader::load_and_spawn_pe_with(program, options, &mut crate::mm::memory::GlobalFrameAllocator) {
        Ok(p) => p,
        Err(e) => {
            crate::serial_println!("[AUTORUN] failed: {}", e);
            return;
        }
    };
    crate::serial_println!("[AUTORUN] pid {}", process.pid);
    while process.is_alive() {
        SleepFuture::new(100).await;
    }
    // Its console's last line is logged as it's taken down.
    SleepFuture::new(500).await;
    if let Some(c) = &console {
        c.to_serial("\n");
    }
    for path in get {
        send(path).await;
    }
    let code = process.exit_code.lock().unwrap_or(0);
    crate::serial_println!("[AUTORUN] exit {:#x}", code as u32);
}

/// Log the file at `path` in base64, slowly enough that the log keeps up.
async fn send(path: &str) {
    let bytes = match crate::fs::vfs::VFS.read_file(path) {
        Ok(b) => b,
        Err(e) => {
            crate::serial_println!("[GET {}] failed: {:?}", path, e);
            return;
        }
    };
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for (i, line) in bytes.chunks(150).enumerate() {
        let mut text = String::with_capacity(200);
        for three in line.chunks(3) {
            let n = three.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - three.len()));
            for k in 0..4 {
                text.push(if k <= three.len() { DIGITS[(n >> (18 - 6 * k)) as usize & 63] as char } else { '=' });
            }
        }
        crate::serial_println!("[GET {}] {}", path, text);
        if i % 16 == 15 {
            crate::arch::interrupts::SleepFuture::new(10).await;
        }
    }
    crate::serial_println!("[GET {}] end", path);
}
