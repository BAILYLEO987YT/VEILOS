//! Profiles (the keyboard layout in use is the only one), GUID atoms, and
//! display attributes, which only text services would have.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::dllrt::Lock;
use crate::shared::*;
use crate::{Bool, E_OUTOFMEMORY, S_FALSE};

const IID_PROFILES: Guid = Guid(0x1F02B6C5, 0x7842, 0x4EE6, [0x8A, 0x0B, 0x9A, 0x24, 0x18, 0x3A, 0x95, 0xCA]);
const IID_PROFILE_MGR: Guid = Guid(0x71C6E74C, 0x0F28, 0x11D8, [0xA8, 0x2A, 0x00, 0x06, 0x5B, 0x84, 0x43, 0x5C]);
const IID_LANGUAGE_SINK: Guid = Guid(0x43C9FE15, 0xF494, 0x4C17, [0x9D, 0xE2, 0xB8, 0xA4, 0xAC, 0x35, 0x0A, 0xA8]);
const IID_CATEGORY_MGR: Guid = Guid(0xC3ACEFB5, 0xF69D, 0x4905, [0x93, 0x8F, 0xFC, 0xAD, 0xCF, 0x4B, 0xE8, 0x30]);
const IID_DISPLAY_ATTRIBUTE_MGR: Guid = Guid(0x8DED7393, 0x5DB1, 0x475C, [0x9E, 0x71, 0xA3, 0x91, 0x11, 0xB0, 0xFF, 0x67]);
const CATEGORY_KEYBOARD: Guid = Guid(0x34745C63, 0xB2F0, 0x4784, [0x8B, 0x67, 0x5E, 0x12, 0xC8, 0x70, 0x1A, 0x31]);
const NO_GUID: Guid = Guid(0, 0, 0, [0; 8]);

/// The language of the layout in use.
fn language() -> u16 {
    unsafe { crate::GetKeyboardLayout(0) as u16 }
}

// -----| ITfInputProcessorProfiles, ITfInputProcessorProfileMgr |-----

pub struct Profiles {
    tid: u32,
    /// The language its sinks know of.
    known: Lock<u16>,
    sinks: Sinks,
    source: Side,
    mgr: Side,
}

/// Those there are, for `language_now`.
static ALL: Lock<Vec<Known>> = Lock::new(Vec::new());
struct Known(*mut Obj<Profiles>);
unsafe impl Send for Known {}

static PROFILES: Kind = Kind::of::<Profiles, 21>(&[IID_PROFILES], &PROFILES_V);
static PROFILES_V: Vtbl<21> = Vtbl([
    profiles_query as *const (),
    add_ref as *const (),
    release as *const (),
    missing!("ITfInputProcessorProfiles::Register"),
    missing!("ITfInputProcessorProfiles::Unregister"),
    missing!("ITfInputProcessorProfiles::AddLanguageProfile"),
    missing!("ITfInputProcessorProfiles::RemoveLanguageProfile"),
    missing!("ITfInputProcessorProfiles::EnumInputProcessorInfo"),
    missing!("ITfInputProcessorProfiles::GetDefaultLanguageProfile"),
    missing!("ITfInputProcessorProfiles::SetDefaultLanguageProfile"),
    missing!("ITfInputProcessorProfiles::ActivateLanguageProfile"),
    missing!("ITfInputProcessorProfiles::GetActiveLanguageProfile"),
    missing!("ITfInputProcessorProfiles::GetLanguageProfileDescription"),
    current_language as *const (),
    missing!("ITfInputProcessorProfiles::ChangeCurrentLanguage"),
    language_list as *const (),
    missing!("ITfInputProcessorProfiles::EnumLanguageProfiles"),
    missing!("ITfInputProcessorProfiles::EnableLanguageProfile"),
    missing!("ITfInputProcessorProfiles::IsEnabledLanguageProfile"),
    missing!("ITfInputProcessorProfiles::EnableLanguageProfileByDefault"),
    missing!("ITfInputProcessorProfiles::SubstituteKeyboardLayout"),
]);
static SOURCE_V: Vtbl<5> = side_vtbl!(advise, unadvise);
static PROFILE_MGR_V: Vtbl<11> = side_vtbl!(
    missing!("ITfInputProcessorProfileMgr::ActivateProfile"),
    missing!("ITfInputProcessorProfileMgr::DeactivateProfile"),
    missing!("ITfInputProcessorProfileMgr::GetProfile"),
    missing!("ITfInputProcessorProfileMgr::EnumProfiles"),
    missing!("ITfInputProcessorProfileMgr::ReleaseInputProcessor"),
    missing!("ITfInputProcessorProfileMgr::RegisterProfile"),
    missing!("ITfInputProcessorProfileMgr::UnregisterProfile"),
    active_profile,
);

pub fn profiles() -> *mut Head {
    let tid = unsafe { crate::GetCurrentThreadId() };
    let p = new(&PROFILES, Profiles { tid, known: Lock::new(language()), sinks: Sinks::new(), source: Side::new(&SOURCE_V), mgr: Side::new(&PROFILE_MGR_V) });
    unsafe {
        (*p).body.source.of(p as *mut Head);
        (*p).body.mgr.of(p as *mut Head);
    }
    ALL.lock().push(Known(p));
    p as *mut Head
}

impl Drop for Profiles {
    fn drop(&mut self) {
        let me = self as *const Profiles;
        ALL.lock().retain(|p| !core::ptr::eq(unsafe { &(*p.0).body }, me));
    }
}

unsafe extern "system" fn profiles_query(this: *mut Obj<Profiles>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { query_with(this as *mut Head, iid, out, &[(IID_SOURCE, &(*this).body.source), (IID_PROFILE_MGR, &(*this).body.mgr)]) }
}

unsafe extern "system" fn current_language(_this: *mut (), out: *mut u16) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = language() };
    S_OK
}

/// The one in use, for CoTaskMemFree.
unsafe extern "system" fn language_list(_this: *mut (), out: *mut *mut u16, count: *mut u32) -> HResult {
    if out.is_null() || count.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *count = 0;
        *out = crate::CoTaskMemAlloc(2) as *mut u16;
        if (*out).is_null() {
            return E_OUTOFMEMORY;
        }
        **out = language();
        *count = 1;
    }
    S_OK
}

unsafe extern "system" fn advise(this: *mut Side, iid: *const Guid, sink: *mut (), cookie: *mut u32) -> HResult {
    let hr = unsafe { whole::<Profiles>(this).sinks.advise(&[IID_LANGUAGE_SINK], iid, sink, cookie) };
    if hr >= 0 {
        crate::manager::listen();
    }
    hr
}
unsafe extern "system" fn unadvise(this: *mut Side, cookie: u32) -> HResult {
    unsafe { whole::<Profiles>(this).sinks.unadvise(cookie) }
}

/// Tells the calling thread's sinks if the user has chosen a layout of
/// another language (which a sink's "no" can't undo). Asked at each key.
pub fn language_now() {
    let tid = unsafe { crate::GetCurrentThreadId() };
    let mine: Vec<Held> = ALL.lock().iter().filter(|p| unsafe { (*p.0).body.tid } == tid).map(|p| unsafe { Held::new(p.0 as *mut ()) }).collect();
    if mine.is_empty() {
        return;
    }
    let now = language();
    for p in &mine {
        let body = unsafe { &(*(p.0 as *mut Obj<Profiles>)).body };
        if core::mem::replace(&mut *body.known.lock(), now) == now {
            continue;
        }
        for sink in body.sinks.of(&IID_LANGUAGE_SINK) {
            unsafe {
                let mut accept: Bool = 1;
                method::<unsafe extern "system" fn(*mut (), u16, *mut Bool) -> HResult>(sink.0, 3)(sink.0, now, &mut accept);
                method::<unsafe extern "system" fn(*mut ()) -> HResult>(sink.0, 4)(sink.0);
            }
        }
    }
}

/// TF_INPUTPROCESSORPROFILE.
#[repr(C)]
struct Profile {
    kind: u32,
    language: u16,
    class: Guid,
    profile: Guid,
    category: Guid,
    substitute: u64,
    caps: u32,
    layout: u64,
    flags: u32,
}

/// The layout in use, which is a profile without a text service.
unsafe extern "system" fn active_profile(_this: *mut Side, category: *const Guid, out: *mut Profile) -> HResult {
    const TF_PROFILETYPE_KEYBOARDLAYOUT: u32 = 2;
    const TF_IPP_FLAG_ACTIVE_ENABLED: u32 = 1 | 2;
    if category.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let keyboard = *category == CATEGORY_KEYBOARD;
        let layout = crate::GetKeyboardLayout(0);
        out.write(Profile {
            kind: if keyboard { TF_PROFILETYPE_KEYBOARDLAYOUT } else { 0 },
            language: if keyboard { layout as u16 } else { 0 },
            class: NO_GUID,
            profile: NO_GUID,
            category: if keyboard { CATEGORY_KEYBOARD } else { NO_GUID },
            substitute: 0,
            caps: 0,
            layout: if keyboard { layout } else { 0 },
            flags: if keyboard { TF_IPP_FLAG_ACTIVE_ENABLED } else { 0 },
        });
        if keyboard { S_OK } else { S_FALSE }
    }
}

// -----| ITfCategoryMgr |-----

/// Numbers for GUIDs, from 1, for as long as the program runs.
static ATOMS: Lock<Vec<Guid>> = Lock::new(Vec::new());

static CATEGORIES: Kind = Kind::of::<(), 17>(&[IID_CATEGORY_MGR], &CATEGORIES_V);
static CATEGORIES_V: Vtbl<17> = vtbl!(
    missing!("ITfCategoryMgr::RegisterCategory"),
    missing!("ITfCategoryMgr::UnregisterCategory"),
    missing!("ITfCategoryMgr::EnumCategoriesInItem"),
    missing!("ITfCategoryMgr::EnumItemsInCategory"),
    missing!("ITfCategoryMgr::FindClosestCategory"),
    missing!("ITfCategoryMgr::RegisterGUIDDescription"),
    missing!("ITfCategoryMgr::UnregisterGUIDDescription"),
    missing!("ITfCategoryMgr::GetGUIDDescription"),
    missing!("ITfCategoryMgr::RegisterGUIDDWORD"),
    missing!("ITfCategoryMgr::UnregisterGUIDDWORD"),
    missing!("ITfCategoryMgr::GetGUIDDWORD"),
    register_guid,
    get_guid,
    is_equal_atom,
);

pub fn categories() -> *mut Head {
    new(&CATEGORIES, ()) as *mut Head
}

fn atom_of(id: &Guid) -> Option<u32> {
    ATOMS.lock().iter().position(|a| a == id).map(|i| i as u32 + 1)
}

unsafe extern "system" fn register_guid(_this: *mut (), id: *const Guid, out: *mut u32) -> HResult {
    if id.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let mut all = ATOMS.lock();
        let at = all.iter().position(|a| *a == *id).unwrap_or_else(|| {
            all.push(*id);
            all.len() - 1
        });
        *out = at as u32 + 1;
    }
    S_OK
}

unsafe extern "system" fn get_guid(_this: *mut (), atom: u32, out: *mut Guid) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let found = ATOMS.lock().get((atom as usize).wrapping_sub(1)).copied();
    unsafe { *out = found.unwrap_or(NO_GUID) };
    if found.is_some() { S_OK } else { S_FALSE }
}

unsafe extern "system" fn is_equal_atom(_this: *mut (), atom: u32, id: *const Guid, out: *mut Bool) -> HResult {
    if id.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = (atom != 0 && atom_of(&*id) == Some(atom)) as Bool };
    S_OK
}

// -----| ITfDisplayAttributeMgr |-----

static ATTRIBUTES: Kind = Kind::of::<(), 6>(&[IID_DISPLAY_ATTRIBUTE_MGR], &ATTRIBUTES_V);
static ATTRIBUTES_V: Vtbl<6> = vtbl!(missing!("ITfDisplayAttributeMgr::OnUpdateInfo"), missing!("ITfDisplayAttributeMgr::EnumDisplayAttributeInfo"), attribute_info);

pub fn attributes() -> *mut Head {
    new(&ATTRIBUTES, ()) as *mut Head
}

/// No text service, so none has said how its text looks.
unsafe extern "system" fn attribute_info(_this: *mut (), _id: *const Guid, out: *mut *mut (), owner: *mut Guid) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = null_mut();
        if !owner.is_null() {
            *owner = NO_GUID;
        }
    }
    E_INVALIDARG
}
