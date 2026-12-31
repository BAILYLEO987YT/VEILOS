// -----| Keyboard layouts |-----
//
// Which characters the keys type, as Windows' input languages: a user
// keeps a list of layouts (Settings, KEYBOARD in a terminal), the first
// in use at sign-in; Win+Space goes round them. Kept per user in
// `<home>/keyboard.cfg`; the sign-in screen has its own list
// (/etc/keyboard.cfg, an administrator's copied there, as Windows' "copy
// to the welcome screen"), which a user without a list of their own
// starts with.
//
// The keys are decoded by pc-keyboard's layouts (main.rs's decoder takes
// `Active`, which follows the one in use), with what those get wrong put
// right here (`fixed`): the US backslash key, German and French AltGr
// characters, French <> and Japanese Shift+^. Dead keys (German ^ and
// ´, French ^ ¨ and AltGr ~ `) wait for the next key and make é, ê, ñ
// and the rest (`typed`), as on Windows.
//
// Windows programs get the virtual keys the layout gives each key, as
// Windows' own layout tables do (`vk`): on AZERTY the key left of Z is
// VK_A, on German Z and Y swap. The names and numbers programs see
// (HKL, KLID) are nt_abi::kbd's; HKU\.DEFAULT\Keyboard Layout\Preload has
// the list, as Windows keeps it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use nt_abi::kbd::{by_id, Layout, LAYOUTS, MAX_LIST};
use pc_keyboard::layouts::{AnyLayout, Azerty, Colemak, De105Key, Dvorak104Key, Jis109Key, Uk105Key, Us104Key, DVP104Key};
use pc_keyboard::{DecodedKey, HandleControl, KeyCode, KeyboardLayout, Modifiers};
use spin::Mutex;

const FILE: &str = "keyboard.cfg";
const SIGNIN_CFG: &str = "/etc/keyboard.cfg";
const HEADER: &str = "VKB1";
const PRELOAD: &str = r"HKU\.DEFAULT\Keyboard Layout\Preload";

const US: usize = 0;
const UK: usize = 1;
const DE: usize = 2;
const FR: usize = 3;
const JP: usize = 4;

/// The layout in use (an index into LAYOUTS).
static ACTIVE: AtomicU8 = AtomicU8::new(US as u8);

struct State {
    /// The layouts Win+Space goes round: the signed-in user's, or the
    /// sign-in screen's.
    list: Vec<u8>,
    /// Where the user's are kept; None: the sign-in screen's.
    home: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { list: Vec::new(), home: None });

/// A dead key waiting for the next (its spacing character); 0: none.
static DEAD: AtomicU32 = AtomicU32::new(0);

pub fn active() -> usize {
    ACTIVE.load(Ordering::Relaxed) as usize
}

pub fn info() -> &'static Layout {
    &LAYOUTS[active()]
}

/// The layouts in the list (indices into LAYOUTS).
pub fn list() -> Vec<usize> {
    let s = STATE.lock();
    if s.list.is_empty() { alloc::vec![active()] } else { s.list.iter().map(|&i| i as usize).collect() }
}

/// "German, US".
pub fn list_text(list: &[usize]) -> String {
    list.iter().map(|&i| LAYOUTS[i].name).collect::<Vec<_>>().join(", ")
}

fn base(i: usize) -> AnyLayout {
    match i {
        UK => AnyLayout::Uk105Key(Uk105Key),
        DE => AnyLayout::De105Key(De105Key),
        FR => AnyLayout::Azerty(Azerty),
        JP => AnyLayout::Jis109Key(Jis109Key),
        5 => AnyLayout::Dvorak104Key(Dvorak104Key),
        6 => AnyLayout::DVP104Key(DVP104Key),
        7 => AnyLayout::Colemak(Colemak),
        _ => AnyLayout::Us104Key(Us104Key),
    }
}

/// Layout `i`'s character for `key`, with what pc-keyboard 0.7's tables
/// leave out or get wrong put right (checked against Windows' layouts).
fn fixed(i: usize, key: KeyCode, m: &Modifiers, h: HandleControl) -> DecodedKey {
    let shift = m.is_shifted();
    let caps = m.is_caps();
    let ch = |c: char| Some(DecodedKey::Unicode(c));
    let pick = |plain: char, shifted: char| ch(if shift { shifted } else { plain });
    let fix = match (i, key) {
        // The key above Enter (scancode 2B; 56 on keyboards with one left
        // of Z) is backslash on the US-based layouts; pc-keyboard decodes
        // 2B as Oem7, which its US and Dvorak tables don't have.
        (US | 5 | 6 | 7, KeyCode::Oem7 | KeyCode::Oem5) => pick('\\', '|'),
        (UK, KeyCode::Oem8) if m.alt_gr => ch('¦'),
        // UK AltGr+vowel: the acute ones.
        (UK, KeyCode::A | KeyCode::E | KeyCode::I | KeyCode::O | KeyCode::U) if m.alt_gr => {
            let lower = match key { KeyCode::A => 'á', KeyCode::E => 'é', KeyCode::I => 'í', KeyCode::O => 'ó', _ => 'ú' };
            ch(if caps { lower.to_uppercase().next().unwrap_or(lower) } else { lower })
        }
        (DE, _) if m.alt_gr => match key {
            KeyCode::Key2 => ch('²'),
            KeyCode::Key3 => ch('³'),
            KeyCode::Key7 => ch('{'),
            KeyCode::Key8 => ch('['),
            KeyCode::Key9 => ch(']'),
            KeyCode::Key0 => ch('}'),
            KeyCode::OemMinus => ch('\\'),
            KeyCode::M => ch('µ'),
            _ => None,
        },
        // The key left of W is < and >; pc-keyboard repeats * µ there.
        (FR, KeyCode::Oem5) => if m.alt_gr { Some(DecodedKey::RawKey(key)) } else { pick('<', '>') },
        (FR, KeyCode::E) if m.alt_gr => ch('€'),
        (JP, KeyCode::OemPlus) if shift => ch('~'),
        // Shift+0 types nothing on a Japanese keyboard.
        (JP, KeyCode::Key0) if shift => Some(DecodedKey::RawKey(KeyCode::Key0)),
        _ => None,
    };
    fix.unwrap_or_else(|| base(i).map_keycode(key, m, h))
}

/// The decoder's layout (main.rs): the one in use, put right.
pub struct Active;

impl KeyboardLayout for Active {
    fn map_keycode(&self, key: KeyCode, m: &Modifiers, h: HandleControl) -> DecodedKey {
        fixed(active(), key, m, h)
    }
}

/// What `key` types in layout `i` with Shift and AltGr as given.
pub fn char_of(i: usize, key: KeyCode, shift: bool, altgr: bool) -> Option<char> {
    char_with(i, key, shift, altgr, false)
}

fn char_with(i: usize, key: KeyCode, shift: bool, altgr: bool, caps: bool) -> Option<char> {
    let m = Modifiers { lshift: shift, alt_gr: altgr, capslock: caps, ..Modifiers::default() };
    match fixed(i, key, &m, HandleControl::Ignore) {
        DecodedKey::Unicode(c) => Some(if c == '\n' { '\r' } else { c }),
        DecodedKey::RawKey(_) => None,
    }
}

// -----| dead keys |-----

/// Whether `ch`, typed with `key`, is a dead key in layout `i`.
fn is_dead(i: usize, key: KeyCode, ch: char) -> bool {
    match i {
        DE => matches!((key, ch), (KeyCode::Oem8, '^') | (KeyCode::OemPlus, '´' | '`')),
        FR => matches!((key, ch), (KeyCode::Oem4, '^' | '¨') | (KeyCode::Key2, '~') | (KeyCode::Key7, '`')),
        _ => false,
    }
}

/// A character `key` typed, through the dead keys: what to type (none
/// while a dead key waits), and a character to type before it (a dead
/// key's own, when the next key doesn't go with it).
pub fn typed(key: KeyCode, ch: char) -> (Option<char>, Option<char>) {
    let waiting = char::from_u32(DEAD.swap(0, Ordering::Relaxed)).filter(|&c| c != '\0');
    if is_dead(active(), key, ch) {
        return match waiting {
            // Two dead keys: both, as they are (^ ^ is "^^").
            Some(d) => (Some(d), Some(ch)),
            None => {
                DEAD.store(ch as u32, Ordering::Relaxed);
                (None, None)
            }
        };
    }
    match waiting {
        None => (None, Some(ch)),
        // Space: the dead key's own character.
        Some(d) if ch == ' ' => (None, Some(d)),
        // Backspace, Enter, Esc: the dead key is let go.
        Some(_) if ch.is_control() => (None, Some(ch)),
        Some(d) => match nt_abi::kbd::combine(d, ch) {
            Some(c) => (None, Some(c)),
            None => (Some(d), Some(ch)),
        },
    }
}

// -----| virtual keys |-----

/// The virtual key layout `i` gives `key`, from its US one (`physical`):
/// Windows' own tables (kbduk, kbdgr, kbdfr, kbd106) for the national
/// layouts; for the US-based ones, the key that types the same on US (so
/// Dvorak's ' key is VK_OEM_7), as Windows' Dvorak does.
pub fn vk(i: usize, key: KeyCode, physical: u32) -> u32 {
    use KeyCode as K;
    let table: Option<u32> = match i {
        UK => match key {
            K::Oem8 => Some(0xDF),
            K::Oem3 => Some(0xC0),
            K::Oem7 => Some(0xDE),
            K::Oem5 => Some(0xDC),
            _ => None,
        },
        DE => match key {
            K::OemMinus => Some(0xDB),
            K::OemPlus => Some(0xDD),
            K::Y => Some(b'Z' as u32),
            K::Z => Some(b'Y' as u32),
            K::Oem4 => Some(0xBA),
            K::Oem6 => Some(0xBB),
            K::Oem1 => Some(0xC0),
            K::Oem3 => Some(0xDE),
            K::Oem8 => Some(0xDC),
            K::Oem7 => Some(0xBF),
            K::Oem2 => Some(0xBD),
            K::Oem5 => Some(0xE2),
            _ => None,
        },
        FR => match key {
            K::OemMinus => Some(0xDB),
            K::OemPlus => Some(0xBB),
            K::Q => Some(b'A' as u32),
            K::W => Some(b'Z' as u32),
            K::Oem4 => Some(0xDD),
            K::Oem6 => Some(0xBA),
            K::A => Some(b'Q' as u32),
            K::Oem1 => Some(b'M' as u32),
            K::Oem3 => Some(0xC0),
            K::Oem8 => Some(0xDE),
            K::Oem7 => Some(0xDC),
            K::Z => Some(b'W' as u32),
            K::M => Some(0xBC),
            K::OemComma => Some(0xBE),
            K::OemPeriod => Some(0xBF),
            K::Oem2 => Some(0xDF),
            K::Oem5 => Some(0xE2),
            _ => None,
        },
        JP => match key {
            K::OemPlus => Some(0xDE),
            K::Oem4 => Some(0xC0),
            K::Oem6 => Some(0xDB),
            K::Oem1 => Some(0xBB),
            K::Oem3 => Some(0xBA),
            K::Oem7 => Some(0xDD),
            // Hankaku/Zenkaku.
            K::Oem8 => Some(0xF3),
            _ => None,
        },
        5 | 6 | 7 => Some(derived(i, key, physical)),
        _ => None,
    };
    table.unwrap_or(physical)
}

/// A US-based layout's virtual key for `key` (see `vk`). The number row
/// keeps VK_0..VK_9 whatever it types, as on every Windows layout.
fn derived(i: usize, key: KeyCode, physical: u32) -> u32 {
    use KeyCode as K;
    if matches!(key, K::Key0 | K::Key1 | K::Key2 | K::Key3 | K::Key4 | K::Key5 | K::Key6 | K::Key7 | K::Key8 | K::Key9) {
        return physical;
    }
    let Some(c) = char_of(i, key, false, false) else { return physical };
    if c.is_ascii_lowercase() {
        return c.to_ascii_uppercase() as u32;
    }
    for &k in US_PUNCTUATION {
        if char_of(US, k, false, false) == Some(c) {
            if let Some(v) = crate::nt::user::physical_vk(k) {
                return v;
            }
        }
    }
    physical
}

const US_PUNCTUATION: &[KeyCode] = &[
    KeyCode::Oem8, KeyCode::OemMinus, KeyCode::OemPlus, KeyCode::Oem4, KeyCode::Oem6, KeyCode::Oem7,
    KeyCode::Oem1, KeyCode::Oem3, KeyCode::OemComma, KeyCode::OemPeriod, KeyCode::Oem2,
];

/// The key a scan code (set 1; `extended`: after E0) is.
pub fn key_of_scan(scan: u8, extended: bool) -> Option<KeyCode> {
    use pc_keyboard::{ScancodeSet, ScancodeSet1};
    if scan == 0 || scan >= 0x80 {
        return None;
    }
    let mut set = ScancodeSet1::new();
    if extended {
        let _ = set.advance_state(0xE0);
    }
    set.advance_state(scan).ok().flatten().map(|e| e.code)
}

/// The letter a key (scan code, not extended) types in the layout in use,
/// lower case: shortcuts (Win+L, Ctrl+Shift+C) follow the layout, as on
/// Windows.
pub fn letter(key: KeyCode) -> Option<char> {
    char_of(active(), key, false, false).filter(|c| c.is_alphabetic()).map(|c| c.to_ascii_lowercase())
}

pub fn letter_of_scan(scan: u8) -> Option<char> {
    key_of_scan(scan, false).and_then(letter)
}

/// The virtual key the layout in use gives a key (a make code, 0xE0xx when
/// extended): Win+Plus is VK_OEM_PLUS wherever the layout puts it.
pub fn vk_of_scan(code: u16) -> Option<u32> {
    let key = key_of_scan((code & 0xFF) as u8, code & 0xFF00 == 0xE000)?;
    let physical = crate::nt::user::physical_vk(key)?;
    Some(vk(active(), key, physical))
}

// -----| for user32 (VEIL_USER_QUERY) |-----

/// MapVirtualKey(code, kind) with the layout in use.
pub fn map_virtual_key(code: u32, kind: u32) -> u32 {
    use crate::nt::user::{layout_vk, physical_scan};
    let keys = || (0u8..0x80).flat_map(|s| [(s, false), (s, true)]).filter_map(|(s, e)| key_of_scan(s, e));
    match kind {
        // MAPVK_VK_TO_VSC, MAPVK_VK_TO_VSC_EX (E0 in the high byte).
        0 | 4 => {
            let code = match code {
                0x10 => 0xA0,
                0x11 => 0xA2,
                0x12 => 0xA4,
                c => c,
            };
            keys().find_map(|k| {
                let (vk, side) = layout_vk(k)?;
                (vk == code || side == Some(code)).then(|| physical_scan(k)).flatten()
            })
            .map_or(0, |(scan, ext)| if kind == 4 && ext { 0xE000 | scan } else { scan })
        }
        // MAPVK_VSC_TO_VK (Shift, Ctrl, Alt as either), MAPVK_VSC_TO_VK_EX.
        1 | 3 => {
            let ext = code >> 8 == 0xE0 || code >> 8 == 0xE1;
            let Some(key) = key_of_scan(code as u8, ext) else { return 0 };
            match layout_vk(key) {
                Some((_, Some(side))) if kind == 3 => side,
                Some((vk, _)) => vk,
                None => 0,
            }
        }
        // MAPVK_VK_TO_CHAR: the unshifted character, letters in capitals;
        // a dead key's with the top bit.
        2 => {
            let i = active();
            keys().find_map(|k| {
                let (vk, _) = layout_vk(k)?;
                if vk != code {
                    return None;
                }
                let c = char_of(i, k, false, false)?;
                let dead = if is_dead(i, k, c) { 0x8000_0000 } else { 0 };
                Some(c.to_uppercase().next().unwrap_or(c) as u32 | dead)
            })
            .unwrap_or(0)
        }
        _ => 0,
    }
}

/// What virtual key `code` types in layout `i` (nt_abi::kbd::query::CHAR):
/// the character, or 0, and whether it's a dead key.
pub fn char_of_vk(i: usize, code: u32, shift: bool, altgr: bool, caps: bool) -> [i32; 2] {
    let i = i.min(LAYOUTS.len() - 1);
    for scan in 1u8..0x80 {
        let Some(key) = key_of_scan(scan, false) else { continue };
        if crate::nt::user::is_numpad(key) || crate::nt::user::physical_vk(key).map(|p| vk(i, key, p)) != Some(code) {
            continue;
        }
        // (A key that types nothing with AltGr doesn't type what it does
        // without.)
        let Some(c) = char_with(i, key, shift, altgr, caps) else { return [0, 0] };
        if altgr && Some(c) == char_with(i, key, shift, false, caps) {
            return [0, 0];
        }
        return [c as i32, is_dead(i, key, c) as i32];
    }
    [0, 0]
}

/// VkKeyScan(ch) with the layout in use: the virtual key in the low byte,
/// the shift state in the high one (1 Shift, 2 Ctrl, 4 Alt; AltGr is
/// Ctrl+Alt); -1 when no key types it.
pub fn vk_key_scan(ch: u16) -> i16 {
    use crate::nt::user::layout_vk;
    let i = active();
    match ch {
        0x0D => return 0x0D,
        0x0A => return 0x020D,
        _ => {}
    }
    let Some(want) = char::from_u32(ch as u32) else { return -1 };
    let mut states: Vec<(bool, bool, i16)> = alloc::vec![(false, false, 0), (true, false, 1)];
    if LAYOUTS[i].altgr {
        states.push((false, true, 6));
        states.push((true, true, 7));
    }
    for (shift, altgr, bits) in states {
        for scan in 1u8..0x80 {
            let Some(k) = key_of_scan(scan, false) else { continue };
            // The numeric keypad's keys type digits too: the main ones are
            // what Windows answers.
            if crate::nt::user::is_numpad(k) {
                continue;
            }
            if char_of(i, k, shift, altgr) == Some(want) {
                if let Some((vk, _)) = layout_vk(k) {
                    return (bits << 8) | vk as i16;
                }
            }
        }
    }
    // Ctrl+letter: the control characters.
    if (1..=26).contains(&ch) {
        let r = vk_key_scan(ch + 0x60);
        if r != -1 {
            return 0x0200 | (r & 0xFF);
        }
    }
    -1
}

// -----| the lists, kept |-----

fn parse(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return None;
    }
    let mut list: Vec<u8> = Vec::new();
    for line in lines {
        if let Some(v) = line.strip_prefix("layouts=") {
            for id in v.split(',') {
                if let Some(i) = by_id(id.trim()) {
                    if !list.contains(&(i as u8)) && list.len() < MAX_LIST {
                        list.push(i as u8);
                    }
                }
            }
        }
    }
    (!list.is_empty()).then_some(list)
}

fn read(path: &str) -> Option<Vec<u8>> {
    let bytes = crate::fs::vfs::VFS.read_file(path).ok()?;
    parse(&String::from_utf8(bytes).ok()?)
}

fn write(path: &str, list: &[u8]) -> bool {
    let ids: Vec<&str> = list.iter().map(|&i| LAYOUTS[i as usize].id).collect();
    let text = format!("{}\nlayouts={}\n", HEADER, ids.join(","));
    crate::fs::vfs::VFS.write_file(path, text.as_bytes()).is_ok()
}

fn signin_list() -> Vec<u8> {
    read(SIGNIN_CFG).unwrap_or_else(|| alloc::vec![US as u8])
}

/// The sign-in screen's layouts.
pub fn signin_layouts() -> Vec<usize> {
    signin_list().iter().map(|&i| i as usize).collect()
}

/// A new list: the first layout in use, any dead key forgotten, and the
/// list told to Windows programs (HKU\.DEFAULT\Keyboard Layout\Preload).
fn put(list: Vec<u8>, home: Option<String>) {
    ACTIVE.store(list[0], Ordering::Relaxed);
    DEAD.store(0, Ordering::Relaxed);
    publish(&list);
    *STATE.lock() = State { list, home };
}

fn publish(list: &[u8]) {
    use crate::nt::registry::{kernel_delete, kernel_key, kernel_set};
    let _ = kernel_key(PRELOAD, true);
    for n in 1..=MAX_LIST {
        let name = format!("{}", n);
        match list.get(n - 1) {
            Some(&i) => {
                let data: Vec<u8> = LAYOUTS[i as usize].klid.encode_utf16().chain(core::iter::once(0))
                    .flat_map(|u| u.to_le_bytes()).collect();
                kernel_set(PRELOAD, &name, 1, data);
            }
            None => {
                kernel_delete(PRELOAD, Some(&name));
            }
        }
    }
}

/// After the disks mount: the sign-in screen's layouts.
pub fn load() {
    put(signin_list(), None);
}

/// At sign-in: the user's layouts (the sign-in screen's if they have none
/// kept), the first in use.
pub fn start_session(home: Option<String>) {
    let mine = home.as_deref().and_then(|h| read(&crate::userland::apps::join_in(h, FILE)));
    let list = mine.unwrap_or_else(|| STATE.lock().list.clone());
    let list = if list.is_empty() { signin_list() } else { list };
    put(list, home);
}

/// At sign-out: the sign-in screen's again.
pub fn end_session() {
    put(signin_list(), None);
}

/// Win+Space: the next layout in the list (its index). None with one.
pub fn next() -> Option<usize> {
    let s = STATE.lock();
    if s.list.len() < 2 {
        return None;
    }
    let now = active() as u8;
    let at = s.list.iter().position(|&i| i == now).unwrap_or(0);
    let to = s.list[(at + 1) % s.list.len()];
    drop(s);
    ACTIVE.store(to, Ordering::Relaxed);
    DEAD.store(0, Ordering::Relaxed);
    Some(to as usize)
}

/// The signed-in user's layouts (the first in use), kept.
pub fn set_list(list: &[usize]) -> Result<(), &'static str> {
    if list.is_empty() {
        return Err("at least one layout is needed");
    }
    if list.len() > MAX_LIST {
        return Err("at most four layouts");
    }
    let mut l: Vec<u8> = Vec::new();
    for &i in list {
        if i >= LAYOUTS.len() {
            return Err("no such layout");
        }
        if !l.contains(&(i as u8)) {
            l.push(i as u8);
        }
    }
    let home = STATE.lock().home.clone();
    let Some(home) = home else { return Err("nobody is signed in") };
    let ok = write(&crate::userland::apps::join_in(&home, FILE), &l);
    put(l, Some(home));
    if ok { Ok(()) } else { Err("in use, but couldn't be kept") }
}

/// The first-time setup's choice, before there is any account: the sign-in
/// screen's, which the first user starts with too. In use at once.
pub fn choose_in_setup(i: usize) -> Result<(), &'static str> {
    if crate::security::users::USER_DB.lock().setup != crate::security::users::Setup::Wizard || i >= LAYOUTS.len() {
        return Err("only while VEILOS is being set up");
    }
    let list = alloc::vec![i as u8];
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    let kept = read(SIGNIN_CFG).as_ref() == Some(&list) || write(SIGNIN_CFG, &list);
    put(list, None);
    if kept { Ok(()) } else { Err("in use, but couldn't be kept (/etc can't be written)") }
}

/// An administrator's layouts for the sign-in screen too.
pub fn copy_to_signin() -> Result<(), &'static str> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    let list: Vec<u8> = list().iter().map(|&i| i as u8).collect();
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    if !write(SIGNIN_CFG, &list) {
        return Err("/etc can't be written");
    }
    let names: Vec<usize> = list.iter().map(|&i| i as usize).collect();
    crate::security::access::seclog(&format!("set the sign-in screen's keyboard to {}", list_text(&names)));
    Ok(())
}
