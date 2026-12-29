//! What msiexec.exe is asked for on its command line, and what others ask
//! through MsiInstallProduct: with the questions and the ending a person sees.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::engine::{self, Ask};
use crate::products::Product;
use crate::session::*;
use crate::ui::{Level, Ui};
use crate::win::{self, File};

#[derive(Clone)]
pub struct Request {
    /// A package, or an installed product's code.
    pub what: String,
    pub properties: Vec<(String, String)>,
    pub level: Level,
    pub log: Option<String>,
    /// Don't ask first: whoever wants it has.
    pub asked: bool,
}

impl Default for Request {
    fn default() -> Request {
        Request { what: String::new(), properties: Vec::new(), level: Level::Full, log: None, asked: false }
    }
}

const USAGE: &str = "msiexec installs, repairs and removes programs that come as .msi files.\n\n\
/i package.msi  install it\n/x package.msi or {code}  remove it\n/f package.msi or {code}  repair it\n\
/qn  show nothing      /qb or /passive  show only how far it is\n/l*v file  write a log\n/norestart  don't ask to restart\n\
NAME=value  set one of the package's properties";

/// The words of a command line, quotes taken off unless they're inside
/// (NAME="a b").
fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let (mut word, mut quoted, mut any) = (String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
                word.push(c);
            }
            ' ' | '\t' if !quoted => {
                if any {
                    out.push(core::mem::take(&mut word));
                }
                any = false;
            }
            c => {
                any = true;
                word.push(c);
            }
        }
    }
    if any {
        out.push(word);
    }
    out.into_iter().map(|w| if w.len() > 1 && w.starts_with('"') && w.ends_with('"') { w[1..w.len() - 1].to_string() } else { w }).collect()
}

/// msiexec.exe: do what its command line says.
pub fn command_line(line: &str) -> u32 {
    let mut r = Request::default();
    let words = words(line);
    let mut w = words.iter().skip(1).peekable();
    let mut bad = false;
    while let Some(word) = w.next() {
        let lower = word.to_lowercase();
        let Some(option) = lower.strip_prefix(['/', '-']) else {
            match engine::parse_properties(word) {
                Some(p) => r.properties.extend(p),
                None => bad = true,
            }
            continue;
        };
        // "/x{code}" and "/i package".
        let mut value = |n: usize| -> String {
            if word.len() > n + 1 { word[n + 1..].trim_matches('"').to_string() } else { w.next().cloned().unwrap_or_default() }
        };
        match option {
            "quiet" => r.level = Level::None,
            "passive" => r.level = Level::Basic,
            // (It's never restarted by itself; 3010 says that it should be.)
            "norestart" | "promptrestart" | "forcerestart" => {}
            "package" => r.what = value(7),
            "uninstall" => {
                r.what = value(9);
                r.properties.push(("REMOVE".to_string(), "ALL".to_string()));
            }
            "log" => r.log = Some(value(3)),
            o if o.starts_with('q') => r.level = match o.as_bytes().get(1) {
                None | Some(b'n') => Level::None,
                Some(b'b') | Some(b'r') => Level::Basic,
                _ => Level::Full,
            },
            // "/l*v file": the letters say what's in it, which is always all.
            o if o.starts_with('l') => r.log = Some(w.next().cloned().unwrap_or_default()),
            o if o.starts_with('i') => r.what = value(1),
            o if o.starts_with('x') => {
                r.what = value(1);
                r.properties.push(("REMOVE".to_string(), "ALL".to_string()));
            }
            o if o.starts_with('f') => {
                // The letters say what's put back: files by age or at any
                // rate, the registry, shortcuts.
                let letters: String = o[1..].chars().take_while(|c| "pocedamusv".contains(*c)).collect();
                r.what = if o.len() > 1 + letters.len() { word[2 + letters.len()..].to_string() } else { w.next().cloned().unwrap_or_default() };
                let mode = if letters.is_empty() { "omus".to_string() } else { letters.replace('v', "") };
                r.properties.push(("REINSTALL".to_string(), "ALL".to_string()));
                r.properties.push(("REINSTALLMODE".to_string(), mode));
            }
            _ => bad = true,
        }
    }
    if bad || r.what.is_empty() {
        let ui = Ui::new(r.level);
        if r.level != Level::None {
            ui.ask(USAGE, 0x40);
        }
        return 1639; // ERROR_INVALID_COMMAND_LINE
    }
    perform(r)
}

pub fn perform(r: Request) -> u32 {
    let ui = Rc::new(Ui::new(r.level));
    let log = Rc::new(Log { file: r.log.as_ref().filter(|l| !l.is_empty()).and_then(|l| File::create(&win::full_path(l.trim_matches('"'))).ok()) });
    let result = do_it(&r, &ui, &log);
    ui.close();
    let why = ui.why.take();
    // (Unless the administrator's process, which did it, has said so.)
    let said = ELEVATED_FAILED.swap(false, core::sync::atomic::Ordering::Relaxed);
    if r.level != Level::None && !said && result != SUCCESS && result != RESTART_NEEDED && result != USER_EXIT {
        ui.ask(&if why.is_empty() { alloc::format!("It could not be done (error {result}).") } else { why }, 0x10);
    }
    result
}

fn do_it(r: &Request, ui: &Rc<Ui>, log: &Rc<Log>) -> u32 {
    let mut properties = r.properties.clone();
    let has = |p: &[(String, String)], n: &str| p.iter().any(|(k, v)| k == n && !v.is_empty());
    // A product by its code: from the copy of its package.
    let package = if r.what.starts_with('{') {
        match Product::find(&r.what) {
            Some(p) => p.property("LocalPackage"),
            None => {
                log.line(&alloc::format!("{} isn't installed.", r.what));
                ui.problem("This program isn't installed.");
                return UNKNOWN_PRODUCT;
            }
        }
    } else {
        win::full_path(&r.what)
    };
    let open = |properties: &[(String, String)]| {
        let asked: Vec<(&str, &str)> = properties.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        engine::open(Ask { package: &package, properties: &asked, ui: ui.clone(), log: log.clone(), outer: None })
    };
    let mut s = match open(&properties) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name = s.get("ProductName");
    ui.name(&name);
    let removing = has(&properties, "REMOVE");
    if removing && s.existing.is_none() {
        ui.problem(&alloc::format!("{name} isn't installed."));
        return UNKNOWN_PRODUCT;
    }
    // The same product by another package can't be put over it.
    if let Some(p) = &s.existing {
        let (old, new) = (p.class_key().text("PackageCode").unwrap_or_default(), crate::expr::packed(&s.get("PackageCode")).unwrap_or_default());
        if !removing && !old.is_empty() && old != new && !has(&properties, "REINSTALL") {
            ui.problem(&alloc::format!("Another version of {name} is already installed. Remove it first."));
            return 1638; // ERROR_PRODUCT_VERSION
        }
    }
    if r.level == Level::Full && !r.asked {
        let (maker, version) = (s.get("Manufacturer"), s.get("ProductVersion"));
        let by = if maker.is_empty() { String::new() } else { alloc::format!("\nFrom: {maker} (not checked)") };
        if removing {
            if ui.ask(&alloc::format!("Remove {name} from this PC?"), 0x24) != 6 {
                return USER_EXIT;
            }
        } else if s.existing.is_some() && !has(&properties, "REINSTALL") && !has(&properties, "ADDLOCAL") {
            // Yes, No, Cancel.
            match ui.ask(&alloc::format!("{name} is already installed.\n\nPut its files and settings back as they were? \"No\" removes it."), 0x23) {
                6 => properties.push(("REINSTALL".to_string(), "ALL".to_string())),
                7 => properties.push(("REMOVE".to_string(), "ALL".to_string())),
                _ => return USER_EXIT,
            }
            drop(s);
            s = match open(&properties) {
                Ok(s) => s,
                Err(e) => return e,
            };
        } else if ui.ask(&alloc::format!("Install {name} {version}?{by}"), 0x24) != 6 {
            return USER_EXIT;
        }
    }
    let removing = has(&properties, "REMOVE");
    // For everyone: an administrator does it, in a process of its own.
    if s.per_machine() && !win::is_admin() {
        drop(s);
        return elevated(r, &package, &properties, ui);
    }
    ui.open(if removing { "Removing" } else { "Getting ready" });
    let result = engine::carry_out(&s);
    let restart = result == RESTART_NEEDED;
    if r.level == Level::Full && !r.asked && (result == SUCCESS || restart) {
        ui.close();
        let done = if removing { "was removed" } else { "is installed" };
        let more = if restart { "\n\nRestart the PC to finish." } else { "" };
        ui.ask(&alloc::format!("{name} {done}.{more}"), 0x40);
    }
    result
}

/// Do it again as an administrator, and answer what that answers.
fn elevated(r: &Request, package: &str, properties: &[(String, String)], ui: &Ui) -> u32 {
    if properties.iter().any(|(n, _)| n == "VEILELEVATED") {
        ui.problem("Only an administrator can install this for everyone who uses this PC.");
        return engine::NOT_ADMIN;
    }
    let mut line = alloc::format!("/i \"{package}\" {}", match r.level { Level::None => "/qn", _ => "/qb" });
    if let Some(l) = &r.log {
        line += &alloc::format!(" /l*v \"{}\"", win::full_path(l.trim_matches('"')));
    }
    for (n, v) in properties {
        line += &alloc::format!(" {n}=\"{}\"", v.replace('"', "\"\""));
    }
    line += " VEILELEVATED=1";
    let process = match win::run_as_admin(&alloc::format!("{}msiexec.exe", win::system()), &line) {
        Ok(p) if p != 0 => p,
        Ok(_) => return FAILURE,
        Err(_) => {
            ui.problem("Only an administrator can install this for everyone who uses this PC. Sign in as one, then try again.");
            return engine::NOT_ADMIN;
        }
    };
    let mut code = FAILURE;
    unsafe {
        win::WaitForSingleObject(process, u32::MAX);
        win::GetExitCodeProcess(process, &mut code);
        win::CloseHandle(process);
    }
    // (It has said itself what went wrong.)
    if r.level == Level::Full && !r.asked && (code == SUCCESS || code == RESTART_NEEDED) {
        let more = if code == RESTART_NEEDED { "\n\nRestart the PC to finish." } else { "" };
        ui.ask(&alloc::format!("Done.{more}"), 0x40);
        return code;
    }
    if code != SUCCESS && code != RESTART_NEEDED { ELEVATED_FAILED.store(true, core::sync::atomic::Ordering::Relaxed) }
    code
}

static ELEVATED_FAILED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
