//! Custom actions: what a package does itself, with a DLL or a program it
//! brings, or by setting a property.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::{String, ToString};

use crate::api;
use crate::cab::Source;
use crate::session::*;
use crate::win::{self, wide, File};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: u64, flags: u32) -> u64;
    fn FreeLibrary(module: u64) -> i32;
    fn GetProcAddress(module: u64, name: *const u8) -> Option<unsafe extern "system" fn(u32) -> u32>;
}

const CONTINUE: i32 = 0x40;
const DONT_WAIT: i32 = 0x80;
const ROLLBACK: i32 = 0x100;
const COMMIT: i32 = 0x200;
const IN_SCRIPT: i32 = 0x400;

const NO_MORE_ITEMS: u32 = 259;

/// What there is to run, with everything in it worked out: it may run later.
#[derive(Clone)]
enum What {
    Dll { file: String, function: String },
    Program { command: String, folder: Option<String> },
    Nothing(String),
}

pub fn run(s: &Rc<Session>, name: &str, kind: i32, source: &str, target: &str) -> Result<(), Fail> {
    let from_binary = |ending: &str| -> Result<Option<String>, Fail> {
        let Some(data) = s.db.stream(&alloc::format!("Binary.{source}")) else { return Ok(None) };
        let path = alloc::format!("{}{}{ending}", s.scratch()?, s.number());
        match File::create(&path).and_then(|f| f.write(&data)) {
            Ok(()) => Ok(Some(path)),
            Err(e) => s.fail(FAILURE, &alloc::format!("{path} could not be written (error {e}).")),
        }
    };
    let quoted = |p: String, arguments: String| alloc::format!("\"{p}\" {arguments}");
    let missing = || What::Nothing(alloc::format!("{source} isn't in the package"));
    let what = match kind & 0x3F {
        51 => {
            let value = s.format(target);
            s.log(&alloc::format!("{source} is set to {value}"));
            s.set(source, &value);
            return Ok(());
        }
        35 => return s.move_folder(source, target),
        19 => {
            // What's wrong: a text, or a message's number.
            let text = target.parse().ok().and_then(|n: i32| s.db.rows("Error").find(|r| r.int("Error") == n).map(|r| r.text("Message")));
            return s.fail(FAILURE, &s.format(&text.unwrap_or(target.to_string())));
        }
        1 => from_binary(".dll")?.map_or_else(missing, |file| What::Dll { file, function: target.to_string() }),
        17 => s.file_path(source).map_or_else(missing, |file| What::Dll { file, function: target.to_string() }),
        2 => from_binary(".exe")?.map_or_else(missing, |p| What::Program { command: quoted(p, s.format(target)), folder: None }),
        18 => s.file_path(source).map_or_else(missing, |p| What::Program { command: quoted(p, s.format(target)), folder: None }),
        34 => What::Program { command: s.format(target), folder: s.folder(source) },
        50 => What::Program { command: quoted(s.get(source), s.format(target)), folder: None },
        5 | 6 | 21 | 22 | 37 | 38 | 53 | 54 => What::Nothing("it is a script (VBScript or JScript), which VEILOS doesn't run".to_string()),
        n => What::Nothing(alloc::format!("VEILOS doesn't know its kind ({n})")),
    };
    if kind & IN_SCRIPT == 0 {
        return perform(s, name, kind, &what);
    }
    // It's told only this: what's in the property named like it, now.
    let told = s.get(name);
    let later = {
        let (what, name) = (what.clone(), name.to_string());
        Box::new(move |s: &Session| {
            let _ = with_told(s, &told, || perform(s, &name, kind | CONTINUE, &what));
        })
    };
    if kind & ROLLBACK != 0 {
        s.note(Undo::Custom(later));
    } else if kind & COMMIT != 0 {
        s.commit.borrow_mut().push(later);
    } else {
        return with_told(s, &s.get(name), || perform(s, name, kind, &what));
    }
    Ok(())
}

fn with_told(s: &Session, told: &str, f: impl FnOnce() -> Result<(), Fail>) -> Result<(), Fail> {
    s.told.replace(Some(told.to_string()));
    let r = f();
    s.told.replace(None);
    r
}

fn perform(s: &Session, name: &str, kind: i32, what: &What) -> Result<(), Fail> {
    let result = match what {
        What::Nothing(why) => Err(why.clone()),
        What::Dll { file, function } => call(s, file, function),
        What::Program { command, folder } => program(command, folder.as_deref(), kind),
    };
    match result {
        Ok(0) | Ok(NO_MORE_ITEMS) => Ok(()),
        Ok(r) => {
            s.log(&alloc::format!("{name} answered {r}"));
            match r {
                _ if kind & CONTINUE != 0 => Ok(()),
                USER_EXIT => Err(USER_EXIT),
                // (It has said why itself, where it says so.)
                _ => s.fail(FAILURE, &alloc::format!("A step of this installer, {name}, failed ({r}).")),
            }
        }
        // (What can't run after everything is done doesn't make it undone.)
        Err(why) if kind & CONTINUE != 0 || s.kept.get() => {
            s.log(&alloc::format!("{name} can't run: {why}. The package goes on without it."));
            Ok(())
        }
        Err(why) => s.fail(FAILURE, &alloc::format!("A step of this installer, {name}, can't run: {why}.")),
    }
}

/// The processor a program or DLL is for.
fn machine(file: &str) -> Option<u16> {
    let f = File::open(file)?;
    let (mut at, mut m) = ([0u8; 4], [0u8; 2]);
    (f.read(0x3C, &mut at) && f.read(u32::from_le_bytes(at) as u64 + 4, &mut m)).then_some(u16::from_le_bytes(m))
}

fn load(file: &str) -> Result<u64, String> {
    if machine(file) == Some(0x14C) {
        return Err("it is a 32-bit DLL".to_string());
    }
    // (8: DLLs it needs are looked for beside it.)
    match unsafe { LoadLibraryExW(wide(file).as_ptr(), 0, 8) } {
        0 => Err(alloc::format!("its DLL can't be loaded (error {})", unsafe { win::GetLastError() })),
        m => Ok(m),
    }
}

fn call(s: &Session, file: &str, function: &str) -> Result<u32, String> {
    let module = load(file)?;
    let name: alloc::vec::Vec<u8> = function.bytes().chain([0]).collect();
    let r = match unsafe { GetProcAddress(module, name.as_ptr()) } {
        None => Err(alloc::format!("its DLL has no {function}")),
        Some(f) => {
            let h = api::lend(s);
            let r = unsafe { f(h) };
            api::MsiCloseHandle(h);
            Ok(r)
        }
    };
    unsafe { FreeLibrary(module) };
    r
}

fn program(command: &str, folder: Option<&str>, kind: i32) -> Result<u32, String> {
    let process = win::run(command, folder).map_err(|e| alloc::format!("{command} can't be started (error {e})"))?;
    let mut code = 0;
    unsafe {
        // (Not waited for only if it doesn't matter how it ends either.)
        if kind & (DONT_WAIT | CONTINUE) != DONT_WAIT | CONTINUE {
            win::WaitForSingleObject(process, u32::MAX);
            win::GetExitCodeProcess(process, &mut code);
        }
        win::CloseHandle(process);
    }
    Ok(code)
}

/// Call a DLL's function that takes nothing, such as DllRegisterServer.
pub fn call_plain(file: &str, function: &str) -> Result<(), u32> {
    let module = load(file).map_err(|_| 193u32)?;
    let name: alloc::vec::Vec<u8> = function.bytes().chain([0]).collect();
    let r = unsafe { GetProcAddress(module, name.as_ptr()) }.map(|f| unsafe { f(0) });
    unsafe { FreeLibrary(module) };
    match r {
        Some(r) if (r as i32) < 0 => Err(r),
        Some(_) => Ok(()),
        None => Err(127),
    }
}
