//! The standard actions: what a package's sequence tables name, in its order.
//!
//! Windows writes down what the actions between InstallInitialize and
//! InstallFinalize do and then does it. Here each is done at its turn, in the
//! same order, and undone if a later one fails.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cab::{self, Fault, Sink, Source};
use crate::expr::version;
use crate::products::{self, Product};
use crate::session::*;
use crate::table::Row;
use crate::win::{self, File, Key, HKCR, HKCU, HKLM, HKU};
use crate::{custom, search};

/// Run the actions of a sequence table, in order.
pub fn sequence(s: &Rc<Session>, table: &str) -> Result<(), Fail> {
    let mut rows: Vec<(i32, String, String)> = s.db.rows(table)
        .filter_map(|r| Some((r.some_int("Sequence").filter(|&n| n > 0)?, r.text("Action"), r.text("Condition")))).collect();
    rows.sort();
    // Copying the files takes as long as all the rest.
    let count = rows.len();
    let weight = |action: &str| if action == "InstallFiles" { count } else { 1 };
    let total = rows.iter().map(|r| weight(&r.1)).sum();
    let mut at = 0;
    for (_, action, condition) in rows {
        s.stopped()?;
        s.ui.step(at, at + weight(&action), total);
        at += weight(&action);
        if s.holds(&condition) {
            run(s, &action)?;
        }
    }
    Ok(())
}

/// Run one action: a standard one, or one of the package's own.
pub fn run(s: &Rc<Session>, action: &str) -> Result<(), Fail> {
    if let Some(r) = s.db.find("CustomAction", "Action", action) {
        s.log(&alloc::format!("Action {action} (its own, type {})", r.int("Type")));
        return custom::run(s, action, r.int("Type"), &r.text("Source"), &r.text("Target"));
    }
    if s.db.find("Dialog", "Dialog", action).is_some() {
        return Ok(());
    }
    s.log(&alloc::format!("Action {action}"));
    if let Some(r) = s.db.find("ActionText", "Action", action) {
        s.ui.doing(&r.text("Description"));
    }
    match action {
        "AppSearch" => search::app_search(s),
        "CCPSearch" => search::ccp_search(s),
        "RMCCPSearch" => Ok(()),
        "LaunchConditions" => launch_conditions(s),
        "FindRelatedProducts" => find_related(s),
        "MigrateFeatureStates" => migrate(s),
        "RemoveExistingProducts" => remove_existing(s),
        "ValidateProductID" => {
            s.set("ProductID", if s.get("PIDKEY").is_empty() { "none" } else { "checked" });
            Ok(())
        }
        "ResolveSource" => Ok(()),
        "CostInitialize" => {
            s.load_features();
            Ok(())
        }
        "FileCost" => Ok(()),
        "CostFinalize" => {
            s.load_features();
            s.resolve_folders();
            s.choose_features();
            s.choose_components();
            Ok(())
        }
        "InstallValidate" => validate(s),
        "InstallInitialize" => {
            s.begun.set(true);
            Ok(())
        }
        "InstallFinalize" => finalize(s),
        "InstallExecute" | "InstallExecuteAgain" => Ok(()),
        "ProcessComponents" => process_components(s),
        "StopServices" | "DeleteServices" => Ok(()),
        "InstallServices" => services(s),
        "StartServices" => Ok(()),
        "InstallFiles" => install_files(s),
        "RemoveFiles" => remove_files(s),
        "DuplicateFiles" => duplicate_files(s),
        "RemoveDuplicateFiles" => remove_duplicates(s),
        "MoveFiles" => move_files(s),
        "CreateFolders" => create_folders(s),
        "RemoveFolders" => remove_folders(s),
        "CreateShortcuts" => create_shortcuts(s),
        "RemoveShortcuts" => remove_shortcuts(s),
        "WriteRegistryValues" => write_registry(s),
        "RemoveRegistryValues" => remove_registry(s),
        "WriteIniValues" => write_ini(s),
        "RemoveIniValues" => remove_ini(s),
        "WriteEnvironmentStrings" => environment(s, LOCAL),
        "RemoveEnvironmentStrings" => environment(s, ABSENT),
        "RegisterClassInfo" => classes(s, LOCAL),
        "UnregisterClassInfo" => classes(s, ABSENT),
        "RegisterProgIdInfo" => prog_ids(s, LOCAL),
        "UnregisterProgIdInfo" => prog_ids(s, ABSENT),
        "RegisterExtensionInfo" => extensions(s, LOCAL),
        "UnregisterExtensionInfo" => extensions(s, ABSENT),
        "RegisterMIMEInfo" => mime(s, LOCAL),
        "UnregisterMIMEInfo" => mime(s, ABSENT),
        "RegisterFonts" => fonts(s, LOCAL),
        "UnregisterFonts" => fonts(s, ABSENT),
        "SelfRegModules" => self_register(s, "DllRegisterServer", LOCAL),
        "SelfUnregModules" => self_register(s, "DllUnregisterServer", ABSENT),
        "RegisterProduct" => register_product(s),
        "PublishProduct" => publish_product(s),
        "PublishFeatures" => publish_features(s),
        "UnpublishFeatures" => unpublish_features(s),
        "RegisterUser" => Ok(()),
        "ScheduleReboot" | "ForceReboot" => {
            s.restart.set(true);
            Ok(())
        }
        "DisableRollback" => {
            s.set("RollbackDisabled", "1");
            Ok(())
        }
        "ExecuteAction" => sequence(s, "InstallExecuteSequence"),
        // Tables that say something these can't do yet. Going on without it is
        // what's logged, as the rest of the program is there.
        _ => {
            let table = match action {
                "RegisterTypeLibraries" | "UnregisterTypeLibraries" => "TypeLib",
                "PublishComponents" | "UnpublishComponents" => "PublishComponent",
                "RegisterComPlus" | "UnregisterComPlus" => "Complus",
                "MsiPublishAssemblies" | "MsiUnpublishAssemblies" => "MsiAssembly",
                "InstallODBC" | "RemoveODBC" => "ODBCDriver",
                "PatchFiles" => "Patch",
                "BindImage" | "AllocateRegistrySpace" | "IsolateComponents" | "SetODBCFolders" | "MsiConfigureServices" => "",
                _ => {
                    s.log(&alloc::format!("There is no action called {action}."));
                    return Ok(());
                }
            };
            if s.db.rows(table).next().is_some() {
                s.log(&alloc::format!("{action} isn't done here: its table, {table}, isn't empty."));
            }
            Ok(())
        }
    }
}

// -----| before anything changes |-----

fn launch_conditions(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("LaunchCondition") {
        if !s.holds(&r.text("Condition")) {
            return s.fail(FAILURE, &s.format(&r.text("Description")));
        }
    }
    Ok(())
}

fn find_related(s: &Session) -> Result<(), Fail> {
    if s.existing.is_some() {
        return Ok(());
    }
    for r in s.db.rows("Upgrade") {
        let attributes = r.int("Attributes");
        let (min, max) = (r.text("VersionMin"), r.text("VersionMax"));
        let property = r.text("ActionProperty");
        for p in products::related(&r.text("UpgradeCode")) {
            // (The first three numbers of a version count.)
            let three = |v: &str| { let v = version(v); [v[0], v[1], v[2]] };
            let v = three(&p.property("DisplayVersion"));
            let above = min.is_empty() || v > three(&min) || v == three(&min) && attributes & 0x100 != 0;
            let below = max.is_empty() || v < three(&max) || v == three(&max) && attributes & 0x200 != 0;
            let language = r.text("Language");
            let spoken = language.is_empty() || language.split(',').any(|l| l.trim() == p.property("Language")) != (attributes & 0x400 != 0);
            if above && below && spoken && p.code != s.code().to_uppercase() {
                s.log(&alloc::format!("{} is installed: {}", p.code, property));
                let old = s.get(&property);
                if !old.contains(&p.code) {
                    s.set(&property, &if old.is_empty() { p.code } else { old + ";" + &p.code });
                }
            }
        }
    }
    Ok(())
}

/// The products to go, with the row that says so.
fn replaced<'a>(s: &'a Session) -> impl Iterator<Item = (Row<'a>, Product)> + 'a {
    s.db.rows("Upgrade").filter(|r| r.int("Attributes") & 2 == 0).flat_map(|r| {
        s.get(&r.text("ActionProperty")).split(';').filter_map(Product::find).map(move |p| (r, p)).collect::<Vec<_>>()
    })
}

/// Keep the choice of features of the product this one replaces.
fn migrate(s: &Session) -> Result<(), Fail> {
    if s.existing.is_some() || !s.get("ADDLOCAL").is_empty() || !s.get("Preselected").is_empty() {
        return Ok(());
    }
    let old: Vec<String> = replaced(s).filter(|(r, _)| r.int("Attributes") & 1 != 0).flat_map(|(_, p)| p.features()).collect();
    if old.is_empty() {
        return Ok(());
    }
    for (name, f) in s.features.borrow_mut().iter_mut() {
        f.action = if old.contains(name) && f.level > 0 { LOCAL } else { UNKNOWN };
    }
    s.choose_components();
    Ok(())
}

fn remove_existing(s: &Rc<Session>) -> Result<(), Fail> {
    if s.existing.is_some() {
        return Ok(());
    }
    let going: Vec<(i32, String, Product)> = replaced(s).map(|(r, p)| (r.int("Attributes"), r.text("Remove"), p)).collect();
    for (attributes, features, p) in going {
        let remove = if features.is_empty() { "ALL".to_string() } else { s.format(&features) };
        let with = [("REMOVE", remove.as_str()), ("UPGRADINGPRODUCTCODE", &s.code())];
        let r = crate::engine::nested(s, &p, &with);
        s.log(&alloc::format!("Removing {} ended with {r}", p.code));
        match r {
            SUCCESS => {}
            RESTART_NEEDED => s.restart.set(true),
            _ if attributes & 4 != 0 => {}
            e => return Err(e),
        }
    }
    Ok(())
}

fn validate(s: &Session) -> Result<(), Fail> {
    if s.features.borrow().is_empty() {
        return Ok(());
    }
    // What's to be asked of a service manager can't be done.
    services(s)
}

fn services(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("ServiceInstall") {
        if s.goes(&r.text("Component_"), LOCAL) {
            let name = s.format(&r.text("DisplayName"));
            // (0x8000: the installation can't go on without it.)
            if r.int("ErrorControl") & 0x8000 != 0 {
                return s.fail(FAILURE, &alloc::format!("{name} is a Windows service, which VEILOS can't run yet."));
            }
            s.log(&alloc::format!("The service {name} isn't installed: VEILOS doesn't run services yet."));
        }
    }
    Ok(())
}

fn finalize(s: &Rc<Session>) -> Result<(), Fail> {
    s.begun.set(false);
    // Part of a larger one: that says if it's kept.
    if let Some(outer) = s.outer.as_ref().filter(|o| o.begun.get()) {
        outer.undo.borrow_mut().append(&mut s.undo.borrow_mut());
        outer.commit.borrow_mut().append(&mut s.commit.borrow_mut());
        // (What's put aside is in this one's folder.)
        let scratch = s.scratch.take();
        if let Some(f) = scratch {
            outer.note(Undo::RemoveFolder(f.trim_end_matches('\\').to_string()));
        }
        return Ok(());
    }
    for f in s.commit.take() {
        f(s);
    }
    s.keep_all();
    s.kept.set(true);
    Ok(())
}

fn process_components(s: &Session) -> Result<(), Fail> {
    let product = Product::new(&s.code(), s.per_machine());
    let me = crate::expr::packed(&product.code).unwrap_or_default();
    let all = s.components.borrow().clone();
    for c in all.values().filter(|c| !c.id.is_empty()) {
        let key = product.component_key(&c.id);
        if c.action == LOCAL {
            s.write_value(&key, &me, &win::sz(&s.key_path(c)))?;
        } else if c.action == ABSENT || c.left {
            s.remove_value(&key, &me);
            if key.names().is_empty() && key.keys().is_empty() {
                key.delete();
            }
        }
    }
    Ok(())
}

// -----| files |-----

struct Wanted {
    path: String,
    attributes: i32,
    size: i32,
}

/// Is what's at `path` to be replaced with the package's?
fn replaces(s: &Session, path: &str, row: &Row) -> bool {
    if !win::is_file(path) {
        return true;
    }
    let mode = Some(s.get("REINSTALLMODE")).filter(|m| !m.is_empty()).unwrap_or("omus".to_string()).to_lowercase();
    if mode.contains('a') {
        return true;
    }
    let new = row.text("Version");
    // (A name instead: this file goes with that one.)
    let new = if let Some(other) = s.db.find("File", "File", &new) { other.text("Version") } else { new };
    match (win::file_version(path), new.is_empty()) {
        (Some(old), false) => {
            let (old, new) = (version(&old), version(&new));
            new > old && mode.contains('o') || new == old && mode.contains('e') || new != old && mode.contains('d')
        }
        // Without a version, it's older than any with one.
        (Some(_), true) => false,
        (None, _) => true,
    }
}

struct Taker<'a> {
    s: &'a Session,
    wanted: &'a mut BTreeMap<String, Wanted>,
    /// Those being written, by their number in the cabinet.
    writing: BTreeMap<usize, (File, String, String)>,
    failed: Option<Fail>,
    done: &'a mut u64,
    total: u64,
}

impl Sink for Taker<'_> {
    fn begin(&mut self, file: usize, name: &str, _size: u32) -> bool {
        let Some(w) = self.wanted.get(name) else { return false };
        let result = place(self.s, &w.path).and_then(|at| match File::create(&at) {
            Ok(f) => Ok((f, at)),
            Err(e) => self.s.fail(FAILURE, &alloc::format!("{} could not be written (error {e}).", w.path)),
        });
        match result {
            Ok((f, at)) => {
                self.writing.insert(file, (f, at, name.to_string()));
                true
            }
            Err(e) => {
                self.failed.get_or_insert(e);
                // (The first piece of it stops everything.)
                true
            }
        }
    }
    fn data(&mut self, file: usize, bytes: &[u8]) -> bool {
        let Some((f, at, _)) = self.writing.get(&file).filter(|_| self.failed.is_none()) else { return false };
        if let Err(e) = f.write(bytes) {
            self.failed = Some(self.s.fail::<()>(FAILURE, &alloc::format!("{at} could not be written (error {e}). Is the disk full?")).unwrap_err());
            return false;
        }
        *self.done += bytes.len() as u64;
        self.s.ui.part(*self.done, self.total);
        if self.s.ui.cancelled() {
            self.failed = Some(USER_EXIT);
            return false;
        }
        true
    }
    fn end(&mut self, file: usize) -> bool {
        let Some((f, at, name)) = self.writing.remove(&file) else { return false };
        drop(f);
        let Some(w) = self.wanted.remove(&name) else { return true };
        if let Err(e) = settle(self.s, &at, &w) {
            self.failed = Some(e);
            return false;
        }
        true
    }
}

/// Make way for a file: where to write it. One in use is written beside, and
/// takes its place at the next start.
fn place(s: &Session, path: &str) -> Result<String, Fail> {
    let folder = &path[..path.rfind('\\').map_or(0, |i| i + 1)];
    s.make_folders(folder)?;
    if s.put_aside(path).is_err() {
        let beside = alloc::format!("{path}.{}.new", s.number());
        s.note(Undo::Delete(beside.clone()));
        return Ok(beside);
    }
    s.note(Undo::Delete(path.to_string()));
    Ok(path.to_string())
}

fn settle(s: &Session, at: &str, w: &Wanted) -> Result<(), Fail> {
    // Read only, hidden, system: the same as in the file system.
    if w.attributes & 7 != 0 {
        win::set_attributes(at, w.attributes as u32 & 7);
    }
    if at != w.path {
        s.log(&alloc::format!("{} is in use: it is replaced at the next start.", w.path));
        if win::rename_at_restart(at, &w.path).is_err() {
            return s.fail(FAILURE, &alloc::format!("{} is in use and could not be replaced.", w.path));
        }
        s.restart.set(true);
    }
    Ok(())
}

fn install_files(s: &Session) -> Result<(), Fail> {
    let words = s.get("MsiPackageWords").parse().unwrap_or(0);
    let mut media: Vec<(i32, i32, String)> = s.db.rows("Media").map(|r| (r.int("LastSequence"), r.int("DiskId"), r.text("Cabinet"))).collect();
    media.sort();
    let source = s.get("SourceDir");
    // The files that go in, by the cabinet they're in.
    let mut from: BTreeMap<usize, BTreeMap<String, Wanted>> = BTreeMap::new();
    let mut loose = Vec::new();
    let mut total = 0;
    for r in s.db.rows("File") {
        if !s.goes(&r.text("Component_"), LOCAL) {
            continue;
        }
        let key = r.text("File");
        let Some(path) = s.file_path(&key) else { return s.fail(PACKAGE_INVALID, &alloc::format!("The package doesn't say where {key} goes.")) };
        if !replaces(s, &path, &r) {
            s.log(&alloc::format!("{path} is kept: it is as new."));
            continue;
        }
        let w = Wanted { path, attributes: r.int("Attributes"), size: r.int("FileSize") };
        total += w.size.max(0) as u64;
        let packed = if w.attributes & 0x4000 != 0 { true } else if w.attributes & 0x2000 != 0 { false } else { words & 2 != 0 };
        let n = r.int("Sequence");
        let Some(m) = media.iter().position(|m| n <= m.0) else { return s.fail(PACKAGE_INVALID, "The package doesn't say which disk its files are on.") };
        if packed {
            from.entry(m).or_default().insert(key, w);
        } else {
            loose.push((r.text("Component_"), long(&r.text("FileName")).to_string(), w));
        }
    }
    let mut done = 0;
    for (component, name, w) in loose {
        s.stopped()?;
        let at = place(s, &w.path)?;
        let folder = source_folder(s, &s.components.borrow()[&component].dir);
        let one = [alloc::format!("{folder}{name}"), alloc::format!("{source}{name}")].into_iter().find(|f| win::is_file(f));
        let Some(one) = one else { return s.fail(FAILURE, &alloc::format!("{folder}{name} isn't there: it should be with the package.")) };
        if let Err(e) = win::copy(&one, &at) {
            return s.fail(FAILURE, &alloc::format!("{} could not be written (error {e}).", w.path));
        }
        settle(s, &at, &w)?;
        done += w.size.max(0) as u64;
        s.ui.part(done, total);
    }
    for (m, mut wanted) in from {
        let name = &media[m].2;
        let result = {
            let mut t = Taker { s, wanted: &mut wanted, writing: BTreeMap::new(), failed: None, done: &mut done, total };
            let r = if let Some(inside) = name.strip_prefix('#') {
                s.db.open_stream(inside).map(|c| unpack(&c, &mut t))
            } else {
                File::open(&alloc::format!("{source}{name}")).map(|c| unpack(&c, &mut t))
            };
            let failed = t.failed.take();
            // (Files half written are gone before what they are in is.)
            t.writing.clear();
            if let Some(e) = failed {
                return Err(e);
            }
            r
        };
        match result {
            None => return s.fail(FAILURE, &alloc::format!("{name} isn't there: it should be with the package.")),
            Some(Err(Fault::Damaged)) => return s.fail(FAILURE, &alloc::format!("The files in {name} are damaged. Download the installer again.")),
            Some(Err(_)) => return s.fail(FAILURE, &alloc::format!("The files in {name} are packed in a way VEILOS can't unpack.")),
            Some(Ok(())) => {}
        }
        if let Some(key) = wanted.keys().next() {
            return s.fail(FAILURE, &alloc::format!("The file {key} isn't in {name}."));
        }
    }
    Ok(())
}

fn unpack(c: &dyn Source, t: &mut Taker) -> Result<(), Fault> {
    cab::unpack(c, t)
}

/// Where a folder's files are in a package that isn't packed.
pub fn source_folder(s: &Session, dir: &str) -> String {
    let mut parts = Vec::new();
    let mut at = dir.to_string();
    for _ in 0..64 {
        let Some(r) = s.db.find("Directory", "Directory", &at) else { break };
        let parent = r.text("Directory_Parent");
        if parent.is_empty() || parent == at {
            break;
        }
        let names = r.text("DefaultDir");
        let name = long(names.rsplit(':').next().unwrap_or(".")).to_string();
        if name != "." {
            parts.push(name);
        }
        at = parent;
    }
    parts.iter().rev().fold(s.get("SourceDir"), |p, n| alloc::format!("{p}{n}\\"))
}

/// Names that aren't the package's own folders.
fn is_known_folder(dir: &str) -> bool {
    dir == "TARGETDIR" || crate::engine::FOLDERS.iter().any(|(n, _, _)| *n == dir) || matches!(dir, "WindowsFolder" | "SystemFolder" | "System64Folder" | "TempFolder" | "WindowsVolume")
}

/// Remove a component's folder, and those it's in, if there's nothing in them.
fn sweep(s: &Session, dir: &str) {
    let mut dir = dir.to_string();
    for _ in 0..64 {
        // (A merge module's folders are "ProgramFilesFolder.GUID".)
        if is_known_folder(dir.split('.').next().unwrap_or("")) {
            return;
        }
        let Some(path) = s.folder(&dir) else { return };
        if win::is_folder(&path) && !s.remove_folder(&path) {
            return;
        }
        let Some(r) = s.db.find("Directory", "Directory", &dir) else { return };
        dir = r.text("Directory_Parent");
    }
}

fn take_away(s: &Session, path: &str) {
    if win::is_file(path) && s.put_aside(path).is_err() {
        s.log(&alloc::format!("{path} is in use: it is deleted at the next start."));
        win::delete_at_restart(path);
        s.restart.set(true);
    }
}

fn remove_files(s: &Session) -> Result<(), Fail> {
    // What the package says goes when a component comes (1) or goes (2).
    for r in s.db.rows("RemoveFile") {
        let (component, mode) = (r.text("Component_"), r.int("InstallMode"));
        if !(mode & 1 != 0 && s.goes(&component, LOCAL) || mode & 2 != 0 && s.goes(&component, ABSENT)) {
            continue;
        }
        let Some(folder) = s.folder(&r.text("DirProperty")) else { continue };
        let mask = s.format(long(&r.text("FileName")));
        if mask.is_empty() {
            s.remove_folder(&folder);
            continue;
        }
        for (name, is_folder) in win::list(&folder, &mask) {
            if !is_folder {
                take_away(s, &alloc::format!("{folder}{name}"));
            }
        }
    }
    let mut dirs = Vec::new();
    for r in s.db.rows("File") {
        s.stopped()?;
        let component = r.text("Component_");
        if s.goes(&component, ABSENT) {
            if let Some(p) = s.file_path(&r.text("File")) {
                take_away(s, &p);
            }
            let dir = s.components.borrow()[&component].dir.clone();
            if dirs.last() != Some(&dir) {
                dirs.push(dir);
            }
        }
    }
    // The deepest first.
    dirs.sort_by_key(|d| core::cmp::Reverse(s.folder(d).map_or(0, |p| p.len())));
    dirs.dedup();
    for d in dirs {
        sweep(s, &d);
    }
    Ok(())
}

fn duplicate_name(s: &Session, r: &Row) -> Option<(String, String)> {
    let from = s.file_path(&r.text("File_"))?;
    let folder = match r.text("DestFolder") {
        d if d.is_empty() => from[..from.rfind('\\')? + 1].to_string(),
        d => s.folder(&d)?,
    };
    let name = r.text("DestName");
    let name = if name.is_empty() { from[from.rfind('\\')? + 1..].to_string() } else { long(&name).to_string() };
    Some((from, folder + &name))
}

fn duplicate_files(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("DuplicateFile").filter(|r| s.goes(&r.text("Component_"), LOCAL)) {
        let Some((from, to)) = duplicate_name(s, &r) else { continue };
        if win::is_file(&from) {
            let at = place(s, &to)?;
            if let Err(e) = win::copy(&from, &at) {
                return s.fail(FAILURE, &alloc::format!("{to} could not be written (error {e})."));
            }
            settle(s, &at, &Wanted { path: to, attributes: 0, size: 0 })?;
        }
    }
    Ok(())
}

fn remove_duplicates(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("DuplicateFile").filter(|r| s.goes(&r.text("Component_"), ABSENT)) {
        if let Some((_, to)) = duplicate_name(s, &r) {
            take_away(s, &to);
        }
    }
    Ok(())
}

fn move_files(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("MoveFile").filter(|r| s.goes(&r.text("Component_"), LOCAL)) {
        let (Some(from), Some(to)) = (s.folder(&r.text("SourceFolder")), s.folder(&r.text("DestFolder"))) else { continue };
        let name = r.text("DestName");
        for (n, _) in win::list(&from, long(&r.text("SourceName"))).into_iter().filter(|f| !f.1) {
            let target = to.clone() + if name.is_empty() { &n } else { long(&name) };
            let at = place(s, &target)?;
            if let Err(e) = win::copy(&(from.clone() + &n), &at) {
                return s.fail(FAILURE, &alloc::format!("{target} could not be written (error {e})."));
            }
            settle(s, &at, &Wanted { path: target, attributes: 0, size: 0 })?;
            if r.int("Options") & 1 != 0 {
                take_away(s, &(from.clone() + &n));
            }
        }
    }
    Ok(())
}

fn create_folders(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("CreateFolder").filter(|r| s.goes(&r.text("Component_"), LOCAL)) {
        if let Some(f) = s.folder(&r.text("Directory_")) {
            s.make_folders(&f)?;
        }
    }
    if s.db.rows("LockPermissions").next().is_some() || s.db.rows("MsiLockPermissionsEx").next().is_some() {
        s.log("Who may use the folders is as VEILOS has it for all programs: the package's own rules aren't used.");
    }
    Ok(())
}

fn remove_folders(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("CreateFolder").filter(|r| s.goes(&r.text("Component_"), ABSENT)) {
        sweep(s, &r.text("Directory_"));
    }
    Ok(())
}

// -----| shortcuts |-----

fn shortcut_path(s: &Session, r: &Row) -> Option<String> {
    let name = r.text("Name");
    let name = long(&name);
    let end = if name.to_lowercase().ends_with(".lnk") { "" } else { ".lnk" };
    Some(alloc::format!("{}{name}{end}", s.folder(&r.text("Directory_"))?))
}

/// A picture from the Icon table, kept with the product.
fn icon(s: &Session, name: &str) -> Result<String, Fail> {
    if name.is_empty() {
        return Ok(String::new());
    }
    let folder = Product::new(&s.code(), s.per_machine()).cache();
    let path = alloc::format!("{folder}{name}");
    if !win::is_file(&path) {
        let Some(data) = s.db.stream(&alloc::format!("Icon.{name}")) else { return Ok(String::new()) };
        s.make_folders(&folder)?;
        s.note(Undo::Delete(path.clone()));
        if File::create(&path).and_then(|f| f.write(&data)).is_err() {
            return Ok(String::new());
        }
    }
    Ok(path)
}

fn create_shortcuts(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("Shortcut").filter(|r| s.goes(&r.text("Component_"), LOCAL)) {
        let Some(path) = shortcut_path(s, &r) else { continue };
        let target = r.text("Target");
        let target = if target.contains('[') {
            s.format(&target)
        } else {
            // It names a feature: what the component is known by.
            let c = s.components.borrow()[&r.text("Component_")].clone();
            s.key_path(&c)
        };
        place(s, &path)?;
        let (arguments, description) = (s.format(&r.text("Arguments")), s.format(&r.text("Description")));
        let folder = Some(r.text("WkDir")).filter(|d| !d.is_empty()).and_then(|d| s.folder(&d)).unwrap_or_default();
        let icon = icon(s, &r.text("Icon_"))?;
        let made = win::make_shortcut(&path, &win::Shortcut {
            target: &target, arguments: &arguments, folder: &folder, description: &description, icon: &icon,
            icon_index: r.int("IconIndex"), show: r.int("ShowCmd"), key: r.int("Hotkey") as u16,
        });
        if let Err(e) = made {
            return s.fail(FAILURE, &alloc::format!("The shortcut {path} could not be made (error {e})."));
        }
    }
    Ok(())
}

fn remove_shortcuts(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("Shortcut").filter(|r| s.goes(&r.text("Component_"), ABSENT)) {
        if let Some(p) = shortcut_path(s, &r) {
            take_away(s, &p);
        }
        sweep(s, &r.text("Directory_"));
    }
    Ok(())
}

// -----| the registry |-----

fn root(s: &Session, n: i32) -> u32 {
    match n {
        0 => HKCR,
        1 => HKCU,
        2 => HKLM,
        3 => HKU,
        _ if s.per_machine() => HKLM,
        _ => HKCU,
    }
}

/// The key a row names, as its component's programs see it.
fn key_of(s: &Session, r: &Row, component: &str) -> Key {
    Key { root: root(s, r.int("Root")), path: s.format(&r.text("Key")).trim_matches('\\').to_string(), bits32: s.bits32(component) && win::runs_x86() }
}

/// A Registry row's value: "#5" is a number, "#x01ff" bytes, "#%" a text with
/// environment variables, "a[~]b" several texts.
fn registry_value(s: &Session, v: &str, old: impl FnOnce() -> Option<win::Value>) -> win::Value {
    if let Some(rest) = v.strip_prefix('#') {
        match rest.chars().next() {
            Some('#') => return win::sz(&s.format(rest)),
            Some('%') => return (win::EXPAND_SZ, win::units(&s.format(&rest[1..]))),
            Some('x') | Some('X') => {
                let d: Vec<u8> = s.format(&rest[1..]).chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
                let odd = d.len() % 2;
                let bytes = d[..odd].iter().copied().chain(d[odd..].chunks_exact(2).map(|p| p[0] << 4 | p[1])).collect();
                return (win::BINARY, bytes);
            }
            _ => {
                let n = s.format(rest);
                return match n.trim().parse::<i64>() {
                    Ok(n) => win::dword(n as u32),
                    Err(_) => win::sz(&alloc::format!("#{n}")),
                };
            }
        }
    }
    let v = s.format(v);
    if !v.contains('\0') {
        return win::sz(&v);
    }
    // At an end, "[~]" says that what's there already goes on there.
    let mut parts: Vec<String> = v.split('\0').filter(|p| !p.is_empty()).map(|p| p.to_string()).collect();
    if v.starts_with('\0') != v.ends_with('\0') {
        let old: Vec<String> = old().filter(|o| o.0 == win::MULTI_SZ).map_or(Vec::new(), |o| {
            let u: Vec<u16> = o.1.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u).split('\0').filter(|p| !p.is_empty() && !parts.iter().any(|q| q == p)).map(|p| p.to_string()).collect()
        });
        parts = if v.starts_with('\0') { [old, parts].concat() } else { [parts, old].concat() };
    }
    let mut data: Vec<u8> = parts.iter().flat_map(|p| win::units(p)).collect();
    data.extend([0, 0]);
    (win::MULTI_SZ, data)
}

fn write_registry(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("Registry") {
        let component = r.text("Component_");
        if !s.goes(&component, LOCAL) {
            continue;
        }
        let key = key_of(s, &r, &component);
        let (name, value) = (r.text("Name"), r.text("Value"));
        // "+", "-" and "*" without a value: the key itself.
        if value.is_empty() && matches!(name.as_str(), "+" | "-" | "*") {
            if name != "-" && key.open().is_none() {
                s.write_value(&key, "", &win::sz(""))?;
                s.remove_value(&key, "");
            }
            continue;
        }
        let name = s.format(&name);
        let v = registry_value(s, &value, || key.get(&name));
        s.write_value(&key, &name, &v)?;
    }
    Ok(())
}

fn remove_registry(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("Registry") {
        let component = r.text("Component_");
        if !s.goes(&component, ABSENT) {
            continue;
        }
        let key = key_of(s, &r, &component);
        let (name, value) = (r.text("Name"), r.text("Value"));
        if value.is_empty() && matches!(name.as_str(), "-" | "*") {
            s.remove_key(&key);
        } else if !(value.is_empty() && name == "+") {
            s.remove_value(&key, &s.format(&name));
            s.remove_empty(&key);
        }
    }
    // What goes as a component comes.
    for r in s.db.rows("RemoveRegistry") {
        let component = r.text("Component_");
        if s.goes(&component, LOCAL) {
            let key = key_of(s, &r, &component);
            match r.text("Name").as_str() {
                "-" => s.remove_key(&key),
                n => s.remove_value(&key, &s.format(n)),
            }
        }
    }
    Ok(())
}

fn ini_path(s: &Session, r: &Row) -> Option<String> {
    let dir = r.text("DirProperty");
    let folder = if dir.is_empty() { win::windows() } else { s.folder(&dir)? };
    Some(alloc::format!("{folder}{}", s.format(long(&r.text("FileName")))))
}

fn write_ini(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("IniFile").filter(|r| s.goes(&r.text("Component_"), LOCAL)) {
        let Some(path) = ini_path(s, &r) else { continue };
        let (section, key, value) = (s.format(&r.text("Section")), s.format(&r.text("Key")), s.format(&r.text("Value")));
        s.make_folders(&path[..path.rfind('\\').map_or(0, |i| i + 1)])?;
        let old = win::read_ini(&path, &section, &key);
        let value = match r.int("Action") {
            1 if !old.is_empty() => continue,
            3 if !old.is_empty() => alloc::format!("{old},{value}"),
            _ => value,
        };
        if let Err(e) = win::write_ini(&path, &section, &key, Some(&value)) {
            return s.fail(FAILURE, &alloc::format!("{path} could not be changed (error {e})."));
        }
        s.note(Undo::Custom(alloc::boxed::Box::new(move |_| {
            let _ = win::write_ini(&path, &section, &key, (!old.is_empty()).then_some(old.as_str()));
        })));
    }
    Ok(())
}

fn remove_ini(s: &Session) -> Result<(), Fail> {
    for (table, state) in [("IniFile", ABSENT), ("RemoveIniFile", LOCAL)] {
        for r in s.db.rows(table).filter(|r| s.goes(&r.text("Component_"), state)) {
            let Some(path) = ini_path(s, &r).filter(|p| win::is_file(p)) else { continue };
            let (section, key) = (s.format(&r.text("Section")), s.format(&r.text("Key")));
            let old = win::read_ini(&path, &section, &key);
            let _ = win::write_ini(&path, &section, &key, None);
            s.note(Undo::Custom(alloc::boxed::Box::new(move |_| {
                let _ = win::write_ini(&path, &section, &key, Some(&old));
            })));
        }
    }
    Ok(())
}

/// Environment variables, the PC's or the user's. In a name "=" sets it, "+"
/// makes it if there's none, "-" takes it away with the component, "!" as the
/// component comes, "*" is the PC's.
fn environment(s: &Session, state: i32) -> Result<(), Fail> {
    let mut changed = false;
    for r in s.db.rows("Environment").filter(|r| s.goes(&r.text("Component_"), state)) {
        let name = r.text("Name");
        let at = name.find(|c| !"=+-!*".contains(c)).unwrap_or(name.len());
        let (how, name) = name.split_at(at);
        let key = if how.contains('*') {
            Key::new(HKLM, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
        } else {
            Key::new(HKCU, "Environment")
        };
        let old = key.text(name);
        let value = s.format(&r.text("Value"));
        // "[~];x": what's there, then x; "x;[~]": the other way.
        let part = value.trim_matches('\0').trim_matches(';').to_string();
        let joined = value.contains('\0');
        let without = || -> Vec<String> {
            old.as_deref().unwrap_or("").split(';').filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case(&part)).map(|p| p.to_string()).collect()
        };
        let new = if state == ABSENT || how.contains('!') {
            if state == ABSENT && !how.contains('-') || old.is_none() {
                continue;
            }
            Some(without().join(";")).filter(|v| joined && !v.is_empty())
        } else if joined {
            let mut parts = without();
            if value.starts_with('\0') { parts.push(part.clone()) } else { parts.insert(0, part.clone()) }
            Some(parts.join(";"))
        } else if how.contains('+') && !how.contains('=') && old.is_some() {
            continue;
        } else {
            Some(value.clone())
        };
        match new {
            Some(v) => {
                let kind = if v.contains('%') { win::EXPAND_SZ } else { win::SZ };
                s.write_value(&key, name, &(kind, win::units(&v)))?;
            }
            None => s.remove_value(&key, name),
        }
        changed = true;
    }
    if changed {
        crate::ui::environment_changed();
    }
    Ok(())
}

// -----| kinds of files, and classes |-----

/// A key among the classes, the PC's or the user's.
fn class_key(s: &Session, component: &str, path: &str) -> Key {
    Key { root: root(s, -1), path: alloc::format!("SOFTWARE\\Classes\\{path}"), bits32: s.bits32(component) && win::runs_x86() }
}

fn class(s: &Session, component: &str, state: i32, path: &str, name: &str, value: &str) -> Result<(), Fail> {
    let key = class_key(s, component, path);
    if state == LOCAL { s.write_value(&key, name, &win::sz(value)) } else { Ok(()) }
}

fn classes(s: &Session, state: i32) -> Result<(), Fail> {
    for r in s.db.rows("Class") {
        let c = r.text("Component_");
        if !s.goes(&c, state) {
            continue;
        }
        let id = alloc::format!("CLSID\\{}", r.text("CLSID"));
        let key = class_key(s, &c, &id);
        if state == ABSENT {
            s.remove_key(&key);
            continue;
        }
        let context = r.text("Context");
        let file = s.key_path(&s.components.borrow()[&c].clone());
        class(s, &c, state, &id, "", &r.text("Description"))?;
        let argument = s.format(&r.text("Argument"));
        let command = if argument.is_empty() { file } else { alloc::format!("{file} {argument}") };
        class(s, &c, state, &alloc::format!("{id}\\{context}"), "", &command)?;
        class(s, &c, state, &alloc::format!("{id}\\{context}"), "ThreadingModel", "Both")?;
        let prog = r.text("ProgId_Default");
        if !prog.is_empty() {
            class(s, &c, state, &alloc::format!("{id}\\ProgID"), "", &prog)?;
        }
        let app = r.text("AppId_");
        if !app.is_empty() {
            class(s, &c, state, &id, "AppID", &app)?;
        }
    }
    Ok(())
}

fn prog_ids(s: &Session, state: i32) -> Result<(), Fail> {
    for r in s.db.rows("ProgId") {
        let name = r.text("ProgId");
        // Which component's it is: its class's, or the extension's.
        let class_id = r.text("Class_");
        let c = s.db.find("Class", "CLSID", &class_id).map(|c| c.text("Component_"))
            .or_else(|| s.db.find("Extension", "ProgId_", &name).map(|e| e.text("Component_")));
        let Some(c) = c.filter(|c| s.goes(c, state)) else { continue };
        if state == ABSENT {
            s.remove_key(&class_key(s, &c, &name));
            continue;
        }
        class(s, &c, state, &name, "", &r.text("Description"))?;
        if !class_id.is_empty() {
            class(s, &c, state, &alloc::format!("{name}\\CLSID"), "", &class_id)?;
        }
        let picture = icon(s, &r.text("Icon_"))?;
        if !picture.is_empty() {
            class(s, &c, state, &alloc::format!("{name}\\DefaultIcon"), "", &alloc::format!("{picture},{}", r.int("IconIndex")))?;
        }
    }
    Ok(())
}

fn extensions(s: &Session, state: i32) -> Result<(), Fail> {
    for r in s.db.rows("Extension") {
        let c = r.text("Component_");
        if !s.goes(&c, state) {
            continue;
        }
        let (ext, prog) = (alloc::format!(".{}", r.text("Extension")), r.text("ProgId_"));
        if state == ABSENT {
            let key = class_key(s, &c, &ext);
            if key.text("").is_some_and(|p| p == prog) {
                s.remove_value(&key, "");
                s.remove_empty(&key);
            }
            continue;
        }
        class(s, &c, state, &ext, "", &prog)?;
        let mime = r.text("MIME_");
        if !mime.is_empty() {
            class(s, &c, state, &ext, "Content Type", &mime)?;
        }
        let file = s.key_path(&s.components.borrow()[&c].clone());
        for v in s.db.rows("Verb").filter(|v| v.is("Extension_", &r.text("Extension"))) {
            let verb = alloc::format!("{}\\shell\\{}", if prog.is_empty() { &ext } else { &prog }, v.text("Verb"));
            let text = v.text("Command");
            if !text.is_empty() {
                class(s, &c, state, &verb, "", &text)?;
            }
            class(s, &c, state, &alloc::format!("{verb}\\command"), "", &alloc::format!("\"{file}\" {}", s.format(&v.text("Argument"))))?;
        }
    }
    Ok(())
}

fn mime(s: &Session, state: i32) -> Result<(), Fail> {
    for r in s.db.rows("MIME") {
        let ext = r.text("Extension_");
        let Some(c) = s.db.find("Extension", "Extension", &ext).map(|e| e.text("Component_")).filter(|c| s.goes(c, state)) else { continue };
        let path = alloc::format!("MIME\\Database\\Content Type\\{}", r.text("ContentType"));
        if state == ABSENT {
            s.remove_key(&class_key(s, &c, &path));
        } else {
            class(s, &c, state, &path, "Extension", &alloc::format!(".{ext}"))?;
        }
    }
    Ok(())
}

fn fonts(s: &Session, state: i32) -> Result<(), Fail> {
    let key = Key::new(HKLM, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts");
    for r in s.db.rows("Font") {
        let file = r.text("File_");
        let Some(c) = s.db.find("File", "File", &file).map(|f| f.text("Component_")).filter(|c| s.goes(c, state)) else { continue };
        let Some(path) = s.file_path(&file) else { continue };
        let title = Some(r.text("FontTitle")).filter(|t| !t.is_empty()).unwrap_or_else(|| alloc::format!("{c} (TrueType)"));
        if state == LOCAL {
            s.write_value(&key, &title, &win::sz(&path))?;
        } else {
            s.remove_value(&key, &title);
        }
    }
    Ok(())
}

fn self_register(s: &Session, function: &str, state: i32) -> Result<(), Fail> {
    for r in s.db.rows("SelfReg") {
        let file = r.text("File_");
        if s.db.find("File", "File", &file).is_some_and(|f| s.goes(&f.text("Component_"), state)) {
            if let Some(p) = s.file_path(&file) {
                if let Err(e) = custom::call_plain(&p, function) {
                    s.log(&alloc::format!("{p} did not register itself (error {e:#x})."));
                }
            }
        }
    }
    Ok(())
}

// -----| the product itself |-----

/// Is the product (still) there once this is done?
fn stays(s: &Session) -> bool {
    !s.removing()
}

fn register_product(s: &Session) -> Result<(), Fail> {
    let p = Product::new(&s.code(), s.per_machine());
    if !stays(s) {
        return Ok(());
    }
    // A copy of the package, to take it away again.
    let folder = p.cache();
    let copy = alloc::format!("{folder}{}.msi", p.code);
    if !s.package.eq_ignore_ascii_case(&copy) {
        s.make_folders(&folder)?;
        place(s, &copy)?;
        if let Err(e) = win::copy(&s.package, &copy) {
            return s.fail(FAILURE, &alloc::format!("The package could not be kept in {folder} (error {e})."));
        }
    }
    let size: i64 = s.db.rows("File").filter(|r| s.components.borrow().get(&r.text("Component_")).is_some_and(|c| c.action == LOCAL || c.installed == LOCAL)).map(|r| r.int("FileSize") as i64).sum();
    let v = version(&s.get("ProductVersion"));
    let [year, month, day, ..] = win::now();
    let picture = icon(s, &s.get("ARPPRODUCTICON"))?;
    let changes = s.get("ARPNOMODIFY").is_empty();
    let texts = [
        ("DisplayName", s.get("ProductName")),
        ("DisplayVersion", s.get("ProductVersion")),
        ("Publisher", s.get("Manufacturer")),
        ("Comments", s.get("ARPCOMMENTS")),
        ("Contact", s.get("ARPCONTACT")),
        ("HelpLink", s.get("ARPHELPLINK")),
        ("HelpTelephone", s.get("ARPHELPTELEPHONE")),
        ("InstallLocation", s.get("ARPINSTALLLOCATION")),
        ("InstallSource", s.get("SourceDir")),
        ("InstallDate", alloc::format!("{year:04}{month:02}{day:02}")),
        ("URLInfoAbout", s.get("ARPURLINFOABOUT")),
        ("URLUpdateInfo", s.get("ARPURLUPDATEINFO")),
        ("DisplayIcon", picture),
        ("UninstallString", alloc::format!("MsiExec.exe /X{}", p.code)),
        ("ModifyPath", alloc::format!("MsiExec.exe /{}{}", if changes { 'I' } else { 'X' }, p.code)),
    ];
    let numbers = [
        ("WindowsInstaller", 1),
        ("Version", v[0] << 24 | (v[1] & 0xFF) << 16 | v[2] & 0xFFFF),
        ("VersionMajor", v[0]),
        ("VersionMinor", v[1]),
        ("Language", s.get("ProductLanguage").parse().unwrap_or(0)),
        ("EstimatedSize", (size / 1024) as u32),
        ("SystemComponent", !s.get("ARPSYSTEMCOMPONENT").is_empty() as u32),
        ("NoModify", !changes as u32),
        ("NoRemove", !s.get("ARPNOREMOVE").is_empty() as u32),
        ("NoRepair", !s.get("ARPNOREPAIR").is_empty() as u32),
    ];
    for key in [p.uninstall_key(), p.properties()] {
        for (name, v) in &texts {
            if !v.is_empty() {
                s.write_value(&key, name, &win::sz(v))?;
            }
        }
        for (name, v) in numbers {
            if v != 0 || matches!(name, "VersionMajor" | "VersionMinor") {
                s.write_value(&key, name, &win::dword(v))?;
            }
        }
    }
    s.write_value(&p.properties(), "LocalPackage", &win::sz(&copy))?;
    s.write_value(&p.properties(), "ProductLanguage", &win::sz(&s.get("ProductLanguage")))?;
    let upgrade = s.get("UpgradeCode");
    if let Some(me) = crate::expr::packed(&p.code).filter(|_| crate::expr::packed(&upgrade).is_some()) {
        s.write_value(&p.upgrade_key(&upgrade), &me, &win::sz(""))?;
    }
    Ok(())
}

fn publish_product(s: &Session) -> Result<(), Fail> {
    let p = Product::new(&s.code(), s.per_machine());
    if stays(s) {
        let v = version(&s.get("ProductVersion"));
        s.write_value(&p.class_key(), "ProductName", &win::sz(&s.get("ProductName")))?;
        s.write_value(&p.class_key(), "PackageCode", &win::sz(&crate::expr::packed(&s.get("PackageCode")).unwrap_or_default()))?;
        s.write_value(&p.class_key(), "Version", &win::dword(v[0] << 24 | (v[1] & 0xFF) << 16 | v[2] & 0xFFFF))?;
        s.write_value(&p.class_key(), "Assignment", &win::dword(p.machine as u32))?;
        return Ok(());
    }
    forget(s);
    Ok(())
}

/// The product is gone: so is all that says it's there.
pub fn forget(s: &Session) {
    let Some(p) = &s.existing else { return };
    let upgrade = p.upgrade_key(&s.get("UpgradeCode"));
    if let Some(me) = crate::expr::packed(&p.code) {
        s.remove_value(&upgrade, &me);
        s.remove_empty(&upgrade);
    }
    for key in [p.uninstall_key(), p.class_key(), p.key()] {
        s.remove_key(&key);
    }
    // (The package is being read from there: it goes when that's done.)
    let folder = p.cache();
    for (name, _) in win::list(&folder, "*") {
        take_away(s, &alloc::format!("{folder}{name}"));
    }
    s.remove_folder(&folder);
}

fn publish_features(s: &Session) -> Result<(), Fail> {
    let key = Product::new(&s.code(), s.per_machine()).features_key();
    let features = s.features.borrow().clone();
    if !stays(s) {
        return Ok(());
    }
    for (name, f) in &features {
        match f.action {
            LOCAL => s.write_value(&key, name, &win::sz(&f.parent))?,
            ABSENT => s.remove_value(&key, name),
            _ => {}
        }
    }
    Ok(())
}

fn unpublish_features(s: &Session) -> Result<(), Fail> {
    if stays(s) {
        return Ok(());
    }
    forget(s);
    Ok(())
}
