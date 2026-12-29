//! msi.dll's functions: what installers' custom actions, and programs that
//! install packages, call.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell as Slot, RefCell};

use crate::dllrt::Lock;
use crate::engine::{self, Ask};
use crate::expr::{self, Names};
use crate::products::{self, Product};
use crate::session::*;
use crate::sql::{self, Query};
use crate::table::{Cell, Column, KEY};
use crate::ui::{Level, Ui};
use crate::{actions, run, win};

type Handle = u32;

const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const MORE_DATA: u32 = 234;
const NO_MORE_ITEMS: u32 = 259;
const UNKNOWN_FEATURE: u32 = 1606;
const UNKNOWN_COMPONENT: u32 = 1607;
const UNKNOWN_PROPERTY: u32 = 1608;
const BAD_QUERY: u32 = 1615;
const FUNCTION_FAILED: u32 = 1627;
const NULL_INTEGER: i32 = i32::MIN;

// -----| handles |-----

#[derive(Clone)]
enum Database {
    Own(Rc<Db>),
    Of(Rc<Session>),
}

impl Database {
    fn db(&self) -> &Db {
        match self {
            Database::Own(d) => d,
            Database::Of(s) => &s.db,
        }
    }
}

struct View {
    database: Database,
    query: Query,
    rows: RefCell<Vec<Vec<Cell>>>,
    next: Slot<usize>,
}

#[derive(Clone, Default)]
enum Field {
    #[default]
    Null,
    Int(i32),
    Text(String),
    /// Bytes, and how many have been read.
    Stream(Vec<u8>, usize),
}

impl Field {
    fn text(&self) -> String {
        match self {
            Field::Int(n) => n.to_string(),
            Field::Text(t) => t.clone(),
            _ => String::new(),
        }
    }
}

type Record = RefCell<Vec<Field>>;

#[derive(Clone)]
enum Object {
    Session(Rc<Session>),
    Database(Database),
    View(Rc<View>),
    Record(Rc<Record>),
    Summary(Database),
}

struct Table {
    objects: BTreeMap<Handle, Object>,
    last: Handle,
}

// Packages are installed by one thread, which custom actions are called on.
unsafe impl Send for Table {}

static HANDLES: Lock<Table> = Lock::new(Table { objects: BTreeMap::new(), last: 0 });

fn give(o: Object) -> Handle {
    let mut t = HANDLES.lock();
    t.last = t.last.wrapping_add(1).max(1);
    let h = t.last;
    t.objects.insert(h, o);
    h
}

fn object(h: Handle) -> Option<Object> {
    HANDLES.lock().objects.get(&h).cloned()
}

fn session(h: Handle) -> Result<Rc<Session>, u32> {
    match object(h) {
        Some(Object::Session(s)) => Ok(s),
        _ => Err(INVALID_HANDLE),
    }
}

fn record(h: Handle) -> Result<Rc<Record>, u32> {
    match object(h) {
        Some(Object::Record(r)) => Ok(r),
        _ => Err(INVALID_HANDLE),
    }
}

/// A handle to a session for a custom action.
pub fn lend(s: &Session) -> Handle {
    // Sessions are only ever made in an Rc (engine::open).
    let rc = unsafe {
        Rc::increment_strong_count(s as *const Session);
        Rc::from_raw(s as *const Session)
    };
    give(Object::Session(rc))
}

#[no_mangle]
pub extern "system" fn MsiCloseHandle(h: Handle) -> u32 {
    if h == 0 {
        return SUCCESS;
    }
    // (It's dropped once the table is free again: a session's own handles.)
    let o = HANDLES.lock().objects.remove(&h);
    if o.is_some() { SUCCESS } else { INVALID_HANDLE }
}

#[no_mangle]
pub extern "system" fn MsiCloseAllHandles() -> u32 {
    let all = core::mem::take(&mut HANDLES.lock().objects);
    all.len() as u32
}

// -----| texts, in UTF-16 or in single bytes |-----

trait Letter: Copy + Default + PartialEq {
    fn read(s: &[Self]) -> String;
    fn write(s: &str) -> Vec<Self>;
}

impl Letter for u16 {
    fn read(s: &[u16]) -> String {
        String::from_utf16_lossy(s)
    }
    fn write(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
}

impl Letter for u8 {
    fn read(s: &[u8]) -> String {
        win::decode(s, 0)
    }
    fn write(s: &str) -> Vec<u8> {
        win::encode(s)
    }
}

unsafe fn input<C: Letter>(p: *const C) -> String {
    if p.is_null() {
        return String::new();
    }
    let n = (0..).position(|i| unsafe { *p.add(i) } == C::default()).unwrap_or(0);
    C::read(unsafe { core::slice::from_raw_parts(p, n) })
}

/// Give a text the way all of these do: as much as there's room for, and how
/// long it is.
unsafe fn output<C: Letter>(s: &str, to: *mut C, size: *mut u32) -> u32 {
    let s = C::write(s);
    if size.is_null() {
        return if to.is_null() { SUCCESS } else { INVALID_PARAMETER };
    }
    let room = unsafe { *size } as usize;
    unsafe { *size = s.len() as u32 };
    if to.is_null() {
        return SUCCESS;
    }
    let n = s.len().min(room.saturating_sub(1));
    if room > 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), to, n);
            *to.add(n) = C::default();
        }
    }
    if n < s.len() || room == 0 { MORE_DATA } else { SUCCESS }
}

/// A GUID, 38 letters into a buffer of 39.
unsafe fn output_code<C: Letter>(s: &str, to: *mut C) {
    let s = C::write(s);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), to, s.len().min(38));
        *to.add(s.len().min(38)) = C::default();
    }
}

macro_rules! both {
    ($($wide:ident $narrow:ident = $f:ident($($p:ident: $t:ty),*) $(-> $r:ty)?;)*) => {
        mod wide_names {
            use super::*;
            #[allow(dead_code)]
            type C = u16;
            $(#[no_mangle] pub unsafe extern "system" fn $wide($($p: $t),*) $(-> $r)? { unsafe { $f::<C>($($p),*) } })*
        }
        mod narrow_names {
            use super::*;
            #[allow(dead_code)]
            type C = u8;
            $(#[no_mangle] pub unsafe extern "system" fn $narrow($($p: $t),*) $(-> $r)? { unsafe { $f::<C>($($p),*) } })*
        }
    };
}

both! {
    MsiGetPropertyW MsiGetPropertyA = get_property(h: Handle, name: *const C, to: *mut C, size: *mut u32) -> u32;
    MsiSetPropertyW MsiSetPropertyA = set_property(h: Handle, name: *const C, value: *const C) -> u32;
    MsiGetTargetPathW MsiGetTargetPathA = get_target_path(h: Handle, folder: *const C, to: *mut C, size: *mut u32) -> u32;
    MsiSetTargetPathW MsiSetTargetPathA = set_target_path(h: Handle, folder: *const C, path: *const C) -> u32;
    MsiGetSourcePathW MsiGetSourcePathA = get_source_path(h: Handle, folder: *const C, to: *mut C, size: *mut u32) -> u32;
    MsiEvaluateConditionW MsiEvaluateConditionA = evaluate(h: Handle, condition: *const C) -> u32;
    MsiDoActionW MsiDoActionA = do_action(h: Handle, action: *const C) -> u32;
    MsiSequenceW MsiSequenceA = sequence(h: Handle, table: *const C, mode: i32) -> u32;
    MsiGetFeatureStateW MsiGetFeatureStateA = feature_state(h: Handle, name: *const C, installed: *mut i32, action: *mut i32) -> u32;
    MsiSetFeatureStateW MsiSetFeatureStateA = set_feature_state(h: Handle, name: *const C, state: i32) -> u32;
    MsiGetComponentStateW MsiGetComponentStateA = component_state(h: Handle, name: *const C, installed: *mut i32, action: *mut i32) -> u32;
    MsiSetComponentStateW MsiSetComponentStateA = set_component_state(h: Handle, name: *const C, state: i32) -> u32;
    MsiFormatRecordW MsiFormatRecordA = format_record(h: Handle, r: Handle, to: *mut C, size: *mut u32) -> u32;
    MsiRecordSetStringW MsiRecordSetStringA = record_set_string(r: Handle, field: u32, value: *const C) -> u32;
    MsiRecordGetStringW MsiRecordGetStringA = record_get_string(r: Handle, field: u32, to: *mut C, size: *mut u32) -> u32;
    MsiOpenDatabaseW MsiOpenDatabaseA = open_database(path: *const C, mode: *const C, out: *mut Handle) -> u32;
    MsiDatabaseOpenViewW MsiDatabaseOpenViewA = open_view(d: Handle, query: *const C, out: *mut Handle) -> u32;
    MsiViewGetErrorW MsiViewGetErrorA = view_error(v: Handle, to: *mut C, size: *mut u32) -> i32;
    MsiDatabaseGetPrimaryKeysW MsiDatabaseGetPrimaryKeysA = primary_keys(d: Handle, table: *const C, out: *mut Handle) -> u32;
    MsiDatabaseIsTablePersistentW MsiDatabaseIsTablePersistentA = is_persistent(d: Handle, table: *const C) -> u32;
    MsiGetSummaryInformationW MsiGetSummaryInformationA = get_summary(d: Handle, path: *const C, updates: u32, out: *mut Handle) -> u32;
    MsiSummaryInfoGetPropertyW MsiSummaryInfoGetPropertyA = summary_property(h: Handle, id: u32, kind: *mut u32, number: *mut i32, time: *mut u64, to: *mut C, size: *mut u32) -> u32;
    MsiOpenPackageW MsiOpenPackageA = open_package(path: *const C, out: *mut Handle) -> u32;
    MsiOpenPackageExW MsiOpenPackageExA = open_package_ex(path: *const C, options: u32, out: *mut Handle) -> u32;
    MsiInstallProductW MsiInstallProductA = install_product(path: *const C, command: *const C) -> u32;
    MsiConfigureProductW MsiConfigureProductA = configure(code: *const C, level: i32, state: i32) -> u32;
    MsiConfigureProductExW MsiConfigureProductExA = configure_ex(code: *const C, level: i32, state: i32, command: *const C) -> u32;
    MsiReinstallProductW MsiReinstallProductA = reinstall(code: *const C, mode: u32) -> u32;
    MsiQueryProductStateW MsiQueryProductStateA = product_state(code: *const C) -> i32;
    MsiQueryFeatureStateW MsiQueryFeatureStateA = query_feature(code: *const C, name: *const C) -> i32;
    MsiGetProductInfoW MsiGetProductInfoA = product_info(code: *const C, name: *const C, to: *mut C, size: *mut u32) -> u32;
    MsiGetProductInfoExW MsiGetProductInfoExA = product_info_ex(code: *const C, sid: *const C, context: u32, name: *const C, to: *mut C, size: *mut u32) -> u32;
    MsiEnumProductsW MsiEnumProductsA = enum_products(i: u32, to: *mut C) -> u32;
    MsiEnumProductsExW MsiEnumProductsExA = enum_products_ex(code: *const C, sid: *const C, context: u32, i: u32, to: *mut C, out_context: *mut u32, to_sid: *mut C, sid_size: *mut u32) -> u32;
    MsiEnumRelatedProductsW MsiEnumRelatedProductsA = enum_related(upgrade: *const C, r: u32, i: u32, to: *mut C) -> u32;
    MsiEnumFeaturesW MsiEnumFeaturesA = enum_features(code: *const C, i: u32, to: *mut C, parent: *mut C) -> u32;
    MsiGetProductCodeW MsiGetProductCodeA = product_of(component: *const C, to: *mut C) -> u32;
    MsiGetComponentPathW MsiGetComponentPathA = component_path(code: *const C, component: *const C, to: *mut C, size: *mut u32) -> i32;
    MsiLocateComponentW MsiLocateComponentA = locate(component: *const C, to: *mut C, size: *mut u32) -> i32;
    MsiIsProductElevatedW MsiIsProductElevatedA = is_elevated(code: *const C, yes: *mut i32) -> u32;
    MsiEnableLogW MsiEnableLogA = enable_log(mode: u32, path: *const C, how: u32) -> u32;
    MsiVerifyPackageW MsiVerifyPackageA = verify(path: *const C) -> u32;
    MsiGetFileVersionW MsiGetFileVersionA = file_version(path: *const C, to: *mut C, size: *mut u32, languages: *mut C, languages_size: *mut u32) -> u32;
}

/// The error of a function whose result is one.
fn done(r: Result<(), u32>) -> u32 {
    r.err().unwrap_or(SUCCESS)
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return e,
        }
    };
}

// -----| a session's |-----

unsafe fn get_property<C: Letter>(h: Handle, name: *const C, to: *mut C, size: *mut u32) -> u32 {
    let s = need!(session(h));
    if name.is_null() {
        return INVALID_PARAMETER;
    }
    let name = unsafe { input(name) };
    let told = s.told.borrow().clone();
    let v = match (told, name.as_str()) {
        (Some(t), "CustomActionData") => t,
        (Some(_), n) if !matches!(n, "ProductCode" | "UserSID" | "UpgradeCode") => String::new(),
        _ => s.get(&name),
    };
    unsafe { output(&v, to, size) }
}

unsafe fn set_property<C: Letter>(h: Handle, name: *const C, value: *const C) -> u32 {
    let s = need!(session(h));
    let name = unsafe { input(name) };
    if name.is_empty() {
        return INVALID_PARAMETER;
    }
    // (A deferred action's changes go nowhere.)
    if s.told.borrow().is_none() {
        s.set(&name, &unsafe { input(value) });
    }
    SUCCESS
}

unsafe fn get_target_path<C: Letter>(h: Handle, folder: *const C, to: *mut C, size: *mut u32) -> u32 {
    let s = need!(session(h));
    let folder = unsafe { input(folder) };
    let path = s.folders.borrow().get(&folder).cloned();
    match path {
        Some(p) => unsafe { output(&p, to, size) },
        None => 267, // ERROR_DIRECTORY
    }
}

unsafe fn set_target_path<C: Letter>(h: Handle, folder: *const C, path: *const C) -> u32 {
    let s = need!(session(h));
    let (folder, path) = unsafe { (input(folder), input(path)) };
    if !s.folders.borrow().contains_key(&folder) {
        return 267;
    }
    done(s.move_folder(&folder, &path))
}

unsafe fn get_source_path<C: Letter>(h: Handle, folder: *const C, to: *mut C, size: *mut u32) -> u32 {
    let s = need!(session(h));
    let folder = unsafe { input(folder) };
    if s.db.find("Directory", "Directory", &folder).is_none() {
        return 267;
    }
    unsafe { output(&actions::source_folder(&s, &folder), to, size) }
}

unsafe fn evaluate<C: Letter>(h: Handle, condition: *const C) -> u32 {
    // MSICONDITION: 0 false, 1 true, 2 there's none, 3 it makes no sense.
    let Ok(s) = session(h) else { return 3 };
    let c = unsafe { input(condition) };
    if c.trim().is_empty() {
        return 2;
    }
    expr::holds(&c, &*s).map_or(3, |v| v as u32)
}

unsafe fn do_action<C: Letter>(h: Handle, action: *const C) -> u32 {
    let s = need!(session(h));
    done(actions::run(&s, &unsafe { input(action) }))
}

unsafe fn sequence<C: Letter>(h: Handle, table: *const C, _mode: i32) -> u32 {
    let s = need!(session(h));
    let table = unsafe { input(table) };
    done(actions::sequence(&s, if table.is_empty() { "InstallExecuteSequence" } else { &table }))
}

unsafe fn put(p: *mut i32, v: i32) {
    if !p.is_null() {
        unsafe { *p = v };
    }
}

unsafe fn feature_state<C: Letter>(h: Handle, name: *const C, installed: *mut i32, action: *mut i32) -> u32 {
    let s = need!(session(h));
    let f = s.features.borrow().get(&unsafe { input(name) }).map(|f| (f.installed, f.action));
    let Some((i, a)) = f else { return UNKNOWN_FEATURE };
    unsafe {
        put(installed, i);
        put(action, a);
    }
    SUCCESS
}

unsafe fn set_feature_state<C: Letter>(h: Handle, name: *const C, state: i32) -> u32 {
    let s = need!(session(h));
    let name = unsafe { input(name) };
    let Some(()) = s.features.borrow_mut().get_mut(&name).map(|f| f.action = state) else { return UNKNOWN_FEATURE };
    s.choose_components();
    SUCCESS
}

unsafe fn component_state<C: Letter>(h: Handle, name: *const C, installed: *mut i32, action: *mut i32) -> u32 {
    let s = need!(session(h));
    let c = s.components.borrow().get(&unsafe { input(name) }).map(|c| (c.installed, c.action));
    let Some((i, a)) = c else { return UNKNOWN_COMPONENT };
    unsafe {
        put(installed, i);
        put(action, a);
    }
    SUCCESS
}

unsafe fn set_component_state<C: Letter>(h: Handle, name: *const C, state: i32) -> u32 {
    let s = need!(session(h));
    let r = s.components.borrow_mut().get_mut(&unsafe { input(name) }).map(|c| c.action = state);
    if r.is_some() { SUCCESS } else { UNKNOWN_COMPONENT }
}

#[no_mangle]
pub extern "system" fn MsiSetInstallLevel(h: Handle, level: i32) -> u32 {
    let s = need!(session(h));
    s.set("INSTALLLEVEL", &level.to_string());
    s.choose_features();
    s.choose_components();
    SUCCESS
}

#[no_mangle]
pub extern "system" fn MsiGetMode(h: Handle, mode: i32) -> i32 {
    let Ok(s) = session(h) else { return 0 };
    let told = s.told.borrow().is_some();
    (match mode {
        2 => !s.existing.as_ref().is_none_or(|_| s.removing()), // maintenance
        3 => s.get("RollbackDisabled").is_empty(),
        6 | 7 => s.restart.get(),
        16 => told, // running from the script
        _ => false,
    }) as i32
}

#[no_mangle]
pub extern "system" fn MsiSetMode(h: Handle, mode: i32, on: i32) -> u32 {
    let s = need!(session(h));
    if mode != 6 && mode != 7 {
        return 5; // ERROR_ACCESS_DENIED
    }
    s.restart.set(on != 0);
    SUCCESS
}

#[no_mangle]
pub extern "system" fn MsiGetLanguage(h: Handle) -> u32 {
    session(h).map_or(0, |s| s.get("ProductLanguage").parse().unwrap_or(0))
}

#[no_mangle]
pub extern "system" fn MsiGetActiveDatabase(h: Handle) -> Handle {
    match session(h) {
        Ok(s) if s.told.borrow().is_none() => give(Object::Database(Database::Of(s.clone()))),
        _ => 0,
    }
}

/// A session's names, and a record's fields.
struct Filled<'a>(Option<&'a Session>, &'a [Field]);

impl Names for Filled<'_> {
    fn property(&self, name: &str) -> String {
        self.0.map_or(String::new(), |s| s.property(name))
    }
    fn environment(&self, name: &str) -> String {
        win::environment(name)
    }
    fn feature(&self, name: &str, action: bool) -> Option<i32> {
        self.0?.feature(name, action)
    }
    fn component(&self, name: &str, action: bool) -> Option<i32> {
        self.0?.component(name, action)
    }
    fn file(&self, key: &str) -> Option<String> {
        self.0?.file(key)
    }
    fn component_folder(&self, key: &str) -> Option<String> {
        self.0?.component_folder(key)
    }
    fn field(&self, n: usize) -> Option<String> {
        self.1.get(n).map(|f| f.text())
    }
}

/// A record as a text, by the pattern in its field 0.
fn told_by(s: Option<&Session>, r: &[Field]) -> String {
    let pattern = r.first().map(|f| f.text()).unwrap_or_default();
    if pattern.is_empty() {
        return (1..r.len()).fold(String::new(), |t, i| t + &alloc::format!("{i}: {} ", r[i].text()));
    }
    expr::format(&pattern, &Filled(s, r))
}

unsafe fn format_record<C: Letter>(h: Handle, r: Handle, to: *mut C, size: *mut u32) -> u32 {
    let s = if h == 0 { None } else { Some(need!(session(h))) };
    let r = need!(record(r)).borrow().clone();
    unsafe { output(&told_by(s.as_deref(), &r), to, size) }
}

#[no_mangle]
pub extern "system" fn MsiProcessMessage(h: Handle, kind: u32, r: Handle) -> i32 {
    let (Ok(s), Ok(r)) = (session(h), record(r)) else { return -1 };
    let mut r = r.borrow().clone();
    let what = kind >> 24;
    // An error by its number has its text in the Error table.
    if matches!(what, 0..=2) && r.first().is_none_or(|f| f.text().is_empty()) {
        if let Some(Field::Int(n)) = r.get(1) {
            if let Some(m) = s.db.rows("Error").find(|e| e.int("Error") == *n) {
                r[0] = Field::Text(m.text("Message"));
            }
        }
    }
    let text = told_by(Some(&s), &r);
    match what {
        // How far it is, as its own numbers say: the bar is by files here.
        0x0A => return if s.ui.cancelled() { 2 } else { 1 },
        0x08 | 0x09 => s.log(&text),
        0 | 1 => {
            s.log(&alloc::format!("Error: {text}"));
            s.ui.problem(&text);
        }
        2 | 3 => {
            s.log(&text);
            if s.ui.level == Level::Full {
                return s.ui.ask(&text, kind & 0xFFFF);
            }
        }
        _ => s.log(&text),
    }
    1
}

// -----| records |-----

#[no_mangle]
pub extern "system" fn MsiCreateRecord(fields: u32) -> Handle {
    if fields > 65535 {
        return 0;
    }
    give(Object::Record(Rc::new(RefCell::new(alloc::vec![Field::Null; fields as usize + 1]))))
}

#[no_mangle]
pub extern "system" fn MsiRecordGetFieldCount(r: Handle) -> u32 {
    record(r).map_or(u32::MAX, |r| r.borrow().len() as u32 - 1)
}

#[no_mangle]
pub extern "system" fn MsiRecordClearData(r: Handle) -> u32 {
    need!(record(r)).borrow_mut().fill(Field::Null);
    SUCCESS
}

#[no_mangle]
pub extern "system" fn MsiRecordIsNull(r: Handle, field: u32) -> i32 {
    record(r).map_or(0, |r| matches!(r.borrow().get(field as usize), None | Some(Field::Null)) as i32)
}

#[no_mangle]
pub extern "system" fn MsiRecordDataSize(r: Handle, field: u32) -> u32 {
    record(r).map_or(0, |r| match r.borrow().get(field as usize) {
        Some(Field::Int(_)) => 4,
        Some(Field::Text(t)) => t.encode_utf16().count() as u32,
        Some(Field::Stream(b, _)) => b.len() as u32,
        _ => 0,
    })
}

fn set_field(r: Handle, field: u32, v: Field) -> u32 {
    match need!(record(r)).borrow_mut().get_mut(field as usize) {
        Some(f) => *f = v,
        None => return INVALID_PARAMETER,
    }
    SUCCESS
}

#[no_mangle]
pub extern "system" fn MsiRecordSetInteger(r: Handle, field: u32, value: i32) -> u32 {
    set_field(r, field, if value == NULL_INTEGER { Field::Null } else { Field::Int(value) })
}

#[no_mangle]
pub extern "system" fn MsiRecordGetInteger(r: Handle, field: u32) -> i32 {
    let Ok(r) = record(r) else { return NULL_INTEGER };
    let r = r.borrow();
    match r.get(field as usize) {
        Some(Field::Int(n)) => *n,
        Some(Field::Text(t)) => t.trim().parse().unwrap_or(NULL_INTEGER),
        _ => NULL_INTEGER,
    }
}

unsafe fn record_set_string<C: Letter>(r: Handle, field: u32, value: *const C) -> u32 {
    let t = unsafe { input(value) };
    set_field(r, field, if t.is_empty() { Field::Null } else { Field::Text(t) })
}

unsafe fn record_get_string<C: Letter>(r: Handle, field: u32, to: *mut C, size: *mut u32) -> u32 {
    let t = need!(record(r)).borrow().get(field as usize).map(|f| f.text()).unwrap_or_default();
    unsafe { output(&t, to, size) }
}

#[no_mangle]
pub unsafe extern "system" fn MsiRecordReadStream(r: Handle, field: u32, to: *mut u8, size: *mut u32) -> u32 {
    let r = need!(record(r));
    let mut r = r.borrow_mut();
    let Some(Field::Stream(data, at)) = r.get_mut(field as usize) else { return 1804 }; // ERROR_INVALID_DATATYPE
    if size.is_null() {
        return INVALID_PARAMETER;
    }
    let left = data.len() - *at;
    if to.is_null() {
        unsafe { *size = left as u32 };
        return SUCCESS;
    }
    let n = left.min(unsafe { *size } as usize);
    unsafe {
        core::ptr::copy_nonoverlapping(data[*at..].as_ptr(), to, n);
        *size = n as u32;
    }
    *at += n;
    SUCCESS
}

// -----| databases |-----

fn database(h: Handle) -> Result<Database, u32> {
    match object(h) {
        Some(Object::Database(d)) => Ok(d),
        Some(Object::Session(s)) => Ok(Database::Of(s)),
        _ => Err(INVALID_HANDLE),
    }
}

unsafe fn open_database<C: Letter>(path: *const C, mode: *const C, out: *mut Handle) -> u32 {
    if out.is_null() {
        return INVALID_PARAMETER;
    }
    // (Read only, or one that's changed when asked to: changes aren't kept.)
    if mode as usize > 2 {
        return 110; // ERROR_OPEN_FAILED
    }
    match engine::open_database(&win::full_path(&unsafe { input(path) })) {
        Ok(d) => {
            unsafe { *out = give(Object::Database(Database::Own(Rc::new(d)))) };
            SUCCESS
        }
        Err(PACKAGE_OPEN) => 110,
        Err(e) => e,
    }
}

/// 0: it can be changed, 1: it can only be read, 5: it isn't one.
#[no_mangle]
pub extern "system" fn MsiGetDatabaseState(h: Handle) -> i32 {
    if database(h).is_ok() { 0 } else { -1 }
}

unsafe fn open_view<C: Letter>(d: Handle, query: *const C, out: *mut Handle) -> u32 {
    let database = need!(database(d));
    let text = unsafe { input(query) };
    let Some(query) = sql::parse(database.db(), &text) else {
        win::debug(&alloc::format!("msi: this question can't be answered: {text}"));
        return BAD_QUERY;
    };
    let v = View { database, query, rows: Default::default(), next: Slot::new(0) };
    unsafe { *out = give(Object::View(Rc::new(v))) };
    SUCCESS
}

fn view(h: Handle) -> Result<Rc<View>, u32> {
    match object(h) {
        Some(Object::View(v)) => Ok(v),
        _ => Err(INVALID_HANDLE),
    }
}

#[no_mangle]
pub extern "system" fn MsiViewExecute(v: Handle, given: Handle) -> u32 {
    let v = need!(view(v));
    let given: Vec<Cell> = if given == 0 { Vec::new() } else {
        need!(record(given)).borrow().iter().skip(1).map(|f| match f {
            Field::Int(n) => Cell::Int(*n),
            Field::Text(t) => Cell::Text(t.as_str().into()),
            _ => Cell::Null,
        }).collect()
    };
    let rows = v.query.run(v.database.db(), &given);
    v.rows.replace(rows);
    v.next.set(0);
    SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn MsiViewFetch(v: Handle, out: *mut Handle) -> u32 {
    let v = need!(view(v));
    let Some(row) = v.rows.borrow().get(v.next.get()).cloned() else {
        unsafe { *out = 0 };
        return NO_MORE_ITEMS;
    };
    v.next.set(v.next.get() + 1);
    let fields = core::iter::once(Field::Null).chain(row.into_iter().map(|c| match c {
        Cell::Null => Field::Null,
        Cell::Int(n) => Field::Int(n),
        Cell::Text(t) => Field::Text(t.to_string()),
        Cell::Stream(name) => v.database.db().stream(&name).map_or(Field::Null, |b| Field::Stream(b, 0)),
    })).collect();
    unsafe { *out = give(Object::Record(Rc::new(RefCell::new(fields)))) };
    SUCCESS
}

#[no_mangle]
pub extern "system" fn MsiViewClose(v: Handle) -> u32 {
    let v = need!(view(v));
    v.rows.take();
    v.next.set(0);
    SUCCESS
}

/// "s72", "i2", "V0": a column's kind and width; a capital if it may be empty.
fn kind_text(c: &Column) -> String {
    let (nullable, width) = (c.kind & 0x1000 != 0, c.kind & 0xFF);
    let letter = if c.kind & 0x900 == 0x900 && width == 0 && c.kind & 0x400 == 0 { 'v' } else if c.is_text() { if c.kind & 0x200 != 0 { 'l' } else { 's' } } else { 'i' };
    alloc::format!("{}{width}", if nullable { letter.to_ascii_uppercase() } else { letter })
}

#[no_mangle]
pub unsafe extern "system" fn MsiViewGetColumnInfo(v: Handle, what: i32, out: *mut Handle) -> u32 {
    let v = need!(view(v));
    let db = v.database.db();
    let fields = core::iter::once(Field::Null).chain(v.query.columns.iter().map(|&(t, c)| {
        let column = &db.tables[&v.query.tables[t]].columns[c];
        Field::Text(if what == 0 { column.name.clone() } else { kind_text(column) })
    })).collect();
    unsafe { *out = give(Object::Record(Rc::new(RefCell::new(fields)))) };
    SUCCESS
}

/// Tables aren't changed by those that read them.
#[no_mangle]
pub extern "system" fn MsiViewModify(v: Handle, _mode: i32, _r: Handle) -> u32 {
    need!(view(v));
    FUNCTION_FAILED
}

unsafe fn view_error<C: Letter>(_v: Handle, to: *mut C, size: *mut u32) -> i32 {
    unsafe { output("", to, size) };
    0
}

#[no_mangle]
pub extern "system" fn MsiDatabaseCommit(d: Handle) -> u32 {
    done(database(d).map(|_| ()))
}

unsafe fn primary_keys<C: Letter>(d: Handle, table: *const C, out: *mut Handle) -> u32 {
    let d = need!(database(d));
    let name = unsafe { input(table) };
    let Some(t) = d.db().tables.get(&name) else { return 1628 }; // ERROR_INVALID_TABLE
    let keys = t.columns.iter().filter(|c| c.kind & KEY != 0).map(|c| Field::Text(c.name.clone()));
    let fields = core::iter::once(Field::Text(name)).chain(keys).collect();
    unsafe { *out = give(Object::Record(Rc::new(RefCell::new(fields)))) };
    SUCCESS
}

unsafe fn is_persistent<C: Letter>(d: Handle, table: *const C) -> u32 {
    // MSICONDITION: 1 it is, 2 there's no such table, 3 a mistake.
    let Ok(d) = database(d) else { return 3 };
    if d.db().tables.contains_key(&unsafe { input(table) }) { 1 } else { 2 }
}

unsafe fn get_summary<C: Letter>(d: Handle, path: *const C, _updates: u32, out: *mut Handle) -> u32 {
    let d = if d != 0 {
        need!(database(d))
    } else {
        Database::Own(Rc::new(need!(engine::open_database(&win::full_path(&unsafe { input(path) })))))
    };
    unsafe { *out = give(Object::Summary(d)) };
    SUCCESS
}

unsafe fn summary_property<C: Letter>(h: Handle, id: u32, kind: *mut u32, number: *mut i32, _time: *mut u64, to: *mut C, size: *mut u32) -> u32 {
    let Some(Object::Summary(d)) = object(h) else { return INVALID_HANDLE };
    let t = engine::summary_text(d.db(), id);
    // (The numbers it has: its code page, pages, words, letters and safety.)
    let is_number = matches!(id, 1 | 14 | 15 | 16 | 19);
    unsafe {
        if !kind.is_null() {
            *kind = if t.is_empty() { 0 } else if is_number { 3 } else { 30 };
        }
        if is_number {
            put(number, t.parse().unwrap_or(0));
            return SUCCESS;
        }
        if t.is_empty() { SUCCESS } else { output(&t, to, size) }
    }
}

unsafe fn open_package<C: Letter>(path: *const C, out: *mut Handle) -> u32 {
    unsafe { open_package_ex(path, 0, out) }
}

unsafe fn open_package_ex<C: Letter>(path: *const C, _options: u32, out: *mut Handle) -> u32 {
    let path = win::full_path(&unsafe { input(path) });
    let ask = Ask { package: &path, properties: &[], ui: Rc::new(Ui::new(Level::None)), log: Rc::new(Log { file: None }), outer: None };
    let s = need!(engine::open(ask));
    unsafe { *out = give(Object::Session(s)) };
    SUCCESS
}

// -----| products |-----

/// INSTALLUILEVEL, and the log MsiEnableLog asked for.
static SETTINGS: Lock<(u32, String)> = Lock::new((5, String::new()));

#[no_mangle]
pub unsafe extern "system" fn MsiSetInternalUI(level: u32, _window: *mut u64) -> u32 {
    let mut s = SETTINGS.lock();
    // (0: it stays; the bits above are about its parts.)
    if level & 0xF == 0 { s.0 } else { core::mem::replace(&mut s.0, level) }
}

/// Nobody is told how far it is but by the installer's own window.
#[no_mangle]
pub extern "system" fn MsiSetExternalUIW(_handler: usize, _filter: u32, _context: usize) -> usize {
    0
}
#[no_mangle]
pub extern "system" fn MsiSetExternalUIA(_handler: usize, _filter: u32, _context: usize) -> usize {
    0
}
#[no_mangle]
pub unsafe extern "system" fn MsiSetExternalUIRecord(_handler: usize, _filter: u32, _context: usize, old: *mut usize) -> u32 {
    if !old.is_null() {
        unsafe { *old = 0 };
    }
    SUCCESS
}

unsafe fn enable_log<C: Letter>(_mode: u32, path: *const C, _how: u32) -> u32 {
    SETTINGS.lock().1 = unsafe { input(path) };
    SUCCESS
}

fn quiet() -> run::Request {
    let s = SETTINGS.lock();
    let level = match s.0 & 0xF { 2 => Level::None, 5 => Level::Full, _ => Level::Basic };
    run::Request { level, log: Some(s.1.clone()).filter(|l| !l.is_empty()), asked: true, ..run::Request::default() }
}

unsafe fn install_product<C: Letter>(path: *const C, command: *const C) -> u32 {
    let (path, command) = unsafe { (input(path), input(command)) };
    let Some(properties) = engine::parse_properties(&command) else { return 1639 }; // ERROR_INVALID_COMMAND_LINE
    run::perform(run::Request { what: path, properties, ..quiet() })
}

unsafe fn configure<C: Letter>(code: *const C, level: i32, state: i32) -> u32 {
    unsafe { configure_ex(code, level, state, core::ptr::null()) }
}

unsafe fn configure_ex<C: Letter>(code: *const C, _level: i32, state: i32, command: *const C) -> u32 {
    let (code, command) = unsafe { (input(code), input(command)) };
    let Some(mut properties) = engine::parse_properties(&command) else { return 1639 };
    if Product::find(&code).is_none() {
        return UNKNOWN_PRODUCT;
    }
    if state == ABSENT {
        properties.push(("REMOVE".to_string(), "ALL".to_string()));
    }
    run::perform(run::Request { what: code, properties, ..quiet() })
}

unsafe fn reinstall<C: Letter>(code: *const C, _mode: u32) -> u32 {
    let code = unsafe { input(code) };
    if Product::find(&code).is_none() {
        return UNKNOWN_PRODUCT;
    }
    run::perform(run::Request { what: code, properties: Vec::from([("REINSTALL".to_string(), "ALL".to_string())]), ..quiet() })
}

unsafe fn product_state<C: Letter>(code: *const C) -> i32 {
    if Product::find(&unsafe { input(code) }).is_some() { 5 } else { UNKNOWN }
}

unsafe fn query_feature<C: Letter>(code: *const C, name: *const C) -> i32 {
    let Some(p) = Product::find(&unsafe { input(code) }) else { return UNKNOWN };
    if p.features().contains(&unsafe { input(name) }) { LOCAL } else { ABSENT }
}

fn info(p: &Product, name: &str) -> Option<String> {
    let of = |n: &str| {
        let (kind, data) = p.properties().get(n)?;
        if kind == win::DWORD { Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?).to_string()) } else { p.properties().text(n) }
    };
    Some(match name {
        "InstalledProductName" | "ProductName" => of("DisplayName")?,
        "VersionString" => of("DisplayVersion")?,
        "AssignmentType" => (p.machine as u32).to_string(),
        "State" => "5".to_string(),
        "PackageCode" => p.class_key().text("PackageCode").and_then(|c| expr::unpacked(&c))?,
        "Version" | "VersionMajor" | "VersionMinor" | "Publisher" | "LocalPackage" | "InstallLocation" | "InstallSource" | "InstallDate" | "HelpLink"
        | "HelpTelephone" | "URLInfoAbout" | "URLUpdateInfo" | "Language" | "ProductIcon" => of(name).unwrap_or_default(),
        _ => return None,
    })
}

unsafe fn product_info<C: Letter>(code: *const C, name: *const C, to: *mut C, size: *mut u32) -> u32 {
    let Some(p) = Product::find(&unsafe { input(code) }) else { return UNKNOWN_PRODUCT };
    match info(&p, &unsafe { input(name) }) {
        Some(v) => unsafe { output(&v, to, size) },
        None => UNKNOWN_PROPERTY,
    }
}

/// Is it in a context asked about? 1 and 2: a user's; 4: the PC's.
fn fits(p: &Product, context: u32) -> bool {
    if p.machine { context & 4 != 0 } else { context & 3 != 0 }
}

unsafe fn product_info_ex<C: Letter>(code: *const C, _sid: *const C, context: u32, name: *const C, to: *mut C, size: *mut u32) -> u32 {
    match Product::find(&unsafe { input(code) }) {
        Some(p) if fits(&p, context) => unsafe { product_info(code, name, to, size) },
        _ => UNKNOWN_PRODUCT,
    }
}

unsafe fn enum_products<C: Letter>(i: u32, to: *mut C) -> u32 {
    let Some(p) = Product::all().into_iter().nth(i as usize) else { return NO_MORE_ITEMS };
    unsafe { output_code(&p.code, to) };
    SUCCESS
}

#[allow(clippy::too_many_arguments)]
unsafe fn enum_products_ex<C: Letter>(code: *const C, _sid: *const C, context: u32, i: u32, to: *mut C, out_context: *mut u32, to_sid: *mut C, sid_size: *mut u32) -> u32 {
    let code = unsafe { input(code) }.to_uppercase();
    let Some(p) = Product::all().into_iter().filter(|p| fits(p, context) && (code.is_empty() || p.code == code)).nth(i as usize) else {
        return if code.is_empty() || i > 0 { NO_MORE_ITEMS } else { UNKNOWN_PRODUCT };
    };
    unsafe {
        if !to.is_null() {
            output_code(&p.code, to);
        }
        if !out_context.is_null() {
            *out_context = if p.machine { 4 } else { 2 };
        }
        if sid_size.is_null() { SUCCESS } else { output(&if p.machine { String::new() } else { win::user_sid() }, to_sid, sid_size) }
    }
}

unsafe fn enum_related<C: Letter>(upgrade: *const C, _r: u32, i: u32, to: *mut C) -> u32 {
    let Some(p) = products::related(&unsafe { input(upgrade) }).into_iter().nth(i as usize) else { return NO_MORE_ITEMS };
    unsafe { output_code(&p.code, to) };
    SUCCESS
}

unsafe fn enum_features<C: Letter>(code: *const C, i: u32, to: *mut C, parent: *mut C) -> u32 {
    let Some(p) = Product::find(&unsafe { input(code) }) else { return UNKNOWN_PRODUCT };
    let Some(name) = p.features().into_iter().nth(i as usize) else { return NO_MORE_ITEMS };
    unsafe {
        output_code(&name, to);
        if !parent.is_null() {
            output_code(&p.features_key().text(&name).unwrap_or_default(), parent);
        }
    }
    SUCCESS
}

unsafe fn product_of<C: Letter>(component: *const C, to: *mut C) -> u32 {
    let id = unsafe { input(component) };
    let Some(p) = Product::all().into_iter().find(|p| products::component_path(&id, Some(&p.code)).is_some()) else { return UNKNOWN_COMPONENT };
    unsafe { output_code(&p.code, to) };
    SUCCESS
}

/// INSTALLSTATE: 3 it's there, 2 what it's known by isn't, -1 not installed.
unsafe fn state_of<C: Letter>(path: Option<String>, to: *mut C, size: *mut u32) -> i32 {
    let Some(p) = path else { return UNKNOWN };
    // (One known by a registry value has "02:\...".)
    let there = p.as_bytes().first().is_some_and(|c| c.is_ascii_digit()) || win::attributes(&p).is_some();
    match unsafe { output(&p, to, size) } {
        MORE_DATA => -3,
        _ => if there { LOCAL } else { ABSENT },
    }
}

unsafe fn component_path<C: Letter>(code: *const C, component: *const C, to: *mut C, size: *mut u32) -> i32 {
    unsafe { state_of(products::component_path(&input(component), Some(&input(code))), to, size) }
}

unsafe fn locate<C: Letter>(component: *const C, to: *mut C, size: *mut u32) -> i32 {
    unsafe { state_of(products::component_path(&input(component), None), to, size) }
}

unsafe fn is_elevated<C: Letter>(code: *const C, yes: *mut i32) -> u32 {
    let Some(p) = Product::find(&unsafe { input(code) }) else { return UNKNOWN_PRODUCT };
    unsafe { put(yes, p.machine as i32) };
    SUCCESS
}

unsafe fn verify<C: Letter>(path: *const C) -> u32 {
    done(engine::open_database(&win::full_path(&unsafe { input(path) })).map(|_| ()))
}

unsafe fn file_version<C: Letter>(path: *const C, to: *mut C, size: *mut u32, languages: *mut C, languages_size: *mut u32) -> u32 {
    let path = unsafe { input(path) };
    if !win::is_file(&path) {
        return 2;
    }
    let Some(v) = win::file_version(&path) else { return 1006 }; // ERROR_FILE_INVALID
    let r = unsafe { output(&v, to, size) };
    if !languages_size.is_null() {
        unsafe { output("1033", languages, languages_size) };
    }
    r
}

/// What there isn't: for those answering an error number, and for those
/// answering a handle or a pointer.
#[no_mangle]
pub extern "system" fn VeilMsiFailed() -> u32 {
    FUNCTION_FAILED
}
#[no_mangle]
pub extern "system" fn VeilMsiNoMore() -> u32 {
    NO_MORE_ITEMS
}
#[no_mangle]
pub extern "system" fn VeilMsiNothing() -> usize {
    0
}
