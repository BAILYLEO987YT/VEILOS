//! Opening a package and carrying out what's asked of it.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::products::Product;
use crate::session::*;
use crate::table::{summary, Database};
use crate::ui::{Level, Ui};
use crate::win::{self, File};
use crate::actions;

/// The folders a package knows by name: for everyone, and for one user.
pub const FOLDERS: &[(&str, i32, i32)] = &[
    ("ProgramFilesFolder", 0x2A, 0x2A), ("ProgramFiles64Folder", 0x26, 0x26), ("CommonFilesFolder", 0x2C, 0x2C), ("CommonFiles64Folder", 0x2B, 0x2B),
    ("AppDataFolder", 0x1A, 0x1A), ("LocalAppDataFolder", 0x1C, 0x1C), ("CommonAppDataFolder", 0x23, 0x23), ("DesktopFolder", 0x19, 0x10),
    ("ProgramMenuFolder", 0x17, 0x02), ("StartMenuFolder", 0x16, 0x0B), ("StartupFolder", 0x18, 0x07), ("AdminToolsFolder", 0x2F, 0x30),
    ("TemplateFolder", 0x2D, 0x15), ("PersonalFolder", 0x05, 0x05), ("MyPicturesFolder", 0x27, 0x27), ("FontsFolder", 0x14, 0x14),
    ("SendToFolder", 0x09, 0x09), ("FavoritesFolder", 0x06, 0x06), ("NetHoodFolder", 0x13, 0x13), ("PrintHoodFolder", 0x1B, 0x1B), ("RecentFolder", 0x08, 0x08),
];

/// Files that say they're an installer: {000C1084-0000-0000-C000-000000000046}.
const INSTALLER: [u8; 16] = [0x84, 0x10, 0x0C, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];

pub fn open_database(path: &str) -> Result<Db, Fail> {
    let file = File::open(path).ok_or(PACKAGE_OPEN)?;
    let db = Database::open(file, win::decode).map_err(|_| PACKAGE_INVALID)?;
    if db.class() == INSTALLER { Ok(db) } else { Err(PACKAGE_INVALID) }
}

pub fn summary_text(db: &Db, id: u32) -> String {
    db.stream("\u{5}SummaryInformation").and_then(|s| summary(&s, id, win::decode)).unwrap_or_default()
}

/// Set what a package may ask about the PC, and what it says itself.
fn properties(db: &Db, package: &str, asked: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut p: BTreeMap<String, String> = BTreeMap::new();
    let mut put = |n: &str, v: &str| {
        if v.is_empty() { p.remove(n) } else { p.insert(n.to_string(), v.to_string()) };
    };
    for r in db.rows("Property") {
        put(&r.text("Property"), &r.text("Value"));
    }
    for (n, v) in asked {
        put(n, v);
    }
    // Windows 10 says that it's Windows 8.1 to packages.
    for (n, v) in [("VersionNT", "603"), ("WindowsBuild", "9600"), ("ServicePackLevel", "0"), ("ServicePackLevelMinor", "0"), ("MsiNTProductType", "1"),
        ("VersionMsi", "5.00"), ("VersionDatabase", "500"), ("MsiWin32AssemblySupport", "6.3.19041.1"), ("ShellAdvtSupport", "1"), ("OLEAdvtSupport", "1"), ("GPTSupport", "1"),
        ("RedirectedDllSupport", "2"), ("VersionNT64", "603"), ("Msix64", "6"), ("MsiAMD64", "6"), ("Intel", "6"), ("ScreenX", "1024"), ("ScreenY", "768"), ("ColorBits", "32")] {
        put(n, v);
    }
    let windows = win::windows();
    put("WindowsFolder", &windows);
    put("SystemFolder", &win::system());
    put("System64Folder", &win::system());
    put("TempFolder", &win::temp());
    put("WindowsVolume", "C:\\");
    put("ROOTDRIVE", "C:\\");
    put("ComputerName", &win::computer());
    put("LogonUser", &win::user());
    put("UserSID", &win::user_sid());
    let language = win::language().to_string();
    put("UserLanguageID", &language);
    put("SystemLanguageID", &language);
    let [year, month, day, hour, minute, second] = win::now();
    put("Date", &alloc::format!("{month}/{day}/{year}"));
    put("Time", &alloc::format!("{hour}:{minute:02}:{second:02}"));
    if win::is_admin() {
        for n in ["AdminUser", "Privileged", "MsiRunningElevated"] {
            put(n, "1");
        }
    }
    let folder = &package[..package.rfind('\\').map_or(0, |i| i + 1)];
    put("OriginalDatabase", package);
    put("DATABASE", package);
    if !asked.iter().any(|a| a.0 == "SourceDir") {
        put("SourceDir", folder);
    }
    put("PackageCode", summary_text(db, 9).get(..38).unwrap_or(""));
    put("MsiPackageWords", &summary_text(db, 15));
    // For everyone or for one user? "2": for everyone if that's allowed.
    let get = |p: &BTreeMap<String, String>, n: &str| p.get(n).cloned().unwrap_or_default();
    if get(&p, "ALLUSERS") == "2" {
        let one = get(&p, "MSIINSTALLPERUSER") == "1" || !win::is_admin();
        if one { p.remove("ALLUSERS") } else { p.insert("ALLUSERS".to_string(), "1".to_string()) };
    }
    p
}

/// Set the known folders, once it's known who it is for.
fn known_folders(s: &Session) {
    let machine = s.per_machine();
    for (n, everyone, one) in FOLDERS {
        let f = win::folder(if machine { *everyone } else { *one });
        s.set(n, &f);
    }
}

/// How something was asked for.
pub struct Ask<'a> {
    pub package: &'a str,
    pub properties: &'a [(&'a str, &'a str)],
    pub ui: Rc<Ui>,
    pub log: Rc<Log>,
    pub outer: Option<Rc<Session>>,
}

/// It has to be run again, by an administrator.
pub const NOT_ADMIN: Fail = 1925;

/// Open a package as a session, ready for its actions.
pub fn open(ask: Ask) -> Result<Rc<Session>, Fail> {
    let say = |why: &str, code: Fail| {
        ask.log.line(why);
        ask.ui.problem(why);
        code
    };
    let db = open_database(ask.package).map_err(|e| match e {
        PACKAGE_OPEN => say(&alloc::format!("{} could not be opened.", ask.package), e),
        _ => say(&alloc::format!("{} isn't an installer, or it is damaged.", ask.package), e),
    })?;
    // "x64;1033": what it's for.
    let template = summary_text(&db, 7);
    let machine = template.split(';').next().unwrap_or("").to_string();
    if machine.split(',').all(|m| matches!(m.trim().to_lowercase().as_str(), "arm" | "arm64" | "intel64")) && !machine.is_empty() {
        return Err(say(&alloc::format!("This installer is for another kind of processor ({machine})."), PLATFORM));
    }
    if ask.properties.iter().any(|(n, v)| *n == "TRANSFORMS" && !v.is_empty()) {
        return Err(say("Transforms (.mst files) aren't supported.", TRANSFORM));
    }
    let properties = properties(&db, ask.package, ask.properties);
    let existing = properties.get("ProductCode").and_then(|c| Product::find(c));
    let s = Rc::new(Session {
        db, package: ask.package.to_string(), properties: RefCell::new(properties), folders: Default::default(), components: Default::default(),
        features: Default::default(), existing, undo: Default::default(), commit: Default::default(), told: Default::default(), ui: ask.ui, log: ask.log,
        begun: Cell::new(false), kept: Cell::new(false), costed: Cell::new(false), restart: Cell::new(false), outer: ask.outer, scratch: Default::default(), counter: Cell::new(0),
    });
    if let Some(p) = &s.existing {
        s.set("Installed", "1");
        s.set("ProductState", "5");
        // It's changed for whom it was installed.
        s.set("ALLUSERS", if p.machine { "1" } else { "" });
    } else {
        s.set("ProductState", "-1");
    }
    s.set("UILevel", match s.ui.level { Level::None => "2", Level::Basic => "3", Level::Full => "5" });
    known_folders(&s);
    s.log(&alloc::format!("{} {} {}: {}", s.get("ProductName"), s.get("ProductVersion"), s.code(), ask.package));
    Ok(s)
}

/// Do what the session's properties ask for; undo it if it can't be done.
pub fn carry_out(s: &Rc<Session>) -> u32 {
    let mut r = if s.per_machine() && !win::is_admin() { Err(NOT_ADMIN) } else { actions::sequence(s, "InstallExecuteSequence") };
    // (A package may leave this out.)
    if r.is_ok() && s.begun.get() {
        r = actions::run(s, "InstallFinalize");
    }
    if let Err(e) = r {
        if s.get("RollbackDisabled").is_empty() {
            if !s.undo.borrow().is_empty() {
                s.log("Putting everything back as it was.");
                s.ui.doing("Putting everything back as it was");
            }
            s.undo_all();
        } else {
            s.keep_all();
        }
        s.commit.borrow_mut().clear();
        s.begun.set(false);
        s.clean_up();
        s.log(&alloc::format!("It ended with error {e}."));
        return e;
    }
    if s.outer.is_none() || !s.undo.borrow().is_empty() {
        s.keep_all();
    }
    s.clean_up();
    s.log("It ended well.");
    if s.restart.get() { RESTART_NEEDED } else { SUCCESS }
}

/// Do something to an installed product as part of installing another.
pub fn nested(outer: &Rc<Session>, p: &Product, with: &[(&str, &str)]) -> u32 {
    let ask = Ask { package: &p.property("LocalPackage"), properties: with, ui: outer.ui.clone(), log: outer.log.clone(), outer: Some(outer.clone()) };
    match open(ask) {
        Ok(s) => carry_out(&s),
        Err(e) => e,
    }
}

/// "NAME=value NAME2="two words"" as names and values. None: it isn't that.
pub fn parse_properties(s: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        let (name, after) = rest.split_once('=')?;
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
            return None;
        }
        // Inside quotes "" is one.
        let (mut value, mut quoted, mut n) = (String::new(), false, 0);
        let mut c = after.char_indices().peekable();
        while let Some((i, ch)) = c.next() {
            n = i + ch.len_utf8();
            match ch {
                '"' if quoted && c.peek().is_some_and(|p| p.1 == '"') => {
                    value.push('"');
                    c.next();
                    n += 1;
                }
                '"' => quoted = !quoted,
                ' ' | '\t' if !quoted => break,
                ch => value.push(ch),
            }
        }
        out.push((name.to_uppercase(), value));
        rest = after[n..].trim_start();
    }
    Some(out)
}
