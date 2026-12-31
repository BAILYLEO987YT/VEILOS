//! What recovery reads and changes: the last crash report, drivers turned
//! off, and default settings files. Everything that changes the system takes
//! an `Admin`, and the only ways to get one check the account.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::security::access::seclog;
use crate::security::users::{self, Action, AuthError};

// -----| proving it's an administrator |-----

/// An administrator is signed in: here at the recovery screen (until this is
/// dropped), or at the desktop.
pub struct Admin {
    /// Signed in at the recovery screen: signed out again on drop.
    here: bool,
}

impl Admin {
    /// The terminal's: whoever is signed in, if they may.
    fn of_session() -> Result<Admin, String> {
        users::authorize(Action::AdminTask).map_err(String::from)?;
        Ok(Admin { here: false })
    }

    /// Sign in at the recovery screen: every step of the account's sign-in,
    /// with its back-off, as at the sign-in screen. The accounts are the
    /// ones on the disk; nobody's saved keys are opened, and no home folder
    /// or session is started.
    pub fn sign_in(name: &str, secrets: &[&str]) -> Result<Admin, String> {
        load_accounts()?;
        let result = {
            let mut db = users::USER_DB.lock();
            let r = match db.find_mut(name) {
                None => crate::gui::login::no_such_account(name, secrets).map(|_| (String::new(), false)),
                Some(u) => u.authenticate(secrets).map(|_| (u.username.clone(), u.must_change)),
            };
            // The failures in a row are kept, as at the sign-in screen.
            db.save();
            r
        };
        let (user, must_change) = match result {
            Ok(u) => u,
            Err(e) => {
                crate::security::access::seclog_line(name, &format!("recovery sign-in refused ({:?})", e));
                // On the disk before another try: the main loop, which writes
                // out what a filesystem holds back, isn't running yet, and a
                // power cut mustn't lose the count of failures.
                crate::fs::block::flush_all();
                return Err(match e {
                    AuthError::Incorrect => String::from("That isn't right. Check the name, the password and the keyboard layout."),
                    e => e.message(),
                });
            }
        };
        // A password someone else set: its holder picks their own first, at
        // the sign-in screen.
        if must_change {
            crate::security::access::seclog_line(&user, "recovery sign-in refused (must change password)");
            return Err(String::from("This account has to choose a new password at the sign-in screen first."));
        }
        {
            let mut s = users::SESSION.lock();
            s.username = user.clone();
            s.logged_in = true;
        }
        // From here `authorize`, the one place these rules live, decides.
        let admin = Admin { here: true };
        if let Err(e) = users::authorize(Action::AdminTask) {
            seclog("recovery refused: not an administrator");
            drop(admin);
            return Err(format!("{}: {}", user, e));
        }
        seclog("signed in to recovery");
        Ok(admin)
    }
}

impl Drop for Admin {
    fn drop(&mut self) {
        if self.here {
            *users::SESSION.lock() = users::Session::new();
        }
    }
}

/// The accounts, for a sign-in before the start has got to them.
fn load_accounts() -> Result<(), String> {
    if users::USERS_FILE.read() == crate::security::kept::Found::Nothing {
        return Err(String::from("There are no accounts on this disk yet: start VEILOS normally to set it up."));
    }
    if users::USER_DB.lock().users.is_empty() {
        users::init();
    }
    if users::USER_DB.lock().setup == users::Setup::Damaged {
        return Err(String::from("The accounts file and its copy are damaged, so nobody can sign in here. Nothing was changed."));
    }
    if users::USER_DB.lock().setup_pending {
        return Err(String::from("VEILOS isn't set up yet: start it normally and finish the setup."));
    }
    Ok(())
}

// -----| the last crash |-----

pub struct Crash {
    /// The panic's message and where, on one line.
    pub what: String,
    /// The report down to the message: what the crash screen showed.
    pub head: String,
}

fn read_crash(path: &str) -> Option<Crash> {
    let f = VFS.open(path).ok()?;
    let mut buf = alloc::vec![0u8; 2048];
    let n = f.read_at(0, &mut buf).ok()?;
    let body = buf[..n].strip_prefix(crate::sys::crash::MAGIC)?;
    let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
    let text = String::from_utf8_lossy(&body[..end]).into_owned();
    let mut lines = text.lines();
    let mut head: Vec<&str> = Vec::new();
    let mut what = String::from("crashed");
    while let Some(l) = lines.next() {
        head.push(l);
        if let Some(at) = l.strip_prefix("panicked at ") {
            // The message: up to the empty line before the kernel log.
            let message: Vec<&str> = lines.by_ref().take_while(|l| !l.trim().is_empty()).take(4).collect();
            let place = at.trim_end_matches(':').rsplit('/').next().unwrap_or(at);
            what = format!("crash: {} ({})", message.first().map_or("", |m| m.trim()), place);
            head.extend(message);
            break;
        }
    }
    Some(Crash { what, head: head.join("\n") })
}

/// The report of a crash that ended the last start, if one did: it stays in
/// crash.log until this start's crash::prepare keeps it as crash-N.log.
pub fn last_crash() -> Option<Crash> {
    read_crash(crate::sys::crash::LOG)
}

/// The newest report kept: that one, or the highest crash-N.log.
pub fn newest_crash() -> Option<Crash> {
    last_crash().or_else(|| {
        let n = VFS.list_dir("/var/log").ok()?.into_iter()
            .filter_map(|e| e.name.to_ascii_lowercase().strip_prefix("crash-")?.strip_suffix(".log")?.parse::<u32>().ok())
            .max()?;
        read_crash(&format!("/var/log/crash-{}.log", n))
    })
}

// -----| drivers turned off |-----

/// `veilos NAME` or `windows NAME` a line. In /etc: only the kernel writes it.
const OFF_FILE: &str = "/etc/drivers.off";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// One of the kernel's own (hal::DRIVERS).
    Veilos,
    /// A Windows kernel driver (.sys).
    Windows,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Veilos => "veilos",
            Kind::Windows => "windows",
        }
    }
}

/// Read once a start (None: not yet).
static OFF: Mutex<Option<Vec<(Kind, String)>>> = Mutex::new(None);

fn off_list() -> Vec<(Kind, String)> {
    let mut g = OFF.lock();
    if g.is_none() {
        let text = VFS.read_file(OFF_FILE).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
        *g = Some(text.lines().filter_map(|l| {
            let (kind, name) = l.trim().split_once(' ')?;
            let kind = [Kind::Veilos, Kind::Windows].into_iter().find(|k| k.word() == kind)?;
            Some((kind, String::from(name.trim())))
        }).collect());
    }
    g.clone().unwrap_or_default()
}

pub fn is_off(kind: Kind, name: &str) -> bool {
    // Asked before the volume is `/` (the disk and USB drivers): nothing is
    // off yet, and nothing can be read.
    crate::fs::block::root_mounted() && off_list().iter().any(|(k, n)| *k == kind && n.eq_ignore_ascii_case(name))
}

/// "/etc/signin/Foo.sys" is the driver "foo", as ntos::image names it.
pub fn windows_name(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    String::from(file.strip_suffix(".sys").unwrap_or(&file))
}

pub struct DriverChoice {
    pub kind: Kind,
    pub name: String,
    /// What it is for.
    pub about: String,
    pub off: bool,
}

/// The drivers that can be turned off: the kernel's own for a network,
/// display or sound device this PC has (never the disk's and USB's, without
/// which there is no way back), the Windows drivers loaded at every start
/// (sign-in methods), and whatever is off already.
pub fn drivers() -> Vec<DriverChoice> {
    use crate::hal::DeviceClass as C;
    let off = off_list();
    let mut out: Vec<DriverChoice> = Vec::new();
    for (name, class) in crate::hal::drivers_here() {
        let about = match class {
            C::Network => "network",
            C::Display => "display (off: the firmware's picture is used)",
            C::Multimedia => "sound",
            _ => continue,
        };
        out.push(DriverChoice { kind: Kind::Veilos, name: String::from(name), about: String::from(about), off: false });
    }
    if crate::drivers::touchpad::present() {
        out.push(DriverChoice { kind: Kind::Veilos, name: String::from("touchpad"), about: String::from("touchpad (off: a plain mouse, without scrolling)"), off: false });
    }
    for (file, methods) in crate::security::signin::installed() {
        let about = if methods.is_empty() { String::from("Windows driver") } else { format!("Windows driver, sign-in method {}", methods) };
        out.push(DriverChoice { kind: Kind::Windows, name: windows_name(&file), about, off: false });
    }
    for (kind, name) in off {
        match out.iter_mut().find(|d| d.kind == kind && d.name.eq_ignore_ascii_case(&name)) {
            Some(d) => d.off = true,
            None => out.push(DriverChoice { kind, name, about: String::from("not on this PC now"), off: true }),
        }
    }
    out
}

/// Turn a driver off, or on again, from the next time it would start.
pub fn set_driver(_admin: &Admin, kind: Kind, name: &str, off: bool) -> Result<(), String> {
    let mut list = off_list();
    list.retain(|(k, n)| !(*k == kind && n.eq_ignore_ascii_case(name)));
    if off {
        list.push((kind, String::from(name)));
    }
    let mut text = String::new();
    for (k, n) in &list {
        text.push_str(&format!("{} {}\n", k.word(), n));
    }
    let _ = VFS.create_dir("/etc");
    write_checked(OFF_FILE, text.as_bytes())?;
    *OFF.lock() = Some(list);
    seclog(&format!("turned {} the {} driver {}", if off { "off" } else { "on" }, if kind == Kind::Windows { "Windows" } else { "VEILOS" }, name));
    crate::fs::block::flush_all();
    Ok(())
}

// -----| default settings files |-----

/// The scripts VEILOS ships, as they were when this kernel was built.
const SHIPPED: &[(&str, &[u8])] = &[
    ("/config.vsh", include_bytes!("../../../storage/config.vsh")),
    ("/SHELL.VSH", include_bytes!("../../../storage/SHELL.VSH")),
    ("/ICONS.VSH", include_bytes!("../../../storage/ICONS.VSH")),
    ("/LOOK.VSH", include_bytes!("../../../storage/LOOK.VSH")),
    ("/SETTINGS.VSH", include_bytes!("../../../storage/SETTINGS.VSH")),
    ("/THEMES/DARK.VSH", include_bytes!("../../../storage/THEMES/DARK.VSH")),
    ("/THEMES/LIGHT.VSH", include_bytes!("../../../storage/THEMES/LIGHT.VSH")),
    ("/THEMES/HIGH_CONTRAST.VSH", include_bytes!("../../../storage/THEMES/HIGH_CONTRAST.VSH")),
];

/// Settings VEILOS has defaults for without a file. Not the ones that
/// protect something (accounts, the policy, owners, the firewall): going
/// back to a default there could take a protection away.
const NO_FILE: &[&str] = &[
    "/etc/display.cfg", "/etc/sound.cfg", "/etc/network.cfg", "/etc/keyboard.cfg", "/etc/timezone.cfg", "/etc/power.cfg", "/etc/brightness.cfg", "/etc/greeter.vsh",
];

/// Where the files replaced are kept: a folder for each time.
const KEPT_DIR: &str = "/etc/recovery";

pub fn shipped(path: &str) -> Option<&'static [u8]> {
    SHIPPED.iter().find(|(p, _)| p.eq_ignore_ascii_case(path)).map(|&(_, b)| b)
}

pub struct SettingsFile {
    pub path: &'static str,
    pub about: &'static str,
    /// It differs from the default (or is missing), so putting it back
    /// would change something.
    pub changed: bool,
}

pub fn settings_files() -> Vec<SettingsFile> {
    let about = |p: &str| match p {
        "/config.vsh" => "the system's settings script",
        "/SHELL.VSH" => "taskbar and Start menu",
        "/ICONS.VSH" => "the taskbar's and Start menu's icons",
        "/LOOK.VSH" => "title bars, buttons and boxes",
        "/SETTINGS.VSH" => "the Settings panel",
        "/etc/display.cfg" => "displays: modes, order, scale",
        "/etc/sound.cfg" => "volume and output",
        "/etc/network.cfg" => "network address and DNS",
        "/etc/keyboard.cfg" => "sign-in keyboard layouts",
        "/etc/timezone.cfg" => "time zone",
        "/etc/power.cfg" => "power mode",
        "/etc/brightness.cfg" => "screen brightness",
        "/etc/greeter.vsh" => "the sign-in screen's look",
        _ => "theme",
    };
    let scripts = SHIPPED.iter().map(|&(path, default)| SettingsFile {
        path, about: about(path), changed: VFS.read_file(path).map_or(true, |b| b != default),
    });
    let configs = NO_FILE.iter().map(|&path| SettingsFile { path, about: about(path), changed: VFS.stat(path).is_some() });
    scripts.chain(configs).collect()
}

/// Write a file and read it back.
fn write_checked(path: &str, data: &[u8]) -> Result<(), String> {
    VFS.write_file(path, data).map_err(|e| format!("{} couldn't be written ({:?})", path, e))?;
    match VFS.read_file(path) {
        Ok(b) if b == data => Ok(()),
        _ => Err(format!("{} doesn't read back as written", path)),
    }
}

/// Copy the files there are of `paths` into `folder`, with a list of them.
fn keep_copies(folder: &str, paths: &[&'static str]) -> Result<(), String> {
    let mut list = String::from("Files replaced by VEILOS recovery: kept as, was\n");
    for path in paths.iter().filter(|p| VFS.stat(p).is_some()) {
        let bytes = VFS.read_file(path).map_err(|e| format!("{} couldn't be read to keep a copy ({:?})", path, e))?;
        let name = path.trim_start_matches('/').replace('/', "_");
        write_checked(&format!("{}/{}", folder, name), &bytes)?;
        list.push_str(&format!("{}\t{}\n", name, path));
    }
    write_checked(&format!("{}/FILES.TXT", folder), list.as_bytes())
}

/// Put the default `paths` back. Every file there is now is copied first,
/// and nothing is replaced until all the copies are on the disk. Gives the
/// folder they are in.
pub fn restore(_admin: &Admin, paths: &[&'static str]) -> Result<String, String> {
    let dirs = |d: &str| {
        let _ = VFS.create_dir(d);
        VFS.stat(d).filter(|s| s.is_dir).map(|_| ()).ok_or_else(|| format!("{} couldn't be made", d))
    };
    dirs("/etc")?;
    dirs(KEPT_DIR)?;
    let t = crate::vsh::shell::wall_clock();
    let stamp = format!("{}/{:04}-{:02}-{:02}_{:02}{:02}{:02}", KEPT_DIR, t.year, t.month, t.day, t.hour, t.minute, t.second);
    let folder = (0..).map(|n| if n == 0 { stamp.clone() } else { format!("{}_{}", stamp, n) })
        .find(|f| VFS.stat(f).is_none()).unwrap_or(stamp);
    dirs(&folder)?;
    if let Err(e) = keep_copies(&folder, paths) {
        // Half a set of copies is no use, and takes room.
        for f in VFS.list_dir(&folder).unwrap_or_default() {
            let _ = VFS.delete_file(&format!("{}/{}", folder, f.name));
        }
        let _ = VFS.delete_file(&folder);
        return Err(format!("{}. Nothing was changed.", e));
    }
    crate::fs::block::flush_all();

    let mut done: Vec<&str> = Vec::new();
    let result = paths.iter().try_for_each(|path| {
        match shipped(path) {
            Some(default) => {
                if path.starts_with("/THEMES/") {
                    dirs("/THEMES")?;
                }
                write_checked(path, default)?;
            }
            None if VFS.stat(path).is_some() => {
                VFS.delete_file(path).map_err(|e| format!("{} couldn't be removed ({:?})", path, e))?;
            }
            None => {}
        }
        done.push(*path);
        Ok(())
    });
    crate::fs::block::flush_all();
    if !done.is_empty() {
        seclog(&format!("put default settings files back: {} (copies in {})", done.join(", "), folder));
    }
    result.map(|_| folder.clone()).map_err(|e: String| format!("{}. Copies are in {}.", e, folder))
}

// -----| RECOVERY in a terminal |-----

pub fn terminal(args: &[&str], history: &mut Vec<String>) {
    let word = |i: usize| args.get(i).map(|w| w.to_ascii_uppercase()).unwrap_or_default();
    match word(0).as_str() {
        "" | "STATUS" => {
            history.extend(super::status());
            history.push(String::from("  RECOVERY SAFE     restart in safe mode"));
            history.push(String::from("  RECOVERY DRIVERS  drivers that can be turned off"));
        }
        "SAFE" => {
            super::safe_next(true);
            crate::gui::session_end::request(crate::gui::session_end::Action::Restart);
            history.push(String::from("  Restarting in safe mode."));
        }
        "DRIVERS" => {
            for d in drivers() {
                history.push(format!("  {:<4} {}  ({})", if d.off { "off" } else { "on" }, d.name, d.about));
            }
        }
        "DRIVER" if args.len() == 3 && matches!(word(2).as_str(), "ON" | "OFF") => {
            let off = word(2) == "OFF";
            let result = Admin::of_session().and_then(|a| {
                let d = drivers().into_iter().find(|d| d.name.eq_ignore_ascii_case(args[1]))
                    .ok_or_else(|| format!("no such driver: {} (RECOVERY DRIVERS)", args[1]))?;
                set_driver(&a, d.kind, &d.name, off)
            });
            history.push(match result {
                Ok(()) => format!("  {} is turned {} from the next start.", args[1], if off { "off" } else { "on" }),
                Err(e) => format!("  RECOVERY: {}", e),
            });
        }
        _ => history.push(String::from("Usage: RECOVERY [STATUS]  RECOVERY SAFE  RECOVERY DRIVERS  RECOVERY DRIVER <name> ON|OFF   (admins)")),
    }
}
