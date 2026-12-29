//! One package being installed, changed or removed: its properties, what is
//! to happen to its features and components, and what has been done that can
//! be undone.
//!
//! Custom actions call back in while an action runs, so everything here is
//! reached through `&self`, and nothing is borrowed while they do.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::expr::{self, Names};
use crate::products::{self, Product};
use crate::table::Database;
use crate::ui::Ui;
use crate::win::{self, File, Key, Value};

pub type Db = Database<File>;
/// A Windows error number.
pub type Fail = u32;

pub const SUCCESS: u32 = 0;
pub const USER_EXIT: Fail = 1602;
pub const FAILURE: Fail = 1603;
pub const UNKNOWN_PRODUCT: Fail = 1605;
pub const PACKAGE_OPEN: Fail = 1619;
pub const PACKAGE_INVALID: Fail = 1620;
pub const TRANSFORM: Fail = 1624;
pub const PLATFORM: Fail = 1633;
pub const RESTART_NEEDED: u32 = 3010;

// Install states.
pub const UNKNOWN: i32 = -1;
pub const ABSENT: i32 = 2;
pub const LOCAL: i32 = 3;

#[derive(Clone)]
pub struct Component {
    /// Its GUID; none: it's not kept track of.
    pub id: String,
    pub dir: String,
    pub attributes: i32,
    pub key_path: String,
    /// What it is now, and is to be (UNKNOWN: as it is).
    pub installed: i32,
    pub action: i32,
    /// Its condition is true.
    pub wanted: bool,
    /// It goes from this product, but another one has it too, or it's to stay.
    pub left: bool,
}

impl Component {
    pub fn bits64(&self) -> bool {
        self.attributes & 0x100 != 0
    }
}

#[derive(Clone)]
pub struct Feature {
    pub parent: String,
    pub level: i32,
    pub attributes: i32,
    pub installed: i32,
    pub action: i32,
}

/// Something done, by how it's undone.
pub enum Undo {
    Delete(String),
    /// Move back what was put aside.
    Restore { aside: String, to: String },
    RemoveFolder(String),
    MakeFolder(String),
    Value { key: Key, name: String, old: Option<Value> },
    RemoveKey(Key),
    Custom(Box<dyn Fn(&Session)>),
}

pub struct Session {
    pub db: Db,
    /// The .msi file.
    pub package: String,
    pub properties: RefCell<BTreeMap<String, String>>,
    /// Where each folder of the Directory table is, with a backslash after it.
    pub folders: RefCell<BTreeMap<String, String>>,
    pub components: RefCell<BTreeMap<String, Component>>,
    pub features: RefCell<BTreeMap<String, Feature>>,
    /// The product as it's installed now.
    pub existing: Option<Product>,
    pub undo: RefCell<Vec<Undo>>,
    /// Custom actions for once everything is done.
    pub commit: RefCell<Vec<Box<dyn Fn(&Session)>>>,
    /// While a deferred custom action runs, what it's told; it sees nothing
    /// else of the session.
    pub told: RefCell<Option<String>>,
    pub ui: Rc<Ui>,
    pub log: Rc<Log>,
    /// Between InstallInitialize and InstallFinalize.
    pub begun: Cell<bool>,
    /// Everything is done and kept: nothing after this undoes it.
    pub kept: Cell<bool>,
    pub costed: Cell<bool>,
    pub restart: Cell<bool>,
    /// The one that replaces this product, or is replaced by it.
    pub outer: Option<Rc<Session>>,
    /// A folder for its own files, made when first asked for.
    pub scratch: RefCell<Option<String>>,
    pub counter: Cell<u32>,
}

/// The log: a file if there's to be one, and the debugger.
pub struct Log {
    pub file: Option<File>,
}

impl Log {
    pub fn line(&self, s: &str) {
        if let Some(f) = &self.file {
            let _ = f.write(alloc::format!("{s}\r\n").as_bytes());
        }
        let t = win::milliseconds();
        win::debug(&alloc::format!("msi: {:03}.{:03} {s}", t / 1000 % 1000, t % 1000));
    }
}

impl Names for Session {
    fn property(&self, name: &str) -> String {
        self.get(name)
    }
    fn environment(&self, name: &str) -> String {
        win::environment(name)
    }
    fn feature(&self, name: &str, action: bool) -> Option<i32> {
        self.features.borrow().get(name).map(|f| if action { f.action } else { f.installed })
    }
    fn component(&self, name: &str, action: bool) -> Option<i32> {
        self.components.borrow().get(name).map(|c| if action { c.action } else { c.installed })
    }
    fn file(&self, key: &str) -> Option<String> {
        self.file_path(key)
    }
    fn component_folder(&self, key: &str) -> Option<String> {
        let dir = self.components.borrow().get(key).map(|c| c.dir.clone())?;
        self.folder(&dir)
    }
}

/// "short|long" names: the long one.
pub fn long(name: &str) -> &str {
    name.rsplit('|').next().unwrap_or(name)
}

impl Session {
    pub fn get(&self, name: &str) -> String {
        self.properties.borrow().get(name).cloned().unwrap_or_default()
    }

    /// Set a property; one that's empty isn't set.
    pub fn set(&self, name: &str, value: &str) {
        let mut p = self.properties.borrow_mut();
        if value.is_empty() {
            p.remove(name);
        } else {
            p.insert(name.to_string(), value.to_string());
        }
    }

    pub fn format(&self, s: &str) -> String {
        // (Most have nothing to fill in.)
        if s.contains(['[', '{']) { expr::format(s, self) } else { s.to_string() }
    }

    pub fn log(&self, s: &str) {
        self.log.line(s);
    }

    /// Something went wrong: say what, and stop with `code`.
    pub fn fail<T>(&self, code: Fail, why: &str) -> Result<T, Fail> {
        self.log(why);
        self.ui.problem(why);
        Err(code)
    }

    pub fn stopped(&self) -> Result<(), Fail> {
        if self.ui.cancelled() {
            self.log("The person cancelled it.");
            return Err(USER_EXIT);
        }
        Ok(())
    }

    pub fn holds(&self, condition: &str) -> bool {
        expr::holds(condition, self).unwrap_or_else(|| {
            self.log(&alloc::format!("This condition makes no sense: {condition}"));
            false
        })
    }

    pub fn per_machine(&self) -> bool {
        !self.get("ALLUSERS").is_empty()
    }

    pub fn code(&self) -> String {
        self.get("ProductCode")
    }

    /// Is the product being taken away altogether?
    pub fn removing(&self) -> bool {
        self.existing.is_some() && self.features.borrow().values().all(|f| f.action == ABSENT || f.installed != LOCAL && f.action != LOCAL)
    }

    // -----| folders |-----

    pub fn folder(&self, dir: &str) -> Option<String> {
        if let Some(f) = self.folders.borrow().get(dir) {
            return Some(f.clone());
        }
        Some(self.get(dir)).filter(|f| !f.is_empty()).map(slashed)
    }

    /// Work out where every folder is.
    pub fn resolve_folders(&self) {
        let mut target = self.get("TARGETDIR");
        if target.is_empty() {
            target = self.get("ROOTDRIVE");
        }
        self.set("TARGETDIR", &slashed(target));
        let rows: BTreeMap<String, (String, String)> = self.db.rows("Directory")
            .map(|r| (r.text("Directory"), (r.text("Directory_Parent"), r.text("DefaultDir")))).collect();
        let mut done: BTreeMap<String, String> = BTreeMap::new();
        for dir in rows.keys() {
            // Up to one that's known, then down again.
            let mut chain = Vec::new();
            let mut at = dir.as_str();
            let mut path = loop {
                if let Some(p) = done.get(at) {
                    break p.clone();
                }
                let set = self.get(at);
                if !set.is_empty() {
                    let p = slashed(set);
                    done.insert(at.to_string(), p.clone());
                    break p;
                }
                let Some((parent, _)) = rows.get(at) else { break self.get("TARGETDIR") };
                chain.push(at);
                if parent.is_empty() || parent == at || chain.len() > rows.len() {
                    break self.get("TARGETDIR");
                }
                at = parent;
            };
            for d in chain.into_iter().rev() {
                let (parent, name) = &rows[d];
                let name = long(name.split(':').next().unwrap_or("."));
                if name != "." && !parent.is_empty() && parent != d {
                    path = alloc::format!("{path}{name}\\");
                }
                done.insert(d.to_string(), path.clone());
            }
        }
        for (d, p) in &done {
            self.set(d, p);
        }
        *self.folders.borrow_mut() = done;
        self.costed.set(true);
    }

    /// Put a folder, and what's under it, somewhere else.
    pub fn move_folder(&self, dir: &str, to: &str) -> Result<(), Fail> {
        let to = slashed(win::full_path(&self.format(to)));
        let old = self.folders.borrow().get(dir).cloned();
        self.set(dir, &to);
        let Some(old) = old else { return Ok(()) };
        // Those that are under it in the table.
        let mut under = Vec::from([dir.to_string()]);
        let mut n = 0;
        while let Some(d) = under.get(n).cloned() {
            n += 1;
            for r in self.db.rows("Directory").filter(|r| r.is("Directory_Parent", &d)) {
                let child = r.text("Directory");
                if !under.contains(&child) {
                    under.push(child);
                }
            }
        }
        for d in under {
            let moved = self.folders.borrow().get(&d).and_then(|p| Some(to.clone() + p.strip_prefix(old.as_str())?));
            if let Some(p) = moved {
                self.set(&d, &p);
                self.folders.borrow_mut().insert(d, p);
            }
        }
        Ok(())
    }

    /// Where a file of the File table goes.
    pub fn file_path(&self, key: &str) -> Option<String> {
        let row = self.db.find("File", "File", key)?;
        let dir = self.components.borrow().get(&row.text("Component_")).map(|c| c.dir.clone())?;
        Some(self.folder(&dir)? + long(&row.text("FileName")))
    }

    /// What a component is known by: the file, folder or registry value whose
    /// being there says that it is.
    pub fn key_path(&self, c: &Component) -> String {
        if c.key_path.is_empty() {
            return self.folder(&c.dir).unwrap_or_default();
        }
        if c.attributes & 4 != 0 {
            let Some(r) = self.db.find("Registry", "Registry", &c.key_path) else { return String::new() };
            let root = match r.int("Root") {
                -1 => if self.per_machine() { 2 } else { 1 },
                n => n,
            };
            return alloc::format!("{:02}:\\{}\\{}", root + if c.bits64() { 20 } else { 0 }, self.format(&r.text("Key")), self.format(&r.text("Name")));
        }
        self.file_path(&c.key_path).unwrap_or_default()
    }

    // -----| features and components |-----

    pub fn load_features(&self) {
        let old = self.existing.as_ref().map(|p| p.features()).unwrap_or_default();
        *self.features.borrow_mut() = self.db.rows("Feature").map(|r| {
            let name = r.text("Feature");
            // The last of its conditions that's true says its level.
            let level = self.db.rows("Condition").filter(|c| c.is("Feature_", &name) && self.holds(&c.text("Condition"))).last()
                .map_or(r.int("Level"), |c| c.int("Level"));
            let installed = if old.contains(&name) { LOCAL } else { ABSENT };
            (name, Feature { parent: r.text("Feature_Parent"), level, attributes: r.int("Attributes"), installed, action: UNKNOWN })
        }).collect();
        let mine = self.existing.as_ref().map(|p| p.components()).unwrap_or_default();
        let machine = self.per_machine();
        *self.components.borrow_mut() = self.db.rows("Component").map(|r| {
            let id = r.text("ComponentId");
            let installed = if !id.is_empty() && (mine.contains(&id) || products::has_component(&id, machine)) { LOCAL } else { ABSENT };
            (r.text("Component"), Component {
                id, dir: r.text("Directory_"), attributes: r.int("Attributes"), key_path: r.text("KeyPath"),
                installed, action: UNKNOWN, wanted: self.holds(&r.text("Condition")), left: false,
            })
        }).collect();
    }

    /// Say what is to happen to each feature, from what was asked for.
    pub fn choose_features(&self) {
        let list = |p: &str| -> Vec<String> { self.get(p).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() };
        let all = |l: &[String]| l.iter().any(|s| s.eq_ignore_ascii_case("ALL"));
        let (add, remove, again) = ([list("ADDLOCAL"), list("ADDSOURCE"), list("ADDDEFAULT"), list("ADVERTISE")].concat(), list("REMOVE"), list("REINSTALL"));
        let level = self.get("INSTALLLEVEL").parse().unwrap_or(1).max(1);
        let first = self.existing.is_none();
        let mut f = self.features.borrow_mut();
        let names: Vec<String> = f.keys().cloned().collect();
        for n in &names {
            let Some(x) = f.get_mut(n) else { continue };
            // (Level 0: it's not offered.)
            let on = x.level > 0;
            x.action = if all(&remove) || remove.contains(n) {
                if x.installed == LOCAL || first { ABSENT } else { UNKNOWN }
            } else if on && (all(&add) || add.contains(n)) {
                LOCAL
            } else if first && add.is_empty() && on && x.level <= level || x.installed == LOCAL && (all(&again) || again.contains(n)) {
                LOCAL
            } else {
                UNKNOWN
            };
        }
        // One asked for brings those it's in; one whose feature isn't there
        // goes too.
        for n in &names {
            let asked = add.contains(n);
            let mut at = n.clone();
            for _ in 0..names.len() {
                let Some(parent) = f.get(&at).map(|x| x.parent.clone()).filter(|p| !p.is_empty() && *p != at) else { break };
                let Some(p) = f.get(&parent) else { break };
                let there = p.action == LOCAL || p.action == UNKNOWN && p.installed == LOCAL;
                if !there {
                    if asked && p.level > 0 && p.action != ABSENT {
                        if let Some(p) = f.get_mut(&parent) {
                            p.action = LOCAL;
                        }
                    } else if let Some(x) = f.get_mut(n) {
                        x.action = if x.installed == LOCAL { ABSENT } else { UNKNOWN };
                    }
                }
                at = parent;
            }
        }
        // Those that follow the feature they're in.
        for n in &names {
            let Some(x) = f.get(n).filter(|x| x.attributes & 2 != 0 && !x.parent.is_empty() && x.level > 0) else { continue };
            if let Some(a) = f.get(&x.parent).map(|p| p.action).filter(|&a| a == LOCAL) {
                if let Some(x) = f.get_mut(n) {
                    x.action = a;
                }
            }
        }
    }

    /// What follows for the components.
    pub fn choose_components(&self) {
        let features = self.features.borrow();
        let mut of: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in self.db.rows("FeatureComponents") {
            of.entry(r.text("Component_")).or_default().push(r.text("Feature_"));
        }
        let mine = self.existing.as_ref().map(|p| p.components()).unwrap_or_default();
        let code = self.code();
        for (name, c) in self.components.borrow_mut().iter_mut() {
            let of: Vec<&Feature> = of.get(name).into_iter().flatten().filter_map(|n| features.get(n)).collect();
            let had = mine.contains(&c.id);
            let install = of.iter().any(|f| f.action == LOCAL);
            let keep = of.iter().any(|f| f.installed == LOCAL && f.action != ABSENT);
            (c.action, c.left) = (UNKNOWN, false);
            if install && (c.wanted || had && c.attributes & 0x40 == 0) {
                c.action = LOCAL;
            } else if had && (!install && !keep || c.attributes & 0x40 != 0 && !c.wanted) {
                // Permanent, or another product's too.
                c.left = c.attributes & 0x10 != 0 || products::others_have(&c.id, &code);
                if !c.left {
                    c.action = ABSENT;
                }
            }
        }
    }

    /// Is a component to be put in (or taken out)?
    pub fn goes(&self, component: &str, action: i32) -> bool {
        self.components.borrow().get(component).is_some_and(|c| c.action == action)
    }

    pub fn bits32(&self, component: &str) -> bool {
        self.components.borrow().get(component).is_some_and(|c| !c.bits64())
    }

    // -----| changes that can be undone |-----

    pub fn note(&self, u: Undo) {
        self.undo.borrow_mut().push(u);
    }

    /// Make a folder and those it's in.
    pub fn make_folders(&self, path: &str) -> Result<(), Fail> {
        let path = path.trim_end_matches('\\');
        if path.len() <= 2 || win::is_folder(path) {
            return Ok(());
        }
        if let Some((up, _)) = path.rsplit_once('\\') {
            self.make_folders(up)?;
        }
        match win::make_folder(path) {
            Ok(()) => {
                self.note(Undo::RemoveFolder(path.to_string()));
                Ok(())
            }
            Err(_) if win::is_folder(path) => Ok(()),
            Err(e) => self.fail(FAILURE, &alloc::format!("The folder {path} could not be made (error {e}).")),
        }
    }

    pub fn remove_folder(&self, path: &str) -> bool {
        let gone = win::remove_folder(path.trim_end_matches('\\'));
        if gone {
            self.note(Undo::MakeFolder(path.trim_end_matches('\\').to_string()));
        }
        gone
    }

    /// The session's own folder, for files that go when it ends.
    pub fn scratch(&self) -> Result<String, Fail> {
        if let Some(s) = self.scratch.borrow().clone() {
            return Ok(s);
        }
        let base = alloc::format!("{}msi{:x}", win::temp(), unsafe { win::GetCurrentProcessId() });
        for n in 0..1000 {
            let path = alloc::format!("{base}-{n}");
            if win::make_folder(&path).is_ok() {
                let path = path + "\\";
                *self.scratch.borrow_mut() = Some(path.clone());
                return Ok(path);
            }
        }
        self.fail(FAILURE, "There is nowhere for temporary files.")
    }

    pub fn number(&self) -> u32 {
        self.counter.set(self.counter.get() + 1);
        self.counter.get()
    }

    /// Take a file away, so that it can be put back.
    pub fn put_aside(&self, path: &str) -> Result<(), Fail> {
        if !win::is_file(path) {
            return Ok(());
        }
        // (Some in each folder: finding a name takes as long as its folder is.)
        let n = self.number();
        let folder = alloc::format!("{}{}", self.scratch()?, n / 64);
        let _ = win::make_folder(&folder);
        let aside = alloc::format!("{folder}\\{n}.old");
        let read_only = win::attributes(path).is_some_and(|a| a & 1 != 0);
        if read_only {
            win::set_attributes(path, 0x80);
        }
        if win::rename(path, &aside).is_ok() {
            self.note(Undo::Restore { aside, to: path.to_string() });
            return Ok(());
        }
        // On another volume, beside it.
        let aside = alloc::format!("{path}.{}.old", self.number());
        match win::rename(path, &aside) {
            Ok(()) => {
                self.note(Undo::Restore { aside, to: path.to_string() });
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub fn write_value(&self, key: &Key, name: &str, value: &Value) -> Result<(), Fail> {
        // The keys that aren't there yet.
        let mut new = Vec::new();
        let mut k = key.clone();
        while k.open().is_none() {
            new.push(k.clone());
            match k.path.rsplit_once('\\') {
                Some((up, _)) => k.path = up.to_string(),
                None => break,
            }
        }
        let old = key.get(name);
        if let Err(e) = key.set(name, value) {
            return self.fail(FAILURE, &alloc::format!("The registry value {}\\{} could not be written (error {e}).", key.path, name));
        }
        for k in new.into_iter().rev() {
            self.note(Undo::RemoveKey(k));
        }
        self.note(Undo::Value { key: key.clone(), name: name.to_string(), old });
        Ok(())
    }

    pub fn remove_value(&self, key: &Key, name: &str) {
        if let Some(old) = key.get(name) {
            if key.remove(name) {
                self.note(Undo::Value { key: key.clone(), name: name.to_string(), old: Some(old) });
            }
        }
    }

    /// Delete a key and all that's in it.
    pub fn remove_key(&self, key: &Key) {
        for k in key.keys() {
            self.remove_key(&key.under(&k));
        }
        for n in key.names() {
            self.remove_value(key, &n);
        }
        key.delete();
    }

    /// Delete a key, and those it's in, for as long as there's nothing in them.
    pub fn remove_empty(&self, key: &Key) {
        let mut key = key.clone();
        while key.open().is_some() && key.keys().is_empty() && key.names().is_empty() && key.path.contains('\\') && key.delete() {
            match key.path.rsplit_once('\\') {
                Some((up, _)) => key.path = up.to_string(),
                None => return,
            }
        }
    }

    /// Put everything back as it was.
    pub fn undo_all(&self) {
        loop {
            let Some(u) = self.undo.borrow_mut().pop() else { break };
            match u {
                Undo::Delete(p) => {
                    let _ = win::delete(&p);
                }
                Undo::Restore { aside, to } => {
                    if win::rename(&aside, &to).is_err() {
                        self.log(&alloc::format!("{to} could not be put back; it is in {aside}."));
                    }
                }
                Undo::RemoveFolder(p) => {
                    win::remove_folder(&p);
                }
                Undo::MakeFolder(p) => {
                    let _ = win::make_folder(&p);
                }
                Undo::Value { key, name, old: Some(v) } => {
                    let _ = key.set(&name, &v);
                }
                Undo::Value { key, name, old: None } => {
                    key.remove(&name);
                }
                Undo::RemoveKey(k) => {
                    k.delete();
                }
                Undo::Custom(f) => f(self),
            }
        }
    }

    /// Everything is done: nothing will be undone.
    pub fn keep_all(&self) {
        for u in self.undo.take() {
            if let Undo::Restore { aside, .. } = u {
                if win::delete(&aside).is_err() {
                    win::delete_at_restart(&aside);
                }
            }
        }
    }

    pub fn clean_up(&self) {
        let Some(s) = self.scratch.take() else { return };
        let delete = |p: &str| {
            if win::delete(p).is_err() {
                win::delete_at_restart(p);
            }
        };
        for (name, is_folder) in win::list(&s, "*") {
            let p = s.clone() + &name;
            if !is_folder {
                delete(&p);
                continue;
            }
            for (inner, _) in win::list(&alloc::format!("{p}\\"), "*") {
                delete(&alloc::format!("{p}\\{inner}"));
            }
            if !win::remove_folder(&p) {
                win::delete_at_restart(&p);
            }
        }
        if !win::remove_folder(s.trim_end_matches('\\')) {
            win::delete_at_restart(s.trim_end_matches('\\'));
        }
    }
}

pub fn slashed(mut s: String) -> String {
    if !s.is_empty() && !s.ends_with('\\') {
        s.push('\\');
    }
    s
}
