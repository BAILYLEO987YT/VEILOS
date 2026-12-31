// =====================================================================
// -----| Login and lock screens (ACCOUNTS_DESIGN.md, sections 6 and 7) |-----
// =====================================================================
//
// Everything before the desktop: the first-boot wizard (its steps before the
// account are in login/setup_steps.rs), the upgrade step,
// account tiles, signing in (one field per sign-in step), the first-sign-in
// setup, and the lock screen. Behaviour is kernel code, always; only the
// look (colours, welcome message, clock, layout) comes from a script, and
// that script is read with an allowlist and can't run anything.
//
//   Keyboard: Tab / Shift+Tab between fields, Left/Right/Home/End/Delete in
//   a field, Enter for the main button, Esc to go back, arrows on the tiles.
//   Mouse: click fields (the caret goes where you click), tiles, buttons.
//
// The look, most specific first: the selected account's
// /home/<name>/login.vsh, the last signed-in user's (at boot and for the
// guest), the system's /etc/greeter.vsh, then the one built in here. A strip
// the kernel draws itself, naming the account, sits on top of every look so
// a look can't pass for another account's or a system prompt.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

mod setup_steps;

use setup_steps::{Page, Steps};
use crate::gfx::graphics::Color;
use crate::gui::gui_toolkit::{text_on, ColorPalette, Rect, ACTIVE_THEME};
use crate::gui::look::{self, Kind};
use crate::gui::text::{self, Face};
use crate::gui::ui::{commit_dirty_rect, draw_rect_atomic, screen_h, screen_w};
use crate::security::users::{self, AuthError, KeyProof, Method, Setup, Step, User, UserRole};

/// Caps Lock is on (main.rs, from the keyboard's scancodes).
pub static CAPS_LOCK: AtomicBool = AtomicBool::new(false);

// =====================================================================
// -----| the look |-----
// =====================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClockMode {
    Off,
    H24,
    H12,
}

#[derive(Clone)]
struct Look {
    bg: Color,
    card: Color,
    accent: Color,
    text: Color,
    dim: Color,
    field: Color,
    welcome: String,
    clock: ClockMode,
    left: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color { r, g, b }
}

impl Look {
    /// The theme's: the locked session's own, or the system's.
    fn builtin() -> Look {
        let p = ACTIVE_THEME.lock().palette;
        Look {
            bg: p.sunken,
            card: p.surface,
            accent: p.accent,
            text: p.text_primary,
            dim: p.text_secondary,
            field: p.background,
            welcome: String::new(),
            clock: ClockMode::H24,
            left: false,
        }
    }

    /// The theme with this look's colours in it, for what gui::look draws.
    fn palette(&self) -> ColorPalette {
        let mut p = ACTIVE_THEME.lock().palette;
        if self.accent != p.accent {
            p.accent = self.accent;
            p.accent_hover = look::mix(self.accent, self.text, 20);
            p.on_accent = text_on(self.accent);
        }
        if self.card != p.surface || self.text != p.text_primary {
            p.border = look::mix(self.card, self.text, 20);
        }
        p.sunken = self.bg;
        p.surface = self.card;
        p.background = self.field;
        p.text_primary = self.text;
        p.text_secondary = self.dim;
        p
    }

    /// Words about something that went wrong, readable on the card.
    fn trouble(&self) -> Color {
        look::mix(self.palette().danger, self.text, 35)
    }
}

/// What a login look may set: values only. Anything else stops the look
/// from loading (the next one in line is used).
struct LookHost {
    look: Look,
}

fn look_color(v: &crate::vsh::vsh_lang::VValue) -> Result<Color, String> {
    use crate::vsh::vsh_lang::VValue;
    match v {
        VValue::Color(c) => Ok(rgb(c.r, c.g, c.b)),
        VValue::String(s) if s.len() == 7 && s.starts_with('#') => {
            let h = |a: usize| u8::from_str_radix(&s[a..a + 2], 16).map_err(|_| format!("bad colour '{}'", s));
            Ok(rgb(h(1)?, h(3)?, h(5)?))
        }
        other => Err(format!("expects a colour, got {}", other.type_name())),
    }
}

impl crate::vsh::vsh_lang::Host for LookHost {
    fn set_system(&mut self, name: &str, v: &crate::vsh::vsh_lang::VValue) -> Result<(), String> {
        use crate::vsh::vsh_lang::VValue;
        let l = &mut self.look;
        match name {
            "LOGIN_BACKGROUND" => l.bg = look_color(v)?,
            "LOGIN_CARD" => l.card = look_color(v)?,
            "LOGIN_ACCENT" => l.accent = look_color(v)?,
            "LOGIN_TEXT" => l.text = look_color(v)?,
            "LOGIN_TEXT_DIM" => l.dim = look_color(v)?,
            "LOGIN_FIELD" => l.field = look_color(v)?,
            "LOGIN_WELCOME" => match v {
                // Printable, at most 60 characters: it's drawn in a fixed
                // frame, not as part of the screen.
                VValue::String(s) => l.welcome = s.chars().filter(|c| !c.is_control()).take(60).collect(),
                other => return Err(format!("expects a string, got {}", other.type_name())),
            },
            "LOGIN_CLOCK" => l.clock = match v {
                VValue::String(s) if s == "24h" => ClockMode::H24,
                VValue::String(s) if s == "12h" => ClockMode::H12,
                VValue::String(s) if s == "off" => ClockMode::Off,
                _ => return Err(String::from("expects \"24h\", \"12h\" or \"off\"")),
            },
            "LOGIN_LAYOUT" => l.left = match v {
                VValue::String(s) if s == "center" => false,
                VValue::String(s) if s == "left" => true,
                _ => return Err(String::from("expects \"center\" or \"left\"")),
            },
            other => return Err(format!("'{}' can't be set in a login look", other)),
        }
        Ok(())
    }

    fn call(&mut self, name: &str, _args: &[crate::vsh::vsh_lang::CallArg]) -> Option<Result<crate::vsh::vsh_lang::VValue, String>> {
        Some(Err(format!("a login look can't call {}()", name)))
    }
}

/// Read a look: Some only if every line is allowed.
fn load_look(path: &str) -> Option<Look> {
    let bytes = crate::fs::vfs::VFS.read_file(path).ok()?;
    let text = core::str::from_utf8(&bytes).ok()?;
    // Values only: no event handlers or functions, even unused ones.
    if text.contains("on_event") || text.contains("function") || text.contains("import") {
        crate::serial_println!("[LOGIN] {}: not used (a look holds values only)", path);
        return None;
    }
    let mut host = LookHost { look: Look::builtin() };
    let mut interp = crate::vsh::vsh_lang::Interp::new();
    let errs = interp.load(path, text, &mut host);
    if !errs.is_empty() {
        crate::serial_println!("[LOGIN] {}: not used: {}", path, errs[0]);
        return None;
    }
    Some(host.look)
}

fn last_user() -> Option<String> {
    let b = crate::fs::vfs::VFS.read_file(users::LAST_USER_PATH).ok()?;
    let s = core::str::from_utf8(&b).ok()?.trim();
    (!s.is_empty()).then(|| String::from(s))
}

/// The look for `account` (None: no account chosen yet).
fn look_for(account: Option<&str>) -> Look {
    if crate::sys::recovery::safe_mode() {
        return Look::builtin();
    }
    let home = |name: &str| users::USER_DB.lock().find(name)
        .filter(|u| u.role != UserRole::Guest)
        .map(|u| format!("{}/login.vsh", u.home_dir));
    account.and_then(home).and_then(|p| load_look(&p))
        .or_else(|| last_user().as_deref().and_then(home).and_then(|p| load_look(&p)))
        .or_else(|| load_look("/etc/greeter.vsh"))
        .unwrap_or_else(Look::builtin)
}

// =====================================================================
// -----| a text field |-----
// =====================================================================

struct Field {
    label: String,
    chars: Vec<char>,
    caret: usize,
    masked: bool,
    reveal: bool,
    max: usize,
}

impl Field {
    fn new(label: &str, masked: bool) -> Self {
        Field { label: String::from(label), chars: Vec::new(), caret: 0, masked, reveal: false, max: users::PASSWORD_MAX }
    }

    fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// What is shown: `*`s for a hidden secret.
    fn shown(&self) -> String {
        if self.masked && !self.reveal { "*".repeat(self.chars.len()) } else { self.text() }
    }

    fn insert(&mut self, c: char) {
        if self.chars.len() < self.max {
            self.chars.insert(self.caret, c);
            self.caret += 1;
        }
    }

    fn backspace(&mut self) {
        if self.caret > 0 {
            self.caret -= 1;
            self.chars.remove(self.caret);
        }
    }

    fn delete(&mut self) {
        if self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }

    /// Put the caret at the character nearest `dx` pixels into the text.
    fn place(&mut self, dx: i32) {
        let shown: Vec<char> = self.shown().chars().collect();
        let mut best = 0;
        for i in 0..=shown.len() {
            let w = text::measure(Face::Ui, &shown[..i].iter().collect::<String>());
            if w <= dx + 3 {
                best = i;
            }
        }
        self.caret = best;
    }

    /// Overwrite and empty (a secret).
    fn wipe(&mut self) {
        for c in self.chars.iter_mut() {
            *c = '\0';
        }
        self.chars.clear();
        self.caret = 0;
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        self.wipe();
    }
}

// =====================================================================
// -----| screens |-----
// =====================================================================

enum Screen {
    /// A new install: create the first account.
    Wizard(Wizard),
    /// Accounts from before v2: pick the first admin.
    Upgrade { sel: usize },
    /// Pick an account.
    Tiles { sel: usize },
    /// Sign in as `user`, one field per sign-in step.
    Credentials { user: String, fields: Vec<Field>, back: bool, upgrade: bool },
    /// A hidden account: its name, then one secret per sign-in step. The
    /// screen never looks the account up (whether it exists, its name, how
    /// many steps): whoever knows it adds the steps it has ("Add a step").
    Other { name: Field, steps: Vec<Field> },
    /// Signed in; first: a password the role needs, the saved-key choices.
    Setup(SetupState),
    /// The accounts can't be read: nobody signs in.
    Damaged,
    /// The session is locked.
    Locked { fields: Vec<Field> },
}

struct Wizard {
    page: Page,
    steps: Steps,
    name: Field,
    display: Field,
    pw: Field,
    pw2: Field,
    pin: bool,
    auto: bool,
    recovery: bool,
    admin_slot: bool,
    guest: bool,
    /// Making the first admin of an upgrade (not a new install).
    upgrade: bool,
    code: String,
}

impl Wizard {
    fn new(upgrade: bool) -> Self {
        Wizard {
            page: if upgrade { Page::Account } else { Page::Welcome },
            steps: Steps::new(),
            name: Field::new("Username (a-z, 0-9, . _ -)", false),
            display: Field::new("Your name (optional)", false),
            pw: Field::new("Password or PIN (strongly recommended)", true),
            pw2: Field::new("Type it again", true),
            pin: false,
            auto: false,
            recovery: true,
            admin_slot: false,
            guest: true,
            upgrade,
            code: String::new(),
        }
    }
}

struct SetupState {
    user: String,
    page: u8,
    need_pw: bool,
    old: String,
    pw: Field,
    pw2: Field,
    recovery: bool,
    admin_slot: bool,
    code: String,
}

impl Drop for SetupState {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8.
        unsafe { self.old.as_bytes_mut().fill(0) };
    }
}

/// Something that can be clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Field(usize, i32),
    Reveal(usize),
    Tile(usize),
    Other,
    AddStep,
    Back,
    Primary,
    Toggle(u8),
    /// A row of a setup step's list.
    Pick(usize),
    LookAgain,
    SignOut,
    Restart,
    Shutdown,
}

struct Ui {
    screen: Screen,
    focus: usize,
    error: String,
    buttons: Vec<(i32, i32, i32, i32, Btn)>,
    hover: Option<Btn>,
    look: Look,
    look_key: Option<String>,
    painted_tick: u64,
    /// The Other screen's sign-in delay ends (ticks; 0: none).
    wait_until: u64,
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);
/// Bumped when something changes, so the GUI loop repaints.
static DIRTY: AtomicBool = AtomicBool::new(true);
static LAST_HALF_SECOND: AtomicU64 = AtomicU64::new(0);

/// Something it shows changed (the keyboard layout, from Win+Space).
pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Release);
}

fn set_screen(screen: Screen, look_for_account: Option<&str>) {
    let look = look_for(look_for_account);
    let mut g = UI.lock();
    *g = Some(Ui {
        screen,
        focus: 0,
        error: String::new(),
        buttons: Vec::new(),
        hover: None,
        look,
        look_key: look_for_account.map(String::from),
        painted_tick: 0,
        wait_until: 0,
    });
    DIRTY.store(true, Ordering::Release);
}

/// The accounts shown as tiles: on, not hidden, not root (the guest if on).
fn tile_accounts() -> Vec<(String, String, String)> {
    users::USER_DB.lock().users.iter()
        .filter(|u| u.enabled && !u.hidden && u.role != UserRole::Root)
        .map(|u| (u.username.clone(), u.display_name.clone(), String::from(u.role.name())))
        .collect()
}

fn any_hidden() -> bool {
    users::USER_DB.lock().users.iter().any(|u| u.enabled && u.hidden && u.role != UserRole::Root)
}

/// The fields for `user`'s sign-in steps.
/// Most fields the Other screen offers (one per sign-in step).
const OTHER_MAX_STEPS: usize = 4;

fn other_screen() -> Screen {
    Screen::Other { name: Field::new("Username", false), steps: alloc::vec![Field::new("Password or PIN", true)] }
}

fn step_fields(user: &str) -> Vec<Field> {
    let db = users::USER_DB.lock();
    let Some(u) = db.find(user) else { return alloc::vec![Field::new("Password", true)] };
    u.steps.iter().enumerate().map(|(i, s)| {
        // What the field takes: password, PIN and the account's installed
        // methods (not while it must change its password: only then the
        // password works). A device method: the field left empty.
        let mut typed: Vec<String> = Vec::new();
        let mut device: Vec<String> = Vec::new();
        if s.methods.iter().any(|m| matches!(m, Method::Password(_))) {
            typed.push(String::from("Password"));
        }
        if s.methods.iter().any(|m| matches!(m, Method::Pin(_))) {
            typed.push(String::from("PIN"));
        }
        if !u.must_change {
            for m in &s.methods {
                if let Method::Plugin { name, .. } = m {
                    if let Some(info) = crate::security::signin::find(name) {
                        match info.prompt {
                            crate::security::signin::Prompt::Text => typed.push(info.label),
                            crate::security::signin::Prompt::Device => device.push(info.label),
                        }
                    }
                }
            }
        }
        let mut what = match typed.len() {
            0 => String::from("Password"),
            1 => typed[0].clone(),
            n => format!("{} or {}", typed[..n - 1].join(", "), typed[n - 1]),
        };
        if !device.is_empty() {
            what.push_str(&format!(" (empty: {})", device.join(" or ")));
        }
        let label = if u.steps.len() > 1 { format!("{} (step {} of {})", what, i + 1, u.steps.len()) } else { what };
        Field::new(&label, true)
    }).collect()
}

/// The login screen: the setup if one is pending, else the tiles (or, with
/// one account, its sign-in).
pub fn enter_login() {
    let setup = users::USER_DB.lock().setup;
    match setup {
        Setup::Wizard => set_screen(Screen::Wizard(Wizard::new(false)), None),
        Setup::Upgrade => set_screen(Screen::Upgrade { sel: 0 }, None),
        Setup::Damaged => set_screen(Screen::Damaged, None),
        Setup::Done => {
            let tiles = tile_accounts();
            if tiles.len() == 1 && !any_hidden() {
                let user = tiles[0].0.clone();
                let fields = step_fields(&user);
                set_screen(Screen::Credentials { user: user.clone(), fields, back: false, upgrade: false }, Some(&user));
            } else {
                let last = last_user();
                let sel = last.and_then(|l| tiles.iter().position(|t| t.0.eq_ignore_ascii_case(&l))).unwrap_or(0);
                set_screen(Screen::Tiles { sel }, None);
            }
        }
    }
}

/// The lock screen for the signed-in user.
pub fn enter_lock() {
    users::drop_elevation();
    let user = users::SESSION.lock().username.clone();
    let fields = step_fields(&user);
    set_screen(Screen::Locked { fields }, Some(&user));
}

// =====================================================================
// -----| signing in |-----
// =====================================================================

fn go_desktop() {
    crate::gui::desktop::DESKTOP_PHASE.store(crate::gui::desktop::DesktopPhase::Desktop as u8, Ordering::Release);
    *UI.lock() = None;
}

/// After the secrets were right: the session, the saved keys, the user's
/// clipboard and script. `first` opens the saved keys (None: no password).
fn start_session(user: &str, proof: &KeyProof, how: &str) {
    use crate::security::encryption::{self as cen, Unlock};
    users::SESSION.lock().login(user);
    users::elevate();
    let role = users::USER_DB.lock().find(user).map(|u| u.role);
    if role != Some(UserRole::Guest) {
        let with = match proof {
            KeyProof::Typed(s) => Some(Unlock::Secret(s)),
            KeyProof::Secret { key, .. } => Some(Unlock::Key(key)),
            KeyProof::System => Some(Unlock::System),
            KeyProof::Closed { .. } => None,
        };
        // A sign-in method without a secret: the keys wait for the
        // password or PIN.
        let Some(with) = with else {
            crate::serial_println!("[CEN] {}: signed in by a method with no secret; saved keys stay closed", user);
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Saved keys", "Closed: KEYS OPEN with your password");
            crate::gui::desktop::session_started(user, how);
            return;
        };
        if let Err(e) = cen::cen_unlock_user(user, with) {
            crate::serial_println!("[CEN] {}: keys not unlocked: {}", user, e);
            let msg = match e {
                cen::CenError::DecryptionFailed if cen::cen_slot_info(user).recovery =>
                    "Kept, not opened: terminal KEYS RECOVER",
                cen::CenError::DecryptionFailed => "Kept, not opened: terminal KEYS RELINK",
                _ => "Not opened (serial log); kept",
            };
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Saved keys", msg);
        }
    }
    crate::gui::desktop::session_started(user, how);
}

/// Does `user` need the first-sign-in setup?
fn needs_setup(user: &str) -> Option<SetupState> {
    let db = users::USER_DB.lock();
    let u = db.find(user)?;
    if u.role == UserRole::Guest {
        return None;
    }
    let need_pw = u.must_change || !db.meets_role_rule(u);
    if !need_pw && u.keys_chosen {
        return None;
    }
    Some(SetupState {
        user: u.username.clone(),
        page: if need_pw { 0 } else { 1 },
        need_pw,
        old: String::new(),
        pw: Field::new("New password", true),
        pw2: Field::new("Type it again", true),
        recovery: true,
        admin_slot: !u.has_secret(),
        code: String::new(),
    })
}

/// Enter on a sign-in: check every step, then the session (or the setup).
fn try_sign_in(ui: &mut Ui) {
    // A tile's account, or (Other) the name typed: the same check, and a
    // failure looks the same whether or not that account exists.
    let (user, fields, upgrade) = match &mut ui.screen {
        Screen::Credentials { user, fields, upgrade, .. } => (user.clone(), fields, *upgrade),
        Screen::Other { name, steps } => (name.text(), steps, false),
        _ => return,
    };
    let secrets: Vec<String> = fields.iter().map(|f| f.text()).collect();
    let refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
    let result = {
        let mut db = users::USER_DB.lock();
        let r = match db.find_mut(&user) {
            None => no_such_account(&user, &refs),
            Some(u) => u.authenticate_with_proof(&refs).map(|p| (u.username.clone(), p)),
        };
        db.save();
        r
    };
    // A refusal to wait never checked the secret: keep what was typed.
    if !matches!(result, Err(AuthError::Wait(_))) {
        for f in fields.iter_mut() {
            f.wipe();
        }
    }
    match result {
        Ok((name, proof)) => {
            if upgrade {
                finish_upgrade(&name);
            }
            let how = match proof.method() {
                Some(m) => format!("signed in with {}", m),
                None => String::from("signed in"),
            };
            start_session(&name, &proof, &how);
            match needs_setup(&name) {
                Some(mut st) => {
                    st.old = secrets.first().cloned().unwrap_or_default();
                    ui.screen = Screen::Setup(st);
                    ui.focus = 0;
                    ui.error.clear();
                }
                None => go_desktop_from(ui),
            }
        }
        Err(e) => {
            crate::security::access::seclog_line(&user, &format!("sign-in refused ({:?})", e));
            ui.error = e.message();
            // Other: keep the name typed, back to its first secret.
            let other = matches!(ui.screen, Screen::Other { .. });
            ui.focus = other as usize;
            // Other's countdown comes from this answer alone (the account
            // isn't looked up there, so a name that is none counts down too).
            ui.wait_until = match e {
                AuthError::Wait(s) if other => crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + s * 1_000,
                _ => 0,
            };
        }
    }
}

/// Names typed on the Other screen that are no account: their failures
/// and delay, so a name that doesn't exist backs off like one that does.
/// (name, failures in a row, delay until); in memory, the latest few.
static MISSES: Mutex<Vec<(String, u32, u64)>> = Mutex::new(Vec::new());
const MISSES_KEPT: usize = 32;

/// A sign-in to a name that is no account: the same time spent (a check
/// per secret typed), the same back-off and the same answers as a wrong
/// secret for a real one.
pub fn no_such_account(name: &str, secrets: &[&str]) -> Result<(String, KeyProof), AuthError> {
    let name = name.to_ascii_lowercase();
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    let mut misses = MISSES.lock();
    let i = match misses.iter().position(|m| m.0 == name) {
        Some(i) => i,
        None => {
            if misses.len() >= MISSES_KEPT {
                misses.remove(0);
            }
            misses.push((name, 0, 0));
            misses.len() - 1
        }
    };
    if misses[i].2 > now {
        return Err(AuthError::Wait((misses[i].2 - now).div_ceil(1_000)));
    }
    for s in secrets.iter().take(OTHER_MAX_STEPS).chain(secrets.is_empty().then_some(&"")) {
        users::spend_verify_time(s);
    }
    misses[i].1 = misses[i].1.saturating_add(1);
    let delay = users::POLICY.lock().delay_secs(misses[i].1);
    if delay > 0 {
        misses[i].2 = now + delay * 1_000;
    }
    Err(AuthError::Incorrect)
}

/// Leaving the login screen (the Ui is dropped by go_desktop's caller).
fn go_desktop_from(ui: &mut Ui) {
    ui.screen = Screen::Tiles { sel: 0 };
    PENDING_DESKTOP.store(true, Ordering::Release);
}

/// Set by a screen that is done; the Ui is dropped outside its own lock.
static PENDING_DESKTOP: AtomicBool = AtomicBool::new(false);

/// The upgrade's first admin is `user`: an Admin, and the owner of the
/// files already on the disk.
fn finish_upgrade(user: &str) {
    let uid = {
        let mut db = users::USER_DB.lock();
        let Some(u) = db.find_mut(user) else { return };
        u.role = UserRole::Admin;
        let uid = u.uid;
        db.finish_setup();
        uid
    };
    crate::security::access::set_default_owner(uid);
    crate::security::access::seclog_line(user, "chosen as the first admin (upgrade)");
}

/// Enter on the lock screen.
fn try_unlock(ui: &mut Ui) {
    let Screen::Locked { fields } = &mut ui.screen else { return };
    let secrets: Vec<String> = fields.iter().map(|f| f.text()).collect();
    let refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
    let result = users::SESSION.lock().verify_unlock(&refs);
    // A refusal to wait never checked the secret: keep what was typed.
    if !matches!(result, Err(AuthError::Wait(_))) {
        for f in fields.iter_mut() {
            f.wipe();
        }
    }
    let name = users::SESSION.lock().username.clone();
    match result {
        Ok(proof) => {
            users::SESSION.lock().complete_unlock();
            users::elevate();
            crate::security::access::seclog(&match proof.method() {
                Some(m) => format!("unlocked the screen with {}", m),
                None => String::from("unlocked the screen"),
            });
            crate::vsh::shell::queue_session_event(crate::vsh::shell::SessionEvent::Unlocked(name));
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Success, "Unlocked", "Welcome back");
            go_desktop_from(ui);
        }
        Err(e) => {
            crate::security::access::seclog(&format!("screen unlock refused ({:?})", e));
            ui.error = e.message();
            ui.focus = 0;
        }
    }
}

/// The wizard's Next.
fn wizard_next(ui: &mut Ui) {
    let Screen::Wizard(w) = &mut ui.screen else { return };
    ui.error.clear();
    match w.page {
        Page::Welcome => {
            w.page = w.page.next();
            setup_steps::entered(w);
        }
        Page::Keyboard | Page::Wifi | Page::Zone => {
            match setup_steps::next(w) {
                Ok(true) => {
                    w.page = w.page.next();
                    setup_steps::entered(w);
                }
                Ok(false) => {}
                Err(e) => ui.error = e,
            }
            ui.focus = 0;
        }
        Page::Account => {
            let name = w.name.text().to_ascii_lowercase();
            if let Err(e) = users::validate_username(&name) {
                ui.error = format!("Username: {}", e);
                return;
            }
            if users::USER_DB.lock().find(&name).is_some() {
                ui.error = String::from("That username is taken");
                return;
            }
            w.page = Page::Password;
            ui.focus = 0;
        }
        Page::Password => {
            let pw = w.pw.text();
            if pw != w.pw2.text() {
                ui.error = String::from("The two don't match");
                return;
            }
            if !pw.is_empty() {
                let kind = if w.pin { users::SecretKind::Pin } else { users::SecretKind::Password };
                if let Err(e) = users::validate_secret(kind, &pw) {
                    ui.error = e;
                    return;
                }
            }
            if pw.is_empty() {
                w.admin_slot = true; // the only way to its keys
            } else {
                w.auto = false;
            }
            w.page = Page::Keys;
        }
        Page::Keys => w.page = Page::Guest,
        Page::Guest => wizard_finish(ui),
        Page::Done => PENDING_DESKTOP.store(true, Ordering::Release),
    }
}

/// Create the first account, sign in, keys, guest.
fn wizard_finish(ui: &mut Ui) {
    let Screen::Wizard(w) = &mut ui.screen else { return };
    let name = w.name.text().to_ascii_lowercase();
    let pw = w.pw.text();
    let mut user = User::new(&name, "", UserRole::Admin);
    if !pw.is_empty() {
        let m = if w.pin { Method::pin(&pw) } else { Method::password(&pw) };
        user.steps.push(Step { methods: alloc::vec![m] });
    }
    let display = users::clean_display_name(&w.display.text());
    if !display.is_empty() {
        user.display_name = display;
    }
    let added = users::USER_DB.lock().add(user);
    if let Err(e) = added {
        w.page = Page::Account;
        ui.error = e;
        return;
    }
    {
        let mut db = users::USER_DB.lock();
        if let Some(g) = db.find_mut("guest") {
            g.enabled = w.guest;
        }
        if w.auto && pw.is_empty() {
            let _ = db.set_auto_login(&name, true);
        }
        if !w.upgrade {
            db.finish_setup();
        }
        db.save();
    }
    if w.upgrade {
        finish_upgrade(&name);
    }
    crate::security::access::seclog_line(&name, if w.upgrade { "created as the first admin (upgrade)" } else { "created as the first account (first boot)" });
    let proof = if pw.is_empty() { KeyProof::System } else { KeyProof::Typed(pw.clone()) };
    start_session(&name, &proof, "signed in (first boot)");
    let (code, error) = apply_key_choices(&name, w.admin_slot, w.recovery);
    w.code = code;
    w.pw.wipe();
    w.pw2.wipe();
    w.page = Page::Done;
    if let Some(e) = error {
        ui.error = e;
    }
}

/// The saved-key choices of the wizard or the first-sign-in setup, for the
/// signed-in `user`: the admin slot and the recovery key. Each is logged,
/// and the account records what took effect, not what was asked for.
/// Gives the recovery key to show (empty: none) and what went wrong.
fn apply_key_choices(user: &str, admin_slot: bool, recovery: bool) -> (String, Option<String>) {
    use crate::security::encryption as cen;
    let has_secret = users::USER_DB.lock().find(user).is_some_and(|u| u.has_secret());
    let mut errors: Vec<String> = Vec::new();
    // No password: the system opens the keys already, so the admin slot is
    // what there is.
    let slot = if !has_secret {
        true
    } else if admin_slot {
        match cen::cen_set_system_slot(user, true) {
            Ok(()) => true,
            Err(e) => {
                errors.push(format!("Admin slot not set: {}", e));
                false
            }
        }
    } else {
        false
    };
    let mut code = String::new();
    if recovery {
        match cen::cen_new_recovery_key(user) {
            Ok(c) => code = c,
            Err(e) => errors.push(format!("Recovery key not made: {}", e)),
        }
    }
    {
        let mut db = users::USER_DB.lock();
        if let Some(u) = db.find_mut(user) {
            u.keys_chosen = true;
            u.admin_slot = slot;
            u.recovery_key = !code.is_empty();
        }
        db.save();
    }
    let log = |what: &str| crate::security::access::seclog_line(user, what);
    log(if slot { "key slots: admin slot on" } else { "key slots: admin slot off" });
    log(if code.is_empty() { "key slots: no recovery key" } else { "key slots: recovery key made" });
    (code, if errors.is_empty() { None } else { Some(errors.join("; ")) })
}

/// The first-sign-in setup's Next.
fn setup_next(ui: &mut Ui) {
    let Screen::Setup(st) = &mut ui.screen else { return };
    ui.error.clear();
    match st.page {
        0 => {
            let pw = st.pw.text();
            if pw != st.pw2.text() {
                ui.error = String::from("The two don't match");
                return;
            }
            if !st.old.is_empty() && pw == st.old {
                ui.error = String::from("Choose a different one from the one you signed in with");
                return;
            }
            let r = {
                let mut db = users::USER_DB.lock();
                let r = db.find_mut(&st.user).map(|u| u.change_password(&st.old, &pw));
                if let Some(Ok(())) = r {
                    if let Some(u) = db.find_mut(&st.user) {
                        u.must_change = false;
                    }
                    db.save();
                }
                r
            };
            match r {
                Some(Ok(())) => {
                    crate::security::access::seclog_line(&st.user, "set a new password (first sign-in)");
                    st.pw.wipe();
                    st.pw2.wipe();
                    st.page = 1;
                }
                Some(Err(e)) => ui.error = e,
                None => ui.error = String::from("account not found"),
            }
        }
        1 => {
            let (code, error) = apply_key_choices(&st.user, st.admin_slot, st.recovery);
            st.code = code;
            if let Some(e) = error {
                ui.error = e;
            }
            st.page = 2;
        }
        _ => PENDING_DESKTOP.store(true, Ordering::Release),
    }
}

// =====================================================================
// -----| input |-----
// =====================================================================

/// The fields of the current screen (focus order).
fn fields_mut(s: &mut Screen) -> Vec<&mut Field> {
    match s {
        Screen::Wizard(w) => match w.page {
            Page::Account => alloc::vec![&mut w.name, &mut w.display],
            Page::Password => alloc::vec![&mut w.pw, &mut w.pw2],
            page => w.steps.fields(page),
        },
        Screen::Credentials { fields, .. } | Screen::Locked { fields } => fields.iter_mut().collect(),
        Screen::Other { name, steps } => core::iter::once(name).chain(steps.iter_mut()).collect(),
        Screen::Setup(st) if st.page == 0 => alloc::vec![&mut st.pw, &mut st.pw2],
        _ => Vec::new(),
    }
}

fn primary(ui: &mut Ui) {
    match &mut ui.screen {
        Screen::Wizard(_) => wizard_next(ui),
        Screen::Upgrade { sel } => {
            let candidates = upgrade_candidates();
            if *sel >= candidates.len() {
                ui.screen = Screen::Wizard(Wizard::new(true));
            } else {
                let user = candidates[*sel].clone();
                let fields = step_fields(&user);
                ui.screen = Screen::Credentials { user, fields, back: true, upgrade: true };
            }
            ui.focus = 0;
            ui.error.clear();
        }
        Screen::Tiles { sel } => {
            let tiles = tile_accounts();
            if *sel < tiles.len() {
                let user = tiles[*sel].0.clone();
                let fields = step_fields(&user);
                let account = user.clone();
                ui.screen = Screen::Credentials { user, fields, back: true, upgrade: false };
                ui.look = look_for(Some(&account));
                ui.look_key = Some(account);
            } else {
                ui.screen = other_screen();
            }
            ui.focus = 0;
            ui.error.clear();
        }
        Screen::Credentials { .. } => try_sign_in(ui),
        Screen::Other { .. } => try_sign_in(ui),
        Screen::Setup(_) => setup_next(ui),
        Screen::Locked { .. } => try_unlock(ui),
        Screen::Damaged => {}
    }
    DIRTY.store(true, Ordering::Release);
}

fn back(ui: &mut Ui) {
    match &mut ui.screen {
        Screen::Credentials { back: true, upgrade, .. } => {
            ui.screen = if *upgrade { Screen::Upgrade { sel: 0 } } else { Screen::Tiles { sel: 0 } };
            ui.look = look_for(None);
            ui.look_key = None;
        }
        Screen::Other { .. } => ui.screen = Screen::Tiles { sel: 0 },
        Screen::Wizard(w) if !matches!(w.page, Page::Welcome | Page::Done) => {
            if w.page == Page::Account && w.upgrade {
                ui.screen = Screen::Upgrade { sel: 0 };
            } else if !setup_steps::back(w) {
                w.page = w.page.before();
                setup_steps::entered(w);
            }
        }
        _ => return,
    }
    ui.focus = 0;
    ui.error.clear();
    DIRTY.store(true, Ordering::Release);
}

fn toggle(ui: &mut Ui, t: u8) {
    match &mut ui.screen {
        Screen::Wizard(w) => match t {
            0 => w.pin = !w.pin,
            1 => w.auto = !w.auto && w.pw.chars.is_empty(),
            2 => w.recovery = !w.recovery,
            3 => w.admin_slot = !w.admin_slot || w.pw.chars.is_empty(),
            4 => w.guest = !w.guest,
            _ => {}
        },
        Screen::Setup(st) => match t {
            2 => st.recovery = !st.recovery,
            3 => st.admin_slot = !st.admin_slot,
            _ => {}
        },
        _ => {}
    }
    DIRTY.store(true, Ordering::Release);
}

fn upgrade_candidates() -> Vec<String> {
    users::USER_DB.lock().users.iter()
        .filter(|u| u.role != UserRole::Root && u.role != UserRole::Guest)
        .map(|u| u.username.clone())
        .collect()
}

/// A character from the keyboard (desktop::dispatch_key).
pub fn on_char(ch: char) {
    let mut g = UI.lock();
    let Some(ui) = g.as_mut() else { return };
    match ch {
        '\t' => {
            let n = fields_mut(&mut ui.screen).len();
            if n > 0 {
                let back = crate::SHIFT_HELD.load(Ordering::Relaxed);
                ui.focus = if back { (ui.focus + n - 1) % n } else { (ui.focus + 1) % n };
            }
        }
        '\n' | '\r' => {
            // Enter in a field that isn't the last moves on.
            let n = fields_mut(&mut ui.screen).len();
            if n > 1 && ui.focus + 1 < n && !matches!(ui.screen, Screen::Credentials { .. } | Screen::Locked { .. }) {
                ui.focus += 1;
            } else {
                primary(ui);
            }
        }
        '\x1b' => back(ui),
        '\x08' => {
            let f = ui.focus;
            if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(f) {
                field.backspace();
            }
        }
        // Delete: the keyboard decodes it as DEL (0x7F), not a raw key.
        '\x7f' => {
            let f = ui.focus;
            if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(f) {
                field.delete();
            }
        }
        c if !c.is_control() => {
            let f = ui.focus;
            if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(f) {
                field.insert(c);
            }
        }
        _ => {}
    }
    if let Screen::Wizard(w) = &mut ui.screen {
        setup_steps::typed(w);
    }
    DIRTY.store(true, Ordering::Release);
    drop(g);
    after_input();
}

fn step_arrow(s: &mut Screen, key: pc_keyboard::KeyCode) -> bool {
    match s {
        Screen::Wizard(w) => setup_steps::arrow(w, key),
        _ => false,
    }
}

/// A key without a character (desktop::dispatch_raw_key).
pub fn on_raw(key: pc_keyboard::KeyCode) {
    use pc_keyboard::KeyCode as K;
    let mut g = UI.lock();
    let Some(ui) = g.as_mut() else { return };
    let tiles = matches!(ui.screen, Screen::Tiles { .. });
    let upgrade = matches!(ui.screen, Screen::Upgrade { .. });
    match () {
        _ if tiles || upgrade => {
            let n = if tiles { tile_accounts().len() + any_hidden() as usize } else { upgrade_candidates().len() + 1 }.max(1);
            if let Screen::Tiles { sel } | Screen::Upgrade { sel } = &mut ui.screen {
                match key {
                    K::ArrowRight | K::ArrowDown => *sel = (*sel + 1) % n,
                    K::ArrowLeft | K::ArrowUp => *sel = (*sel + n - 1) % n,
                    _ => {}
                }
            }
        }
        // An arrow in a setup step's list.
        _ if step_arrow(&mut ui.screen, key) => {}
        _ => {
            let f = ui.focus;
            if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(f) {
                match key {
                    K::ArrowLeft => field.caret = field.caret.saturating_sub(1),
                    K::ArrowRight => field.caret = (field.caret + 1).min(field.chars.len()),
                    K::Home => field.caret = 0,
                    K::End => field.caret = field.chars.len(),
                    K::Delete => field.delete(),
                    _ => {}
                }
            }
        }
    }
    DIRTY.store(true, Ordering::Release);
}

/// The mouse (from the GUI loop). True if the screen needs repainting.
pub fn pointer(mx: i32, my: i32, down_edge: bool) -> bool {
    let mut g = UI.lock();
    let Some(ui) = g.as_mut() else { return false };
    let hit = ui.buttons.iter().rev().find(|(x, y, w, h, _)| mx >= *x && my >= *y && mx < x + w && my < y + h).map(|b| b.4);
    let mut changed = hit != ui.hover;
    ui.hover = hit;
    if down_edge {
        if let Some(b) = hit {
            changed = true;
            match b {
                Btn::Field(i, x0) => {
                    ui.focus = i;
                    if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(i) {
                        field.place(mx - x0);
                    }
                }
                Btn::Reveal(i) => {
                    if let Some(field) = fields_mut(&mut ui.screen).into_iter().nth(i) {
                        field.reveal = !field.reveal;
                    }
                }
                Btn::Tile(i) => match &mut ui.screen {
                    Screen::Tiles { sel } | Screen::Upgrade { sel } => {
                        *sel = i;
                        primary(ui);
                    }
                    _ => {}
                },
                Btn::Other => {
                    ui.screen = other_screen();
                    ui.focus = 0;
                }
                Btn::AddStep => {
                    if let Screen::Other { steps, .. } = &mut ui.screen {
                        if steps.len() < OTHER_MAX_STEPS {
                            let n = steps.len() + 1;
                            steps.push(Field::new(&format!("Step {}", n), true));
                            ui.focus = n;
                        }
                    }
                }
                Btn::Back => back(ui),
                Btn::Primary => primary(ui),
                Btn::Toggle(t) => toggle(ui, t),
                Btn::Pick(i) => if let Screen::Wizard(w) = &mut ui.screen {
                    setup_steps::pick(w, i);
                    ui.focus = 0;
                    ui.error.clear();
                },
                Btn::LookAgain => setup_steps::look_again(),
                // Programs are asked first (session_end); from here nobody
                // can answer their prompts, so they can't stop it.
                Btn::SignOut => {
                    drop(g);
                    crate::gui::session_end::request(crate::gui::session_end::Action::SignOut);
                    return true;
                }
                Btn::Restart => {
                    drop(g);
                    crate::gui::session_end::request(crate::gui::session_end::Action::Restart);
                    return true;
                }
                Btn::Shutdown => {
                    drop(g);
                    crate::gui::session_end::request(crate::gui::session_end::Action::Shutdown);
                    return true;
                }
            }
        }
    }
    if changed {
        DIRTY.store(true, Ordering::Release);
    }
    drop(g);
    after_input();
    changed
}

/// The wheel (positive: down).
pub fn wheel(by: i32) {
    if let Some(Ui { screen: Screen::Wizard(w), .. }) = UI.lock().as_mut() {
        setup_steps::wheel(w, by);
        DIRTY.store(true, Ordering::Release);
    }
}

/// A screen finished: the desktop (outside the Ui lock).
fn after_input() {
    if PENDING_DESKTOP.swap(false, Ordering::AcqRel) {
        go_desktop();
    }
}

/// Repaint needed: a change, the caret's blink, a countdown or the clock.
pub fn needs_repaint(ms: u64) -> bool {
    let half = ms / 500;
    let blink = LAST_HALF_SECOND.swap(half, Ordering::Relaxed) != half;
    DIRTY.swap(false, Ordering::AcqRel) || blink
}

// =====================================================================
// -----| painting |-----
// =====================================================================

const CARD_W: i32 = 440;

fn rect(x: i32, y: i32, w: i32, h: i32, c: Color) {
    if w > 0 && h > 0 && x >= 0 && y >= 0 {
        draw_rect_atomic(x as usize, y as usize, w as usize, h as usize, c);
    }
}

fn at(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w.max(0) as u32, h.max(0) as u32)
}

impl Ui {
    fn button(&mut self, x: i32, y: i32, w: i32, h: i32, label: &str, primary: bool, b: Btn) {
        self.button_of(x, y, w, h, label, Kind::main(primary), b);
    }

    fn button_of(&mut self, x: i32, y: i32, w: i32, h: i32, label: &str, kind: Kind, b: Btn) {
        look::button_as(at(x, y, w, h), label, kind, self.hover == Some(b), &self.look.palette());
        self.buttons.push((x, y, w, h, b));
    }

    fn checkbox(&mut self, x: i32, y: i32, on: bool, label: &str, t: u8) {
        let size = look::check_size();
        look::check(x, y + 8 - size / 2, on, self.hover == Some(Btn::Toggle(t)), &self.look.palette());
        let w = text::measure(Face::Ui, label);
        text::draw(Face::Ui, label, x + size + 8, y + 4, self.look.text);
        self.buttons.push((x, y - 2, size + 8 + w, 20, Btn::Toggle(t)));
    }

    /// A field: label, box, text, caret, Show/Hide. Returns the height used.
    fn field(&mut self, x: i32, y: i32, w: i32, i: usize, ms: u64) -> i32 {
        let focus = self.focus == i;
        let look = self.look.clone();
        let Some(f) = fields_mut(&mut self.screen).into_iter().nth(i) else { return 0 };
        text::draw(Face::Ui, &f.label, x, y, look.dim);
        let by = y + 16;
        let reveal_w = if f.masked { 52 } else { 0 };
        let shown = f.shown();
        let masked = f.masked;
        let reveal = f.reveal;
        let caret_px = text::measure(Face::Ui, &shown.chars().take(f.caret).collect::<String>());
        look::field(at(x, by, w, 30), focus, &look.palette());
        let room = w - 16 - reveal_w;
        text::draw(Face::Ui, &shown, x + 8, by + 11, look.text);
        if focus && (ms / 500) % 2 == 0 && caret_px <= room {
            rect(x + 8 + caret_px, by + 7, 1, 16, look.text);
        }
        self.buttons.push((x, by, w - reveal_w, 30, Btn::Field(i, x + 8)));
        if masked {
            self.button_of(x + w - reveal_w, by + 3, reveal_w - 3, 24, if reveal { "Hide" } else { "Show" }, Kind::Bare, Btn::Reveal(i));
        }
        54
    }
}

/// Paint the whole screen (GUI loop, Login and Locked phases).
pub fn paint(ms: u64) {
    let mut g = UI.lock();
    if g.is_none() {
        drop(g);
        let locked = crate::gui::desktop::DESKTOP_PHASE.load(Ordering::Acquire) == crate::gui::desktop::DesktopPhase::Locked as u8;
        if locked { enter_lock() } else { enter_login() }
        g = UI.lock();
    }
    let Some(ui) = g.as_mut() else { return };
    ui.buttons.clear();
    ui.painted_tick = ms;
    let (full_w, full_h) = (screen_w() as i32, screen_h() as i32);
    let look = ui.look.clone();
    let palette = look.palette();

    // The background on every display; the rest on the main one.
    rect(0, 0, full_w, full_h, look.bg);
    let (ox, sw, sh) = crate::gui::desktop::main_display();
    let (sw, sh) = (sw as i32, sh as i32);

    // The keyboard layout a password would be typed in, in the corner
    // (the other has the power buttons), with how to change it if there
    // are others.
    {
        let kl = crate::sys::keyboard_layout::info();
        let s = if crate::sys::keyboard_layout::list().len() > 1 {
            format!("Keyboard: {} (Win+Space to change)", kl.name)
        } else {
            format!("Keyboard: {}", kl.name)
        };
        text::draw(Face::Ui, &s, ox + 16, sh - 40, look.dim);
    }

    // Clock and the look's welcome message (in its own fixed frame).
    let cx = ox + if look.left { 80 + CARD_W / 2 } else { sw / 2 };
    let mut top = 90;
    if look.clock != ClockMode::Off {
        let t = crate::vsh::shell::wall_clock();
        let s = match look.clock {
            ClockMode::H12 => format!("{}:{:02} {}", (t.hour + 11) % 12 + 1, t.minute, if t.hour < 12 { "am" } else { "pm" }),
            _ => format!("{:02}:{:02}", t.hour, t.minute),
        };
        let w = text::measure_px(&s, 44);
        text::draw_px(&s, cx - w / 2, top, 44, look.text);
        top += 40;
    }
    if !look.welcome.is_empty() {
        let w = text::measure(Face::Ui, &look.welcome).min(CARD_W);
        look::round_line(at(cx - w / 2 - 10, top, w + 20, 26), look::corner(6), 1, look.dim);
        let shown = text::fit(Face::Ui, &look.welcome, CARD_W);
        text::draw(Face::Ui, &shown, cx - w / 2, top + 9, look.text);
        top += 34;
    }

    // The card.
    let card_x = cx - CARD_W / 2;
    let card_y = top + 14;
    let card_h = 360;
    look::panel(at(card_x, card_y, CARD_W, card_h), &palette);
    let x = card_x + 24;
    let w = CARD_W - 48;
    let mut y = card_y + 22;
    let title = |s: &str, y: i32| { text::draw_px(s, x, y + 6, 20, look.text); };

    let mut account_on_strip: Option<String> = None;
    let mut primary_label = "Sign in";
    let mut primary_btn = Btn::Primary;
    let mut show_back = false;
    match &ui.screen {
        Screen::Damaged => {
            title("The accounts can't be read", y);
            y += 36;
            for line in [
                "The accounts file and its copy are both damaged,",
                "so nobody can sign in. Nothing has been changed.",
                "",
                "Restart to try again. If this comes back, the disk",
                "may be failing: copy your files off it from another",
                "system. Deleting /etc/users2.vdb and /etc/users2.bak",
                "from there makes VEILOS set up new accounts.",
            ] {
                text::draw(Face::Ui, line, x, y, look.dim);
                y += 20;
            }
            primary_label = "Restart";
            primary_btn = Btn::Restart;
        }
        Screen::Wizard(wz) => {
            let page = wz.page;
            let upgrade = wz.upgrade;
            match page {
                Page::Welcome => {
                    title("Welcome to VEILOS", y);
                    y += 36;
                    for line in ["A few questions first: your keyboard, where you", "are, and an account for you. It will look after", "any others on this computer."] {
                        text::draw(Face::Ui, line, x, y, look.dim);
                        y += 20;
                    }
                    primary_label = "Get started";
                }
                Page::Keyboard | Page::Wifi | Page::Zone => {
                    title(setup_steps::title(page), y);
                    (y, primary_label) = setup_steps::paint(ui, page, x, y + 40, w, ms);
                    show_back = true;
                }
                Page::Account => {
                    title(if upgrade { "A new admin account" } else { "Your account" }, y);
                    y += 36;
                    y += ui.field(x, y, w, 0, ms);
                    y += ui.field(x, y, w, 1, ms);
                    primary_label = "Next";
                    show_back = true;
                }
                Page::Password => {
                    title("Keep it safe", y);
                    y += 36;
                    y += ui.field(x, y, w, 0, ms);
                    y += ui.field(x, y, w, 1, ms);
                    let (pin, auto, empty) = match &ui.screen { Screen::Wizard(wz) => (wz.pin, wz.auto, wz.pw.chars.is_empty()), _ => (false, false, true) };
                    ui.checkbox(x, y, pin, "It's a PIN (4-64 digits)", 0);
                    y += 24;
                    if empty {
                        text::draw(Face::Ui, "No password: anyone here can use this account.", x, y, rgb(230, 170, 60));
                        y += 20;
                        ui.checkbox(x, y, auto, "Sign in automatically at startup", 1);
                    }
                    primary_label = "Next";
                    show_back = true;
                }
                Page::Keys => {
                    title("Your saved keys", y);
                    y += 36;
                    let (rec, slot, empty) = match &ui.screen { Screen::Wizard(wz) => (wz.recovery, wz.admin_slot, wz.pw.chars.is_empty()), _ => (true, false, false) };
                    ui.checkbox(x, y, rec, "Make a recovery key (recommended)", 2);
                    y += 22;
                    text::draw(Face::Ui, "Opens them if you forget your password.", x + 24, y, look.dim);
                    y += 30;
                    ui.checkbox(x, y, slot, if empty { "Admin slot (needed: no password)" } else { "Let an admin password reset keep them" }, 3);
                    y += 22;
                    text::draw(Face::Ui, "Admins can then open them too.", x + 24, y, look.dim);
                    primary_label = "Next";
                    show_back = true;
                }
                Page::Guest => {
                    title("Guest account", y);
                    y += 36;
                    let guest = match &ui.screen { Screen::Wizard(wz) => wz.guest, _ => true };
                    ui.checkbox(x, y, guest, "Allow guests (no saving, no network)", 4);
                    y += 30;
                    text::draw(Face::Ui, "You can change this later in Settings.", x, y, look.dim);
                    primary_label = "Finish";
                    show_back = true;
                }
                Page::Done => {
                    title("All set", y);
                    y += 36;
                    let code = match &ui.screen { Screen::Wizard(wz) => wz.code.clone(), _ => String::new() };
                    if !code.is_empty() {
                        text::draw(Face::Ui, "Your recovery key, shown once. Write it down:", x, y, look.dim);
                        y += 22;
                        // Two lines of four groups: it fits the card.
                        let (a, b) = code.split_at(code.len().min(23));
                        text::draw(Face::Mono, a.trim_end_matches('-'), x, y, look.text);
                        text::draw(Face::Mono, b.trim_start_matches('-'), x, y + 18, look.text);
                        y += 42;
                    }
                    text::draw(Face::Ui, "Welcome. Press Start to go to your desktop.", x, y, look.dim);
                    primary_label = "Start";
                }
            }
            account_on_strip = Some(String::from(if upgrade { "Upgrade: the first admin" } else { "First-time setup" }));
        }
        Screen::Upgrade { sel } => {
            let sel = *sel;
            title("VEILOS has been updated", y);
            y += 34;
            for line in ["Choose who looks after this computer: they sign in", "now and become an admin. Files already here are theirs."] {
                text::draw(Face::Ui, line, x, y, look.dim);
                y += 18;
            }
            y += 8;
            let cands = upgrade_candidates();
            for (i, name) in cands.iter().enumerate().take(5) {
                let selected = i == sel;
                ui.button(x, y, w, 26, name, selected, Btn::Tile(i));
                y += 30;
            }
            ui.button(x, y, w, 26, "Create a new admin account", sel >= cands.len(), Btn::Tile(cands.len()));
            primary_label = "Continue";
            account_on_strip = Some(String::from("Upgrade"));
        }
        Screen::Tiles { sel } => {
            let sel = *sel;
            title("Who's using this computer?", y);
            y += 40;
            let tiles = tile_accounts();
            let n = tiles.len() + any_hidden() as usize;
            let cols = n.clamp(1, 3) as i32;
            let tw = (w - (cols - 1) * 10) / cols;
            for i in 0..n {
                let (tx, ty) = (x + (i as i32 % cols) * (tw + 10), y + (i as i32 / cols) * 96);
                let (name, sub) = match tiles.get(i) {
                    Some((_, display, role)) => (display.clone(), role.clone()),
                    None => (String::from("Other user"), String::from("hidden accounts")),
                };
                let selected = i == sel;
                let hov = ui.hover == Some(Btn::Tile(i));
                look::card(at(tx, ty, tw, 86), if hov { palette.border } else { look.field }, &palette);
                if selected {
                    look::round_line(at(tx, ty, tw, 86), look::corner(8), 2, look.accent);
                }
                let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                look::round(at(tx + tw / 2 - 16, ty + 10, 32, 32), 16, look.accent);
                let iw = text::measure_px(&initial, 18);
                text::draw_px(&initial, tx + tw / 2 - iw / 2, ty + 26, 18, palette.on_accent);
                let nm = text::fit(Face::Ui, &name, tw - 8);
                let nw = text::measure(Face::Ui, &nm);
                text::draw(Face::Ui, &nm, tx + (tw - nw) / 2, ty + 52, look.text);
                let sw2 = text::measure(Face::Ui, &sub);
                text::draw(Face::Ui, &sub, tx + (tw - sw2) / 2, ty + 70, look.dim);
                ui.buttons.push((tx, ty, tw, 86, if i < tiles.len() { Btn::Tile(i) } else { Btn::Other }));
            }
            primary_label = "Continue";
        }
        Screen::Credentials { user, back, .. } => {
            let (display, has) = users::USER_DB.lock().find(user)
                .map_or((user.clone(), true), |u| (u.display_name.clone(), u.has_secret()));
            let user = user.clone();
            show_back = *back;
            title(&format!("Hello, {}", display), y);
            y += 40;
            if has {
                let n = fields_mut(&mut ui.screen).len();
                for i in 0..n {
                    y += ui.field(x, y, w, i, ms);
                }
            } else {
                text::draw(Face::Ui, "No password: press Enter to sign in.", x, y, look.dim);
                y += 24;
            }
            account_on_strip = Some(user);
        }
        Screen::Other { steps, .. } => {
            let n = steps.len();
            title("Sign in to another account", y);
            y += 40;
            for i in 0..=n {
                y += ui.field(x, y, w, i, ms);
            }
            // Below the line the error and Caps Lock warning use.
            if n < OTHER_MAX_STEPS {
                ui.button(x, y + 26, 130, 26, "Add a step", false, Btn::AddStep);
            }
            show_back = true;
        }
        Screen::Setup(st) => {
            let page = st.page;
            let user = st.user.clone();
            let need = st.need_pw;
            match page {
                0 => {
                    title("Set a new password", y);
                    y += 34;
                    text::draw(Face::Ui, if need { "Your account needs a new password first." } else { "" }, x, y, look.dim);
                    y += 22;
                    y += ui.field(x, y, w, 0, ms);
                    y += ui.field(x, y, w, 1, ms);
                    primary_label = "Next";
                }
                1 => {
                    title("Your saved keys", y);
                    y += 36;
                    let (rec, slot) = match &ui.screen { Screen::Setup(st) => (st.recovery, st.admin_slot), _ => (true, false) };
                    ui.checkbox(x, y, rec, "Make a recovery key (recommended)", 2);
                    y += 30;
                    ui.checkbox(x, y, slot, "Let an admin password reset keep them", 3);
                    y += 22;
                    text::draw(Face::Ui, "Admins can then open them too.", x + 24, y, look.dim);
                    primary_label = "Next";
                }
                _ => {
                    title("All set", y);
                    y += 36;
                    let code = match &ui.screen { Screen::Setup(st) => st.code.clone(), _ => String::new() };
                    if !code.is_empty() {
                        text::draw(Face::Ui, "Your recovery key, shown once. Write it down:", x, y, look.dim);
                        y += 22;
                        // Two lines of four groups: it fits the card.
                        let (a, b) = code.split_at(code.len().min(23));
                        text::draw(Face::Mono, a.trim_end_matches('-'), x, y, look.text);
                        text::draw(Face::Mono, b.trim_start_matches('-'), x, y + 18, look.text);
                        y += 42;
                    }
                    primary_label = "Start";
                }
            }
            account_on_strip = Some(user);
        }
        Screen::Locked { .. } => {
            let user = users::SESSION.lock().username.clone();
            let (display, has) = users::USER_DB.lock().find(&user)
                .map_or((user.clone(), true), |u| (u.display_name.clone(), u.has_secret()));
            title(&format!("Locked: {}", display), y);
            y += 40;
            if has {
                let n = fields_mut(&mut ui.screen).len();
                for i in 0..n {
                    y += ui.field(x, y, w, i, ms);
                }
            } else {
                text::draw(Face::Ui, "Press Enter to unlock.", x, y, look.dim);
                y += 24;
            }
            primary_label = "Unlock";
            account_on_strip = Some(user);
        }
    }

    // A sign-in delay: the countdown, live.
    let waiting_user = match &ui.screen {
        Screen::Credentials { user, .. } => Some(user.clone()),
        Screen::Locked { .. } => Some(users::SESSION.lock().username.clone()),
        _ => None,
    };
    let mut error = ui.error.clone();
    let until = match waiting_user {
        Some(u) => users::USER_DB.lock().find(&u).map_or(0, |u| u.backoff_until),
        None if matches!(ui.screen, Screen::Other { .. }) => ui.wait_until,
        None => 0,
    };
    {
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        if until > now {
            error = format!("Too many attempts: try again in {} s", (until - now).div_ceil(1_000));
            DIRTY.store(true, Ordering::Release);
        } else if error.starts_with("Too many attempts") {
            // The wait is over: no stale "try again in 2 s".
            error.clear();
        }
    }
    if CAPS_LOCK.load(Ordering::Relaxed) && !fields_mut(&mut ui.screen).is_empty() {
        text::draw(Face::Ui, "Caps Lock is on", x, y, palette.warning);
        y += 20;
    }
    if !error.is_empty() {
        text::draw(Face::Ui, &text::fit(Face::Ui, &error, w), x, y, look.trouble());
    }

    // Buttons along the card's foot.
    let by = card_y + card_h - 50;
    if show_back {
        ui.button(x, by, 110, 32, "Back", false, Btn::Back);
        ui.button(x + w - 180, by, 180, 32, primary_label, true, Btn::Primary);
    } else {
        ui.button(x, by, w, 32, primary_label, true, primary_btn);
    }
    if matches!(ui.screen, Screen::Locked { .. }) {
        ui.button(card_x, card_y + card_h + 14, CARD_W / 2 - 6, 30, "Sign out", false, Btn::SignOut);
        ui.button(card_x + CARD_W / 2 + 6, card_y + card_h + 14, CARD_W / 2 - 6, 30, "Switch user", false, Btn::SignOut);
    }

    // Power: always there.
    ui.button(ox + sw - 230, sh - 50, 100, 32, "Restart", false, Btn::Restart);
    ui.button(ox + sw - 120, sh - 50, 100, 32, "Shut down", false, Btn::Shutdown);

    // The kernel's strip: on top of every look, not part of it.
    let strip = rgb(4, 6, 14);
    rect(ox, 0, sw, 30, strip);
    rect(ox, 30, sw, 1, rgb(60, 90, 170));
    text::draw(Face::Ui, "VEILOS sign-in", ox + 14, 11, rgb(150, 175, 230));
    if let Some(a) = account_on_strip {
        let s = format!("Account: {}", a);
        let aw = text::measure(Face::Ui, &s);
        text::draw(Face::Ui, &s, ox + sw - aw - 14, 11, rgb(230, 236, 255));
    }

    crate::sys::recovery::paint_marker();
    commit_dirty_rect(0, 0, full_w as usize, full_h as usize);
}
