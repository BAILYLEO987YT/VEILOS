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
//!   then=...                 when it has ended, run it again with these
//!                            arguments instead (any number)
//!   beside=PATH ARGS         the first time, once there's a file at PATH, run
//!                            it a second time beside the one running, with
//!                            these arguments
//!   env=NAME=value           added to its environment (any number)
//!   stdout=log               log what it writes to its standard output and
//!                            error; for a GUI program, which has neither
//!   mode=performance         hold it in Performance Mode (default: it
//!                            follows the system's)
//!   online=ask               its user is asked before it goes online, as people
//!                            are (default: they aren't, net/online.rs)
//!   idle=20                  lock the screen after 20 seconds without a key
//!                            or the mouse, not the user's own time
//!   get=/home/rig/x.png      log this file when the program has ended, as
//!                            "[GET path] base64" lines, then "[GET path] end"
//!
//! It logs "[AUTORUN] pid N", or "[AUTORUN] failed: why", then
//! "[AUTORUN] exit N" when the program is gone ("[AUTORUN] ended N" when it's
//! to be run again, "[AUTORUN] beside N" for the one run beside it).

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

    let (mut program, mut args, mut then, mut beside, mut env, mut log_output, mut mode, mut get, mut ask) = ("", "", Vec::new(), None, Vec::new(), false, None, Vec::new(), false);
    for line in request.lines() {
        match line.split_once('=') {
            Some(("run", v)) => program = v,
            Some(("args", v)) => args = v,
            Some(("then", v)) => then.push(v),
            Some(("beside", v)) => beside = v.split_once(' '),
            Some(("env", v)) => env.push(String::from(v)),
            Some(("get", v)) => get.push(v),
            Some(("online", "ask")) => ask = true,
            Some(("stdout", "log")) => log_output = true,
            // The screen locks after this many seconds without a key or the
            // mouse (after the program starts: signing in sets it too).
            Some(("idle", v)) => {
                let seconds: u64 = v.parse().unwrap_or(0);
                crate::security::users::SESSION.lock().idle_timeout_ms = seconds * 1000;
            }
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
    if !ask {
        crate::net::online::set_asks(false);
    }
    let mut code = match run(program, args, beside, &env, log_output, mode).await {
        Some(code) => code,
        None => return,
    };
    for args in then {
        crate::serial_println!("[AUTORUN] ended {:#x}", code);
        code = match run(program, args, None, &env, log_output, mode).await {
            Some(code) => code,
            None => return,
        };
    }
    for path in get {
        send(path).await;
    }
    crate::serial_println!("[AUTORUN] exit {:#x}", code);
}

/// A program started, and what it writes to if that's logged.
struct Running {
    process: alloc::sync::Arc<crate::sched::process::Process>,
    console: Option<alloc::sync::Arc<crate::nt::console::Console>>,
}

impl Running {
    /// None if it didn't start.
    fn start(program: &str, args: &str, env: &[String], log_output: bool, mode: Option<crate::security::policy::PolicyMode>) -> Option<Running> {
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
            extra_env: env.to_vec(),
            std_objects,
            mode,
            ..Default::default()
        };
        match crate::exec::loader::load_and_spawn_pe_with(program, options, &mut crate::mm::memory::GlobalFrameAllocator) {
            Ok(process) => {
                crate::serial_println!("[AUTORUN] pid {}", process.pid);
                Some(Running { process, console })
            }
            Err(e) => {
                crate::serial_println!("[AUTORUN] failed: {}", e);
                None
            }
        }
    }

    /// It has ended: its exit code.
    fn ended(self) -> u32 {
        if let Some(c) = &self.console {
            c.to_serial("\n");
        }
        self.process.exit_code.lock().unwrap_or(0) as u32
    }
}

/// Start the program and wait for its end: its exit code, or None if it
/// didn't start. `beside`: a file, and the arguments to run it with a second
/// time once that's there; that one's end is waited for too.
async fn run(program: &str, args: &str, mut beside: Option<(&str, &str)>, env: &[String], log_output: bool, mode: Option<crate::security::policy::PolicyMode>) -> Option<u32> {
    use crate::arch::interrupts::SleepFuture;
    let first = Running::start(program, args, env, log_output, mode)?;
    let mut second = None;
    loop {
        let alive = first.process.is_alive();
        if let Some(s) = second.take_if(|s: &mut Running| !s.process.is_alive()) {
            SleepFuture::new(500).await;
            crate::serial_println!("[AUTORUN] beside {:#x}", s.ended());
        }
        if !alive && second.is_none() {
            break;
        }
        if alive && let Some((_, args)) = beside.take_if(|b| crate::fs::vfs::VFS.stat(b.0).is_some()) {
            second = Some(Running::start(program, args, env, log_output, mode)?);
        }
        SleepFuture::new(100).await;
    }
    // Its console's last line is logged as it's taken down.
    SleepFuture::new(500).await;
    Some(first.ended())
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
